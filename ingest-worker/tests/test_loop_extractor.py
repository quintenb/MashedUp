"""Tests for smart energy-ordered instrumental loop extraction (Drums, Bass, Melody)."""

from __future__ import annotations

import numpy as np

from mashedup_ingest.audio_io import load_audio
from mashedup_ingest.config import InstrumentalLoopConfig
from mashedup_ingest.loop_extractor import extract_instrumental_loops
from tests.conftest import SyntheticTrackBundle


def test_drums_extractor_silence_rejection_buildup_and_energy_ordering(
    synthetic_track: SyntheticTrackBundle,
) -> None:
    drums_y, sr = load_audio(synthetic_track.drums_path, sr=22050, mono=True)
    loops = extract_instrumental_loops(
        audio=drums_y,
        sr=sr,
        beatgrid=synthetic_track.beatgrid,
        track_id="trk_demo",
        stem_type="drums",
        config=InstrumentalLoopConfig(),
    )

    assert 3 <= len(loops) <= 8

    # 1. Verify slot_order is contiguous 0..N-1 and energy_score is sorted minimal -> peak
    assert [lp.slot_order for lp in loops] == list(range(len(loops)))
    energies = [lp.energy_score for lp in loops]
    assert energies == sorted(energies)

    # 2. Verify silent breakdown (beats 64..96) was completely rejected!
    for lp in loops:
        assert not (lp.start_beat >= 64 and lp.end_beat <= 96), f"Silent breakdown leaked: {lp}"
        assert 0.0 <= lp.energy_score <= 1.0
        assert 0.0 <= lp.seam_score <= 1.0
        assert lp.bar_count in (4, 8, 16)

    # 3. Verify the lowest energy slot comes from the minimal Intro (beats 0..32)
    #    and the highest energy slot comes from the Full Drop (beats 96..128)
    assert loops[0].start_beat < 32
    assert loops[-1].start_beat >= 96


def test_bass_and_melody_extractors_order_minimal_to_peak(
    synthetic_track: SyntheticTrackBundle,
) -> None:
    for stem_type, stem_path in (
        ("bass", synthetic_track.bass_path),
        ("melody", synthetic_track.melody_path),
    ):
        y, sr = load_audio(stem_path, sr=22050, mono=True)
        loops = extract_instrumental_loops(
            audio=y,
            sr=sr,
            beatgrid=synthetic_track.beatgrid,
            track_id="trk_demo",
            stem_type=stem_type,
        )
        assert 2 <= len(loops) <= 8
        assert [lp.energy_score for lp in loops] == sorted(lp.energy_score for lp in loops)
        # Peak slot should be in the drop section (beats >= 96)
        assert loops[-1].start_beat >= 96


def test_purely_silent_stem_returns_no_loops(synthetic_track: SyntheticTrackBundle) -> None:
    sr = 22050
    silent = np.zeros(int(sr * 65.0), dtype=np.float32)
    loops = extract_instrumental_loops(
        audio=silent,
        sr=sr,
        beatgrid=synthetic_track.beatgrid,
        track_id="trk_silent",
        stem_type="drums",
    )
    assert loops == []
