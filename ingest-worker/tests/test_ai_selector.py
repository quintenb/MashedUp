"""Unit & integration tests for OpenRouter multimodal AI sample selection."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest
from typer.testing import CliRunner

from mashedup_ingest.ai_selector import (
    check_openrouter_connection,
    encode_track_for_openrouter,
    parse_json_response,
    resolve_ai_selector_config,
    select_loops_with_openrouter,
)
from mashedup_ingest.cli import app
from mashedup_ingest.config import (
    AI_SELECTOR_SETTINGS_KEY,
    AISelectorConfig,
    BeatGridConfig,
    PipelineConfig,
    VocalLoopConfig,
)
from mashedup_ingest.db import LibraryDB
from mashedup_ingest.models import BeatGrid, Section
from mashedup_ingest.pipeline import reselect_track_loops, run_ingest_pipeline
from mashedup_ingest.stems import load_preseparated_stems
from tests.conftest import SyntheticTrackBundle


def _make_beatgrid(n_bars: int = 16, bpm: float = 124.0) -> BeatGrid:
    beat_dur = 60.0 / bpm
    n_beats = n_bars * 4
    beat_times = [round(i * beat_dur, 5) for i in range(n_beats + 1)]
    downbeats = list(range(0, n_beats + 1, 4))
    sections = [
        Section("intro", 0, 16, beat_times[0], beat_times[16]),
        Section("verse", 16, 32, beat_times[16], beat_times[32]),
        Section("chorus", 32, 48, beat_times[32], beat_times[48]),
        Section("drop", 48, 64, beat_times[48], beat_times[64]),
    ]
    return BeatGrid(
        beat_times=beat_times,
        downbeat_indices=downbeats,
        sections=sections,
        avg_bpm=bpm,
        is_variable_bpm=False,
    )


def test_parse_json_response_handles_fences_and_prose() -> None:
    raw = 'Here is the analysis:\n```json\n{"sections": [], "loops": {"drums": []}}\n```\nEnjoy!'
    parsed = parse_json_response(raw)
    assert parsed == {"sections": [], "loops": {"drums": []}}


def test_resolve_ai_selector_config_reads_db_and_env(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv("OPENROUTER_API_KEY", raising=False)
    monkeypatch.delenv("MASHEDUP_OPENROUTER_MODEL", raising=False)
    db_path = tmp_path / "settings.db"
    with LibraryDB(db_path) as db:
        db.set_setting(
            AI_SELECTOR_SETTINGS_KEY,
            json.dumps(
                {
                    "enabled": True,
                    "api_key": "sk-or-from-db",
                    "model": "google/gemini-2.5-pro",
                    "update_sections": False,
                }
            ),
        )
        resolved = resolve_ai_selector_config(None, db=db)
        assert resolved.enabled is True
        assert resolved.api_key == "sk-or-from-db"
        assert resolved.model == "google/gemini-2.5-pro"
        assert resolved.update_sections is False

        # Env var overrides DB key
        monkeypatch.setenv("OPENROUTER_API_KEY", "sk-or-from-env")
        resolved_env = resolve_ai_selector_config(None, db=db)
        assert resolved_env.api_key == "sk-or-from-env"

        # Explicit disabled overrides DB enabled=True
        resolved_off = resolve_ai_selector_config(AISelectorConfig(enabled=False), db=db)
        assert resolved_off.enabled is False


def test_encode_track_for_openrouter(synthetic_track: SyntheticTrackBundle) -> None:
    stems = load_preseparated_stems(synthetic_track.stems_dir)
    b64, fmt = encode_track_for_openrouter(synthetic_track.mix_path, stems)
    assert fmt in {"mp3", "wav"}
    assert len(b64) > 500


def test_select_loops_with_openrouter_grounds_snaps_and_filters_silent(
    synthetic_track: SyntheticTrackBundle,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    stems = load_preseparated_stems(synthetic_track.stems_dir)
    bg = synthetic_track.beatgrid

    captured_request: dict[str, Any] = {}

    def _fake_call(
        api_key: str,
        model: str,
        base_url: str,
        prompt_text: str,
        audio_b64: str,
        audio_format: str = "mp3",
        timeout_sec: float = 120.0,
    ) -> tuple[dict[str, Any], dict[str, Any]]:
        captured_request["model"] = model
        captured_request["prompt"] = prompt_text
        captured_request["audio_format"] = audio_format
        captured_request["audio_len"] = len(audio_b64)
        return (
            {
                "sections": [
                    {"label": "intro", "start_bar": 0, "end_bar": 8},
                    {"label": "chorus", "start_bar": 8, "end_bar": 16},
                    {"label": "break", "start_bar": 16, "end_bar": 24},
                    {"label": "drop", "start_bar": 24, "end_bar": 32},
                ],
                "loops": {
                    "drums": [
                        {"start_bar": 0, "bar_count": 4, "label": "Kick Intro", "energy": 0.25},
                        # Break bars 16..20 have silent drums -> must be rejected!
                        {"start_bar": 18, "bar_count": 4, "label": "Silent Break Drums", "energy": 0.1},
                        {"start_bar": 24, "bar_count": 8, "label": "Full Drop Groove · 8b", "energy": 0.95},
                    ],
                    "bass": [
                        {"start_bar": 0, "bar_count": 4, "label": "Warm Sub Bass", "energy": 0.35},
                        {"start_bar": 24, "bar_count": 8, "label": "Driving Drop Bass", "energy": 0.92},
                    ],
                    "melody": [
                        {"start_bar": 0, "bar_count": 8, "label": "Warm Synth Pad", "energy": 0.40},
                        {"start_bar": 24, "bar_count": 8, "label": "Peak Synth Hook", "energy": 0.95},
                    ],
                    "vocals": [
                        # Bar 0..4 vocals are silent -> must be rejected!
                        {"start_bar": 0, "bar_count": 4, "label": "Silent Intro Vocal", "energy": 0.1},
                        {
                            "start_bar": 8,
                            "bar_count": 8,
                            "label": "Chorus: Feel The Sun",
                            "lyrics_text": "Feel the sun all night",
                            "energy": 0.78,
                        },
                        {
                            "start_bar": 24,
                            "bar_count": 8,
                            "label": "Drop Hook: Feel The Sun",
                            "lyrics_text": "Feel the sun all night",
                            "energy": 0.95,
                        },
                    ],
                },
            },
            {"prompt_tokens": 1234, "completion_tokens": 256},
        )

    monkeypatch.setattr("mashedup_ingest.ai_selector.call_openrouter_audio_selector", _fake_call)

    res = select_loops_with_openrouter(
        audio_path=synthetic_track.mix_path,
        stems=stems,
        beatgrid=bg,
        track_id="track_test",
        title="Demo Track",
        artist="Test Artist",
        musical_key="A minor",
        camelot_key="8A",
        words=synthetic_track.words,
        ai_config=AISelectorConfig(enabled=True, api_key="sk-or-test", model="google/gemini-2.5-flash"),
    )

    assert captured_request["model"] == "google/gemini-2.5-flash"
    assert "BEATGRID BAR MAP" in captured_request["prompt"]
    assert captured_request["audio_len"] > 100
    assert len(res.sections) == 4
    assert res.sections[0].label == "intro"
    assert res.sections[3].label == "drop"

    by_stem: dict[str, list[Any]] = {}
    for lp in res.loops:
        by_stem.setdefault(lp.stem_type, []).append(lp)

    # Silent break drums & silent intro vocals should be rejected!
    assert len(by_stem["drums"]) == 2
    assert by_stem["drums"][0].label == "Kick Intro · 4b"
    assert by_stem["drums"][1].label == "Full Drop Groove · 8b"  # No duplicate "· 8b · 8b"
    assert by_stem["drums"][0].energy_score < by_stem["drums"][1].energy_score

    # Every loop is snapped cleanly to 4-beat bars
    for lp in res.loops:
        assert (lp.end_beat - lp.start_beat) == lp.bar_count * 4
        assert 0.0 <= lp.energy_score <= 1.0
        assert 0.0 <= lp.seam_score <= 1.0

    assert len(by_stem["vocals"]) == 2
    assert all("Silent" not in lp.label for lp in by_stem["vocals"])
    assert any("Feel the sun" in (lp.lyrics_text or "") for lp in by_stem["vocals"])


def test_pipeline_and_reselect_with_openrouter_and_cli(
    synthetic_track: SyntheticTrackBundle,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    db_path = tmp_path / "library.db"
    cfg = PipelineConfig(
        db_path=db_path,
        stems_cache_dir=tmp_path / "stems_cache",
        report_dir=tmp_path / "reports",
        beatgrid=BeatGridConfig(use_djay_beatgrid=False, use_beat_this=False, use_allin1=False),
        vocal_loops=VocalLoopConfig(skip_asr=True),
        ai_selector=AISelectorConfig(enabled=False),
    )

    # First run heuristic ingest so track + beatgrid exist in SQLite
    initial = run_ingest_pipeline(
        audio_path=synthetic_track.mix_path,
        config=cfg,
        preseparated_stems_dir=synthetic_track.stems_dir,
        precomputed_words=synthetic_track.words,
        generate_report=False,
    )
    track_id = initial.track.id

    # Replace librosa's synthetic beatgrid with the fixture's exact ground-truth beatgrid
    with LibraryDB(db_path) as db:
        db.save_beatgrid(track_id, synthetic_track.beatgrid)

    # Mock OpenRouter response and run fast `reselect_track_loops`
    def _fake_call(*args: Any, **kwargs: Any) -> tuple[dict[str, Any], dict[str, Any]]:
        return (
            {
                "sections": [
                    {"label": "intro", "start_bar": 0, "end_bar": 8},
                    {"label": "drop", "start_bar": 8, "end_bar": 32},
                ],
                "loops": {
                    "drums": [{"start_bar": 0, "bar_count": 4, "label": "AI Kick Loop", "energy": 0.4}],
                    "bass": [{"start_bar": 8, "bar_count": 4, "label": "AI Bassline", "energy": 0.8}],
                    "melody": [{"start_bar": 8, "bar_count": 4, "label": "AI Synth Lead", "energy": 0.9}],
                    "vocals": [
                        {
                            "start_bar": 8,
                            "bar_count": 8,
                            "label": "AI Vocal Hook",
                            "lyrics_text": "Feel the sun all night",
                            "energy": 0.85,
                        }
                    ],
                },
            },
            {"prompt_tokens": 500, "completion_tokens": 120},
        )

    monkeypatch.setattr("mashedup_ingest.ai_selector.call_openrouter_audio_selector", _fake_call)
    monkeypatch.setenv("OPENROUTER_API_KEY", "sk-or-test-key")

    reselect_cfg = PipelineConfig(
        db_path=db_path,
        vocal_loops=VocalLoopConfig(skip_asr=True),
        ai_selector=AISelectorConfig(enabled=True, model="google/gemini-2.5-flash"),
    )
    res = reselect_track_loops(
        track_id=track_id,
        config=reselect_cfg,
        use_ai=True,
        precomputed_words=synthetic_track.words,
    )
    assert res.backend == "openrouter:google/gemini-2.5-flash"
    assert res.loop_count == 4
    assert res.sections_updated == 2

    with LibraryDB(db_path) as db:
        loops = db.get_loops(track_id)
        labels = {lp.label for lp in loops}
        assert "AI Kick Loop · 4b" in labels
        assert "AI Vocal Hook · 8b" in labels

    # CLI smoke test for `reselect --json`
    runner = CliRunner()
    cli_res = runner.invoke(
        app,
        ["reselect", track_id, "--db", str(db_path), "--skip-vocals-asr", "--json"],
    )
    assert cli_res.exit_code == 0, cli_res.output
    parsed = json.loads(cli_res.output)
    assert parsed["track_id"] == track_id
    assert parsed["backend"] == "openrouter:google/gemini-2.5-flash"
    assert parsed["loop_count"] == 4


def test_check_openrouter_connection_rejects_empty_key() -> None:
    res = check_openrouter_connection("", "google/gemini-2.5-flash")
    assert res["ok"] is False
    assert "No OpenRouter API key" in res["message"]
