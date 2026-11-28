"""Integrated loudness (ITU-R BS.1770 LUFS) measurement & DJ auto-gain helpers."""

from __future__ import annotations

import logging
import math
from pathlib import Path

import numpy as np
import soundfile as sf

logger = logging.getLogger(__name__)

# Standard DJ Remix Deck loudness target (loud enough for club/headphone mixing
# while leaving clean headroom for summing multiple decks + stems).
TARGET_INTEGRATED_LUFS = -10.0
MIN_AUTO_GAIN_DB = -12.0
MAX_AUTO_GAIN_DB = 12.0


def measure_integrated_lufs(
    audio: np.ndarray,
    sr: int,
) -> float | None:
    """Measure ITU-R BS.1770 integrated loudness (LUFS) on mono or stereo float audio.

    Falls back to an RMS-calibrated estimate for very short clips (< 0.45 s) where
    ITU-R BS.1770 gating blocks are too short to return a finite value.
    Returns `None` for silent/empty audio.
    """
    if audio.size == 0 or sr <= 0:
        return None

    arr = np.asarray(audio, dtype=np.float64)
    if arr.ndim == 2 and arr.shape[0] < arr.shape[1] and arr.shape[0] <= 2:
        # Handle (channels, frames) layout -> (frames, channels)
        arr = arr.T

    if not np.isfinite(arr).all():
        arr = np.nan_to_num(arr, nan=0.0, posinf=0.0, neginf=0.0)

    rms = float(np.sqrt(np.mean(np.square(arr))))
    if rms < 1e-6:
        return None

    duration_sec = arr.shape[0] / float(sr)
    if duration_sec >= 0.45:
        try:
            import pyloudnorm as pyln

            meter = pyln.Meter(int(sr))
            lufs = float(meter.integrated_loudness(arr))
            if math.isfinite(lufs) and -70.0 <= lufs <= 6.0:
                return round(lufs, 2)
        except Exception as exc:
            logger.debug("pyloudnorm failed (%s); falling back to RMS loudness estimate", exc)

    # Fallback for short clips or if pyloudnorm couldn't gate a valid block
    rms_db = 20.0 * math.log10(max(rms, 1e-9))
    # Approximate LKFS calibration (-0.691 dB for full-scale sine -> RMS)
    est = rms_db - 0.691
    if math.isfinite(est) and -70.0 <= est <= 6.0:
        return round(est, 2)
    return None


def measure_file_integrated_lufs(audio_path: Path) -> float | None:
    """Read an audio file and measure its integrated LUFS loudness."""
    try:
        data, sr = sf.read(str(audio_path), dtype="float32", always_2d=True)
        return measure_integrated_lufs(data, int(sr))
    except Exception as exc:
        logger.warning("Could not measure integrated LUFS for %s: %s", audio_path, exc)
        return None


def lufs_to_auto_gain_db(
    integrated_lufs: float | None,
    target_lufs: float = TARGET_INTEGRATED_LUFS,
    min_db: float = MIN_AUTO_GAIN_DB,
    max_db: float = MAX_AUTO_GAIN_DB,
) -> float:
    """Compute clamped gain adjustment (dB) to normalize `integrated_lufs` to `target_lufs`."""
    if integrated_lufs is None or not math.isfinite(integrated_lufs):
        return 0.0
    if integrated_lufs <= -60.0 or integrated_lufs > 6.0:
        return 0.0
    delta = target_lufs - integrated_lufs
    return float(max(min_db, min(max_db, delta)))


def lufs_to_auto_gain_linear(
    integrated_lufs: float | None,
    target_lufs: float = TARGET_INTEGRATED_LUFS,
) -> float:
    """Convert integrated LUFS into a linear playback gain multiplier."""
    db = lufs_to_auto_gain_db(integrated_lufs, target_lufs=target_lufs)
    return float(10.0 ** (db / 20.0))
