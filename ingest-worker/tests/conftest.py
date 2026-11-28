"""Shared synthetic multi-stem musical fixtures for MashedUp Phase 1 tests."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

import numpy as np
import pytest
import soundfile as sf

from mashedup_ingest.models import BeatGrid, Section, WordToken


@dataclass
class SyntheticTrackBundle:
    mix_path: Path
    stems_dir: Path
    drums_path: Path
    bass_path: Path
    melody_path: Path
    vocals_path: Path
    sr: int
    bpm: float
    beatgrid: BeatGrid
    words: list[WordToken]


def _make_kick(sr: int, dur: float = 0.16, amp: float = 0.85) -> np.ndarray:
    n = int(sr * dur)
    t = np.arange(n, dtype=np.float32) / sr
    freq = 140.0 * np.exp(-t * 28.0) + 48.0
    phase = 2.0 * np.pi * np.cumsum(freq) / sr
    env = np.exp(-t * 20.0)
    return (amp * np.sin(phase) * env).astype(np.float32)


def _make_hat(sr: int, rng: np.random.Generator, dur: float = 0.055, amp: float = 0.35) -> np.ndarray:
    n = int(sr * dur)
    t = np.arange(n, dtype=np.float32) / sr
    noise = rng.standard_normal(n).astype(np.float32)
    # Simple 1st-order high-pass difference filter for crisp HF energy (> 4 kHz)
    hp = np.diff(noise, prepend=noise[0])
    hp = np.diff(hp, prepend=hp[0])
    env = np.exp(-t * 65.0)
    return (amp * hp * env).astype(np.float32)


def _make_snare(sr: int, rng: np.random.Generator, dur: float = 0.14, amp: float = 0.55) -> np.ndarray:
    n = int(sr * dur)
    t = np.arange(n, dtype=np.float32) / sr
    tone = np.sin(2.0 * np.pi * 195.0 * t) * np.exp(-t * 25.0)
    noise = rng.standard_normal(n).astype(np.float32) * np.exp(-t * 22.0)
    return (amp * (0.45 * tone + 0.55 * noise)).astype(np.float32)


def _add_at(buf: np.ndarray, sample: np.ndarray, idx: int) -> None:
    if idx < 0 or idx >= len(buf):
        return
    end = min(len(buf), idx + len(sample))
    buf[idx:end] += sample[: end - idx]


@pytest.fixture()
def synthetic_track(tmp_path: Path) -> SyntheticTrackBundle:
    """Build a realistic 32-bar, 124 BPM track in A minor (8A) with 4 stems + lyric words.

    Arrangement:
      - Bars 0..7   (Intro):   Kick only + Sub Bass + Warm A-minor Pad
      - Bars 8..15  (Chorus):  Kick + Hats + Groove Bass + Chords + Pickup Chorus Hook
      - Bars 16..23 (Break):   Silent Drums + Silent Bass + Soft Pad + Long straddling verse word
      - Bars 24..31 (Drop):    Full Drop (Kick + Snare + 16th Hats) + Drive Bass + Bright Lead + Chorus Hook
    """
    sr = 22050
    bpm = 124.0
    beat_dur = 60.0 / bpm
    n_bars = 32
    n_beats = n_bars * 4
    total_sec = (n_beats + 1) * beat_dur
    n_samples = int(round(total_sec * sr))
    rng = np.random.default_rng(42)

    beat_times = [round(i * beat_dur, 5) for i in range(n_beats + 1)]
    downbeat_indices = list(range(0, n_beats + 1, 4))
    sections = [
        Section("intro", 0, 32, beat_times[0], beat_times[32]),
        Section("chorus", 32, 64, beat_times[32], beat_times[64]),
        Section("break", 64, 96, beat_times[64], beat_times[96]),
        Section("drop", 96, 128, beat_times[96], beat_times[128]),
    ]
    beatgrid = BeatGrid(
        beat_times=beat_times,
        downbeat_indices=downbeat_indices,
        sections=sections,
        avg_bpm=bpm,
        bpm_std=0.0,
        is_variable_bpm=False,
        tracker_backend="synthetic",
        structure_backend="synthetic",
    )

    drums = np.zeros(n_samples, dtype=np.float32)
    bass = np.zeros(n_samples, dtype=np.float32)
    melody = np.zeros(n_samples, dtype=np.float32)
    vocals = np.zeros(n_samples, dtype=np.float32)

    kick_soft = _make_kick(sr, amp=0.45)
    kick_loud = _make_kick(sr, amp=0.90)
    hat_mid = _make_hat(sr, rng, amp=0.28)
    hat_loud = _make_hat(sr, rng, amp=0.42)
    snare = _make_snare(sr, rng, amp=0.60)

    # A minor frequencies: A1=55, F1=43.65, C2=65.41, G1=49.0 (pure A minor harmony)
    bass_notes = [55.0, 55.0, 65.41, 49.0]  # A, A, C, G
    chord_freqs = [220.0, 261.63, 329.63]   # A3, C4, E4 (A minor triad)
    lead_freqs = [440.0, 523.25, 659.25, 587.33]  # A4, C5, E5, D5

    for bar in range(n_bars):
        b0 = bar * 4
        t_bar = beat_times[b0]
        t_bar_end = beat_times[b0 + 4]
        i0 = int(round(t_bar * sr))
        i1 = int(round(t_bar_end * sr))
        t_seg = np.arange(i1 - i0, dtype=np.float32) / sr

        # --- DRUMS ---
        if bar < 8:
            # Intro: Kick only (minimal)
            for b in range(4):
                _add_at(drums, kick_soft, int(round(beat_times[b0 + b] * sr)))
        elif bar < 16:
            # Build / Chorus: Kick + Offbeat Hi-hats
            for b in range(4):
                bt = beat_times[b0 + b]
                _add_at(drums, kick_soft * 1.3, int(round(bt * sr)))
                _add_at(drums, hat_mid, int(round((bt + 0.5 * beat_dur) * sr)))
        elif bar < 24:
            # Break: Drums silent!
            pass
        else:
            # Drop: Full energy Kick + Snare on 2/4 + 16th hi-hats
            for b in range(4):
                bt = beat_times[b0 + b]
                _add_at(drums, kick_loud, int(round(bt * sr)))
                if b in (1, 3):
                    _add_at(drums, snare, int(round(bt * sr)))
                for sub in range(4):
                    _add_at(drums, hat_loud, int(round((bt + sub * 0.25 * beat_dur) * sr)))

        # --- BASS ---
        note_f = bass_notes[bar % len(bass_notes)]
        if bar < 8:
            bass[i0:i1] += 0.22 * np.sin(2.0 * np.pi * note_f * t_seg)
        elif bar < 16:
            pulse = 0.5 * (1.0 + np.sin(2.0 * np.pi * (2.0 / beat_dur) * t_seg))
            bass[i0:i1] += 0.42 * pulse * (
                np.sin(2.0 * np.pi * note_f * t_seg)
                + 0.35 * np.sin(2.0 * np.pi * 2.0 * note_f * t_seg)
            )
        elif bar < 24:
            pass  # Silent breakdown
        else:
            pulse = 0.5 * (1.0 + np.sign(np.sin(2.0 * np.pi * (2.0 / beat_dur) * t_seg)))
            bass[i0:i1] += 0.65 * (0.3 + 0.7 * pulse) * (
                np.sin(2.0 * np.pi * note_f * t_seg)
                + 0.5 * np.sin(2.0 * np.pi * 2.0 * note_f * t_seg)
                + 0.25 * np.sin(2.0 * np.pi * 3.0 * note_f * t_seg)
            )

        # --- MELODY ---
        pad = sum(np.sin(2.0 * np.pi * f * t_seg) for f in chord_freqs) / len(chord_freqs)
        if bar < 8:
            melody[i0:i1] += 0.16 * pad
        elif bar < 16:
            melody[i0:i1] += 0.34 * pad
        elif bar < 24:
            melody[i0:i1] += 0.20 * pad
        else:
            # Bright rhythmic lead melody in A minor
            for b in range(4):
                bt0 = int(round(beat_times[b0 + b] * sr))
                bt1 = int(round(beat_times[b0 + b + 1] * sr))
                lt = np.arange(bt1 - bt0, dtype=np.float32) / sr
                lf = lead_freqs[(bar + b) % len(lead_freqs)]
                env = np.exp(-lt * 4.0)
                lead = (
                    np.sin(2.0 * np.pi * lf * lt)
                    + 0.5 * np.sin(2.0 * np.pi * 2.0 * lf * lt)
                    + 0.35 * np.sin(2.0 * np.pi * 3.0 * lf * lt)
                ) * env
                melody[bt0:bt1] += 0.45 * pad[bt0 - i0 : bt1 - i0] + 0.35 * lead

    # --- VOCALS + EXACT WORD TIMESTAMPS ---
    words: list[WordToken] = []

    def _add_vocal_word(text: str, start_sec: float, end_sec: float, amp: float = 0.45, f0: float = 330.0) -> None:
        words.append(WordToken(text=text, start_sec=round(start_sec, 4), end_sec=round(end_sec, 4), confidence=0.96))
        s = max(0, int(round(start_sec * sr)))
        e = min(n_samples, int(round(end_sec * sr)))
        if e <= s + 16:
            return
        wt = np.arange(e - s, dtype=np.float32) / sr
        env = np.sin(np.pi * np.linspace(0.0, 1.0, e - s, dtype=np.float32))
        sig = (
            0.55 * np.sin(2.0 * np.pi * f0 * wt)
            + 0.30 * np.sin(2.0 * np.pi * 2.0 * f0 * wt)
            + 0.15 * np.sin(2.0 * np.pi * 3.0 * f0 * wt)
        ) * env
        vocals[s:e] += amp * sig

    # 1. Chorus Hook #1 at Bar 8 (beat 32) WITH a 200ms pickup word "Yeah" right before Bar 8!
    t_bar8 = beat_times[32]
    _add_vocal_word("Yeah", t_bar8 - 0.20, t_bar8 - 0.02, amp=0.45)
    _add_vocal_word("Feel", t_bar8 + 0.04, t_bar8 + 0.42, amp=0.52)
    _add_vocal_word("the", t_bar8 + 0.48, t_bar8 + 0.72, amp=0.48)
    _add_vocal_word("sun", t_bar8 + 0.78, t_bar8 + 1.35, amp=0.58)
    _add_vocal_word("all", t_bar8 + 1.95, t_bar8 + 2.35, amp=0.52)
    _add_vocal_word("night", t_bar8 + 2.42, t_bar8 + 3.10, amp=0.60)
    # Leaves clean breathing room before Bar 10 (beat 40 = t_bar8 + ~3.87s)!

    # 2. Catchy 1-bar chant chop at Bar 12 (beat 48)
    t_bar12 = beat_times[48]
    _add_vocal_word("Hands", t_bar12 + 0.05, t_bar12 + 0.45, amp=0.42)
    _add_vocal_word("up", t_bar12 + 0.52, t_bar12 + 0.90, amp=0.44)
    _add_vocal_word("now", t_bar12 + 0.98, t_bar12 + 1.40, amp=0.46)

    # 3. Deliberate mid-word straddle across Bar 17 (beat 68) to test word-gap constraint!
    t_bar17 = beat_times[68]
    _add_vocal_word("Unbreakable", t_bar17 - 0.45, t_bar17 + 0.45, amp=0.38)
    _add_vocal_word("storyline", t_bar17 + 0.55, t_bar17 + 1.10, amp=0.36)

    # 4. Repeating Chorus Hook #2 at Bar 24 (beat 96, Drop!) — louder & identical lyrics!
    t_bar24 = beat_times[96]
    _add_vocal_word("Feel", t_bar24 + 0.04, t_bar24 + 0.42, amp=0.68)
    _add_vocal_word("the", t_bar24 + 0.48, t_bar24 + 0.72, amp=0.62)
    _add_vocal_word("sun", t_bar24 + 0.78, t_bar24 + 1.35, amp=0.72)
    _add_vocal_word("all", t_bar24 + 1.95, t_bar24 + 2.35, amp=0.68)
    _add_vocal_word("night", t_bar24 + 2.42, t_bar24 + 3.10, amp=0.75)

    # 5. Repeating chant #2 at Bar 28 (beat 112)
    t_bar28 = beat_times[112]
    _add_vocal_word("Hands", t_bar28 + 0.05, t_bar28 + 0.45, amp=0.60)
    _add_vocal_word("up", t_bar28 + 0.52, t_bar28 + 0.90, amp=0.62)
    _add_vocal_word("now", t_bar28 + 0.98, t_bar28 + 1.40, amp=0.65)

    # Normalize & write stems + full mix
    mix = drums + bass + melody + vocals
    peak = float(np.max(np.abs(mix))) + 1e-6
    scale = min(1.0, 0.92 / peak)
    drums *= scale
    bass *= scale
    melody *= scale
    vocals *= scale
    mix *= scale

    stems_dir = tmp_path / "stems"
    stems_dir.mkdir(parents=True, exist_ok=True)

    drums_path = stems_dir / "drums.flac"
    bass_path = stems_dir / "bass.flac"
    melody_path = stems_dir / "melody.flac"
    vocals_path = stems_dir / "vocals.flac"
    mix_path = tmp_path / "demo_track.flac"

    for p, arr in (
        (drums_path, drums),
        (bass_path, bass),
        (melody_path, melody),
        (vocals_path, vocals),
        (mix_path, mix),
    ):
        stereo = np.stack([arr, arr], axis=1)
        sf.write(str(p), stereo, sr, format="FLAC", subtype="PCM_16")

    return SyntheticTrackBundle(
        mix_path=mix_path,
        stems_dir=stems_dir,
        drums_path=drums_path,
        bass_path=bass_path,
        melody_path=melody_path,
        vocals_path=vocals_path,
        sr=sr,
        bpm=bpm,
        beatgrid=beatgrid,
        words=words,
    )
