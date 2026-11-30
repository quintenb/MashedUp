"""Fluid dynamic beat & downbeat tracking (`beat-this` + Viterbi DP, piecewise-tempo locking, drum-transient alignment)."""

from __future__ import annotations

from dataclasses import dataclass
import gc
import logging
import math
from pathlib import Path
import sys
import tempfile
import threading
from typing import Any

import librosa
import numpy as np
import scipy.signal as scipy_signal
import soundfile as sf

from mashedup_ingest.audio_io import ensure_soundfile_readable, load_audio
from mashedup_ingest.config import BeatGridConfig
from mashedup_ingest.model_cache import beat_this_cache_paths, load_or_heal
from mashedup_ingest.models import BeatGrid

logger = logging.getLogger(__name__)

_BEAT_THIS_LOCK = threading.Lock()
_BEAT_THIS_CACHE: dict[tuple[str, str], Any] = {}


def unload_beat_this_model() -> None:
    """Release any cached `beat-this` model from memory."""
    with _BEAT_THIS_LOCK:
        _BEAT_THIS_CACHE.clear()
    gc.collect()
    torch = sys.modules.get("torch")
    if torch is not None and hasattr(torch, "mps") and torch.backends.mps.is_available():
        try:
            torch.mps.synchronize()
            torch.mps.empty_cache()
        except Exception:
            pass


def _get_beat_this_model(checkpoint_path: str, device: str) -> Any:
    key = (checkpoint_path, device)
    with _BEAT_THIS_LOCK:
        cached = _BEAT_THIS_CACHE.get(key)
        if cached is not None:
            return cached

    from beat_this.inference import Audio2Frames

    model = load_or_heal(
        lambda: Audio2Frames(checkpoint_path=checkpoint_path, device=device),
        lambda: beat_this_cache_paths(checkpoint_path),
        label=f"beat-this ({checkpoint_path})",
    )
    with _BEAT_THIS_LOCK:
        _BEAT_THIS_CACHE[key] = model
    return model


@dataclass(slots=True)
class _TempoFit:
    """Result of robust unwrapped linear tempo regression over raw beat timestamps."""

    avg_bpm: float
    period_sec: float
    anchor_sec: float
    bpm_std: float
    drift_pct: float
    p90_abs_resid_sec: float
    mad_resid_sec: float
    max_chunk_drift_sec: float
    is_fixed_bpm: bool
    is_variable_bpm: bool
    unwrapped_k: np.ndarray
    kept_times: np.ndarray


def analyze_beatgrid(
    audio_path: Path,
    drums_path: Path | None = None,
    config: BeatGridConfig | None = None,
) -> BeatGrid:
    """Compute a djay-style Fluid Beatgrid using `beat-this` (with librosa fallback).

    - Decodes framewise `beat-this` activations with a dynamic-programming (Viterbi) tempo-
      tracking beat decoder reinforced by the isolated drums stem attack envelope.
    - For constant-BPM tracks, regularizes onto a jitter-free straight grid locked onto the
      isolated kick drum transient attack (zero per-beat wobble).
    - For multi-BPM / transition tracks (e.g. 96 -> 128 BPM), segments into piecewise-constant
      straight beatgrids aligned per-segment to drum kick attacks.
    - For live / drifting / rubato tracks, bridges quiet breakdowns with local-tempo
      interpolation, suppresses frame quantization jitter, and snaps beats to drum transients.
    - Decodes metrically consistent bar downbeats (4/4 or 3/4) using a Viterbi bar-phase HMM
      that rejects spurious Beat-3 activations while cleanly handling 2-beat turnaround bars
      and post-tempo-change Beat-1 resets.
    """
    cfg = config or BeatGridConfig()
    beat_times: list[float] = []
    raw_downbeat_times: list[float] = []
    beat_probs: np.ndarray | None = None
    downbeat_probs: np.ndarray | None = None
    prob_fps: float = 50.0
    duration_sec: float = _probe_audio_duration(audio_path)
    backend = "beat-this"

    drums_audio: np.ndarray | None = None
    drums_sr: int = 22050
    if cfg.refine_with_drums and drums_path is not None and drums_path.is_file():
        try:
            drums_audio, drums_sr = load_audio(drums_path, sr=22050, mono=True)
            if duration_sec <= 0.0 and drums_audio.size > 0:
                duration_sec = float(drums_audio.size / drums_sr)
        except Exception as exc:
            logger.warning("Could not load drums stem for transient refinement: %s", exc)
            drums_audio = None

    if cfg.use_beat_this:
        try:
            (
                beat_times,
                raw_downbeat_times,
                beat_probs,
                downbeat_probs,
                prob_fps,
                bt_dur,
            ) = _run_beat_this_frames(audio_path)
            if bt_dur > 0.0:
                duration_sec = bt_dur
            if beat_probs is not None and beat_probs.size >= int(prob_fps * 3.0):
                dp_beats = decode_dynamic_beats_from_activations(
                    beat_probs=beat_probs,
                    fps=prob_fps,
                    drums_audio=drums_audio,
                    drums_sr=drums_sr,
                )
                if len(dp_beats) >= 4:
                    beat_times = dp_beats
                    backend = "beat-this-fluid"
        except Exception as exc:
            logger.warning("beat-this failed (%s); falling back to librosa beat tracker", exc)
            beat_times, fallback_db_idx = _run_librosa_fallback(audio_path)
            raw_downbeat_times = [beat_times[i] for i in fallback_db_idx if 0 <= i < len(beat_times)]
            backend = "librosa-fallback"
    else:
        beat_times, fallback_db_idx = _run_librosa_fallback(audio_path)
        raw_downbeat_times = [beat_times[i] for i in fallback_db_idx if 0 <= i < len(beat_times)]
        backend = "librosa"

    if not beat_times:
        return BeatGrid(
            beat_times=[],
            downbeat_indices=[],
            sections=[],
            avg_bpm=120.0,
            bpm_std=0.0,
            is_variable_bpm=False,
            tracker_backend=backend,
        )

    # 1. Fluid beatgrid regularization: fixed-BPM, piecewise-constant segments, or elastic live grid
    beat_times, avg_bpm, bpm_std, is_variable, phase_shift_sec = regularize_fluid_beatgrid(
        beat_times=beat_times,
        drums_audio=drums_audio,
        drums_sr=drums_sr,
        duration_sec=duration_sec,
        config=cfg,
    )

    # 2. Decode metrically consistent downbeats (4/4 or 3/4, with Viterbi turnaround-bar support)
    if downbeat_probs is not None and downbeat_probs.size > 0:
        # Compensate for any global phase shift when sampling neural activation peaks
        probe_times = [t - phase_shift_sec for t in beat_times]
        per_beat_db_prob = _sample_activation_at_beats(
            activations=downbeat_probs,
            fps=prob_fps,
            beat_times=probe_times,
            window_before_sec=0.025,
            window_after_sec=0.030,
        )
        downbeat_indices = decode_metrical_downbeats(
            num_beats=len(beat_times),
            downbeat_probs=per_beat_db_prob,
        )
    else:
        downbeat_indices = map_downbeat_times_to_indices(
            beat_times=beat_times,
            downbeat_times=raw_downbeat_times,
            enforce_meter=True,
        )

    return BeatGrid(
        beat_times=beat_times,
        downbeat_indices=downbeat_indices,
        sections=[],
        avg_bpm=avg_bpm,
        bpm_std=bpm_std,
        is_variable_bpm=is_variable,
        tracker_backend=backend,
    )


def _probe_audio_duration(audio_path: Path) -> float:
    try:
        info = sf.info(str(audio_path))
        return float(info.duration)
    except Exception:
        return 0.0


def _run_beat_this(audio_path: Path) -> tuple[list[float], list[int]]:
    """Run `beat-this` and return `(beat_times, metrical_downbeat_indices)`."""
    beat_times, raw_db_times, beat_probs, db_probs, fps, _ = _run_beat_this_frames(audio_path)
    if beat_probs is not None and beat_probs.size >= int(fps * 3.0):
        dp_beats = decode_dynamic_beats_from_activations(beat_probs, fps=fps)
        if len(dp_beats) >= 4:
            beat_times = dp_beats
    if not beat_times:
        return [], []
    if db_probs is not None and db_probs.size > 0:
        per_beat = _sample_activation_at_beats(db_probs, fps=fps, beat_times=beat_times)
        db_indices = decode_metrical_downbeats(len(beat_times), per_beat)
    else:
        db_indices = map_downbeat_times_to_indices(beat_times, raw_db_times, enforce_meter=True)
    return beat_times, db_indices


def _run_beat_this_frames(
    audio_path: Path,
) -> tuple[list[float], list[float], np.ndarray | None, np.ndarray | None, float, float]:
    """Run `beat-this` framewise inference so we retain full beat & downbeat activation probabilities."""
    import torch
    from beat_this.model.postprocessor import Postprocessor
    from beat_this.preprocessing import load_audio as bt_load_audio

    fps = 50.0
    preferred_device = "mps" if torch.backends.mps.is_available() else "cpu"
    used_mps = preferred_device == "mps"
    beat_logits: Any = None
    downbeat_logits: Any = None
    signal: Any = None
    try:
        with tempfile.TemporaryDirectory(prefix="mashedup_beat_") as tmp_dir:
            readable = ensure_soundfile_readable(audio_path, Path(tmp_dir))
            signal, sr = bt_load_audio(str(readable))
            duration_sec = float(len(signal) / max(int(sr), 1))

            try:
                frame_model = _get_beat_this_model(checkpoint_path="final0", device=preferred_device)
                beat_logits, downbeat_logits = frame_model(signal, sr)
            except Exception as mps_exc:
                if preferred_device != "cpu":
                    logger.info("beat-this MPS inference fell back to CPU: %s", mps_exc)
                    with _BEAT_THIS_LOCK:
                        _BEAT_THIS_CACHE.pop(("final0", preferred_device), None)
                    frame_model = _get_beat_this_model(checkpoint_path="final0", device="cpu")
                    beat_logits, downbeat_logits = frame_model(signal, sr)
                else:
                    raise

        post = Postprocessor(type="minimal", fps=int(fps))
        beats, downbeats = post(beat_logits, downbeat_logits)

        beat_times = sorted(float(t) for t in np.asarray(beats, dtype=np.float64).ravel() if t >= 0.0)
        downbeat_times = sorted(float(t) for t in np.asarray(downbeats, dtype=np.float64).ravel() if t >= 0.0)
        beat_probs = torch.sigmoid(beat_logits).detach().cpu().numpy().astype(np.float64, copy=False).ravel()
        db_probs = torch.sigmoid(downbeat_logits).detach().cpu().numpy().astype(np.float64, copy=False).ravel()
        return beat_times, downbeat_times, beat_probs, db_probs, fps, duration_sec
    finally:
        beat_logits = None
        downbeat_logits = None
        signal = None
        if used_mps and hasattr(torch, "mps") and torch.backends.mps.is_available():
            try:
                torch.mps.synchronize()
                torch.mps.empty_cache()
            except Exception:
                pass


def _run_librosa_fallback(audio_path: Path) -> tuple[list[float], list[int]]:
    y, sr = load_audio(audio_path, sr=22050, mono=True)
    if y.size == 0:
        return [], []
    hop = 512
    onset_env = librosa.onset.onset_strength(y=y, sr=sr, hop_length=hop)
    _, beat_frames = librosa.beat.beat_track(onset_envelope=onset_env, sr=sr, hop_length=hop)
    beat_times = [float(t) for t in librosa.frames_to_time(beat_frames, sr=sr, hop_length=hop)]
    if not beat_times:
        return [], []

    # Estimate best 4/4 downbeat phase (0..3) by onset strength at each beat
    beat_strengths = np.array(
        [float(onset_env[min(int(f), len(onset_env) - 1)]) for f in beat_frames],
        dtype=np.float64,
    )
    phase_scores = [float(np.mean(beat_strengths[p::4])) for p in range(min(4, len(beat_strengths)))]
    best_phase = int(np.argmax(phase_scores)) if phase_scores else 0
    downbeat_indices = list(range(best_phase, len(beat_times), 4))
    return beat_times, downbeat_indices


def _sample_activation_at_beats(
    activations: np.ndarray,
    fps: float,
    beat_times: list[float],
    window_before_sec: float = 0.025,
    window_after_sec: float = 0.030,
) -> np.ndarray:
    """Sample max activation probability in a narrow window around each beat timestamp."""
    n = len(beat_times)
    if n == 0 or activations.size == 0:
        return np.zeros(n, dtype=np.float64)

    n_frames = activations.size
    out = np.zeros(n, dtype=np.float64)
    for i, t in enumerate(beat_times):
        f0 = max(0, int(np.floor((t - window_before_sec) * fps)))
        f1 = min(n_frames, int(np.ceil((t + window_after_sec) * fps)) + 1)
        if f1 <= f0:
            idx = max(0, min(n_frames - 1, int(round(t * fps))))
            out[i] = float(activations[idx])
        else:
            out[i] = float(np.max(activations[f0:f1]))
    return out


def decode_metrical_downbeats(
    num_beats: int,
    downbeat_probs: np.ndarray | list[float],
    candidate_meters: tuple[int, ...] = (4, 3),
    allow_phase_resets: bool = True,
    phase_reset_penalty: float = 3.2,
) -> list[int]:
    """Decode metrically consistent downbeat indices (4/4 or 3/4) from per-beat probabilities.

    Uses a Viterbi bar-phase HMM over the dominant meter:
    - Rejects spurious Beat-3 activations in dance/pop choruses (preventing fake 2-beat half-bars).
    - Cleanly handles genuine irregular turnaround bars (e.g. a single 2/4 pre-chorus bar or
      post-tempo-change Beat-1 reset) when the new bar phase is sustained across multiple bars.
    """
    if num_beats <= 0:
        return []
    probs = np.asarray(downbeat_probs, dtype=np.float64).ravel()
    if probs.size != num_beats:
        return list(range(0, num_beats, 4))

    if float(np.max(probs)) <= 1e-6:
        return list(range(0, num_beats, 4))

    best_meter = 4
    best_phase = 0
    best_score = -1e9

    for meter in candidate_meters:
        if num_beats < meter:
            continue
        phase_means = np.array(
            [float(np.mean(probs[p::meter])) if probs[p::meter].size > 0 else 0.0 for p in range(meter)],
            dtype=np.float64,
        )
        p_best = int(np.argmax(phase_means))
        top_val = float(phase_means[p_best])
        others = np.delete(phase_means, p_best)
        other_mean = float(np.mean(others)) if others.size > 0 else 0.0
        # Contrast between downbeat phase and non-downbeat phases, with a gentle prior for 4/4
        contrast = top_val - other_mean
        prior = 0.08 if meter == 4 else 0.0
        score = contrast + prior
        if score > best_score:
            best_score = score
            best_meter = meter
            best_phase = p_best

    if not allow_phase_resets or num_beats < best_meter * 4:
        indices = list(range(best_phase, num_beats, best_meter))
        return indices or [0]

    # Viterbi HMM over bar states s in {0..best_meter-1} (s == 0 is Beat 1 / Downbeat).
    # Standardize per-beat downbeat excess around the mean so true Beat 1 scores positive and
    # non-downbeats score negative without drifting on uniform backgrounds.
    mean_p = float(np.mean(probs))
    excess = probs - mean_p
    m = best_meter
    non_db_scale = 1.0 / max(1, m - 1)

    dp = np.full((num_beats, m), -1e18, dtype=np.float64)
    back = np.zeros((num_beats, m), dtype=np.int32)

    # Free starting state at beat 0
    dp[0, 0] = float(excess[0])
    for s in range(1, m):
        dp[0, s] = -float(excess[0]) * non_db_scale

    for i in range(1, num_beats):
        ei = float(excess[i])
        # Normal metrical transitions: prev -> (prev + 1) % m with zero penalty
        for s in range(m):
            prev_normal = (s - 1) % m
            emit = ei if s == 0 else -ei * non_db_scale
            best_val = dp[i - 1, prev_normal] + emit
            best_prev = prev_normal

            # Allow bar-phase reset onto Beat 1 (s == 0) from beat >= 2 of a bar (prev >= 1,
            # disallowing 1-beat bars `prev == 0 -> s == 0`), gated by a strong switch penalty.
            if s == 0:
                for prev in range(1, m - 1):
                    cand = dp[i - 1, prev] - phase_reset_penalty + emit
                    if cand > best_val:
                        best_val = cand
                        best_prev = prev

            dp[i, s] = best_val
            back[i, s] = best_prev

    states = np.zeros(num_beats, dtype=np.int32)
    states[num_beats - 1] = int(np.argmax(dp[num_beats - 1]))
    for i in range(num_beats - 1, 0, -1):
        states[i - 1] = back[i, states[i]]

    indices = [int(i) for i in range(num_beats) if states[i] == 0]
    return indices or list(range(best_phase, num_beats, best_meter)) or [0]


def map_downbeat_times_to_indices(
    beat_times: list[float],
    downbeat_times: list[float],
    enforce_meter: bool = False,
) -> list[int]:
    """Map downbeat timestamps onto closest beat indices (falls back to 4/4 if empty).

    When `enforce_meter=True`, regularizes irregular peak-picked downbeats (e.g. spurious
    2-beat half-bars) onto the dominant metrical bar grid.
    """
    if not beat_times:
        return []
    if not downbeat_times:
        return list(range(0, len(beat_times), 4))

    bt = np.asarray(beat_times, dtype=np.float64)
    indices: list[int] = []
    seen: set[int] = set()
    for dt in downbeat_times:
        idx = int(np.argmin(np.abs(bt - dt)))
        if idx not in seen:
            seen.add(idx)
            indices.append(idx)
    indices.sort()
    if not indices:
        return list(range(0, len(beat_times), 4))

    if enforce_meter and len(beat_times) >= 8:
        indicator = np.zeros(len(beat_times), dtype=np.float64)
        indicator[indices] = 1.0
        return decode_metrical_downbeats(len(beat_times), indicator)

    return indices


def _fit_constant_tempo_grid(
    beat_times: list[float],
    std_threshold: float = 1.5,
    drift_pct_threshold: float = 2.5,
    max_p90_resid_ms: float = 30.0,
    max_mad_resid_ms: float = 15.0,
    max_chunk_drift_ms: float = 25.0,
) -> _TempoFit:
    """Fit a robust constant-BPM line `t(k) = anchor + k * period` to raw beat timestamps."""
    bt = np.asarray(beat_times, dtype=np.float64)
    bt = bt[np.isfinite(bt)]
    if bt.size < 3:
        return _TempoFit(
            avg_bpm=120.0,
            period_sec=0.5,
            anchor_sec=float(bt[0]) if bt.size else 0.0,
            bpm_std=0.0,
            drift_pct=0.0,
            p90_abs_resid_sec=0.0,
            mad_resid_sec=0.0,
            max_chunk_drift_sec=0.0,
            is_fixed_bpm=False,
            is_variable_bpm=False,
            unwrapped_k=np.arange(bt.size, dtype=np.int64),
            kept_times=bt,
        )

    ibis = np.diff(bt)
    plausible = ibis[(ibis >= 0.22) & (ibis <= 1.5)]  # 40..272 BPM
    if plausible.size < 2:
        plausible = ibis[ibis > 0.15]
    if plausible.size < 2:
        return _TempoFit(
            avg_bpm=120.0,
            period_sec=0.5,
            anchor_sec=float(bt[0]),
            bpm_std=0.0,
            drift_pct=0.0,
            p90_abs_resid_sec=0.0,
            mad_resid_sec=0.0,
            max_chunk_drift_sec=0.0,
            is_fixed_bpm=False,
            is_variable_bpm=False,
            unwrapped_k=np.arange(bt.size, dtype=np.int64),
            kept_times=bt,
        )

    med_ibi = float(np.median(plausible))

    # Refine initial period estimate across contiguous runs of normal beats so step unwrapping
    # stays accurate even across multi-bar gaps in quiet breakdowns.
    run_periods: list[float] = []
    run_weights: list[int] = []
    run_start = 0
    for i in range(ibis.size):
        in_band = (0.75 * med_ibi) <= ibis[i] <= (1.25 * med_ibi)
        if not in_band:
            run_len = i - run_start
            if run_len >= 4:
                run_periods.append(float((bt[i] - bt[run_start]) / run_len))
                run_weights.append(run_len)
            run_start = i + 1
    final_len = (bt.size - 1) - run_start
    if final_len >= 4:
        run_periods.append(float((bt[-1] - bt[run_start]) / final_len))
        run_weights.append(final_len)

    if run_periods:
        t_init = float(np.average(run_periods, weights=run_weights))
    else:
        t_init = med_ibi

    # Step-by-step integer beat index unwrapping (skips sub-beat duplicate glitches, bridges dropped beats)
    kept_k: list[int] = [0]
    kept_t: list[float] = [float(bt[0])]
    for i in range(1, bt.size):
        dt = float(bt[i] - kept_t[-1])
        if dt < 0.55 * t_init:
            continue  # spurious double-detection glitch
        step = max(1, int(round(dt / t_init)))
        kept_k.append(kept_k[-1] + step)
        kept_t.append(float(bt[i]))

    k_arr = np.asarray(kept_k, dtype=np.float64)
    t_arr = np.asarray(kept_t, dtype=np.float64)

    if k_arr.size < 3 or k_arr[-1] <= 0:
        return _TempoFit(
            avg_bpm=round(60.0 / t_init, 2),
            period_sec=t_init,
            anchor_sec=float(bt[0]),
            bpm_std=0.0,
            drift_pct=0.0,
            p90_abs_resid_sec=0.0,
            mad_resid_sec=0.0,
            max_chunk_drift_sec=0.0,
            is_fixed_bpm=False,
            is_variable_bpm=False,
            unwrapped_k=k_arr.astype(np.int64),
            kept_times=t_arr,
        )

    # Pass 1: OLS linear fit t = anchor + k * period
    period, anchor = np.polyfit(k_arr, t_arr, 1)
    resid = t_arr - (anchor + period * k_arr)

    # Pass 2: Outlier-resistant refit on inliers
    med_r = float(np.median(resid))
    mad_r = float(np.median(np.abs(resid - med_r)))
    inlier_thresh = max(0.035, 3.0 * 1.4826 * mad_r)
    inliers = np.abs(resid - med_r) <= inlier_thresh
    if int(np.sum(inliers)) >= max(4, int(0.5 * k_arr.size)):
        period, anchor = np.polyfit(k_arr[inliers], t_arr[inliers], 1)
        resid = t_arr - (anchor + period * k_arr)
        med_r = float(np.median(resid))
        mad_r = float(np.median(np.abs(resid - med_r)))

    # Re-center anchor so median residual is exactly 0
    anchor = float(anchor + med_r)
    resid = t_arr - (anchor + period * k_arr)
    abs_resid = np.abs(resid)
    p90_abs_resid = float(np.percentile(abs_resid, 90))
    mad_resid = float(np.median(abs_resid))

    # Check chunked median phase drift across the song (detects slow tempo drift or mid-track tempo shift)
    n_pts = resid.size
    chunk_size = min(16, max(4, n_pts // 8))
    chunk_meds: list[float] = []
    for start in range(0, n_pts, chunk_size):
        seg = resid[start : start + chunk_size]
        if seg.size >= 4:
            chunk_meds.append(abs(float(np.median(seg))))
    max_chunk_drift = max(chunk_meds) if chunk_meds else mad_resid

    # Measure local tempo over multi-beat windows (W=8 beats suppresses 20ms frame quantization by 8x
    # while staying sensitive to real tempo drift / rubato / live drummers!)
    win_beats = min(8, max(2, n_pts // 8))
    win_bpms: list[float] = []
    for i in range(n_pts - win_beats):
        dk = float(k_arr[i + win_beats] - k_arr[i])
        dt = float(t_arr[i + win_beats] - t_arr[i])
        if dk >= 1.0 and dt > 0.2:
            bpm_w = 60.0 * dk / dt
            if 40.0 <= bpm_w <= 240.0:
                win_bpms.append(bpm_w)

    avg_bpm_linear = float(60.0 / max(period, 1e-4))
    if len(win_bpms) >= 3:
        wb = np.asarray(win_bpms, dtype=np.float64)
        # Reject isolated window glitches (> 25% off linear tempo)
        valid_wb = wb[(wb >= avg_bpm_linear * 0.75) & (wb <= avg_bpm_linear * 1.25)]
        if valid_wb.size < 2:
            valid_wb = wb
        bpm_std = float(np.std(valid_wb))
        drift_pct = 0.0
        if valid_wb.size >= 6:
            c_len = max(2, valid_wb.size // 3)
            early = float(np.median(valid_wb[:c_len]))
            late = float(np.median(valid_wb[-c_len:]))
            drift_pct = abs(late - early) / max(avg_bpm_linear, 1.0) * 100.0
    else:
        valid_ibis = ibis[(ibis >= med_ibi * 0.65) & (ibis <= med_ibi * 1.35)]
        bpms_1 = 60.0 / (valid_ibis if valid_ibis.size >= 2 else plausible)
        bpm_std = float(np.std(bpms_1))
        drift_pct = 0.0

    is_fixed = bool(
        n_pts >= 8
        and p90_abs_resid <= (max_p90_resid_ms / 1000.0)
        and mad_resid <= (max_mad_resid_ms / 1000.0)
        and max_chunk_drift <= (max_chunk_drift_ms / 1000.0)
        and bpm_std < std_threshold
        and drift_pct < drift_pct_threshold
    )

    is_variable = bool(
        not is_fixed
        and (
            bpm_std >= std_threshold
            or drift_pct >= drift_pct_threshold
            or max_chunk_drift > (max_chunk_drift_ms / 1000.0) * 1.5
        )
    )

    return _TempoFit(
        avg_bpm=avg_bpm_linear,
        period_sec=float(period),
        anchor_sec=float(anchor),
        bpm_std=bpm_std,
        drift_pct=drift_pct,
        p90_abs_resid_sec=p90_abs_resid,
        mad_resid_sec=mad_resid,
        max_chunk_drift_sec=max_chunk_drift,
        is_fixed_bpm=is_fixed,
        is_variable_bpm=is_variable,
        unwrapped_k=k_arr.astype(np.int64),
        kept_times=t_arr,
    )


def _build_fixed_bpm_grid(
    anchor_sec: float,
    period_sec: float,
    first_detected_sec: float,
    last_detected_sec: float,
    duration_sec: float = 0.0,
) -> list[float]:
    """Generate a jitter-free constant-BPM beat timestamp sequence covering the track."""
    if period_sec <= 0.15:
        return []

    # Extrapolate backward to the start of the track if beats started after an intro pad/silence
    t_start = anchor_sec
    while t_start - period_sec >= 0.02:
        t_start -= period_sec
    if t_start < 0.0:
        while t_start < 0.0:
            t_start += period_sec

    # Cover through the last detected beat (and through track duration when known)
    end_limit = max(last_detected_sec + 0.01, duration_sec - 0.04 if duration_sec > 0.0 else 0.0)
    if duration_sec > 0.0:
        end_limit = min(end_limit, duration_sec - 0.01)
    if end_limit <= t_start:
        end_limit = max(first_detected_sec, last_detected_sec)

    n_beats = int(np.floor((end_limit - t_start) / period_sec)) + 1
    return [round(t_start + i * period_sec, 5) for i in range(max(1, n_beats))]


def _compute_drum_attack_envelopes(
    drums_audio: np.ndarray,
    sr: int,
    hop_ms: float = 1.0,
    win_ms: float = 4.0,
) -> tuple[np.ndarray, np.ndarray, np.ndarray, np.ndarray, float]:
    """Compute zero-phase short-time RMS and positive log-attack envelopes for kick (<200Hz) and broadband drums."""
    y = drums_audio.astype(np.float64, copy=False)
    if y.ndim > 1:
        y = np.mean(y, axis=0)

    hop = max(1, int(round(sr * hop_ms / 1000.0)))
    win = max(3, int(round(sr * win_ms / 1000.0)))
    kernel = np.ones(win, dtype=np.float64) / win

    # Zero-phase low-pass (< 200 Hz) isolates kick drum fundamental & avoids pre-clap flams
    nyq = 0.5 * sr
    cutoff = min(200.0, nyq * 0.8)
    if y.size > 32 and cutoff > 20.0:
        sos = scipy_signal.butter(4, cutoff, btype="low", fs=sr, output="sos")
        y_lp = scipy_signal.sosfiltfilt(sos, y)
    else:
        y_lp = y

    rms_bb = np.sqrt(np.maximum(0.0, np.convolve(y * y, kernel, mode="same")))[::hop]
    rms_lp = np.sqrt(np.maximum(0.0, np.convolve(y_lp * y_lp, kernel, mode="same")))[::hop]

    log_bb = np.log1p(rms_bb * 50.0)
    log_lp = np.log1p(rms_lp * 50.0)
    diff_bb = np.maximum(0.0, np.diff(log_bb, prepend=log_bb[0]))
    diff_lp = np.maximum(0.0, np.diff(log_lp, prepend=log_lp[0]))
    env_sr = float(sr / hop)
    return rms_lp, diff_lp, rms_bb, diff_bb, env_sr


def estimate_drum_phase_offset(
    beat_times: list[float],
    drums_audio: np.ndarray,
    sr: int,
    tolerance_ms: float = 25.0,
) -> float:
    """Estimate a single global phase offset (seconds) aligning a fixed-BPM grid to drum transient attacks.

    Phase-folds the zero-phase low-pass kick envelope (with broadband fallback) across all
    active drum beats so the entire fixed grid locks onto the exact start of the drum attack
    without adding any per-beat jitter.
    """
    if len(beat_times) < 4 or drums_audio.size < sr // 2:
        return 0.0

    rms_lp, diff_lp, rms_bb, diff_bb, env_sr = _compute_drum_attack_envelopes(
        drums_audio, sr=sr, hop_ms=1.0, win_ms=4.0
    )
    if rms_lp.size < 20:
        return 0.0

    half_bins = max(4, int(round((tolerance_ms / 1000.0) * env_sr)))
    # Include a small extra margin before -tolerance_ms so we can see the pre-attack floor
    margin = max(4, int(round(0.015 * env_sr)))
    span = half_bins + margin
    n_env = rms_lp.size

    lp_thresh = max(float(np.percentile(rms_lp, 75)) * 0.25, 0.015)
    bb_thresh = max(float(np.percentile(rms_bb, 75)) * 0.25, 0.015)

    fold_rms_lp = np.zeros(2 * span + 1, dtype=np.float64)
    fold_diff_lp = np.zeros(2 * span + 1, dtype=np.float64)
    fold_rms_bb = np.zeros(2 * span + 1, dtype=np.float64)
    fold_diff_bb = np.zeros(2 * span + 1, dtype=np.float64)
    lp_hits = 0
    bb_hits = 0

    for t in beat_times:
        c = int(round(t * env_sr))
        if c - span < 0 or c + span + 1 > n_env:
            continue
        seg_lp = rms_lp[c - span : c + span + 1]
        if float(np.max(seg_lp[margin : margin + 2 * half_bins + 1])) >= lp_thresh:
            fold_rms_lp += seg_lp
            fold_diff_lp += diff_lp[c - span : c + span + 1]
            lp_hits += 1

        seg_bb = rms_bb[c - span : c + span + 1]
        if float(np.max(seg_bb[margin : margin + 2 * half_bins + 1])) >= bb_thresh:
            fold_rms_bb += seg_bb
            fold_diff_bb += diff_bb[c - span : c + span + 1]
            bb_hits += 1

    # Prefer low-pass kick envelope when enough kicks are present; otherwise use broadband percussion
    if lp_hits >= max(4, int(0.15 * len(beat_times))):
        fold_rms, fold_diff = fold_rms_lp, fold_diff_lp
    elif bb_hits >= 4:
        fold_rms, fold_diff = fold_rms_bb, fold_diff_bb
    else:
        return 0.0

    search_diff = fold_diff[margin : margin + 2 * half_bins + 1]
    if float(np.max(search_diff)) <= 1e-9:
        return 0.0

    # Require a clear rhythmic peak (above uniform background) before shifting the grid
    if float(np.max(search_diff)) < float(np.mean(search_diff)) * 1.4:
        return 0.0

    peak_local = int(np.argmax(search_diff))
    peak_idx = margin + peak_local

    # Backtrack slightly from steepest attack slope to the exact attack knee (~15% rise above pre-floor)
    # so loops never clip the start of the kick transient.
    back_bins = max(2, int(round(0.010 * env_sr)))
    floor_start = max(0, peak_idx - back_bins - margin // 2)
    floor_val = float(np.min(fold_rms[floor_start : peak_idx + 1]))
    post_end = min(fold_rms.size, peak_idx + max(4, int(round(0.014 * env_sr))))
    peak_rms = float(np.max(fold_rms[peak_idx:post_end]))
    knee_thresh = floor_val + 0.15 * max(peak_rms - floor_val, 1e-9)

    knee_idx = peak_idx
    lo_back = max(margin, peak_idx - back_bins)
    for j in range(peak_idx, lo_back - 1, -1):
        if fold_rms[j] <= knee_thresh:
            knee_idx = min(peak_idx, j + 1)
            break

    offset_bins = knee_idx - span
    offset_sec = float(offset_bins / env_sr)
    tol_sec = tolerance_ms / 1000.0
    return float(np.clip(offset_sec, -tol_sec, tol_sec))


def refine_beats_with_drums(
    beat_times: list[float],
    drums_audio: np.ndarray,
    sr: int,
    tolerance_ms: float = 25.0,
) -> list[float]:
    """Snap variable-tempo beat timestamps within `±tolerance_ms` onto sharp zero-phase drum attacks."""
    if not beat_times or drums_audio.size < sr // 2:
        return list(beat_times)

    rms_lp, diff_lp, rms_bb, diff_bb, env_sr = _compute_drum_attack_envelopes(
        drums_audio, sr=sr, hop_ms=2.0, win_ms=5.0
    )
    if diff_lp.size < 8:
        return list(beat_times)

    # Blend kick-focused attack with broadband attack (weighted toward kick to avoid pre-clap jumps)
    lp_scale = float(np.percentile(diff_lp, 95)) + 1e-8
    bb_scale = float(np.percentile(diff_bb, 95)) + 1e-8
    attack_env = 0.65 * (diff_lp / lp_scale) + 0.35 * (diff_bb / bb_scale)

    tol_bins = max(2, int(round((tolerance_ms / 1000.0) * env_sr)))
    global_med = float(np.median(attack_env)) + 1e-6
    n_env = attack_env.size
    back_bins = max(1, int(round(0.006 * env_sr)))

    refined: list[float] = []
    for t in beat_times:
        c = int(round(t * env_sr))
        lo = max(0, c - tol_bins)
        hi = min(n_env, max(lo + 1, c + tol_bins + 1))
        local = attack_env[lo:hi]
        peak_offset = int(np.argmax(local))
        peak_val = float(local[peak_offset])
        local_mean = float(np.mean(local)) + 1e-6

        if peak_val >= max(global_med * 1.6, local_mean * 1.45):
            peak_idx = lo + peak_offset
            # Backtrack slightly to the attack onset knee so we don't snap past the kick transient
            lo_b = max(lo, peak_idx - back_bins)
            floor_v = float(np.min(rms_bb[lo_b : peak_idx + 1]))
            post_v = float(np.max(rms_bb[peak_idx : min(n_env, peak_idx + back_bins + 1)]))
            knee_v = floor_v + 0.15 * max(post_v - floor_v, 1e-9)
            snap_idx = peak_idx
            for j in range(peak_idx, lo_b - 1, -1):
                if rms_bb[j] <= knee_v:
                    snap_idx = min(peak_idx, j + 1)
                    break
            snapped_t = float(snap_idx / env_sr)
        else:
            snapped_t = float(t)

        # Keep strictly monotonic
        if refined and snapped_t <= refined[-1] + 0.05:
            snapped_t = max(float(t), refined[-1] + 0.05)
        refined.append(round(snapped_t, 5))

    return refined


def compute_tempo_stats(
    beat_times: list[float],
    std_threshold: float = 1.5,
    drift_pct_threshold: float = 2.5,
) -> tuple[float, float, bool]:
    """Return `(avg_bpm, bpm_std, is_variable_bpm)` from beat timestamps.

    Uses unwrapped linear regression for accurate tempo estimation (immune to frame
    quantization bias) and multi-beat windowed BPM variance + phase drift so fixed-BPM
    tracks with minor tracker quantization jitter are not falsely flagged as variable-BPM.
    """
    if len(beat_times) < 3:
        return 120.0, 0.0, False

    fit = _fit_constant_tempo_grid(
        beat_times=beat_times,
        std_threshold=std_threshold,
        drift_pct_threshold=drift_pct_threshold,
    )
    return round(fit.avg_bpm, 2), round(fit.bpm_std, 3), fit.is_variable_bpm


# ---------------------------------------------------------------------------
# Fluid Dynamic Beatgrid Decoding, Piecewise Tempo Locking & Gap Bridging
# ---------------------------------------------------------------------------


def _drums_envelope_at_fps(
    drums_audio: np.ndarray,
    drums_sr: int,
    n_frames: int,
    fps: float,
) -> np.ndarray:
    """Compute a normalized [0, 1] zero-phase drum attack envelope aligned to `n_frames` at `fps`."""
    if n_frames <= 0 or drums_audio.size < drums_sr // 2:
        return np.zeros(n_frames, dtype=np.float64)
    _, diff_lp, _, diff_bb, env_sr = _compute_drum_attack_envelopes(
        drums_audio, sr=drums_sr, hop_ms=4.0, win_ms=8.0
    )
    if diff_lp.size < 4:
        return np.zeros(n_frames, dtype=np.float64)
    lp_scale = float(np.percentile(diff_lp, 95)) + 1e-8
    bb_scale = float(np.percentile(diff_bb, 95)) + 1e-8
    comb = np.clip(0.65 * (diff_lp / lp_scale) + 0.35 * (diff_bb / bb_scale), 0.0, 2.0) / 2.0
    src_times = np.arange(comb.size, dtype=np.float64) / env_sr
    dst_times = np.arange(n_frames, dtype=np.float64) / fps
    return np.interp(dst_times, src_times, comb, left=0.0, right=0.0)


def _estimate_local_period_curve(
    obs: np.ndarray,
    fps: float,
    min_bpm: float = 55.0,
    max_bpm: float = 210.0,
    win_sec: float = 6.0,
    hop_sec: float = 1.0,
) -> np.ndarray:
    """Estimate a smoothly varying local beat period (in frames) via sliding autocorrelation + DJ octave prior."""
    n = obs.size
    min_lag = max(4, int(round(fps * 60.0 / max_bpm)))
    max_lag = max(min_lag + 2, int(round(fps * 60.0 / min_bpm)))
    default_period = fps * 60.0 / 120.0

    if n < max_lag * 2:
        return np.full(n, default_period, dtype=np.float64)

    lags = np.arange(min_lag, max_lag + 1, dtype=np.float64)
    bpms = 60.0 * fps / lags
    # Gentle log-Gaussian DJ tempo prior centered at 120 BPM (prefers 75..165 BPM on octave ties)
    prior = np.exp(-0.5 * (np.log2(bpms / 120.0) / 0.72) ** 2)

    win = min(n, max(max_lag * 3, int(round(win_sec * fps))))
    hop = max(1, int(round(hop_sec * fps)))
    starts = list(range(0, max(1, n - win + 1), hop))
    if starts[-1] + win < n:
        starts.append(max(0, n - win))

    centers: list[float] = []
    periods: list[float] = []
    energies: list[float] = []

    for s in starts:
        seg = obs[s : s + win]
        e = float(np.mean(seg))
        energies.append(e)
        centers.append(s + 0.5 * seg.size)
        if e < 1e-4 or seg.size <= max_lag + 1:
            periods.append(np.nan)
            continue

        seg_c = seg - float(np.mean(seg))
        # Fast FFT-based autocorrelation over this window
        fft_len = 1 << (seg_c.size * 2 - 1).bit_length()
        spec = np.fft.rfft(seg_c, n=fft_len)
        acf_full = np.fft.irfft(spec * np.conj(spec), n=fft_len)[: max_lag + 1]
        norm = np.arange(seg_c.size, seg_c.size - max_lag - 1, -1, dtype=np.float64)
        acf = acf_full[min_lag : max_lag + 1] / np.maximum(norm[min_lag : max_lag + 1], 1.0)
        scored = np.maximum(0.0, acf) * prior
        if float(np.max(scored)) <= 1e-9:
            periods.append(np.nan)
            continue

        best_k = int(np.argmax(scored))
        best_lag = float(lags[best_k])
        # Parabolic sub-frame lag refinement for exact period accuracy
        if 0 < best_k < scored.size - 1:
            y0, y1, y2 = float(scored[best_k - 1]), float(scored[best_k]), float(scored[best_k + 1])
            denom = y0 - 2.0 * y1 + y2
            if abs(denom) > 1e-12:
                delta = float(np.clip(0.5 * (y0 - y2) / denom, -0.5, 0.5))
                best_lag += delta
        periods.append(best_lag)

    p_arr = np.asarray(periods, dtype=np.float64)
    e_arr = np.asarray(energies, dtype=np.float64)
    c_arr = np.asarray(centers, dtype=np.float64)

    # Mask quiet/beatless breakdown windows so they inherit tempo cleanly from active neighbors
    pos_e = e_arr[e_arr > 1e-4]
    if pos_e.size > 0:
        quiet_thresh = float(np.median(pos_e)) * 0.12
        p_arr[e_arr < quiet_thresh] = np.nan

    valid = np.isfinite(p_arr)
    if not np.any(valid):
        return np.full(n, default_period, dtype=np.float64)

    # Interpolate across NaN breakdown windows
    p_filled = np.interp(c_arr, c_arr[valid], p_arr[valid])
    # Suppress single-window octave glitches via 3-window median filter
    if p_filled.size >= 3:
        p_filled = scipy_signal.medfilt(p_filled, kernel_size=3)

    frame_idx = np.arange(n, dtype=np.float64)
    return np.interp(frame_idx, c_arr, p_filled)


def decode_dynamic_beats_from_activations(
    beat_probs: np.ndarray,
    fps: float = 50.0,
    drums_audio: np.ndarray | None = None,
    drums_sr: int = 22050,
    min_bpm: float = 55.0,
    max_bpm: float = 210.0,
    tightness: float = 6.5,
) -> list[float]:
    """Decode a dynamic beat sequence from framewise neural beat probabilities via adaptive Viterbi DP.

    Unlike raw local-peak picking:
    - Adapts seamlessly to tempo ramps, live drummers, and multi-BPM transition tracks.
    - Bridges quiet / beatless breakdowns smoothly without dropping beats.
    - Rejects spurious sub-beat double-triggers.
    - Refines beat timestamps to sub-frame precision via parabolic peak interpolation.
    """
    probs = np.asarray(beat_probs, dtype=np.float64).ravel()
    n = probs.size
    min_lag = max(4, int(round(fps * 60.0 / max_bpm)))
    max_lag = max(min_lag + 2, int(round(fps * 60.0 / min_bpm)))
    if n < min_lag * 3 or float(np.max(probs)) <= 0.05:
        return []

    obs = np.clip(probs, 0.0, 1.0)
    if drums_audio is not None and drums_audio.size >= drums_sr // 2:
        try:
            drum_env = _drums_envelope_at_fps(drums_audio, drums_sr, n, fps)
            obs = np.clip(0.85 * obs + 0.15 * drum_env, 0.0, 1.0)
        except Exception:
            pass

    local_period = _estimate_local_period_curve(
        obs=obs,
        fps=fps,
        min_bpm=min_bpm,
        max_bpm=max_bpm,
    )

    max_search = max(max_lag * 2 + 2, int(round(float(np.max(local_period)) * 1.95)) + 2)
    log_steps = np.log(np.arange(1, max_search + 1, dtype=np.float64))

    dp = np.copy(obs)
    backptr = np.full(n, -1, dtype=np.int32)

    for t in range(min_lag, n):
        p = float(np.clip(local_period[t], min_lag, max_lag))
        d_min = max(min_lag, int(round(0.55 * p)))
        d_max = min(t, max_search, int(round(1.90 * p)))
        if d_max < d_min:
            continue
        log_p = math.log(p)
        penalties = tightness * (log_steps[d_min - 1 : d_max] - log_p) ** 2
        prev_slice = dp[t - d_max : t - d_min + 1][::-1]
        cand = prev_slice - penalties
        best_off = int(np.argmax(cand))
        best_prev_score = float(cand[best_off])
        if best_prev_score > 0.0:
            dp[t] = float(obs[t]) + best_prev_score
            backptr[t] = t - (d_min + best_off)

    # Terminate inside the active end of the track so trailing silence doesn't distort backtracking
    active_frames = np.flatnonzero(obs >= 0.15)
    if active_frames.size == 0:
        return []
    last_active = int(active_frames[-1])
    p_end = float(np.clip(local_period[last_active], min_lag, max_lag))
    tail_end = min(n, last_active + int(round(0.75 * p_end)) + 1)
    tail_start = max(0, tail_end - int(round(1.6 * p_end)))
    cur = tail_start + int(np.argmax(dp[tail_start:tail_end]))

    frames: list[int] = []
    while cur >= 0:
        frames.append(cur)
        cur = int(backptr[cur])
    frames.reverse()

    # Trim leading silent frames before the first real beat activation
    first_active = int(active_frames[0])
    min_lead = max(0, first_active - int(round(float(local_period[first_active]) * 1.1)))
    frames = [f for f in frames if f >= min_lead]
    if not frames:
        return []

    # Parabolic sub-frame peak refinement on local peaks of `obs`
    beat_times: list[float] = []
    for f in frames:
        t_frame = float(f)
        if 0 < f < n - 1 and obs[f] >= 0.15 and obs[f] >= obs[f - 1] and obs[f] >= obs[f + 1]:
            y0, y1, y2 = float(obs[f - 1]), float(obs[f]), float(obs[f + 1])
            denom = y0 - 2.0 * y1 + y2
            if abs(denom) > 1e-12:
                delta = float(np.clip(0.5 * (y0 - y2) / denom, -0.5, 0.5))
                t_frame += delta
        t_sec = max(0.0, t_frame / fps)
        if beat_times and t_sec <= beat_times[-1] + 0.05:
            continue
        beat_times.append(round(t_sec, 5))

    return beat_times


def _clean_and_bridge_variable_beats(beat_times: list[float]) -> list[float]:
    """Remove sub-beat glitches and interpolate dropped beats using a rolling LOCAL median IBI.

    Safe on multi-BPM / transition tracks because each beat is compared against its immediate
    neighborhood (`±6` beats) rather than a single global track tempo.
    """
    bt = np.asarray([float(t) for t in beat_times if np.isfinite(t) and t >= 0.0], dtype=np.float64)
    if bt.size < 3:
        return [round(float(t), 5) for t in bt]
    bt.sort()

    # Pass 1: Deduplicate sub-beat double detections relative to local neighborhood tempo
    raw_ibis = np.diff(bt)
    plausible = raw_ibis[(raw_ibis >= 0.22) & (raw_ibis <= 1.5)]
    global_fallback = float(np.median(plausible)) if plausible.size else 0.5

    def _local_med(ibis_arr: np.ndarray, idx: int) -> float:
        lo = max(0, idx - 6)
        hi = min(ibis_arr.size, idx + 7)
        win = ibis_arr[lo:hi]
        valid = win[(win >= 0.22) & (win <= 1.5)]
        return float(np.median(valid)) if valid.size >= 2 else global_fallback

    cleaned: list[float] = [float(bt[0])]
    for i in range(1, bt.size):
        dt = float(bt[i] - cleaned[-1])
        loc = _local_med(raw_ibis, i - 1)
        if dt < 0.52 * loc:
            continue
        cleaned.append(float(bt[i]))

    if len(cleaned) < 3:
        return [round(t, 5) for t in cleaned]

    # Pass 2: Bridge dropped beats across quiet breakdowns using local tempo interpolation
    c_arr = np.asarray(cleaned, dtype=np.float64)
    c_ibis = np.diff(c_arr)
    bridged: list[float] = [float(c_arr[0])]
    for i in range(c_ibis.size):
        dt = float(c_ibis[i])
        loc = _local_med(c_ibis, i)
        if 1.65 * loc < dt <= 16.0 * loc:
            n_steps = max(2, int(round(dt / loc)))
            step_t = dt / n_steps
            for s in range(1, n_steps):
                bridged.append(float(c_arr[i] + s * step_t))
        bridged.append(float(c_arr[i + 1]))

    return [round(t, 5) for t in bridged]


def segment_piecewise_tempo_grid(
    beat_times: list[float],
    drums_audio: np.ndarray | None = None,
    drums_sr: int = 22050,
    drum_snap_tolerance_ms: float = 25.0,
    min_segment_beats: int = 12,
    max_segments: int = 6,
) -> list[float] | None:
    """Detect steady-tempo segments in multi-BPM / transition tracks (e.g. 96 -> 128 BPM) and
    regularize each segment onto a jitter-free straight grid with per-segment drum phase lock.

    Returns the stitched beat list when piecewise-constant locking significantly outperforms a
    single straight line and every segment is internally steady; returns `None` for live/rubato
    tracks with continuous tempo drift.
    """
    bt = np.asarray(beat_times, dtype=np.float64)
    n = bt.size
    if n < min_segment_beats * 2:
        return None

    ibis = np.diff(bt)
    half_w = min(8, max(4, min_segment_beats // 2))
    if ibis.size < half_w * 2 + 2:
        return None

    # Sliding-window relative tempo jump detector
    rel_change = np.zeros(ibis.size, dtype=np.float64)
    for i in range(half_w, ibis.size - half_w):
        left = ibis[i - half_w : i]
        right = ibis[i : i + half_w]
        med_l = float(np.median(left))
        med_r = float(np.median(right))
        if med_l > 0.15 and med_r > 0.15:
            rel_change[i] = abs(med_r - med_l) / min(med_l, med_r)

    # Pick well-separated local peaks exceeding 3.5% tempo change
    candidates: list[int] = []
    order = np.argsort(rel_change)[::-1]
    for idx in order:
        val = float(rel_change[idx])
        if val < 0.035:
            break
        split_beat = int(idx) + 1
        if split_beat < min_segment_beats or (n - split_beat) < min_segment_beats:
            continue
        if all(abs(split_beat - prev) >= min_segment_beats for prev in candidates):
            candidates.append(split_beat)
            if len(candidates) >= max_segments - 1:
                break

    if not candidates:
        return None
    candidates.sort()

    def _seg_linear_sse(seg_t: np.ndarray) -> tuple[float, float, float]:
        k = np.arange(seg_t.size, dtype=np.float64)
        period, anchor = np.polyfit(k, seg_t, 1)
        resid = seg_t - (anchor + period * k)
        return float(np.sum(resid * resid)), float(period), float(anchor)

    # Refine each split boundary locally (±6 beats) to minimize combined piecewise linear SSE
    bounds = [0] + candidates + [n]
    for s_idx in range(1, len(bounds) - 1):
        left_start = bounds[s_idx - 1]
        right_end = bounds[s_idx + 1]
        center = bounds[s_idx]
        lo = max(left_start + min_segment_beats, center - 6)
        hi = min(right_end - min_segment_beats, center + 6)
        best_c = center
        best_sse = float("inf")
        for c in range(lo, hi + 1):
            sse_l, _, _ = _seg_linear_sse(bt[left_start:c])
            sse_r, _, _ = _seg_linear_sse(bt[c:right_end])
            tot = sse_l + sse_r
            if tot < best_sse:
                best_sse = tot
                best_c = c
        bounds[s_idx] = best_c

    # Verify global SSE reduction & per-segment steady-BPM quality
    global_sse, _, _ = _seg_linear_sse(bt)
    seg_fits: list[tuple[int, int, _TempoFit]] = []
    piecewise_sse = 0.0
    for a, b in zip(bounds[:-1], bounds[1:]):
        seg_t = bt[a:b]
        if seg_t.size < 8:
            return None
        sse_s, _, _ = _seg_linear_sse(seg_t)
        piecewise_sse += sse_s
        fit_s = _fit_constant_tempo_grid(
            beat_times=seg_t.tolist(),
            std_threshold=1.8,
            drift_pct_threshold=2.8,
            max_p90_resid_ms=35.0,
            max_mad_resid_ms=18.0,
            max_chunk_drift_ms=30.0,
        )
        if not fit_s.is_fixed_bpm:
            return None
        seg_fits.append((a, b, fit_s))

    if global_sse > 1e-6 and (piecewise_sse / global_sse) > 0.45:
        return None

    # Ensure adjacent segments actually differ meaningfully in tempo (>= 2.2%)
    has_real_step = any(
        abs(f2.avg_bpm - f1.avg_bpm) / max(min(f1.avg_bpm, f2.avg_bpm), 1.0) >= 0.022
        for (_, _, f1), (_, _, f2) in zip(seg_fits[:-1], seg_fits[1:])
    )
    if not has_real_step:
        return None

    # Build jitter-free straight grid per segment + per-segment kick-transient phase lock
    stitched: list[float] = []
    for seg_idx, (a, b, fit_s) in enumerate(seg_fits):
        seg_t = bt[a:b]
        t_first = float(seg_t[0])
        t_last = float(seg_t[-1])
        # Build straight grid anchored to fit_s.anchor_sec covering [t_first, t_last]
        k0 = int(round((t_first - fit_s.anchor_sec) / fit_s.period_sec))
        k1 = int(round((t_last - fit_s.anchor_sec) / fit_s.period_sec))
        seg_grid = [
            round(fit_s.anchor_sec + k * fit_s.period_sec, 5)
            for k in range(k0, k1 + 1)
            if fit_s.anchor_sec + k * fit_s.period_sec >= 0.0
        ]
        if not seg_grid:
            continue

        if drums_audio is not None and drums_audio.size >= drums_sr // 2:
            try:
                seg_shift = estimate_drum_phase_offset(
                    beat_times=seg_grid,
                    drums_audio=drums_audio,
                    sr=drums_sr,
                    tolerance_ms=drum_snap_tolerance_ms,
                )
                if abs(seg_shift) > 1e-4:
                    seg_grid = [round(t + seg_shift, 5) for t in seg_grid if t + seg_shift >= 0.0]
            except Exception:
                pass

        if not seg_grid:
            continue

        # Stitch seamlessly onto previous segment with strictly monotonic beat spacing
        if stitched:
            prev_period = seg_fits[seg_idx - 1][2].period_sec
            min_gap = 0.55 * min(prev_period, fit_s.period_sec)
            while seg_grid and seg_grid[0] <= stitched[-1] + min_gap:
                seg_grid.pop(0)
        stitched.extend(seg_grid)

    return stitched if len(stitched) >= 8 else None


def regularize_fluid_beatgrid(
    beat_times: list[float],
    drums_audio: np.ndarray | None = None,
    drums_sr: int = 22050,
    duration_sec: float = 0.0,
    config: BeatGridConfig | None = None,
) -> tuple[list[float], float, float, bool, float]:
    """Fluid Beatgrid regularizer handling fixed-BPM, multi-BPM piecewise, and live elastic tracks.

    Returns `(final_beats, avg_bpm, bpm_std, is_variable_bpm, global_phase_shift_sec)`.
    """
    cfg = config or BeatGridConfig()
    if len(beat_times) < 3:
        return [round(float(t), 5) for t in beat_times], 120.0, 0.0, False, 0.0

    fit = _fit_constant_tempo_grid(
        beat_times=beat_times,
        std_threshold=cfg.variable_bpm_std_threshold,
        drift_pct_threshold=cfg.variable_bpm_drift_pct,
        max_p90_resid_ms=cfg.fixed_bpm_max_p90_residual_ms,
        max_mad_resid_ms=cfg.fixed_bpm_max_mad_residual_ms,
        max_chunk_drift_ms=cfg.fixed_bpm_max_chunk_drift_ms,
    )

    # Path 1: Strict constant-BPM studio track -> single jitter-free straight grid + drum phase lock
    if cfg.regularize_fixed_bpm and fit.is_fixed_bpm:
        grid_beats = _build_fixed_bpm_grid(
            anchor_sec=fit.anchor_sec,
            period_sec=fit.period_sec,
            first_detected_sec=beat_times[0],
            last_detected_sec=beat_times[-1],
            duration_sec=duration_sec,
        )
        phase_shift_sec = 0.0
        if drums_audio is not None and drums_audio.size >= drums_sr // 2:
            try:
                phase_shift_sec = estimate_drum_phase_offset(
                    beat_times=grid_beats,
                    drums_audio=drums_audio,
                    sr=drums_sr,
                    tolerance_ms=cfg.drum_snap_tolerance_ms,
                )
                if abs(phase_shift_sec) > 1e-4:
                    shifted = [round(t + phase_shift_sec, 5) for t in grid_beats]
                    while shifted and shifted[0] < 0.0:
                        shifted.pop(0)
                    if shifted:
                        grid_beats = shifted
            except Exception as exc:
                logger.warning("Global drum phase alignment skipped: %s", exc)
                phase_shift_sec = 0.0
        return grid_beats, round(fit.avg_bpm, 2), 0.0, False, phase_shift_sec

    # Clean sub-beat glitches & bridge quiet breakdown gaps using local rolling tempo
    cleaned_beats = _clean_and_bridge_variable_beats(beat_times)

    # Path 2: Multi-BPM / transition track -> piecewise-constant straight segments + per-segment lock
    if cfg.regularize_fixed_bpm:
        piecewise = segment_piecewise_tempo_grid(
            beat_times=cleaned_beats,
            drums_audio=drums_audio,
            drums_sr=drums_sr,
            drum_snap_tolerance_ms=cfg.drum_snap_tolerance_ms,
        )
        if piecewise is not None:
            avg_bpm, bpm_std, _ = compute_tempo_stats(
                beat_times=piecewise,
                std_threshold=cfg.variable_bpm_std_threshold,
                drift_pct_threshold=cfg.variable_bpm_drift_pct,
            )
            return piecewise, avg_bpm, bpm_std, True, 0.0

    # Path 3: Live / drifting / rubato track -> mild frame-jitter smoothing + sharp drum attack snap
    elastic = list(cleaned_beats)
    if len(elastic) >= 5:
        arr = np.asarray(elastic, dtype=np.float64)
        smoothed = np.copy(arr)
        # Mild 3-point residual smoothing (capped at ±10ms) removes 20ms frame jitter while preserving tempo curves
        for i in range(1, arr.size - 1):
            mid = 0.5 * (arr[i - 1] + arr[i + 1])
            delta = float(np.clip(0.35 * (mid - arr[i]), -0.010, 0.010))
            smoothed[i] = arr[i] + delta
        elastic = [round(float(t), 5) for t in smoothed]

    if drums_audio is not None and drums_audio.size >= drums_sr // 2:
        try:
            elastic = refine_beats_with_drums(
                beat_times=elastic,
                drums_audio=drums_audio,
                sr=drums_sr,
                tolerance_ms=cfg.drum_snap_tolerance_ms,
            )
        except Exception as exc:
            logger.warning("Drum transient refinement skipped: %s", exc)

    avg_bpm, bpm_std, is_variable = compute_tempo_stats(
        beat_times=elastic,
        std_threshold=cfg.variable_bpm_std_threshold,
        drift_pct_threshold=cfg.variable_bpm_drift_pct,
    )
    return elastic, avg_bpm, bpm_std, is_variable, 0.0
