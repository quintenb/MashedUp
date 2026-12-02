"""Unit & integration tests for Music.ai (Moises Developer API v1) cloud stem separation."""

from __future__ import annotations

import io
import json
from pathlib import Path
from typing import Any

import numpy as np
import pytest
import soundfile as sf
from typer.testing import CliRunner

from mashedup_ingest.cli import app
from mashedup_ingest.config import (
    STEM_SEPARATOR_SETTINGS_KEY,
    StemConfig,
)
from mashedup_ingest.db import LibraryDB
from mashedup_ingest.lalalai import resolve_stem_config
from mashedup_ingest.musicai import (
    MusicAiError,
    check_musicai_connection,
    map_result_stems,
    separate_stems_musicai,
)


def _flac_bytes(freq_hz: float, duration_sec: float = 0.25, sr: int = 44100) -> bytes:
    n = int(round(duration_sec * sr))
    t = np.linspace(0.0, duration_sec, n, endpoint=False, dtype=np.float32)
    wave = np.sin(2.0 * np.pi * freq_hz * t) * 0.3
    stereo = np.stack([wave, wave], axis=1)
    buf = io.BytesIO()
    sf.write(buf, stereo, sr, format="FLAC", subtype="PCM_24")
    return buf.getvalue()


class _FakeResponse:
    def __init__(
        self,
        status_code: int = 200,
        json_body: Any = None,
        content: bytes = b"",
    ) -> None:
        self.status_code = status_code
        self._json_body = json_body
        self._content = content
        self.text = json.dumps(json_body) if json_body is not None else content.decode("utf-8", errors="ignore")

    def json(self) -> Any:
        if self._json_body is None:
            raise ValueError("No JSON body")
        return self._json_body

    def iter_content(self, chunk_size: int = 65536):
        yield self._content

    def __enter__(self) -> _FakeResponse:
        return self

    def __exit__(self, *args: Any) -> None:
        return None


def test_resolve_stem_config_musicai_db_and_env(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv("MUSICAI_API_KEY", raising=False)
    monkeypatch.delenv("MUSIC_AI_API_KEY", raising=False)
    monkeypatch.delenv("MASHEDUP_STEM_BACKEND", raising=False)
    monkeypatch.delenv("MASHEDUP_MUSICAI_WORKFLOW", raising=False)

    db_path = tmp_path / "settings.db"
    with LibraryDB(db_path) as db:
        db.set_setting(
            STEM_SEPARATOR_SETTINGS_KEY,
            json.dumps(
                {
                    "backend": "musicai",
                    "musicai_api_key": "mai-key-from-db",
                    "musicai_workflow": "my-4-stem-split",
                }
            ),
        )
        resolved = resolve_stem_config(None, db=db)
        assert resolved.backend == "musicai"
        assert resolved.musicai_api_key == "mai-key-from-db"
        assert resolved.musicai_workflow == "my-4-stem-split"

        # Env key & workflow override DB values
        monkeypatch.setenv("MUSICAI_API_KEY", "mai-key-from-env")
        monkeypatch.setenv("MASHEDUP_MUSICAI_WORKFLOW", "env-6-stem-split")
        resolved_env = resolve_stem_config(None, db=db)
        assert resolved_env.musicai_api_key == "mai-key-from-env"
        assert resolved_env.musicai_workflow == "env-6-stem-split"

        # Explicit local CLI override beats DB backend="musicai"
        resolved_local = resolve_stem_config(
            StemConfig(backend="local", backend_explicit=True),
            db=db,
        )
        assert resolved_local.backend == "local"


def test_check_musicai_connection_empty_auth_and_workflows(monkeypatch: pytest.MonkeyPatch) -> None:
    empty = check_musicai_connection("")
    assert empty["ok"] is False
    assert empty["available_workflows"] == []

    def _fake_get(url: str, headers: dict[str, str], **kwargs: Any) -> _FakeResponse:
        assert headers["Authorization"] == "test-mai-key"
        if url.endswith("/application"):
            return _FakeResponse(200, {"id": "app-1", "name": "MashedUp Dev"})
        if url.endswith("/workflow"):
            return _FakeResponse(
                200,
                {
                    "items": [
                        {"slug": "music-ai/stems-vocals-accompaniment", "name": "Vocals & Accompaniment"},
                        {"slug": "my-4-stems", "name": "4-Stem Split (Drums/Bass/Vocals/Other)"},
                    ]
                },
            )
        raise AssertionError(f"Unexpected GET {url}")

    monkeypatch.setattr("mashedup_ingest.musicai.requests.get", _fake_get)
    res = check_musicai_connection("Bearer test-mai-key", workflow="my-4-stems")
    assert res["ok"] is True
    assert res["application_name"] == "MashedUp Dev"
    assert res["workflow_found"] is True
    assert len(res["available_workflows"]) == 2
    assert "verified" in res["message"]

    # Without a workflow specified, recommends the 4-stem workflow (not 2-stem accompaniment)
    res_auto = check_musicai_connection("test-mai-key", workflow="")
    assert res_auto["ok"] is True
    assert "my-4-stems" in res_auto["message"]


def test_map_result_stems_supports_3stem_4stem_6stem_and_rejects_2stem() -> None:
    # 3-stem workflow with Instrumental
    three_inst = map_result_stems(
        {
            "Vocals": "https://cdn.music.ai/vocals.wav",
            "Drums": "https://cdn.music.ai/drums.wav",
            "Instrumental": "https://cdn.music.ai/inst.wav",
        }
    )
    assert len(three_inst["vocals"]) == 1
    assert len(three_inst["drums"]) == 1
    assert len(three_inst["instrumental"]) == 1

    # 3-stem workflow with No Drums
    three_nodrums = map_result_stems(
        {
            "Vocals": "https://cdn.music.ai/vocals.wav",
            "Drums": "https://cdn.music.ai/drums.wav",
            "No Drums": "https://cdn.music.ai/no_drums.wav",
        }
    )
    assert len(three_nodrums["drums"]) == 1
    assert [k for k, _ in three_nodrums["instrumental"]] == ["No Drums"]

    # 4-stem workflow (also ignores extra `Instrumental` / `No Drums` so no double-summing!)
    four = map_result_stems(
        {
            "Vocals": "https://cdn.music.ai/vocals.wav",
            "Drums": "https://cdn.music.ai/drums.wav",
            "Bass": "https://cdn.music.ai/bass.wav",
            "Other": "https://cdn.music.ai/other.wav",
            "Instrumental": "https://cdn.music.ai/inst_dup.wav",
        }
    )
    assert len(four["vocals"]) == 1
    assert len(four["drums"]) == 1
    assert {k for k, _ in four["instrumental"]} == {"Bass", "Other"}

    # 6-stem workflow
    six = map_result_stems(
        {
            "lead_vocals": "https://cdn.music.ai/lead.wav",
            "backing_vocals": "https://cdn.music.ai/bg.wav",
            "drums": "https://cdn.music.ai/drums.wav",
            "bass": "https://cdn.music.ai/bass.wav",
            "guitar": "https://cdn.music.ai/guitar.wav",
            "piano": "https://cdn.music.ai/piano.wav",
            "other": "https://cdn.music.ai/other.wav",
        }
    )
    assert len(six["vocals"]) == 2
    assert len(six["instrumental"]) == 4

    # 2-stem workflow missing drums must be rejected
    with pytest.raises(MusicAiError, match="missing: drums"):
        map_result_stems(
            {
                "vocals": "https://cdn.music.ai/vocals.wav",
                "accompaniments": "https://cdn.music.ai/acc.wav",
            }
        )


def test_separate_stems_musicai_end_to_end_6stem_and_cleanup(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    src_wav = tmp_path / "song.wav"
    sf.write(str(src_wav), np.zeros((11025, 2), dtype=np.float32), 44100, subtype="PCM_16")
    cache_dir = tmp_path / "stems_cache"

    stem_blobs = {
        "https://cdn.music.ai/vocals.flac": _flac_bytes(880.0),
        "https://cdn.music.ai/drums.flac": _flac_bytes(110.0),
        "https://cdn.music.ai/bass.flac": _flac_bytes(55.0),
        "https://cdn.music.ai/guitar.flac": _flac_bytes(330.0),
        "https://cdn.music.ai/piano.flac": _flac_bytes(440.0),
        "https://cdn.music.ai/other.flac": _flac_bytes(660.0),
    }

    poll_calls = 0
    uploaded_bytes = bytearray()
    deleted_jobs: list[str] = []

    def _fake_get(url: str, headers: dict[str, str] | None = None, **kwargs: Any) -> _FakeResponse:
        nonlocal poll_calls
        if url in stem_blobs:
            return _FakeResponse(200, content=stem_blobs[url])
        assert headers and headers["Authorization"] == "mai-secret"
        if url.endswith("/upload"):
            return _FakeResponse(
                200,
                {
                    "uploadUrl": "https://storage.googleapis.com/upload/signed-1",
                    "downloadUrl": "https://storage.googleapis.com/download/signed-1",
                },
            )
        if url.endswith("/job/job-42"):
            poll_calls += 1
            if poll_calls == 1:
                return _FakeResponse(200, {"id": "job-42", "status": "STARTED"})
            return _FakeResponse(
                200,
                {
                    "id": "job-42",
                    "status": "SUCCEEDED",
                    "result": {
                        "vocals": "https://cdn.music.ai/vocals.flac",
                        "drums": "https://cdn.music.ai/drums.flac",
                        "bass": "https://cdn.music.ai/bass.flac",
                        "guitar": "https://cdn.music.ai/guitar.flac",
                        "piano": "https://cdn.music.ai/piano.flac",
                        "other": "https://cdn.music.ai/other.flac",
                    },
                },
            )
        raise AssertionError(f"Unexpected GET {url}")

    def _fake_put(url: str, headers: dict[str, str], data: Any, **kwargs: Any) -> _FakeResponse:
        assert url == "https://storage.googleapis.com/upload/signed-1"
        assert "Authorization" not in headers
        assert headers["Content-Type"] == "audio/wav"
        uploaded_bytes.extend(data.read())
        return _FakeResponse(200)

    def _fake_post(url: str, headers: dict[str, str], json: dict[str, Any], **kwargs: Any) -> _FakeResponse:
        assert url.endswith("/job")
        assert headers["Authorization"] == "mai-secret"
        assert json["workflow"] == "my-6-stem"
        assert json["params"]["inputUrl"] == "https://storage.googleapis.com/download/signed-1"
        return _FakeResponse(200, {"id": "job-42"})

    def _fake_delete(url: str, headers: dict[str, str], **kwargs: Any) -> _FakeResponse:
        assert headers["Authorization"] == "mai-secret"
        deleted_jobs.append(url)
        return _FakeResponse(200)

    monkeypatch.setattr("mashedup_ingest.musicai.requests.get", _fake_get)
    monkeypatch.setattr("mashedup_ingest.lalalai.requests.get", _fake_get)
    monkeypatch.setattr("mashedup_ingest.musicai.requests.put", _fake_put)
    monkeypatch.setattr("mashedup_ingest.musicai.requests.post", _fake_post)
    monkeypatch.setattr("mashedup_ingest.musicai.requests.delete", _fake_delete)

    paths = separate_stems_musicai(
        audio_path=src_wav,
        track_id="trk_musicai_1",
        stems_cache_dir=cache_dir,
        config=StemConfig(
            backend="musicai",
            musicai_api_key="mai-secret",
            musicai_workflow="my-6-stem",
            musicai_poll_interval_sec=0.01,
        ),
    )

    assert paths.all_exist()
    assert len(uploaded_bytes) > 0
    assert poll_calls == 2
    assert len(deleted_jobs) == 1 and deleted_jobs[0].endswith("/job/job-42")
    for stem_path in (paths.drums, paths.instrumental, paths.vocals):
        info = sf.info(str(stem_path))
        assert info.samplerate == 44100
        assert info.channels == 2
        assert info.format == "FLAC"


def test_cli_test_musicai_json(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    db_path = tmp_path / "cli.db"
    monkeypatch.setenv("MUSICAI_API_KEY", "cli-mai-key")

    def _fake_check(api_key: str, workflow: str = "", base_url: str = "") -> dict[str, Any]:
        assert api_key == "cli-mai-key"
        assert workflow == "custom-4-stem"
        return {
            "ok": True,
            "application_name": "CLI App",
            "workflow": workflow,
            "workflow_found": True,
            "available_workflows": [{"slug": "custom-4-stem", "name": "4 Stem"}],
            "message": "Connected (CLI App)",
        }

    monkeypatch.setattr("mashedup_ingest.cli.check_musicai_connection", _fake_check)
    runner = CliRunner()
    res = runner.invoke(
        app,
        ["test-musicai", "--db", str(db_path), "--workflow", "custom-4-stem", "--json"],
    )
    assert res.exit_code == 0, res.output
    parsed = json.loads(res.stdout)
    assert parsed["ok"] is True
    assert parsed["workflow_found"] is True


def test_cli_analyze_emits_unwrapped_error_line_on_musicai_error(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    audio_file = tmp_path / "song.wav"
    sf.write(str(audio_file), np.zeros((4410, 2), dtype=np.float32), 44100, subtype="PCM_16")
    db_path = tmp_path / "cli_err.db"

    expected_msg = (
        "No Music.ai workflow slug configured and no 4-stem/6-stem workflow could be "
        "auto-detected (available: none found). Create a 4-stem or 6-stem workflow "
        "in Music.ai Studio and set its slug in Settings."
    )

    def _boom(**kwargs: Any) -> Any:
        raise MusicAiError(expected_msg)

    monkeypatch.setattr("mashedup_ingest.cli.run_ingest_pipeline", _boom)
    runner = CliRunner()
    res = runner.invoke(
        app,
        ["analyze", str(audio_file), "--db", str(db_path), "--no-report"],
    )
    assert res.exit_code == 1
    combined = res.stderr if hasattr(res, "stderr") and res.stderr else res.output
    assert f"ERROR: {expected_msg}" in combined
