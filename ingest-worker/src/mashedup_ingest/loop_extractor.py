"""Smart energy-ordered instrumental loop extractor (Drums, Bass, Melody).

Extracts up to 8 distinct, phrase-aligned, seam-scored loops per instrumental stem,
ordered from minimal/sparse (slot 0) to peak drop energy (slot 7).
"""

from __future__ import annotations

import uuid
from dataclasses import dataclass

import librosa
import numpy as np
from sklearn.metrics.pairwise import cosine_similarity

from mashedup_ingest.audio_io import rms_dbfs
from mashedup_ingest.config import InstrumentalLoopConfig
from mashedup_ingest.models import BeatGrid, LoopRecord
from mashedup_ingest.vocal_extractor import _canonical_bar_downbeats


@dataclass(slots=True)
class _Candidate:
    start_beat: int
    end_beat: int
    bar_count: int
    start_sec: float
    end_sec: float
    section_label: str
    phrase_aligned: bool
    rms_db: float
    rms_lin: float
    onset_density: float
    hf_ratio: float
    lf_ratio: float
    centroid_hz: float
    bandwidth_hz: float
    descriptor: np.ndarray
    seam_score: float
    raw_energy: float = 0.0
    novelty_score: float = 0.0
    is_buildup_stage: bool = False
    buildup_hint: str | None = None


def extract_instrumental_loops(
    audio: np.ndarray,
    sr: int,
    beatgrid: BeatGrid,
    track_id: str,
    stem_type: str,
    config: InstrumentalLoopConfig | None = None,
) -> list[LoopRecord]:
    """Extract up to `config.max_loops_per_stem` energy-ordered loops for one instrumental stem."""
    cfg = config or InstrumentalLoopConfig()
    if audio.size == 0 or len(beatgrid.downbeat_indices) < 2:
        return []

    y = audio.astype(np.float32, copy=False)
    if y.ndim > 1:
        y = np.mean(y, axis=0, dtype=np.float32)

    duration_sec = len(y) / float(sr)

    # Precompute track-wide onset envelope for fast, consistent per-window onset density
    hop_length = 512
    onset_env = librosa.onset.onset_strength(y=y, sr=sr, hop_length=hop_length)
    onset_frames = librosa.onset.onset_detect(
        onset_envelope=onset_env,
        sr=sr,
        hop_length=hop_length,
        backtrack=False,
    )
    onset_times = librosa.frames_to_time(onset_frames, sr=sr, hop_length=hop_length)

    # Generate phrase-aligned candidate windows
    raw_windows = _generate_candidate_windows(beatgrid, cfg)
    candidates: list[_Candidate] = []

    for start_beat, end_beat, bar_count, phrase_aligned in raw_windows:
        start_sec = beatgrid.beat_time(start_beat)
        end_sec = beatgrid.beat_time(end_beat)
        if start_sec >= duration_sec - 0.1 or end_sec <= start_sec + 0.5:
            continue
        end_sec = min(end_sec, duration_sec)

        s_idx = max(0, int(round(start_sec * sr)))
        e_idx = min(len(y), int(round(end_sec * sr)))
        seg = y[s_idx:e_idx]
        if seg.size < int(0.4 * sr):
            continue

        # 1. Silence & active-beat rejection (beat-sized windows preserve sparse kick-only intros
        #    while rejecting mostly-silent breakdowns that only contain a final drum fill)
        block_db = rms_dbfs(seg)
        if block_db < cfg.silence_threshold_dbfs:
            continue
        beat_dur = beatgrid.median_beat_duration()
        if (
            _active_beat_ratio(seg, sr, beat_dur=beat_dur, threshold_db=cfg.silence_threshold_dbfs - 4.0)
            < cfg.min_active_frame_ratio
        ):
            continue

        # 2. Per-block descriptors
        beat_span = max(1, end_beat - start_beat)
        win_onsets = onset_times[(onset_times >= start_sec) & (onset_times < end_sec)]
        onset_density = float(len(win_onsets) / beat_span)

        feat = _compute_stem_features(seg, sr, stem_type, onset_density)
        seam = _compute_seam_score(y, sr, beatgrid, start_beat, end_beat)
        sec = beatgrid.section_at_beat(start_beat)
        sec_label = sec.label if sec else "section"

        candidates.append(
            _Candidate(
                start_beat=start_beat,
                end_beat=end_beat,
                bar_count=bar_count,
                start_sec=start_sec,
                end_sec=end_sec,
                section_label=sec_label,
                phrase_aligned=phrase_aligned,
                rms_db=block_db,
                rms_lin=float(np.sqrt(np.mean(np.square(seg, dtype=np.float64)))),
                onset_density=onset_density,
                hf_ratio=feat["hf_ratio"],
                lf_ratio=feat["lf_ratio"],
                centroid_hz=feat["centroid_hz"],
                bandwidth_hz=feat["bandwidth_hz"],
                descriptor=feat["descriptor"],
                seam_score=seam,
            )
        )

    if not candidates:
        return []

    # 3. Compute composite raw energy across track's valid candidates
    _assign_composite_energy(candidates, stem_type)

    # 4. Build-up & variation/novelty detection across adjacent windows
    _detect_buildup_variations(candidates, stem_type, cfg)

    # 5. Cosine deduplication (preserving distinct energy/build-up stages)
    deduped = _deduplicate_candidates(candidates, cfg)

    # 6. Select up to max_loops_per_stem covering the energy arc + build-up stages
    selected = _select_diverse_slots(deduped, cfg.max_loops_per_stem)

    # 7. Sort minimal -> peak energy (slot_order 0..7) and normalize energy_score
    selected.sort(key=lambda c: (c.raw_energy, c.rms_db, c.onset_density))
    e_vals = [c.raw_energy for c in selected]
    e_min, e_max = min(e_vals), max(e_vals)

    used_labels: dict[str, int] = {}
    records: list[LoopRecord] = []
    for slot_idx, cand in enumerate(selected):
        if e_max - e_min > 1e-6:
            norm_energy = 0.08 + 0.92 * ((cand.raw_energy - e_min) / (e_max - e_min))
        else:
            norm_energy = float(np.clip((cand.rms_db + 40.0) / 35.0, 0.1, 1.0))

        base_label = _auto_label_candidate(cand, stem_type, slot_idx, len(selected), norm_energy)
        count = used_labels.get(base_label, 0) + 1
        used_labels[base_label] = count
        if count > 1:
            label = f"{base_label} #{count}"
        else:
            label = base_label

        records.append(
            LoopRecord(
                id=f"{track_id}_{stem_type}_{slot_idx}_{uuid.uuid4().hex[:6]}",
                track_id=track_id,
                stem_type=stem_type,
                slot_order=slot_idx,
                label=label,
                lyrics_text=None,
                start_beat=cand.start_beat,
                end_beat=cand.end_beat,
                bar_count=cand.bar_count,
                pickup_ms=0.0,
                energy_score=round(float(np.clip(norm_energy, 0.0, 1.0)), 4),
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


def _generate_candidate_windows(
    beatgrid: BeatGrid,
    cfg: InstrumentalLoopConfig,
) -> list[tuple[int, int, int, bool]]:
    """Produce phrase-aligned (start_beat, end_beat, bar_count, phrase_aligned) tuples."""
    downbeats = _canonical_bar_downbeats(beatgrid.num_beats, beatgrid.downbeat_indices)
    n_bars = len(downbeats) - 1
    if n_bars < 1:
        return []

    # Map each section start/end to nearest downbeat index position
    section_db_starts: set[int] = {0}
    section_db_bounds: list[tuple[int, int]] = []
    for sec in beatgrid.sections:
        s_db = _nearest_downbeat_pos(downbeats, sec.start_beat)
        e_db = _nearest_downbeat_pos(downbeats, sec.end_beat)
        section_db_starts.add(s_db)
        if e_db > s_db:
            section_db_bounds.append((s_db, e_db))

    if not section_db_bounds:
        section_db_bounds = [(0, n_bars)]

    # Determine anchor downbeat positions: all section starts + subdivisions inside long sections
    sub_step = cfg.subdivision_bars if n_bars >= 24 else min(4, cfg.subdivision_bars)
    anchor_positions: dict[int, bool] = {}  # db_pos -> phrase_aligned

    for s_db, e_db in section_db_bounds:
        anchor_positions[s_db] = True
        pos = s_db + sub_step
        while pos < e_db:
            anchor_positions.setdefault(pos, False)
            pos += sub_step

    # If the track is very short (< 16 bars), also add 4-bar grid anchors
    if n_bars < 16:
        for pos in range(0, n_bars, 4):
            anchor_positions.setdefault(pos, pos in section_db_starts)

    # Choose allowed bar lengths (fall back to 2 bars only on tiny clips)
    bar_lengths = list(cfg.candidate_bar_lengths)
    if n_bars < min(bar_lengths):
        bar_lengths = [max(1, min(n_bars, 2))]

    windows: list[tuple[int, int, int, bool]] = []
    seen: set[tuple[int, int]] = set()

    for db_pos in sorted(anchor_positions):
        is_phrase_start = anchor_positions[db_pos]
        # Find enclosing section end (if any) so we prefer staying inside the same musical phrase
        enclosing_end = n_bars
        for s_db, e_db in section_db_bounds:
            if s_db <= db_pos < e_db:
                enclosing_end = e_db
                break

        for bar_len in bar_lengths:
            end_db_pos = db_pos + bar_len
            if end_db_pos > n_bars:
                continue
            # Avoid crossing sharply into a completely different section when we have enough bars
            if end_db_pos > enclosing_end and (enclosing_end - db_pos) >= 4 and len(section_db_bounds) > 1:
                continue

            start_beat = downbeats[db_pos]
            end_beat = downbeats[end_db_pos]
            if end_beat <= start_beat:
                continue
            key = (start_beat, end_beat)
            if key in seen:
                continue
            seen.add(key)
            windows.append((start_beat, end_beat, bar_len, is_phrase_start))

    return windows


def _nearest_downbeat_pos(downbeats: list[int], beat_idx: int) -> int:
    best_pos = 0
    best_dist = abs(downbeats[0] - beat_idx)
    for pos, db_beat in enumerate(downbeats):
        d = abs(db_beat - beat_idx)
        if d < best_dist:
            best_dist = d
            best_pos = pos
    return best_pos


def _active_beat_ratio(
    seg: np.ndarray,
    sr: int,
    beat_dur: float,
    threshold_db: float,
) -> float:
    """Fraction of beat-sized slices that contain energy above `threshold_db`."""
    win = max(512, int(round(max(0.2, beat_dur) * sr)))
    if seg.size <= win:
        return 1.0 if rms_dbfs(seg) >= threshold_db else 0.0
    n_wins = max(1, seg.size // win)
    active = 0
    for i in range(n_wins):
        chunk = seg[i * win : (i + 1) * win]
        if rms_dbfs(chunk) >= threshold_db:
            active += 1
    return float(active / n_wins)


def _compute_stem_features(
    seg: np.ndarray,
    sr: int,
    stem_type: str,
    onset_density: float,
) -> dict[str, object]:
    """Compute stem-specific acoustic descriptors for similarity, build-up, and labeling."""
    n_fft = 2048
    hop = 512
    S = np.abs(librosa.stft(seg, n_fft=n_fft, hop_length=hop))
    power = np.square(S, dtype=np.float64)
    freqs = librosa.fft_frequencies(sr=sr, n_fft=n_fft)
    total_power = float(np.sum(power)) + 1e-12

    hf_mask = freqs >= 4000.0
    lf_mask = freqs <= 180.0
    hf_ratio = float(np.sum(power[hf_mask, :]) / total_power)
    lf_ratio = float(np.sum(power[lf_mask, :]) / total_power)

    centroid = librosa.feature.spectral_centroid(S=S, sr=sr)[0]
    bandwidth = librosa.feature.spectral_bandwidth(S=S, sr=sr)[0]
    centroid_hz = float(np.mean(centroid)) if centroid.size else 0.0
    bandwidth_hz = float(np.mean(bandwidth)) if bandwidth.size else 0.0

    if stem_type == "drums":
        mfcc = librosa.feature.mfcc(y=seg, sr=sr, n_mfcc=13, hop_length=hop)
        mfcc_mean = np.mean(mfcc, axis=1)
        mfcc_std = np.std(mfcc, axis=1)
        # Scale spectral ratios and onset density alongside MFCCs
        desc = np.concatenate(
            [
                mfcc_mean / (np.linalg.norm(mfcc_mean) + 1e-6),
                mfcc_std / (np.linalg.norm(mfcc_std) + 1e-6),
                np.array([hf_ratio * 4.0, lf_ratio * 2.0, min(onset_density / 4.0, 2.0)], dtype=np.float32),
            ]
        ).astype(np.float32)
    else:
        # Bass & Melody: CQT chroma (chord/riff identity) + spectral brightness/texture
        try:
            chroma = librosa.feature.chroma_cqt(y=seg, sr=sr, hop_length=hop, tuning=0.0)
        except Exception:
            chroma = librosa.feature.chroma_stft(S=S, sr=sr)
        chroma_mean = np.mean(chroma, axis=1)
        chroma_std = np.std(chroma, axis=1)
        # Normalize chroma so harmonic pattern identity dominates similarity
        c_mean_n = chroma_mean / (np.linalg.norm(chroma_mean) + 1e-6)
        c_std_n = chroma_std / (np.linalg.norm(chroma_std) + 1e-6)
        desc = np.concatenate(
            [
                c_mean_n * 1.4,
                c_std_n * 0.8,
                np.array(
                    [
                        min(centroid_hz / 4000.0, 1.5),
                        min(bandwidth_hz / 3000.0, 1.5),
                        min(onset_density / 4.0, 1.5),
                        hf_ratio * 2.0,
                    ],
                    dtype=np.float32,
                ),
            ]
        ).astype(np.float32)

    norm = float(np.linalg.norm(desc))
    if norm > 1e-8:
        desc = desc / norm

    return {
        "hf_ratio": hf_ratio,
        "lf_ratio": lf_ratio,
        "centroid_hz": centroid_hz,
        "bandwidth_hz": bandwidth_hz,
        "descriptor": desc,
    }


def _compute_seam_score(
    y: np.ndarray,
    sr: int,
    beatgrid: BeatGrid,
    start_beat: int,
    end_beat: int,
) -> float:
    """Measure how smoothly the final beat wraps back to beat 1 (0.0..1.0)."""
    dur = len(y) / float(sr)
    b0_s = max(0.0, min(dur, beatgrid.beat_time(start_beat)))
    b0_e = max(b0_s + 0.05, min(dur, beatgrid.beat_time(start_beat + 1)))
    bn_s = max(0.0, min(dur, beatgrid.beat_time(end_beat - 1)))
    bn_e = max(bn_s + 0.05, min(dur, beatgrid.beat_time(end_beat)))

    first_beat = y[int(b0_s * sr) : int(b0_e * sr)]
    last_beat = y[int(bn_s * sr) : int(bn_e * sr)]
    if first_beat.size < 256 or last_beat.size < 256:
        return 0.5

    # 1. Spectral continuity between last beat and first beat
    s_first = np.mean(np.abs(librosa.stft(first_beat, n_fft=512, hop_length=128)), axis=1)
    s_last = np.mean(np.abs(librosa.stft(last_beat, n_fft=512, hop_length=128)), axis=1)
    denom = float(np.linalg.norm(s_first) * np.linalg.norm(s_last)) + 1e-8
    spec_sim = float(np.dot(s_first, s_last) / denom)

    # 2. RMS energy continuity at the wrap boundary (compare 80ms before end vs 80ms after start)
    win = max(64, int(0.08 * sr))
    tail_end = last_beat[-min(win, last_beat.size) :]
    head_start = first_beat[: min(win, first_beat.size)]
    rms_end = float(np.sqrt(np.mean(np.square(tail_end, dtype=np.float64)))) + 1e-8
    rms_start = float(np.sqrt(np.mean(np.square(head_start, dtype=np.float64)))) + 1e-8
    rms_ratio = min(rms_end, rms_start) / max(rms_end, rms_start)

    # 3. Check if audio just before start_beat matches tail_end (natural continuation)
    pre_idx = max(0, int(b0_s * sr) - win)
    pre_start = y[pre_idx : int(b0_s * sr)]
    if pre_start.size >= 64:
        rms_pre = float(np.sqrt(np.mean(np.square(pre_start, dtype=np.float64)))) + 1e-8
        pre_match = min(rms_end, rms_pre) / max(rms_end, rms_pre)
    else:
        pre_match = rms_ratio

    seam = 0.50 * np.clip(spec_sim, 0.0, 1.0) + 0.25 * rms_ratio + 0.25 * pre_match
    return float(np.clip(seam, 0.0, 1.0))


def _assign_composite_energy(candidates: list[_Candidate], stem_type: str) -> None:
    """Compute a stem-appropriate composite energy score for ranking minimal -> peak."""
    rms_vals = np.array([c.rms_lin for c in candidates], dtype=np.float64)
    onset_vals = np.array([c.onset_density for c in candidates], dtype=np.float64)
    hf_vals = np.array([c.hf_ratio for c in candidates], dtype=np.float64)
    bright_vals = np.array([c.centroid_hz + 0.5 * c.bandwidth_hz for c in candidates], dtype=np.float64)

    def _norm(arr: np.ndarray) -> np.ndarray:
        lo, hi = float(np.min(arr)), float(np.max(arr))
        if hi - lo < 1e-9:
            return np.full_like(arr, 0.5)
        return (arr - lo) / (hi - lo)

    rms_n = _norm(rms_vals)
    onset_n = _norm(onset_vals)
    hf_n = _norm(hf_vals)
    bright_n = _norm(bright_vals)

    for i, c in enumerate(candidates):
        if stem_type == "drums":
            # Loudness + hit density + high-hat/clap presence
            c.raw_energy = float(0.45 * rms_n[i] + 0.30 * onset_n[i] + 0.25 * hf_n[i])
        elif stem_type == "bass":
            # Loudness + rhythmic movement + harmonic richness
            c.raw_energy = float(0.55 * rms_n[i] + 0.25 * onset_n[i] + 0.20 * bright_n[i])
        else:
            # Melody: loudness + brightness/fullness + rhythmic density
            c.raw_energy = float(0.45 * rms_n[i] + 0.35 * bright_n[i] + 0.20 * onset_n[i])


def _detect_buildup_variations(
    candidates: list[_Candidate],
    stem_type: str,
    cfg: InstrumentalLoopConfig,
) -> None:
    """Compare adjacent windows of the same bar length to flag build-up stages & variations."""
    by_len: dict[int, list[_Candidate]] = {}
    for c in candidates:
        by_len.setdefault(c.bar_count, []).append(c)

    for bar_len, group in by_len.items():
        group.sort(key=lambda c: c.start_beat)
        if not group:
            continue
        # The first active block in a stem is often the minimal intro stage
        group[0].novelty_score = max(group[0].novelty_score, 0.4)
        for prev, curr in zip(group, group[1:]):
            # Only treat near-adjacent windows (gap <= 16 beats) as direct build-up progression
            if curr.start_beat < prev.end_beat - 4:
                continue
            cos_sim = float(np.dot(prev.descriptor, curr.descriptor))
            cos_dist = max(0.0, 1.0 - cos_sim)
            onset_delta = (curr.onset_density - prev.onset_density) / max(prev.onset_density, 0.25)
            hf_delta = curr.hf_ratio - prev.hf_ratio
            rms_delta = curr.rms_db - prev.rms_db

            novelty = cos_dist + 0.25 * max(0.0, onset_delta) + 0.5 * max(0.0, hf_delta)
            curr.novelty_score = max(curr.novelty_score, float(np.clip(novelty, 0.0, 1.0)))

            if cos_dist >= cfg.novelty_cosine_threshold or onset_delta >= cfg.onset_novelty_ratio:
                curr.is_buildup_stage = True
                if stem_type == "drums":
                    if hf_delta > 0.04 and rms_delta >= -1.0:
                        curr.buildup_hint = "Build +Hats"
                    elif onset_delta > 0.35 and rms_delta > 1.5:
                        curr.buildup_hint = "Full Drop"
                    elif rms_delta < -3.0:
                        curr.buildup_hint = "Strip Back"
                    else:
                        curr.buildup_hint = "Variation"
                elif stem_type == "bass":
                    if rms_delta > 2.0 or onset_delta > 0.35:
                        curr.buildup_hint = "Drop Bass"
                    elif rms_delta < -3.0:
                        curr.buildup_hint = "Sub Break"
                    else:
                        curr.buildup_hint = "Bass Riff"
                else:
                    if curr.centroid_hz > prev.centroid_hz * 1.22 and rms_delta > 1.0:
                        curr.buildup_hint = "Bright Lead"
                    elif rms_delta < -3.0:
                        curr.buildup_hint = "Break Pad"
                    else:
                        curr.buildup_hint = "Synth Layer"


def _candidate_quality(c: _Candidate) -> float:
    bar_pref = {8: 1.0, 16: 0.92, 4: 0.80}.get(c.bar_count, 0.7)
    sec_bonus = 0.12 if c.section_label in {"drop", "chorus", "break", "intro"} else 0.0
    return (
        0.42 * c.seam_score
        + 0.20 * (1.0 if c.phrase_aligned else 0.4)
        + 0.18 * c.novelty_score
        + 0.12 * bar_pref
        + sec_bonus
    )


def _deduplicate_candidates(
    candidates: list[_Candidate],
    cfg: InstrumentalLoopConfig,
) -> list[_Candidate]:
    """Cluster near-duplicate loops (cosine similarity > threshold) & keep best representative."""
    if len(candidates) <= 1:
        return list(candidates)

    # Sort best-quality first for greedy medoid clustering
    ordered = sorted(candidates, key=_candidate_quality, reverse=True)
    desc_mat = np.vstack([c.descriptor for c in ordered])
    sim_mat = cosine_similarity(desc_mat)

    kept_indices: list[int] = []
    for idx, cand in enumerate(ordered):
        is_dup = False
        for k_idx in kept_indices:
            other = ordered[k_idx]
            # Check heavy temporal overlap first (avoid picking nested 4b/8b/16b of the exact same moment
            # unless energy/timbre differs significantly)
            overlap = max(0, min(cand.end_beat, other.end_beat) - max(cand.start_beat, other.start_beat))
            min_len = max(1, min(cand.end_beat - cand.start_beat, other.end_beat - other.start_beat))
            overlap_ratio = overlap / min_len

            sim = float(sim_mat[idx, k_idx])
            energy_diff_db = abs(cand.rms_db - other.rms_db)
            hf_diff = abs(cand.hf_ratio - other.hf_ratio)

            # Treat as duplicate if descriptor is nearly identical AND energy/spectral stage is also close
            if sim >= cfg.dedup_cosine_threshold and energy_diff_db < 3.5 and hf_diff < 0.05:
                is_dup = True
                break
            if overlap_ratio >= 0.65 and sim >= 0.84:
                is_dup = True
                break

        if not is_dup:
            kept_indices.append(idx)

    return [ordered[i] for i in kept_indices]


def _select_diverse_slots(candidates: list[_Candidate], max_slots: int) -> list[_Candidate]:
    """Select up to `max_slots` candidates spanning the full minimal -> peak energy spectrum."""
    if len(candidates) <= max_slots:
        return list(candidates)

    # Sort by energy and stratify into `max_slots` bins so minimal, build-up, and peak are all represented
    by_energy = sorted(candidates, key=lambda c: c.raw_energy)
    selected: list[_Candidate] = []
    chosen_ids: set[int] = set()

    # Always include the lowest-energy clean intro/minimal loop and highest-energy peak loop
    bins = np.array_split(np.arange(len(by_energy)), max_slots)
    for b in bins:
        if len(b) == 0:
            continue
        best_pos = max(
            b,
            key=lambda i: _candidate_quality(by_energy[int(i)])
            + (0.15 if by_energy[int(i)].is_buildup_stage else 0.0),
        )
        pos = int(best_pos)
        if pos not in chosen_ids:
            chosen_ids.add(pos)
            selected.append(by_energy[pos])

    # Fill any remaining slots with highest quality unused candidates
    if len(selected) < max_slots:
        remaining = [
            by_energy[i]
            for i in range(len(by_energy))
            if i not in chosen_ids
        ]
        remaining.sort(key=_candidate_quality, reverse=True)
        selected.extend(remaining[: max_slots - len(selected)])

    return selected[:max_slots]


def _auto_label_candidate(
    cand: _Candidate,
    stem_type: str,
    slot_idx: int,
    total_slots: int,
    norm_energy: float,
) -> str:
    """Create concise DJ-friendly pad labels like 'Kick Only · 8b' or 'Full Drop · 16b'."""
    bar_tag = f"{cand.bar_count}b"
    sec = cand.section_label.lower()

    if stem_type == "drums":
        if cand.buildup_hint:
            name = cand.buildup_hint
        elif sec == "break":
            name = "Break"
        elif cand.hf_ratio < 0.03 and cand.lf_ratio > 0.25 and norm_energy < 0.45:
            name = "Kick Only"
        elif norm_energy < 0.30:
            name = "Minimal"
        elif norm_energy < 0.58:
            name = "Build +Hats" if cand.hf_ratio >= 0.04 else "Groove"
        elif norm_energy < 0.85:
            name = "Drive"
        else:
            name = "Full Drop"
    elif stem_type == "bass":
        if cand.buildup_hint:
            name = cand.buildup_hint
        elif sec == "break":
            name = "Break Sub"
        elif norm_energy < 0.30:
            name = "Sub Pulse"
        elif norm_energy < 0.60:
            name = "Groove Bass"
        elif norm_energy < 0.85:
            name = "Drive Bass"
        else:
            name = "Full Bass"
    else:  # melody
        if cand.buildup_hint:
            name = cand.buildup_hint
        elif sec == "break":
            name = "Break Pad"
        elif cand.onset_density < 0.6 and norm_energy < 0.45:
            name = "Warm Pad"
        elif norm_energy < 0.35:
            name = "Atmosphere"
        elif norm_energy < 0.65:
            name = "Chords" if cand.centroid_hz < 1800 else "Synth Riff"
        elif norm_energy < 0.85:
            name = "Bright Lead"
        else:
            name = "Peak Hook"

    return f"{name} · {bar_tag}"
