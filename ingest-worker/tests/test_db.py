"""Tests for SQLite schema, FTS5 lyrics index, cascade deletes, and pinned loop preservation."""

from __future__ import annotations

from pathlib import Path

from mashedup_ingest.db import LibraryDB
from mashedup_ingest.models import BeatGrid, LoopRecord, Section, TrackRecord


def test_schema_crud_and_fts5_search(tmp_path: Path) -> None:
    db_path = tmp_path / "library.db"
    with LibraryDB(db_path) as db:
        track = TrackRecord(
            id="trk_001",
            file_path="/music/sunshine.flac",
            title="Feel The Sun",
            artist="MashedUp Demo",
            duration_sec=180.5,
            avg_bpm=124.0,
            musical_key="A minor",
            camelot_key="8A",
            is_variable_bpm=0,
            stems_dir="/cache/trk_001",
            analysis_status="ready",
        )
        db.upsert_track(track)

        bg = BeatGrid(
            beat_times=[0.0, 0.5, 1.0, 1.5, 2.0],
            downbeat_indices=[0, 4],
            sections=[Section("chorus", 0, 4, 0.0, 2.0)],
            avg_bpm=120.0,
        )
        db.save_beatgrid("trk_001", bg)

        loops = [
            LoopRecord(
                id="lp_d0",
                track_id="trk_001",
                stem_type="drums",
                slot_order=0,
                label="Kick Only · 8b",
                start_beat=0,
                end_beat=32,
                bar_count=8,
                energy_score=0.25,
                seam_score=0.91,
            ),
            LoopRecord(
                id="lp_v0",
                track_id="trk_001",
                stem_type="vocals",
                slot_order=0,
                label='"Feel the sun" · 2b',
                lyrics_text="Feel the sun all night",
                start_beat=32,
                end_beat=40,
                bar_count=2,
                pickup_ms=195.0,
                energy_score=0.82,
                seam_score=0.94,
            ),
        ]
        db.replace_loops("trk_001", loops)

        # Verify track & beatgrid round-trip
        loaded_track = db.get_track("trk_001")
        assert loaded_track is not None
        assert loaded_track.camelot_key == "8A"
        assert loaded_track.analysis_status == "ready"

        loaded_bg = db.get_beatgrid("trk_001")
        assert loaded_bg is not None
        assert loaded_bg.downbeat_indices == [0, 4]
        assert loaded_bg.sections[0].label == "chorus"

        # Verify FTS5 lyrics search works immediately via trigger
        hits = db.search_lyrics("sun night")
        assert len(hits) == 1
        assert hits[0]["id"] == "lp_v0"
        assert hits[0]["track_camelot"] == "8A"
        assert hits[0]["pickup_ms"] == 195.0

        # Verify mashup_sets persistence
        db.save_mashup_set(
            set_id="set_01",
            name="Friday Club Set",
            master_bpm=126.0,
            master_camelot="8A",
            decks_state={"A": {"drums": "lp_d0"}},
            scenes=[{"name": "Peak", "active": {"A": ["drums", "vocals"]}}],
        )
        mset = db.get_mashup_set("set_01")
        assert mset is not None
        assert mset["name"] == "Friday Club Set"
        assert mset["scenes"][0]["name"] == "Peak"

        # Verify cascade delete cleans up beatgrid, loops, and FTS5 index
        db.delete_track("trk_001")
        assert db.get_beatgrid("trk_001") is None
        assert db.get_loops("trk_001") == []
        assert db.search_lyrics("sun") == []


def test_pinned_loops_preserved_on_reanalysis(tmp_path: Path) -> None:
    with LibraryDB(tmp_path / "library.db") as db:
        db.upsert_track(TrackRecord(id="trk_pin", file_path="/music/pin.flac", analysis_status="ready"))
        initial = [
            LoopRecord(
                id="lp_keep",
                track_id="trk_pin",
                stem_type="drums",
                slot_order=0,
                label="User Favorite · 8b",
                start_beat=0,
                end_beat=32,
                bar_count=8,
                energy_score=0.5,
                seam_score=0.95,
                is_pinned=1,
            ),
            LoopRecord(
                id="lp_drop",
                track_id="trk_pin",
                stem_type="drums",
                slot_order=1,
                label="Old Drop · 8b",
                start_beat=32,
                end_beat=64,
                bar_count=8,
                energy_score=0.9,
                seam_score=0.8,
                is_pinned=0,
            ),
        ]
        db.replace_loops("trk_pin", initial, preserve_pinned=False)

        # Re-analyze with fresh unpinned loops
        fresh = [
            LoopRecord(
                id="lp_new_0",
                track_id="trk_pin",
                stem_type="drums",
                slot_order=0,
                label="Fresh Minimal · 8b",
                start_beat=0,
                end_beat=32,
                bar_count=8,
                energy_score=0.2,
                seam_score=0.85,
            )
        ]
        after = db.replace_loops("trk_pin", fresh, preserve_pinned=True)
        ids = {lp.id: lp.slot_order for lp in after}
        assert "lp_keep" in ids
        assert ids["lp_keep"] == 0  # pinned slot stays untouched
        assert ids["lp_new_0"] == 1  # fresh loop fills next free slot
        assert "lp_drop" not in ids
