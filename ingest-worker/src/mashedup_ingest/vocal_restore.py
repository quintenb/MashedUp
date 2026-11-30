"""Neural vocal restoration pass using Apollo (Lew's Vocal Enhancer) on Apple Silicon MPS.

Repairs high-frequency rolloff (10–20 kHz vocal air) and subtle phase/spectral
artifacts left behind by aggressive bleedless vocal separation (e.g. Mel-Band
RoFormer Kim FT2 Bleedless), while preserving stereo image and unity gain.

Architecture adapted from JusperLee/Apollo ("Apollo: Band-sequence Modeling for
High-Quality Music Restoration in Compressed Audio", Kai Li & Yi Luo,
CC-BY-SA-4.0) with Lew's vocal-restoration checkpoint (`apollo_model.ckpt`).
"""

from __future__ import annotations

import gc
import hashlib
import logging
import os
from collections.abc import Callable
from pathlib import Path

import librosa
import numpy as np
import requests
import soundfile as sf

from mashedup_ingest.model_cache import load_or_heal

logger = logging.getLogger(__name__)


def unload_apollo_model() -> None:
    """Release any cached Apollo state (currently loaded per-pass, kept as hook for worker cleanup)."""
    gc.collect()

APOLLO_SAMPLE_RATE = 44_100
APOLLO_LEW_FILENAME = "apollo_lew_vocal.ckpt"
APOLLO_LEW_URL = (
    "https://github.com/deton24/Lew-s-vocal-enhancer-for-Apollo-by-JusperLee/"
    "releases/download/1.0/apollo_model.ckpt"
)
APOLLO_LEW_SHA256 = "61b93332da9cde13925b2726b0b31167b05bc20030271b19a583ccf76d69354b"
DEFAULT_APOLLO_CACHE_DIR = Path.home() / ".cache" / "mashedup" / "models"


def default_apollo_checkpoint_path(model_cache_dir: Path | None = None) -> Path:
    """Return the local cache path for Lew's Apollo vocal restoration checkpoint."""
    base = model_cache_dir if model_cache_dir is not None else DEFAULT_APOLLO_CACHE_DIR
    return base / APOLLO_LEW_FILENAME


def ensure_apollo_checkpoint(
    model_cache_dir: Path | None = None,
    url: str = APOLLO_LEW_URL,
    expected_sha256: str | None = APOLLO_LEW_SHA256,
    progress_cb: Callable[[str], None] | None = None,
) -> Path:
    """Ensure Lew's Apollo vocal checkpoint exists locally, downloading it once if needed."""
    ckpt_path = default_apollo_checkpoint_path(model_cache_dir)
    if ckpt_path.is_file() and ckpt_path.stat().st_size > 1_000_000:
        return ckpt_path

    ckpt_path.parent.mkdir(parents=True, exist_ok=True)
    tmp_path = ckpt_path.with_suffix(".ckpt.part")
    if progress_cb:
        progress_cb(f"Downloading Apollo vocal restoration checkpoint (~63 MB) to {ckpt_path}...")

    hasher = hashlib.sha256()
    try:
        with requests.get(url, stream=True, timeout=120) as resp:
            resp.raise_for_status()
            with tmp_path.open("wb") as fh:
                for chunk in resp.iter_content(chunk_size=1024 * 1024):
                    if chunk:
                        fh.write(chunk)
                        hasher.update(chunk)
        if expected_sha256:
            digest = hasher.hexdigest()
            if digest.lower() != expected_sha256.lower():
                raise RuntimeError(
                    f"Apollo checkpoint SHA-256 mismatch: expected {expected_sha256}, got {digest}"
                )
        os.replace(tmp_path, ckpt_path)
    except Exception:
        if tmp_path.exists():
            tmp_path.unlink(missing_ok=True)
        raise

    return ckpt_path


# ---------------------------------------------------------------------------
# Lazy-built PyTorch Apollo Band-Sequence Model (no extra deps beyond torch)
# ---------------------------------------------------------------------------


def _build_apollo_model(sr: int = APOLLO_SAMPLE_RATE, win: int = 20, feature_dim: int = 256, layer: int = 6):
    """Construct the Apollo band-sequence restoration nn.Module."""
    import torch
    import torch.nn as nn
    import torch.nn.functional as F

    class RMSNorm(nn.Module):
        def __init__(self, dimension: int, groups: int = 1) -> None:
            super().__init__()
            self.weight = nn.Parameter(torch.ones(dimension))
            self.groups = groups
            self.eps = 1e-5

        def forward(self, x: torch.Tensor) -> torch.Tensor:
            b, n, t = x.shape
            x_float = x.reshape(b, self.groups, -1, t).float()
            x_norm = x_float * torch.rsqrt(x_float.pow(2).mean(-2, keepdim=True) + self.eps)
            return x_norm.type_as(x).reshape(b, n, t) * self.weight.reshape(1, -1, 1)

    class Roformer(nn.Module):
        def __init__(
            self,
            input_size: int,
            hidden_size: int,
            num_head: int = 8,
            theta: int = 10000,
            window: int = 100,
            input_drop: float = 0.0,
            attention_drop: float = 0.0,
            causal: bool = False,
        ) -> None:
            super().__init__()
            self.input_size = input_size
            self.hidden_size = hidden_size // num_head
            self.num_head = num_head
            self.theta = theta
            self.window = window
            cos_freq, sin_freq = self._calc_rotary_emb()
            self.register_buffer("cos_freq", cos_freq)
            self.register_buffer("sin_freq", sin_freq)
            self.register_buffer("reverse_sign", torch.tensor([-1.0, 1.0], dtype=torch.float32), persistent=False)

            self.attention_drop = attention_drop
            self.causal = causal
            self.input_norm = RMSNorm(self.input_size)
            self.input_drop = nn.Dropout(p=input_drop)
            self.weight = nn.Conv1d(self.input_size, self.hidden_size * self.num_head * 3, 1, bias=False)
            self.output = nn.Conv1d(self.hidden_size * self.num_head, self.input_size, 1, bias=False)
            self.MLP = nn.Sequential(
                RMSNorm(self.input_size),
                nn.Conv1d(self.input_size, self.input_size * 8, 1, bias=False),
                nn.SiLU(),
            )
            self.MLP_output = nn.Conv1d(self.input_size * 4, self.input_size, 1, bias=False)

        def _calc_rotary_emb(self) -> tuple[torch.Tensor, torch.Tensor]:
            freq = 1.0 / (
                self.theta ** (torch.arange(0, self.hidden_size, 2)[: (self.hidden_size // 2)] / self.hidden_size)
            )
            freq = freq.reshape(1, -1)
            pos = torch.arange(0, self.window).reshape(-1, 1)
            cos_freq = torch.stack([torch.cos(pos * freq)] * 2, -1).reshape(self.window, self.hidden_size)
            sin_freq = torch.stack([torch.sin(pos * freq)] * 2, -1).reshape(self.window, self.hidden_size)
            return cos_freq, sin_freq

        def _add_rotary_sequence(self, feature: torch.Tensor) -> torch.Tensor:
            t, n = feature.shape[-2:]
            feat = feature.reshape(-1, t, n)
            cos_f = self.cos_freq[:t]
            sin_f = self.sin_freq[:t]
            rev = self.reverse_sign.to(device=feature.device, dtype=feature.dtype).reshape(1, 1, 2)
            feat_neg = (torch.flip(feat.reshape(-1, n // 2, 2), [-1]) * rev).reshape(-1, t, n)
            return (feat * cos_f.unsqueeze(0) + feat_neg * sin_f.unsqueeze(0)).reshape(feature.shape)

        def forward(self, x: torch.Tensor) -> torch.Tensor:
            b, _, t = x.shape
            proj = self.weight(self.input_drop(self.input_norm(x))).reshape(
                b, self.num_head, self.hidden_size * 3, t
            ).mT
            q, k, v = torch.split(proj, self.hidden_size, dim=-1)
            q_rot = self._add_rotary_sequence(q)
            k_rot = self._add_rotary_sequence(k)
            attn = F.scaled_dot_product_attention(
                q_rot.contiguous(),
                k_rot.contiguous(),
                v.contiguous(),
                dropout_p=self.attention_drop,
                is_causal=self.causal,
            )
            attn = attn.mT.reshape(b, -1, t)
            out = self.output(attn) + x
            gate, z = self.MLP(out).chunk(2, dim=1)
            return out + self.MLP_output(F.silu(gate) * z)

    class ConvActNorm1d(nn.Module):
        def __init__(self, in_channel: int, hidden_channel: int, kernel: int = 7) -> None:
            super().__init__()
            self.conv = nn.Sequential(
                nn.Conv1d(in_channel, in_channel, kernel, padding=(kernel - 1) // 2, groups=in_channel),
                RMSNorm(in_channel),
                nn.Conv1d(in_channel, hidden_channel, 1),
                nn.SiLU(),
                nn.Conv1d(hidden_channel, in_channel, 1),
            )

        def forward(self, x: torch.Tensor) -> torch.Tensor:
            return x + self.conv(x)

    class ICB(nn.Module):
        def __init__(self, in_channel: int, kernel: int = 7) -> None:
            super().__init__()
            self.blocks = nn.Sequential(
                ConvActNorm1d(in_channel, in_channel * 4, kernel),
                ConvActNorm1d(in_channel, in_channel * 4, kernel),
                ConvActNorm1d(in_channel, in_channel * 4, kernel),
            )

        def forward(self, x: torch.Tensor) -> torch.Tensor:
            return self.blocks(x)

    class BSNet(nn.Module):
        def __init__(self, dim: int, kernel: int = 7) -> None:
            super().__init__()
            self.band_net = Roformer(dim, dim, num_head=8, window=100, causal=False)
            self.seq_net = ICB(dim, kernel=kernel)

        def forward(self, x: torch.Tensor) -> torch.Tensor:
            b, nband, _, t = x.shape
            band_in = x.permute(0, 3, 2, 1).reshape(b * t, -1, nband)
            band_out = self.band_net(band_in).reshape(b, t, -1, nband).permute(0, 3, 2, 1)
            return self.seq_net(band_out.reshape(b * nband, -1, t)).reshape(b, nband, -1, t)

    class ApolloNet(nn.Module):
        def __init__(self) -> None:
            super().__init__()
            self.sr = sr
            self.win = int(sr * win // 1000)
            self.stride = self.win // 2
            self.enc_dim = self.win // 2 + 1
            self.feature_dim = feature_dim
            self.eps = torch.finfo(torch.float32).eps

            bandwidth = int(self.win / 160)
            self.band_width = [bandwidth] * 79
            self.band_width.append(self.enc_dim - sum(self.band_width))
            self.nband = len(self.band_width)

            self.BN = nn.ModuleList(
                [
                    nn.Sequential(
                        RMSNorm(bw * 2 + 1),
                        nn.Conv1d(bw * 2 + 1, self.feature_dim, 1),
                    )
                    for bw in self.band_width
                ]
            )
            self.net = nn.Sequential(*[BSNet(self.feature_dim) for _ in range(layer)])
            self.output = nn.ModuleList(
                [
                    nn.Sequential(
                        RMSNorm(self.feature_dim),
                        nn.Conv1d(self.feature_dim, bw * 4, 1),
                        nn.GLU(dim=1),
                    )
                    for bw in self.band_width
                ]
            )
            self.register_buffer("hann_win", torch.hann_window(self.win), persistent=False)

        def forward(self, x: torch.Tensor) -> torch.Tensor:
            b, nch, nsample = x.shape
            window = self.hann_win.to(device=x.device, dtype=x.dtype)
            spec = torch.stft(
                x.reshape(b * nch, nsample),
                n_fft=self.win,
                hop_length=self.stride,
                window=window,
                return_complex=True,
            )

            subband_features = []
            band_idx = 0
            for i, bw in enumerate(self.band_width):
                sub = spec[:, band_idx : band_idx + bw]
                power = (sub.abs().pow(2).sum(1) + self.eps).sqrt().unsqueeze(1)
                concat = torch.cat([sub.real / power, sub.imag / power, torch.log(power)], dim=1)
                subband_features.append(self.BN[i](concat))
                band_idx += bw

            features = self.net(torch.stack(subband_features, dim=1))

            est_bands = []
            for i, bw in enumerate(self.band_width):
                ri = self.output[i](features[:, i]).view(b * nch, 2, bw, -1)
                est_bands.append(torch.complex(ri[:, 0], ri[:, 1]))
            est_spec = torch.cat(est_bands, dim=1)

            return torch.istft(
                est_spec,
                n_fft=self.win,
                hop_length=self.stride,
                window=window,
                length=nsample,
            ).view(b, nch, -1)

    return ApolloNet()


def _chunk_starts(total_samples: int, chunk_samples: int, overlap_samples: int) -> list[int]:
    hop = max(1, chunk_samples - overlap_samples)
    starts = [0]
    while starts[-1] + chunk_samples < total_samples:
        starts.append(starts[-1] + hop)
    return starts


def _crossfade_weights(length: int, overlap_samples: int, fade_in: bool, fade_out: bool):
    import torch

    weights = torch.ones(length, dtype=torch.float32)
    fade = min(overlap_samples, length)
    if fade > 0:
        ramp = torch.linspace(0.0, 1.0, fade, dtype=torch.float32)
        if fade_in:
            weights[:fade] = ramp
        if fade_out:
            weights[-fade:] = torch.flip(ramp, dims=(0,))
    return weights.view(1, 1, -1)


def run_chunked_model(
    model,
    audio_bct,
    device,
    chunk_samples: int | None,
    overlap_samples: int,
    chunk_pad_samples: int,
):
    """Run padded normalized overlap-add chunked inference on `[1, C, T]` float32 tensor."""
    import torch
    import torch.nn.functional as F

    total_samples = int(audio_bct.shape[-1])
    if chunk_samples is None or total_samples <= chunk_samples:
        return model(audio_bct.to(device)).detach().to("cpu")

    output_sum = torch.zeros_like(audio_bct, device="cpu")
    weight_sum = torch.zeros((1, 1, total_samples), dtype=audio_bct.dtype)
    starts = _chunk_starts(total_samples, chunk_samples, overlap_samples)
    padded_len = chunk_samples + 2 * chunk_pad_samples

    for idx, start in enumerate(starts):
        end = min(start + chunk_samples, total_samples)
        valid_len = end - start
        padded_start = max(0, start - chunk_pad_samples)
        if chunk_pad_samples > 0 and end == total_samples:
            padded_start = max(0, total_samples - padded_len)
        chunk = audio_bct[..., padded_start : padded_start + padded_len]
        if chunk.shape[-1] < padded_len:
            chunk = F.pad(chunk, (0, padded_len - chunk.shape[-1]))

        chunk_out = model(chunk.to(device)).detach().to("cpu")
        valid_offset = start - padded_start
        valid_out = chunk_out[..., valid_offset : valid_offset + valid_len]
        weights = _crossfade_weights(
            valid_len,
            overlap_samples,
            fade_in=idx > 0,
            fade_out=idx < len(starts) - 1,
        )
        output_sum[..., start:end] += valid_out * weights
        weight_sum[..., start:end] += weights

    return output_sum / torch.clamp(weight_sum, min=1e-8)


def load_apollo_model(
    checkpoint_path: Path,
    device,
):
    """Load Lew's Apollo vocal restoration weights into an eval-mode `ApolloNet`."""
    import torch

    raw = torch.load(str(checkpoint_path), map_location="cpu", weights_only=False)
    state_dict = raw["state_dict"] if isinstance(raw, dict) and "state_dict" in raw else raw
    model = _build_apollo_model(sr=APOLLO_SAMPLE_RATE, win=20, feature_dim=256, layer=6)
    model.load_state_dict(state_dict, strict=True)
    return model.to(device).eval()


def restore_vocal_array(
    audio: np.ndarray,
    sample_rate: int,
    checkpoint_path: Path,
    use_mps: bool = True,
    chunk_seconds: float = 10.0,
    overlap_seconds: float = 2.0,
    chunk_pad_seconds: float = 1.0,
    wet_mix: float = 1.0,
) -> np.ndarray:
    """Restore a 2D `[samples, channels]` float32 vocal array via Apollo (Lew's Vocal Enhancer)."""
    if audio.ndim == 1:
        audio = audio[:, None]
    orig_len = audio.shape[0]
    mix = float(np.clip(wet_mix, 0.0, 1.0))
    if orig_len == 0 or mix <= 0.0:
        return audio.astype(np.float32, copy=True)

    peak = float(np.max(np.abs(audio)))
    if not np.isfinite(peak) or peak < 1e-5:
        # Instrumental / silent vocal stem — skip neural restoration cleanly.
        return np.nan_to_num(audio, nan=0.0, posinf=0.0, neginf=0.0).astype(np.float32, copy=True)

    import torch

    work = np.nan_to_num(audio, nan=0.0, posinf=0.0, neginf=0.0).astype(np.float32, copy=False)
    if sample_rate != APOLLO_SAMPLE_RATE:
        chans = [
            librosa.resample(work[:, ch], orig_sr=sample_rate, target_sr=APOLLO_SAMPLE_RATE)
            for ch in range(work.shape[1])
        ]
        work_44k = np.stack(chans, axis=1).astype(np.float32, copy=False)
    else:
        work_44k = work

    mps_active = bool(use_mps and torch.backends.mps.is_available())
    device = torch.device("mps" if mps_active else "cpu")

    chunk_samples = max(APOLLO_SAMPLE_RATE, int(round(chunk_seconds * APOLLO_SAMPLE_RATE)))
    overlap_samples = min(chunk_samples // 2, max(0, int(round(overlap_seconds * APOLLO_SAMPLE_RATE))))
    pad_samples = max(0, int(round(chunk_pad_seconds * APOLLO_SAMPLE_RATE)))

    model = load_apollo_model(checkpoint_path, device=device)
    try:
        tensor_in = torch.from_numpy(np.ascontiguousarray(work_44k.T)).unsqueeze(0)
        with torch.inference_mode():
            tensor_out = run_chunked_model(
                model,
                tensor_in,
                device=device,
                chunk_samples=chunk_samples,
                overlap_samples=overlap_samples,
                chunk_pad_samples=pad_samples,
            )
        restored_44k = tensor_out.squeeze(0).numpy().T.astype(np.float32, copy=False)
    finally:
        del model
        gc.collect()
        if mps_active:
            try:
                torch.mps.synchronize()
                torch.mps.empty_cache()
            except Exception:
                pass

    if sample_rate != APOLLO_SAMPLE_RATE:
        chans = [
            librosa.resample(restored_44k[:, ch], orig_sr=APOLLO_SAMPLE_RATE, target_sr=sample_rate)
            for ch in range(restored_44k.shape[1])
        ]
        restored = np.stack(chans, axis=1).astype(np.float32, copy=False)
        if restored.shape[0] > orig_len:
            restored = restored[:orig_len]
        elif restored.shape[0] < orig_len:
            restored = np.pad(restored, ((0, orig_len - restored.shape[0]), (0, 0)))
    else:
        restored = restored_44k[:orig_len]

    restored = np.nan_to_num(restored, nan=0.0, posinf=0.0, neginf=0.0)
    if mix < 1.0:
        restored = (work * (1.0 - mix) + restored * mix).astype(np.float32, copy=False)
    return restored


def restore_vocal_file(
    input_path: Path,
    output_path: Path,
    model_cache_dir: Path | None = None,
    use_mps: bool = True,
    chunk_seconds: float = 10.0,
    overlap_seconds: float = 2.0,
    chunk_pad_seconds: float = 1.0,
    wet_mix: float = 1.0,
    input_scale: float = 1.0,
    output_scale: float = 1.0,
    output_format: str | None = None,
    subtype: str | None = None,
    progress_cb: Callable[[str], None] | None = None,
) -> Path:
    """Restore an isolated vocal stem file using Apollo (Lew's Vocal Enhancer)."""
    audio, sr = sf.read(str(input_path), dtype="float32", always_2d=True)

    # Run Apollo at unity gain when input came from headroom-attenuated Stage 1 output.
    scaled_in = audio * np.float32(input_scale) if abs(input_scale - 1.0) > 1e-6 else audio

    def _run_with_ckpt() -> np.ndarray:
        ckpt_path = ensure_apollo_checkpoint(model_cache_dir=model_cache_dir, progress_cb=progress_cb)
        return restore_vocal_array(
            scaled_in,
            sample_rate=sr,
            checkpoint_path=ckpt_path,
            use_mps=use_mps,
            chunk_seconds=chunk_seconds,
            overlap_seconds=overlap_seconds,
            chunk_pad_seconds=chunk_pad_seconds,
            wet_mix=wet_mix,
        )

    restored = load_or_heal(
        _run_with_ckpt,
        lambda: [default_apollo_checkpoint_path(model_cache_dir)],
        label="Apollo vocal checkpoint",
    )
    final = restored * np.float32(output_scale) if abs(output_scale - 1.0) > 1e-6 else restored

    # Avoid clipping when writing integer formats (e.g. 24-bit FLAC); float WAV preserves headroom.
    fmt = (output_format or output_path.suffix.lstrip(".") or "WAV").upper()
    sub = subtype or ("PCM_24" if fmt == "FLAC" else "FLOAT")
    if sub != "FLOAT":
        peak = float(np.max(np.abs(final))) if final.size else 0.0
        if peak > 0.99:
            final = final * np.float32(0.99 / peak)

    output_path.parent.mkdir(parents=True, exist_ok=True)
    tmp_out = output_path.with_name(f".{output_path.stem}.tmp{output_path.suffix}")
    try:
        sf.write(str(tmp_out), final, sr, format=fmt, subtype=sub)
        os.replace(tmp_out, output_path)
    except Exception:
        if tmp_out.exists():
            tmp_out.unlink(missing_ok=True)
        raise

    return output_path
