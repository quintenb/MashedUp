"""Harmonic key detection & Camelot wheel utilities (run on isolated bass + melody stems)."""

from __future__ import annotations

import logging
from pathlib import Path

import librosa
import numpy as np

from mashedup_ingest.audio_io import load_audio
from mashedup_ingest.models import KeyResult

logger = logging.getLogger(__name__)

PITCH_CLASSES: tuple[str, ...] = (
    "C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"
)

_ENHARMONIC_TO_CANONICAL: dict[str, str] = {
    "C": "C", "B#": "C",
    "C#": "C#", "DB": "C#",
    "D": "D",
    "D#": "Eb", "EB": "Eb",
    "E": "E", "FB": "E",
    "F": "F", "E#": "F",
    "F#": "F#", "GB": "F#",
    "G": "G",
    "G#": "Ab", "AB": "Ab",
    "A": "A",
    "A#": "Bb", "BB": "Bb",
    "B": "B", "CB": "B",
}

# Standard DJ Camelot Wheel mapping
KEY_TO_CAMELOT: dict[tuple[str, str], str] = {
    # Minor keys (A = inner wheel)
    ("Ab", "minor"): "1A",
    ("Eb", "minor"): "2A",
    ("Bb", "minor"): "3A",
    ("F", "minor"): "4A",
    ("C", "minor"): "5A",
    ("G", "minor"): "6A",
    ("D", "minor"): "7A",
    ("A", "minor"): "8A",
    ("E", "minor"): "9A",
    ("B", "minor"): "10A",
    ("F#", "minor"): "11A",
    ("C#", "minor"): "12A",
    # Major keys (B = outer wheel)
    ("B", "major"): "1B",
    ("F#", "major"): "2B",
    ("C#", "major"): "3B",
    ("Ab", "major"): "4B",
    ("Eb", "major"): "5B",
    ("Bb", "major"): "6B",
    ("F", "major"): "7B",
    ("C", "major"): "8B",
    ("G", "major"): "9B",
    ("D", "major"): "10B",
    ("A", "major"): "11B",
    ("E", "major"): "12B",
}

CAMELOT_TO_KEY: dict[str, tuple[str, str]] = {v: k for k, v in KEY_TO_CAMELOT.items()}

# Semitone index (C=0..B=11) of the MAJOR root for each Camelot hour (1..12)
# Relative major/minor share the same Camelot number -> same scale -> 0 semitones!
_CAMELOT_HOUR_TO_MAJOR_PC: dict[int, int] = {
    1: 11,  # B major / Ab minor
    2: 6,   # F# major / Eb minor
    3: 1,   # C# major / Bb minor
    4: 8,   # Ab major / F minor
    5: 3,   # Eb major / C minor
    6: 10,  # Bb major / G minor
    7: 5,   # F major / D minor
    8: 0,   # C major / A minor
    9: 7,   # G major / E minor
    10: 2,  # D major / B minor
    11: 9,  # A major / F# minor
    12: 4,  # E major / C# minor
}

# Krumhansl-Schmuckler & Temperley blended tonal profiles (C-based)
_MAJOR_PROFILE = np.array(
    [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88],
    dtype=np.float64,
)
_MINOR_PROFILE = np.array(
    [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17],
    dtype=np.float64,
)


def to_camelot(tonic: str, scale: str) -> tuple[str, str]:
    """Normalize `(tonic, scale)` into `(musical_key, camelot_key)` e.g. `('A minor', '8A')`."""
    canonical = _ENHARMONIC_TO_CANONICAL.get(tonic.strip().upper(), tonic.strip())
    norm_scale = "minor" if scale.strip().lower().startswith("min") else "major"
    camelot = KEY_TO_CAMELOT[(canonical, norm_scale)]
    return f"{canonical} {norm_scale}", camelot


def camelot_semitone_distance(src_camelot: str, dst_camelot: str) -> int:
    """Shortest circular pitch shift in semitones (`-6..+6`) with relative major/minor awareness.

    Example:
      - `8A` (A minor) -> `8B` (C major): `0` semitones (relative keys share pitch collection!)
      - `8A` (A minor) -> `10A` (B minor): `+2` semitones
      - `8A` (A minor) -> `6A` (G minor): `-2` semitones
    """
    src_hour = int(src_camelot.strip()[:-1])
    dst_hour = int(dst_camelot.strip()[:-1])
    src_pc = _CAMELOT_HOUR_TO_MAJOR_PC[src_hour]
    dst_pc = _CAMELOT_HOUR_TO_MAJOR_PC[dst_hour]
    diff = (dst_pc - src_pc) % 12
    if diff > 6:
        diff -= 12
    return int(diff)


def detect_harmonic_key(
    bass_path: Path,
    melody_path: Path,
    sr: int = 22050,
    prefer_essentia: bool = True,
) -> KeyResult:
    """Detect musical key & Camelot code by summing isolated `bass + melody` stems."""
    bass_y, _ = load_audio(bass_path, sr=sr, mono=True)
    mel_y, _ = load_audio(melody_path, sr=sr, mono=True)

    n = min(len(bass_y), len(mel_y)) if (bass_y.size and mel_y.size) else max(len(bass_y), len(mel_y))
    if n == 0:
        return KeyResult(musical_key="C major", camelot_key="8B", confidence=0.0, backend="default")

    if bass_y.size and mel_y.size:
        b = bass_y[:n]
        m = mel_y[:n]
        # RMS-balance bass and melody so sub-bass doesn't drown upper harmony (or vice versa)
        b_rms = float(np.sqrt(np.mean(np.square(b, dtype=np.float64)))) + 1e-8
        m_rms = float(np.sqrt(np.mean(np.square(m, dtype=np.float64)))) + 1e-8
        harmonic = (0.45 * (b / b_rms) + 0.55 * (m / m_rms)).astype(np.float32)
    else:
        harmonic = (bass_y if bass_y.size else mel_y).astype(np.float32)

    peak = float(np.max(np.abs(harmonic))) if harmonic.size else 0.0
    if peak > 1e-6:
        harmonic = harmonic / peak

    return detect_key_from_audio(harmonic, sr=sr, prefer_essentia=prefer_essentia)


def detect_key_from_audio(
    harmonic_audio: np.ndarray,
    sr: int = 22050,
    prefer_essentia: bool = True,
) -> KeyResult:
    """Detect key on a mono harmonic signal using Essentia KeyExtractor or librosa chroma."""
    if harmonic_audio.size < sr // 4:
        return KeyResult(musical_key="C major", camelot_key="8B", confidence=0.0, backend="default")

    y = np.ascontiguousarray(harmonic_audio, dtype=np.float32)

    if prefer_essentia:
        try:
            import essentia.standard as es  # type: ignore[import-not-found]

            # Essentia KeyExtractor expects 44100 Hz by default unless sampleRate is set
            extractor = es.KeyExtractor(profileType="edma", sampleRate=float(sr))
            key, scale, strength = extractor(y)
            musical_key, camelot = to_camelot(str(key), str(scale))
            return KeyResult(
                musical_key=musical_key,
                camelot_key=camelot,
                confidence=round(float(np.clip(strength, 0.0, 1.0)), 4),
                backend="essentia-edma",
            )
        except Exception as exc:
            logger.info("Essentia KeyExtractor unavailable/failed (%s); using librosa chroma fallback", exc)

    return _detect_key_librosa(y, sr)


def _detect_key_librosa(y: np.ndarray, sr: int) -> KeyResult:
    chroma = librosa.feature.chroma_cqt(y=y, sr=sr, hop_length=512)
    chroma_vec = np.mean(chroma, axis=1).astype(np.float64)
    if float(np.sum(chroma_vec)) <= 1e-8:
        return KeyResult(musical_key="C major", camelot_key="8B", confidence=0.0, backend="librosa-chroma")

    chroma_z = (chroma_vec - np.mean(chroma_vec)) / (np.std(chroma_vec) + 1e-8)

    maj_z = (_MAJOR_PROFILE - np.mean(_MAJOR_PROFILE)) / np.std(_MAJOR_PROFILE)
    min_z = (_MINOR_PROFILE - np.mean(_MINOR_PROFILE)) / np.std(_MINOR_PROFILE)

    best_score = -2.0
    second_score = -2.0
    best_tonic = "C"
    best_scale = "major"

    for shift, pitch in enumerate(PITCH_CLASSES):
        for scale, prof in (("major", maj_z), ("minor", min_z)):
            rotated = np.roll(prof, shift)
            corr = float(np.dot(chroma_z, rotated) / len(chroma_z))
            if corr > best_score:
                second_score = best_score
                best_score = corr
                best_tonic = pitch
                best_scale = scale
            elif corr > second_score:
                second_score = corr

    musical_key, camelot = to_camelot(best_tonic, best_scale)
    # Map correlation + margin over runner-up into [0, 1] confidence
    margin = max(0.0, best_score - second_score)
    conf = float(np.clip(0.5 * max(0.0, best_score) + 1.5 * margin, 0.0, 1.0))
    return KeyResult(
        musical_key=musical_key,
        camelot_key=camelot,
        confidence=round(conf, 4),
        backend="librosa-chroma",
    )
