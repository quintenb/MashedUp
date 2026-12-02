"""Apple Silicon native MLX stem separation (`demucs-mlx`: `htdemucs` & `htdemucs_ft`).

Provides near-real-time 3-stem separation on Apple Silicon unified GPU memory:
- `local_mlx_fast` (`htdemucs`, `shifts=0`): ~48× real-time (~3s for a 3-min track, <0.3s per 8-bar loop)
- `local_mlx_ft` (`htdemucs_ft`, 4-model ensemble, `shifts=0`): ~12× real-time (~13s for a 3-min track)

HTDemucs stems (`drums`, `bass + other` -> `instrumental`, `vocals`) are summed in memory
and written atomically as 44.1 kHz stereo 24-bit FLACs in `stems_cache/<track_id>/` with
shared peak limiting so relative stem loudness stays faithful to the source mix.
"""

from __future__ import annotations

import gc
import logging
import os
import shutil
import tempfile
import threading
import uuid
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

import numpy as np
import soundfile as sf

from mashedup_ingest.audio_io import ensure_soundfile_readable
from mashedup_ingest.config import (
    DEFAULT_MLX_FAST_MODEL,
    DEFAULT_MLX_FT_MODEL,
    StemConfig,
)
from mashedup_ingest.models import StemPaths
from mashedup_ingest.stems import get_cached_stem_paths

logger = logging.getLogger(__name__)

_MLX_SEP_LOCK = threading.Lock()
_MLX_SEP_CACHE: dict[tuple[str, int, float], Any] = {}
_MLX_LIMITS_CONFIGURED = False

# Cap MLX's Metal allocator free-list cache so back-to-back tracks of different lengths
# cannot hoard 10+ GB of inactive GPU buffers in a persistent worker process.
DEFAULT_MLX_CACHE_LIMIT_MB = 256


def _configure_mlx_memory_limits() -> None:
    """Cap Apple Silicon MLX Metal buffer cache to a bounded size (default 256 MB)."""
    global _MLX_LIMITS_CONFIGURED
    if _MLX_LIMITS_CONFIGURED:
        return
    try:
        import mlx.core as mx

        raw_mb = os.environ.get("MASHEDUP_MLX_CACHE_LIMIT_MB", "").strip()
        try:
            limit_mb = max(0, int(raw_mb)) if raw_mb else DEFAULT_MLX_CACHE_LIMIT_MB
        except ValueError:
            limit_mb = DEFAULT_MLX_CACHE_LIMIT_MB
        limit_bytes = limit_mb * 1024 * 1024
        if hasattr(mx, "set_cache_limit"):
            mx.set_cache_limit(limit_bytes)
        elif hasattr(mx, "metal") and hasattr(mx.metal, "set_cache_limit"):
            mx.metal.set_cache_limit(limit_bytes)
        _MLX_LIMITS_CONFIGURED = True
    except Exception:
        pass


def release_mlx_cache() -> None:
    """Reclaim inactive MLX Metal cache buffers without unloading warm models."""
    try:
        import sys

        mx = sys.modules.get("mlx.core")
        if mx is None:
            return
        if hasattr(mx, "clear_cache"):
            mx.clear_cache()
        elif hasattr(mx, "metal") and hasattr(mx.metal, "clear_cache"):
            mx.metal.clear_cache()
    except Exception:
        pass


def unload_mlx_stem_models() -> None:
    """Release cached `demucs-mlx` separators and reclaim Apple Silicon MLX GPU cache."""
    with _MLX_SEP_LOCK:
        _MLX_SEP_CACHE.clear()
    gc.collect()
    release_mlx_cache()


def resolve_mlx_model_name(backend: str) -> str:
    """Map MashedUp stem backend id to a `demucs-mlx` model identifier."""
    clean = (backend or "").strip().lower()
    if clean == "local_mlx_ft":
        return DEFAULT_MLX_FT_MODEL
    return DEFAULT_MLX_FAST_MODEL


def _get_mlx_separator(model_name: str, shifts: int, overlap: float) -> Any:
    key = (model_name, int(shifts), round(float(overlap), 3))
    with _MLX_SEP_LOCK:
        cached = _MLX_SEP_CACHE.get(key)
        if cached is not None:
            return cached

    try:
        from demucs_mlx import Separator as DemucsMLXSeparator
    except ImportError as exc:
        raise RuntimeError(
            "demucs-mlx is not installed in the ingest worker venv. "
            "Run `uv pip install --python ingest-worker/.venv/bin/python demucs-mlx`."
        ) from exc

    # Keep only one MLX Demucs model resident at a time to cap unified GPU RAM usage.
    with _MLX_SEP_LOCK:
        _MLX_SEP_CACHE.clear()
    gc.collect()
    release_mlx_cache()
    _configure_mlx_memory_limits()

    sep = DemucsMLXSeparator(
        model=model_name,
        shifts=max(0, int(shifts)),
        overlap=float(overlap),
        batch_size="auto",
    )
    with _MLX_SEP_LOCK:
        _MLX_SEP_CACHE[key] = sep
    return sep


def _to_stereo_float32(arr: Any) -> np.ndarray:
    """Normalize a Demucs stem array (`(C, T)` or `(T, C)` or mono) to contiguous `(T, 2)` float32."""
    np_arr = np.asarray(arr, dtype=np.float32)
    if np_arr.ndim == 1:
        np_arr = np.stack([np_arr, np_arr], axis=1)
    elif np_arr.ndim == 2:
        # Demucs outputs (channels, samples), where channels <= 2 and samples >> channels
        if np_arr.shape[0] <= 2 and np_arr.shape[1] > np_arr.shape[0]:
            np_arr = np_arr.T
        if np_arr.shape[1] == 1:
            np_arr = np.repeat(np_arr, 2, axis=1)
        elif np_arr.shape[1] > 2:
            np_arr = np_arr[:, :2]
    else:
        raise ValueError(f"Unexpected MLX stem array shape: {np_arr.shape}")
    return np.ascontiguousarray(np_arr, dtype=np.float32)


def _write_unified_flacs_from_arrays(
    stem_arrays: dict[str, np.ndarray],
    paths: StemPaths,
    sample_rate: int = 44100,
    max_peak: float = 0.99,
    on_stem_written: Callable[[str], None] | None = None,
    inplace: bool = False,
) -> None:
    """Apply shared peak limiting across all 3 stems and write 24-bit FLACs atomically."""
    required = ("drums", "instrumental", "vocals")
    for name in required:
        if name not in stem_arrays:
            raise RuntimeError(f"MLX separator output missing required stem: {name}")

    min_len = min(int(stem_arrays[k].shape[0]) for k in required)
    if min_len <= 0:
        raise RuntimeError("MLX separator produced empty audio stems.")

    trimmed: dict[str, np.ndarray] = {}
    global_peak = 0.0
    for name in required:
        arr = stem_arrays[name][:min_len]
        trimmed[name] = arr
        peak = float(np.max(np.abs(arr)))
        if peak > global_peak:
            global_peak = peak

    shared_scale = (max_peak / global_peak) if global_peak > max_peak else 1.0

    paths.stems_dir.mkdir(parents=True, exist_ok=True)
    work_dir = paths.stems_dir / f".mlx_stems.{uuid.uuid4().hex[:10]}.tmp"
    work_dir.mkdir(parents=True, exist_ok=True)
    try:
        def _write_one(name: str) -> tuple[str, Path, Path]:
            arr = trimmed[name]
            if shared_scale == 1.0:
                out_arr = arr
            elif inplace and arr.flags.writeable:
                arr *= np.float32(shared_scale)
                out_arr = arr
            else:
                out_arr = arr * np.float32(shared_scale)
            tmp_file = work_dir / f"{name}.flac"
            sf.write(str(tmp_file), out_arr, sample_rate, format="FLAC", subtype="PCM_16")
            return name, tmp_file, paths.path_for(name)

        with ThreadPoolExecutor(max_workers=3) as pool:
            written = list(pool.map(_write_one, required))

        for name, src_file, dst_file in written:
            os.replace(src_file, dst_file)
            if on_stem_written is not None:
                on_stem_written(name)
    finally:
        trimmed.clear()
        shutil.rmtree(work_dir, ignore_errors=True)


def separate_stems_mlx(
    audio_path: Path,
    track_id: str,
    stems_cache_dir: Path,
    config: StemConfig | None = None,
    progress_cb: Callable[[str], None] | None = None,
    on_stem_written: Callable[[str], None] | None = None,
) -> StemPaths:
    """Run native Apple Silicon MLX 3-stem separation via `demucs-mlx` with 24-bit FLAC caching."""
    cfg = config or StemConfig(backend="local_mlx_fast", backend_explicit=True)
    paths = get_cached_stem_paths(stems_cache_dir, track_id)

    if paths.all_exist() and not cfg.force_reseparate:
        if progress_cb:
            progress_cb(f"Using cached 3-stem FLACs in {paths.stems_dir}")
        if on_stem_written is not None:
            for name in ("drums", "instrumental", "vocals"):
                on_stem_written(name)
        return paths

    model_name = resolve_mlx_model_name(cfg.backend)
    shifts = max(0, int(cfg.mlx_shifts))
    overlap = float(cfg.mlx_overlap)
    friendly = "MLX Fast (htdemucs)" if model_name == DEFAULT_MLX_FAST_MODEL else "MLX High (htdemucs_ft)"

    if progress_cb:
        progress_cb(f"Loading {friendly} on Apple Silicon MLX...")

    _configure_mlx_memory_limits()
    sep = _get_mlx_separator(model_name=model_name, shifts=shifts, overlap=overlap)

    raw_mix: Any = None
    raw_stems: dict[str, Any] | None = None
    stem_arrays: dict[str, np.ndarray] = {}
    inst_parts: list[np.ndarray] = []
    try:
        with tempfile.TemporaryDirectory(prefix=f"mashedup_mlx_{track_id}_") as tmp_root:
            readable_audio = ensure_soundfile_readable(
                audio_path,
                Path(tmp_root) / "input",
                sample_rate=cfg.sample_rate,
            )
            if progress_cb:
                progress_cb(f"Separating 3 stems with {friendly}...")

            raw_mix, raw_stems = sep.separate_audio_file(readable_audio)
            del raw_mix
            raw_mix = None
            try:
                import mlx.core as mx

                mx.eval()
            except Exception:
                pass

            if isinstance(raw_stems, dict):
                while raw_stems:
                    raw_key, raw_val = raw_stems.popitem()
                    key_l = str(raw_key).strip().lower()
                    if key_l in ("drums", "vocals"):
                        stem_arrays[key_l] = _to_stereo_float32(raw_val)
                    elif key_l in ("bass", "other", "melody", "guitar", "piano"):
                        inst_parts.append(_to_stereo_float32(raw_val))
                    elif key_l == "instrumental" and not inst_parts:
                        stem_arrays["instrumental"] = _to_stereo_float32(raw_val)
                    del raw_val
            raw_stems = None

            if inst_parts:
                if len(inst_parts) == 1:
                    stem_arrays["instrumental"] = inst_parts[0]
                else:
                    min_inst = min(int(a.shape[0]) for a in inst_parts)
                    inst_sum = inst_parts[0][:min_inst].copy()
                    for part in inst_parts[1:]:
                        inst_sum += part[:min_inst]
                    stem_arrays["instrumental"] = np.ascontiguousarray(inst_sum, dtype=np.float32)
                inst_parts.clear()

            if progress_cb:
                progress_cb("Writing lossless 24-bit FLAC stems to cache...")

            sr = int(getattr(sep, "samplerate", cfg.sample_rate) or cfg.sample_rate)
            _write_unified_flacs_from_arrays(
                stem_arrays=stem_arrays,
                paths=paths,
                sample_rate=sr,
                on_stem_written=on_stem_written,
                inplace=True,
            )
    finally:
        raw_mix = None
        if isinstance(raw_stems, dict):
            raw_stems.clear()
        raw_stems = None
        inst_parts.clear()
        stem_arrays.clear()
        gc.collect()
        release_mlx_cache()

    return paths
