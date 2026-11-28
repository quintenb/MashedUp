"""Hybrid audio + lyric vocal chorus, phrase & repeatable hook extractor.

Combines direct vocal-stem energy & acoustic self-similarity with Whisper word alignment:
- Extracts complete musical choruses & extended vocal phrases (8 / 16 / 32 bars)
- Extracts repeatable vocal hooks & chants (2 / 4 bars) that loop cleanly over drops
- Never cuts mid-word on clean transcripts and supports anacrusis (`pickup_ms`) lead-ins
- Rejects Whisper hallucinations (e.g. phantom "Thank you." on silence) and still extracts
  vocal hooks accurately even when ASR misses stylized, patois, or heavily processed singing.
"""

from __future__ import annotations

import re
import uuid
from dataclasses import dataclass
from difflib import SequenceMatcher

import librosa
import numpy as np
from sklearn.metrics.pairwise import cosine_similarity

from mashedup_ingest.audio_io import rms_dbfs
from mashedup_ingest.config import VocalLoopConfig
from mashedup_ingest.models import BeatGrid, LoopRecord, WordToken
from mashedup_ingest.vocals import filter_hallucinated_words, is_hallucination_phrase

_NON_WORD_RE = re.compile(r"[^a-z0-9'\s]+")


@dataclass(slots=True)
class _VocalCandidate:
    start_db_pos: int
    end_db_pos: int
    start_beat: int
    end_beat: int
    bar_count: int
    start_sec: float
    end_sec: float
    pickup_ms: float
    section_label: str
    role: str  # "chorus" | "phrase" | "repeatable"
    words: list[WordToken]
    lyrics_text: str | None
    normalized_text: str
    rms_db: float
    rms_lin: float
    active_bar_ratio: float
    descriptor: np.ndarray
    phrase_align_score: float = 0.0
    completeness_score: float = 0.0
    repetition_score: float = 0.0
    breathing_score: float = 0.0
    section_score: float = 0.0
    seam_score: float = 0.0
    role_score: float = 0.0


def extract_vocal_loops(
    audio: np.ndarray,
    sr: int,
    beatgrid: BeatGrid,
    words: list[WordToken],
    track_id: str,
    config: VocalLoopConfig | None = None,
) -> list[LoopRecord]:
    """Extract up to `config.max_loops` vocal choruses, phrases, and repeatable hooks."""
    cfg = config or VocalLoopConfig()
    if audio.size == 0 or beatgrid.num_beats < 4:
        return []

    y = audio.astype(np.float32, copy=False)
    if y.ndim > 1:
        y = np.mean(y, axis=0, dtype=np.float32)

    # Whole vocal stem silent? (Instrumental track)
    if rms_dbfs(y) < cfg.silence_threshold_dbfs - 8.0:
        return []

    # Regularize downbeats to consistent musical bars (defends against legacy mixed 2/4-beat grids)
    downbeats = _canonical_bar_downbeats(beatgrid.num_beats, beatgrid.downbeat_indices)
    n_bars = len(downbeats) - 1
    if n_bars < 1:
        return []

    duration_sec = len(y) / float(sr)

    # Filter out Whisper hallucinations, silent phantom words, and degenerate repetition loops
    clean_words = filter_hallucinated_words(
        words,
        audio=y,
        sr=sr,
        silence_threshold_dbfs=cfg.silence_threshold_dbfs,
        min_confidence=cfg.min_word_confidence,
    )

    # 1. Analyze per-bar vocal energy, activity, and acoustic descriptors (CQT + MFCC + envelope)
    bar_rms_db, raw_active, bar_feats = _analyze_bars(y, sr, beatgrid, downbeats, cfg)
    raw_active_dbs = [db for db, act in zip(bar_rms_db, raw_active) if act]
    if not raw_active_dbs:
        return []

    # Adaptive vocal floor: ignore quiet reverb/decay tails far below lead-vocal level
    peak_vocal_db = float(np.percentile(raw_active_dbs, 85))
    active_thresh_db = max(cfg.silence_threshold_dbfs, peak_vocal_db - 10.0)
    bar_active = [db >= active_thresh_db for db in bar_rms_db]
    if not any(bar_active):
        bar_active = raw_active
        active_thresh_db = cfg.silence_threshold_dbfs
    min_usable_db = max(cfg.silence_threshold_dbfs, peak_vocal_db - 9.0)

    # 2. Bar-level Vocal Self-Similarity Matrix for language-agnostic chorus & hook repetition
    bar_ssm = _compute_bar_ssm(bar_feats, bar_active)

    # 3. Identify contiguous active vocal regions (bridging <= 2-bar instrumental breaths)
    vocal_regions = _find_vocal_regions(bar_active, max_gap_bars=2)

    # 4. Collect musically meaningful anchor downbeats:
    #    - `long_anchors`: structural phrase starts (section starts, vocal entries, 4b/8b grid) for 8b/16b/32b
    #    - `all_anchors`: also includes 2b grid & Whisper phrase starts for 2b/4b repeatable hooks
    all_anchors, long_anchors = _collect_anchor_bars(
        beatgrid=beatgrid,
        downbeats=downbeats,
        bar_active=bar_active,
        vocal_regions=vocal_regions,
        clean_words=clean_words,
    )

    beat_dur = beatgrid.median_beat_duration()
    max_pickup_sec = min(cfg.max_pickup_beats * beat_dur, cfg.max_pickup_ms / 1000.0)
    min_pickup_sec = cfg.min_pickup_ms / 1000.0
    tol_sec = cfg.word_boundary_tolerance_ms / 1000.0

    # Frame-level RMS envelope for quiet-boundary verification when words are absent
    hop = 512
    frame_rms = librosa.feature.rms(y=y, frame_length=1024, hop_length=hop)[0]
    frame_db = 20.0 * np.log10(np.maximum(frame_rms, 1e-10))
    frame_times = librosa.frames_to_time(np.arange(len(frame_db)), sr=sr, hop_length=hop)

    # Allowed bar lengths (always include configured lengths that fit the track; fallback to 1b on tiny clips)
    bar_lengths = [b for b in cfg.candidate_bar_lengths if b <= n_bars]
    if not bar_lengths:
        bar_lengths = [max(1, min(n_bars, 2))]

    candidates: list[_VocalCandidate] = []
    seen_spans: set[tuple[int, int]] = set()

    for db_pos, align_score in sorted(all_anchors.items()):
        start_beat = downbeats[db_pos]
        start_sec = beatgrid.beat_time(start_beat)
        if start_sec >= duration_sec - 0.25:
            continue

        # Hard word-boundary + pickup-beat check (never cut mid-word on clean words)
        start_ok, pickup_sec = _evaluate_start_boundary(
            start_sec=start_sec,
            words=clean_words,
            tol_sec=tol_sec,
            min_pickup_sec=min_pickup_sec,
            max_pickup_sec=max_pickup_sec,
        )
        if not start_ok:
            continue

        eff_start_sec = max(0.0, start_sec - pickup_sec)

        for bar_len in bar_lengths:
            # Keep 8b/16b/32b loops strictly on structural 4b/8b/section/vocal-entry boundaries
            if bar_len >= 8 and db_pos not in long_anchors:
                continue

            end_db_pos = db_pos + bar_len
            if end_db_pos > n_bars:
                continue

            span_key = (db_pos, end_db_pos)
            if span_key in seen_spans:
                continue

            end_beat = downbeats[end_db_pos]
            end_sec = min(duration_sec, beatgrid.beat_time(end_beat))
            if end_sec <= start_sec + 0.35:
                continue

            # Hard constraint: NEVER cut mid-word at loop end boundary!
            if clean_words and _word_straddles(end_sec, clean_words, tol_sec):
                continue

            # Vocal activity checks: reject dead-air starts, internal breaks, and silent trailing padding
            win_active = bar_active[db_pos:end_db_pos]
            active_count = sum(1 for a in win_active if a)
            active_ratio = active_count / float(bar_len)

            if bar_len <= 2:
                if active_count < 1 or not (win_active[0] or pickup_sec > 0.0):
                    continue
            elif bar_len == 4:
                if active_ratio < max(0.50, cfg.min_active_bar_ratio):
                    continue
                if not (win_active[0] or pickup_sec > 0.0):
                    continue
                if _max_consecutive_silent(win_active) >= 3:
                    continue
            else:
                # 8b, 16b, 32b full phrases & choruses
                if active_ratio < cfg.min_active_bar_ratio:
                    continue
                # Must NOT swallow a 4+ bar silent instrumental break in the middle!
                if _max_consecutive_silent(win_active) >= 4:
                    continue
                # Must enter vocals at Bar 1 (or Bar 2 at latest for 16b/32b phrase downbeat lead-in)
                if bar_len >= 16:
                    if not (win_active[0] or win_active[1] or pickup_sec > 0.0):
                        continue
                else:
                    if not (win_active[0] or pickup_sec > 0.0):
                        continue
                # Must NOT pad a shorter vocal with silent trailing bars!
                if not (win_active[-1] or win_active[-2]):
                    continue
                last_active_rel = max(i for i, a in enumerate(win_active) if a)
                if (last_active_rel + 1) / float(bar_len) < 0.78:
                    continue

            # Slice audio and verify real vocal loudness
            s_idx = max(0, int(round(eff_start_sec * sr)))
            e_idx = min(len(y), int(round(end_sec * sr)))
            seg = y[s_idx:e_idx]
            if seg.size < int(0.30 * sr):
                continue
            win_db = rms_dbfs(seg)
            if win_db < min_usable_db:
                continue

            # Collect clean words inside [eff_start_sec, end_sec]
            win_words = [
                w
                for w in clean_words
                if w.start_sec >= eff_start_sec - tol_sec and w.end_sec <= end_sec + tol_sec
            ]
            raw_lyrics = _join_words(win_words) if win_words else ""
            if raw_lyrics and is_hallucination_phrase(raw_lyrics):
                win_words = []
                raw_lyrics = ""

            norm_text = normalize_lyrics(raw_lyrics) if raw_lyrics else ""
            # Ignore single-character stray tokens (e.g. "I") as sole label for long 4b+ phrases
            if bar_len >= 4 and len(norm_text) <= 2:
                norm_text = ""
                raw_lyrics = ""
            lyrics_text = raw_lyrics if norm_text else None

            # Dominant section label across the window (prefer chorus/hook/drop if >= 50% of window)
            sec_label = _dominant_section_label(beatgrid, start_beat, end_beat)
            sec_score = _section_weight(sec_label)

            # Aggregate window descriptor from per-bar features
            desc = np.mean(bar_feats[db_pos:end_db_pos], axis=0)
            desc_norm = float(np.linalg.norm(desc))
            if desc_norm > 1e-8:
                desc = desc / desc_norm

            # Breathing / loopability score (uses words when dense, audio envelope otherwise)
            breathing = _compute_breathing_score(
                win_words=win_words,
                window_start=eff_start_sec,
                window_end=end_sec,
                frame_times=frame_times,
                frame_db=frame_db,
                silence_db=cfg.silence_threshold_dbfs,
                bar_count=bar_len,
            )
            seam = _compute_vocal_seam_score(y, sr, eff_start_sec, end_sec)
            completeness = _compute_completeness_score(
                db_pos=db_pos,
                end_db_pos=end_db_pos,
                bar_active=bar_active,
                vocal_regions=vocal_regions,
                beatgrid=beatgrid,
                downbeats=downbeats,
                section_label=sec_label,
            )

            # Assign primary DJ role
            if bar_len >= 8 and sec_label.lower() in {"chorus", "hook", "drop"}:
                role = "chorus"
            elif bar_len >= 8:
                role = "phrase"
            else:
                role = "repeatable"

            seen_spans.add(span_key)
            candidates.append(
                _VocalCandidate(
                    start_db_pos=db_pos,
                    end_db_pos=end_db_pos,
                    start_beat=start_beat,
                    end_beat=end_beat,
                    bar_count=bar_len,
                    start_sec=start_sec,
                    end_sec=end_sec,
                    pickup_ms=round(pickup_sec * 1000.0, 1),
                    section_label=sec_label,
                    role=role,
                    words=win_words,
                    lyrics_text=lyrics_text,
                    normalized_text=norm_text,
                    rms_db=win_db,
                    rms_lin=float(np.sqrt(np.mean(np.square(seg, dtype=np.float64)))),
                    active_bar_ratio=active_ratio,
                    descriptor=desc.astype(np.float32),
                    phrase_align_score=align_score,
                    completeness_score=completeness,
                    breathing_score=breathing,
                    section_score=sec_score,
                    seam_score=seam,
                )
            )

    if not candidates:
        return []

    # 5. Compute hybrid repetition scores (lyric repetition + bar-level acoustic self-similarity!)
    _assign_hybrid_repetition_scores(candidates, clean_words, bar_ssm, bar_active)

    # 6. Score each candidate for its musical role (full chorus, extended phrase, repeatable hook)
    rms_vals = np.array([c.rms_lin for c in candidates], dtype=np.float64)
    rms_lo, rms_hi = float(np.min(rms_vals)), float(np.max(rms_vals))
    has_any_lyrics = any(bool(c.normalized_text) for c in candidates)

    for c in candidates:
        rms_n = (c.rms_lin - rms_lo) / (rms_hi - rms_lo) if (rms_hi - rms_lo) > 1e-8 else 0.5
        lyric_bonus = 0.05 if (has_any_lyrics and c.normalized_text) else 0.0

        if c.role == "chorus":
            # Strongly favor complete 16b/8b/32b choruses!
            bar_pref = {16: 1.0, 8: 0.94, 32: 0.93}.get(c.bar_count, 0.85)
            base = (
                0.28 * c.completeness_score
                + 0.24 * c.repetition_score
                + 0.18 * c.section_score
                + 0.14 * c.phrase_align_score
                + 0.09 * c.seam_score
                + 0.07 * rms_n
            )
            c.role_score = float(base * bar_pref + lyric_bonus)
        elif c.role == "phrase":
            # Full verse / break / bridge vocal phrases (8b / 16b / 32b)
            bar_pref = {16: 1.0, 8: 0.96, 32: 0.90}.get(c.bar_count, 0.85)
            base = (
                0.26 * c.completeness_score
                + 0.22 * c.repetition_score
                + 0.18 * c.phrase_align_score
                + 0.14 * c.section_score
                + 0.12 * c.seam_score
                + 0.08 * rms_n
            )
            c.role_score = float(base * bar_pref + lyric_bonus)
        else:
            # Repeatable hooks & chants (2b / 4b): reward repeatability + loopability!
            bar_pref = {4: 1.0, 2: 0.93, 1: 0.80}.get(c.bar_count, 0.85)
            base = (
                0.40 * c.repetition_score
                + 0.22 * c.breathing_score
                + 0.14 * c.seam_score
                + 0.10 * c.phrase_align_score
                + 0.08 * rms_n
                + 0.06 * c.section_score
            )
            c.role_score = float(base * bar_pref + lyric_bonus)

    # 7. Select up to `max_loops` slots balancing:
    #    - Complete Chorus(es) (16b / 8b / 32b)
    #    - Full Vocal Phrases (8b / 16b)
    #    - Repeatable Hooks / Chants (2b / 4b)
    selected = _select_balanced_vocal_slots(candidates, cfg)
    if not selected:
        return []

    # 8. Sort minimal/compact chops -> full peak chorus (slot_order 0..N-1)
    #    so ramping upward or auditioning Peak Scene builds into the complete chorus!
    def _intensity_key(c: _VocalCandidate) -> tuple[float, float]:
        rms_n = (c.rms_lin - rms_lo) / (rms_hi - rms_lo) if (rms_hi - rms_lo) > 1e-8 else 0.5
        len_n = min(1.0, np.log2(max(1, c.bar_count)) / 4.0)  # 1b=0, 2b=0.25, 4b=0.5, 8b=0.75, 16b=1.0
        chorus_bump = 0.18 if c.role == "chorus" else (0.06 if c.role == "phrase" else 0.0)
        return (0.45 * rms_n + 0.37 * len_n + chorus_bump, c.rms_db)

    selected.sort(key=_intensity_key)

    e_raw = [_intensity_key(c)[0] for c in selected]
    e_min, e_max = min(e_raw), max(e_raw)

    used_labels: dict[str, int] = {}
    records: list[LoopRecord] = []
    for slot_idx, (cand, raw_e) in enumerate(zip(selected, e_raw)):
        if e_max - e_min > 1e-6:
            energy_score = 0.12 + 0.88 * ((raw_e - e_min) / (e_max - e_min))
        else:
            energy_score = float(np.clip((cand.rms_db + 38.0) / 34.0, 0.15, 1.0))

        base_label = _format_vocal_label(cand)
        count = used_labels.get(base_label, 0) + 1
        used_labels[base_label] = count
        label = _disambiguate_label(base_label, count) if count > 1 else base_label

        records.append(
            LoopRecord(
                id=f"{track_id}_vocals_{slot_idx}_{uuid.uuid4().hex[:6]}",
                track_id=track_id,
                stem_type="vocals",
                slot_order=slot_idx,
                label=label,
                lyrics_text=cand.lyrics_text,
                start_beat=cand.start_beat,
                end_beat=cand.end_beat,
                bar_count=cand.bar_count,
                pickup_ms=cand.pickup_ms,
                energy_score=round(float(np.clip(energy_score, 0.0, 1.0)), 4),
                seam_score=round(float(np.clip(cand.seam_score, 0.0, 1.0)), 4),
                warp_mode="beat_lock",
                is_pinned=0,
                is_hidden=0,
                start_sec=round(cand.start_sec, 4),
                end_sec=round(cand.end_sec, 4),
                section_label=cand.section_label,
            )
        )

    return records


# ---------------------------------------------------------------------------
# Bar-level vocal analysis & acoustic self-similarity
# ---------------------------------------------------------------------------


def _canonical_bar_downbeats(
    num_beats: int,
    downbeat_indices: list[int],
) -> list[int]:
    """Return metrically consistent bar downbeats (preserving clean 4/4 or 3/4, fixing mixed strides)."""
    if num_beats <= 0:
        return []
    clean = sorted({int(i) for i in downbeat_indices if 0 <= int(i) < num_beats})
    if len(clean) < 3:
        return clean or list(range(0, num_beats, 4))

    strides = [clean[i + 1] - clean[i] for i in range(len(clean) - 1)]
    n_strides = len(strides)
    frac_4 = sum(1 for s in strides if s == 4) / n_strides
    frac_3 = sum(1 for s in strides if s == 3) / n_strides
    if frac_4 >= 0.85 or frac_3 >= 0.85:
        return clean

    phase_votes = [0.0, 0.0, 0.0, 0.0]
    for idx in clean:
        phase_votes[idx % 4] += 1.0
    for a, b in zip(clean, clean[1:]):
        if b - a == 4:
            phase_votes[a % 4] += 2.0
            phase_votes[b % 4] += 2.0
    best_phase = int(np.argmax(phase_votes))
    return list(range(best_phase, num_beats, 4))


def _analyze_bars(
    y: np.ndarray,
    sr: int,
    beatgrid: BeatGrid,
    downbeats: list[int],
    cfg: VocalLoopConfig,
) -> tuple[list[float], list[bool], np.ndarray]:
    """Compute per-bar RMS dBFS, vocal activity flag, and acoustic descriptor."""
    n_bars = len(downbeats) - 1
    dur = len(y) / float(sr)

    hop = 512
    try:
        chroma = librosa.feature.chroma_cqt(y=y, sr=sr, hop_length=hop, tuning=0.0)
    except Exception:
        chroma = librosa.feature.chroma_stft(y=y, sr=sr, hop_length=hop)
    mfcc = librosa.feature.mfcc(y=y, sr=sr, n_mfcc=13, hop_length=hop)
    n_frames = min(chroma.shape[1], mfcc.shape[1])

    bar_rms_db: list[float] = []
    bar_active: list[bool] = []
    bar_feats: list[np.ndarray] = []

    for b in range(n_bars):
        t0 = max(0.0, min(dur, beatgrid.beat_time(downbeats[b])))
        t1 = max(t0, min(dur, beatgrid.beat_time(downbeats[b + 1])))
        s0 = int(round(t0 * sr))
        s1 = int(round(t1 * sr))
        seg = y[s0:s1]
        db = rms_dbfs(seg) if seg.size > 32 else -120.0
        bar_rms_db.append(db)
        bar_active.append(db >= cfg.silence_threshold_dbfs)

        f0 = max(0, min(n_frames - 1, int(librosa.time_to_frames(t0, sr=sr, hop_length=hop))))
        f1 = max(f0 + 1, min(n_frames, int(librosa.time_to_frames(t1, sr=sr, hop_length=hop))))
        c_vec = np.mean(chroma[:, f0:f1], axis=1)
        m_vec = np.mean(mfcc[:, f0:f1], axis=1)
        c_norm = c_vec / (np.linalg.norm(c_vec) + 1e-6)
        m_norm = m_vec / (np.linalg.norm(m_vec) + 1e-6)

        # 4-beat rhythmic vocal envelope shape inside the bar
        env4 = np.zeros(4, dtype=np.float32)
        if seg.size >= 16:
            step = max(1, seg.size // 4)
            for k in range(4):
                chunk = seg[k * step : (k + 1) * step]
                if chunk.size > 0:
                    env4[k] = float(np.sqrt(np.mean(np.square(chunk, dtype=np.float64))))
            env_norm = float(np.linalg.norm(env4))
            if env_norm > 1e-6:
                env4 = env4 / env_norm

        feat = np.concatenate([c_norm * 1.1, m_norm * 1.0, env4 * 0.8]).astype(np.float32)
        fn = float(np.linalg.norm(feat))
        if fn > 1e-8:
            feat = feat / fn
        bar_feats.append(feat)

    return bar_rms_db, bar_active, np.vstack(bar_feats)


def _compute_bar_ssm(bar_feats: np.ndarray, bar_active: list[bool]) -> np.ndarray:
    """Compute bar-level cosine similarity matrix masked to active vocal bars."""
    n = bar_feats.shape[0]
    if n == 0:
        return np.zeros((0, 0), dtype=np.float32)
    ssm = cosine_similarity(bar_feats).astype(np.float32)
    mask = np.asarray(bar_active, dtype=bool)
    ssm[~mask, :] = 0.0
    ssm[:, ~mask] = 0.0
    return np.clip(ssm, 0.0, 1.0)


def _find_vocal_regions(bar_active: list[bool], max_gap_bars: int = 2) -> list[tuple[int, int]]:
    """Return contiguous active vocal bar spans `(start_bar, end_bar_exclusive)`."""
    n = len(bar_active)
    regions: list[tuple[int, int]] = []
    i = 0
    while i < n:
        if not bar_active[i]:
            i += 1
            continue
        start = i
        last_active = i
        i += 1
        while i < n:
            if bar_active[i]:
                last_active = i
                i += 1
            elif i - last_active <= max_gap_bars:
                i += 1
            else:
                break
        regions.append((start, last_active + 1))
    return regions


def _max_consecutive_silent(win_active: list[bool]) -> int:
    best = 0
    cur = 0
    for a in win_active:
        if not a:
            cur += 1
            if cur > best:
                best = cur
        else:
            cur = 0
    return best


def _collect_anchor_bars(
    beatgrid: BeatGrid,
    downbeats: list[int],
    bar_active: list[bool],
    vocal_regions: list[tuple[int, int]],
    clean_words: list[WordToken],
) -> tuple[dict[int, float], set[int]]:
    """Return `(all_anchors, long_anchors)` where `long_anchors` are strict 4b/8b/section phrase starts."""
    n_bars = len(downbeats) - 1
    anchors: dict[int, float] = {}
    long_anchors: set[int] = set()

    def _add(pos: int, score: float, allow_long: bool = False) -> None:
        if 0 <= pos < n_bars:
            anchors[pos] = max(anchors.get(pos, 0.0), score)
            if allow_long:
                long_anchors.add(pos)

    # 1. Section boundaries (and first active vocal bar within each section)
    for sec in beatgrid.sections:
        s_pos = _nearest_downbeat_pos(downbeats, sec.start_beat)
        e_pos = min(n_bars, _nearest_downbeat_pos(downbeats, sec.end_beat))
        _add(s_pos, 1.0, allow_long=True)
        for p in range(s_pos, e_pos):
            if bar_active[p]:
                _add(p, 1.0 if p == s_pos else 0.94, allow_long=True)
                break
        # 4-bar and 8-bar phrase subdivisions inside each section
        for step, sc in ((8, 0.90), (4, 0.84)):
            p = s_pos + step
            while p < e_pos:
                _add(p, sc, allow_long=True)
                p += step

    # 2. Contiguous vocal region starts + 4-bar / 8-bar (long) and 2-bar (short) subdivisions
    for r_start, r_end in vocal_regions:
        _add(r_start, 1.0, allow_long=True)
        for p in range(r_start + 2, r_end, 2):
            rel = p - r_start
            if rel % 8 == 0:
                _add(p, 0.92, allow_long=True)
            elif rel % 4 == 0:
                _add(p, 0.86, allow_long=True)
            else:
                _add(p, 0.74, allow_long=False)

    # 3. Clean Whisper phrase entry downbeats (for 2b/4b repeatable hooks & pickup entries)
    if clean_words:
        db_times = np.asarray([beatgrid.beat_time(b) for b in downbeats[:-1]], dtype=np.float64)
        for idx, w in enumerate(clean_words):
            is_phrase_start = idx == 0 or (w.start_sec - clean_words[idx - 1].end_sec) >= 0.35
            if not is_phrase_start:
                continue
            pos = int(np.argmin(np.abs(db_times - w.start_sec)))
            if abs(db_times[pos] - w.start_sec) <= 0.75:
                _add(pos, 0.82, allow_long=False)
            if pos + 1 < n_bars and 0.0 < (db_times[pos + 1] - w.start_sec) <= 0.65:
                _add(pos + 1, 0.84, allow_long=False)

    # 4. Fallback on short clips: include every active bar so no short hook is ever missed
    if n_bars <= 40:
        for p in range(n_bars):
            if bar_active[p]:
                _add(p, 0.75 if (p % 4 == 0) else 0.65, allow_long=(p % 4 == 0))

    return anchors, long_anchors


def _nearest_downbeat_pos(downbeats: list[int], beat_idx: int) -> int:
    best_pos = 0
    best_dist = abs(downbeats[0] - beat_idx)
    for pos, db_beat in enumerate(downbeats):
        d = abs(db_beat - beat_idx)
        if d < best_dist:
            best_dist = d
            best_pos = pos
    return best_pos


def _dominant_section_label(beatgrid: BeatGrid, start_beat: int, end_beat: int) -> str:
    """Return the dominant musical section label over `[start_beat, end_beat)`."""
    if not beatgrid.sections:
        return "verse"
    overlaps: dict[str, int] = {}
    for sec in beatgrid.sections:
        ov = max(0, min(end_beat, sec.end_beat) - max(start_beat, sec.start_beat))
        if ov > 0:
            lbl = sec.label.lower()
            overlaps[lbl] = overlaps.get(lbl, 0) + ov
    if not overlaps:
        sec = beatgrid.section_at_beat(start_beat)
        return sec.label if sec else "verse"
    total = sum(overlaps.values())
    # Require >= 60% inside chorus/hook so pure choruses win the chorus role over half-break windows
    for key in ("chorus", "hook"):
        if overlaps.get(key, 0) >= 0.60 * total:
            return key
    return max(overlaps.items(), key=lambda kv: kv[1])[0]


def _compute_completeness_score(
    db_pos: int,
    end_db_pos: int,
    bar_active: list[bool],
    vocal_regions: list[tuple[int, int]],
    beatgrid: BeatGrid,
    downbeats: list[int],
    section_label: str,
) -> float:
    """Reward windows that capture an entire chorus or complete vocal phrase rather than a tiny slice."""
    bar_len = end_db_pos - db_pos
    active_in_win = sum(1 for a in bar_active[db_pos:end_db_pos] if a)

    # Compare against enclosing vocal region
    region_cov = 0.5
    for r_start, r_end in vocal_regions:
        ov = max(0, min(end_db_pos, r_end) - max(db_pos, r_start))
        if ov > 0:
            region_active = max(1, sum(1 for a in bar_active[r_start:r_end] if a))
            # For very long continuous 40-bar vocal stretches, 16 bars is a complete musical section
            target_bars = min(region_active, 16 if section_label in {"chorus", "hook", "drop"} else 16)
            region_cov = max(region_cov, min(1.0, active_in_win / float(max(1, target_bars))))

    # Compare against enclosing section's active vocal bars (crucial for complete chorus!)
    sec_cov = 0.0
    for sec in beatgrid.sections:
        s_db = _nearest_downbeat_pos(downbeats, sec.start_beat)
        e_db = min(len(bar_active), _nearest_downbeat_pos(downbeats, sec.end_beat))
        ov = max(0, min(end_db_pos, e_db) - max(db_pos, s_db))
        if ov >= 0.5 * bar_len and e_db > s_db:
            sec_active = sum(1 for a in bar_active[s_db:e_db] if a)
            if sec_active > 0:
                target = min(sec_active, 32)
                sec_cov = max(sec_cov, min(1.0, active_in_win / float(max(1, target))))

    density = active_in_win / float(max(1, bar_len))
    return float(np.clip(0.50 * max(region_cov, sec_cov) + 0.30 * density + 0.20 * min(1.0, bar_len / 16.0), 0.0, 1.0))


# ---------------------------------------------------------------------------
# Hybrid repetition scoring (lyrics + bar-level acoustic self-similarity)
# ---------------------------------------------------------------------------


def _assign_hybrid_repetition_scores(
    candidates: list[_VocalCandidate],
    all_words: list[WordToken],
    bar_ssm: np.ndarray,
    bar_active: list[bool],
) -> None:
    """Score cross-song & internal repetition using BOTH lyrics and vocal-stem self-similarity."""
    full_tokens = [normalize_lyrics(w.clean_text) for w in all_words]
    full_tokens = [t for t in full_tokens if t]
    full_text = " ".join(full_tokens)
    n_bars = bar_ssm.shape[0]

    for c in candidates:
        # A. Lyric repetition score (when clean words exist)
        lyric_rep = 0.0
        tokens = c.normalized_text.split()
        if tokens:
            non_overlap_matches = 0
            for other in candidates:
                if other is c or not other.normalized_text:
                    continue
                if not (other.end_beat <= c.start_beat or other.start_beat >= c.end_beat):
                    continue
                if SequenceMatcher(None, c.normalized_text, other.normalized_text).ratio() >= 0.78:
                    non_overlap_matches += 1

            stream_count = full_text.count(c.normalized_text) if len(c.normalized_text) >= 4 else 1
            eff_repeats = max(stream_count, 1 + non_overlap_matches)

            if eff_repeats >= 4:
                lyric_rep = 1.0
            elif eff_repeats == 3:
                lyric_rep = 0.88
            elif eff_repeats == 2:
                lyric_rep = 0.74
            else:
                # Internal chant repetition (e.g. "BAM BAM BAM" or "hey hey hey")
                unique_ratio = len(set(tokens)) / max(1, len(tokens))
                if len(tokens) >= 3 and unique_ratio <= 0.60:
                    lyric_rep = 0.72
                elif len(tokens) >= 2 and len(set(tokens)) == 1:
                    lyric_rep = 0.68
                else:
                    lyric_rep = 0.20

        # B. Acoustic self-similarity repetition score (works even when Whisper misses words!)
        acoustic_rep = _compute_acoustic_repetition(
            start_bar=c.start_db_pos,
            bar_len=c.bar_count,
            bar_ssm=bar_ssm,
            bar_active=bar_active,
            n_bars=n_bars,
        )

        c.repetition_score = float(np.clip(max(lyric_rep, acoustic_rep), 0.0, 1.0))


def _compute_acoustic_repetition(
    start_bar: int,
    bar_len: int,
    bar_ssm: np.ndarray,
    bar_active: list[bool],
    n_bars: int,
) -> float:
    """Detect whether `[start_bar, start_bar + bar_len)` acoustically repeats elsewhere or internally."""
    if n_bars < 2 or bar_len < 1 or start_bar + bar_len > n_bars:
        return 0.0

    # Active bar offsets inside this candidate window
    rel_active = [j for j in range(bar_len) if bar_active[start_bar + j]]
    if not rel_active:
        return 0.0

    # 1. Cross-song non-overlapping repeats (step by 2 bars for speed & phrase alignment)
    step = 2 if bar_len >= 4 else 1
    match_positions: list[int] = []
    best_sim = 0.0
    threshold = 0.76 if bar_len >= 8 else 0.79

    for k in range(0, n_bars - bar_len + 1, step):
        # Must be non-overlapping with [start_bar, start_bar + bar_len)
        if not (k + bar_len <= start_bar or k >= start_bar + bar_len):
            continue
        sims = [float(bar_ssm[start_bar + j, k + j]) for j in rel_active]
        mean_sim = float(np.mean(sims))
        if mean_sim > best_sim:
            best_sim = mean_sim
        if mean_sim >= threshold:
            # Avoid counting adjacent shifted offsets of the same repeat twice
            if not match_positions or (k - match_positions[-1]) >= max(2, bar_len // 2):
                match_positions.append(k)

    n_repeats = len(match_positions)
    if n_repeats >= 3:
        cross_score = 0.96
    elif n_repeats == 2:
        cross_score = 0.84
    elif n_repeats == 1:
        cross_score = 0.68 + 0.14 * min(1.0, (best_sim - threshold) / max(0.05, 1.0 - threshold))
    elif best_sim >= 0.68:
        cross_score = 0.35 + 0.25 * ((best_sim - 0.68) / max(0.05, threshold - 0.68))
    else:
        cross_score = 0.15

    # 2. Internal half-to-half hook repetition (e.g. 4b = 2b + 2b repeat, or 2b = 1b + 1b chant)
    internal_score = 0.0
    if bar_len in (2, 4, 8):
        half = bar_len // 2
        half_sims = [
            float(bar_ssm[start_bar + j, start_bar + half + j])
            for j in range(half)
            if bar_active[start_bar + j] and bar_active[start_bar + half + j]
        ]
        if len(half_sims) >= max(1, half // 2):
            mean_half = float(np.mean(half_sims))
            if mean_half >= 0.78:
                internal_score = 0.65 + 0.20 * min(1.0, (mean_half - 0.78) / 0.22)

    return float(max(cross_score, internal_score))


# ---------------------------------------------------------------------------
# Role-aware deduplication & balanced DJ slot selection
# ---------------------------------------------------------------------------


def _is_duplicate_pair(
    cand: _VocalCandidate,
    existing: _VocalCandidate,
    cfg: VocalLoopConfig,
    allow_nested_hook: bool = False,
) -> bool:
    """Return True if `cand` duplicates `existing` temporally, lyrically, or acoustically."""
    # Allow a short repeatable hook (2b/4b) to coexist inside a longer chorus/phrase (8b/16b/32b),
    # but NEVER nest a 2b chop inside an overlapping 4b chop!
    nested_scale_diff = (
        allow_nested_hook
        and min(cand.bar_count, existing.bar_count) <= 4
        and max(cand.bar_count, existing.bar_count) >= 8
        and max(cand.bar_count, existing.bar_count) >= min(cand.bar_count, existing.bar_count) * 2
    )

    overlap = max(0, min(cand.end_beat, existing.end_beat) - max(cand.start_beat, existing.start_beat))
    min_len = max(1, min(cand.end_beat - cand.start_beat, existing.end_beat - existing.start_beat))
    overlap_ratio = overlap / float(min_len)

    if not nested_scale_diff:
        if overlap_ratio >= 0.45 and cand.bar_count == existing.bar_count:
            return True
        if overlap_ratio >= 0.50:
            return True

    # Lyric text deduplication (only when both have real lyrics)
    if cand.normalized_text and existing.normalized_text:
        text_sim = SequenceMatcher(None, cand.normalized_text, existing.normalized_text).ratio()
        if text_sim >= cfg.dedup_text_similarity:
            return True
        # Same bar-class and one lyric snippet is essentially the same phrase
        if not nested_scale_diff and (
            cand.normalized_text in existing.normalized_text or existing.normalized_text in cand.normalized_text
        ):
            shorter = min(len(cand.normalized_text), len(existing.normalized_text))
            longer = max(len(cand.normalized_text), len(existing.normalized_text))
            if longer > 0 and shorter / longer >= 0.70:
                return True

    # Acoustic deduplication across repeated sections (e.g. identical Chorus 1 & Chorus 2)
    same_scale = (
        max(cand.bar_count, existing.bar_count) <= min(cand.bar_count, existing.bar_count) * 1.5
    )
    if same_scale:
        cos_sim = float(np.dot(cand.descriptor, existing.descriptor))
        rms_diff = abs(cand.rms_db - existing.rms_db)
        # Don't let a lyric-less segment suppress a lyric-bearing one unless both lack/have lyrics
        both_have_same_lyric_state = bool(cand.normalized_text) == bool(existing.normalized_text)
        if cos_sim >= cfg.acoustic_dedup_threshold and rms_diff < 4.0 and both_have_same_lyric_state:
            return True

    return False


def _deduplicate_pool(
    pool: list[_VocalCandidate],
    cfg: VocalLoopConfig,
    existing_selected: list[_VocalCandidate] | None = None,
    allow_nested_hook: bool = False,
) -> list[_VocalCandidate]:
    ordered = sorted(pool, key=lambda c: c.role_score, reverse=True)
    kept: list[_VocalCandidate] = []
    ref = list(existing_selected) if existing_selected else []

    for cand in ordered:
        if any(_is_duplicate_pair(cand, ex, cfg, allow_nested_hook=allow_nested_hook) for ex in ref):
            continue
        if any(_is_duplicate_pair(cand, k, cfg, allow_nested_hook=False) for k in kept):
            continue
        kept.append(cand)
    return kept


def _select_balanced_vocal_slots(
    candidates: list[_VocalCandidate],
    cfg: VocalLoopConfig,
) -> list[_VocalCandidate]:
    """Build a DJ-ready vocal rack: complete chorus(es) + extended phrases + repeatable hooks."""
    max_slots = cfg.max_loops
    selected: list[_VocalCandidate] = []

    chorus_pool = [c for c in candidates if c.role == "chorus"]
    phrase_pool = [c for c in candidates if c.role == "phrase"]
    repeat_pool = [c for c in candidates if c.role == "repeatable"]

    # 1. Guarantee the best complete chorus loop(s) first (8b / 16b / 32b)
    chorus_dedup = _deduplicate_pool(chorus_pool, cfg)
    chorus_quota = min(2, max_slots)
    selected.extend(chorus_dedup[:chorus_quota])

    # 2. Add distinct extended vocal phrases (8b / 16b / 32b: verse, break vocal, second half of chorus)
    long_remaining_pool = [c for c in (chorus_pool + phrase_pool) if c not in selected]
    long_dedup = _deduplicate_pool(long_remaining_pool, cfg, existing_selected=selected)
    long_target = min(max(4, max_slots - 3), max_slots)
    if len(selected) < long_target:
        selected.extend(long_dedup[: long_target - len(selected)])

    # 3. Add repeatable hooks / chants (2b / 4b) — allowed to nest inside a 16b/32b chorus!
    #    Prioritize candidates that actually repeat (repetition_score >= 0.50) or have crisp hooks
    repeat_dedup = _deduplicate_pool(
        repeat_pool,
        cfg,
        existing_selected=selected,
        allow_nested_hook=True,
    )
    strong_repeats = [c for c in repeat_dedup if c.repetition_score >= 0.50]
    repeat_quota = min(3, max_slots - len(selected))
    picked_repeats = strong_repeats[:repeat_quota]
    if len(picked_repeats) < repeat_quota:
        picked_ids = {id(c) for c in picked_repeats}
        for c in repeat_dedup:
            if id(c) not in picked_ids:
                picked_repeats.append(c)
                if len(picked_repeats) >= repeat_quota:
                    break
    selected.extend(picked_repeats)

    # 4. Fill any remaining slots up to `max_slots` with the next best distinct vocal loops
    #    (preferring 4b+ useful phrases & repeatable hooks)
    if len(selected) < max_slots:
        remaining = _deduplicate_pool(
            candidates,
            cfg,
            existing_selected=selected,
            allow_nested_hook=True,
        )
        # Slight preference for longer useful loops (>= 4b) when filling remaining slots
        remaining.sort(
            key=lambda c: c.role_score + (0.06 if c.bar_count >= 4 else 0.0),
            reverse=True,
        )
        selected.extend(remaining[: max_slots - len(selected)])

    return selected[:max_slots]


# ---------------------------------------------------------------------------
# Word boundaries, pickup-beat detection, breathing, seam & labeling helpers
# ---------------------------------------------------------------------------


def normalize_lyrics(text: str) -> str:
    cleaned = _NON_WORD_RE.sub(" ", text.lower())
    return " ".join(cleaned.split())


def _join_words(words: list[WordToken]) -> str:
    return " ".join(w.clean_text for w in words if w.clean_text).strip()


def _word_straddles(t: float, words: list[WordToken], tol_sec: float) -> bool:
    """Return True if timestamp `t` lands strictly inside a spoken/sung word."""
    for w in words:
        if w.start_sec + tol_sec < t < w.end_sec - tol_sec:
            return True
    return False


def _evaluate_start_boundary(
    start_sec: float,
    words: list[WordToken],
    tol_sec: float,
    min_pickup_sec: float,
    max_pickup_sec: float,
) -> tuple[bool, float]:
    """Validate Bar-1 start boundary and detect optional pickup-beat (anacrusis) lead-in."""
    if not words:
        return True, 0.0

    # Check if a word directly straddles start_sec
    straddling = [w for w in words if w.start_sec + tol_sec < start_sec < w.end_sec - tol_sec]
    if straddling:
        w = straddling[0]
        lead = start_sec - w.start_sec
        # Only allow tight syncopated anticipation (<= 250ms), never a deep mid-word straddle
        if min_pickup_sec <= lead <= min(0.25, max_pickup_sec):
            if not _word_straddles(w.start_sec, words, tol_sec):
                prev_words = [pw for pw in words if pw.end_sec <= w.start_sec + tol_sec and pw is not w]
                if not prev_words or (w.start_sec - prev_words[-1].end_sec) >= 0.08:
                    return True, float(lead)
        return False, 0.0

    # No word straddles start_sec -> check for a tight pickup word right before Bar 1
    first_on_beat = next((w for w in words if w.start_sec >= start_sec - tol_sec), None)
    if first_on_beat is not None and (first_on_beat.start_sec - start_sec) <= 0.35:
        pre_candidates = [
            w
            for w in words
            if (start_sec - max_pickup_sec) <= w.start_sec < (start_sec - min_pickup_sec)
            and w.end_sec <= start_sec + tol_sec
        ]
        if pre_candidates:
            pickup_chain: list[WordToken] = []
            next_anchor = first_on_beat.start_sec
            for w in reversed(pre_candidates):
                if (next_anchor - w.end_sec) <= 0.25:
                    pickup_chain.append(w)
                    next_anchor = w.start_sec
                else:
                    break
            if pickup_chain:
                earliest = pickup_chain[-1]
                prev_before = [pw for pw in words if pw.end_sec <= earliest.start_sec + tol_sec and pw is not earliest]
                if not prev_before or (earliest.start_sec - prev_before[-1].end_sec) >= 0.22:
                    lead = start_sec - earliest.start_sec
                    if min_pickup_sec <= lead <= max_pickup_sec:
                        return True, float(lead)

    return True, 0.0


def _compute_breathing_score(
    win_words: list[WordToken],
    window_start: float,
    window_end: float,
    frame_times: np.ndarray,
    frame_db: np.ndarray,
    silence_db: float,
    bar_count: int,
) -> float:
    """Reward phrases with natural vocal density and clean breathing room before looping back to Beat 1."""
    dur = max(0.1, window_end - window_start)

    # Use word timings when words cover a reasonable share of the window; otherwise measure directly from audio
    word_voiced = sum(
        max(0.0, min(window_end, w.end_sec) - max(window_start, w.start_sec))
        for w in win_words
    )
    if win_words and (word_voiced / dur) >= 0.15:
        voiced_ratio = word_voiced / dur
        tail_rest = max(0.0, window_end - win_words[-1].end_sec)
    else:
        i0 = int(np.searchsorted(frame_times, window_start))
        i1 = int(np.searchsorted(frame_times, window_end))
        seg_db = frame_db[max(0, i0) : max(i0 + 1, min(len(frame_db), i1))]
        if seg_db.size == 0:
            return 0.5
        active_mask = seg_db >= silence_db
        voiced_ratio = float(np.mean(active_mask))
        active_indices = np.nonzero(active_mask)[0]
        if active_indices.size > 0:
            last_t = float(frame_times[min(len(frame_times) - 1, i0 + int(active_indices[-1]))])
            tail_rest = max(0.0, window_end - last_t)
        else:
            tail_rest = dur

    tail_ratio = tail_rest / dur

    # Sweet spot: 30%..85% voiced
    if 0.30 <= voiced_ratio <= 0.85:
        density_score = 1.0
    elif voiced_ratio < 0.30:
        density_score = max(0.20, voiced_ratio / 0.30)
    else:
        density_score = max(0.25, 1.0 - (voiced_ratio - 0.85) * 3.0)

    # Short repeatable loops benefit more from a clean breath before Beat 1
    if bar_count <= 4:
        if tail_rest >= 0.16 or tail_ratio >= 0.10:
            tail_score = 1.0 if tail_ratio <= 0.55 else max(0.45, 1.0 - (tail_ratio - 0.55))
        else:
            tail_score = max(0.25, tail_rest / 0.16)
        return float(np.clip(0.55 * density_score + 0.45 * tail_score, 0.0, 1.0))

    # Longer 8b-32b phrases/choruses care most about full, sustained vocal presence
    tail_score = 1.0 if tail_ratio <= 0.25 else max(0.40, 1.0 - (tail_ratio - 0.25) * 1.5)
    return float(np.clip(0.70 * density_score + 0.30 * tail_score, 0.0, 1.0))


def _compute_vocal_seam_score(
    y: np.ndarray,
    sr: int,
    eff_start_sec: float,
    end_sec: float,
) -> float:
    """Score boundary cleanliness (low energy right at end wrap & before start)."""
    total = len(y)
    s_idx = max(0, min(total - 1, int(round(eff_start_sec * sr))))
    e_idx = max(s_idx + 1, min(total, int(round(end_sec * sr))))
    seg = y[s_idx:e_idx]
    seg_rms = float(np.sqrt(np.mean(np.square(seg, dtype=np.float64)))) + 1e-8

    win = max(64, int(0.06 * sr))
    end_edge = y[max(s_idx, e_idx - win) : e_idx]
    start_edge = y[max(0, s_idx - win) : s_idx] if s_idx > 0 else seg[: min(win, seg.size)]

    end_ratio = float(np.sqrt(np.mean(np.square(end_edge, dtype=np.float64)))) / seg_rms
    start_ratio = float(np.sqrt(np.mean(np.square(start_edge, dtype=np.float64)))) / seg_rms

    end_clean = float(np.clip(1.0 - end_ratio * 0.75, 0.1, 1.0))
    start_clean = float(np.clip(1.0 - start_ratio * 0.60, 0.15, 1.0))
    return float(np.clip(0.60 * end_clean + 0.40 * start_clean, 0.0, 1.0))


def _section_weight(label: str) -> float:
    weights = {
        "chorus": 1.0,
        "hook": 1.0,
        "drop": 0.90,
        "bridge": 0.74,
        "break": 0.72,
        "verse": 0.64,
        "intro": 0.52,
        "outro": 0.42,
    }
    return weights.get(label.lower(), 0.58)


def _format_vocal_label(cand: _VocalCandidate) -> str:
    bar_tag = f"{cand.bar_count}b"
    sec = cand.section_label.lower()

    if cand.lyrics_text:
        snippet = cand.lyrics_text.strip()
        if len(snippet) > 28:
            words = snippet.split()
            out: list[str] = []
            total = 0
            for w in words:
                if total + len(w) + (1 if out else 0) > 24:
                    break
                out.append(w)
                total += len(w) + (1 if len(out) > 1 else 0)
            snippet = (" ".join(out) if out else snippet[:24]).rstrip(",.;:!?") + "..."

        if sec in {"chorus", "hook"} and cand.bar_count >= 4:
            return f'Chorus: "{snippet}" · {bar_tag}'
        if cand.role == "repeatable" and cand.repetition_score >= 0.65:
            return f'Hook: "{snippet}" · {bar_tag}'
        return f'"{snippet}" · {bar_tag}'

    # Clean musical fallback labels when ASR missed stylized/patois/chopped singing
    if cand.role == "chorus":
        name = "Full Chorus" if cand.bar_count >= 16 else "Chorus Vocal"
    elif cand.role == "repeatable":
        name = "Repeat Hook" if cand.repetition_score >= 0.60 else "Vocal Chop"
    else:
        sec_names = {
            "verse": "Verse Vocal",
            "break": "Break Vocal",
            "bridge": "Bridge Vocal",
            "intro": "Intro Vocal",
            "drop": "Drop Vocal",
            "outro": "Outro Vocal",
        }
        name = sec_names.get(sec, "Vocal Phrase")
    return f"{name} · {bar_tag}"


def _disambiguate_label(base_label: str, count: int) -> str:
    if " · " in base_label:
        head, tail = base_label.rsplit(" · ", 1)
        return f"{head} #{count} · {tail}"
    return f"{base_label} #{count}"
