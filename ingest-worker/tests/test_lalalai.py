"""Unit & integration tests for LALAL.AI API v1 cloud stem separation."""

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
from mashedup_ingest.lalalai import (
    LalalAiError,
    check_lalalai_connection,
    resolve_stem_config,
    separate_stems_lalalai,
)


def _wav_bytes(freq_hz: float, duration_sec: float = 0.25, sr: int = 44100) -> bytes:
    n = int(round(duration_sec * sr))
    t = np.linspace(0.0, duration_sec, n, endpoint=False, dtype=np.float32)
    wave = np.sin(2.0 * np.pi * freq_hz * t) * 0.35
    stereo = np.stack([wave, wave], axis=1)
    buf = io.BytesIO()
    sf.write(buf, stereo, sr, format="FLAC", subtype="PCM_24")
    return buf.getvalue()


class _FakeResponse:
    def __init__(
        self,
        status_code: int = 200,
        json_body: dict[str, Any] | None = None,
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


def test_resolve_stem_config_reads_db_and_env(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv("LALALAI_API_KEY", raising=False)
    monkeypatch.delenv("LALALAI_LICENSE_KEY", raising=False)
    monkeypatch.delenv("MASHEDUP_STEM_BACKEND", raising=False)
    monkeypatch.delenv("MASHEDUP_LALALAI_SPLITTER", raising=False)

    db_path = tmp_path / "settings.db"
    with LibraryDB(db_path) as db:
        db.set_setting(
            STEM_SEPARATOR_SETTINGS_KEY,
            json.dumps(
                {
                    "backend": "lalalai",
                    "lalalai_api_key": "lalal-key-from-db",
                    "lalalai_splitter": "perseus",
                    "lalalai_extraction_level": "clear_cut",
                    "lalalai_dereverb": True,
                }
            ),
        )
        resolved = resolve_stem_config(None, db=db)
        assert resolved.backend == "lalalai"
        assert resolved.lalalai_api_key == "lalal-key-from-db"
        assert resolved.lalalai_splitter == "perseus"
        assert resolved.lalalai_extraction_level == "clear_cut"
        assert resolved.lalalai_dereverb is True

        # Env key overrides DB key
        monkeypatch.setenv("LALALAI_API_KEY", "lalal-key-from-env")
        resolved_env = resolve_stem_config(None, db=db)
        assert resolved_env.lalalai_api_key == "lalal-key-from-env"

        # Explicit local CLI override beats DB backend="lalalai"
        resolved_local = resolve_stem_config(
            StemConfig(backend="local", backend_explicit=True),
            db=db,
        )
        assert resolved_local.backend == "local"


def test_check_lalalai_connection_empty_and_success(monkeypatch: pytest.MonkeyPatch) -> None:
    empty = check_lalalai_connection("")
    assert empty["ok"] is False
    assert empty["minutes_left"] is None

    def _fake_post(url: str, headers: dict[str, str], **kwargs: Any) -> _FakeResponse:
        assert url.endswith("/limits/minutes_left/")
        assert headers["X-License-Key"] == "test-key-123"
        return _FakeResponse(200, {"minutes_left": 10.0})

    monkeypatch.setattr("mashedup_ingest.lalalai.requests.post", _fake_post)
    ok_res = check_lalalai_connection("test-key-123")
    assert ok_res["ok"] is True
    assert ok_res["minutes_left"] == 10.0
    assert ok_res["estimated_tracks_3min"] == 1
    assert "10.0 min" in ok_res["message"]


def test_separate_stems_lalalai_andromeda_cascade(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    src_wav = tmp_path / "demo_song.wav"
    sf.write(str(src_wav), np.zeros((44100 // 4, 2), dtype=np.float32), 44100, subtype="PCM_16")

    stem_blobs = {
        "https://d.lalal.ai/vocals.flac": _wav_bytes(880.0),
        "https://d.lalal.ai/no_vocals.flac": _wav_bytes(440.0),
        "https://d.lalal.ai/drum.flac": _wav_bytes(60.0),
        "https://d.lalal.ai/no_drum.flac": _wav_bytes(220.0),
        "https://d.lalal.ai/bass.flac": _wav_bytes(110.0),
        "https://d.lalal.ai/no_bass.flac": _wav_bytes(550.0),
    }

    upload_counter = {"n": 0}
    deleted_ids: list[str] = []
    split_calls: list[dict[str, Any]] = []
    check_counts: dict[str, int] = {}

    def _fake_post(url: str, headers: dict[str, str], **kwargs: Any) -> _FakeResponse:
        assert headers["X-License-Key"] == "secret-lalal-key"
        if url.endswith("/limits/minutes_left/"):
            return _FakeResponse(200, {"minutes_left": 10.0})
        if url.endswith("/upload/"):
            upload_counter["n"] += 1
            assert "Content-Disposition" in headers
            return _FakeResponse(
                200,
                {
                    "id": f"src-{upload_counter['n']}",
                    "name": "demo_song.wav",
                    "size": 1024,
                    "duration": 120,
                    "expires": 9999999999,
                },
            )
        if url.endswith("/split/stem_separator/"):
            body = kwargs["json"]
            split_calls.append(body)
            stem = body["presets"]["stem"]
            return _FakeResponse(200, {"task_id": f"task-{stem}"})
        if url.endswith("/check/"):
            tid = kwargs["json"]["task_ids"][0]
            check_counts[tid] = check_counts.get(tid, 0) + 1
            if check_counts[tid] == 1:
                return _FakeResponse(200, {"result": {tid: {"status": "progress", "progress": 50}}})
            mapping = {
                "task-vocals": [
                    {"type": "stem", "label": "vocals", "url": "https://d.lalal.ai/vocals.flac"},
                    {"type": "back", "label": "no_vocals", "url": "https://d.lalal.ai/no_vocals.flac"},
                ],
                "task-drum": [
                    {"type": "stem", "label": "drum", "url": "https://d.lalal.ai/drum.flac"},
                    {"type": "back", "label": "no_drum", "url": "https://d.lalal.ai/no_drum.flac"},
                ],
                "task-bass": [
                    {"type": "stem", "label": "bass", "url": "https://d.lalal.ai/bass.flac"},
                    {"type": "back", "label": "no_bass", "url": "https://d.lalal.ai/no_bass.flac"},
                ],
            }
            return _FakeResponse(
                200,
                {"result": {tid: {"status": "success", "result": {"duration": 120, "tracks": mapping[tid]}}}},
            )
        if url.endswith("/delete/"):
            deleted_ids.append(kwargs["json"]["source_id"])
            return _FakeResponse(200, {})
        raise AssertionError(f"Unexpected POST url: {url}")

    def _fake_get(url: str, **kwargs: Any) -> _FakeResponse:
        return _FakeResponse(200, content=stem_blobs[url])

    monkeypatch.setattr("mashedup_ingest.lalalai.requests.post", _fake_post)
    monkeypatch.setattr("mashedup_ingest.lalalai.requests.get", _fake_get)
    monkeypatch.setattr("mashedup_ingest.lalalai.time.sleep", lambda _: None)

    progress_msgs: list[str] = []
    cfg = StemConfig(
        backend="lalalai",
        lalalai_api_key="secret-lalal-key",
        lalalai_splitter="andromeda",
        lalalai_dereverb=True,
        lalalai_poll_interval_sec=0.01,
    )
    paths = separate_stems_lalalai(
        audio_path=src_wav,
        track_id="trk_cascade",
        stems_cache_dir=tmp_path / "cache",
        config=cfg,
        progress_cb=progress_msgs.append,
    )

    assert paths.all_exist()
    assert [c["presets"]["stem"] for c in split_calls] == ["vocals", "drum", "bass"]
    assert split_calls[0]["presets"]["dereverb_enabled"] is True
    assert split_calls[0]["presets"]["splitter"] == "andromeda"
    assert deleted_ids == ["src-1", "src-2", "src-3"]
    assert any("50%" in m for m in progress_msgs)

    for stem_name in ("drums", "bass", "melody", "vocals"):
        info = sf.info(str(paths.path_for(stem_name)))
        assert info.format == "FLAC"
        assert info.samplerate == 44100
        assert info.channels == 2


def test_separate_stems_lalalai_multistem_and_insufficient_quota(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    src_wav = tmp_path / "house_track.wav"
    sf.write(str(src_wav), np.zeros((44100 // 4, 2), dtype=np.float32), 44100, subtype="PCM_16")

    stem_blobs = {
        "https://d.lalal.ai/m_vocals.flac": _wav_bytes(880.0),
        "https://d.lalal.ai/m_drum.flac": _wav_bytes(60.0),
        "https://d.lalal.ai/m_bass.flac": _wav_bytes(110.0),
        "https://d.lalal.ai/m_other.flac": _wav_bytes(550.0),
    }

    captured_multistem: dict[str, Any] = {}

    def _fake_post(url: str, headers: dict[str, str], **kwargs: Any) -> _FakeResponse:
        if url.endswith("/limits/minutes_left/"):
            return _FakeResponse(200, {"minutes_left": 10.0})
        if url.endswith("/upload/"):
            return _FakeResponse(
                200,
                {"id": "src-multi", "name": "house_track.wav", "size": 500, "duration": 180, "expires": 9999999999},
            )
        if url.endswith("/split/multistem/"):
            captured_multistem.update(kwargs["json"])
            return _FakeResponse(200, {"task_id": "task-multi"})
        if url.endswith("/check/"):
            return _FakeResponse(
                200,
                {
                    "result": {
                        "task-multi": {
                            "status": "success",
                            "result": {
                                "duration": 180,
                                "tracks": [
                                    {"type": "stem", "label": "vocals", "url": "https://d.lalal.ai/m_vocals.flac"},
                                    {"type": "stem", "label": "drum", "url": "https://d.lalal.ai/m_drum.flac"},
                                    {"type": "stem", "label": "bass", "url": "https://d.lalal.ai/m_bass.flac"},
                                    {"type": "back", "label": "no_multistem", "url": "https://d.lalal.ai/m_other.flac"},
                                ],
                            },
                        }
                    }
                },
            )
        if url.endswith("/delete/"):
            return _FakeResponse(200, {})
        raise AssertionError(f"Unexpected POST url: {url}")

    monkeypatch.setattr("mashedup_ingest.lalalai.requests.post", _fake_post)
    monkeypatch.setattr("mashedup_ingest.lalalai.requests.get", lambda url, **kw: _FakeResponse(200, content=stem_blobs[url]))

    paths = separate_stems_lalalai(
        audio_path=src_wav,
        track_id="trk_multi",
        stems_cache_dir=tmp_path / "cache",
        config=StemConfig(
            backend="lalalai",
            lalalai_api_key="secret-key",
            lalalai_splitter="perseus",
            lalalai_extraction_level="clear_cut",
        ),
    )
    assert paths.all_exist()
    assert captured_multistem["presets"]["stem_list"] == ["vocals", "drum", "bass"]
    assert captured_multistem["presets"]["splitter"] == "perseus"
    assert captured_multistem["presets"]["extraction_level"] == "clear_cut"
    assert captured_multistem["presets"]["dereverb_enabled"] is False

    # Insufficient minutes check: 5-minute track (needs 15 min) with only 10 min left
    def _fake_post_long(url: str, headers: dict[str, str], **kwargs: Any) -> _FakeResponse:
        if url.endswith("/limits/minutes_left/"):
            return _FakeResponse(200, {"minutes_left": 10.0})
        if url.endswith("/upload/"):
            return _FakeResponse(
                200,
                {"id": "src-long", "name": "long.wav", "size": 500, "duration": 300, "expires": 9999999999},
            )
        if url.endswith("/delete/"):
            return _FakeResponse(200, {})
        raise AssertionError(f"Should fail before split: {url}")

    monkeypatch.setattr("mashedup_ingest.lalalai.requests.post", _fake_post_long)
    with pytest.raises(LalalAiError, match="Insufficient LALAL.AI minutes"):
        separate_stems_lalalai(
            audio_path=src_wav,
            track_id="trk_long",
            stems_cache_dir=tmp_path / "cache",
            config=StemConfig(backend="lalalai", lalalai_api_key="secret-key", lalalai_splitter="perseus"),
        )


def test_cli_test_lalalai_json(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("LALALAI_API_KEY", "cli-test-key")
    monkeypatch.setattr(
        "mashedup_ingest.lalalai.requests.post",
        lambda url, headers, **kw: _FakeResponse(200, {"minutes_left": 10.0}),
    )
    runner = CliRunner()
    res = runner.invoke(app, ["test-lalalai", "--db", str(tmp_path / "lib.db"), "--json"])
    assert res.exit_code == 0, res.output
    payload = json.loads(res.output)
    assert payload["ok"] is True
    assert payload["minutes_left"] == 10.0
