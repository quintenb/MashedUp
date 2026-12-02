"""Safe, atomic, idempotent migration from 4 stems (drums/bass/melody/vocals) to 3 stems (drums/instrumental/vocals).

Usage:
    python -m mashedup_ingest.migrate_3stems --db data/library.db --stems-cache stems_cache [--dry-run]
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass, field
from datetime import datetime
import json
import os
from pathlib import Path
import sqlite3
import sys
from typing import Any
import uuid

import librosa
import numpy as np
import soundfile as sf

CANONICAL_STEM_ORDER: tuple[str, ...] = ("drums", "instrumental", "vocals")
_LEGACY_TO_INSTRUMENTAL: frozenset[str] = frozenset({"bass", "melody", "other"})
_AUDIO_EXTS: tuple[str, ...] = (".flac", ".wav")
_PEAK_LIMIT: float = 0.99


@dataclass(slots=True)
class MigrationReport:
    """Summary metrics returned by `migrate_library_to_3stems`."""

    dry_run: bool = False
    backup_path: Path | None = None
    tracks_converted: int = 0
    tracks_skipped: int = 0
    leftovers_cleaned: int = 0
    tracks_peak_scaled: int = 0
    bytes_saved: int = 0
    loops_updated: int = 0
    loops_deduplicated: int = 0
    sets_updated: int = 0
    waveform_cache_dropped: bool = False
    errors: list[str] = field(default_factory=list)

    def to_dict(self) -> dict[str, Any]:
        return {
            "dry_run": self.dry_run,
            "backup_path": str(self.backup_path) if self.backup_path is not None else None,
            "tracks_converted": self.tracks_converted,
            "tracks_skipped": self.tracks_skipped,
            "leftovers_cleaned": self.leftovers_cleaned,
            "tracks_peak_scaled": self.tracks_peak_scaled,
            "bytes_saved": self.bytes_saved,
            "loops_updated": self.loops_updated,
            "loops_deduplicated": self.loops_deduplicated,
            "sets_updated": self.sets_updated,
            "waveform_cache_dropped": self.waveform_cache_dropped,
            "errors": list(self.errors),
        }


# ---------------------------------------------------------------------------
# Stem name / JSON normalization helpers
# ---------------------------------------------------------------------------


def normalize_stem_name(raw: str) -> str:
    """Map legacy `bass`/`melody`/`other` stem names to `instrumental`."""
    low = raw.strip().lower()
    if low in _LEGACY_TO_INSTRUMENTAL:
        return "instrumental"
    return low


def normalize_stem_list(items: list[Any]) -> list[Any]:
    """Map `bass`/`melody`/`other` -> `instrumental` and deduplicate in canonical 3-stem order."""
    mapped_known: set[str] = set()
    extras: list[Any] = []
    seen_extras: set[str] = set()

    for item in items:
        if isinstance(item, str):
            norm = normalize_stem_name(item)
            if norm in CANONICAL_STEM_ORDER:
                mapped_known.add(norm)
            elif norm and norm not in seen_extras:
                seen_extras.add(norm)
                extras.append(item)
        else:
            extras.append(item)

    ordered: list[Any] = [st for st in CANONICAL_STEM_ORDER if st in mapped_known]
    ordered.extend(extras)
    return ordered


def _collect_referenced_loop_ids(obj: Any, known_loop_ids: set[str], out: set[str]) -> None:
    """Recursively collect every loop ID referenced anywhere in a mashup set JSON blob."""
    if isinstance(obj, str):
        if obj in known_loop_ids:
            out.add(obj)
        return
    if isinstance(obj, list):
        for elem in obj:
            _collect_referenced_loop_ids(elem, known_loop_ids, out)
        return
    if isinstance(obj, dict):
        for k, v in obj.items():
            if k in ("loop_id", "loopId") and isinstance(v, str) and v:
                out.add(v)
            _collect_referenced_loop_ids(v, known_loop_ids, out)


def _rewrite_mashup_json(obj: Any) -> Any:
    """Recursively remap stem types and stem arrays inside mashup set JSON structures."""
    if isinstance(obj, list):
        return [_rewrite_mashup_json(elem) for elem in obj]
    if isinstance(obj, dict):
        new_dict: dict[str, Any] = {}
        for k, v in obj.items():
            if k in ("stem_type", "stemType") and isinstance(v, str):
                new_dict[k] = normalize_stem_name(v)
            elif k in ("active_stems", "activeStems", "available_stems", "availableStems") and isinstance(v, list):
                new_dict[k] = normalize_stem_list(v)
            else:
                new_dict[k] = _rewrite_mashup_json(v)
        return new_dict
    return obj


# ---------------------------------------------------------------------------
# Stems cache audio migration
# ---------------------------------------------------------------------------


def _find_stem_files(track_dir: Path, base_name: str) -> list[Path]:
    found: list[Path] = []
    for ext in _AUDIO_EXTS:
        p = track_dir / f"{base_name}{ext}"
        if p.is_file():
            found.append(p)
    return found


def _read_stereo_float32(path: Path) -> tuple[np.ndarray, int]:
    arr, sr = sf.read(str(path), dtype="float32", always_2d=True)
    if arr.shape[1] == 1:
        arr = np.repeat(arr, 2, axis=1)
    elif arr.shape[1] > 2:
        arr = arr[:, :2]
    return np.ascontiguousarray(arr, dtype=np.float32), int(sr)


def _resample_stereo(arr: np.ndarray, orig_sr: int, target_sr: int) -> np.ndarray:
    if orig_sr == target_sr or arr.size == 0:
        return arr
    chans = [
        librosa.resample(arr[:, ch], orig_sr=orig_sr, target_sr=target_sr)
        for ch in range(arr.shape[1])
    ]
    return np.ascontiguousarray(np.stack(chans, axis=1), dtype=np.float32)


def _write_audio_atomic(
    arr: np.ndarray,
    sr: int,
    dst: Path,
    *,
    fmt: str = "FLAC",
    subtype: str = "PCM_24",
) -> None:
    """Write audio to a sibling temp file, verify with `sf.info()`, and atomically `os.replace()`."""
    ext = dst.suffix or (".flac" if fmt.upper() == "FLAC" else ".wav")
    tmp_path = dst.parent / f".{dst.stem}.{uuid.uuid4().hex[:8]}.tmp{ext}"
    try:
        sf.write(str(tmp_path), arr, sr, format=fmt, subtype=subtype)
        info = sf.info(str(tmp_path))
        if info.frames <= 0 or info.frames != arr.shape[0]:
            raise RuntimeError(
                f"Audio verification failed for {tmp_path.name}: expected {arr.shape[0]} frames, got {info.frames}"
            )
        os.replace(tmp_path, dst)
    except Exception:
        try:
            if tmp_path.exists():
                tmp_path.unlink()
        except OSError:
            pass
        raise


def _is_valid_audio_file(path: Path) -> bool:
    if not path.is_file() or path.stat().st_size == 0:
        return False
    try:
        info = sf.info(str(path))
        return info.frames > 0
    except Exception:
        return False


def _scale_sibling_stem_atomic(path: Path, scale: float) -> int:
    """Scale an existing sibling stem (`drums` or `vocals`) atomically; return size delta."""
    old_size = path.stat().st_size
    info = sf.info(str(path))
    arr, sr = _read_stereo_float32(path)
    scaled = np.ascontiguousarray(arr * np.float32(scale), dtype=np.float32)
    fmt = "FLAC" if path.suffix.lower() == ".flac" else (info.format or "WAV")
    subtype = "PCM_24" if fmt == "FLAC" else (info.subtype or "PCM_24")
    _write_audio_atomic(scaled, sr, path, fmt=fmt, subtype=subtype)
    new_size = path.stat().st_size
    return old_size - new_size


def migrate_stems_cache(
    stems_cache_dir: Path,
    *,
    dry_run: bool = False,
    report: MigrationReport | None = None,
) -> MigrationReport:
    """Convert cached 4-stem track folders (`bass` + `melody`) into 3-stem (`instrumental.flac`)."""
    rep = report or MigrationReport(dry_run=dry_run)
    if not stems_cache_dir.is_dir():
        return rep

    for track_dir in sorted(p for p in stems_cache_dir.iterdir() if p.is_dir()):
        if track_dir.name.startswith("."):
            continue

        try:
            inst_flac = track_dir / "instrumental.flac"
            bass_files = _find_stem_files(track_dir, "bass")
            melody_files = _find_stem_files(track_dir, "melody")
            leftover_files = bass_files + melody_files
            inst_valid = _is_valid_audio_file(inst_flac)

            # Case 1: Already migrated cleanly -> skip
            if inst_valid and not leftover_files:
                rep.tracks_skipped += 1
                continue

            # Case 2: instrumental.flac exists & valid, but leftover bass/melody remain -> clean up safely
            if inst_valid and leftover_files:
                leftover_bytes = sum(p.stat().st_size for p in leftover_files)
                if not dry_run:
                    for old_p in leftover_files:
                        old_p.unlink()
                rep.leftovers_cleaned += 1
                rep.bytes_saved += leftover_bytes
                continue

            # Case 3: No valid instrumental.flac and no bass/melody sources -> skip
            if not leftover_files:
                rep.tracks_skipped += 1
                continue

            # Case 4: Convert bass and/or melody into instrumental.flac
            bass_src = bass_files[0] if bass_files else None
            melody_src = melody_files[0] if melody_files else None

            bass_arr: np.ndarray | None = None
            melody_arr: np.ndarray | None = None
            sr: int = 44100

            if bass_src is not None:
                bass_arr, sr = _read_stereo_float32(bass_src)
            if melody_src is not None:
                mel_arr, mel_sr = _read_stereo_float32(melody_src)
                if bass_arr is not None:
                    if mel_sr != sr:
                        mel_arr = _resample_stereo(mel_arr, mel_sr, sr)
                    melody_arr = mel_arr
                else:
                    melody_arr = mel_arr
                    sr = mel_sr

            if bass_arr is not None and melody_arr is not None:
                min_len = min(bass_arr.shape[0], melody_arr.shape[0])
                inst = np.ascontiguousarray(
                    bass_arr[:min_len] + melody_arr[:min_len], dtype=np.float32
                )
            elif bass_arr is not None:
                inst = bass_arr
            elif melody_arr is not None:
                inst = melody_arr
            else:
                rep.tracks_skipped += 1
                continue

            peak = float(np.max(np.abs(inst))) if inst.size else 0.0
            needs_scale = peak > _PEAK_LIMIT
            scale = (_PEAK_LIMIT / peak) if needs_scale else 1.0

            if dry_run:
                rep.tracks_converted += 1
                if needs_scale:
                    rep.tracks_peak_scaled += 1
                continue

            size_delta = 0
            if needs_scale:
                inst = np.ascontiguousarray(inst * np.float32(scale), dtype=np.float32)
                for sibling_base in ("drums", "vocals"):
                    for sib_path in _find_stem_files(track_dir, sibling_base):
                        size_delta += _scale_sibling_stem_atomic(sib_path, scale)
                rep.tracks_peak_scaled += 1

            old_bytes = sum(p.stat().st_size for p in leftover_files)
            _write_audio_atomic(inst, sr, inst_flac, fmt="FLAC", subtype="PCM_24")

            # Verify final file before removing source stems
            if not _is_valid_audio_file(inst_flac):
                raise RuntimeError(f"Written instrumental.flac failed verification: {inst_flac}")

            new_bytes = inst_flac.stat().st_size
            for old_p in leftover_files:
                old_p.unlink()

            rep.tracks_converted += 1
            rep.bytes_saved += (old_bytes - new_bytes) + size_delta
        except Exception as exc:
            rep.errors.append(f"stems_cache/{track_dir.name}: {exc}")

    return rep


# ---------------------------------------------------------------------------
# SQLite database migration
# ---------------------------------------------------------------------------


def _table_exists(conn: sqlite3.Connection, table_name: str) -> bool:
    row = conn.execute(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?",
        (table_name,),
    ).fetchone()
    return row is not None


def _table_columns(conn: sqlite3.Connection, table_name: str) -> set[str]:
    return {
        str(row[1])
        for row in conn.execute(f"PRAGMA table_info({table_name})").fetchall()
    }


def create_sqlite_backup(db_path: Path, timestamp: str | None = None) -> Path:
    """Create a consistent SQLite backup using `sqlite3.Connection.backup()`."""
    ts = timestamp or datetime.now().strftime("%Y%m%d_%H%M%S")
    backup_path = db_path.with_name(f"{db_path.name}.backup_4stems_{ts}")
    counter = 1
    while backup_path.exists():
        backup_path = db_path.with_name(f"{db_path.name}.backup_4stems_{ts}_{counter}")
        counter += 1

    src = sqlite3.connect(str(db_path))
    dst = sqlite3.connect(str(backup_path))
    try:
        src.backup(dst)
        dst.commit()
    finally:
        dst.close()
        src.close()
    return backup_path


def _copy_db_to_memory(db_path: Path) -> sqlite3.Connection:
    """Copy `db_path` into an in-memory SQLite connection via `backup()` with zero disk writes."""
    mem = sqlite3.connect(":memory:")
    try:
        src = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
    except sqlite3.OperationalError:
        src = sqlite3.connect(str(db_path))
    try:
        src.backup(mem)
    finally:
        src.close()
    return mem


def _is_pure_instrumental_active_stems(raw_active_stems: Any) -> bool:
    if raw_active_stems is None:
        return True
    if isinstance(raw_active_stems, str):
        stripped = raw_active_stems.strip()
        if not stripped:
            return True
        try:
            parsed = json.loads(stripped)
        except Exception:
            return False
        if isinstance(parsed, list):
            return parsed == ["instrumental"]
    return False


def _migrate_sqlite_connection(conn: sqlite3.Connection, rep: MigrationReport) -> None:
    """Execute the 3-stem SQLite schema/data migration transactionally on `conn`."""
    conn.row_factory = sqlite3.Row
    conn.execute("PRAGMA foreign_keys = ON;")

    has_loops = _table_exists(conn, "loops")
    has_sets = _table_exists(conn, "mashup_sets")
    has_wf_cache = _table_exists(conn, "waveform_cache")

    referenced_loop_ids: set[str] = set()
    known_loop_ids: set[str] = set()
    if has_loops:
        known_loop_ids = {
            str(r["id"]) for r in conn.execute("SELECT id FROM loops").fetchall()
        }

    set_rows: list[sqlite3.Row] = []
    if has_sets:
        set_rows = conn.execute(
            "SELECT id, decks_state_json, scenes_json FROM mashup_sets"
        ).fetchall()
        for row in set_rows:
            for col in ("decks_state_json", "scenes_json"):
                raw = row[col]
                if not raw:
                    continue
                try:
                    parsed = json.loads(raw)
                except Exception:
                    continue
                _collect_referenced_loop_ids(parsed, known_loop_ids, referenced_loop_ids)

    updated_loop_ids: set[str] = set()
    affected_track_stems: set[tuple[str, str]] = set()

    with conn:
        if has_loops:
            loop_cols = _table_columns(conn, "loops")
            has_active_stems = "active_stems_json" in loop_cols
            has_audio_file_path = "audio_file_path" in loop_cols

            # 1. Remap loops.stem_type: 'bass' | 'melody' -> 'instrumental'
            legacy_rows = conn.execute(
                "SELECT id FROM loops WHERE lower(stem_type) IN ('bass', 'melody')"
            ).fetchall()
            for r in legacy_rows:
                updated_loop_ids.add(str(r["id"]))
            if legacy_rows:
                conn.execute(
                    "UPDATE loops SET stem_type = 'instrumental' WHERE lower(stem_type) IN ('bass', 'melody')"
                )

            # 2. Remap loops.active_stems_json (if column exists)
            if has_active_stems:
                active_rows = conn.execute(
                    "SELECT id, active_stems_json FROM loops WHERE active_stems_json IS NOT NULL"
                ).fetchall()
                for r in active_rows:
                    raw_val = r["active_stems_json"]
                    if not raw_val:
                        continue
                    try:
                        parsed = json.loads(raw_val)
                    except Exception:
                        continue
                    if not isinstance(parsed, list):
                        continue
                    normalized = normalize_stem_list(parsed)
                    if normalized != parsed:
                        conn.execute(
                            "UPDATE loops SET active_stems_json = ? WHERE id = ?",
                            (json.dumps(normalized), r["id"]),
                        )
                        updated_loop_ids.add(str(r["id"]))

            rep.loops_updated = len(updated_loop_ids)

            # 3. Deduplicate pure-instrumental sibling loops on identical (track_id, start_beat, end_beat)
            select_cols = ["id", "track_id", "stem_type", "slot_order", "start_beat", "end_beat", "energy_score", "is_pinned"]
            if has_active_stems:
                select_cols.append("active_stems_json")
            if has_audio_file_path:
                select_cols.append("audio_file_path")

            inst_rows = conn.execute(
                f"SELECT {', '.join(select_cols)} FROM loops WHERE stem_type = 'instrumental'"
            ).fetchall()

            groups: dict[tuple[str, int, int], list[sqlite3.Row]] = {}
            for r in inst_rows:
                if has_audio_file_path:
                    afp = r["audio_file_path"]
                    if afp is not None and str(afp).strip() != "":
                        continue
                if has_active_stems and not _is_pure_instrumental_active_stems(r["active_stems_json"]):
                    continue
                key = (str(r["track_id"]), int(r["start_beat"]), int(r["end_beat"]))
                groups.setdefault(key, []).append(r)

            for (track_id, _sb, _eb), siblings in groups.items():
                if len(siblings) <= 1:
                    continue

                referenced = [r for r in siblings if str(r["id"]) in referenced_loop_ids]
                unreferenced = [r for r in siblings if str(r["id"]) not in referenced_loop_ids]

                def _keep_rank(row: sqlite3.Row) -> tuple[int, float, int, str]:
                    return (
                        1 if int(row["is_pinned"] or 0) else 0,
                        float(row["energy_score"] or 0.0),
                        -int(row["slot_order"] or 0),
                        str(row["id"]),
                    )

                if referenced:
                    # Never delete any loop referenced in mashup_sets (even if multiple siblings are referenced!)
                    kept_rows = sorted(referenced, key=_keep_rank, reverse=True)
                    to_delete = unreferenced
                else:
                    ranked = sorted(siblings, key=_keep_rank, reverse=True)
                    kept_rows = [ranked[0]]
                    to_delete = ranked[1:]

                if not to_delete:
                    continue

                max_pinned = max(int(r["is_pinned"] or 0) for r in siblings)
                primary_kept = kept_rows[0]
                if max_pinned > int(primary_kept["is_pinned"] or 0):
                    conn.execute(
                        "UPDATE loops SET is_pinned = ? WHERE id = ?",
                        (max_pinned, primary_kept["id"]),
                    )

                for dup in to_delete:
                    conn.execute("DELETE FROM loops WHERE id = ?", (dup["id"],))
                    rep.loops_deduplicated += 1

                affected_track_stems.add((track_id, "instrumental"))

            # 4. Re-sequence slot_order (0, 1, 2, ...) for affected (track_id, stem_type) groups
            #    (where duplicates were removed or legacy bass/melody merge caused slot_order collisions),
            #    leaving `prep_slot` completely untouched!
            collision_rows = conn.execute(
                """
                SELECT track_id, stem_type
                FROM loops
                WHERE stem_type = 'instrumental'
                GROUP BY track_id, stem_type, slot_order
                HAVING COUNT(*) > 1
                """
            ).fetchall()
            for cr in collision_rows:
                affected_track_stems.add((str(cr["track_id"]), str(cr["stem_type"])))

            for track_id, stem_type in sorted(affected_track_stems):
                remaining = conn.execute(
                    """
                    SELECT id, slot_order
                    FROM loops
                    WHERE track_id = ? AND stem_type = ?
                    ORDER BY slot_order ASC, id ASC
                    """,
                    (track_id, stem_type),
                ).fetchall()
                for new_slot, row in enumerate(remaining):
                    if int(row["slot_order"]) != new_slot:
                        conn.execute(
                            "UPDATE loops SET slot_order = ? WHERE id = ?",
                            (new_slot, row["id"]),
                        )

        # 5. Update mashup_sets JSON fields recursively
        if has_sets:
            for row in set_rows:
                changed = False
                new_vals: dict[str, str] = {}
                for col in ("decks_state_json", "scenes_json"):
                    raw = row[col]
                    if not raw:
                        new_vals[col] = raw
                        continue
                    try:
                        parsed = json.loads(raw)
                    except Exception:
                        new_vals[col] = raw
                        continue
                    rewritten = _rewrite_mashup_json(parsed)
                    if rewritten != parsed:
                        changed = True
                        new_vals[col] = json.dumps(rewritten)
                    else:
                        new_vals[col] = raw
                if changed:
                    conn.execute(
                        "UPDATE mashup_sets SET decks_state_json = ?, scenes_json = ? WHERE id = ?",
                        (new_vals["decks_state_json"], new_vals["scenes_json"], row["id"]),
                    )
                    rep.sets_updated += 1

        # 6. Drop legacy 4-stem waveform_cache table if it has bass_json or melody_json
        if has_wf_cache:
            wf_cols = _table_columns(conn, "waveform_cache")
            if "bass_json" in wf_cols or "melody_json" in wf_cols:
                conn.execute("DROP TABLE waveform_cache")
                rep.waveform_cache_dropped = True


def migrate_sqlite_db(
    db_path: Path,
    *,
    dry_run: bool = False,
    report: MigrationReport | None = None,
) -> MigrationReport:
    """Safely back up and migrate a MashedUp SQLite database from 4 stems to 3 stems."""
    rep = report or MigrationReport(dry_run=dry_run)
    if not db_path.is_file():
        return rep

    if dry_run:
        mem_conn = _copy_db_to_memory(db_path)
        try:
            _migrate_sqlite_connection(mem_conn, rep)
        finally:
            mem_conn.close()
        return rep

    rep.backup_path = create_sqlite_backup(db_path)
    conn = sqlite3.connect(str(db_path))
    try:
        _migrate_sqlite_connection(conn, rep)
    finally:
        conn.close()
    return rep


# ---------------------------------------------------------------------------
# End-to-end orchestration & CLI
# ---------------------------------------------------------------------------


def migrate_library_to_3stems(
    db_path: Path,
    stems_cache_dir: Path,
    *,
    dry_run: bool = False,
) -> MigrationReport:
    """Run the full 4-stem -> 3-stem migration across both `stems_cache_dir` and `db_path`."""
    rep = MigrationReport(dry_run=dry_run)

    # 1. SQLite backup + DB migration
    try:
        migrate_sqlite_db(db_path, dry_run=dry_run, report=rep)
    except Exception as exc:
        rep.errors.append(f"sqlite({db_path}): {exc}")

    # 2. Stems cache audio migration
    migrate_stems_cache(stems_cache_dir, dry_run=dry_run, report=rep)
    return rep


def _fmt_bytes(num_bytes: int) -> str:
    sign = "-" if num_bytes < 0 else ""
    val = float(abs(num_bytes))
    for unit in ("B", "KB", "MB", "GB"):
        if val < 1024.0 or unit == "GB":
            return f"{sign}{val:.1f} {unit}" if unit != "B" else f"{sign}{int(val)} B"
        val /= 1024.0
    return f"{num_bytes} B"


def format_report(rep: MigrationReport) -> str:
    mode = "DRY RUN (zero disk writes)" if rep.dry_run else "APPLIED"
    lines = [
        f"MashedUp 4-Stem -> 3-Stem Migration Summary [{mode}]",
        f"  SQLite backup:          {rep.backup_path if rep.backup_path else '(skipped)'}",
        f"  Tracks converted:       {rep.tracks_converted}",
        f"  Tracks skipped:         {rep.tracks_skipped}",
        f"  Leftovers cleaned:      {rep.leftovers_cleaned}",
        f"  Tracks peak-scaled:     {rep.tracks_peak_scaled}",
        f"  Disk bytes saved:       {_fmt_bytes(rep.bytes_saved)} ({rep.bytes_saved} B)",
        f"  Loops updated:          {rep.loops_updated}",
        f"  Loops deduplicated:     {rep.loops_deduplicated}",
        f"  Mashup sets updated:    {rep.sets_updated}",
        f"  waveform_cache dropped: {'yes' if rep.waveform_cache_dropped else 'no'}",
        f"  Errors:                 {len(rep.errors)}",
    ]
    for err in rep.errors:
        lines.append(f"    - {err}")
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="python -m mashedup_ingest.migrate_3stems",
        description="Safely migrate MashedUp SQLite DB and stems_cache from 4 stems to 3 stems.",
    )
    parser.add_argument(
        "--db",
        type=Path,
        default=Path("data/library.db"),
        help="Path to SQLite library database (default: data/library.db).",
    )
    parser.add_argument(
        "--stems-cache",
        type=Path,
        default=Path("stems_cache"),
        help="Path to stems cache directory (default: stems_cache).",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Simulate migration in memory without modifying any files on disk.",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        dest="json_output",
        help="Output summary report as JSON.",
    )
    args = parser.parse_args(argv)

    rep = migrate_library_to_3stems(
        db_path=args.db,
        stems_cache_dir=args.stems_cache,
        dry_run=args.dry_run,
    )
    if args.json_output:
        print(json.dumps(rep.to_dict(), indent=2))
    else:
        print(format_report(rep))
    return 1 if rep.errors else 0


if __name__ == "__main__":
    sys.exit(main())
