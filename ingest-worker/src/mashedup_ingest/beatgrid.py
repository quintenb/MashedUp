"""Beat & downbeat tracking (`beat-this`) with fixed-BPM grid locking, metrical downbeat decoding, and drum-transient alignment."""

from __future__ import annotations

from dataclasses import dataclass
import logging
from pathlib import Path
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
    """Compute a beatgrid using `beat-this` (with librosa fallback).

    - Detects whether the track has a constant (fixed) BPM vs genuinely variable/live tempo
      using unwrapped robust linear regression and multi-beat windowed tempo stability.
    - For fixed-BPM tracks, regularizes onto a jitter-free constant-BPM grid and locks its
      global phase onto the isolated drum kick/transient attack (zero per-beat wobble).
    - For variable-BPM tracks, preserves dynamic per-beat timestamps with sharp zero-phase
      drum transient refinement.
    - Decodes metrically consistent bar downbeats (4/4 or 3/4) from continuous framewise
      `beat-this` downbeat probabilities, preventing raw peak-picking from emitting
      spurious 2-beat half-bars in choruses or breakdowns.
    """
    cfg = config or BeatGridConfig()
    beat_times: list[float] = []
    raw_downbeat_times: list[float] = []
    downbeat_probs: np.ndarray | None = None
    prob_fps: float = 50.0
    duration_sec: float = _probe_audio_duration(audio_path)
    backend = "beat-this"

    if cfg.use_beat_this:
        try:
            (
                beat_times,
                raw_downbeat_times,
                downbeat_probs,
                prob_fps,
                bt_dur,
            ) = _run_beat_this_frames(audio_path)
            if bt_dur > 0.0:
                duration_sec = bt_dur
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

    # 1. Analyze tempo linearity on the raw tracker beats BEFORE any per-beat drum snapping
    fit = _fit_constant_tempo_grid(
        beat_times=beat_times,
        std_threshold=cfg.variable_bpm_std_threshold,
        drift_pct_threshold=cfg.variable_bpm_drift_pct,
        max_p90_resid_ms=cfg.fixed_bpm_max_p90_residual_ms,
        max_mad_resid_ms=cfg.fixed_bpm_max_mad_residual_ms,
        max_chunk_drift_ms=cfg.fixed_bpm_max_chunk_drift_ms,
    )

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

    # 2. Regularize fixed-BPM tracks onto an exact constant-BPM grid, or refine variable tracks
    phase_shift_sec = 0.0
    if cfg.regularize_fixed_bpm and fit.is_fixed_bpm:
        grid_beats = _build_fixed_bpm_grid(
            anchor_sec=fit.anchor_sec,
            period_sec=fit.period_sec,
            first_detected_sec=beat_times[0],
            last_detected_sec=beat_times[-1],
            duration_sec=duration_sec,
        )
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
                    # Drop any negative leading beat if shifting earlier crossed 0.0
                    while shifted and shifted[0] < 0.0:
                        shifted.pop(0)
                    if shifted:
                        grid_beats = shifted
            except Exception as exc:
                logger.warning("Global drum phase alignment skipped: %s", exc)
                phase_shift_sec = 0.0

        beat_times = grid_beats
        avg_bpm = round(fit.avg_bpm, 2)
        bpm_std = 0.0
        is_variable = False
    else:
        if fit.kept_times.size >= 3:
            beat_times = [round(float(t), 5) for t in fit.kept_times]
        if drums_audio is not None and drums_audio.size >= drums_sr // 2:
            try:
                beat_times = refine_beats_with_drums(
                    beat_times=beat_times,
                    drums_audio=drums_audio,
                    sr=drums_sr,
                    tolerance_ms=cfg.drum_snap_tolerance_ms,
                )
            except Exception as exc:
                logger.warning("Drum transient refinement skipped: %s", exc)

        avg_bpm, bpm_std, is_variable = compute_tempo_stats(
            beat_times=beat_times,
            std_threshold=cfg.variable_bpm_std_threshold,
            drift_pct_threshold=cfg.variable_bpm_drift_pct,
        )

    # 3. Decode metrically consistent downbeats (4/4 or 3/4) on the finalized beatgrid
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
    beat_times, raw_db_times, db_probs, fps, _ = _run_beat_this_frames(audio_path)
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
) -> tuple[list[float], list[float], np.ndarray | None, float, float]:
    """Run `beat-this` framewise inference so we retain full downbeat activation probabilities."""
    import torch
    from beat_this.model.postprocessor import Postprocessor
    from beat_this.preprocessing import load_audio as bt_load_audio

    fps = 50.0
    preferred_device = "mps" if torch.backends.mps.is_available() else "cpu"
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
                frame_model = _get_beat_this_model(checkpoint_path="final0", device="cpu")
                beat_logits, downbeat_logits = frame_model(signal, sr)
            else:
                raise

    post = Postprocessor(type="minimal", fps=int(fps))
    beats, downbeats = post(beat_logits, downbeat_logits)

    beat_times = sorted(float(t) for t in np.asarray(beats, dtype=np.float64).ravel() if t >= 0.0)
    downbeat_times = sorted(float(t) for t in np.asarray(downbeats, dtype=np.float64).ravel() if t >= 0.0)
    db_probs = torch.sigmoid(downbeat_logits).detach().cpu().numpy().astype(np.float64, copy=False).ravel()
    return beat_times, downbeat_times, db_probs, fps, duration_sec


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
) -> list[int]:
    """Decode metrically consistent downbeat indices (4/4 or 3/4) from per-beat probabilities.

    Raw peak-picking on neural downbeat activations frequently fires on both Beat 1 and
    Beat 3 in dance/pop choruses & breakdowns, creating alternating 2-beat "bars".
    Locking to the globally dominant meter and bar phase guarantees consistent bar lengths
    for structure detection, loop extraction, and audio warping.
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

    indices = list(range(best_phase, num_beats, best_meter))
    return indices or [0]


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
