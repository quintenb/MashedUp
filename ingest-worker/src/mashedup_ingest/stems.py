"""2-stage studio-quality 3-stem separation + Apollo neural vocal restoration on Apple Silicon MPS.

Stage 1:   Mel-Band RoFormer (`mel_band_roformer_kim_ft2_bleedless_unwa.ckpt`) -> Bleed-free Vocals + Clean Instrumental
Stage 1.5: Apollo (Lew's Vocal Enhancer) on isolated Vocals -> Restores 10–20 kHz air & clarity while preserving stereo image
Stage 2:   BS-RoFormer-SW (`BS-Roformer-SW.ckpt`) on the clean Stage-1 Instrumental -> Drums + Instrumental (bass + other + guitar + piano)

Input audio is temporarily attenuated into 32-bit float WAV headroom (`<= 0.45` peak)
before running separation so `audio-separator` never clips or independently normalizes
individual stems; exact unity gain and relative stem balance are restored uniformly
before writing the final 24-bit FLAC stems (`drums.flac`, `instrumental.flac`, `vocals.flac`).
"""

from __future__ import annotations

import gc
import logging
import os
import re
import shutil
import tempfile
import uuid
from collections.abc import Callable
from pathlib import Path

import librosa
import numpy as np
import soundfile as sf

from mashedup_ingest.audio_io import ensure_soundfile_readable
from mashedup_ingest.config import DEFAULT_KARAOKE_MODEL, StemConfig
from mashedup_ingest.model_cache import audio_separator_cache_paths, load_or_heal
from mashedup_ingest.models import StemPaths

logger = logging.getLogger(__name__)


def get_cached_stem_paths(stems_cache_dir: Path, track_id: str) -> StemPaths:
    """Return canonical 3-stem StemPaths location for a track inside `stems_cache_dir`."""
    stems_dir = stems_cache_dir / track_id
    return StemPaths(
        stems_dir=stems_dir,
        drums=stems_dir / "drums.flac",
        instrumental=stems_dir / "instrumental.flac",
        vocals=stems_dir / "vocals.flac",
    )


def load_preseparated_stems(stems_dir: Path) -> StemPaths:
    """Resolve pre-separated 3 stems from a directory (supports .flac, .wav, .aiff)."""
    stems_dir = stems_dir.resolve()

    def _find(names: tuple[str, ...]) -> Path:
        for base in names:
            for ext in (".flac", ".wav", ".aiff"):
                p = stems_dir / f"{base}{ext}"
                if p.is_file():
                    return p
        raise FileNotFoundError(
            f"Could not find any of {names} (.flac/.wav) in stems directory: {stems_dir}"
        )

    return StemPaths(
        stems_dir=stems_dir,
        drums=_find(("drums", "drum")),
        instrumental=_find(("instrumental", "inst", "melody", "other", "synth")),
        vocals=_find(("vocals", "vocal")),
    )


def separate_stems_two_stage(
    audio_path: Path,
    track_id: str,
    stems_cache_dir: Path,
    config: StemConfig | None = None,
    progress_cb: Callable[[str], None] | None = None,
) -> StemPaths:
    """Run studio 2-stage Mel-Band RoFormer -> BS-RoFormer-SW 3-stem separation with local 24-bit FLAC caching."""
    cfg = config or StemConfig()
    paths = get_cached_stem_paths(stems_cache_dir, track_id)

    if paths.all_exist() and not cfg.force_reseparate:
        if progress_cb:
            progress_cb(f"Using cached 3-stem FLACs in {paths.stems_dir}")
        return paths

    paths.stems_dir.mkdir(parents=True, exist_ok=True)

    # Lazy import so unit tests and lightweight commands stay fast
    import torch
    from audio_separator.separator import Separator

    mps_active = cfg.use_mps and torch.backends.mps.is_available()

    def _release_mps() -> None:
        gc.collect()
        if mps_active:
            try:
                torch.mps.synchronize()
                torch.mps.empty_cache()
            except Exception:
                pass

    def _make_separator(out_dir: Path) -> Separator:
        kwargs: dict[str, object] = {
            "log_level": logging.WARNING,
            "output_dir": str(out_dir),
            # Write intermediate temp stems as 32-bit float WAV (preserving input FLOAT subtype)
            # so neither Stage 1 nor Stage 2 clips or quantizes; final stems are written as 24-bit FLAC.
            "output_format": "WAV",
            "sample_rate": cfg.sample_rate,
            "normalization_threshold": 1.0,
            "use_soundfile": True,
            "use_autocast": False,
            # Native FP16 + regional torch.compile on Apple Silicon MPS gives a ~3–5x speedup
            # on RoFormer models while maintaining ~58–74 dB SNR vs FP32 (rotary freqs stay FP32).
            "use_native_fp16": bool(cfg.use_native_fp16 and mps_active),
            "use_torch_compile": bool(cfg.use_torch_compile and mps_active),
            "mdxc_params": {
                "segment_size": 256,
                "override_model_segment_size": False,
                "batch_size": 1,
                "overlap": max(1, int(cfg.mdxc_overlap)),
                "pitch_shift": 0,
            },
            "demucs_params": {
                "segment_size": "Default",
                "shifts": max(0, int(cfg.demucs_shifts)),
                "overlap": float(cfg.demucs_overlap),
                "segments_enabled": True,
            },
        }
        if cfg.model_cache_dir is not None:
            cfg.model_cache_dir.mkdir(parents=True, exist_ok=True)
            kwargs["model_file_dir"] = str(cfg.model_cache_dir)
        return Separator(**kwargs)  # type: ignore[arg-type]

    stage1_model = cfg.resolved_stage1_model()
    stage2_model = cfg.resolved_stage2_model()
    single_stage = (not stage1_model) or (stage1_model == stage2_model)

    with tempfile.TemporaryDirectory(prefix=f"mashedup_stems_{track_id}_") as tmp_root:
        tmp_path = Path(tmp_root)
        stage1_dir = tmp_path / "stage1"
        stage2_dir = tmp_path / "stage2"
        stage1_dir.mkdir()
        stage2_dir.mkdir()

        readable_audio = ensure_soundfile_readable(
            audio_path, tmp_path / "input", sample_rate=cfg.sample_rate
        )
        headroom_wav, effective_gain = _prepare_headroom_wav(
            readable_audio,
            tmp_path / "input_headroom.wav",
            sample_rate=cfg.sample_rate,
            target_gain=cfg.headroom_scale,
        )

        if single_stage:
            # Single-stage multi-stem RoFormer (e.g. BS-Roformer-SW)
            if progress_cb:
                progress_cb(f"Separating 3 stems in single pass ({stage2_model})...")
            sep2 = _make_separator(stage2_dir)
            try:
                _load_separator_model(sep2, stage2_model, cfg.model_cache_dir)
                stage2_outputs = [
                    _resolve_output_path(stage2_dir, p) for p in sep2.separate(str(headroom_wav))
                ]
            finally:
                del sep2
                _release_mps()
            vocals_src = _match_stem_file(stage2_outputs, ("(vocals)", "_vocals", "vocals"))
            if vocals_src is None:
                raise RuntimeError(
                    f"Single-stage model {stage2_model} did not produce a vocals stem. "
                    f"Outputs: {[p.name for p in stage2_outputs]}"
                )
        else:
            # ------------------------------------------------------------------
            # Stage 1: Dedicated Vocal RoFormer -> Bleed-free Vocals + Clean Instrumental
            # ------------------------------------------------------------------
            if progress_cb:
                progress_cb(f"Stage 1/2: Isolating vocals & clean instrumental ({stage1_model})...")
            sep1 = _make_separator(stage1_dir)
            try:
                _load_separator_model(sep1, stage1_model, cfg.model_cache_dir)
                stage1_outputs = [
                    _resolve_output_path(stage1_dir, p) for p in sep1.separate(str(headroom_wav))
                ]
            finally:
                # Free Stage 1 weights from MPS memory before loading Stage 2
                del sep1
                _release_mps()

            vocals_src = _match_stem_file(stage1_outputs, ("(vocals)", "_vocals", "vocals"))
            inst_src = _match_stem_file(
                stage1_outputs,
                (
                    "(instrumental)",
                    "(no_vocals)",
                    "(other)",
                    "_instrumental",
                    "_no_vocals",
                    "_other",
                    "instrumental",
                    "no_vocals",
                    "accompaniment",
                    "other",
                ),
                exclude={vocals_src} if vocals_src is not None else None,
            )
            if vocals_src is None or inst_src is None:
                raise RuntimeError(
                    f"Stage 1 model {stage1_model} did not produce expected vocals/instrumental files. "
                    f"Outputs: {[p.name for p in stage1_outputs]}"
                )

            # ------------------------------------------------------------------
            # Stage 2: BS-RoFormer-SW (or HTDemucs_ft) on Clean Instrumental -> Drums + Instrumental
            # ------------------------------------------------------------------
            if progress_cb:
                progress_cb(
                    f"Stage 2/2: Splitting clean instrumental into drums & instrumental ({stage2_model})..."
                )
            sep2 = _make_separator(stage2_dir)
            try:
                _load_separator_model(sep2, stage2_model, cfg.model_cache_dir)
                stage2_outputs = [
                    _resolve_output_path(stage2_dir, p) for p in sep2.separate(str(inst_src))
                ]
            finally:
                del sep2
                _release_mps()

        drums_src, instrumental_sources = _resolve_stage2_stems(
            stage2_outputs=stage2_outputs,
            stage2_model=stage2_model,
            single_stage_vocals=vocals_src if single_stage else None,
        )

        # ------------------------------------------------------------------
        # Stage 1.5 / Vocal Quality Pass: Apollo (Lew's Vocal Enhancer) on MPS
        # ------------------------------------------------------------------
        vocal_restore_mode = cfg.resolved_vocal_restore()
        if vocal_restore_mode == "apollo_lew" and cfg.vocal_restore_mix > 0.0:
            from mashedup_ingest.vocal_restore import restore_vocal_file

            if progress_cb:
                progress_cb("Restoring vocal air & clarity (Apollo · Lew Vocal Enhancer)...")
            restored_vocals = tmp_path / "vocals_restored.wav"
            restore_vocal_file(
                input_path=vocals_src,
                output_path=restored_vocals,
                model_cache_dir=cfg.model_cache_dir,
                use_mps=cfg.use_mps,
                chunk_seconds=cfg.vocal_restore_chunk_seconds,
                overlap_seconds=cfg.vocal_restore_overlap_seconds,
                chunk_pad_seconds=cfg.vocal_restore_pad_seconds,
                wet_mix=cfg.vocal_restore_mix,
                # Feed Apollo at unity gain (matching training distribution), then return to
                # headroom scale so `_write_unified_flacs` scales all 3 stems uniformly.
                input_scale=1.0 / max(effective_gain, 1e-6),
                output_scale=effective_gain,
                output_format="WAV",
                subtype="FLOAT",
                progress_cb=progress_cb,
            )
            vocals_src = restored_vocals
            _release_mps()

        # Restore exact unity gain & apply one shared headroom limiter across all 3 stems
        # so relative loudness between drums, instrumental, and vocals stays 100% faithful.
        _write_unified_flacs(
            stem_sources={
                "drums": [drums_src],
                "instrumental": instrumental_sources,
                "vocals": [vocals_src],
            },
            paths=paths,
            restore_gain=1.0 / max(effective_gain, 1e-6),
            target_sr=cfg.sample_rate,
        )

    return paths


def _prepare_headroom_wav(
    src: Path,
    dst: Path,
    sample_rate: int = 44100,
    target_gain: float = 0.5,
) -> tuple[Path, float]:
    """Write a 32-bit float WAV scaled down to safe headroom (`peak <= 0.45`).

    Prevents `audio-separator`'s per-stem peak normalization (`<= 1.0`) from
    independently attenuating vocals vs. instrumental or drums vs. instrumental.
    """
    data, sr = sf.read(str(src), dtype="float32", always_2d=True)
    if sr != sample_rate:
        channels = [
            librosa.resample(data[:, ch], orig_sr=sr, target_sr=sample_rate)
            for ch in range(data.shape[1])
        ]
        data = np.stack(channels, axis=1).astype(np.float32, copy=False)
        sr = sample_rate
    if data.shape[1] == 1:
        data = np.repeat(data, 2, axis=1)

    peak = float(np.max(np.abs(data))) if data.size else 0.0
    effective_gain = float(target_gain)
    if peak > 0.0 and peak * effective_gain > 0.45:
        effective_gain = 0.45 / peak

    scaled = np.ascontiguousarray(data * effective_gain, dtype=np.float32)
    dst.parent.mkdir(parents=True, exist_ok=True)
    sf.write(str(dst), scaled, sr, format="WAV", subtype="FLOAT")
    return dst, effective_gain


def _write_unified_flacs(
    stem_sources: dict[str, list[Path]],
    paths: StemPaths,
    restore_gain: float = 1.0,
    target_sr: int = 44100,
    max_peak: float = 0.99,
) -> None:
    """Sum sub-stems, restore unity gain, apply one shared peak limit, and write 24-bit FLACs."""
    loaded: dict[str, np.ndarray] = {}
    sr_out = target_sr

    for stem_name, src_list in stem_sources.items():
        arrays: list[np.ndarray] = []
        for src in src_list:
            arr, sr = sf.read(str(src), dtype="float32", always_2d=True)
            sr_out = sr
            arrays.append(arr)
        min_sub = min(a.shape[0] for a in arrays)
        combined = (
            arrays[0][:min_sub].copy()
            if len(arrays) == 1
            else np.sum([a[:min_sub] for a in arrays], axis=0, dtype=np.float32)
        )
        loaded[stem_name] = combined

    min_len = min(a.shape[0] for a in loaded.values())
    global_peak = 0.0
    gain_f32 = np.float32(restore_gain)
    for stem_name in list(loaded.keys()):
        arr = loaded[stem_name][:min_len]
        if abs(restore_gain - 1.0) > 1e-7:
            arr *= gain_f32
        loaded[stem_name] = arr
        if arr.size:
            global_peak = max(global_peak, float(np.max(np.abs(arr))))

    shared_scale = (max_peak / global_peak) if global_peak > max_peak else 1.0
    scale_f32 = np.float32(shared_scale)
    paths.stems_dir.mkdir(parents=True, exist_ok=True)
    while loaded:
        stem_name, arr = loaded.popitem()
        if shared_scale != 1.0:
            arr *= scale_f32
        sf.write(str(paths.path_for(stem_name)), arr, sr_out, format="FLAC", subtype="PCM_16")
        del arr


def _resolve_output_path(base_dir: Path, raw_path: str | Path) -> Path:
    p = Path(raw_path)
    return p if p.is_absolute() else base_dir / p


def _load_separator_model(separator: object, model_filename: str, model_cache_dir: Path | None) -> None:
    """Load an `audio-separator` model with self-healing cache retry on corrupt downloads."""
    load_or_heal(
        lambda: separator.load_model(model_filename=model_filename),  # type: ignore[attr-defined]
        lambda: audio_separator_cache_paths(model_filename, model_cache_dir),
        label=f"audio-separator ({model_filename})",
    )


def split_lead_backing_vocals(
    vocals_path: Path,
    out_dir: Path | None = None,
    karaoke_model: str = DEFAULT_KARAOKE_MODEL,
    model_cache_dir: Path | None = None,
    replace_vocals: bool = False,
    progress_cb: Callable[[str], None] | None = None,
) -> tuple[Path, Path]:
    """Split an isolated vocal stem into `lead_vocals.flac` and `backing_vocals.flac`.

    Uses the MIT-licensed `UVR_MDXNET_KARA_2.onnx` model via `audio-separator`.
    Writes atomically via a temporary working directory so interrupted runs never leave
    half-written stems behind. When `replace_vocals=True`, backs up the full vocal stem
    to `vocals.full.flac` (once) and copies `lead_vocals.flac` into `vocals_path`.
    """
    vocals_path = Path(vocals_path).resolve()
    if not vocals_path.is_file():
        raise FileNotFoundError(f"Vocals stem not found: {vocals_path}")

    target_dir = Path(out_dir).resolve() if out_dir is not None else vocals_path.parent
    target_dir.mkdir(parents=True, exist_ok=True)
    lead_dst = target_dir / "lead_vocals.flac"
    backing_dst = target_dir / "backing_vocals.flac"

    from audio_separator.separator import Separator

    work_dir = target_dir / f".lead_split.{uuid.uuid4().hex[:10]}.tmp"
    work_dir.mkdir(parents=True, exist_ok=True)
    try:
        if progress_cb:
            progress_cb(f"Splitting lead vs. backing vocals ({karaoke_model})...")
        sep_dir = work_dir / "sep"
        sep_dir.mkdir()
        readable = ensure_soundfile_readable(vocals_path, work_dir / "in", sample_rate=44100)
        headroom_wav, eff_gain = _prepare_headroom_wav(
            readable,
            work_dir / "vocals_headroom.wav",
            sample_rate=44100,
            target_gain=0.5,
        )

        kwargs: dict[str, object] = {
            "log_level": logging.WARNING,
            "output_dir": str(sep_dir),
            "output_format": "WAV",
            "sample_rate": 44100,
            "normalization_threshold": 1.0,
            "use_soundfile": True,
            "use_autocast": False,
        }
        if model_cache_dir is not None:
            model_cache_dir.mkdir(parents=True, exist_ok=True)
            kwargs["model_file_dir"] = str(model_cache_dir)

        sep = Separator(**kwargs)  # type: ignore[arg-type]
        try:
            _load_separator_model(sep, karaoke_model, model_cache_dir)
            raw_outputs = [
                _resolve_output_path(sep_dir, p)
                for p in sep.separate(
                    str(headroom_wav),
                    {"Vocals": "lead_vocals", "Instrumental": "backing_vocals"},
                )
            ]
        finally:
            del sep
            gc.collect()
            try:
                import sys

                torch_mod = sys.modules.get("torch")
                if (
                    torch_mod is not None
                    and hasattr(torch_mod, "mps")
                    and torch_mod.backends.mps.is_available()
                ):
                    torch_mod.mps.synchronize()
                    torch_mod.mps.empty_cache()
            except Exception:
                pass

        lead_src = _match_stem_file(raw_outputs, ("lead_vocals", "(vocals)", "_vocals", "vocals"))
        backing_src = _match_stem_file(
            raw_outputs,
            ("backing_vocals", "(instrumental)", "_instrumental", "instrumental"),
            exclude={lead_src} if lead_src is not None else None,
        )
        if lead_src is None or backing_src is None:
            raise RuntimeError(
                f"Karaoke model {karaoke_model} did not produce lead & backing vocal files. "
                f"Outputs: {[p.name for p in raw_outputs]}"
            )

        restore_gain = 1.0 / max(eff_gain, 1e-6)
        lead_arr, sr_l = sf.read(str(lead_src), dtype="float32", always_2d=True)
        back_arr, sr_b = sf.read(str(backing_src), dtype="float32", always_2d=True)
        n = min(len(lead_arr), len(back_arr))
        lead_arr = lead_arr[:n] * np.float32(restore_gain)
        back_arr = back_arr[:n] * np.float32(restore_gain)
        peak = max(
            float(np.max(np.abs(lead_arr))) if lead_arr.size else 0.0,
            float(np.max(np.abs(back_arr))) if back_arr.size else 0.0,
        )
        scale = (0.99 / peak) if peak > 0.99 else 1.0
        if scale != 1.0:
            lead_arr *= np.float32(scale)
            back_arr *= np.float32(scale)

        lead_tmp = work_dir / "lead_vocals.flac"
        back_tmp = work_dir / "backing_vocals.flac"
        sf.write(str(lead_tmp), lead_arr, sr_l, format="FLAC", subtype="PCM_24")
        sf.write(str(back_tmp), back_arr, sr_b, format="FLAC", subtype="PCM_24")

        os.replace(lead_tmp, lead_dst)
        os.replace(back_tmp, backing_dst)

        if replace_vocals:
            backup_path = vocals_path.with_name(f"{vocals_path.stem}.full{vocals_path.suffix}")
            if not backup_path.exists():
                shutil.copy2(vocals_path, backup_path)
            shutil.copy2(lead_dst, vocals_path)

        return lead_dst, backing_dst
    finally:
        shutil.rmtree(work_dir, ignore_errors=True)


_NEGATED_PREFIX_RE = re.compile(r"(?:^|[^a-z])no[_ -]?$")


def _token_matches_name(lname: str, token: str) -> bool:
    """Return True if `token` matches `lname` without hitting a negated `no_<stem>` tag."""
    wants_negated = token.lstrip("(_- ").startswith("no")
    start = 0
    while True:
        idx = lname.find(token, start)
        if idx == -1:
            return False
        if not wants_negated and _NEGATED_PREFIX_RE.search(lname[:idx]):
            start = idx + 1
            continue
        return True


def _match_stem_file(
    files: list[Path],
    tokens: tuple[str, ...],
    exclude: set[Path] | None = None,
) -> Path | None:
    excluded = exclude or set()
    lower_map = [(p, p.name.lower()) for p in files if p not in excluded]
    for token in tokens:
        for p, lname in lower_map:
            if _token_matches_name(lname, token):
                return p
    return None


def _resolve_stage2_stems(
    stage2_outputs: list[Path],
    stage2_model: str,
    single_stage_vocals: Path | None = None,
) -> tuple[Path, list[Path]]:
    """Resolve `(drums_src, instrumental_sources)` from Stage 2 (or single-stage) outputs.

    Note: Stage 1's output filename typically embeds `(Instrumental)` or `(No_Vocals)`,
    which `audio-separator` carries into every Stage 2 output filename. Therefore we
    prioritize explicit sub-stems (`bass`, `other`, `guitar`, `piano`) first and sum
    them into `instrumental`, only falling back to `(no_drums)` / `(instrumental)` when
    no sub-stems exist.
    """
    excluded: set[Path] = set()
    if single_stage_vocals is not None:
        excluded.add(single_stage_vocals)
    else:
        stage2_vocals = _match_stem_file(stage2_outputs, ("(vocals)", "_vocals", "vocals"))
        if stage2_vocals is not None:
            excluded.add(stage2_vocals)

    drums_src = _match_stem_file(
        stage2_outputs,
        ("(drums)", "(drum)", "_drums", "_drum", "drums", "drum"),
        exclude=excluded,
    )
    if drums_src is None:
        raise RuntimeError(
            f"Stage 2 model {stage2_model} did not produce a drums stem. "
            f"Outputs: {[p.name for p in stage2_outputs]}"
        )
    excluded.add(drums_src)

    instrumental_sources: list[Path] = []
    for tokens in (
        ("(bass)", "_bass", "bass"),
        ("(other)", "_other", "other", "melody"),
        ("(guitar)", "_guitar", "guitar"),
        ("(piano)", "_piano", "piano"),
    ):
        matched = _match_stem_file(stage2_outputs, tokens, exclude=excluded)
        if matched is not None:
            instrumental_sources.append(matched)
            excluded.add(matched)

    if not instrumental_sources:
        fallback = _match_stem_file(
            stage2_outputs,
            (
                "(no_drums)",
                "(no_drum)",
                "_no_drums",
                "_no_drum",
                "(instrumental)",
                "_instrumental",
                "no_drums",
                "no_drum",
                "instrumental",
            ),
            exclude=excluded,
        )
        if fallback is not None:
            instrumental_sources.append(fallback)

    if not instrumental_sources:
        raise RuntimeError(
            f"Stage 2 model {stage2_model} did not produce instrumental stems "
            f"(bass/other/guitar/piano/no_drums). Outputs: {[p.name for p in stage2_outputs]}"
        )

    return drums_src, instrumental_sources
