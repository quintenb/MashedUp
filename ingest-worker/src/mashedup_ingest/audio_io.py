"""Audio loading, metadata extraction, hashing, and loop clip rendering utilities."""

from __future__ import annotations

import hashlib
import shutil
import subprocess
import tempfile
from dataclasses import dataclass
from pathlib import Path

import librosa
import mutagen
import numpy as np
import soundfile as sf


@dataclass(slots=True)
class AudioMetadata:
    """Metadata read from an input audio file."""

    title: str
    artist: str | None
    duration_sec: float
    sample_rate: int
    channels: int


def compute_track_id(audio_path: Path) -> str:
    """Deterministic short content hash (16 hex chars) for track caching & DB ID."""
    h = hashlib.sha256()
    with audio_path.open("rb") as f:
        while chunk := f.read(1024 * 1024):
            h.update(chunk)
    return h.hexdigest()[:16]


def read_audio_metadata(audio_path: Path) -> AudioMetadata:
    """Read title, artist, duration, sample rate, and channels using mutagen + soundfile/librosa."""
    title = audio_path.stem
    artist: str | None = None
    duration_sec = 0.0
    sample_rate = 44100
    channels = 2

    try:
        m = mutagen.File(str(audio_path), easy=True)
        if m is not None:
            if m.tags:
                t_val = m.tags.get("title")
                a_val = m.tags.get("artist")
                if t_val:
                    title = str(t_val[0]).strip() or title
                if a_val:
                    artist = str(a_val[0]).strip() or None
            if getattr(m, "info", None) is not None:
                duration_sec = float(getattr(m.info, "length", 0.0) or 0.0)
                sample_rate = int(getattr(m.info, "sample_rate", sample_rate) or sample_rate)
                channels = int(getattr(m.info, "channels", channels) or channels)
    except Exception:
        pass

    if duration_sec <= 0.0:
        try:
            info = sf.info(str(audio_path))
            duration_sec = float(info.duration)
            sample_rate = int(info.samplerate)
            channels = int(info.channels)
        except Exception:
            y, sr = load_audio(audio_path, sr=None, mono=True)
            duration_sec = float(len(y) / max(sr, 1))
            sample_rate = sr
            channels = 1

    return AudioMetadata(
        title=title,
        artist=artist,
        duration_sec=duration_sec,
        sample_rate=sample_rate,
        channels=channels,
    )


def _find_ffmpeg() -> str | None:
    """Locate ffmpeg on PATH or common macOS Homebrew/usr-local install paths."""
    found = shutil.which("ffmpeg")
    if found:
        return found
    for candidate in ("/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"):
        if Path(candidate).is_file():
            return candidate
    return None


def ensure_soundfile_readable(
    audio_path: Path,
    tmp_dir: Path,
    sample_rate: int | None = None,
) -> Path:
    """Return `audio_path` if libsndfile can open it natively, else transcode to temp WAV.

    Containers like `.m4a`/AAC cannot be opened directly by `soundfile`/`libsndfile`,
    which causes `audio-separator` (via `librosa.load`) and `beat-this` to fail with
    `LibsndfileError: Format not recognised`. Transcoding once via `ffmpeg` to a
    lossless temporary WAV lets every downstream stage read the track reliably.
    """
    try:
        sf.info(str(audio_path))
        return audio_path
    except Exception:
        pass

    tmp_dir.mkdir(parents=True, exist_ok=True)
    wav_path = tmp_dir / f"{audio_path.stem}.wav"
    if wav_path.is_file() and wav_path.stat().st_size > 0:
        return wav_path

    ffmpeg = _find_ffmpeg()
    if ffmpeg is not None:
        cmd = [
            ffmpeg,
            "-y",
            "-v",
            "error",
            "-i",
            str(audio_path),
            "-vn",
            "-f",
            "wav",
            "-acodec",
            "pcm_s24le",
        ]
        if sample_rate is not None:
            cmd += ["-ar", str(sample_rate)]
        cmd.append(str(wav_path))
        proc = subprocess.run(cmd, capture_output=True, text=True)
        if proc.returncode == 0 and wav_path.is_file() and wav_path.stat().st_size > 0:
            return wav_path
        err_detail = proc.stderr.strip() or f"exit code {proc.returncode}"
        raise RuntimeError(
            f"ffmpeg failed to decode '{audio_path.name}' to temporary WAV: {err_detail}"
        )

    # Last-resort fallback via librosa if ffmpeg is unavailable
    y, file_sr = librosa.load(str(audio_path), sr=sample_rate, mono=False)
    data = y.T if y.ndim == 2 else y
    sf.write(str(wav_path), np.ascontiguousarray(data, dtype=np.float32), int(file_sr), subtype="PCM_24")
    return wav_path


def load_audio(
    audio_path: Path,
    sr: int | None = 22050,
    mono: bool = True,
) -> tuple[np.ndarray, int]:
    """Load audio reliably across WAV, FLAC, AIFF, MP3, M4A.

    Tries soundfile first (fast, native arm64 libsndfile), then librosa/ffmpeg fallback
    for container formats like M4A/AAC.
    Returns float32 numpy array of shape (N,) if mono else (C, N).
    """
    try:
        data, file_sr = sf.read(str(audio_path), dtype="float32", always_2d=True)
        # data shape is (N, C) -> transpose to (C, N)
        audio = data.T
        if mono:
            audio = np.mean(audio, axis=0, dtype=np.float32)
        if sr is not None and sr != file_sr:
            if mono:
                audio = librosa.resample(audio, orig_sr=file_sr, target_sr=sr)
            else:
                audio = np.stack(
                    [librosa.resample(ch, orig_sr=file_sr, target_sr=sr) for ch in audio],
                    axis=0,
                )
            file_sr = sr
        return np.ascontiguousarray(audio, dtype=np.float32), int(file_sr)
    except Exception:
        pass

    # Fallback: decode via ffmpeg to temporary WAV if available, else librosa.load
    ffmpeg = _find_ffmpeg()
    if ffmpeg is not None:
        with tempfile.NamedTemporaryFile(suffix=".wav", delete=True) as tmp:
            cmd = [
                ffmpeg,
                "-y",
                "-v",
                "error",
                "-i",
                str(audio_path),
                "-f",
                "wav",
                "-acodec",
                "pcm_f32le",
            ]
            if sr is not None:
                cmd += ["-ar", str(sr)]
            if mono:
                cmd += ["-ac", "1"]
            cmd.append(tmp.name)
            proc = subprocess.run(cmd, capture_output=True, text=True)
            if proc.returncode == 0:
                data, file_sr = sf.read(tmp.name, dtype="float32", always_2d=not mono)
                audio = data if mono else data.T
                return np.ascontiguousarray(audio, dtype=np.float32), int(file_sr)

    y, file_sr = librosa.load(str(audio_path), sr=sr, mono=mono)
    return np.ascontiguousarray(y, dtype=np.float32), int(file_sr)


def rms_dbfs(audio: np.ndarray, eps: float = 1e-10) -> float:
    """Compute RMS energy in dBFS for a mono or stereo signal."""
    if audio.size == 0:
        return -120.0
    rms = float(np.sqrt(np.mean(np.square(audio, dtype=np.float64))))
    return float(20.0 * np.log10(max(rms, eps)))


def export_loop_clip(
    stem_path: Path,
    out_path: Path,
    start_sec: float,
    end_sec: float,
    pickup_ms: float = 0.0,
    crossfade_ms: float = 6.0,
    subtype: str = "PCM_16",
) -> Path:
    """Slice a loop region from a cached stem and write a click-free WAV clip for audition.

    When `pickup_ms > 0`, includes the pre-roll lead-in cleanly at the start of the clip
    (with a short fade-in) while keeping the main loop wrap click-free.
    """
    out_path.parent.mkdir(parents=True, exist_ok=True)
    data, sr = sf.read(str(stem_path), dtype="float32", always_2d=True)
    total_frames = data.shape[0]

    pickup_sec = max(0.0, pickup_ms / 1000.0)
    clip_start_sec = max(0.0, start_sec - pickup_sec)
    clip_end_sec = max(clip_start_sec + 0.05, end_sec)

    start_idx = max(0, min(total_frames - 1, int(round(clip_start_sec * sr))))
    end_idx = max(start_idx + 1, min(total_frames, int(round(clip_end_sec * sr))))
    segment = data[start_idx:end_idx].copy()

    # Apply short equal-power fade at edges (or loop-wrap crossfade if no pickup)
    xfade_frames = min(int(round((crossfade_ms / 1000.0) * sr)), segment.shape[0] // 8)
    if xfade_frames > 4:
        t = np.linspace(0.0, 0.5 * np.pi, xfade_frames, dtype=np.float32)[:, None]
        fade_in = np.sin(t)
        fade_out = np.cos(t)
        if pickup_sec <= 0.001 and end_idx + xfade_frames <= total_frames:
            # Blend post-loop tail into start for seamless DJ loop wrap audition
            tail = data[end_idx : end_idx + xfade_frames]
            segment[:xfade_frames] = segment[:xfade_frames] * fade_in + tail * fade_out
            # Ensure end meets start cleanly without click
            segment[-xfade_frames:] *= np.linspace(1.0, 0.995, xfade_frames, dtype=np.float32)[:, None]
        else:
            segment[:xfade_frames] *= fade_in
            segment[-xfade_frames:] *= fade_out

    sf.write(str(out_path), segment, sr, subtype=subtype)
    return out_path
