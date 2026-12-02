"""Section-based automatic sample extraction across all 3 stems.

Generates automatic Remix Deck loops directly from a track's labelled musical sections
(e.g. `Intro`, `Chorus`, `Break 2`, `Bridge`, `Chorus 2`), spanning each section's exact
beat boundaries for every stem that is acoustically active in that section.
"""

from __future__ import annotations

import re
import uuid
from typing import Any

import numpy as np

from mashedup_ingest.audio_io import rms_dbfs
from mashedup_ingest.config import (
    STEM_TYPES,
    InstrumentalLoopConfig,
    VocalLoopConfig,
)
from mashedup_ingest.loop_extractor import _active_beat_ratio, _compute_seam_score
from mashedup_ingest.models import BeatGrid, LoopRecord, Section, WordToken
from mashedup_ingest.vocal_extractor import (
    _compute_vocal_seam_score,
    _evaluate_start_boundary,
)
from mashedup_ingest.vocals import filter_hallucinated_words, is_hallucination_phrase

_SECTION_PRIORITY: dict[str, int] = {
    "chorus": 6,
    "drop": 6,
    "bridge": 5,
    "intro": 4,
    "break": 4,
    "verse": 3,
    "outro": 2,
}

_TRAILING_NUM_RE = re.compile(r"\s+\d+$")


def _title_case_section_label(raw: str) -> str:
    cleaned = " ".join((raw or "").strip().split())
    if not cleaned:
        return "Section"
    parts: list[str] = []
    for word in cleaned.split(" "):
        if "-" in word:
            parts.append("-".join(p[:1].upper() + p[1:].lower() if p else "" for p in word.split("-")))
        else:
            parts.append(word[:1].upper() + word[1:].lower())
    return " ".join(parts)


def format_section_display_labels(sections: list[Section]) -> list[str]:
    """Return clean numbered display labels matching section order.

    Examples:
      `["intro", "chorus", "break", "bridge", "break", "chorus"]`
      -> `["Intro", "Chorus", "Break", "Bridge", "Break 2", "Chorus 2"]`
    """
    counts: dict[str, int] = {}
    labels: list[str] = []
    for sec in sections:
        base_raw = _TRAILING_NUM_RE.sub("", (sec.label or "").strip()) or "section"
        key = base_raw.lower()
        n = counts.get(key, 0) + 1
        counts[key] = n
        pretty = _title_case_section_label(base_raw)
        labels.append(pretty if n == 1 else f"{pretty} {n}")
    return labels


def _max_beat_dbfs(seg: np.ndarray, sr: int, beat_dur: float) -> float:
    win = max(512, int(round(max(0.2, beat_dur) * sr)))
    if seg.size <= win:
        return rms_dbfs(seg) if seg.size > 32 else -120.0
    n_wins = max(1, seg.size // win)
    best = -120.0
    for i in range(n_wins):
        db = rms_dbfs(seg[i * win : (i + 1) * win])
        if db > best:
            best = db
    return best


def _detect_acoustic_pickup_ms(
    y: np.ndarray,
    sr: int,
    start_sec: float,
    max_pickup_sec: float,
    min_pickup_sec: float,
    silence_db: float,
) -> float:
    """Fallback acoustic pre-beat vocal onset detector when Whisper missed a pickup syllable."""
    if start_sec <= min_pickup_sec or y.size == 0:
        return 0.0
    s_downbeat = int(round(start_sec * sr))
    s_min = max(0, int(round((start_sec - max_pickup_sec) * sr)))
    if s_downbeat <= s_min + int(0.04 * sr):
        return 0.0

    post_seg = y[s_downbeat : min(len(y), s_downbeat + int(0.18 * sr))]
    if post_seg.size < 64 or rms_dbfs(post_seg) < silence_db:
        return 0.0

    hop = max(64, int(0.02 * sr))
    thresh = silence_db + 2.0
    pos = s_downbeat
    contiguous_start = s_downbeat
    while pos - hop >= s_min:
        chunk = y[pos - hop : pos]
        if rms_dbfs(chunk) >= thresh:
            contiguous_start = pos - hop
            pos -= hop
        else:
            break

    lead_sec = (s_downbeat - contiguous_start) / float(sr)
    if min_pickup_sec <= lead_sec <= max_pickup_sec:
        pre_breath = y[max(0, contiguous_start - int(0.08 * sr)) : contiguous_start]
        if pre_breath.size < 32 or rms_dbfs(pre_breath) < thresh:
            return round(lead_sec * 1000.0, 1)
    return 0.0


def extract_section_loops(
    sections: list[Section],
    stem_audios: dict[str, tuple[np.ndarray, int]],
    beatgrid: BeatGrid,
    track_id: str,
    words: list[WordToken] | None = None,
    inst_config: InstrumentalLoopConfig | None = None,
    vocal_config: VocalLoopConfig | None = None,
    section_lyrics: dict[int, str] | None = None,
    max_loops_per_stem: int = 8,
    stems_subset: tuple[str, ...] = STEM_TYPES,
) -> list[LoopRecord]:
    """Build exact-boundary automatic samples for every active stem in each labelled section."""
    inst_cfg = inst_config or InstrumentalLoopConfig()
    voc_cfg = vocal_config or VocalLoopConfig()

    effective_sections = list(sections)
    if not effective_sections and beatgrid.num_beats >= 2:
        sb = beatgrid.downbeat_indices[0] if beatgrid.downbeat_indices else 0
        eb = beatgrid.downbeat_indices[-1] if len(beatgrid.downbeat_indices) >= 2 else beatgrid.num_beats - 1
        if eb > sb:
            effective_sections = [
                Section(
                    label="section",
                    start_beat=sb,
                    end_beat=eb,
                    start_sec=beatgrid.beat_time(sb),
                    end_sec=beatgrid.beat_time(eb),
                )
            ]

    if not effective_sections:
        return []

    display_labels = format_section_display_labels(effective_sections)
    beat_dur = beatgrid.median_beat_duration()
    max_pickup_sec = min(voc_cfg.max_pickup_beats * beat_dur, voc_cfg.max_pickup_ms / 1000.0)
    min_pickup_sec = voc_cfg.min_pickup_ms / 1000.0
    tol_sec = voc_cfg.word_boundary_tolerance_ms / 1000.0

    clean_words: list[WordToken] = []
    if "vocals" in stem_audios and words:
        vy, vsr = stem_audios["vocals"]
        clean_words = filter_hallucinated_words(
            words,
            audio=vy,
            sr=vsr,
            silence_threshold_dbfs=voc_cfg.silence_threshold_dbfs,
            min_confidence=voc_cfg.min_word_confidence,
        )

    all_records: list[LoopRecord] = []

    for stem_type in STEM_TYPES:
        if stem_type not in stems_subset or stem_type not in stem_audios:
            continue

        raw_y, sr = stem_audios[stem_type]
        if raw_y.size == 0 or sr <= 0:
            continue
        y = raw_y.astype(np.float32, copy=False)
        if y.ndim > 1:
            y = np.mean(y, axis=0, dtype=np.float32)

        silence_thresh = (
            voc_cfg.silence_threshold_dbfs if stem_type == "vocals" else inst_cfg.silence_threshold_dbfs
        )
        if rms_dbfs(y) < silence_thresh - 8.0:
            continue

        dur = len(y) / float(sr)
        raw_candidates: list[dict[str, Any]] = []

        for sec_idx, sec in enumerate(effective_sections):
            sb = int(sec.start_beat)
            eb = int(sec.end_beat)
            if eb <= sb:
                continue

            start_sec = sec.start_sec if (sec.start_sec > 0.0 or sb == 0) else beatgrid.beat_time(sb)
            end_sec = sec.end_sec if sec.end_sec > start_sec else beatgrid.beat_time(eb)
            start_sec = max(0.0, min(dur, float(start_sec)))
            end_sec = max(start_sec, min(dur, float(end_sec)))
            if end_sec <= start_sec + 0.35:
                continue

            s_idx = max(0, int(round(start_sec * sr)))
            e_idx = min(len(y), int(round(end_sec * sr)))
            seg = y[s_idx:e_idx]
            if seg.size < int(0.30 * sr):
                continue

            sec_db = rms_dbfs(seg)
            sec_rms_lin = float(np.sqrt(np.mean(np.square(seg, dtype=np.float64))))
            act_ratio = _active_beat_ratio(
                seg,
                sr,
                beat_dur=beat_dur,
                threshold_db=silence_thresh - 4.0,
            )
            max_b_db = _max_beat_dbfs(seg, sr, beat_dur=beat_dur)

            raw_candidates.append(
                {
                    "sec_idx": sec_idx,
                    "sec": sec,
                    "display_label": display_labels[sec_idx],
                    "start_beat": sb,
                    "end_beat": eb,
                    "bar_count": max(1, int(round((eb - sb) / 4.0))),
                    "start_sec": start_sec,
                    "end_sec": end_sec,
                    "rms_db": sec_db,
                    "rms_lin": sec_rms_lin,
                    "active_beat_ratio": act_ratio,
                    "max_beat_db": max_b_db,
                }
            )

        if not raw_candidates:
            continue

        above_floor = [c["rms_db"] for c in raw_candidates if c["rms_db"] >= silence_thresh]
        if not above_floor:
            # Check if vocals have brief isolated phrases that dip the whole-section average
            if stem_type == "vocals":
                above_peak = [c["max_beat_db"] for c in raw_candidates if c["max_beat_db"] >= silence_thresh + 3.0]
                if not above_peak:
                    continue
                p85 = float(np.percentile(above_peak, 85))
            else:
                continue
        else:
            p85 = float(np.percentile(above_floor, 85))

        adaptive_floor = max(silence_thresh, p85 - (13.0 if stem_type == "vocals" else 15.0))

        active_candidates: list[dict[str, Any]] = []
        for c in raw_candidates:
            if stem_type == "vocals":
                is_active = (
                    (c["rms_db"] >= adaptive_floor and c["active_beat_ratio"] >= 0.12)
                    or (c["max_beat_db"] >= adaptive_floor + 3.0 and c["rms_db"] >= silence_thresh - 4.0)
                )
            else:
                is_active = c["rms_db"] >= adaptive_floor and c["active_beat_ratio"] >= 0.20
            if is_active:
                active_candidates.append(c)

        if not active_candidates:
            continue

        # Cap to max_loops_per_stem (default 8 Remix Deck slots), preserving chronological section order
        if len(active_candidates) > max_loops_per_stem:
            ranked = sorted(
                active_candidates,
                key=lambda c: (
                    _SECTION_PRIORITY.get(c["sec"].label.lower(), 3),
                    c["rms_db"],
                    -c["sec_idx"],
                ),
                reverse=True,
            )[:max_loops_per_stem]
            ranked.sort(key=lambda c: c["sec_idx"])
            active_candidates = ranked

        rms_vals = [c["rms_lin"] for c in active_candidates]
        r_lo, r_hi = min(rms_vals), max(rms_vals)

        for slot_idx, c in enumerate(active_candidates):
            if len(active_candidates) > 1 and (r_hi - r_lo) > 1e-8:
                energy_score = 0.15 + 0.85 * ((c["rms_lin"] - r_lo) / (r_hi - r_lo))
            else:
                energy_score = float(np.clip((c["rms_db"] + 38.0) / 34.0, 0.20, 1.0))

            pickup_ms = 0.0
            lyrics_text: str | None = None
            start_sec = c["start_sec"]
            end_sec = c["end_sec"]

            if stem_type == "vocals":
                if section_lyrics and c["sec_idx"] in section_lyrics:
                    raw_lyr = section_lyrics[c["sec_idx"]]
                    if raw_lyr and not is_hallucination_phrase(raw_lyr):
                        lyrics_text = raw_lyr.strip()

                start_ok, pickup_sec = _evaluate_start_boundary(
                    start_sec=start_sec,
                    words=clean_words,
                    tol_sec=tol_sec,
                    min_pickup_sec=min_pickup_sec,
                    max_pickup_sec=max_pickup_sec,
                )
                if start_ok and pickup_sec > 0.0:
                    pickup_ms = round(pickup_sec * 1000.0, 1)
                else:
                    pickup_ms = _detect_acoustic_pickup_ms(
                        y=y,
                        sr=sr,
                        start_sec=start_sec,
                        max_pickup_sec=max_pickup_sec,
                        min_pickup_sec=min_pickup_sec,
                        silence_db=silence_thresh,
                    )

                eff_start_sec = max(0.0, start_sec - pickup_ms / 1000.0)
                if not lyrics_text and clean_words:
                    win_w = [
                        w.clean_text
                        for w in clean_words
                        if w.start_sec >= eff_start_sec - tol_sec and w.end_sec <= end_sec + tol_sec
                    ]
                    joined = " ".join(win_w).strip()
                    if joined and not is_hallucination_phrase(joined):
                        lyrics_text = joined

                seam = _compute_vocal_seam_score(y, sr, eff_start_sec, end_sec)
            else:
                seam = _compute_seam_score(y, sr, beatgrid, c["start_beat"], c["end_beat"])

            all_records.append(
                LoopRecord(
                    id=f"{track_id}_{stem_type}_sec{c['sec_idx']}_{uuid.uuid4().hex[:6]}",
                    track_id=track_id,
                    stem_type=stem_type,
                    slot_order=slot_idx,
                    label=c["display_label"],
                    lyrics_text=lyrics_text,
                    start_beat=c["start_beat"],
                    end_beat=c["end_beat"],
                    bar_count=c["bar_count"],
                    pickup_ms=pickup_ms,
                    energy_score=round(float(np.clip(energy_score, 0.0, 1.0)), 4),
                    seam_score=round(float(np.clip(seam, 0.0, 1.0)), 4),
                    warp_mode="beat_lock",
                    is_pinned=0,
                    is_hidden=0,
                    section_index=c["sec_idx"],
                    start_sec=round(start_sec, 4),
                    end_sec=round(end_sec, 4),
                    section_label=c["sec"].label,
                )
            )

    return all_records
