"""End-to-end pipeline, HTML audition report, and CLI integration tests."""

from __future__ import annotations

from pathlib import Path
import shutil
import subprocess

import pytest
import soundfile as sf
from typer.testing import CliRunner

from mashedup_ingest.audio_io import ensure_soundfile_readable
from mashedup_ingest.cli import app
from mashedup_ingest.config import BeatGridConfig, PipelineConfig, VocalLoopConfig
from mashedup_ingest.db import LibraryDB
from mashedup_ingest.pipeline import run_ingest_pipeline
from tests.conftest import SyntheticTrackBundle


def test_end_to_end_pipeline_db_and_html_report(
    synthetic_track: SyntheticTrackBundle,
    tmp_path: Path,
) -> None:
    db_path = tmp_path / "data" / "library.db"
    report_dir = tmp_path / "reports"

    cfg = PipelineConfig(
        db_path=db_path,
        stems_cache_dir=tmp_path / "stems_cache",
        report_dir=report_dir,
        beatgrid=BeatGridConfig(use_djay_beatgrid=False, use_beat_this=False, use_allin1=False),
        vocal_loops=VocalLoopConfig(skip_asr=True),
        export_report_clips=True,
    )

    result = run_ingest_pipeline(
        audio_path=synthetic_track.mix_path,
        config=cfg,
        preseparated_stems_dir=synthetic_track.stems_dir,
        precomputed_words=synthetic_track.words,
        generate_report=True,
        skip_loops=False,
    )

    # 1. Verify analysis result & all 3 stem columns produced loops
    assert result.track.analysis_status == "ready"
    assert result.key.camelot_key in {"8A", "8B"}
    grouped = result.loops_by_stem()
    for stem in ("drums", "instrumental", "vocals"):
        assert len(grouped[stem]) >= 1, f"Expected loops for {stem}"

    # 2. Verify SQLite persistence + FTS5 lyric search
    with LibraryDB(db_path) as db:
        t = db.get_track(result.track.id)
        assert t is not None
        assert t.analysis_status == "ready"
        bg = db.get_beatgrid(result.track.id)
        assert bg is not None and len(bg.beat_times) > 40
        hits = db.search_lyrics("sun")
        assert len(hits) >= 1

    # 3. Verify HTML audition report & sliced WAV audio clips
    assert result.report_path is not None and result.report_path.is_file()
    html_text = result.report_path.read_text(encoding="utf-8")
    assert "MashedUp Audition" in html_text
    assert result.key.camelot_key in html_text
    assert "<audio " in html_text
    assert "DRUMS" in html_text and "INSTRUMENTAL" in html_text and "VOCALS" in html_text
    assert "#f59e0b" in html_text

    clips_dir = result.report_path.parent / "clips"
    wav_files = list(clips_dir.glob("*.wav"))
    assert len(wav_files) == len(result.loops)
    assert all(p.stat().st_size > 1024 for p in wav_files)


def test_cli_commands_smoke(
    synthetic_track: SyntheticTrackBundle,
    tmp_path: Path,
) -> None:
    runner = CliRunner()

    # env-check
    res_env = runner.invoke(app, ["env-check"])
    assert res_env.exit_code == 0
    assert "Apple Silicon" in res_env.output

    # analyze using pre-separated stems & fast local mode
    db_path = tmp_path / "cli.db"
    report_dir = tmp_path / "cli_reports"
    res_an = runner.invoke(
        app,
        [
            "analyze",
            str(synthetic_track.mix_path),
            "--db",
            str(db_path),
            "--report-dir",
            str(report_dir),
            "--stems-dir",
            str(synthetic_track.stems_dir),
            "--no-djay-beatgrid",
            "--no-beat-this",
            "--no-allin1",
            "--skip-vocals-asr",
        ],
    )
    assert res_an.exit_code == 0, res_an.output
    assert "Audition Report:" in res_an.output

    # list tracks
    res_list = runner.invoke(app, ["list", "--db", str(db_path)])
    assert res_list.exit_code == 0
    assert "demo_track" in res_list.output


def test_ensure_soundfile_readable_transcodes_m4a(
    synthetic_track: SyntheticTrackBundle,
    tmp_path: Path,
) -> None:
    # Native WAV returns itself untouched
    same = ensure_soundfile_readable(synthetic_track.mix_path, tmp_path / "noop")
    assert same == synthetic_track.mix_path

    ffmpeg = shutil.which("ffmpeg")
    if not ffmpeg:
        pytest.skip("ffmpeg not installed")

    m4a_path = tmp_path / "sample.m4a"
    subprocess.run(
        [ffmpeg, "-y", "-v", "error", "-i", str(synthetic_track.mix_path), "-t", "2", "-c:a", "aac", str(m4a_path)],
        check=True,
    )
    decoded = ensure_soundfile_readable(m4a_path, tmp_path / "decoded", sample_rate=44100)
    assert decoded != m4a_path
    assert decoded.suffix == ".wav"
    info = sf.info(str(decoded))
    assert info.samplerate == 44100
    assert info.frames > 44100
