"""Unit tests for the safe, atomic, idempotent 4-stem -> 3-stem migration module."""

from __future__ import annotations

import json
from pathlib import Path
import sqlite3
import subprocess
import sys

import numpy as np
import soundfile as sf

from mashedup_ingest.db import SCHEMA_SQL
from mashedup_ingest.migrate_3stems import (
    migrate_library_to_3stems,
    migrate_sqlite_db,
    migrate_stems_cache,
    normalize_stem_list,
)


def _write_stereo(path: Path, arr: np.ndarray, sr: int = 44100, fmt: str = "FLAC", subtype: str = "PCM_24") -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    sf.write(str(path), arr.astype(np.float32), sr, format=fmt, subtype=subtype)


def _seed_legacy_4stem_db(db_path: Path) -> None:
    """Create a realistic legacy 4-stem SQLite DB mirroring the live Tauri schema."""
    conn = sqlite3.connect(str(db_path))
    conn.executescript(SCHEMA_SQL)
    # Add Tauri-specific columns present on live DB
    conn.execute("ALTER TABLE loops ADD COLUMN active_stems_json TEXT")
    conn.execute("ALTER TABLE loops ADD COLUMN audio_file_path TEXT")
    conn.execute("ALTER TABLE loops ADD COLUMN prep_slot INTEGER")
    conn.execute(
        """
        CREATE TABLE waveform_cache (
            track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
            bins INTEGER NOT NULL,
            fingerprint TEXT NOT NULL,
            duration_sec REAL NOT NULL,
            drums_json TEXT NOT NULL,
            bass_json TEXT NOT NULL,
            melody_json TEXT NOT NULL,
            vocals_json TEXT NOT NULL,
            PRIMARY KEY (track_id, bins)
        )
        """
    )

    conn.execute(
        """
        INSERT INTO tracks (id, file_path, title, artist, duration_sec, avg_bpm, analysis_status)
        VALUES ('trk1', '/music/one.flac', 'Track One', 'Artist', 180.0, 124.0, 'ready')
        """
    )
    conn.execute(
        """
        INSERT INTO waveform_cache (track_id, bins, fingerprint, duration_sec, drums_json, bass_json, melody_json, vocals_json)
        VALUES ('trk1', 64, 'fp1', 180.0, '[]', '[]', '[]', '[]')
        """
    )

    # Seed loops covering every migration rule:
    loops_data = [
        # 1. Pure unreferenced siblings on (trk1, 0, 32): bass (pinned, low energy) vs melody (unpinned, high energy)
        #    -> keep bass (pinned), delete melody!
        ("lp_b_pin", "trk1", "bass", 0, "Intro Bass", None, 0, 32, 8, 0.30, 0.90, 1, '["bass"]', None, 2),
        ("lp_m_hi", "trk1", "melody", 0, "Intro Melody", None, 0, 32, 8, 0.85, 0.90, 0, '["melody"]', None, None),
        # 2. Siblings on (trk1, 32, 64) where bass is referenced in mashup_sets (unpinned, low energy)
        #    and melody is unreferenced (pinned, high energy)
        #    -> MUST keep lp_b_ref AND propagate is_pinned=1 to lp_b_ref, delete lp_m_unref!
        ("lp_b_ref", "trk1", "bass", 1, "Drop Bass", None, 32, 64, 8, 0.40, 0.88, 0, None, None, 5),
        ("lp_m_unref", "trk1", "melody", 1, "Drop Melody", None, 32, 64, 8, 0.95, 0.92, 1, '["melody"]', None, None),
        # 3. Siblings on (trk1, 64, 96) where BOTH are referenced in mashup_sets -> KEEP BOTH!
        ("lp_b_both", "trk1", "bass", 2, "Chorus Bass", None, 64, 96, 8, 0.50, 0.85, 0, '["bass"]', None, None),
        ("lp_m_both", "trk1", "melody", 2, "Chorus Melody", None, 64, 96, 8, 0.60, 0.85, 0, '["melody"]', None, None),
        # 4. Multi-stem loop on (trk1, 0, 32) with active_stems ["vocals", "melody", "bass", "drums"]
        #    -> remap active_stems to ["drums", "instrumental", "vocals"] and DO NOT deduplicate!
        (
            "lp_multi",
            "trk1",
            "melody",
            3,
            "Full Stack",
            None,
            0,
            32,
            8,
            0.70,
            0.90,
            0,
            '["vocals", "melody", "bass", "drums"]',
            None,
            7,
        ),
        # 5. Custom audio_file_path loop on (trk1, 0, 32) -> DO NOT deduplicate!
        (
            "lp_custom",
            "trk1",
            "bass",
            4,
            "Custom Sample",
            None,
            0,
            32,
            8,
            0.20,
            0.90,
            0,
            '["bass"]',
            "/custom/my_bass.wav",
            9,
        ),
        # 6. Drums and vocals loops (untouched stem_type)
        ("lp_drm", "trk1", "drums", 0, "Kick", None, 0, 32, 8, 0.50, 0.95, 0, '["drums"]', None, 0),
        ("lp_vox", "trk1", "vocals", 0, "Hook", "Feel the sun", 32, 64, 8, 0.80, 0.91, 0, '["vocals"]', None, 1),
    ]
    conn.executemany(
        """
        INSERT INTO loops (
            id, track_id, stem_type, slot_order, label, lyrics_text,
            start_beat, end_beat, bar_count, energy_score, seam_score,
            is_pinned, active_stems_json, audio_file_path, prep_slot
        )
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        """,
        loops_data,
    )

    decks_state = {
        "grid": [
            ["lp_drm", "lp_b_ref", "lp_b_both", None],
            ["lp_m_both", None, None, None],
        ],
        "meta": {
            "stem_type": "melody",
            "active_stems": ["melody", "bass", "drums"],
            "available_stems": ["vocals", "other", "bass", "drums"],
        },
    }
    scenes = [
        {
            "index": 0,
            "name": "Peak",
            "slots": [
                {"loop_id": "lp_b_ref", "stem_type": "bass", "active_stems": ["bass", "melody"]},
            ],
        }
    ]
    conn.execute(
        """
        INSERT INTO mashup_sets (id, name, master_bpm, master_camelot, decks_state_json, scenes_json, updated_at)
        VALUES ('set1', 'Club Set', 124.0, '8A', ?, ?, '2026-01-01T00:00:00Z')
        """,
        (json.dumps(decks_state), json.dumps(scenes)),
    )
    conn.commit()
    conn.close()


def test_normalize_stem_list_dedup_and_canonical_order() -> None:
    assert normalize_stem_list(["vocals", "melody", "bass", "drums"]) == ["drums", "instrumental", "vocals"]
    assert normalize_stem_list(["other", "bass"]) == ["instrumental"]
    assert normalize_stem_list(["melody", "drums"]) == ["drums", "instrumental"]


def test_audio_migration_sums_stems_protects_peaks_and_cleans_leftovers(tmp_path: Path) -> None:
    sr = 44100
    n = sr // 4
    t = np.linspace(0.0, 0.25, n, endpoint=False, dtype=np.float32)
    cache_dir = tmp_path / "stems_cache"

    # Track A: Normal summing (peak <= 0.99), slightly different lengths -> trims to min_len
    dir_a = cache_dir / "trk_normal"
    bass_a = np.stack([0.25 * np.sin(2 * np.pi * 60 * t)] * 2, axis=1)
    mel_a = np.stack([0.30 * np.sin(2 * np.pi * 440 * t[:-100])] * 2, axis=1)
    drums_a = np.stack([0.40 * np.sin(2 * np.pi * 100 * t)] * 2, axis=1)
    vocals_a = np.stack([0.20 * np.sin(2 * np.pi * 880 * t)] * 2, axis=1)
    _write_stereo(dir_a / "bass.flac", bass_a, sr)
    _write_stereo(dir_a / "melody.flac", mel_a, sr)
    _write_stereo(dir_a / "drums.flac", drums_a, sr)
    _write_stereo(dir_a / "vocals.flac", vocals_a, sr)

    # Track B: Hot sum peaking at 1.40 -> triggers uniform 0.99 / 1.40 scaling across inst, drums, vocals!
    dir_b = cache_dir / "trk_hot"
    bass_b = np.stack([0.70 * np.sin(2 * np.pi * 100 * t)] * 2, axis=1)
    mel_b = np.stack([0.70 * np.sin(2 * np.pi * 100 * t)] * 2, axis=1)  # in-phase -> sum peak = 1.40!
    drums_b = np.stack([0.60 * np.sin(2 * np.pi * 100 * t)] * 2, axis=1)
    vocals_b = np.stack([0.30 * np.sin(2 * np.pi * 100 * t)] * 2, axis=1)
    _write_stereo(dir_b / "bass.flac", bass_b, sr)
    _write_stereo(dir_b / "melody.flac", mel_b, sr)
    _write_stereo(dir_b / "drums.flac", drums_b, sr)
    _write_stereo(dir_b / "vocals.flac", vocals_b, sr)

    # Track C: Already migrated with leftover bass.wav -> should clean up leftover safely
    dir_c = cache_dir / "trk_leftover"
    inst_c = np.stack([0.2 * np.sin(2 * np.pi * 220 * t)] * 2, axis=1)
    _write_stereo(dir_c / "instrumental.flac", inst_c, sr)
    _write_stereo(dir_c / "bass.wav", bass_a, sr, fmt="WAV", subtype="PCM_16")

    # Track D: Already cleanly migrated -> skip
    dir_d = cache_dir / "trk_done"
    _write_stereo(dir_d / "drums.flac", drums_a, sr)
    _write_stereo(dir_d / "instrumental.flac", inst_c, sr)
    _write_stereo(dir_d / "vocals.flac", vocals_a, sr)

    rep = migrate_stems_cache(cache_dir, dry_run=False)
    assert rep.errors == []
    assert rep.tracks_converted == 2
    assert rep.tracks_peak_scaled == 1
    assert rep.leftovers_cleaned == 1
    assert rep.tracks_skipped == 1

    # Verify Track A exact sum & source cleanup
    assert (dir_a / "instrumental.flac").is_file()
    assert not (dir_a / "bass.flac").exists()
    assert not (dir_a / "melody.flac").exists()
    inst_a_out, sr_a = sf.read(str(dir_a / "instrumental.flac"), dtype="float32", always_2d=True)
    assert sr_a == sr
    assert inst_a_out.shape == (len(mel_a), 2)
    assert np.allclose(inst_a_out, bass_a[: len(mel_a)] + mel_a, atol=1e-4)

    # Verify Track B uniform peak scaling preserved exact relative stem ratios
    inst_b_out, _ = sf.read(str(dir_b / "instrumental.flac"), dtype="float32", always_2d=True)
    drums_b_out, _ = sf.read(str(dir_b / "drums.flac"), dtype="float32", always_2d=True)
    vocals_b_out, _ = sf.read(str(dir_b / "vocals.flac"), dtype="float32", always_2d=True)
    assert float(np.max(np.abs(inst_b_out))) <= 0.991
    expected_scale = 0.99 / float(np.max(np.abs(bass_b + mel_b)))
    assert np.allclose(inst_b_out, (bass_b + mel_b) * expected_scale, atol=1e-3)
    assert np.allclose(drums_b_out, drums_b * expected_scale, atol=1e-3)
    assert np.allclose(vocals_b_out, vocals_b * expected_scale, atol=1e-3)
    assert not (dir_b / "bass.flac").exists() and not (dir_b / "melody.flac").exists()

    # Verify Track C leftover removed while instrumental.flac remained intact
    assert (dir_c / "instrumental.flac").is_file()
    assert not (dir_c / "bass.wav").exists()

    # Re-run must be a clean no-op (idempotent)
    rep2 = migrate_stems_cache(cache_dir, dry_run=False)
    assert rep2.tracks_converted == 0
    assert rep2.leftovers_cleaned == 0
    assert rep2.tracks_skipped == 4
    assert rep2.bytes_saved == 0


def test_db_migration_preserves_mashup_sets_dedups_and_is_idempotent(tmp_path: Path) -> None:
    db_path = tmp_path / "library.db"
    _seed_legacy_4stem_db(db_path)

    # 1. Dry-run reports exact counts with ZERO disk modifications & no backup created
    before_bytes = db_path.read_bytes()
    dry_rep = migrate_sqlite_db(db_path, dry_run=True)
    assert dry_rep.backup_path is None
    assert dry_rep.loops_updated == 8
    assert dry_rep.loops_deduplicated == 2
    assert dry_rep.sets_updated == 1
    assert dry_rep.waveform_cache_dropped is True
    assert db_path.read_bytes() == before_bytes
    assert list(tmp_path.glob("*.backup_4stems_*")) == []

    # 2. Real migration creates backup and updates DB cleanly
    rep = migrate_sqlite_db(db_path, dry_run=False)
    assert rep.errors == []
    assert rep.backup_path is not None and rep.backup_path.is_file()
    assert rep.loops_updated == 8
    assert rep.loops_deduplicated == 2
    assert rep.sets_updated == 1
    assert rep.waveform_cache_dropped is True

    # Backup still has original 4-stem data intact
    bak_conn = sqlite3.connect(str(rep.backup_path))
    bak_stems = {r[0] for r in bak_conn.execute("SELECT DISTINCT stem_type FROM loops").fetchall()}
    assert bak_stems == {"drums", "bass", "melody", "vocals"}
    bak_conn.close()

    # Verify migrated DB contents
    conn = sqlite3.connect(str(db_path))
    conn.row_factory = sqlite3.Row
    rows = {r["id"]: dict(r) for r in conn.execute("SELECT * FROM loops").fetchall()}

    # Dedup checks:
    assert "lp_b_pin" in rows and "lp_m_hi" not in rows  # pinned beat higher energy
    assert "lp_b_ref" in rows and "lp_m_unref" not in rows  # referenced in mashup_sets kept!
    assert rows["lp_b_ref"]["is_pinned"] == 1  # propagated is_pinned from deleted sibling!
    assert "lp_b_both" in rows and "lp_m_both" in rows  # BOTH referenced -> BOTH kept!
    assert "lp_multi" in rows  # multi-stem NOT deduplicated
    assert "lp_custom" in rows  # custom audio_file_path NOT deduplicated

    # All bass/melody remapped to instrumental
    assert {r["stem_type"] for r in rows.values()} == {"drums", "instrumental", "vocals"}

    # active_stems_json remapped & ordered canonically
    assert json.loads(rows["lp_multi"]["active_stems_json"]) == ["drums", "instrumental", "vocals"]
    assert json.loads(rows["lp_b_pin"]["active_stems_json"]) == ["instrumental"]

    # prep_slot untouched!
    assert rows["lp_b_pin"]["prep_slot"] == 2
    assert rows["lp_b_ref"]["prep_slot"] == 5
    assert rows["lp_multi"]["prep_slot"] == 7
    assert rows["lp_custom"]["prep_slot"] == 9

    # slot_order re-sequenced contiguously 0..N-1 for instrumental
    inst_slots = sorted(r["slot_order"] for r in rows.values() if r["stem_type"] == "instrumental")
    assert inst_slots == list(range(len(inst_slots)))

    # mashup_sets JSON recursively remapped
    set_row = conn.execute("SELECT decks_state_json, scenes_json FROM mashup_sets WHERE id = 'set1'").fetchone()
    decks = json.loads(set_row["decks_state_json"])
    scenes = json.loads(set_row["scenes_json"])
    assert decks["meta"]["stem_type"] == "instrumental"
    assert decks["meta"]["active_stems"] == ["drums", "instrumental"]
    assert decks["meta"]["available_stems"] == ["drums", "instrumental", "vocals"]
    assert scenes[0]["slots"][0]["stem_type"] == "instrumental"
    assert scenes[0]["slots"][0]["active_stems"] == ["instrumental"]

    # Legacy 4-stem waveform_cache dropped
    wf_exists = conn.execute(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'waveform_cache'"
    ).fetchone()
    assert wf_exists is None

    # FTS5 lyrics search still works cleanly after updates & deletes
    fts_hits = conn.execute(
        "SELECT l.id FROM loops_fts JOIN loops l ON l.rowid = loops_fts.rowid WHERE loops_fts MATCH 'sun'"
    ).fetchall()
    assert [r[0] for r in fts_hits] == ["lp_vox"]
    conn.close()

    # 3. Second run is completely idempotent (0 changes)
    rep2 = migrate_sqlite_db(db_path, dry_run=False)
    assert rep2.errors == []
    assert rep2.loops_updated == 0
    assert rep2.loops_deduplicated == 0
    assert rep2.sets_updated == 0
    assert rep2.waveform_cache_dropped is False


def test_migrate_cli_dry_run_and_apply_json(tmp_path: Path) -> None:
    db_path = tmp_path / "library.db"
    cache_dir = tmp_path / "stems_cache"
    _seed_legacy_4stem_db(db_path)

    sr = 44100
    t = np.linspace(0.0, 0.1, sr // 10, endpoint=False, dtype=np.float32)
    arr = np.stack([0.2 * np.sin(2 * np.pi * 110 * t)] * 2, axis=1)
    _write_stereo(cache_dir / "trk1" / "bass.flac", arr, sr)
    _write_stereo(cache_dir / "trk1" / "melody.flac", arr, sr)

    # Dry-run via `python -m mashedup_ingest.migrate_3stems`
    dry_proc = subprocess.run(
        [
            sys.executable,
            "-m",
            "mashedup_ingest.migrate_3stems",
            "--db",
            str(db_path),
            "--stems-cache",
            str(cache_dir),
            "--dry-run",
            "--json",
        ],
        capture_output=True,
        text=True,
        check=True,
    )
    dry_json = json.loads(dry_proc.stdout)
    assert dry_json["dry_run"] is True
    assert dry_json["tracks_converted"] == 1
    assert dry_json["loops_updated"] == 8
    assert (cache_dir / "trk1" / "bass.flac").is_file()
    assert not (cache_dir / "trk1" / "instrumental.flac").exists()

    # Apply via `python -m mashedup_ingest.migrate_3stems`
    apply_proc = subprocess.run(
        [
            sys.executable,
            "-m",
            "mashedup_ingest.migrate_3stems",
            "--db",
            str(db_path),
            "--stems-cache",
            str(cache_dir),
        ],
        capture_output=True,
        text=True,
        check=True,
    )
    assert "APPLIED" in apply_proc.stdout
    assert "Tracks converted:       1" in apply_proc.stdout
    assert (cache_dir / "trk1" / "instrumental.flac").is_file()
    assert not (cache_dir / "trk1" / "bass.flac").exists()

    # Full end-to-end idempotent re-run
    rep_again = migrate_library_to_3stems(db_path, cache_dir, dry_run=False)
    assert rep_again.tracks_converted == 0
    assert rep_again.loops_updated == 0
    assert rep_again.loops_deduplicated == 0
    assert rep_again.sets_updated == 0
    assert rep_again.errors == []
