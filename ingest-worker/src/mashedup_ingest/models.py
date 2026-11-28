"""Typed data models shared across the MashedUp ingest pipeline."""

from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path
from typing import Any


@dataclass(slots=True)
class StemPaths:
    """Paths to cached lossless stems for a single track."""

    stems_dir: Path
    drums: Path
    bass: Path
    melody: Path
    vocals: Path

    def path_for(self, stem_type: str) -> Path:
        mapping = {
            "drums": self.drums,
            "bass": self.bass,
            "melody": self.melody,
            "vocals": self.vocals,
        }
        if stem_type not in mapping:
            raise ValueError(f"Unknown stem_type: {stem_type!r}")
        return mapping[stem_type]

    def all_exist(self) -> bool:
        return all(p.is_file() and p.stat().st_size > 0 for p in (self.drums, self.bass, self.melody, self.vocals))


@dataclass(slots=True)
class Section:
    """Structural musical section aligned to beat indices."""

    label: str  # intro | verse | chorus | drop | break | outro | bridge
    start_beat: int
    end_beat: int
    start_sec: float = 0.0
    end_sec: float = 0.0

    def to_dict(self) -> dict[str, Any]:
        return {
            "label": self.label,
            "start_beat": int(self.start_beat),
            "end_beat": int(self.end_beat),
            "start_sec": round(float(self.start_sec), 4),
            "end_sec": round(float(self.end_sec), 4),
        }

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> Section:
        return cls(
            label=str(data["label"]),
            start_beat=int(data["start_beat"]),
            end_beat=int(data["end_beat"]),
            start_sec=float(data.get("start_sec", 0.0)),
            end_sec=float(data.get("end_sec", 0.0)),
        )


@dataclass(slots=True)
class BeatGrid:
    """Dynamic beatgrid with exact beat timestamps, downbeat indices, and phrase sections."""

    beat_times: list[float]
    downbeat_indices: list[int]
    sections: list[Section] = field(default_factory=list)
    avg_bpm: float = 120.0
    bpm_std: float = 0.0
    is_variable_bpm: bool = False
    tracker_backend: str = "beat-this"
    structure_backend: str = "novelty"

    @property
    def num_beats(self) -> int:
        return len(self.beat_times)

    @property
    def num_bars(self) -> int:
        return max(0, len(self.downbeat_indices) - 1)

    def beat_time(self, beat_idx: int) -> float:
        """Return timestamp for beat_idx, extrapolating cleanly for the final boundary."""
        if not self.beat_times:
            return 0.0
        if 0 <= beat_idx < len(self.beat_times):
            return self.beat_times[beat_idx]
        if beat_idx < 0:
            step = self.median_beat_duration()
            return max(0.0, self.beat_times[0] + beat_idx * step)
        step = self.median_beat_duration()
        return self.beat_times[-1] + (beat_idx - (len(self.beat_times) - 1)) * step

    def median_beat_duration(self) -> float:
        if len(self.beat_times) < 2:
            return 60.0 / max(self.avg_bpm, 1.0)
        diffs = [
            self.beat_times[i + 1] - self.beat_times[i]
            for i in range(len(self.beat_times) - 1)
            if self.beat_times[i + 1] > self.beat_times[i]
        ]
        if not diffs:
            return 60.0 / max(self.avg_bpm, 1.0)
        diffs.sort()
        return diffs[len(diffs) // 2]

    def section_at_beat(self, beat_idx: int) -> Section | None:
        for sec in self.sections:
            if sec.start_beat <= beat_idx < sec.end_beat:
                return sec
        return None


@dataclass(slots=True)
class KeyResult:
    """Detected harmonic key & Camelot wheel representation."""

    musical_key: str  # e.g. 'A minor'
    camelot_key: str  # e.g. '8A'
    confidence: float
    backend: str = "essentia"


@dataclass(slots=True)
class WordToken:
    """Word-level vocal transcription timestamp from mlx-whisper."""

    text: str
    start_sec: float
    end_sec: float
    confidence: float = 1.0

    @property
    def clean_text(self) -> str:
        return self.text.strip()


@dataclass(slots=True)
class LoopRecord:
    """Non-destructive loop pointer persisted in SQLite `loops` table."""

    id: str
    track_id: str
    stem_type: str  # drums | bass | melody | vocals
    slot_order: int  # 0..7 minimal -> peak energy
    label: str
    start_beat: int
    end_beat: int
    bar_count: int
    energy_score: float
    seam_score: float
    lyrics_text: str | None = None
    pickup_ms: float = 0.0
    warp_mode: str = "beat_lock"
    is_pinned: int = 0
    is_hidden: int = 0
    section_index: int | None = None
    # Transient metadata (useful for reports / debugging, not required in DB columns)
    start_sec: float = 0.0
    end_sec: float = 0.0
    section_label: str | None = None
    clip_rel_path: str | None = None


@dataclass(slots=True)
class TrackRecord:
    """Track metadata persisted in SQLite `tracks` table."""

    id: str
    file_path: str
    title: str | None = None
    artist: str | None = None
    duration_sec: float = 0.0
    avg_bpm: float | None = None
    musical_key: str | None = None
    camelot_key: str | None = None
    is_variable_bpm: int = 0
    integrated_lufs: float | None = None
    stems_dir: str | None = None
    analysis_status: str = "pending"
    created_at: str | None = None


@dataclass(slots=True)
class AnalysisResult:
    """Complete result returned by analyzing one audio track."""

    track: TrackRecord
    stems: StemPaths
    beatgrid: BeatGrid
    key: KeyResult
    words: list[WordToken]
    loops: list[LoopRecord]
    report_path: Path | None = None

    def loops_by_stem(self) -> dict[str, list[LoopRecord]]:
        grouped: dict[str, list[LoopRecord]] = {
            "drums": [],
            "bass": [],
            "melody": [],
            "vocals": [],
        }
        for loop in sorted(self.loops, key=lambda x: (x.stem_type, x.slot_order)):
            grouped.setdefault(loop.stem_type, []).append(loop)
        return grouped
