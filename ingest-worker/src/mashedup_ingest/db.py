"""SQLite persistence layer implementing the MashedUp schema + FTS5 lyric search."""

from __future__ import annotations

import json
import sqlite3
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from mashedup_ingest.models import BeatGrid, LoopRecord, Section, TrackRecord

SCHEMA_SQL = """
PRAGMA foreign_keys = ON;
PRAGMA journal_mode = WAL;

CREATE TABLE IF NOT EXISTS tracks (
    id TEXT PRIMARY KEY,
    file_path TEXT NOT NULL UNIQUE,
    title TEXT,
    artist TEXT,
    duration_sec REAL,
    avg_bpm REAL,
    musical_key TEXT,
    camelot_key TEXT,
    is_variable_bpm INTEGER DEFAULT 0,
    integrated_lufs REAL,
    stems_dir TEXT,
    analysis_status TEXT DEFAULT 'pending',
    created_at TEXT,
    last_touched_at TEXT
);

CREATE TABLE IF NOT EXISTS beatgrids (
    track_id TEXT PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
    beat_times_json TEXT NOT NULL,
    downbeat_indices_json TEXT NOT NULL,
    sections_json TEXT
);

CREATE TABLE IF NOT EXISTS loops (
    id TEXT PRIMARY KEY,
    track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    stem_type TEXT NOT NULL,
    slot_order INTEGER NOT NULL,
    label TEXT NOT NULL,
    lyrics_text TEXT,
    start_beat INTEGER NOT NULL,
    end_beat INTEGER NOT NULL,
    bar_count INTEGER NOT NULL,
    pickup_ms REAL DEFAULT 0.0,
    energy_score REAL NOT NULL,
    seam_score REAL NOT NULL,
    warp_mode TEXT DEFAULT 'beat_lock',
    is_pinned INTEGER DEFAULT 0,
    is_hidden INTEGER DEFAULT 0,
    section_index INTEGER
);

CREATE INDEX IF NOT EXISTS idx_loops_track_stem_slot
    ON loops(track_id, stem_type, slot_order);

CREATE VIRTUAL TABLE IF NOT EXISTS loops_fts USING fts5(
    loop_id UNINDEXED,
    track_id UNINDEXED,
    label,
    lyrics_text,
    content='loops',
    content_rowid='rowid',
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS loops_ai AFTER INSERT ON loops BEGIN
    INSERT INTO loops_fts(rowid, loop_id, track_id, label, lyrics_text)
    VALUES (new.rowid, new.id, new.track_id, new.label, COALESCE(new.lyrics_text, ''));
END;

CREATE TRIGGER IF NOT EXISTS loops_ad AFTER DELETE ON loops BEGIN
    INSERT INTO loops_fts(loops_fts, rowid, loop_id, track_id, label, lyrics_text)
    VALUES ('delete', old.rowid, old.id, old.track_id, old.label, COALESCE(old.lyrics_text, ''));
END;

CREATE TRIGGER IF NOT EXISTS loops_au AFTER UPDATE ON loops BEGIN
    INSERT INTO loops_fts(loops_fts, rowid, loop_id, track_id, label, lyrics_text)
    VALUES ('delete', old.rowid, old.id, old.track_id, old.label, COALESCE(old.lyrics_text, ''));
    INSERT INTO loops_fts(rowid, loop_id, track_id, label, lyrics_text)
    VALUES (new.rowid, new.id, new.track_id, new.label, COALESCE(new.lyrics_text, ''));
END;

CREATE TABLE IF NOT EXISTS mashup_sets (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    master_bpm REAL,
    master_camelot TEXT,
    decks_state_json TEXT NOT NULL,
    scenes_json TEXT NOT NULL,
    updated_at TEXT
);

CREATE TABLE IF NOT EXISTS app_settings (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS djay_file_cache (
    file_path TEXT PRIMARY KEY,
    avg_bpm REAL,
    is_variable_bpm INTEGER DEFAULT 0,
    musical_key TEXT,
    camelot_key TEXT,
    num_beats INTEGER DEFAULT 0,
    beat_times_json TEXT,
    downbeat_indices_json TEXT,
    had_manual_edits INTEGER DEFAULT 0,
    synced_at TEXT
);
"""


def utc_now_iso() -> str:
    return datetime.now(timezone.utc).isoformat(timespec="seconds")


class LibraryDB:
    """SQLite database access layer for MashedUp tracks, beatgrids, loops, and sets."""

    def __init__(self, db_path: Path | str) -> None:
        self.db_path = Path(db_path)
        self.db_path.parent.mkdir(parents=True, exist_ok=True)
        self._conn = sqlite3.connect(str(self.db_path))
        self._conn.row_factory = sqlite3.Row
        self._conn.execute("PRAGMA foreign_keys = ON;")
        self.init_schema()

    def close(self) -> None:
        self._conn.close()

    def __enter__(self) -> LibraryDB:
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.close()

    def init_schema(self) -> None:
        self._conn.executescript(SCHEMA_SQL)
        cols = {
            row["name"]
            for row in self._conn.execute("PRAGMA table_info(loops)").fetchall()
        }
        if "section_index" not in cols:
            self._conn.execute("ALTER TABLE loops ADD COLUMN section_index INTEGER")
        track_cols = {
            row["name"]
            for row in self._conn.execute("PRAGMA table_info(tracks)").fetchall()
        }
        if "integrated_lufs" not in track_cols:
            self._conn.execute("ALTER TABLE tracks ADD COLUMN integrated_lufs REAL")
        if "last_touched_at" not in track_cols:
            self._conn.execute("ALTER TABLE tracks ADD COLUMN last_touched_at TEXT")
        self._conn.commit()

    # ------------------------------------------------------------------
    # Tracks
    # ------------------------------------------------------------------
    def upsert_track(self, track: TrackRecord) -> None:
        now = utc_now_iso()
        created_at = track.created_at or now
        track.created_at = created_at
        self._conn.execute(
            """
            INSERT INTO tracks (
                id, file_path, title, artist, duration_sec, avg_bpm,
                musical_key, camelot_key, is_variable_bpm, integrated_lufs, stems_dir,
                analysis_status, created_at, last_touched_at
            )
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                file_path = excluded.file_path,
                title = excluded.title,
                artist = excluded.artist,
                duration_sec = excluded.duration_sec,
                avg_bpm = excluded.avg_bpm,
                musical_key = excluded.musical_key,
                camelot_key = excluded.camelot_key,
                is_variable_bpm = excluded.is_variable_bpm,
                integrated_lufs = COALESCE(excluded.integrated_lufs, tracks.integrated_lufs),
                stems_dir = excluded.stems_dir,
                analysis_status = excluded.analysis_status,
                last_touched_at = excluded.last_touched_at
            """,
            (
                track.id,
                track.file_path,
                track.title,
                track.artist,
                track.duration_sec,
                track.avg_bpm,
                track.musical_key,
                track.camelot_key,
                int(track.is_variable_bpm),
                track.integrated_lufs,
                track.stems_dir,
                track.analysis_status,
                created_at,
                now,
            ),
        )
        self._conn.commit()

    def set_track_status(self, track_id: str, status: str) -> None:
        self._conn.execute(
            "UPDATE tracks SET analysis_status = ? WHERE id = ?",
            (status, track_id),
        )
        self._conn.commit()

    def get_track(self, track_id: str) -> TrackRecord | None:
        row = self._conn.execute("SELECT * FROM tracks WHERE id = ?", (track_id,)).fetchone()
        return self._row_to_track(row) if row else None

    def get_track_by_path(self, file_path: str | Path) -> TrackRecord | None:
        resolved = str(Path(file_path).resolve())
        row = self._conn.execute("SELECT * FROM tracks WHERE file_path = ?", (resolved,)).fetchone()
        return self._row_to_track(row) if row else None

    def list_tracks(self) -> list[TrackRecord]:
        rows = self._conn.execute(
            "SELECT * FROM tracks ORDER BY created_at DESC, title ASC"
        ).fetchall()
        return [self._row_to_track(r) for r in rows]

    def delete_track(self, track_id: str) -> None:
        self._conn.execute("DELETE FROM tracks WHERE id = ?", (track_id,))
        self._conn.commit()

    @staticmethod
    def _row_to_track(row: sqlite3.Row) -> TrackRecord:
        return TrackRecord(
            id=row["id"],
            file_path=row["file_path"],
            title=row["title"],
            artist=row["artist"],
            duration_sec=float(row["duration_sec"] or 0.0),
            avg_bpm=float(row["avg_bpm"]) if row["avg_bpm"] is not None else None,
            musical_key=row["musical_key"],
            camelot_key=row["camelot_key"],
            is_variable_bpm=int(row["is_variable_bpm"] or 0),
            integrated_lufs=(
                float(row["integrated_lufs"])
                if "integrated_lufs" in row.keys() and row["integrated_lufs"] is not None
                else None
            ),
            stems_dir=row["stems_dir"],
            analysis_status=row["analysis_status"] or "pending",
            created_at=row["created_at"],
        )

    # ------------------------------------------------------------------
    # Beatgrids
    # ------------------------------------------------------------------
    def save_beatgrid(self, track_id: str, beatgrid: BeatGrid) -> None:
        beat_times_json = json.dumps([round(float(t), 5) for t in beatgrid.beat_times])
        downbeats_json = json.dumps([int(i) for i in beatgrid.downbeat_indices])
        sections_json = json.dumps([s.to_dict() for s in beatgrid.sections])
        self._conn.execute(
            """
            INSERT INTO beatgrids (track_id, beat_times_json, downbeat_indices_json, sections_json)
            VALUES (?, ?, ?, ?)
            ON CONFLICT(track_id) DO UPDATE SET
                beat_times_json = excluded.beat_times_json,
                downbeat_indices_json = excluded.downbeat_indices_json,
                sections_json = excluded.sections_json
            """,
            (track_id, beat_times_json, downbeats_json, sections_json),
        )
        self._conn.commit()

    def get_beatgrid(self, track_id: str) -> BeatGrid | None:
        row = self._conn.execute(
            "SELECT * FROM beatgrids WHERE track_id = ?", (track_id,)
        ).fetchone()
        if not row:
            return None
        beat_times = [float(x) for x in json.loads(row["beat_times_json"])]
        downbeats = [int(x) for x in json.loads(row["downbeat_indices_json"])]
        raw_sections = json.loads(row["sections_json"]) if row["sections_json"] else []
        sections = [Section.from_dict(s) for s in raw_sections]
        track = self.get_track(track_id)
        avg_bpm = track.avg_bpm if (track and track.avg_bpm) else 120.0
        is_var = bool(track.is_variable_bpm) if track else False
        return BeatGrid(
            beat_times=beat_times,
            downbeat_indices=downbeats,
            sections=sections,
            avg_bpm=avg_bpm,
            is_variable_bpm=is_var,
        )

    # ------------------------------------------------------------------
    # Loops & FTS5 Lyric Search
    # ------------------------------------------------------------------
    def replace_loops(
        self,
        track_id: str,
        loops: list[LoopRecord],
        preserve_pinned: bool = True,
    ) -> list[LoopRecord]:
        """Replace loops for a track while optionally preserving user-pinned slots."""
        pinned_by_stem: dict[str, list[LoopRecord]] = {}
        if preserve_pinned:
            existing_pinned = self._conn.execute(
                "SELECT * FROM loops WHERE track_id = ? AND is_pinned = 1 ORDER BY stem_type, slot_order",
                (track_id,),
            ).fetchall()
            for r in existing_pinned:
                rec = self._row_to_loop(r)
                pinned_by_stem.setdefault(rec.stem_type, []).append(rec)
            self._conn.execute(
                "DELETE FROM loops WHERE track_id = ? AND is_pinned = 0",
                (track_id,),
            )
        else:
            self._conn.execute("DELETE FROM loops WHERE track_id = ?", (track_id,))

        inserted: list[LoopRecord] = []
        # Group incoming loops by stem and assign free slots around pinned slots
        incoming_by_stem: dict[str, list[LoopRecord]] = {}
        for loop in loops:
            incoming_by_stem.setdefault(loop.stem_type, []).append(loop)

        for stem_type, stem_loops in incoming_by_stem.items():
            pinned = pinned_by_stem.get(stem_type, [])
            occupied = {p.slot_order for p in pinned}
            free_slots = [s for s in range(8) if s not in occupied]
            for loop, slot in zip(stem_loops, free_slots):
                loop.slot_order = slot
                self._conn.execute(
                    """
                    INSERT INTO loops (
                        id, track_id, stem_type, slot_order, label, lyrics_text,
                        start_beat, end_beat, bar_count, pickup_ms, energy_score,
                        seam_score, warp_mode, is_pinned, is_hidden, section_index
                    )
                    VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                    """,
                    (
                        loop.id,
                        track_id,
                        loop.stem_type,
                        int(loop.slot_order),
                        loop.label,
                        loop.lyrics_text,
                        int(loop.start_beat),
                        int(loop.end_beat),
                        int(loop.bar_count),
                        float(loop.pickup_ms),
                        float(loop.energy_score),
                        float(loop.seam_score),
                        loop.warp_mode,
                        int(loop.is_pinned),
                        int(loop.is_hidden),
                        int(loop.section_index) if loop.section_index is not None else None,
                    ),
                )
                inserted.append(loop)

        self._conn.execute(
            "UPDATE tracks SET last_touched_at = ? WHERE id = ?",
            (utc_now_iso(), track_id),
        )
        self._conn.commit()
        return self.get_loops(track_id)

    def get_loops(self, track_id: str, stem_type: str | None = None) -> list[LoopRecord]:
        if stem_type:
            rows = self._conn.execute(
                """
                SELECT * FROM loops
                WHERE track_id = ? AND stem_type = ?
                ORDER BY slot_order ASC
                """,
                (track_id, stem_type),
            ).fetchall()
        else:
            rows = self._conn.execute(
                """
                SELECT * FROM loops
                WHERE track_id = ?
                ORDER BY stem_type ASC, slot_order ASC
                """,
                (track_id,),
            ).fetchall()
        return [self._row_to_loop(r) for r in rows]

    def pin_loop(self, loop_id: str, pinned: bool = True) -> None:
        self._conn.execute(
            "UPDATE loops SET is_pinned = ? WHERE id = ?",
            (1 if pinned else 0, loop_id),
        )
        self._conn.commit()

    def search_lyrics(self, query: str, limit: int = 25) -> list[dict[str, Any]]:
        """Full-text FTS5 search over vocal loop lyrics & labels."""
        clean_query = query.strip()
        if not clean_query:
            return []
        rows = self._conn.execute(
            """
            SELECT
                l.*,
                t.title AS track_title,
                t.artist AS track_artist,
                t.avg_bpm AS track_bpm,
                t.camelot_key AS track_camelot,
                bm25(loops_fts) AS rank
            FROM loops_fts
            JOIN loops l ON l.rowid = loops_fts.rowid
            JOIN tracks t ON t.id = l.track_id
            WHERE loops_fts MATCH ?
            ORDER BY rank ASC
            LIMIT ?
            """,
            (clean_query, limit),
        ).fetchall()
        return [dict(r) for r in rows]

    @staticmethod
    def _row_to_loop(row: sqlite3.Row) -> LoopRecord:
        sec_idx_val = row["section_index"] if "section_index" in row.keys() else None
        return LoopRecord(
            id=row["id"],
            track_id=row["track_id"],
            stem_type=row["stem_type"],
            slot_order=int(row["slot_order"]),
            label=row["label"],
            lyrics_text=row["lyrics_text"],
            start_beat=int(row["start_beat"]),
            end_beat=int(row["end_beat"]),
            bar_count=int(row["bar_count"]),
            pickup_ms=float(row["pickup_ms"] or 0.0),
            energy_score=float(row["energy_score"]),
            seam_score=float(row["seam_score"]),
            warp_mode=row["warp_mode"] or "beat_lock",
            is_pinned=int(row["is_pinned"] or 0),
            is_hidden=int(row["is_hidden"] or 0),
            section_index=int(sec_idx_val) if sec_idx_val is not None else None,
        )

    # ------------------------------------------------------------------
    # Mashup Sets
    # ------------------------------------------------------------------
    def save_mashup_set(
        self,
        set_id: str,
        name: str,
        master_bpm: float | None,
        master_camelot: str | None,
        decks_state: dict[str, Any],
        scenes: list[dict[str, Any]],
    ) -> None:
        self._conn.execute(
            """
            INSERT INTO mashup_sets (
                id, name, master_bpm, master_camelot, decks_state_json, scenes_json, updated_at
            )
            VALUES (?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                master_bpm = excluded.master_bpm,
                master_camelot = excluded.master_camelot,
                decks_state_json = excluded.decks_state_json,
                scenes_json = excluded.scenes_json,
                updated_at = excluded.updated_at
            """,
            (
                set_id,
                name,
                master_bpm,
                master_camelot,
                json.dumps(decks_state),
                json.dumps(scenes),
                utc_now_iso(),
            ),
        )
        self._conn.commit()

    def get_mashup_set(self, set_id: str) -> dict[str, Any] | None:
        row = self._conn.execute("SELECT * FROM mashup_sets WHERE id = ?", (set_id,)).fetchone()
        if not row:
            return None
        return {
            "id": row["id"],
            "name": row["name"],
            "master_bpm": row["master_bpm"],
            "master_camelot": row["master_camelot"],
            "decks_state": json.loads(row["decks_state_json"]),
            "scenes": json.loads(row["scenes_json"]),
            "updated_at": row["updated_at"],
        }

    # ------------------------------------------------------------------
    # djay Pro File Cache (BPM, Camelot Key & Beatgrid for My Files browser)
    # ------------------------------------------------------------------
    def get_library_folders(self) -> list[str]:
        try:
            row = self._conn.execute(
                "SELECT value_json FROM app_settings WHERE key = 'library_folders_v1'"
            ).fetchone()
            if not row:
                return []
            val = json.loads(row["value_json"])
            return [str(x) for x in val if isinstance(x, str)] if isinstance(val, list) else []
        except sqlite3.OperationalError:
            return []

    def list_cached_file_metas(self) -> list[dict[str, Any]]:
        try:
            rows = self._conn.execute(
                "SELECT file_path, title, artist, duration_sec FROM file_meta_cache"
            ).fetchall()
            return [dict(r) for r in rows]
        except sqlite3.OperationalError:
            return []

    def upsert_djay_file_cache_batch(self, records: list[tuple[Any, ...]]) -> int:
        if not records:
            return 0
        self._conn.executemany(
            """
            INSERT INTO djay_file_cache (
                file_path, avg_bpm, is_variable_bpm, musical_key, camelot_key,
                num_beats, beat_times_json, downbeat_indices_json, had_manual_edits, synced_at
            )
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(file_path) DO UPDATE SET
                avg_bpm = excluded.avg_bpm,
                is_variable_bpm = excluded.is_variable_bpm,
                musical_key = excluded.musical_key,
                camelot_key = excluded.camelot_key,
                num_beats = excluded.num_beats,
                beat_times_json = excluded.beat_times_json,
                downbeat_indices_json = excluded.downbeat_indices_json,
                had_manual_edits = excluded.had_manual_edits,
                synced_at = excluded.synced_at
            """,
            records,
        )
        self._conn.commit()
        return len(records)

    # ------------------------------------------------------------------
    # App Settings (shared with Tauri desktop backend)
    # ------------------------------------------------------------------
    def get_setting(self, key: str) -> str | None:
        row = self._conn.execute(
            "SELECT value_json FROM app_settings WHERE key = ?",
            (key,),
        ).fetchone()
        return str(row["value_json"]) if row else None

    def set_setting(self, key: str, value_json: str) -> None:
        self._conn.execute(
            """
            INSERT INTO app_settings (key, value_json) VALUES (?, ?)
            ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json
            """,
            (key, value_json),
        )
        self._conn.commit()
