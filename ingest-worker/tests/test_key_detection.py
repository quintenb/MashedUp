"""Tests for harmonic key detection & Camelot wheel math."""

from __future__ import annotations

import numpy as np

from mashedup_ingest.key_detection import (
    camelot_semitone_distance,
    detect_harmonic_key,
    detect_key_from_audio,
    to_camelot,
)
from tests.conftest import SyntheticTrackBundle


def test_camelot_mapping_and_enharmonics() -> None:
    assert to_camelot("A", "minor") == ("A minor", "8A")
    assert to_camelot("C", "major") == ("C major", "8B")
    assert to_camelot("Gb", "minor") == ("F# minor", "11A")
    assert to_camelot("D#", "minor") == ("Eb minor", "2A")
    assert to_camelot("G#", "minor") == ("Ab minor", "1A")
    assert to_camelot("B", "major") == ("B major", "1B")


def test_camelot_semitone_distance_relative_key_aware() -> None:
    # Relative major/minor share the same scale -> 0 semitone shift!
    assert camelot_semitone_distance("8A", "8B") == 0
    assert camelot_semitone_distance("8B", "8A") == 0
    # Whole-step up / down
    assert camelot_semitone_distance("8A", "10A") == 2
    assert camelot_semitone_distance("8A", "6A") == -2
    # Semitone up (A minor 8A -> Bb minor 3A)
    assert camelot_semitone_distance("8A", "3A") == 1
    # Adjacent fifth (A minor 8A -> E minor 9A = -5 semitones shortest path)
    assert camelot_semitone_distance("8A", "9A") == -5


def test_detect_key_on_synthetic_a_minor_stems(synthetic_track: SyntheticTrackBundle) -> None:
    # Both Essentia (if installed) and librosa chroma should identify A minor (8A) or its relative C major (8B)
    res_primary = detect_harmonic_key(synthetic_track.bass_path, synthetic_track.melody_path)
    assert res_primary.camelot_key in {"8A", "8B"}
    assert res_primary.confidence > 0.2

    res_librosa = detect_harmonic_key(
        synthetic_track.bass_path,
        synthetic_track.melody_path,
        prefer_essentia=False,
    )
    assert res_librosa.camelot_key in {"8A", "8B"}
    assert res_librosa.backend == "librosa-chroma"


def test_detect_key_c_major_chord_progression() -> None:
    sr = 22050
    t = np.arange(sr * 6, dtype=np.float32) / sr
    # Strong C major triad (C3, E3, G3, C4)
    y = (
        np.sin(2.0 * np.pi * 130.81 * t)
        + np.sin(2.0 * np.pi * 164.81 * t)
        + np.sin(2.0 * np.pi * 196.00 * t)
        + np.sin(2.0 * np.pi * 261.63 * t)
    ).astype(np.float32)
    y /= np.max(np.abs(y))

    res = detect_key_from_audio(y, sr=sr, prefer_essentia=False)
    assert res.camelot_key == "8B"
    assert res.musical_key == "C major"
