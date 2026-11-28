"""Tests for dynamic beatgrid stats, drum-transient refinement, and novelty phrase segmentation."""

from __future__ import annotations

import numpy as np

from mashedup_ingest.audio_io import load_audio
from mashedup_ingest.beatgrid import (
    _build_fixed_bpm_grid,
    _fit_constant_tempo_grid,
    compute_tempo_stats,
    decode_metrical_downbeats,
    estimate_drum_phase_offset,
    map_downbeat_times_to_indices,
    refine_beats_with_drums,
)
from mashedup_ingest.structure import detect_sections_novelty
from tests.conftest import SyntheticTrackBundle


def test_tempo_stats_steady_vs_variable_bpm() -> None:
    # Steady 124 BPM grid
    step = 60.0 / 124.0
    steady_beats = [i * step for i in range(64)]
    avg, std, is_var = compute_tempo_stats(steady_beats)
    assert abs(avg - 124.0) < 0.1
    assert std < 0.05
    assert is_var is False

    # Live drifting tempo: linearly accelerates from 118 BPM to 128 BPM
    bpms = np.linspace(118.0, 128.0, 63)
    drifting = [0.0]
    for b in bpms:
        drifting.append(drifting[-1] + 60.0 / float(b))
    avg_d, std_d, is_var_d = compute_tempo_stats(drifting)
    assert 121.0 <= avg_d <= 125.0
    assert std_d > 2.0
    assert is_var_d is True

    # Spurious sub-beat double-detection glitches (80ms apart) should not break fixed-BPM detection
    glitched = list(steady_beats)
    glitched.insert(20, steady_beats[19] + 0.08)
    glitched.insert(45, steady_beats[43] + 0.08)
    fit_g = _fit_constant_tempo_grid(glitched)
    assert fit_g.is_fixed_bpm is True
    assert abs(fit_g.avg_bpm - 124.0) < 0.05
    assert len(fit_g.kept_times) == len(steady_beats)


def test_map_downbeat_times_to_indices() -> None:
    beats = [0.5 * i for i in range(16)]
    downbeats = [0.02, 2.01, 3.99, 6.02]
    assert map_downbeat_times_to_indices(beats, downbeats) == [0, 4, 8, 12]


def test_frame_quantized_fixed_bpm_is_detected_as_steady_and_exact() -> None:
    # Simulate 50fps (20ms) frame-quantized tracker output on a strict 124.0 BPM track
    true_step = 60.0 / 124.0
    quantized_50fps = [round((0.25 + i * true_step) * 50.0) / 50.0 for i in range(160)]
    avg, std, is_var = compute_tempo_stats(quantized_50fps)
    assert abs(avg - 124.0) < 0.05
    assert std < 0.5
    assert is_var is False

    # Fixed-BPM regularization also bridges dropped beats in a quiet breakdown
    with_gap = quantized_50fps[:60] + quantized_50fps[68:]
    fit = _fit_constant_tempo_grid(with_gap)
    assert fit.is_fixed_bpm is True
    assert abs(fit.avg_bpm - 124.0) < 0.05
    reg = _build_fixed_bpm_grid(
        anchor_sec=fit.anchor_sec,
        period_sec=fit.period_sec,
        first_detected_sec=with_gap[0],
        last_detected_sec=with_gap[-1],
    )
    ibis = np.diff(reg)
    assert np.max(np.abs(ibis - true_step)) < 0.001


def test_decode_metrical_downbeats_rejects_spurious_two_beat_half_bars() -> None:
    # Simulate a 4/4 house track where beat 3 also triggers >0.5 downbeat activation in the chorus
    n_beats = 64
    probs = np.zeros(n_beats, dtype=np.float64)
    probs[0::4] = 0.85
    probs[2::4] = 0.60  # spurious half-bar activation on beat 3
    probs[0:16:4] = 0.99
    probs[2:16:4] = 0.02

    decoded = decode_metrical_downbeats(n_beats, probs)
    assert decoded == list(range(0, n_beats, 4))

    # Also test discrete enforce_meter regularization
    beats = [0.5 * i for i in range(32)]
    noisy_downbeats = [0.0, 2.0, 4.0, 6.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0]
    cleaned = map_downbeat_times_to_indices(beats, noisy_downbeats, enforce_meter=True)
    assert cleaned == list(range(0, 32, 4))


def test_decode_metrical_downbeats_supports_waltz_3_4() -> None:
    n_beats = 48
    probs = np.full(n_beats, 0.02, dtype=np.float64)
    probs[1::3] = 0.92
    decoded = decode_metrical_downbeats(n_beats, probs)
    assert decoded == list(range(1, n_beats, 3))


def test_estimate_drum_phase_offset_recovers_global_kick_attack(
    synthetic_track: SyntheticTrackBundle,
) -> None:
    drums_y, sr = load_audio(synthetic_track.drums_path, sr=22050, mono=True)
    # Shift the entire fixed grid +14ms late (simulating neural frame lag)
    late_grid = [t + 0.014 for t in synthetic_track.beatgrid.beat_times]
    offset = estimate_drum_phase_offset(late_grid, drums_y, sr=sr, tolerance_ms=25.0)
    # Should shift back by ~-14ms so the aligned grid sits tightly on the kick attack
    assert -0.019 <= offset <= -0.008


def test_refine_beats_snaps_jittered_beats_to_drum_transients(
    synthetic_track: SyntheticTrackBundle,
) -> None:
    drums_y, sr = load_audio(synthetic_track.drums_path, sr=22050, mono=True)
    # Take the first 16 beats (where kick hits cleanly on every beat) and add +15ms jitter
    true_beats = synthetic_track.beatgrid.beat_times[:16]
    jittered = [t + 0.015 for t in true_beats]

    refined = refine_beats_with_drums(jittered, drums_y, sr=sr, tolerance_ms=25.0)
    assert len(refined) == len(true_beats)
    # Refinement should pull beats closer to the true transients (mean error reduced)
    err_before = np.mean([abs(j - t) for j, t in zip(jittered, true_beats)])
    err_after = np.mean([abs(r - t) for r, t in zip(refined, true_beats)])
    assert err_after < err_before


def test_novelty_structure_segmentation_finds_phrases(
    synthetic_track: SyntheticTrackBundle,
) -> None:
    mix_y, sr = load_audio(synthetic_track.mix_path, sr=22050, mono=True)
    sections = detect_sections_novelty(mix_y, sr, synthetic_track.beatgrid)
    assert len(sections) >= 2
    # Contiguous coverage from first downbeat to last downbeat
    assert sections[0].start_beat == synthetic_track.beatgrid.downbeat_indices[0]
    assert sections[-1].end_beat == synthetic_track.beatgrid.downbeat_indices[-1]
    for a, b in zip(sections, sections[1:]):
        assert a.end_beat == b.start_beat
    # Should detect at least one high-energy (drop/chorus) and one lower-energy (intro/break) label
    labels = {s.label for s in sections}
    assert labels & {"drop", "chorus"}
    assert labels & {"intro", "break", "verse"}
