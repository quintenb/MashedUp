"""Musical phrase & section structure analysis (`allin1` + bar-synchronous novelty fallback)."""

from __future__ import annotations

import logging
from pathlib import Path

import librosa
import numpy as np
from sklearn.metrics.pairwise import cosine_similarity

from mashedup_ingest.audio_io import load_audio
from mashedup_ingest.models import BeatGrid, Section

logger = logging.getLogger(__name__)

_LABEL_NORMALIZATION: dict[str, str] = {
    "start": "intro",
    "intro": "intro",
    "verse": "verse",
    "chorus": "chorus",
    "refrain": "chorus",
    "hook": "chorus",
    "drop": "drop",
    "inst": "drop",
    "instrumental": "drop",
    "solo": "drop",
    "break": "break",
    "breakdown": "break",
    "bridge": "bridge",
    "outro": "outro",
    "end": "outro",
}


def analyze_structure(
    audio_path: Path,
    beatgrid: BeatGrid,
    use_allin1: bool = True,
) -> tuple[list[Section], str]:
    """Detect musical sections (`intro`, `verse`, `chorus`, `drop`, `break`, `outro`).

    Uses `allin1` when available and enabled; cleanly falls back to bar-synchronous
    self-similarity & checkerboard novelty phrase segmentation otherwise.
    """
    if use_allin1:
        try:
            sections = _run_allin1(audio_path, beatgrid)
            if sections:
                return sections, "allin1"
        except ImportError:
            logger.info("allin1 not installed; using built-in bar-synchronous novelty phrase detector")
        except Exception as exc:
            logger.warning("allin1 analysis failed (%s); falling back to built-in phrase detector", exc)

    y, sr = load_audio(audio_path, sr=22050, mono=True)
    sections = detect_sections_novelty(y, sr, beatgrid)
    return sections, "novelty-ssm"


def _run_allin1(audio_path: Path, beatgrid: BeatGrid) -> list[Section]:
    import allin1  # type: ignore[import-not-found]

    result = allin1.analyze(str(audio_path))
    raw_segments = getattr(result, "segments", None) or []
    if not raw_segments or not beatgrid.beat_times:
        return []

    bt = np.asarray(beatgrid.beat_times, dtype=np.float64)
    downbeats = beatgrid.downbeat_indices
    sections: list[Section] = []

    for seg in raw_segments:
        raw_label = str(getattr(seg, "label", "verse")).lower().strip()
        label = _LABEL_NORMALIZATION.get(raw_label, "verse")
        s_sec = float(getattr(seg, "start", 0.0))
        e_sec = float(getattr(seg, "end", s_sec))
        if e_sec <= s_sec + 0.5:
            continue

        s_beat = _snap_time_to_downbeat(bt, downbeats, s_sec)
        e_beat = _snap_time_to_downbeat(bt, downbeats, e_sec)
        if e_beat <= s_beat:
            continue
        sections.append(
            Section(
                label=label,
                start_beat=s_beat,
                end_beat=e_beat,
                start_sec=beatgrid.beat_time(s_beat),
                end_sec=beatgrid.beat_time(e_beat),
            )
        )

    return _merge_adjacent_same_label(sections)


def detect_sections_novelty(
    y: np.ndarray,
    sr: int,
    beatgrid: BeatGrid,
) -> list[Section]:
    """Bar-synchronous self-similarity + checkerboard novelty phrase segmenter.

    Operates directly on bars from `beatgrid.downbeat_indices` so every detected phrase
    boundary snaps cleanly to real musical downbeats (4/8/16-bar phrases).
    """
    downbeats = beatgrid.downbeat_indices
    n_bars = len(downbeats) - 1
    if n_bars <= 0 or y.size == 0:
        return []

    if n_bars < 8:
        s_b = downbeats[0]
        e_b = downbeats[-1]
        return [
            Section(
                label="drop",
                start_beat=s_b,
                end_beat=e_b,
                start_sec=beatgrid.beat_time(s_b),
                end_sec=beatgrid.beat_time(e_b),
            )
        ]

    # 1. Compute per-bar acoustic descriptors (CQT chroma + MFCC + RMS energy)
    hop = 512
    chroma = librosa.feature.chroma_cqt(y=y, sr=sr, hop_length=hop)
    mfcc = librosa.feature.mfcc(y=y, sr=sr, n_mfcc=13, hop_length=hop)
    rms = librosa.feature.rms(y=y, frame_length=2048, hop_length=hop)[0]

    bar_feats: list[np.ndarray] = []
    bar_rms: list[float] = []
    n_frames = chroma.shape[1]

    for b in range(n_bars):
        t0 = beatgrid.beat_time(downbeats[b])
        t1 = beatgrid.beat_time(downbeats[b + 1])
        f0 = max(0, min(n_frames - 1, int(librosa.time_to_frames(t0, sr=sr, hop_length=hop))))
        f1 = max(f0 + 1, min(n_frames, int(librosa.time_to_frames(t1, sr=sr, hop_length=hop))))

        c_vec = np.mean(chroma[:, f0:f1], axis=1)
        m_vec = np.mean(mfcc[:, f0:f1], axis=1)
        r_val = float(np.mean(rms[f0:f1]))

        c_norm = c_vec / (np.linalg.norm(c_vec) + 1e-6)
        m_norm = m_vec / (np.linalg.norm(m_vec) + 1e-6)
        bar_feats.append(np.concatenate([c_norm * 1.2, m_norm, np.array([r_val * 3.0], dtype=np.float32)]))
        bar_rms.append(r_val)

    feat_mat = np.vstack(bar_feats)
    rms_arr = np.asarray(bar_rms, dtype=np.float64)

    # 2. Bar-level self-similarity matrix + Gaussian checkerboard novelty curve
    ssm = cosine_similarity(feat_mat)
    kernel_half = 4 if n_bars >= 24 else 2
    novelty = _checkerboard_novelty(ssm, kernel_half=kernel_half)
    # Also incorporate abrupt energy changes across bars (captures drops & breakdowns cleanly!)
    rms_norm = rms_arr / (float(np.max(rms_arr)) + 1e-8)
    energy_jump = np.zeros(n_bars, dtype=np.float64)
    for b in range(kernel_half, n_bars - kernel_half):
        before = float(np.mean(rms_norm[b - kernel_half : b]))
        after = float(np.mean(rms_norm[b : b + kernel_half]))
        energy_jump[b] = abs(after - before)

    nov_norm = novelty / (float(np.max(novelty)) + 1e-8)
    combined_nov = 0.60 * nov_norm + 0.40 * (energy_jump / (float(np.max(energy_jump)) + 1e-8))

    # 3. Pick phrase boundary bars aligned preferentially to 4-bar / 8-bar phrasing
    min_section_bars = 8 if n_bars >= 32 else 4
    boundaries = [0]
    candidate_bars = list(range(min_section_bars, n_bars - min_section_bars + 1))

    # Local peaks in novelty curve
    peaks: list[tuple[float, int]] = []
    for b in candidate_bars:
        local_max = float(np.max(combined_nov[max(0, b - 2) : min(n_bars, b + 3)]))
        if combined_nov[b] >= local_max - 1e-9 and combined_nov[b] >= 0.30:
            # Slight musical phrasing prior for multiples of 4 or 8 bars
            phrase_boost = 1.15 if (b % 8 == 0) else (1.06 if (b % 4 == 0) else 1.0)
            peaks.append((float(combined_nov[b] * phrase_boost), b))

    peaks.sort(reverse=True)
    max_sections = max(3, min(10, n_bars // min_section_bars))
    for _, b in peaks:
        if len(boundaries) >= max_sections:
            break
        if all(abs(b - existing) >= min_section_bars for existing in boundaries):
            if (n_bars - b) >= min_section_bars:
                boundaries.append(b)

    boundaries.sort()
    boundaries.append(n_bars)

    # 4. Compute per-section mean feature & energy, then assign musical labels
    sec_vecs: list[np.ndarray] = []
    sec_energies: list[float] = []
    for s_bar, e_bar in zip(boundaries[:-1], boundaries[1:]):
        v = np.mean(feat_mat[s_bar:e_bar], axis=0)
        v = v / (np.linalg.norm(v) + 1e-8)
        sec_vecs.append(v)
        sec_energies.append(float(np.mean(rms_norm[s_bar:e_bar])))

    n_sec = len(sec_vecs)
    sec_sim = cosine_similarity(np.vstack(sec_vecs)) if n_sec > 1 else np.ones((1, 1))
    e_med = float(np.median(sec_energies))
    e_hi = float(np.percentile(sec_energies, 70))
    e_lo = float(np.percentile(sec_energies, 30))

    # Count how many other sections repeat each section's harmonic/timbral identity
    repeat_counts = [
        int(np.sum(sec_sim[i] >= 0.90)) - 1
        for i in range(n_sec)
    ]

    sections: list[Section] = []
    for i, (s_bar, e_bar) in enumerate(zip(boundaries[:-1], boundaries[1:])):
        e_val = sec_energies[i]
        reps = repeat_counts[i]

        if i == 0 and n_sec >= 3 and e_val <= e_med * 0.92:
            label = "intro"
        elif i == n_sec - 1 and n_sec >= 3 and e_val <= e_med * 0.92:
            label = "outro"
        elif 0 < i < n_sec - 1 and e_val <= e_lo and e_val < e_med * 0.80:
            label = "break"
        elif e_val >= e_hi and reps >= 1:
            label = "chorus"
        elif e_val >= e_hi:
            label = "drop"
        elif reps >= 1 and e_val >= e_med * 0.95:
            label = "chorus"
        else:
            label = "verse"

        s_beat = downbeats[s_bar]
        e_beat = downbeats[e_bar]
        sections.append(
            Section(
                label=label,
                start_beat=s_beat,
                end_beat=e_beat,
                start_sec=beatgrid.beat_time(s_beat),
                end_sec=beatgrid.beat_time(e_beat),
            )
        )

    return _merge_adjacent_same_label(sections)


def _checkerboard_novelty(ssm: np.ndarray, kernel_half: int = 4) -> np.ndarray:
    n = ssm.shape[0]
    k_size = 2 * kernel_half
    # Build Gaussian-tapered checkerboard kernel
    coords = np.linspace(-1.0, 1.0, k_size)
    gx, gy = np.meshgrid(coords, coords)
    gauss = np.exp(-2.0 * (gx**2 + gy**2))
    checker = np.ones((k_size, k_size), dtype=np.float64)
    checker[:kernel_half, kernel_half:] = -1.0
    checker[kernel_half:, :kernel_half] = -1.0
    kernel = checker * gauss

    nov = np.zeros(n, dtype=np.float64)
    for i in range(kernel_half, n - kernel_half):
        patch = ssm[i - kernel_half : i + kernel_half, i - kernel_half : i + kernel_half]
        nov[i] = max(0.0, float(np.sum(patch * kernel)))
    return nov


def _snap_time_to_downbeat(bt: np.ndarray, downbeats: list[int], t: float) -> int:
    if not downbeats:
        return int(np.argmin(np.abs(bt - t)))
    db_times = bt[downbeats]
    pos = int(np.argmin(np.abs(db_times - t)))
    return downbeats[pos]


def _merge_adjacent_same_label(sections: list[Section]) -> list[Section]:
    if not sections:
        return []
    merged = [sections[0]]
    for sec in sections[1:]:
        prev = merged[-1]
        if prev.label == sec.label:
            prev.end_beat = sec.end_beat
            prev.end_sec = sec.end_sec
        else:
            merged.append(sec)
    return merged
