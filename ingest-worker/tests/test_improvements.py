"""Unit tests for StemDeck-inspired MashedUp upgrades:
- LUFS loudness measurement & DJ auto-gain math (`loudness.py` + `db.py` migration)
- Self-healing model cache (`model_cache.py`)
- LRCLIB parsing, vocal-envelope offset alignment & Whisper hybrid merge (`lyrics_lookup.py`)
- All-In-One section boundary refinement (`structure.py`)
- Persistent JSON-line ingest worker protocol (`worker.py` / `cli.py`)
"""

from __future__ import annotations

import json
import sqlite3
import subprocess
import sys
from pathlib import Path

import numpy as np
import pytest

from mashedup_ingest.db import LibraryDB
from mashedup_ingest.loudness import (
    lufs_to_auto_gain_db,
    lufs_to_auto_gain_linear,
    measure_integrated_lufs,
)
from mashedup_ingest.lyrics_lookup import (
    SyncedLyricLine,
    align_lrc_to_vocals,
    merge_lrclib_with_whisper_words,
    parse_lrc_lines,
)
from mashedup_ingest.model_cache import load_or_heal, reset_healed_cache
from mashedup_ingest.models import BeatGrid, TrackRecord, WordToken
from mashedup_ingest.structure import refine_allin1_sections


def test_lufs_measurement_and_auto_gain_scaling() -> None:
    sr = 44100
    t = np.linspace(0.0, 2.0, sr * 2, endpoint=False, dtype=np.float32)
    loud = np.stack([0.5 * np.sin(2.0 * np.pi * 440.0 * t)] * 2, axis=1)
    quiet = loud * 0.25  # -12 dB quieter

    lufs_loud = measure_integrated_lufs(loud, sr)
    lufs_quiet = measure_integrated_lufs(quiet, sr)
    assert lufs_loud is not None and lufs_quiet is not None
    assert abs((lufs_loud - lufs_quiet) - 12.0) < 0.6

    # Silence returns None
    assert measure_integrated_lufs(np.zeros_like(loud), sr) is None

    # Auto-gain math matches target -10 LUFS with [-12, +12] dB clamp
    assert lufs_to_auto_gain_db(-10.0) == pytest.approx(0.0)
    assert lufs_to_auto_gain_db(-16.0) == pytest.approx(6.0)
    assert lufs_to_auto_gain_db(-30.0) == pytest.approx(12.0)
    assert lufs_to_auto_gain_linear(-16.0) == pytest.approx(10 ** (6.0 / 20.0), rel=1e-4)
    assert lufs_to_auto_gain_linear(None) == pytest.approx(1.0)


def test_db_integrated_lufs_migration_and_persistence(tmp_path: Path) -> None:
    db_path = tmp_path / "legacy.db"
    # Simulate an older DB created before `integrated_lufs` existed
    conn = sqlite3.connect(str(db_path))
    conn.execute(
        """
        CREATE TABLE tracks (
            id TEXT PRIMARY KEY,
            file_path TEXT NOT NULL UNIQUE,
            title TEXT,
            artist TEXT,
            duration_sec REAL,
            avg_bpm REAL,
            musical_key TEXT,
            camelot_key TEXT,
            is_variable_bpm INTEGER DEFAULT 0,
            stems_dir TEXT,
            analysis_status TEXT DEFAULT 'ready',
            created_at TEXT
        )
        """
    )
    conn.commit()
    conn.close()

    with LibraryDB(db_path) as db:
        db.upsert_track(
            TrackRecord(
                id="trk_lufs",
                file_path="/tmp/test.wav",
                title="LUFS Test",
                integrated_lufs=-14.2,
                analysis_status="ready",
            )
        )
        loaded = db.get_track("trk_lufs")
        assert loaded is not None
        assert loaded.integrated_lufs == pytest.approx(-14.2)


def test_model_cache_load_or_heal_recovers_corrupt_file_once(tmp_path: Path) -> None:
    reset_healed_cache()
    ckpt = tmp_path / "model.ckpt"
    ckpt.write_bytes(b"truncated-garbage")

    attempts = {"n": 0}

    def _loader() -> str:
        attempts["n"] += 1
        if ckpt.exists() and ckpt.read_bytes() == b"truncated-garbage":
            raise RuntimeError("corrupt zip archive")
        ckpt.write_bytes(b"valid-weights")
        return "loaded-ok"

    result = load_or_heal(_loader, lambda: [ckpt], label="test-model")
    assert result == "loaded-ok"
    assert attempts["n"] == 2
    assert ckpt.read_bytes() == b"valid-weights"

    # ImportError must propagate immediately without touching cache
    def _import_fail() -> str:
        raise ImportError("missing pkg")

    with pytest.raises(ImportError):
        load_or_heal(_import_fail, lambda: [ckpt], label="missing-pkg")
    assert ckpt.exists()


def test_lrclib_parse_align_and_hybrid_whisper_merge() -> None:
    raw_lrc = """
[offset:0]
[00:02.00] Feel the sun tonight
[00:06.00] Hands up in the light
[00:10.00] Never let it go
[00:14.00] Dancing till the dawn
"""
    lines = parse_lrc_lines(raw_lrc, total_duration_sec=22.0)
    assert len(lines) == 4
    assert lines[0].start_sec == pytest.approx(2.0)
    assert lines[0].text == "Feel the sun tonight"

    # Build a synthetic vocal stem whose actual singing starts +3.2s later than the LRC stamps
    sr = 16000
    dur_sec = 22.0
    y = np.zeros(int(sr * dur_sec), dtype=np.float32)
    true_shift = 3.2
    for ln in lines:
        s0 = int((ln.start_sec + true_shift) * sr)
        s1 = min(len(y), s0 + int(1.6 * sr))
        t = np.arange(s1 - s0, dtype=np.float32) / sr
        y[s0:s1] = 0.4 * np.sin(2.0 * np.pi * 320.0 * t)

    aligned, offset_sec, z_score = align_lrc_to_vocals(lines, y, sr)
    assert abs(offset_sec - true_shift) < 0.25, f"expected ~{true_shift}s shift, got {offset_sec}s (z={z_score})"
    assert abs(aligned[0].start_sec - (2.0 + true_shift)) < 0.25

    # Hybrid merge: Whisper misheard "sun" as "some", but has exact tight word timestamps
    whisper_words = [
        WordToken(text="Feel", start_sec=5.21, end_sec=5.45, confidence=0.9),
        WordToken(text="the", start_sec=5.46, end_sec=5.58, confidence=0.8),
        WordToken(text="some", start_sec=5.60, end_sec=6.02, confidence=0.5),
        WordToken(text="tonight", start_sec=6.05, end_sec=6.60, confidence=0.85),
    ]
    merged = merge_lrclib_with_whisper_words(aligned, whisper_words, vocals_audio=y, sr=sr)
    first_four = [w.text for w in merged[:4]]
    assert first_four == ["Feel", "the", "sun", "tonight"]
    # Exact Whisper timing preserved on 1-to-1 match!
    assert merged[2].start_sec == pytest.approx(5.60)
    assert merged[2].end_sec == pytest.approx(6.02)
    # Missing lines from Whisper were synthesized from LRCLIB
    assert len(merged) >= 12


def test_refine_allin1_sections_preserves_evidenced_split_and_merges_weak_split() -> None:
    # 120 BPM -> 0.5s per beat, 2.0s per bar, 64 beats = 32s
    beat_times = [i * 0.5 for i in range(65)]
    downbeats = list(range(0, 65, 4))
    bg = BeatGrid(beat_times=beat_times, downbeat_indices=downbeats, avg_bpm=120.0)

    raw_segments = [
        {"start": 0.0, "end": 0.6, "label": "start"},  # short sentinel -> dropped
        {"start": 0.6, "end": 8.05, "label": "intro"},
        {"start": 8.05, "end": 16.02, "label": "chorus"},
        {"start": 16.02, "end": 24.04, "label": "chorus"},
        {"start": 24.04, "end": 32.0, "label": "outro"},
    ]

    fps = 50.0
    n_frames = int(32.5 * fps)
    # Case A: Strong boundary activation + embedding shift at 16.0s -> keep both choruses separate
    act_strong = np.zeros(n_frames, dtype=np.float64)
    act_strong[int(16.0 * fps)] = 0.85
    emb = np.zeros((n_frames, 8), dtype=np.float64)
    emb[: int(16.0 * fps), :4] = 1.0
    emb[int(16.0 * fps) :, 4:] = 1.0

    secs_split = refine_allin1_sections(
        raw_segments, bg, boundary_activation=act_strong, embeddings=emb, fps=fps
    )
    assert [s.label for s in secs_split] == ["intro", "chorus", "chorus", "outro"]
    assert secs_split[1].start_beat == 16 and secs_split[1].end_beat == 32
    assert secs_split[2].start_beat == 32 and secs_split[2].end_beat == 48

    # Case B: Weak activation -> merge adjacent choruses cleanly
    act_weak = np.zeros(n_frames, dtype=np.float64)
    secs_merged = refine_allin1_sections(
        raw_segments, bg, boundary_activation=act_weak, embeddings=emb, fps=fps
    )
    assert [s.label for s in secs_merged] == ["intro", "chorus", "outro"]
    assert secs_merged[1].start_beat == 16 and secs_merged[1].end_beat == 48


def test_persistent_worker_json_protocol_handshake_and_commands() -> None:
    proc = subprocess.Popen(
        [sys.executable, "-m", "mashedup_ingest", "worker", "--idle-timeout", "30"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        assert proc.stdout is not None and proc.stdin is not None
        ready_line = proc.stdout.readline()
        ready = json.loads(ready_line)
        assert ready["type"] == "ready"
        assert isinstance(ready["pid"], int)

        proc.stdin.write(json.dumps({"cmd": "ping"}) + "\n")
        proc.stdin.flush()
        pong = json.loads(proc.stdout.readline())
        assert pong == {"type": "done", "result": {"pong": True}}

        proc.stdin.write(json.dumps({"cmd": "unload"}) + "\n")
        proc.stdin.flush()
        unloaded = json.loads(proc.stdout.readline())
        assert unloaded == {"type": "done", "result": {"unloaded": True}}

        proc.stdin.write(json.dumps({"cmd": "shutdown"}) + "\n")
        proc.stdin.flush()
        bye = json.loads(proc.stdout.readline())
        assert bye == {"type": "done", "result": {"shutdown": True}}
        assert proc.wait(timeout=10) == 0
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)


def test_release_all_cached_models_clears_whisper_and_djay_caches(monkeypatch) -> None:
    import types

    from mashedup_ingest import djay, worker

    # Seed fake djay index cache
    djay._INDEX_CACHE[("a", "b")] = object()  # type: ignore[assignment]

    # Seed fake mlx_whisper.transcribe.ModelHolder in sys.modules
    class FakeHolder:
        model = object()
        model_path = "fake/whisper"

    fake_mod = types.ModuleType("mlx_whisper.transcribe")
    fake_mod.ModelHolder = FakeHolder  # type: ignore[attr-defined]
    monkeypatch.setitem(sys.modules, "mlx_whisper.transcribe", fake_mod)

    worker.release_all_cached_models()

    assert len(djay._INDEX_CACHE) == 0
    assert FakeHolder.model is None
    assert FakeHolder.model_path is None


def test_configure_mlx_memory_limits_caps_cache(monkeypatch) -> None:
    import types

    from mashedup_ingest import mlx_stems

    recorded: list[int] = []
    fake_mx = types.ModuleType("mlx.core")
    fake_mx.set_cache_limit = lambda n: recorded.append(int(n))  # type: ignore[attr-defined]
    monkeypatch.setitem(sys.modules, "mlx.core", fake_mx)
    monkeypatch.setattr(mlx_stems, "_MLX_LIMITS_CONFIGURED", False)
    monkeypatch.setenv("MASHEDUP_MLX_CACHE_LIMIT_MB", "128")

    mlx_stems._configure_mlx_memory_limits()
    assert recorded == [128 * 1024 * 1024]
    assert mlx_stems._MLX_LIMITS_CONFIGURED is True
