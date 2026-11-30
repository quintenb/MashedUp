"""Algoriddim djay Pro beatgrid, manual grid edit & key importer (macOS).

Reads djay Pro's local analysis caches strictly read-only:
- `~/Library/Group Containers/VJXTL73S8G.com.algoriddim.userdata/Library/Application Support/Algoriddim/Metadata/*/*.djayMetadata`
  (Apple binary plists containing `deepBeatTrackerInfo.compressedBeats`, `firstDownBeatIndex`,
  `straightGrid`, `bpm`, and `keyInfo`)
- `~/Music/djay/djay Media Library.djayMediaLibrary/MediaLibrary.db`
  (YapDatabase SQLite with Algoriddim `TSAF` blobs containing local file paths, analyzed BPM/key,
  and user `ADCBeatGridEdits` such as manual tempo doubling/halving, first downbeat shifts,
  fractional beat shifts, and straight-grid overrides).
"""

from __future__ import annotations

import json
import logging
import os
import plistlib
import re
import sqlite3
import struct
import unicodedata
import urllib.parse
import zlib
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any

import numpy as np

from mashedup_ingest.beatgrid import compute_tempo_stats
from mashedup_ingest.db import LibraryDB, utc_now_iso
from mashedup_ingest.key_detection import PITCH_CLASSES, to_camelot
from mashedup_ingest.models import BeatGrid, KeyResult, Section

logger = logging.getLogger(__name__)

DEFAULT_DJAY_DB_PATH = (
    Path.home()
    / "Music"
    / "djay"
    / "djay Media Library.djayMediaLibrary"
    / "MediaLibrary.db"
)
DEFAULT_DJAY_METADATA_DIR = (
    Path.home()
    / "Library"
    / "Group Containers"
    / "VJXTL73S8G.com.algoriddim.userdata"
    / "Library"
    / "Application Support"
    / "Algoriddim"
    / "Metadata"
)

_LEADING_TRACK_NUM_RE = re.compile(r"^\s*\d{1,3}[\s._-]+")
_NON_ALNUM_RE = re.compile(r"[^a-z0-9]+")


# ---------------------------------------------------------------------------
# Key Mapping (djay Pro keyIndex / keySignatureIndex 0..23 -> Musical + Camelot)
# ---------------------------------------------------------------------------


def djay_key_index_to_key(key_index: int) -> tuple[str, str]:
    """Convert Algoriddim djay Pro's `keyIndex` / `keySignatureIndex` (0..23) to `(musical_key, camelot_key)`.

    Empirically verified against djay Pro's `.djayMetadata` `keyInfo` and `MediaLibrary.db`:
    - Even indices `2 * pc` represent the Major key on chromatic pitch class `pc` (`0=C .. 11=B`).
    - Odd indices `2 * pc + 1` represent the relative Minor key of `2 * pc`, i.e. `(pc - 3) % 12` minor.
      For example: `0 -> C major (8B)`, `1 -> A minor (8A)`, `5 -> B minor (10A)`,
      `16 -> Ab major (4B)`, `17 -> F minor (4A)`, `23 -> Ab minor (1A)`.
    """
    if not (0 <= key_index <= 23):
        raise ValueError(f"djay keyIndex out of range 0..23: {key_index}")
    pc = key_index // 2
    if key_index % 2 == 0:
        return to_camelot(PITCH_CLASSES[pc], "major")
    rel_minor_pc = (pc - 3) % 12
    return to_camelot(PITCH_CLASSES[rel_minor_pc], "minor")


# ---------------------------------------------------------------------------
# Algoriddim TSAF Binary Decoder (MediaLibrary.db YapDatabase blobs)
# ---------------------------------------------------------------------------


class TSAFDecodeError(ValueError):
    """Raised when a TSAF binary blob cannot be decoded."""


def parse_tsaf(buf: bytes) -> Any:
    """Decode an Algoriddim `TSAF` ("Fast Archive") binary blob from `MediaLibrary.db`."""
    if len(buf) < 20 or buf[:4] != b"TSAF":
        raise TSAFDecodeError("Blob does not begin with TSAF magic header")

    pos = 20
    n = len(buf)
    strings: list[str] = []
    objects: list[dict[str, Any]] = []

    def _align(p: int, alignment: int) -> int:
        rem = p % alignment
        return p if rem == 0 else p + (alignment - rem)

    def _read_val() -> Any:
        nonlocal pos
        if pos >= n:
            raise TSAFDecodeError(f"Unexpected EOF at byte {pos}")
        tag = buf[pos]
        pos += 1

        if tag == 0x00:
            return None
        if tag == 0x02:  # object back-reference (u8)
            idx = buf[pos]
            pos += 1
            return objects[idx] if idx < len(objects) else None
        if tag == 0x03:  # object back-reference (u16)
            idx = struct.unpack_from("<H", buf, pos)[0]
            pos += 2
            return objects[idx] if idx < len(objects) else None
        if tag == 0x05:  # string table back-reference (u8)
            idx = buf[pos]
            pos += 1
            return strings[idx]
        if tag == 0x06:  # string table back-reference (u16)
            idx = struct.unpack_from("<H", buf, pos)[0]
            pos += 2
            return strings[idx]
        if tag == 0x08:  # inline null-terminated UTF-8 string
            end = buf.index(0, pos)
            s = buf[pos:end].decode("utf-8", "replace")
            pos = end + 1
            strings.append(s)
            return s
        if tag in (0x0A, 0x0B, 0x1A):  # NSArray / NSSet / OrderedSet
            pos = _align(pos, 4)
            cnt = struct.unpack_from("<I", buf, pos)[0]
            pos += 4
            return [_read_val() for _ in range(cnt)]
        if tag == 0x0C:
            return False
        if tag == 0x0D:
            return True
        if tag == 0x0E:  # uint8
            v = struct.unpack_from("<B", buf, pos)[0]
            pos += 1
            return v
        if tag == 0x0F:  # int8
            v = struct.unpack_from("<b", buf, pos)[0]
            pos += 1
            return v
        if tag == 0x10:  # int16
            pos = _align(pos, 2)
            v = struct.unpack_from("<h", buf, pos)[0]
            pos += 2
            return v
        if tag == 0x11:  # int32
            pos = _align(pos, 4)
            v = struct.unpack_from("<i", buf, pos)[0]
            pos += 4
            return v
        if tag == 0x12:  # int64
            pos = _align(pos, 8)
            v = struct.unpack_from("<q", buf, pos)[0]
            pos += 8
            return v
        if tag == 0x13:  # float32
            pos = _align(pos, 4)
            v = struct.unpack_from("<f", buf, pos)[0]
            pos += 4
            return float(v)
        if tag == 0x14:  # float64
            pos = _align(pos, 8)
            v = struct.unpack_from("<d", buf, pos)[0]
            pos += 8
            return float(v)
        if tag == 0x15:  # NSData (4-byte aligned length + payload + 4-byte trailing pad)
            pos = _align(pos, 4)
            ln = struct.unpack_from("<I", buf, pos)[0]
            pos += 4
            data = buf[pos : pos + ln]
            pos = _align(pos + ln, 4)
            return data
        if tag == 0x18:  # NSDictionary (count + value, key pairs)
            pos = _align(pos, 4)
            cnt = struct.unpack_from("<I", buf, pos)[0]
            pos += 4
            out: dict[Any, Any] = {}
            for _ in range(cnt):
                val = _read_val()
                key = _read_val()
                out[key] = val
            return out
        if tag == 0x19:  # NSDate / timestamp (float64)
            pos = _align(pos, 8)
            v = struct.unpack_from("<d", buf, pos)[0]
            pos += 8
            return float(v)
        if tag == 0x21:  # NSURL (relativeString, baseURL)
            url_str = _read_val()
            _base_url = _read_val()
            return url_str
        if tag == 0x2B:  # Object (class name + (value, key) pairs until 0x00)
            cls_name = _read_val()
            obj: dict[str, Any] = {"__class__": cls_name}
            objects.append(obj)
            while pos < n:
                if buf[pos] == 0x00:
                    pos += 1
                    break
                val = _read_val()
                key = _read_val()
                obj[str(key)] = val
            return obj
        if tag == 0x2C:
            return -2
        if tag == 0x2D:
            return -1
        if tag == 0x2E:
            return 0
        if tag == 0x2F:
            return 1
        raise TSAFDecodeError(f"Unsupported TSAF tag 0x{tag:02x} at byte {pos - 1}")

    return _read_val()


# ---------------------------------------------------------------------------
# Data Models
# ---------------------------------------------------------------------------


@dataclass(slots=True)
class DjayBeatGridEdits:
    """User beatgrid adjustments parsed from `ADCBeatGridEdits` in `MediaLibrary.db`."""

    first_downbeat_position: float | None = None
    nr_of_beat_shift: int = 0
    fractional_beat_shift: float = 0.0
    first_tempo_exponent: int = 0
    last_tempo_exponent: int = 0
    use_straight_beats: bool | None = None
    manual_bpm: float | None = None
    downbeat_markers: list[float] = field(default_factory=list)

    def has_effective_edits(self) -> bool:
        return (
            self.first_downbeat_position is not None
            or self.nr_of_beat_shift != 0
            or abs(self.fractional_beat_shift) > 1e-4
            or self.first_tempo_exponent != 0
            or self.last_tempo_exponent != 0
            or self.use_straight_beats is not None
            or (self.manual_bpm is not None and self.manual_bpm > 0)
            or len(self.downbeat_markers) > 0
        )


@dataclass(slots=True)
class DjayMetadataEntry:
    """Parsed `.djayMetadata` plist entry (beats decompressed lazily on match)."""

    path: Path
    title: str
    artist: str
    duration_sec: float | None
    compressed_beats: bytes
    first_downbeat_index: int
    bpm: float | None
    straight_grid: bool
    key_index: int | None
    key_confidence: float
    _beat_times_cache: list[float] | None = None

    @property
    def beat_times(self) -> list[float]:
        if self._beat_times_cache is None:
            self._beat_times_cache = decode_compressed_beats(self.compressed_beats)
        return self._beat_times_cache


@dataclass(slots=True)
class DjayDbTrackRecord:
    """Track record combined from `MediaLibrary.db` collections."""

    uuid: str
    title: str
    artist: str
    duration_sec: float | None
    file_paths: list[str] = field(default_factory=list)
    analyzed_bpm: float | None = None
    key_signature_index: int | None = None
    is_straight_grid: bool | None = None
    beatgrid_edits: DjayBeatGridEdits | None = None


@dataclass(slots=True)
class DjayTrackImport:
    """Resolved MashedUp `BeatGrid` + optional `KeyResult` imported from djay Pro."""

    beatgrid: BeatGrid
    key: KeyResult | None
    had_manual_edits: bool
    match_source: str  # exact_path | basename | title_artist | title_duration | filename_stem
    djay_uuid: str | None = None
    metadata_path: str | None = None


@dataclass(slots=True)
class DjayImportTrackResult:
    """Per-track status emitted by `import_djay_into_library`."""

    track_id: str
    title: str
    matched: bool
    updated: bool
    match_source: str | None = None
    avg_bpm: float | None = None
    is_variable_bpm: bool = False
    camelot_key: str | None = None
    musical_key: str | None = None
    num_beats: int = 0
    had_manual_edits: bool = False
    reason: str | None = None

    def to_dict(self) -> dict[str, Any]:
        return asdict(self)


@dataclass(slots=True)
class DjayImportSummary:
    """Aggregate summary returned by `import_djay_into_library`."""

    djay_db_found: bool
    djay_metadata_found: bool
    djay_metadata_count: int
    total_tracks: int
    matched: int
    updated: int
    skipped: int
    manual_edits_applied: int
    dry_run: bool = False
    djay_files_synced: int = 0
    details: list[DjayImportTrackResult] = field(default_factory=list)

    def to_dict(self) -> dict[str, Any]:
        return {
            "djay_db_found": self.djay_db_found,
            "djay_metadata_found": self.djay_metadata_found,
            "djay_metadata_count": self.djay_metadata_count,
            "total_tracks": self.total_tracks,
            "matched": self.matched,
            "updated": self.updated,
            "skipped": self.skipped,
            "manual_edits_applied": self.manual_edits_applied,
            "dry_run": self.dry_run,
            "djay_files_synced": self.djay_files_synced,
            "details": [d.to_dict() for d in self.details],
        }


# ---------------------------------------------------------------------------
# `.djayMetadata` Plist Parsing & Beatgrid Edit Application
# ---------------------------------------------------------------------------


def decode_compressed_beats(compressed: bytes) -> list[float]:
    """Decompress `deepBeatTrackerInfo.compressedBeats` (zlib + big-endian float32 seconds)."""
    if not compressed:
        return []
    raw = zlib.decompress(compressed)
    if len(raw) < 4 or len(raw) % 4 != 0:
        return []
    count = len(raw) // 4
    vals = struct.unpack(f">{count}f", raw)
    beats = [round(float(t), 5) for t in vals if np.isfinite(t) and t >= 0.0]
    beats.sort()
    return beats


def parse_djay_metadata_file(path: Path) -> DjayMetadataEntry | None:
    """Parse a single `.djayMetadata` binary plist file."""
    try:
        with path.open("rb") as fh:
            pl = plistlib.load(fh)
    except Exception as exc:
        logger.debug("Skipping unreadable .djayMetadata %s: %s", path, exc)
        return None

    if not isinstance(pl, dict):
        return None

    dbt = pl.get("deepBeatTrackerInfo")
    if not isinstance(dbt, dict):
        return None

    compressed_beats = dbt.get("compressedBeats")
    if not isinstance(compressed_beats, (bytes, bytearray)) or len(compressed_beats) < 8:
        return None

    info = pl.get("info") if isinstance(pl.get("info"), dict) else {}
    title = str(info.get("Name") or "").strip()
    artist = str(info.get("Artist") or "").strip()
    raw_dur = info.get("Duration")
    duration_sec = float(raw_dur) if isinstance(raw_dur, (int, float)) and raw_dur > 0 else None

    raw_fdb = dbt.get("firstDownBeatIndex", 0)
    first_db_idx = int(raw_fdb) if isinstance(raw_fdb, (int, float)) else 0

    raw_bpm = dbt.get("bpm") or dbt.get("straightBPM") or dbt.get("analyzedBPM")
    bpm = float(raw_bpm) if isinstance(raw_bpm, (int, float)) and raw_bpm > 0 else None

    straight_grid = bool(dbt.get("straightGrid") or dbt.get("forcedStraightGrid"))

    key_info = pl.get("keyInfo") if isinstance(pl.get("keyInfo"), dict) else {}
    raw_key = key_info.get("keyIndex")
    key_index = int(raw_key) if isinstance(raw_key, int) and 0 <= raw_key <= 23 else None
    raw_conf = key_info.get("keyConfidence", 0.8)
    key_conf = float(raw_conf) if isinstance(raw_conf, (int, float)) else 0.8

    return DjayMetadataEntry(
        path=path,
        title=title,
        artist=artist,
        duration_sec=duration_sec,
        compressed_beats=bytes(compressed_beats),
        first_downbeat_index=first_db_idx,
        bpm=bpm,
        straight_grid=straight_grid,
        key_index=key_index,
        key_confidence=round(float(np.clip(key_conf, 0.0, 1.0)), 4),
    )


def apply_djay_beatgrid_edits(
    beat_times: list[float],
    first_downbeat_index: int = 0,
    straight_grid: bool = True,
    analyzed_bpm: float | None = None,
    edits: DjayBeatGridEdits | None = None,
) -> tuple[BeatGrid, bool]:
    """Convert raw djay beat timestamps + optional user `ADCBeatGridEdits` into a MashedUp `BeatGrid`."""
    beats = [float(t) for t in beat_times if np.isfinite(t) and t >= 0.0]
    if len(beats) < 2:
        return (
            BeatGrid(
                beat_times=beats,
                downbeat_indices=[0] if beats else [],
                sections=[],
                avg_bpm=round(float(analyzed_bpm or 120.0), 2),
                bpm_std=0.0,
                is_variable_bpm=False,
                tracker_backend="djay-pro",
            ),
            False,
        )

    applied_edits = False
    downbeat_phase = int(first_downbeat_index) % 4
    effective_straight = bool(straight_grid)

    if edits is not None and edits.has_effective_edits():
        # 1. Tempo exponent doubling (-1 -> 2x BPM) or halving (+1 -> 0.5x BPM)
        exp = edits.first_tempo_exponent
        if exp == 0 and edits.last_tempo_exponent != 0:
            exp = edits.last_tempo_exponent

        # Infer 2x / 0.5x from manualBPM if tempo exponent was 0
        if exp == 0 and edits.manual_bpm and analyzed_bpm and analyzed_bpm > 0:
            ratio = edits.manual_bpm / analyzed_bpm
            if 1.92 <= ratio <= 2.08:
                exp = -1
            elif 0.48 <= ratio <= 0.52:
                exp = 1

        if exp < 0:
            # Double tempo (-1 -> 2x, -2 -> 4x) by inserting evenly spaced sub-beats
            factor = 2 ** min(abs(exp), 2)
            expanded: list[float] = []
            for i in range(len(beats) - 1):
                t0, t1 = beats[i], beats[i + 1]
                for step in range(factor):
                    expanded.append(t0 + (t1 - t0) * (step / factor))
            expanded.append(beats[-1])
            beats = expanded
            downbeat_phase = (downbeat_phase * factor) % 4
            applied_edits = True
        elif exp > 0:
            # Halve tempo (+1 -> 0.5x) by taking every 2nd beat anchored on downbeat phase
            factor = 2 ** min(exp, 2)
            start = downbeat_phase % factor
            decimated = beats[start::factor]
            if len(decimated) >= 2:
                beats = decimated
                downbeat_phase = ((downbeat_phase - start) // factor) % 4
                applied_edits = True

        # 2. Fractional beat shift (sub-beat nudge expressed as fraction of a beat period)
        if abs(edits.fractional_beat_shift) > 1e-4:
            diffs = np.diff(np.asarray(beats, dtype=np.float64))
            med_step = float(np.median(diffs)) if diffs.size else 0.5
            shift_sec = float(edits.fractional_beat_shift) * med_step
            beats = [t + shift_sec for t in beats if t + shift_sec >= 0.0]
            applied_edits = True

        # 3. Manual firstDownbeatPosition (sets downbeat phase + any small phase nudge)
        if edits.first_downbeat_position is not None and beats:
            target_t = float(edits.first_downbeat_position)
            arr = np.asarray(beats, dtype=np.float64)
            closest_idx = int(np.argmin(np.abs(arr - target_t)))
            diffs = np.diff(arr)
            med_step = float(np.median(diffs)) if diffs.size else 0.5
            delta = target_t - float(arr[closest_idx])
            if 1e-4 < abs(delta) <= 0.45 * med_step:
                shifted = [t + delta for t in beats]
                # Keep index mapping if leading beat stays non-negative
                dropped = 0
                while shifted and shifted[0] < 0.0:
                    shifted.pop(0)
                    dropped += 1
                if shifted:
                    beats = shifted
                    closest_idx = max(0, closest_idx - dropped)
            downbeat_phase = closest_idx % 4
            applied_edits = True

        # 4. Integer beat shift of the downbeat phase
        if edits.nr_of_beat_shift != 0:
            downbeat_phase = (downbeat_phase + int(edits.nr_of_beat_shift)) % 4
            applied_edits = True

        # 5. Straight grid override
        if edits.use_straight_beats is not None:
            effective_straight = bool(edits.use_straight_beats)
            applied_edits = True

    beats = [round(float(t), 5) for t in beats]

    # 6. Manual multi-anchor downbeatMarkers (e.g. 2-beat turnaround bars or tempo-change Beat-1 resets)
    downbeat_indices: list[int] = []
    if edits is not None and edits.downbeat_markers and beats:
        arr = np.asarray(beats, dtype=np.float64)
        marker_times = sorted(
            float(m) for m in edits.downbeat_markers if np.isfinite(m) and float(m) >= 0.0
        )
        anchor_indices: list[int] = []
        for mt in marker_times:
            idx = int(np.argmin(np.abs(arr - mt)))
            if not anchor_indices or idx > anchor_indices[-1]:
                anchor_indices.append(idx)
        if anchor_indices:
            # Backfill 4-beat bars before the first manual anchor
            pre: list[int] = []
            cur = anchor_indices[0] - 4
            while cur >= 0:
                pre.append(cur)
                cur -= 4
            pre.reverse()
            downbeat_indices.extend(pre)
            for k, a_idx in enumerate(anchor_indices):
                stop = anchor_indices[k + 1] if (k + 1) < len(anchor_indices) else len(beats)
                downbeat_indices.extend(range(a_idx, stop, 4))
            applied_edits = True

    if not downbeat_indices:
        downbeat_indices = list(range(downbeat_phase, len(beats), 4))
    if not downbeat_indices and beats:
        downbeat_indices = [0]

    avg_bpm, bpm_std, computed_var = compute_tempo_stats(beats)
    if edits and edits.manual_bpm and edits.manual_bpm > 20.0:
        # Prefer explicit manual BPM if it's close to the transformed grid tempo
        if abs(edits.manual_bpm - avg_bpm) / max(avg_bpm, 1.0) <= 0.08:
            avg_bpm = round(float(edits.manual_bpm), 2)
    elif analyzed_bpm and not applied_edits and abs(analyzed_bpm - avg_bpm) <= 0.35:
        avg_bpm = round(float(analyzed_bpm), 2)

    is_variable = False if effective_straight else bool(computed_var)

    return (
        BeatGrid(
            beat_times=beats,
            downbeat_indices=downbeat_indices,
            sections=[],
            avg_bpm=avg_bpm,
            bpm_std=round(float(bpm_std), 3),
            is_variable_bpm=is_variable,
            tracker_backend="djay-pro",
        ),
        applied_edits,
    )


# ---------------------------------------------------------------------------
# Matching & Library Index
# ---------------------------------------------------------------------------


def _norm_text(text: str | None) -> str:
    if not text:
        return ""
    return _NON_ALNUM_RE.sub(" ", text.lower()).strip()


def _parse_filename_stem(stem: str) -> tuple[str, str]:
    """Split filenames like `'Artist - Title'` or `'01 Title'` into `(artist, title)`."""
    cleaned = _LEADING_TRACK_NUM_RE.sub("", stem).strip()
    if " - " in cleaned:
        artist, title = cleaned.split(" - ", 1)
        return artist.strip(), title.strip()
    return "", cleaned


def _extract_file_uris(loc_obj: dict[str, Any]) -> list[str]:
    uris = loc_obj.get("sourceURIs")
    if not isinstance(uris, list):
        return []
    paths: list[str] = []
    for raw in uris:
        if not isinstance(raw, str) or not raw.startswith("file://"):
            continue
        parsed = urllib.parse.urlparse(raw)
        path_str = urllib.parse.unquote(parsed.path)
        if path_str.startswith("/Volumes/"):
            # Normalize `/Volumes/Macintosh HD/Users/...` -> `/Users/...` if present
            parts = path_str.split("/", 3)
            if len(parts) == 4 and parts[3].startswith("Users/"):
                alt = "/" + parts[3]
                if alt not in paths:
                    paths.append(alt)
        if path_str not in paths:
            paths.append(path_str)
    return paths


def _parse_beatgrid_edits(user_obj: dict[str, Any]) -> DjayBeatGridEdits | None:
    raw_edits = user_obj.get("beatGridEdits")
    raw_mbpm = user_obj.get("manualBPM")
    manual_bpm = (
        float(raw_mbpm)
        if isinstance(raw_mbpm, (int, float)) and np.isfinite(raw_mbpm) and raw_mbpm > 0
        else None
    )

    if not isinstance(raw_edits, dict) and manual_bpm is None:
        return None

    bge = raw_edits if isinstance(raw_edits, dict) else {}
    raw_fdb = bge.get("firstDownbeatPosition")
    first_db_pos = (
        float(raw_fdb)
        if isinstance(raw_fdb, (int, float)) and np.isfinite(raw_fdb) and raw_fdb >= 0.0
        else None
    )

    markers: list[float] = []
    raw_markers = bge.get("downbeatMarkers")
    if isinstance(raw_markers, list):
        for m in raw_markers:
            if isinstance(m, dict):
                pos = m.get("position")
                if isinstance(pos, (int, float)) and np.isfinite(pos) and pos >= 0.0:
                    markers.append(float(pos))

    edits = DjayBeatGridEdits(
        first_downbeat_position=first_db_pos,
        nr_of_beat_shift=int(bge.get("nrOfBeatShift") or 0),
        fractional_beat_shift=float(bge.get("fractionalBeatShift") or 0.0),
        first_tempo_exponent=int(bge.get("firstGridSegmentTempoExponent") or 0),
        last_tempo_exponent=int(bge.get("lastGridSegmentTempoExponent") or 0),
        use_straight_beats=(
            bool(bge["useStraightBeats"])
            if "useStraightBeats" in bge and bge["useStraightBeats"] is not None
            else None
        ),
        manual_bpm=manual_bpm,
        downbeat_markers=markers,
    )
    return edits if edits.has_effective_edits() else None


class DjayLibraryIndex:
    """Read-only index over a user's local djay Pro `MediaLibrary.db` and `.djayMetadata` caches."""

    def __init__(
        self,
        djay_db_path: Path | None = None,
        metadata_dir: Path | None = None,
    ) -> None:
        self.djay_db_path = Path(djay_db_path) if djay_db_path else DEFAULT_DJAY_DB_PATH
        self.metadata_dir = Path(metadata_dir) if metadata_dir else DEFAULT_DJAY_METADATA_DIR

        self.db_found = self.djay_db_path.is_file()
        self.metadata_found = self.metadata_dir.is_dir()

        self._db_by_uuid: dict[str, DjayDbTrackRecord] = {}
        self._db_by_path: dict[str, DjayDbTrackRecord] = {}
        self._db_by_basename: dict[str, list[DjayDbTrackRecord]] = {}
        self._db_by_title_artist: dict[tuple[str, str], list[DjayDbTrackRecord]] = {}

        self._meta_entries: list[DjayMetadataEntry] = []
        self._meta_by_title_artist: dict[tuple[str, str], list[DjayMetadataEntry]] = {}
        self._meta_by_title: dict[str, list[DjayMetadataEntry]] = {}

        if self.db_found:
            self._load_media_library_db()
        if self.metadata_found:
            self._load_metadata_dir()

    @property
    def metadata_count(self) -> int:
        return len(self._meta_entries)

    def _load_media_library_db(self) -> None:
        uri = f"file:{urllib.parse.quote(str(self.djay_db_path))}?mode=ro"
        try:
            conn = sqlite3.connect(uri, uri=True, timeout=5.0)
        except sqlite3.OperationalError:
            # Fallback if WAL is on a read-only filesystem or locked
            conn = sqlite3.connect(
                f"file:{urllib.parse.quote(str(self.djay_db_path))}?mode=ro&immutable=1",
                uri=True,
                timeout=5.0,
            )

        try:
            cur = conn.cursor()

            def _ensure_rec(uuid: str, title_ids: Any) -> DjayDbTrackRecord:
                rec = self._db_by_uuid.get(uuid)
                if rec is None:
                    title = ""
                    artist = ""
                    duration = None
                    if isinstance(title_ids, list) and title_ids and isinstance(title_ids[0], dict):
                        t0 = title_ids[0]
                        title = str(t0.get("title") or "").strip()
                        artist = str(t0.get("artist") or "").strip()
                        dur = t0.get("duration")
                        if isinstance(dur, (int, float)) and dur > 0:
                            duration = float(dur)
                    rec = DjayDbTrackRecord(
                        uuid=uuid,
                        title=title,
                        artist=artist,
                        duration_sec=duration,
                    )
                    self._db_by_uuid[uuid] = rec
                return rec

            # 1. Local file paths
            for key, blob in cur.execute(
                "SELECT key, data FROM database2 WHERE collection = 'localMediaItemLocations'"
            ):
                try:
                    obj = parse_tsaf(blob)
                except Exception:
                    continue
                if not isinstance(obj, dict):
                    continue
                rec = _ensure_rec(str(key), obj.get("titleIDs"))
                for p in _extract_file_uris(obj):
                    if p not in rec.file_paths:
                        rec.file_paths.append(p)

            # 2. Analyzed BPM / Key / Straight grid flag
            for key, blob in cur.execute(
                "SELECT key, data FROM database2 WHERE collection = 'mediaItemAnalyzedData'"
            ):
                try:
                    obj = parse_tsaf(blob)
                except Exception:
                    continue
                if not isinstance(obj, dict):
                    continue
                rec = _ensure_rec(str(key), obj.get("titleIDs"))
                bpm = obj.get("bpm")
                if isinstance(bpm, (int, float)) and bpm > 0:
                    rec.analyzed_bpm = float(bpm)
                ki = obj.get("keySignatureIndex")
                if isinstance(ki, int) and 0 <= ki <= 23:
                    rec.key_signature_index = ki
                if "isStraightGrid" in obj:
                    rec.is_straight_grid = bool(obj["isStraightGrid"])

            # 3. User beatgrid edits & manual BPM
            for key, blob in cur.execute(
                "SELECT key, data FROM database2 WHERE collection = 'mediaItemUserData'"
            ):
                try:
                    obj = parse_tsaf(blob)
                except Exception:
                    continue
                if not isinstance(obj, dict):
                    continue
                edits = _parse_beatgrid_edits(obj)
                if edits is not None:
                    rec = _ensure_rec(str(key), obj.get("titleIDs"))
                    rec.beatgrid_edits = edits
        finally:
            conn.close()

        for rec in self._db_by_uuid.values():
            for p in rec.file_paths:
                self._db_by_path[p] = rec
                p_nfc = unicodedata.normalize("NFC", p)
                p_nfd = unicodedata.normalize("NFD", p)
                self._db_by_path[p_nfc] = rec
                self._db_by_path[p_nfd] = rec
                try:
                    resolved = str(Path(p).resolve())
                    self._db_by_path[resolved] = rec
                    self._db_by_path[unicodedata.normalize("NFC", resolved)] = rec
                except OSError:
                    pass
                base = unicodedata.normalize("NFC", os.path.basename(p)).lower()
                if base:
                    self._db_by_basename.setdefault(base, []).append(rec)
            tn = _norm_text(rec.title)
            an = _norm_text(rec.artist)
            if tn:
                self._db_by_title_artist.setdefault((tn, an), []).append(rec)

    def _load_metadata_dir(self) -> None:
        for path in self.metadata_dir.rglob("*.djayMetadata"):
            entry = parse_djay_metadata_file(path)
            if entry is None:
                continue
            self._meta_entries.append(entry)
            tn = _norm_text(entry.title)
            an = _norm_text(entry.artist)
            if tn:
                self._meta_by_title_artist.setdefault((tn, an), []).append(entry)
                self._meta_by_title.setdefault(tn, []).append(entry)

    def _pick_best_metadata(
        self,
        title: str | None,
        artist: str | None,
        duration_sec: float | None,
    ) -> DjayMetadataEntry | None:
        tn = _norm_text(title)
        an = _norm_text(artist)
        if not tn:
            return None

        def _best_by_duration(cands: list[DjayMetadataEntry]) -> DjayMetadataEntry | None:
            if not cands:
                return None
            if len(cands) == 1:
                cand = cands[0]
                if (
                    duration_sec
                    and duration_sec > 5.0
                    and cand.duration_sec
                    and abs(cand.duration_sec - duration_sec) > 15.0
                ):
                    return None
                return cand
            if duration_sec and duration_sec > 5.0:
                scored = sorted(
                    cands,
                    key=lambda c: abs((c.duration_sec or duration_sec) - duration_sec),
                )
                best = scored[0]
                if best.duration_sec and abs(best.duration_sec - duration_sec) > 15.0:
                    return None
                return best
            return cands[0]

        # 1. Exact normalized (title, artist)
        exact = self._meta_by_title_artist.get((tn, an))
        if exact:
            hit = _best_by_duration(exact)
            if hit is not None:
                return hit

        # 2. Same normalized title, artist token overlap or unique duration match
        by_title = self._meta_by_title.get(tn)
        if by_title:
            if an:
                an_tokens = set(an.split())
                artist_overlap = [
                    c
                    for c in by_title
                    if an_tokens & set(_norm_text(c.artist).split())
                ]
                if artist_overlap:
                    hit = _best_by_duration(artist_overlap)
                    if hit is not None:
                        return hit
            # Fall back to duration-verified title match
            if len(by_title) == 1 or (duration_sec and duration_sec > 5.0):
                hit = _best_by_duration(by_title)
                if hit is not None:
                    return hit

        return None

    def lookup(
        self,
        audio_path: Path | str,
        title: str | None = None,
        artist: str | None = None,
        duration_sec: float | None = None,
    ) -> DjayTrackImport | None:
        """Look up a track's djay Pro beatgrid (+ manual edits & key) across DB and `.djayMetadata`."""
        p = Path(audio_path)
        raw_str = str(p)
        try:
            resolved_str = str(p.resolve())
        except OSError:
            resolved_str = raw_str

        db_rec: DjayDbTrackRecord | None = None
        match_source: str | None = None

        # Tier 1: Exact file path in MediaLibrary.db (NFC/NFD normalized for macOS APFS)
        resolved_nfc = unicodedata.normalize("NFC", resolved_str)
        raw_nfc = unicodedata.normalize("NFC", raw_str)
        if resolved_str in self._db_by_path:
            db_rec = self._db_by_path[resolved_str]
            match_source = "exact_path"
        elif resolved_nfc in self._db_by_path:
            db_rec = self._db_by_path[resolved_nfc]
            match_source = "exact_path"
        elif raw_str in self._db_by_path:
            db_rec = self._db_by_path[raw_str]
            match_source = "exact_path"
        elif raw_nfc in self._db_by_path:
            db_rec = self._db_by_path[raw_nfc]
            match_source = "exact_path"
        else:
            # Tier 2: Filename basename match in MediaLibrary.db
            base = unicodedata.normalize("NFC", p.name).lower()
            cands = self._db_by_basename.get(base, [])
            if len(cands) == 1:
                db_rec = cands[0]
                match_source = "basename"
            elif len(cands) > 1 and duration_sec and duration_sec > 5.0:
                cands_sorted = sorted(
                    cands,
                    key=lambda r: abs((r.duration_sec or duration_sec) - duration_sec),
                )
                if (
                    cands_sorted[0].duration_sec is None
                    or abs(cands_sorted[0].duration_sec - duration_sec) <= 10.0
                ):
                    db_rec = cands_sorted[0]
                    match_source = "basename"

        # Tier 3: Title + Artist lookup in MediaLibrary.db (to recover manual beatgrid edits!)
        if db_rec is None and title:
            tn = _norm_text(title)
            an = _norm_text(artist)
            db_cands = self._db_by_title_artist.get((tn, an), [])
            if db_cands:
                db_rec = db_cands[0]
                match_source = "title_artist"

        # Resolve the `.djayMetadata` plist (which holds `compressedBeats`!)
        meta_entry: DjayMetadataEntry | None = None
        if db_rec is not None:
            meta_entry = self._pick_best_metadata(
                db_rec.title or title,
                db_rec.artist or artist,
                db_rec.duration_sec or duration_sec,
            )

        if meta_entry is None and title:
            meta_entry = self._pick_best_metadata(title, artist, duration_sec)
            if meta_entry is not None and match_source is None:
                match_source = "title_artist" if artist else "title_duration"

        if meta_entry is None:
            stem_artist, stem_title = _parse_filename_stem(p.stem)
            if stem_title:
                meta_entry = self._pick_best_metadata(stem_title, stem_artist, duration_sec)
                if meta_entry is not None:
                    if match_source is None:
                        match_source = "filename_stem"
                    if db_rec is None:
                        db_cands = self._db_by_title_artist.get(
                            (_norm_text(meta_entry.title), _norm_text(meta_entry.artist)),
                            [],
                        )
                        if db_cands:
                            db_rec = db_cands[0]

        if meta_entry is None or len(meta_entry.beat_times) < 2:
            return None

        straight_grid = meta_entry.straight_grid
        if db_rec is not None and db_rec.is_straight_grid is not None:
            straight_grid = db_rec.is_straight_grid

        analyzed_bpm = (
            db_rec.analyzed_bpm
            if (db_rec is not None and db_rec.analyzed_bpm)
            else meta_entry.bpm
        )
        edits = db_rec.beatgrid_edits if db_rec is not None else None

        beatgrid, had_edits = apply_djay_beatgrid_edits(
            beat_times=meta_entry.beat_times,
            first_downbeat_index=meta_entry.first_downbeat_index,
            straight_grid=straight_grid,
            analyzed_bpm=analyzed_bpm,
            edits=edits,
        )

        # Resolve musical key & Camelot code (prefer MediaLibrary.db, fall back to .djayMetadata)
        key_idx = (
            db_rec.key_signature_index
            if (db_rec is not None and db_rec.key_signature_index is not None)
            else meta_entry.key_index
        )
        key_result: KeyResult | None = None
        if key_idx is not None and 0 <= key_idx <= 23:
            musical_key, camelot_key = djay_key_index_to_key(key_idx)
            key_result = KeyResult(
                musical_key=musical_key,
                camelot_key=camelot_key,
                confidence=meta_entry.key_confidence,
                backend="djay-pro",
            )

        return DjayTrackImport(
            beatgrid=beatgrid,
            key=key_result,
            had_manual_edits=had_edits,
            match_source=match_source or "title_artist",
            djay_uuid=db_rec.uuid if db_rec else None,
            metadata_path=str(meta_entry.path),
        )

    def lookup_cache_record(
        self,
        audio_path: Path | str,
        title: str | None = None,
        artist: str | None = None,
        duration_sec: float | None = None,
        import_key: bool = True,
    ) -> tuple[float | None, int, str | None, str | None, int, str | None, str | None, int] | None:
        """Resolve `(avg_bpm, is_variable_bpm, musical_key, camelot_key, num_beats,
        beat_times_json, downbeat_indices_json, had_manual_edits)` for any local file.

        Falls back to `MediaLibrary.db` analyzed BPM/key even when no `.djayMetadata` beatgrid exists.
        """
        hit = self.lookup(
            audio_path=audio_path,
            title=title,
            artist=artist,
            duration_sec=duration_sec,
        )
        if hit is not None:
            bt_json = json.dumps([round(float(t), 5) for t in hit.beatgrid.beat_times])
            db_json = json.dumps([int(i) for i in hit.beatgrid.downbeat_indices])
            return (
                hit.beatgrid.avg_bpm,
                1 if hit.beatgrid.is_variable_bpm else 0,
                hit.key.musical_key if (import_key and hit.key) else None,
                hit.key.camelot_key if (import_key and hit.key) else None,
                hit.beatgrid.num_beats,
                bt_json,
                db_json,
                1 if hit.had_manual_edits else 0,
            )

        # Fallback: MediaLibrary.db BPM + key even if no .djayMetadata beatgrid plist matched
        p = Path(audio_path)
        raw_str = str(p)
        raw_nfc = unicodedata.normalize("NFC", raw_str)
        db_rec = self._db_by_path.get(raw_str) or self._db_by_path.get(raw_nfc)
        if db_rec is None:
            base = unicodedata.normalize("NFC", p.name).lower()
            cands = self._db_by_basename.get(base, [])
            if len(cands) == 1:
                db_rec = cands[0]
        if db_rec is None and title:
            db_cands = self._db_by_title_artist.get((_norm_text(title), _norm_text(artist)), [])
            if db_cands:
                db_rec = db_cands[0]
        if db_rec is None:
            return None

        bpm = db_rec.analyzed_bpm
        if db_rec.beatgrid_edits and db_rec.beatgrid_edits.manual_bpm:
            bpm = db_rec.beatgrid_edits.manual_bpm
        musical_key = None
        camelot_key = None
        if import_key and db_rec.key_signature_index is not None and 0 <= db_rec.key_signature_index <= 23:
            musical_key, camelot_key = djay_key_index_to_key(db_rec.key_signature_index)
        if bpm is None and camelot_key is None:
            return None
        return (bpm, 0, musical_key, camelot_key, 0, None, None, 0)


# Process-level lazy cache so batch `analyze` runs don't re-parse 3,900 plists per song
_INDEX_CACHE: dict[tuple[str, str], DjayLibraryIndex] = {}


def clear_djay_index_cache() -> None:
    """Release any cached `DjayLibraryIndex` from memory."""
    _INDEX_CACHE.clear()


def get_djay_index(
    djay_db_path: Path | None = None,
    metadata_dir: Path | None = None,
    refresh: bool = False,
) -> DjayLibraryIndex:
    db_p = Path(djay_db_path) if djay_db_path else DEFAULT_DJAY_DB_PATH
    meta_p = Path(metadata_dir) if metadata_dir else DEFAULT_DJAY_METADATA_DIR
    cache_key = (str(db_p), str(meta_p))
    if refresh or cache_key not in _INDEX_CACHE:
        _INDEX_CACHE[cache_key] = DjayLibraryIndex(db_p, meta_p)
    return _INDEX_CACHE[cache_key]


def lookup_djay_track(
    audio_path: Path | str,
    title: str | None = None,
    artist: str | None = None,
    duration_sec: float | None = None,
    djay_db_path: Path | None = None,
    metadata_dir: Path | None = None,
) -> DjayTrackImport | None:
    """Convenience lookup using the cached `DjayLibraryIndex`."""
    index = get_djay_index(djay_db_path=djay_db_path, metadata_dir=metadata_dir)
    if not index.metadata_found:
        return None
    return index.lookup(
        audio_path=audio_path,
        title=title,
        artist=artist,
        duration_sec=duration_sec,
    )


def _remap_sections_to_beatgrid(
    existing_sections: list[Section],
    new_beatgrid: BeatGrid,
) -> list[Section]:
    """Re-snap existing phrase sections' timestamps onto a newly imported beatgrid."""
    if not existing_sections or not new_beatgrid.beat_times:
        return []
    bt = np.asarray(new_beatgrid.beat_times, dtype=np.float64)
    n_beats = len(new_beatgrid.beat_times)
    remapped: list[Section] = []
    for sec in existing_sections:
        s_idx = int(np.argmin(np.abs(bt - sec.start_sec)))
        e_idx = int(np.argmin(np.abs(bt - sec.end_sec)))
        if e_idx <= s_idx:
            e_idx = min(n_beats - 1, s_idx + 4)
        remapped.append(
            Section(
                label=sec.label,
                start_beat=s_idx,
                end_beat=e_idx,
                start_sec=new_beatgrid.beat_time(s_idx),
                end_sec=new_beatgrid.beat_time(e_idx),
            )
        )
    return remapped


def import_djay_into_library(
    db_path: Path | str,
    track_ids: list[str] | None = None,
    djay_db_path: Path | None = None,
    metadata_dir: Path | None = None,
    import_key: bool = True,
    dry_run: bool = False,
) -> DjayImportSummary:
    """Import beatgrids (+ BPM & optionally Key) from djay Pro into MashedUp's SQLite library."""
    index = DjayLibraryIndex(djay_db_path=djay_db_path, metadata_dir=metadata_dir)

    with LibraryDB(db_path) as db:
        if track_ids:
            tracks = [t for tid in track_ids if (t := db.get_track(tid)) is not None]
        else:
            tracks = [t for t in db.list_tracks() if not t.id.startswith("demo_")]

        summary = DjayImportSummary(
            djay_db_found=index.db_found,
            djay_metadata_found=index.metadata_found,
            djay_metadata_count=index.metadata_count,
            total_tracks=len(tracks),
            matched=0,
            updated=0,
            skipped=0,
            manual_edits_applied=0,
            dry_run=dry_run,
        )

        if not index.metadata_found and not index.db_found:
            for t in tracks:
                summary.skipped += 1
                summary.details.append(
                    DjayImportTrackResult(
                        track_id=t.id,
                        title=t.title or Path(t.file_path).stem,
                        matched=False,
                        updated=False,
                        reason="djay Pro library not found",
                    )
                )
            return summary

        for t in tracks:
            title = t.title or Path(t.file_path).stem
            hit = index.lookup(
                audio_path=t.file_path,
                title=t.title,
                artist=t.artist,
                duration_sec=t.duration_sec if t.duration_sec > 0 else None,
            )
            if hit is None:
                # Try MediaLibrary.db BPM/Key fallback even if no .djayMetadata beatgrid plist matched
                fallback = index.lookup_cache_record(
                    audio_path=t.file_path,
                    title=t.title,
                    artist=t.artist,
                    duration_sec=t.duration_sec if t.duration_sec > 0 else None,
                    import_key=import_key,
                )
                if fallback is not None and (fallback[0] is not None or fallback[3] is not None):
                    summary.matched += 1
                    if not dry_run:
                        if fallback[0] is not None:
                            t.avg_bpm = fallback[0]
                        if import_key and fallback[3] is not None:
                            t.musical_key = fallback[2]
                            t.camelot_key = fallback[3]
                        db.upsert_track(t)
                        summary.updated += 1
                    summary.details.append(
                        DjayImportTrackResult(
                            track_id=t.id,
                            title=title,
                            matched=True,
                            updated=not dry_run,
                            match_source="media_library_db",
                            avg_bpm=fallback[0] or t.avg_bpm,
                            is_variable_bpm=bool(t.is_variable_bpm),
                            camelot_key=fallback[3] or t.camelot_key,
                            musical_key=fallback[2] or t.musical_key,
                            num_beats=0,
                            had_manual_edits=False,
                        )
                    )
                    continue

                summary.skipped += 1
                summary.details.append(
                    DjayImportTrackResult(
                        track_id=t.id,
                        title=title,
                        matched=False,
                        updated=False,
                        reason="No matching track found in djay Pro",
                    )
                )
                continue

            summary.matched += 1
            if hit.had_manual_edits:
                summary.manual_edits_applied += 1

            # Preserve & remap existing phrase sections if this track already had them
            existing_bg = db.get_beatgrid(t.id)
            if existing_bg and existing_bg.sections:
                hit.beatgrid.sections = _remap_sections_to_beatgrid(
                    existing_bg.sections, hit.beatgrid
                )

            if not dry_run:
                t.avg_bpm = hit.beatgrid.avg_bpm
                t.is_variable_bpm = 1 if hit.beatgrid.is_variable_bpm else 0
                if import_key and hit.key is not None:
                    t.musical_key = hit.key.musical_key
                    t.camelot_key = hit.key.camelot_key
                db.upsert_track(t)
                db.save_beatgrid(t.id, hit.beatgrid)
                summary.updated += 1

            summary.details.append(
                DjayImportTrackResult(
                    track_id=t.id,
                    title=title,
                    matched=True,
                    updated=not dry_run,
                    match_source=hit.match_source,
                    avg_bpm=hit.beatgrid.avg_bpm,
                    is_variable_bpm=hit.beatgrid.is_variable_bpm,
                    camelot_key=hit.key.camelot_key if (import_key and hit.key) else t.camelot_key,
                    musical_key=hit.key.musical_key if (import_key and hit.key) else t.musical_key,
                    num_beats=hit.beatgrid.num_beats,
                    had_manual_edits=hit.had_manual_edits,
                )
            )

        # Bulk-sync all djay Pro local files + My Files folders into `djay_file_cache`
        # so unanalyzed tracks in "My Files" immediately display BPM, Camelot Key & Beatgrid!
        if not dry_run and not track_ids:
            now_iso = utc_now_iso()
            audio_exts = {".wav", ".flac", ".aiff", ".aif", ".mp3", ".m4a", ".aac", ".ogg"}
            candidates: dict[str, tuple[str | None, str | None, float | None]] = {}

            # 1. Every local file path stored in djay Pro's MediaLibrary.db
            for rec in index._db_by_uuid.values():
                for fp in rec.file_paths:
                    candidates[fp] = (rec.title or None, rec.artist or None, rec.duration_sec)

            # 2. Every file already scanned in MashedUp's My Files metadata cache
            for fm in db.list_cached_file_metas():
                fp = fm.get("file_path")
                if fp and fp not in candidates:
                    dur = fm.get("duration_sec")
                    candidates[fp] = (
                        fm.get("title"),
                        fm.get("artist"),
                        float(dur) if dur else None,
                    )

            # 3. Audio files inside configured My Files folders
            for root_str in db.get_library_folders():
                root = Path(root_str)
                if not root.is_dir():
                    continue
                for dirpath, dirnames, filenames in os.walk(root):
                    dirnames[:] = [d for d in dirnames if not d.startswith(".")]
                    for fname in filenames:
                        if fname.startswith("."):
                            continue
                        if Path(fname).suffix.lower() in audio_exts:
                            full = os.path.join(dirpath, fname)
                            if full not in candidates:
                                candidates[full] = (None, None, None)

            cache_rows: list[tuple[Any, ...]] = []
            for fp, (t_hint, a_hint, d_hint) in candidates.items():
                resolved = index.lookup_cache_record(
                    audio_path=fp,
                    title=t_hint,
                    artist=a_hint,
                    duration_sec=d_hint,
                    import_key=import_key,
                )
                if resolved is None:
                    continue
                (
                    avg_bpm,
                    is_var,
                    m_key,
                    c_key,
                    num_beats,
                    bt_json,
                    db_json,
                    had_edits,
                ) = resolved
                cache_rows.append(
                    (
                        fp,
                        avg_bpm,
                        is_var,
                        m_key,
                        c_key,
                        num_beats,
                        bt_json,
                        db_json,
                        had_edits,
                        now_iso,
                    )
                )

            summary.djay_files_synced = db.upsert_djay_file_cache_batch(cache_rows)

    return summary
