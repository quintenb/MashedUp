"""Tests for Algoriddim djay Pro beatgrid, TSAF & key importer."""

from __future__ import annotations

import plistlib
import sqlite3
import struct
import zlib
from pathlib import Path

import pytest

from mashedup_ingest.config import BeatGridConfig, PipelineConfig, VocalLoopConfig
from mashedup_ingest.db import LibraryDB
from mashedup_ingest.djay import (
    DjayBeatGridEdits,
    DjayLibraryIndex,
    apply_djay_beatgrid_edits,
    decode_compressed_beats,
    djay_key_index_to_key,
    import_djay_into_library,
    parse_djay_metadata_file,
    parse_tsaf,
)
from mashedup_ingest.models import BeatGrid, Section, TrackRecord
from mashedup_ingest.pipeline import run_ingest_pipeline
from tests.conftest import SyntheticTrackBundle


def _align4(buf: bytearray) -> None:
    while len(buf) % 4 != 0:
        buf.append(0)


def _tsaf_str(buf: bytearray, text: str) -> None:
    buf.append(0x08)
    buf.extend(text.encode("utf-8"))
    buf.append(0x00)


def _tsaf_f32(buf: bytearray, val: float) -> None:
    buf.append(0x13)
    _align4(buf)
    buf.extend(struct.pack("<f", val))


def _tsaf_data(buf: bytearray, payload: bytes) -> None:
    buf.append(0x15)
    _align4(buf)
    buf.extend(struct.pack("<I", len(payload)))
    buf.extend(payload)
    _align4(buf)


def _build_synthetic_tsaf_user_data(
    uuid: str,
    title: str,
    artist: str,
    duration: float,
    first_downbeat_pos: float | None = None,
    tempo_exp: int = 0,
    nr_of_beat_shift: int = 0,
    fractional_beat_shift: float = 0.0,
    manual_bpm: float | None = None,
) -> bytes:
    """Build a valid TSAF blob mirroring `ADCMediaItemUserData` with `ADCBeatGridEdits`."""
    buf = bytearray(struct.pack("<4sHHIII", b"TSAF", 3, 3, 2, 0, 10))
    # Root object: ADCMediaItemUserData
    buf.append(0x2B)
    _tsaf_str(buf, "ADCMediaItemUserData")

    # uuid
    _tsaf_str(buf, uuid)
    _tsaf_str(buf, "uuid")

    # titleIDs array (1 element)
    buf.append(0x0B)
    _align4(buf)
    buf.extend(struct.pack("<I", 1))
    buf.append(0x2B)
    _tsaf_str(buf, "ADCMediaItemTitleID")
    _tsaf_str(buf, title)
    _tsaf_str(buf, "title")
    _tsaf_str(buf, artist)
    _tsaf_str(buf, "artist")
    _tsaf_f32(buf, duration)
    _tsaf_str(buf, "duration")
    buf.append(0x00)  # end ADCMediaItemTitleID
    _tsaf_str(buf, "titleIDs")

    # beatGridEdits
    buf.append(0x2B)
    _tsaf_str(buf, "ADCBeatGridEdits")
    if first_downbeat_pos is not None:
        _tsaf_f32(buf, first_downbeat_pos)
        _tsaf_str(buf, "firstDownbeatPosition")
    buf.extend(bytes([0x0F, nr_of_beat_shift & 0xFF]))
    _tsaf_str(buf, "nrOfBeatShift")
    buf.extend(bytes([0x0F, tempo_exp & 0xFF]))
    _tsaf_str(buf, "firstGridSegmentTempoExponent")
    buf.extend(bytes([0x0F, tempo_exp & 0xFF]))
    _tsaf_str(buf, "lastGridSegmentTempoExponent")
    _tsaf_f32(buf, fractional_beat_shift)
    _tsaf_str(buf, "fractionalBeatShift")
    buf.append(0x00)  # end ADCBeatGridEdits
    _tsaf_str(buf, "beatGridEdits")

    if manual_bpm is not None:
        _tsaf_f32(buf, manual_bpm)
        _tsaf_str(buf, "manualBPM")

    # Include an unaligned NSData payload to verify 4-byte trailing padding
    _tsaf_data(buf, b"abc")
    _tsaf_str(buf, "rawBlob")

    buf.append(0x00)  # end ADCMediaItemUserData
    return bytes(buf)


def _build_synthetic_tsaf_location(uuid: str, file_path: Path, title: str, artist: str) -> bytes:
    buf = bytearray(struct.pack("<4sHHIII", b"TSAF", 3, 3, 2, 0, 8))
    buf.append(0x2B)
    _tsaf_str(buf, "ADCMediaItemLocation")
    _tsaf_str(buf, uuid)
    _tsaf_str(buf, "uuid")

    buf.append(0x0B)
    _align4(buf)
    buf.extend(struct.pack("<I", 1))
    buf.append(0x2B)
    _tsaf_str(buf, "ADCMediaItemTitleID")
    _tsaf_str(buf, title)
    _tsaf_str(buf, "title")
    _tsaf_str(buf, artist)
    _tsaf_str(buf, "artist")
    buf.append(0x00)
    _tsaf_str(buf, "titleIDs")

    buf.append(0x0B)
    _align4(buf)
    buf.extend(struct.pack("<I", 1))
    buf.append(0x21)  # NSURL(relativeString, baseURL=nil)
    _tsaf_str(buf, file_path.resolve().as_uri())
    buf.append(0x00)
    _tsaf_str(buf, "sourceURIs")

    buf.append(0x00)
    return bytes(buf)


def _build_synthetic_tsaf_analyzed(
    uuid: str,
    title: str,
    artist: str,
    bpm: float,
    key_index: int,
    straight: bool = True,
) -> bytes:
    buf = bytearray(struct.pack("<4sHHIII", b"TSAF", 3, 3, 2, 0, 8))
    buf.append(0x2B)
    _tsaf_str(buf, "ADCMediaItemAnalyzedData")
    _tsaf_str(buf, uuid)
    _tsaf_str(buf, "uuid")

    buf.append(0x0B)
    _align4(buf)
    buf.extend(struct.pack("<I", 1))
    buf.append(0x2B)
    _tsaf_str(buf, "ADCMediaItemTitleID")
    _tsaf_str(buf, title)
    _tsaf_str(buf, "title")
    _tsaf_str(buf, artist)
    _tsaf_str(buf, "artist")
    buf.append(0x00)
    _tsaf_str(buf, "titleIDs")

    _tsaf_f32(buf, bpm)
    _tsaf_str(buf, "bpm")
    buf.extend(bytes([0x0F, key_index & 0xFF]))
    _tsaf_str(buf, "keySignatureIndex")
    buf.append(0x0D if straight else 0x0C)
    _tsaf_str(buf, "isStraightGrid")

    buf.append(0x00)
    return bytes(buf)


def _write_synthetic_djay_metadata(
    meta_root: Path,
    file_hash: str,
    title: str,
    artist: str,
    duration_sec: float,
    beat_times: list[float],
    first_downbeat_index: int = 0,
    bpm: float = 124.0,
    straight_grid: bool = True,
    key_index: int = 1,  # A minor (8A)
) -> Path:
    sub = meta_root / file_hash[:2]
    sub.mkdir(parents=True, exist_ok=True)
    out = sub / f"{file_hash}.djayMetadata"
    packed = struct.pack(f">{len(beat_times)}f", *beat_times)
    payload = {
        "info": {
            "Name": title,
            "Artist": artist,
            "Duration": int(round(duration_sec)),
            "source": 1,
        },
        "keyInfo": {
            "keyIndex": key_index,
            "keyConfidence": 0.91,
            "version": 2,
        },
        "deepBeatTrackerInfo": {
            "compressedBeats": zlib.compress(packed),
            "firstDownBeatIndex": first_downbeat_index,
            "bpm": bpm,
            "straightBPM": bpm,
            "straightGrid": straight_grid,
            "version": 8,
        },
    }
    with out.open("wb") as fh:
        plistlib.dump(payload, fh, fmt=plistlib.FMT_BINARY)
    return out


def test_djay_key_index_to_camelot_all_24_keys() -> None:
    # Verified empirically against real djay Pro metadata + Essentia
    assert djay_key_index_to_key(0) == ("C major", "8B")
    assert djay_key_index_to_key(1) == ("A minor", "8A")
    assert djay_key_index_to_key(5) == ("B minor", "10A")
    assert djay_key_index_to_key(11) == ("D minor", "7A")
    assert djay_key_index_to_key(12) == ("F# major", "2B")
    assert djay_key_index_to_key(14) == ("G major", "9B")
    assert djay_key_index_to_key(15) == ("E minor", "9A")
    assert djay_key_index_to_key(16) == ("Ab major", "4B")
    assert djay_key_index_to_key(17) == ("F minor", "4A")
    assert djay_key_index_to_key(20) == ("Bb major", "6B")
    assert djay_key_index_to_key(23) == ("Ab minor", "1A")

    # All 24 indices must map bijectively onto the 24 Camelot keys
    camelots = {djay_key_index_to_key(i)[1] for i in range(24)}
    assert len(camelots) == 24
    with pytest.raises(ValueError):
        djay_key_index_to_key(24)


def test_tsaf_parser_and_compressed_beats_roundtrip(tmp_path: Path) -> None:
    blob = _build_synthetic_tsaf_user_data(
        uuid="abc123",
        title="Test Song",
        artist="Test Artist",
        duration=182.5,
        first_downbeat_pos=0.75,
        tempo_exp=-1,
        nr_of_beat_shift=2,
        fractional_beat_shift=0.1,
        manual_bpm=160.0,
    )
    decoded = parse_tsaf(blob)
    assert decoded["__class__"] == "ADCMediaItemUserData"
    assert decoded["uuid"] == "abc123"
    assert abs(decoded["manualBPM"] - 160.0) < 1e-4
    assert decoded["rawBlob"] == b"abc"
    bge = decoded["beatGridEdits"]
    assert abs(bge["firstDownbeatPosition"] - 0.75) < 1e-4
    assert bge["firstGridSegmentTempoExponent"] == -1
    assert bge["nrOfBeatShift"] == 2
    assert abs(bge["fractionalBeatShift"] - 0.1) < 1e-4

    # Verify zlib big-endian float32 beat decoding
    beats = [0.25 + i * 0.48 for i in range(32)]
    meta_file = _write_synthetic_djay_metadata(
        tmp_path / "Metadata",
        "deadbeef1234",
        "Test Song",
        "Test Artist",
        180.0,
        beats,
        first_downbeat_index=2,
        bpm=125.0,
        key_index=5,
    )
    entry = parse_djay_metadata_file(meta_file)
    assert entry is not None
    assert len(entry.beat_times) == 32
    assert abs(entry.beat_times[0] - 0.25) < 1e-4
    assert entry.first_downbeat_index == 2
    assert entry.key_index == 5
    assert decode_compressed_beats(b"") == []


def test_apply_beatgrid_edits_double_tempo_and_downbeat_shift() -> None:
    # 80 BPM base grid -> user sets x2 (tempoExponent=-1, manualBPM=160) & shifts downbeat
    step_80 = 60.0 / 80.0  # 0.75s
    beats_80 = [0.10 + i * step_80 for i in range(16)]
    edits = DjayBeatGridEdits(
        first_downbeat_position=0.10 + 0.375 + 0.010,  # beat #1 (+10ms nudge)
        first_tempo_exponent=-1,
        last_tempo_exponent=-1,
        manual_bpm=160.0,
    )
    bg, had_edits = apply_djay_beatgrid_edits(
        beat_times=beats_80,
        first_downbeat_index=0,
        straight_grid=True,
        analyzed_bpm=80.0,
        edits=edits,
    )
    assert had_edits is True
    assert bg.tracker_backend == "djay-pro"
    assert abs(bg.avg_bpm - 160.0) < 0.2
    assert bg.num_beats == 31  # 15 intervals * 2 + 1
    assert bg.downbeat_indices[0] == 1
    assert abs(bg.beat_times[1] - (0.10 + 0.375 + 0.010)) < 1e-3


def test_apply_beatgrid_edits_multi_anchor_downbeat_markers() -> None:
    # 120 BPM track with a 2-beat turnaround bar at beat 12 -> manual djay anchor placed on beat 14
    beats = [0.20 + i * 0.50 for i in range(28)]
    edits = DjayBeatGridEdits(
        downbeat_markers=[beats[0], beats[14]],
    )
    bg, had_edits = apply_djay_beatgrid_edits(
        beat_times=beats,
        first_downbeat_index=0,
        straight_grid=True,
        analyzed_bpm=120.0,
        edits=edits,
    )
    assert had_edits is True
    assert bg.downbeat_indices == [0, 4, 8, 12, 14, 18, 22, 26]


def test_import_djay_into_library_and_pipeline_integration(
    tmp_path: Path,
    synthetic_track: SyntheticTrackBundle,
) -> None:
    # Create synthetic djay Pro MediaLibrary.db + Metadata dir matching synthetic_track
    djay_db = tmp_path / "MediaLibrary.db"
    meta_dir = tmp_path / "Metadata"
    uuid = "1122334455667788"

    step = 60.0 / 124.0
    djay_beats = [0.02 + i * step for i in range(64)]
    track_dur = float(synthetic_track.beatgrid.beat_times[-1])

    _write_synthetic_djay_metadata(
        meta_dir,
        "aabbccddeeff0011",
        title="Synthetic Test Mix",
        artist="MashedUp QA",
        duration_sec=track_dur,
        beat_times=djay_beats,
        first_downbeat_index=0,
        bpm=124.0,
        straight_grid=True,
        key_index=1,  # A minor (8A)
    )

    conn = sqlite3.connect(str(djay_db))
    conn.execute("CREATE TABLE database2 (collection TEXT, key TEXT, data BLOB)")
    conn.execute(
        "INSERT INTO database2 VALUES (?, ?, ?)",
        (
            "localMediaItemLocations",
            uuid,
            _build_synthetic_tsaf_location(uuid, synthetic_track.mix_path, "Synthetic Test Mix", "MashedUp QA"),
        ),
    )
    conn.execute(
        "INSERT INTO database2 VALUES (?, ?, ?)",
        (
            "mediaItemAnalyzedData",
            uuid,
            _build_synthetic_tsaf_analyzed(uuid, "Synthetic Test Mix", "MashedUp QA", 124.0, 1, True),
        ),
    )
    conn.execute(
        "INSERT INTO database2 VALUES (?, ?, ?)",
        (
            "mediaItemUserData",
            uuid,
            _build_synthetic_tsaf_user_data(
                uuid,
                "Synthetic Test Mix",
                "MashedUp QA",
                track_dur,
                first_downbeat_pos=0.02 + 2 * step,  # shift downbeat to beat index 2
            ),
        ),
    )
    conn.commit()
    conn.close()

    # 1. Verify direct index lookup matches exact path & applies manual edit
    idx = DjayLibraryIndex(djay_db_path=djay_db, metadata_dir=meta_dir)
    hit = idx.lookup(synthetic_track.mix_path)
    assert hit is not None
    assert hit.match_source == "exact_path"
    assert hit.had_manual_edits is True
    assert hit.beatgrid.downbeat_indices[0] == 2
    assert hit.key is not None and hit.key.camelot_key == "8A"

    # 2. Verify `import_djay_into_library` updates MashedUp SQLite DB and preserves/remaps sections
    mashedup_db = tmp_path / "library.db"
    with LibraryDB(mashedup_db) as db:
        db.upsert_track(
            TrackRecord(
                id="track_test_1",
                file_path=str(synthetic_track.mix_path.resolve()),
                title="Synthetic Test Mix",
                artist="MashedUp QA",
                duration_sec=track_dur,
                avg_bpm=120.0,
                musical_key="C major",
                camelot_key="8B",
                analysis_status="ready",
            )
        )
        db.save_beatgrid(
            "track_test_1",
            BeatGrid(
                beat_times=[0.5 * i for i in range(60)],
                downbeat_indices=list(range(0, 60, 4)),
                sections=[Section(label="drop", start_beat=16, end_beat=32, start_sec=8.0, end_sec=16.0)],
                avg_bpm=120.0,
            ),
        )

    summary = import_djay_into_library(
        db_path=mashedup_db,
        djay_db_path=djay_db,
        metadata_dir=meta_dir,
        import_key=True,
    )
    assert summary.matched == 1
    assert summary.updated == 1
    assert summary.manual_edits_applied == 1

    with LibraryDB(mashedup_db) as db:
        t = db.get_track("track_test_1")
        bg = db.get_beatgrid("track_test_1")
        assert t is not None and bg is not None
        assert abs((t.avg_bpm or 0.0) - 124.0) < 0.1
        assert t.camelot_key == "8A"
        assert t.musical_key == "A minor"
        assert bg.downbeat_indices[0] == 2
        assert len(bg.sections) == 1
        assert bg.sections[0].label == "drop"

    # 3. Verify `run_ingest_pipeline` uses djay beatgrid seamlessly when configured
    cfg = PipelineConfig(
        db_path=tmp_path / "pipeline.db",
        stems_cache_dir=tmp_path / "stems",
        report_dir=tmp_path / "reports",
        beatgrid=BeatGridConfig(
            use_djay_beatgrid=True,
            djay_db_path=djay_db,
            djay_metadata_dir=meta_dir,
            use_beat_this=False,
            use_allin1=False,
        ),
        vocal_loops=VocalLoopConfig(skip_asr=True),
        prefer_djay_key=True,
    )
    res = run_ingest_pipeline(
        audio_path=synthetic_track.mix_path,
        config=cfg,
        preseparated_stems_dir=synthetic_track.stems_dir,
        generate_report=False,
    )
    assert res.beatgrid.tracker_backend == "djay-pro"
    assert abs(res.beatgrid.avg_bpm - 124.0) < 0.1
    assert res.beatgrid.downbeat_indices[0] == 2
    assert res.key.backend == "djay-pro"
    assert res.key.camelot_key == "8A"
