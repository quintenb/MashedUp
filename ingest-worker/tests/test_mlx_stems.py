"""Unit tests for Apple Silicon MLX stem separation, backend resolution, and quick mode."""

from __future__ import annotations

import json
from pathlib import Path
from unittest.mock import patch

import numpy as np
import soundfile as sf

from mashedup_ingest.config import (
    DEFAULT_MLX_FAST_MODEL,
    DEFAULT_MLX_FT_MODEL,
    STEM_SEPARATOR_SETTINGS_KEY,
    PipelineConfig,
    StemConfig,
)
from mashedup_ingest.db import LibraryDB
from mashedup_ingest.lalalai import resolve_stem_config
from mashedup_ingest.mlx_stems import (
    _to_stereo_float32,
    _write_unified_flacs_from_arrays,
    resolve_mlx_model_name,
    separate_stems_mlx,
)
from mashedup_ingest.pipeline import run_ingest_pipeline
from mashedup_ingest.stems import get_cached_stem_paths


def test_resolve_mlx_model_name() -> None:
    assert resolve_mlx_model_name("local_mlx_fast") == DEFAULT_MLX_FAST_MODEL
    assert resolve_mlx_model_name("local_mlx_ft") == DEFAULT_MLX_FT_MODEL
    assert resolve_mlx_model_name("unknown") == DEFAULT_MLX_FAST_MODEL


def test_resolve_stem_config_mlx_backends_and_apollo_toggle(tmp_path: Path) -> None:
    db_path = tmp_path / "lib.db"
    with LibraryDB(db_path) as db:
        db.set_setting(
            STEM_SEPARATOR_SETTINGS_KEY,
            json.dumps(
                {
                    "backend": "local_mlx_fast",
                    "local_apollo_restore": False,
                }
            ),
        )
        cfg = resolve_stem_config(StemConfig(), db=db)
        assert cfg.backend == "local_mlx_fast"
        assert cfg.resolved_vocal_restore() == ""

        # Explicit backend override wins over DB setting (e.g. Upgrade to Studio Stems)
        override_cfg = resolve_stem_config(
            StemConfig(backend="local", backend_explicit=True),
            db=db,
        )
        assert override_cfg.backend == "local"
        assert override_cfg.resolved_vocal_restore() == ""

        # Explicit vocal_restore wins over DB setting
        explicit_apollo = resolve_stem_config(
            StemConfig(
                backend="local",
                backend_explicit=True,
                vocal_restore="apollo_lew",
                vocal_restore_explicit=True,
            ),
            db=db,
        )
        assert explicit_apollo.resolved_vocal_restore() == "apollo_lew"

        # local_mlx_ft also resolves cleanly from DB
        db.set_setting(
            STEM_SEPARATOR_SETTINGS_KEY,
            json.dumps({"backend": "local_mlx_ft", "local_apollo_restore": True}),
        )
        ft_cfg = resolve_stem_config(StemConfig(), db=db)
        assert ft_cfg.backend == "local_mlx_ft"
        assert ft_cfg.resolved_vocal_restore() == "apollo_lew"


def test_to_stereo_float32_shapes() -> None:
    # (C, T) stereo -> (T, 2)
    ct = np.ones((2, 1000), dtype=np.float32)
    out = _to_stereo_float32(ct)
    assert out.shape == (1000, 2)

    # (T, C) stereo -> (T, 2)
    tc = np.ones((1000, 2), dtype=np.float32)
    assert _to_stereo_float32(tc).shape == (1000, 2)

    # Mono 1D -> (T, 2)
    mono = np.ones((500,), dtype=np.float32)
    assert _to_stereo_float32(mono).shape == (500, 2)


def test_write_unified_flacs_preserves_relative_loudness(tmp_path: Path) -> None:
    sr = 44100
    t = np.linspace(0, 0.25, sr // 4, endpoint=False, dtype=np.float32)
    drums = np.stack([1.5 * np.sin(2 * np.pi * 100 * t)] * 2, axis=1)  # peak 1.5 -> triggers shared scaling
    instrumental = np.stack([0.75 * np.sin(2 * np.pi * 220 * t)] * 2, axis=1)
    vocals = np.stack([0.6 * np.sin(2 * np.pi * 880 * t)] * 2, axis=1)

    paths = get_cached_stem_paths(tmp_path / "cache", "trk_scale")
    _write_unified_flacs_from_arrays(
        {"drums": drums, "instrumental": instrumental, "vocals": vocals},
        paths=paths,
        sample_rate=sr,
    )
    assert paths.all_exist()
    d_out, sr_out = sf.read(paths.drums, dtype="float32")
    i_out, _ = sf.read(paths.instrumental, dtype="float32")
    assert sr_out == sr
    assert float(np.max(np.abs(d_out))) <= 0.995
    # Relative ratio drums:instrumental (2:1) preserved after shared peak limiting
    ratio = float(np.max(np.abs(d_out)) / np.max(np.abs(i_out)))
    assert abs(ratio - 2.0) < 0.02


def test_separate_stems_mlx_dispatches_and_writes_cache(tmp_path: Path) -> None:
    sr = 44100
    n = sr // 2
    audio = np.zeros((n, 2), dtype=np.float32)
    wav_path = tmp_path / "song.wav"
    sf.write(wav_path, audio, sr)

    t = np.linspace(0, 0.5, n, endpoint=False, dtype=np.float32)
    expected_bass = np.stack([0.3 * np.sin(2 * np.pi * 55 * t)] * 2, axis=1)
    expected_other = np.stack([0.2 * np.sin(2 * np.pi * 440 * t)] * 2, axis=1)

    class FakeMlxSep:
        samplerate = 44100

        def separate_audio_file(self, path: Path):
            stems = {
                "drums": np.stack([0.4 * np.sin(2 * np.pi * 80 * t)] * 2, axis=0),
                "bass": expected_bass.T,
                "other": expected_other.T,
                "vocals": np.stack([0.25 * np.sin(2 * np.pi * 660 * t)] * 2, axis=0),
            }
            return audio, stems

    written_events: list[str] = []
    with patch("mashedup_ingest.mlx_stems._get_mlx_separator", return_value=FakeMlxSep()) as mock_get:
        paths = separate_stems_mlx(
            audio_path=wav_path,
            track_id="mlx_unit_1",
            stems_cache_dir=tmp_path / "stems_cache",
            config=StemConfig(backend="local_mlx_fast", backend_explicit=True),
            on_stem_written=written_events.append,
        )
        mock_get.assert_called_once_with(model_name="htdemucs", shifts=0, overlap=0.25)
        assert paths.all_exist()
        assert written_events == ["drums", "instrumental", "vocals"]
        inst, _ = sf.read(paths.instrumental, dtype="float32")
        assert inst.shape == (n, 2)
        assert np.allclose(inst, expected_bass + expected_other, atol=1e-4)


def test_pipeline_quick_mode_dispatches_mlx_and_skips_asr_and_ai(
    tmp_path: Path, synthetic_track
) -> None:
    mix_wav = synthetic_track.mix_path
    src_by_stem = {
        "drums": synthetic_track.drums_path,
        "instrumental": synthetic_track.instrumental_path,
        "vocals": synthetic_track.vocals_path,
    }

    def fake_mlx_sep(
        audio_path,
        track_id,
        stems_cache_dir,
        config=None,
        progress_cb=None,
        on_stem_written=None,
    ):
        dst = get_cached_stem_paths(stems_cache_dir, track_id)
        dst.stems_dir.mkdir(parents=True, exist_ok=True)
        for name, src_path in src_by_stem.items():
            data, sr = sf.read(src_path, dtype="float32")
            sf.write(dst.path_for(name), data, sr, format="FLAC", subtype="PCM_24")
            if on_stem_written is not None:
                on_stem_written(name)
        return dst

    cfg = PipelineConfig(
        db_path=tmp_path / "library.db",
        stems_cache_dir=tmp_path / "stems_cache",
        report_dir=tmp_path / "reports",
        stems=StemConfig(backend="local_mlx_fast", backend_explicit=True),
    )
    cfg.beatgrid.use_beat_this = False
    cfg.beatgrid.use_djay_beatgrid = False

    with (
        patch("mashedup_ingest.pipeline.separate_stems_mlx", side_effect=fake_mlx_sep) as mock_mlx,
        patch("mashedup_ingest.pipeline.transcribe_vocals_mlx") as mock_asr,
        patch("mashedup_ingest.pipeline.select_loops_with_openrouter") as mock_ai,
    ):
        res = run_ingest_pipeline(
            audio_path=mix_wav,
            config=cfg,
            generate_report=False,
            quick_mode=True,
            skip_loops=False,
        )
        mock_mlx.assert_called_once()
        mock_asr.assert_not_called()
        mock_ai.assert_not_called()
        assert res.track.analysis_status == "ready"
        assert len(res.loops) > 0
