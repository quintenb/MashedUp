"""Musical phrase & section structure analysis (`all-in-one-infer` + `allin1` + bar-synchronous novelty fallback).

When `all-in-one-infer` (pure-PyTorch MIT fork of All-In-One) is installed and pre-separated
3 stems (`drums`, `instrumental`, `vocals`) are provided, `instrumental` is split in memory
via a zero-phase 200 Hz Butterworth low-pass (`bass = low`, `other = mono - low`) so
4-channel Demucs-style spectrograms are extracted straight from our cached stems — skipping
Demucs completely and running neural section detection locally in a few seconds.
"""

from __future__ import annotations

import logging
import os
import threading
from pathlib import Path
from typing import Any

import librosa
import numpy as np
import soundfile as sf
from sklearn.metrics.pairwise import cosine_similarity

from mashedup_ingest.audio_io import load_audio
from mashedup_ingest.model_cache import allin1_cache_paths, load_or_heal
from mashedup_ingest.models import BeatGrid, Section, StemPaths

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

_ALLIN1_LOCK = threading.Lock()
_ALLIN1_CACHE: dict[tuple[str, str], Any] = {}


def unload_allin1_model() -> None:
    """Release any cached `allin1_infer` model from memory."""
    with _ALLIN1_LOCK:
        _ALLIN1_CACHE.clear()


def _get_allin1_infer_model(model_name: str = "harmonix-all", device: str = "cpu") -> Any:
    key = (model_name, device)
    with _ALLIN1_LOCK:
        cached = _ALLIN1_CACHE.get(key)
        if cached is not None:
            return cached

    os.environ.setdefault("HF_HUB_DISABLE_SYMLINKS", "1")
    from allin1_infer.models import load_pretrained_model

    model = load_or_heal(
        lambda: load_pretrained_model(model_name=model_name, device=device),
        lambda: allin1_cache_paths(model_name),
        label=f"allin1_infer ({model_name})",
    )
    with _ALLIN1_LOCK:
        _ALLIN1_CACHE[key] = model
    return model


def analyze_structure(
    audio_path: Path,
    beatgrid: BeatGrid,
    use_allin1: bool = True,
    stems: StemPaths | None = None,
    model_name: str = "harmonix-all",
) -> tuple[list[Section], str]:
    """Detect musical sections (`intro`, `verse`, `chorus`, `drop`, `break`, `bridge`, `outro`).

    Priority order when `use_allin1=True`:
    1. `all-in-one-infer` using already-separated 3 stems in-memory (no redundant Demucs!)
    2. Legacy `allin1` package (if installed)
    3. Built-in bar-synchronous self-similarity + checkerboard novelty detector
    """
    if use_allin1:
        if stems is not None and stems.all_exist():
            try:
                sections = _run_allin1_infer_on_stems(
                    stems=stems,
                    beatgrid=beatgrid,
                    model_name=model_name,
                )
                if sections:
                    return sections, f"allin1-infer:{model_name}"
            except ImportError:
                logger.info("allin1_infer not installed; trying legacy allin1 / novelty fallback")
            except Exception as exc:
                logger.warning(
                    "allin1_infer analysis failed (%s); falling back to built-in phrase detector",
                    exc,
                )

        try:
            sections = _run_allin1_legacy(audio_path, beatgrid)
            if sections:
                return sections, "allin1"
        except ImportError:
            logger.info("allin1 not installed; using built-in bar-synchronous novelty phrase detector")
        except Exception as exc:
            logger.warning("allin1 analysis failed (%s); falling back to built-in phrase detector", exc)

    y, sr = load_audio(audio_path, sr=22050, mono=True)
    sections = detect_sections_novelty(y, sr, beatgrid)
    return sections, "novelty-ssm"


def _load_stem_mono_float32(path: Path, target_sr: int = 44100) -> tuple[np.ndarray, int]:
    """Load a cached stem file as mono `float32` resampled to `target_sr`."""
    data, sr = sf.read(str(path), dtype="float32", always_2d=True)
    mono = np.mean(data, axis=1, dtype=np.float32) if data.shape[1] > 1 else data[:, 0]
    if int(sr) != target_sr and mono.size > 0:
        mono = librosa.resample(mono, orig_sr=int(sr), target_sr=target_sr).astype(np.float32, copy=False)
        sr = target_sr
    return mono, int(sr)


def _float32_to_int16(mono: np.ndarray) -> np.ndarray:
    clipped = np.clip(mono, -1.0, 1.0)
    return np.round(clipped * 32767.0).astype(np.int16)


def _load_stem_mono_int16(path: Path, target_sr: int = 44100) -> tuple[np.ndarray, int]:
    """Load a cached stem file as mono `int16` matching `madmom_infer.Signal(..., num_channels=1)`."""
    mono, sr = _load_stem_mono_float32(path, target_sr=target_sr)
    return _float32_to_int16(mono), sr


def _split_instrumental_bass_other(
    path: Path,
    target_sr: int = 44100,
    cutoff_hz: float = 200.0,
) -> tuple[np.ndarray, np.ndarray]:
    """Split `instrumental` mono audio into `(bass_int16, other_int16)` via zero-phase 200 Hz Butterworth LPF."""
    from scipy.signal import butter, sosfiltfilt

    mono, sr = _load_stem_mono_float32(path, target_sr=target_sr)
    if mono.size == 0:
        empty = np.zeros(0, dtype=np.int16)
        return empty, empty

    nyq = 0.5 * float(sr)
    norm_cutoff = min(max(cutoff_hz / nyq, 1e-4), 0.99)
    if mono.size > 32:
        sos = butter(4, norm_cutoff, btype="low", output="sos")
        low = sosfiltfilt(sos, mono.astype(np.float64, copy=False)).astype(np.float32)
    else:
        low = np.zeros_like(mono, dtype=np.float32)

    other = (mono - low).astype(np.float32, copy=False)
    return _float32_to_int16(low), _float32_to_int16(other)


def _run_allin1_infer_on_stems(
    stems: StemPaths,
    beatgrid: BeatGrid,
    model_name: str = "harmonix-all",
) -> list[Section]:
    """Run `all-in-one-infer` directly on MashedUp's cached 3 stems without Demucs."""
    import torch
    from allin1_infer.helpers import compute_activations
    from allin1_infer.postprocessing import postprocess_functional_structure
    from allin1_infer.spectrogram import compute_spectrogram_from_stem_arrays

    if not beatgrid.beat_times:
        return []

    target_sr = 44100
    bass_arr, other_arr = _split_instrumental_bass_other(
        stems.instrumental,
        target_sr=target_sr,
        cutoff_hz=200.0,
    )
    drums_arr, _ = _load_stem_mono_int16(stems.drums, target_sr=target_sr)
    vocals_arr, _ = _load_stem_mono_int16(stems.vocals, target_sr=target_sr)

    min_len = min(len(bass_arr), len(drums_arr), len(other_arr), len(vocals_arr))
    if min_len < target_sr:
        return []

    stem_arrays = {
        "bass": bass_arr[:min_len],
        "drums": drums_arr[:min_len],
        "other": other_arr[:min_len],
        "vocals": vocals_arr[:min_len],
    }
    spec = compute_spectrogram_from_stem_arrays(stem_arrays, sample_rate=target_sr)

    # All-In-One's dilated neighborhood attention runs reliably and fast (~1-2s) on CPU
    device = "cpu"
    model = _get_allin1_infer_model(model_name=model_name, device=device)
    spec_tensor = torch.from_numpy(spec).unsqueeze(0).to(device)
    with torch.inference_mode():
        logits = model(spec_tensor)
        raw_segments = postprocess_functional_structure(logits, model.cfg)
        activations = compute_activations(logits)
        embeddings = (
            logits.embeddings[0].detach().cpu().numpy()
            if getattr(logits, "embeddings", None) is not None
            else None
        )
        fps = float(getattr(model.cfg, "fps", 100.0))

    raw_dicts = [
        {
            "start": float(getattr(seg, "start", 0.0)),
            "end": float(getattr(seg, "end", 0.0)),
            "label": str(getattr(seg, "label", "verse")).lower().strip(),
        }
        for seg in (raw_segments or [])
    ]
    if not raw_dicts:
        return []

    return refine_allin1_sections(
        raw_segments=raw_dicts,
        beatgrid=beatgrid,
        boundary_activation=activations.get("segment"),
        embeddings=embeddings,
        fps=fps,
    )


def refine_allin1_sections(
    raw_segments: list[dict[str, Any]],
    beatgrid: BeatGrid,
    boundary_activation: np.ndarray | None = None,
    embeddings: np.ndarray | None = None,
    fps: float = 100.0,
    min_section_sec: float = 2.0,
) -> list[Section]:
    """Refine raw All-In-One segments onto MashedUp's downbeat grid while preserving real boundaries.

    Unlike naive label-merging, consecutive segments with the same label (e.g., two distinct
    chorus/drop halves separated by a strong neural boundary activation + embedding shift)
    are preserved when supported by activation evidence.
    """
    if not raw_segments or not beatgrid.beat_times:
        return []

    bt = np.asarray(beatgrid.beat_times, dtype=np.float64)
    downbeats = beatgrid.downbeat_indices

    # Drop degenerate edge sentinels (`start`/`end` < 1.5s) and normalize labels
    cleaned: list[dict[str, Any]] = []
    for idx, seg in enumerate(raw_segments):
        raw_label = str(seg.get("label", "verse")).lower().strip()
        s_sec = float(seg.get("start", 0.0))
        e_sec = float(seg.get("end", s_sec))
        if e_sec <= s_sec + 0.5:
            continue
        if raw_label in ("start", "end") and (e_sec - s_sec) < 1.5:
            continue
        if raw_label == "start":
            label = "intro" if idx == 0 else "break"
        elif raw_label == "end":
            label = "outro" if idx == len(raw_segments) - 1 else "break"
        else:
            label = _LABEL_NORMALIZATION.get(raw_label, "verse")
        cleaned.append({"label": label, "start": s_sec, "end": e_sec})

    if not cleaned:
        return []

    # Collapse tiny slivers (< min_section_sec) into their longer neighbor
    merged_short: list[dict[str, Any]] = []
    for seg in cleaned:
        dur = seg["end"] - seg["start"]
        if dur < min_section_sec and merged_short:
            merged_short[-1]["end"] = seg["end"]
        else:
            merged_short.append(dict(seg))

    # Snap boundaries to nearest downbeat and keep distinct consecutive same-label sections
    # only if there is strong boundary activation or embedding novelty at the seam.
    snapped: list[Section] = []
    for seg in merged_short:
        s_beat = _snap_time_to_downbeat(bt, downbeats, seg["start"])
        e_beat = _snap_time_to_downbeat(bt, downbeats, seg["end"])
        if e_beat <= s_beat:
            continue
        cur = Section(
            label=seg["label"],
            start_beat=s_beat,
            end_beat=e_beat,
            start_sec=beatgrid.beat_time(s_beat),
            end_sec=beatgrid.beat_time(e_beat),
        )
        if not snapped:
            snapped.append(cur)
            continue

        prev = snapped[-1]
        # Ensure contiguous boundaries without overlap
        if cur.start_beat < prev.end_beat:
            cur.start_beat = prev.end_beat
            cur.start_sec = beatgrid.beat_time(cur.start_beat)
            if cur.end_beat <= cur.start_beat:
                continue

        if prev.label == cur.label:
            seam_sec = cur.start_sec
            keep_split = _has_strong_seam_evidence(
                seam_sec=seam_sec,
                prev_dur=prev.end_sec - prev.start_sec,
                cur_dur=cur.end_sec - cur.start_sec,
                boundary_activation=boundary_activation,
                embeddings=embeddings,
                fps=fps,
            )
            if keep_split:
                snapped.append(cur)
            else:
                prev.end_beat = cur.end_beat
                prev.end_sec = cur.end_sec
        else:
            snapped.append(cur)

    return snapped


def _has_strong_seam_evidence(
    seam_sec: float,
    prev_dur: float,
    cur_dur: float,
    boundary_activation: np.ndarray | None,
    embeddings: np.ndarray | None,
    fps: float,
) -> bool:
    """Return True if neural boundary activation & embedding novelty support splitting adjacent same-label sections."""
    if prev_dur < 6.0 or cur_dur < 6.0:
        return False
    if boundary_activation is None or boundary_activation.size < 4 or fps <= 0:
        return False

    center = int(round(seam_sec * fps))
    win = max(2, int(round(0.35 * fps)))
    lo = max(0, center - win)
    hi = min(boundary_activation.size, center + win + 1)
    if hi <= lo:
        return False

    peak_act = float(np.max(boundary_activation[lo:hi]))
    if peak_act < 0.35:
        return False

    if embeddings is None:
        return peak_act >= 0.50

    emb = np.asarray(embeddings, dtype=np.float64)
    if emb.ndim == 4:
        emb = emb.mean(axis=-1)
    if emb.ndim == 3:
        # (stems, frames, dim) -> (frames, stems * dim)
        if emb.shape[1] == boundary_activation.size:
            emb_2d = np.transpose(emb, (1, 0, 2)).reshape(emb.shape[1], -1)
        else:
            return peak_act >= 0.50
    elif emb.ndim == 2 and emb.shape[0] == boundary_activation.size:
        emb_2d = emb
    else:
        return peak_act >= 0.50

    ctx = max(4, int(round(3.0 * fps)))
    left_lo = max(0, center - ctx)
    right_hi = min(emb_2d.shape[0], center + ctx)
    if center - left_lo < 2 or right_hi - center < 2:
        return peak_act >= 0.50

    v_left = np.mean(emb_2d[left_lo:center], axis=0)
    v_right = np.mean(emb_2d[center:right_hi], axis=0)
    denom = float(np.linalg.norm(v_left) * np.linalg.norm(v_right)) + 1e-9
    cos_dist = 1.0 - float(np.dot(v_left, v_right) / denom)
    return cos_dist >= 0.08


def _run_allin1_legacy(audio_path: Path, beatgrid: BeatGrid) -> list[Section]:
    import allin1  # type: ignore[import-not-found]

    result = allin1.analyze(str(audio_path))
    raw_segments = getattr(result, "segments", None) or []
    if not raw_segments or not beatgrid.beat_times:
        return []

    raw_dicts = [
        {
            "start": float(getattr(seg, "start", 0.0)),
            "end": float(getattr(seg, "end", 0.0)),
            "label": str(getattr(seg, "label", "verse")).lower().strip(),
        }
        for seg in raw_segments
    ]
    return refine_allin1_sections(raw_segments=raw_dicts, beatgrid=beatgrid)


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

    peaks: list[tuple[float, int]] = []
    for b in candidate_bars:
        local_max = float(np.max(combined_nov[max(0, b - 2) : min(n_bars, b + 3)]))
        if combined_nov[b] >= local_max - 1e-9 and combined_nov[b] >= 0.30:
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
