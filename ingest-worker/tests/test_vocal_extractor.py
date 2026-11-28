"""Tests for lyric-aligned vocal hook & chop extraction."""

from __future__ import annotations

import numpy as np

from mashedup_ingest.audio_io import load_audio
from mashedup_ingest.config import VocalLoopConfig
from mashedup_ingest.models import BeatGrid, Section, WordToken
from mashedup_ingest.vocal_extractor import extract_vocal_loops
from mashedup_ingest.vocals import filter_hallucinated_words, parse_whisper_words
from tests.conftest import SyntheticTrackBundle


def test_vocal_extractor_word_gaps_pickup_and_lyric_labels(
    synthetic_track: SyntheticTrackBundle,
) -> None:
    vocals_y, sr = load_audio(synthetic_track.vocals_path, sr=22050, mono=True)
    cfg = VocalLoopConfig()
    loops = extract_vocal_loops(
        audio=vocals_y,
        sr=sr,
        beatgrid=synthetic_track.beatgrid,
        words=synthetic_track.words,
        track_id="trk_voc",
        config=cfg,
    )

    assert 1 <= len(loops) <= 8
    tol = cfg.word_boundary_tolerance_ms / 1000.0

    # 1. Hard constraint: NO loop may cut any word in half at its start (minus pickup) or end!
    for lp in loops:
        eff_start = lp.start_sec - (lp.pickup_ms / 1000.0)
        for w in synthetic_track.words:
            assert not (w.start_sec + tol < eff_start < w.end_sec - tol), (
                f"Loop {lp.label} cut mid-word '{w.text}' at start ({eff_start:.3f}s)"
            )
            assert not (w.start_sec + tol < lp.end_sec < w.end_sec - tol), (
                f"Loop {lp.label} cut mid-word '{w.text}' at end ({lp.end_sec:.3f}s)"
            )
        # Should NOT start right on Beat 68 where 'Unbreakable' straddles from -450ms to +450ms
        assert lp.start_beat != 68
        assert lp.lyrics_text is not None and len(lp.lyrics_text.strip()) > 0
        assert '"' in lp.label  # Auto-labeled with lyric snippet

    # 2. Catchy repeating hooks ('Feel the sun' and 'Hands up now') must be extracted
    all_lyrics = " | ".join((lp.lyrics_text or "").lower() for lp in loops)
    assert "feel the sun" in all_lyrics
    assert "hands up now" in all_lyrics

    # 3. Verify pickup-beat (anacrusis) detection works when Bar 8 hook is evaluated directly
    #    (keep only Bar 8 words so dedup selects the Bar 8 pickup delivery specifically)
    bar8_words = [w for w in synthetic_track.words if w.start_sec < 20.0]
    pickup_loops = extract_vocal_loops(
        audio=vocals_y,
        sr=sr,
        beatgrid=synthetic_track.beatgrid,
        words=bar8_words,
        track_id="trk_pickup",
        config=cfg,
    )
    bar8_hits = [lp for lp in pickup_loops if lp.start_beat == 32]
    assert bar8_hits, "Expected Bar 8 vocal hook to be extracted"
    assert 150.0 <= bar8_hits[0].pickup_ms <= 260.0
    assert "yeah" in (bar8_hits[0].lyrics_text or "").lower()


def test_vocal_extractor_silent_track_and_no_asr_fallback(
    synthetic_track: SyntheticTrackBundle,
) -> None:
    sr = 22050
    silent = np.zeros(int(sr * 65.0), dtype=np.float32)
    assert (
        extract_vocal_loops(silent, sr, synthetic_track.beatgrid, [], "trk_inst") == []
    )

    # Energy fallback when ASR words list is empty on an active vocal stem
    vocals_y, sr = load_audio(synthetic_track.vocals_path, sr=22050, mono=True)
    fallback_loops = extract_vocal_loops(vocals_y, sr, synthetic_track.beatgrid, [], "trk_noasr")
    assert len(fallback_loops) >= 1
    assert all(lp.stem_type == "vocals" for lp in fallback_loops)


def _synth_vocal_phrase(
    buf: np.ndarray,
    sr: int,
    t0: float,
    t1: float,
    f0: float = 330.0,
    amp: float = 0.55,
) -> None:
    s = max(0, int(round(t0 * sr)))
    e = min(len(buf), int(round(t1 * sr)))
    if e <= s + 32:
        return
    t = np.arange(e - s, dtype=np.float32) / sr
    env = np.sin(np.pi * np.linspace(0.0, 1.0, e - s, dtype=np.float32))
    sig = (
        0.55 * np.sin(2.0 * np.pi * f0 * t)
        + 0.30 * np.sin(2.0 * np.pi * 2.0 * f0 * t)
        + 0.15 * np.sin(2.0 * np.pi * 3.0 * f0 * t)
    ) * env
    buf[s:e] += amp * sig


def test_vocal_extractor_extracts_complete_16bar_chorus_and_repeatable_hooks() -> None:
    """Verify full 16-bar chorus extraction, coexisting repeatable hooks, and hallucination rejection."""
    sr = 22050
    bpm = 124.0
    beat_dur = 60.0 / bpm
    n_bars = 64
    n_beats = n_bars * 4
    beat_times = [round(i * beat_dur, 5) for i in range(n_beats + 1)]
    downbeats = list(range(0, n_beats + 1, 4))
    sections = [
        Section("intro", 0, 32, beat_times[0], beat_times[32]),
        Section("chorus", 32, 96, beat_times[32], beat_times[96]),
        Section("break", 96, 128, beat_times[96], beat_times[128]),
        Section("chorus", 128, 192, beat_times[128], beat_times[192]),
        Section("verse", 192, 224, beat_times[192], beat_times[224]),
        Section("outro", 224, 256, beat_times[224], beat_times[256]),
    ]
    bg = BeatGrid(beat_times=beat_times, downbeat_indices=downbeats, sections=sections, avg_bpm=bpm)
    y = np.zeros(int(round((beat_times[-1] + 0.5) * sr)), dtype=np.float32)
    words: list[WordToken] = []

    def add_bar_line(bar: int, text_words: list[str], f0: float, amp: float = 0.55) -> None:
        t0 = beat_times[bar * 4]
        step = (beat_dur * 3.2) / max(1, len(text_words))
        for idx, tok in enumerate(text_words):
            ws = t0 + 0.06 + idx * step
            we = ws + step * 0.78
            _synth_vocal_phrase(y, sr, ws, we, f0=f0 + idx * 15.0, amp=amp)
            words.append(WordToken(text=tok, start_sec=ws, end_sec=we, confidence=0.95))

    # Full 16-bar Chorus 1 (bars 8..23) & Chorus 2 (bars 32..47) with repeating chant bars
    chorus_lines = [
        ["Move", "your", "body"],
        ["All", "night", "long"],
        ["Feel", "the", "rhythm"],
        ["Make", "me", "strong"],
    ]
    for chorus_start, amp in ((8, 0.52), (32, 0.62)):
        for offset in range(16):
            line = chorus_lines[offset % 4]
            add_bar_line(chorus_start + offset, line, f0=310.0 + (offset % 4) * 35.0, amp=amp)

    # 8-bar verse vocal (bars 48..55)
    for offset in range(8):
        add_bar_line(48 + offset, ["Hold", "on", "tight", "now"], f0=260.0 + offset * 10.0, amp=0.45)

    # Whisper phantom "Thank you." hallucination on silent outro (bar 58)
    t_out = beat_times[58 * 4]
    words.append(WordToken(text="Thank", start_sec=t_out + 0.1, end_sec=t_out + 0.4, confidence=0.20))
    words.append(WordToken(text="you.", start_sec=t_out + 0.4, end_sec=t_out + 0.8, confidence=0.99))

    loops = extract_vocal_loops(y, sr, bg, words, "trk_chorus", VocalLoopConfig())
    assert 3 <= len(loops) <= 8

    # 1. Must extract the COMPLETE 16-bar chorus!
    bar_counts = [lp.bar_count for lp in loops]
    assert 16 in bar_counts, f"Expected a complete 16-bar chorus loop, got bar_counts={bar_counts}"
    chorus_16 = [lp for lp in loops if lp.bar_count == 16 and lp.section_label == "chorus"]
    assert chorus_16, "Expected a 16-bar chorus loop aligned to the chorus section"
    assert chorus_16[0].start_beat in (32, 128)

    # 2. Must also include repeatable 2b/4b hooks alongside the full chorus!
    assert any(lp.bar_count in (2, 4) for lp in loops), f"Expected repeatable 2b/4b hooks, got {bar_counts}"

    # 3. Never emit "Thank you." hallucination and enforce exact 4-beat bars
    for lp in loops:
        assert "thank you" not in lp.label.lower()
        assert (lp.end_beat - lp.start_beat) == lp.bar_count * 4


def test_whisper_hallucination_and_token_spam_filtering() -> None:
    sr = 16000
    y = np.zeros(sr * 12, dtype=np.float32)
    # Real vocal audio only at 4.0s..6.5s
    _synth_vocal_phrase(y, sr, 4.0, 6.5, f0=320.0, amp=0.5)

    raw = {
        "segments": [
            {
                "start": 0.5,
                "end": 1.2,
                "text": " Thank you.",
                "no_speech_prob": 0.1,
                "compression_ratio": 1.0,
                "avg_logprob": -0.3,
                "words": [
                    {"word": "Thank", "start": 0.5, "end": 0.8, "probability": 0.25},
                    {"word": "you.", "start": 0.8, "end": 1.2, "probability": 0.99},
                ],
            },
            {
                "start": 4.1,
                "end": 6.2,
                "text": " BAM BAM BAM I. I. I. I. I.",
                "no_speech_prob": 0.1,
                "compression_ratio": 1.6,
                "avg_logprob": -0.4,
                "words": [
                    {"word": "BAM", "start": 4.1, "end": 4.5, "probability": 0.85},
                    {"word": "BAM", "start": 4.6, "end": 5.0, "probability": 0.90},
                    {"word": "BAM", "start": 5.1, "end": 5.4, "probability": 0.88},
                    {"word": "I.", "start": 5.5, "end": 5.6, "probability": 0.80},
                    {"word": "I.", "start": 5.6, "end": 5.7, "probability": 0.85},
                    {"word": "I.", "start": 5.7, "end": 5.8, "probability": 0.90},
                    {"word": "I.", "start": 5.8, "end": 5.9, "probability": 0.92},
                    {"word": "I.", "start": 5.9, "end": 6.0, "probability": 0.95},
                ],
            },
        ]
    }

    parsed = parse_whisper_words(raw, audio=y, sr=sr)
    texts = [w.clean_text for w in parsed]
    assert texts == ["BAM", "BAM", "BAM"]

    # Also check filter_hallucinated_words directly on precomputed silent "Thank you."
    extra = filter_hallucinated_words(
        [
            WordToken("Thank", 8.0, 8.3, 0.9),
            WordToken("you.", 8.3, 8.7, 0.99),
            WordToken("BAM", 4.2, 4.6, 0.85),
        ],
        audio=y,
        sr=sr,
    )
    assert [w.clean_text for w in extra] == ["BAM"]


def test_vocal_extractor_hybrid_fallback_and_irregular_downbeat_regularization() -> None:
    """When Whisper misses most of a chorus and downbeats have mixed 2/4 strides, still extract clean 4/4 chorus & hooks."""
    sr = 22050
    bpm = 124.0
    beat_dur = 60.0 / bpm
    n_bars = 48
    n_beats = n_bars * 4
    beat_times = [round(i * beat_dur, 5) for i in range(n_beats + 1)]
    # Deliberately corrupt downbeats with mixed 2-beat and 4-beat strides (like raw beat-this output)
    bad_downbeats = list(range(0, 96, 2)) + list(range(96, n_beats + 1, 4))
    sections = [
        Section("intro", 0, 32, beat_times[0], beat_times[32]),
        Section("chorus", 32, 96, beat_times[32], beat_times[96]),
        Section("break", 96, 128, beat_times[96], beat_times[128]),
        Section("chorus", 128, 192, beat_times[128], beat_times[192]),
    ]
    bg = BeatGrid(beat_times=beat_times, downbeat_indices=bad_downbeats, sections=sections, avg_bpm=bpm)
    y = np.zeros(int(round((beat_times[-1] + 0.5) * sr)), dtype=np.float32)

    # Loud repeating 16-bar vocals in Chorus 1 (bars 8..23) & Chorus 2 (bars 32..47)
    for c_start in (8, 32):
        for off in range(16):
            t0 = beat_times[(c_start + off) * 4]
            _synth_vocal_phrase(y, sr, t0 + 0.05, t0 + beat_dur * 3.1, f0=340.0 + (off % 4) * 40.0, amp=0.58)

    # Whisper ONLY caught one 1-bar chant "BAM BAM BAM" at bar 32, missing everything else!
    t_c2 = beat_times[32 * 4]
    sparse_words = [
        WordToken("BAM", t_c2 + 0.08, t_c2 + 0.40, 0.85),
        WordToken("BAM", t_c2 + 0.55, t_c2 + 0.88, 0.90),
        WordToken("BAM", t_c2 + 1.05, t_c2 + 1.40, 0.88),
    ]

    loops = extract_vocal_loops(y, sr, bg, sparse_words, "trk_bam", VocalLoopConfig())
    assert len(loops) >= 3
    # Every extracted loop MUST have clean 4-beat musical bar counts (never 10 beats for 4b!)
    for lp in loops:
        assert (lp.end_beat - lp.start_beat) == lp.bar_count * 4
    # Must extract a full 16-bar chorus AND preserve the BAM chant
    assert any(lp.bar_count == 16 for lp in loops)
    assert any("bam" in (lp.lyrics_text or "").lower() for lp in loops)
