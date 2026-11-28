"""LALAL.AI API v1 cloud stem separation client for MashedUp.

Supports two 4-stem separation strategies (both produce phase-coherent drums, bass,
melody, and vocals at 3× track duration cost):

1. **Andromeda Cascade (`andromeda` / `auto`)** via `/api/v1/split/stem_separator/`:
   - Pass 1: Original -> `vocals` + `no_vocals` (supports optional `dereverb_enabled`)
   - Pass 2: `no_vocals` -> `drum` + `no_drum`
   - Pass 3: `no_drum` -> `bass` + `no_bass` (`melody`)
   Uses LALAL.AI's newest Andromeda (v6) model for every stem.

2. **Single-Pass Multistem (`perseus`, `orion`, `phoenix`)** via `/api/v1/split/multistem/`:
   - Single upload + single split task extracting `["vocals", "drum", "bass"]`
   - Returns `vocals`, `drum`, `bass`, and `no_multistem` (`melody`) directly.

Downloaded stems are normalized to uniform stereo 44.1 kHz 24-bit FLACs in `stems_cache/`
with shared peak limiting so relative stem loudness stays 100% faithful.
"""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import replace
import json
import logging
import os
from pathlib import Path
import re
import tempfile
import time
from typing import Any

import librosa
import numpy as np
import requests
import soundfile as sf

from mashedup_ingest.config import (
    DEFAULT_LALALAI_BASE_URL,
    DEFAULT_LALALAI_EXTRACTION_LEVEL,
    DEFAULT_LALALAI_SPLITTER,
    DEFAULT_MUSICAI_BASE_URL,
    DEFAULT_MUSICAI_WORKFLOW,
    DEFAULT_STEM_BACKEND,
    LALALAI_MULTISTEM_SPLITTERS,
    LALALAI_VALID_EXTRACTION_LEVELS,
    LALALAI_VALID_SPLITTERS,
    STEM_SEPARATOR_SETTINGS_KEY,
    VALID_STEM_BACKENDS,
    StemConfig,
)
from mashedup_ingest.db import LibraryDB
from mashedup_ingest.models import StemPaths
from mashedup_ingest.stems import _write_unified_flacs, get_cached_stem_paths

logger = logging.getLogger(__name__)

_SAFE_FILENAME_RE = re.compile(r"[^A-Za-z0-9._-]+")
_DIRECT_UPLOAD_EXTS: frozenset[str] = frozenset(
    {".mp3", ".wav", ".flac", ".m4a", ".aac", ".ogg", ".aiff", ".aif"}
)


class LalalAiError(RuntimeError):
    """Error raised when the LALAL.AI API returns an error response or failed task."""

    def __init__(
        self,
        message: str,
        *,
        code: str | None = None,
        status_code: int | None = None,
    ) -> None:
        super().__init__(message)
        self.code = code
        self.status_code = status_code


def load_stem_separator_settings_from_db(db: LibraryDB | None) -> dict[str, Any]:
    """Load persisted stem separator settings from SQLite `app_settings`."""
    if db is None:
        return {}
    raw = db.get_setting(STEM_SEPARATOR_SETTINGS_KEY)
    if not raw:
        return {}
    try:
        parsed = json.loads(raw)
        return parsed if isinstance(parsed, dict) else {}
    except Exception:
        return {}


def _clean_backend(raw: str | None) -> str:
    val = (raw or "").strip().lower()
    return val if val in VALID_STEM_BACKENDS else DEFAULT_STEM_BACKEND


def _clean_splitter(raw: str | None) -> str:
    val = (raw or "").strip().lower()
    return val if val in LALALAI_VALID_SPLITTERS else DEFAULT_LALALAI_SPLITTER


def _clean_extraction_level(raw: str | None) -> str:
    val = (raw or "").strip().lower()
    return val if val in LALALAI_VALID_EXTRACTION_LEVELS else DEFAULT_LALALAI_EXTRACTION_LEVEL


def resolve_stem_config(
    config: StemConfig | None = None,
    db: LibraryDB | None = None,
) -> StemConfig:
    """Merge explicit StemConfig overrides, environment variables, and SQLite `app_settings`."""
    base = config or StemConfig()
    saved = load_stem_separator_settings_from_db(db)

    env_backend = os.environ.get("MASHEDUP_STEM_BACKEND", "").strip().lower()
    saved_backend = str(saved.get("backend") or "").strip().lower()
    if base.backend_explicit or (base.backend and base.backend != DEFAULT_STEM_BACKEND):
        backend = _clean_backend(base.backend)
    elif env_backend in VALID_STEM_BACKENDS:
        backend = env_backend
    elif saved_backend in VALID_STEM_BACKENDS:
        backend = saved_backend
    else:
        backend = _clean_backend(base.backend)

    env_key = (
        os.environ.get("LALALAI_API_KEY", "").strip()
        or os.environ.get("LALALAI_LICENSE_KEY", "").strip()
    )
    saved_key = str(saved.get("lalalai_api_key") or "").strip()
    api_key = (base.lalalai_api_key or "").strip() or env_key or saved_key or None

    env_splitter = os.environ.get("MASHEDUP_LALALAI_SPLITTER", "").strip().lower()
    saved_splitter = str(saved.get("lalalai_splitter") or "").strip().lower()
    if base.lalalai_splitter and base.lalalai_splitter != DEFAULT_LALALAI_SPLITTER:
        splitter = _clean_splitter(base.lalalai_splitter)
    elif env_splitter in LALALAI_VALID_SPLITTERS:
        splitter = env_splitter
    elif saved_splitter in LALALAI_VALID_SPLITTERS:
        splitter = saved_splitter
    else:
        splitter = _clean_splitter(base.lalalai_splitter)

    saved_extraction = str(saved.get("lalalai_extraction_level") or "").strip().lower()
    if (
        base.lalalai_extraction_level
        and base.lalalai_extraction_level != DEFAULT_LALALAI_EXTRACTION_LEVEL
    ):
        extraction = _clean_extraction_level(base.lalalai_extraction_level)
    elif saved_extraction in LALALAI_VALID_EXTRACTION_LEVELS:
        extraction = saved_extraction
    else:
        extraction = _clean_extraction_level(base.lalalai_extraction_level)

    if base.lalalai_dereverb:
        dereverb = True
    elif "lalalai_dereverb" in saved:
        dereverb = bool(saved["lalalai_dereverb"])
    else:
        dereverb = False

    musicai_env_key = (
        os.environ.get("MUSICAI_API_KEY", "").strip()
        or os.environ.get("MUSIC_AI_API_KEY", "").strip()
    )
    musicai_saved_key = str(saved.get("musicai_api_key") or "").strip()
    musicai_api_key = (
        (base.musicai_api_key or "").strip() or musicai_env_key or musicai_saved_key or None
    )

    musicai_env_workflow = os.environ.get("MASHEDUP_MUSICAI_WORKFLOW", "").strip()
    musicai_saved_workflow = str(saved.get("musicai_workflow") or "").strip()
    if base.musicai_workflow and base.musicai_workflow != DEFAULT_MUSICAI_WORKFLOW:
        musicai_workflow = base.musicai_workflow.strip()
    elif musicai_env_workflow:
        musicai_workflow = musicai_env_workflow
    elif musicai_saved_workflow:
        musicai_workflow = musicai_saved_workflow
    else:
        musicai_workflow = DEFAULT_MUSICAI_WORKFLOW

    if base.vocal_restore_explicit:
        vocal_restore = base.vocal_restore
    elif "local_apollo_restore" in saved:
        vocal_restore = "apollo_lew" if bool(saved["local_apollo_restore"]) else "none"
    else:
        vocal_restore = base.vocal_restore

    return replace(
        base,
        backend=backend,
        vocal_restore=vocal_restore,
        lalalai_api_key=api_key,
        lalalai_base_url=(base.lalalai_base_url or DEFAULT_LALALAI_BASE_URL).rstrip("/"),
        lalalai_splitter=splitter,
        lalalai_extraction_level=extraction,
        lalalai_dereverb=dereverb,
        musicai_api_key=musicai_api_key,
        musicai_base_url=(base.musicai_base_url or DEFAULT_MUSICAI_BASE_URL).rstrip("/"),
        musicai_workflow=musicai_workflow,
    )


def _auth_headers(api_key: str) -> dict[str, str]:
    return {"X-License-Key": api_key.strip()}


def _safe_upload_filename(path: Path) -> str:
    stem = _SAFE_FILENAME_RE.sub("_", path.stem).strip("._") or "track"
    suffix = _SAFE_FILENAME_RE.sub("", path.suffix.lower()) or ".wav"
    return f"{stem[:80]}{suffix}"


def _extract_error(resp: requests.Response) -> tuple[str, str | None]:
    code: str | None = None
    try:
        payload = resp.json()
        if isinstance(payload, dict):
            if isinstance(payload.get("code"), str):
                code = payload["code"]
            detail = payload.get("detail") or payload.get("error") or payload.get("message")
            if isinstance(detail, str) and detail.strip():
                return detail.strip(), code
            if isinstance(detail, list) and detail:
                parts = []
                for item in detail[:3]:
                    if isinstance(item, dict):
                        msg = item.get("msg") or item.get("detail") or str(item)
                        parts.append(str(msg))
                    else:
                        parts.append(str(item))
                return "; ".join(parts), code
            if isinstance(detail, dict):
                return json.dumps(detail), code
    except Exception:
        pass
    text = (resp.text or "").strip()
    return (text[:300] if text else f"HTTP {resp.status_code}"), code


def check_lalalai_connection(
    api_key: str,
    base_url: str = DEFAULT_LALALAI_BASE_URL,
    timeout_sec: float = 15.0,
) -> dict[str, Any]:
    """Verify a LALAL.AI license key and return remaining processing minutes."""
    clean_key = (api_key or "").strip()
    if not clean_key:
        return {
            "ok": False,
            "minutes_left": None,
            "estimated_tracks_3min": None,
            "message": "No LALAL.AI license key configured. Enter your key in Settings or set LALALAI_API_KEY.",
        }

    url = f"{base_url.rstrip('/')}/limits/minutes_left/"
    try:
        resp = requests.post(url, headers=_auth_headers(clean_key), timeout=timeout_sec)
    except requests.RequestException as exc:
        return {
            "ok": False,
            "minutes_left": None,
            "estimated_tracks_3min": None,
            "message": f"Could not reach LALAL.AI API: {exc}",
        }

    if resp.status_code >= 400:
        detail, code = _extract_error(resp)
        hint = ""
        if resp.status_code in (401, 403):
            hint = " (Make sure you entered your LALAL.AI license key from lalal.ai/profile and that API access is active on your account.)"
        return {
            "ok": False,
            "minutes_left": None,
            "estimated_tracks_3min": None,
            "message": f"LALAL.AI rejected the key ({resp.status_code}{f' · {code}' if code else ''}): {detail}{hint}",
        }

    try:
        data = resp.json()
    except Exception as exc:
        return {
            "ok": False,
            "minutes_left": None,
            "estimated_tracks_3min": None,
            "message": f"Unexpected non-JSON response from LALAL.AI: {exc}",
        }

    raw_minutes = data.get("minutes_left")
    if raw_minutes is None:
        return {
            "ok": False,
            "minutes_left": None,
            "estimated_tracks_3min": None,
            "message": f"Unexpected LALAL.AI limits response: {data}",
        }

    minutes_left = round(float(raw_minutes), 2)
    est_tracks = int(minutes_left // 9.0) if minutes_left > 0 else 0
    if minutes_left <= 0:
        msg = "Connected to LALAL.AI, but 0.0 processing minutes remain on this license key."
    else:
        track_note = (
            f"~{est_tracks} full 3-min track(s) at 3× cost for 4 stems"
            if est_tracks >= 1
            else f"enough for a track up to ~{minutes_left / 3.0:.1f} min long (4 stems = 3× track length)"
        )
        msg = f"Connected to LALAL.AI · {minutes_left:.1f} min remaining ({track_note})."

    return {
        "ok": True,
        "minutes_left": minutes_left,
        "estimated_tracks_3min": est_tracks,
        "message": msg,
    }


def upload_source_file(
    audio_path: Path,
    api_key: str,
    base_url: str = DEFAULT_LALALAI_BASE_URL,
    timeout_sec: float = 300.0,
) -> dict[str, Any]:
    """Upload a local audio file to LALAL.AI `/upload/` and return metadata with `id`."""
    url = f"{base_url.rstrip('/')}/upload/"
    safe_name = _safe_upload_filename(audio_path)
    headers = {
        **_auth_headers(api_key),
        "Content-Disposition": f"attachment; filename={safe_name}",
        "Content-Type": "application/octet-stream",
    }

    with audio_path.open("rb") as fh:
        resp = requests.post(url, headers=headers, data=fh, timeout=timeout_sec)

    if resp.status_code >= 400:
        detail, code = _extract_error(resp)
        raise LalalAiError(
            f"LALAL.AI upload failed ({resp.status_code}): {detail}",
            code=code,
            status_code=resp.status_code,
        )

    data = resp.json()
    source_id = data.get("id")
    if not source_id:
        raise LalalAiError(f"LALAL.AI upload response missing source id: {data}")
    return data


def start_multistem_task(
    source_id: str,
    api_key: str,
    *,
    base_url: str = DEFAULT_LALALAI_BASE_URL,
    splitter: str = "perseus",
    extraction_level: str = DEFAULT_LALALAI_EXTRACTION_LEVEL,
    encoder_format: str = "flac",
    timeout_sec: float = 60.0,
) -> str:
    """Start a `/split/multistem/` job extracting vocals, drum, bass (+ no_multistem)."""
    url = f"{base_url.rstrip('/')}/split/multistem/"
    chosen_splitter = splitter if splitter in LALALAI_MULTISTEM_SPLITTERS else "auto"
    payload: dict[str, Any] = {
        "source_id": source_id,
        "presets": {
            "stem_list": ["vocals", "drum", "bass"],
            "splitter": chosen_splitter,
            "encoder_format": encoder_format,
            "extraction_level": _clean_extraction_level(extraction_level),
            "dereverb_enabled": False,
        },
    }
    resp = requests.post(url, headers=_auth_headers(api_key), json=payload, timeout=timeout_sec)
    if resp.status_code >= 400:
        detail, code = _extract_error(resp)
        raise LalalAiError(
            f"LALAL.AI multistem split failed ({resp.status_code}): {detail}",
            code=code,
            status_code=resp.status_code,
        )
    data = resp.json()
    task_id = data.get("task_id")
    if not task_id:
        raise LalalAiError(f"LALAL.AI multistem response missing task_id: {data}")
    return str(task_id)


def start_single_stem_task(
    source_id: str,
    stem: str,
    api_key: str,
    *,
    base_url: str = DEFAULT_LALALAI_BASE_URL,
    splitter: str = "andromeda",
    extraction_level: str = DEFAULT_LALALAI_EXTRACTION_LEVEL,
    dereverb_enabled: bool = False,
    encoder_format: str = "flac",
    timeout_sec: float = 60.0,
) -> str:
    """Start a `/split/stem_separator/` job extracting one stem + backing track."""
    url = f"{base_url.rstrip('/')}/split/stem_separator/"
    presets: dict[str, Any] = {
        "stem": stem,
        "splitter": _clean_splitter(splitter),
        "encoder_format": encoder_format,
        "extraction_level": _clean_extraction_level(extraction_level),
    }
    if stem == "vocals":
        presets["dereverb_enabled"] = bool(dereverb_enabled)

    payload: dict[str, Any] = {
        "source_id": source_id,
        "presets": presets,
    }
    resp = requests.post(url, headers=_auth_headers(api_key), json=payload, timeout=timeout_sec)
    if resp.status_code >= 400:
        detail, code = _extract_error(resp)
        raise LalalAiError(
            f"LALAL.AI stem split ({stem}) failed ({resp.status_code}): {detail}",
            code=code,
            status_code=resp.status_code,
        )
    data = resp.json()
    task_id = data.get("task_id")
    if not task_id:
        raise LalalAiError(f"LALAL.AI stem split ({stem}) response missing task_id: {data}")
    return str(task_id)


def poll_task_until_done(
    task_id: str,
    api_key: str,
    *,
    base_url: str = DEFAULT_LALALAI_BASE_URL,
    poll_interval_sec: float = 2.0,
    timeout_sec: float = 600.0,
    progress_cb: Callable[[str], None] | None = None,
    stage_label: str = "LALAL.AI separating",
) -> list[dict[str, Any]]:
    """Poll `/check/` until a task finishes and return its list of output tracks."""
    url = f"{base_url.rstrip('/')}/check/"
    deadline = time.monotonic() + max(10.0, timeout_sec)
    last_pct: int | None = None

    while True:
        resp = requests.post(
            url,
            headers=_auth_headers(api_key),
            json={"task_ids": [task_id]},
            timeout=30.0,
        )
        if resp.status_code >= 400:
            detail, code = _extract_error(resp)
            raise LalalAiError(
                f"LALAL.AI status check failed ({resp.status_code}): {detail}",
                code=code,
                status_code=resp.status_code,
            )

        data = resp.json()
        task_info = (data.get("result") or {}).get(task_id)
        if not isinstance(task_info, dict):
            raise LalalAiError(f"LALAL.AI check response missing task {task_id}: {data}")

        status = str(task_info.get("status") or "").lower()
        if status == "success":
            tracks = (task_info.get("result") or {}).get("tracks") or []
            if not tracks:
                raise LalalAiError(f"LALAL.AI task {task_id} succeeded with no tracks.")
            return tracks

        if status == "progress":
            pct = int(task_info.get("progress") or 0)
            if progress_cb and pct != last_pct:
                progress_cb(f"{stage_label} ({pct}%)...")
                last_pct = pct
        elif status == "error":
            err = task_info.get("error")
            if isinstance(err, dict):
                code = str(err.get("code") or "") or None
                detail = str(err.get("detail") or err)
            else:
                code = None
                detail = str(err or "Unknown LALAL.AI processing error")
            raise LalalAiError(f"LALAL.AI task failed: {detail}", code=code)
        elif status == "server_error":
            detail = str(task_info.get("error") or "Server error")
            raise LalalAiError(f"LALAL.AI server error: {detail}", code="server_error")
        elif status == "cancelled":
            raise LalalAiError("LALAL.AI task was cancelled.", code="cancelled")
        else:
            logger.debug("Unexpected LALAL.AI status %r for task %s", status, task_id)

        if time.monotonic() >= deadline:
            raise LalalAiError(
                f"Timed out waiting for LALAL.AI task {task_id} after {int(timeout_sec)}s.",
                code="timeout",
            )
        time.sleep(max(0.25, poll_interval_sec))


def download_track_file(url: str, dst_path: Path, timeout_sec: float = 300.0) -> Path:
    """Download a separated stem URL to `dst_path`."""
    dst_path.parent.mkdir(parents=True, exist_ok=True)
    with requests.get(url, stream=True, timeout=timeout_sec) as resp:
        if resp.status_code >= 400:
            raise LalalAiError(
                f"Failed to download LALAL.AI stem ({resp.status_code}) from {url}",
                status_code=resp.status_code,
            )
        written = 0
        with dst_path.open("wb") as fh:
            for chunk in resp.iter_content(chunk_size=1024 * 256):
                if chunk:
                    fh.write(chunk)
                    written += len(chunk)
    if written == 0:
        raise LalalAiError(f"Downloaded empty stem file from {url}")
    return dst_path


def delete_source_file(
    source_id: str,
    api_key: str,
    base_url: str = DEFAULT_LALALAI_BASE_URL,
) -> None:
    """Best-effort cleanup of uploaded source & result files on LALAL.AI servers."""
    url = f"{base_url.rstrip('/')}/delete/"
    try:
        requests.post(
            url,
            headers=_auth_headers(api_key),
            json={"source_id": source_id},
            timeout=15.0,
        )
    except Exception as exc:
        logger.debug("LALAL.AI cleanup delete failed for %s: %s", source_id, exc)


def _find_result_track(
    tracks: list[dict[str, Any]],
    *,
    track_type: str,
    labels: tuple[str, ...],
) -> dict[str, Any] | None:
    for item in tracks:
        if str(item.get("type") or "").lower() != track_type:
            continue
        lbl = str(item.get("label") or "").lower()
        if lbl in labels:
            return item
    # Fallback: match by track_type alone when only one such track exists
    typed = [t for t in tracks if str(t.get("type") or "").lower() == track_type]
    return typed[0] if len(typed) == 1 else None


def _normalize_stem_wav(src: Path, dst: Path, target_sr: int) -> Path:
    """Decode any downloaded stem (FLAC/WAV/MP3/AAC) into stereo float32 WAV at `target_sr`."""
    try:
        data, sr = sf.read(str(src), dtype="float32", always_2d=True)
    except Exception:
        y, sr = librosa.load(str(src), sr=target_sr, mono=False)
        if y.ndim == 1:
            data = np.stack([y, y], axis=1).astype(np.float32, copy=False)
        else:
            data = y.T.astype(np.float32, copy=False)

    if sr != target_sr:
        channels = [
            librosa.resample(data[:, ch], orig_sr=sr, target_sr=target_sr)
            for ch in range(data.shape[1])
        ]
        data = np.stack(channels, axis=1).astype(np.float32, copy=False)
    if data.shape[1] == 1:
        data = np.repeat(data, 2, axis=1)
    elif data.shape[1] > 2:
        data = data[:, :2]

    dst.parent.mkdir(parents=True, exist_ok=True)
    sf.write(str(dst), np.ascontiguousarray(data, dtype=np.float32), target_sr, format="WAV", subtype="FLOAT")
    return dst


def _write_silent_wav_like(reference: Path, dst: Path, target_sr: int) -> Path:
    """Create a stereo silent float32 WAV matching the duration of `reference`."""
    info = sf.info(str(reference))
    n_frames = max(1, int(round(info.duration * target_sr)))
    silent = np.zeros((n_frames, 2), dtype=np.float32)
    sf.write(str(dst), silent, target_sr, format="WAV", subtype="FLOAT")
    return dst


def separate_stems_lalalai(
    audio_path: Path,
    track_id: str,
    stems_cache_dir: Path,
    config: StemConfig | None = None,
    progress_cb: Callable[[str], None] | None = None,
    original_audio_path: Path | None = None,
) -> StemPaths:
    """Separate an audio track into 4 lossless 24-bit FLAC stems via LALAL.AI API v1."""
    cfg = config or StemConfig(backend="lalalai")
    paths = get_cached_stem_paths(stems_cache_dir, track_id)

    if paths.all_exist() and not cfg.force_reseparate:
        if progress_cb:
            progress_cb(f"Using cached 4-stem FLACs in {paths.stems_dir}")
        return paths

    api_key = (cfg.lalalai_api_key or "").strip()
    if not api_key:
        raise LalalAiError(
            "LALAL.AI license key is not configured. Add it in Audio, AI & Hardware settings "
            "or set the LALALAI_API_KEY environment variable."
        )

    base_url = (cfg.lalalai_base_url or DEFAULT_LALALAI_BASE_URL).rstrip("/")
    splitter = _clean_splitter(cfg.lalalai_splitter)
    extraction = _clean_extraction_level(cfg.lalalai_extraction_level)
    use_cascade = splitter in ("andromeda", "auto")

    # Prefer uploading the original compressed/lossless file when supported by LALAL.AI
    upload_src = audio_path
    if (
        original_audio_path is not None
        and original_audio_path.is_file()
        and original_audio_path.suffix.lower() in _DIRECT_UPLOAD_EXTS
    ):
        upload_src = original_audio_path

    # Best-effort quota check before uploading so users with limited free minutes get immediate feedback
    quota = check_lalalai_connection(api_key, base_url=base_url)
    if not quota["ok"]:
        raise LalalAiError(str(quota["message"]))
    minutes_left = quota.get("minutes_left")
    if isinstance(minutes_left, (int, float)):
        if minutes_left <= 0.0:
            raise LalalAiError(
                "LALAL.AI account has 0.0 processing minutes left. "
                "Add minutes or switch Stem Separation back to Local Apple Silicon in Settings."
            )
        if progress_cb:
            progress_cb(
                f"LALAL.AI ready ({minutes_left:.1f} min remaining · model: {splitter})..."
            )

    uploaded_source_ids: list[str] = []

    with tempfile.TemporaryDirectory(prefix=f"mashedup_lalalai_{track_id}_") as tmp_root:
        tmp_path = Path(tmp_root)
        try:
            if use_cascade:
                # --------------------------------------------------------------
                # Strategy A: 3-pass Andromeda Cascade (vocals -> drum -> bass)
                # Uses LALAL.AI's newest Andromeda (v6) model for all 4 stems!
                # --------------------------------------------------------------
                if progress_cb:
                    progress_cb(f"LALAL.AI [1/3]: Uploading {upload_src.name} for vocals isolation...")
                up1 = upload_source_file(upload_src, api_key, base_url=base_url)
                src1_id = str(up1["id"])
                uploaded_source_ids.append(src1_id)

                dur_sec = float(up1.get("duration") or 0.0)
                est_cost_min = (dur_sec * 3.0) / 60.0
                if (
                    isinstance(minutes_left, (int, float))
                    and dur_sec > 0
                    and minutes_left + 0.05 < est_cost_min
                ):
                    raise LalalAiError(
                        f"Insufficient LALAL.AI minutes: {upload_src.name} ({dur_sec / 60.0:.1f} min) "
                        f"needs ~{est_cost_min:.1f} min for 4 stems (3× track length), "
                        f"but only {minutes_left:.1f} min remain."
                    )

                vocals_raw = tmp_path / "vocals_raw.flac"
                no_vocals_raw = tmp_path / "no_vocals_raw.flac"
                instrumental_source_id: str | None = None

                try:
                    task1 = start_single_stem_task(
                        src1_id,
                        "vocals",
                        api_key,
                        base_url=base_url,
                        splitter=splitter,
                        extraction_level=extraction,
                        dereverb_enabled=cfg.lalalai_dereverb,
                    )
                    tracks1 = poll_task_until_done(
                        task1,
                        api_key,
                        base_url=base_url,
                        poll_interval_sec=cfg.lalalai_poll_interval_sec,
                        timeout_sec=cfg.lalalai_timeout_sec,
                        progress_cb=progress_cb,
                        stage_label=f"LALAL.AI [1/3] Separating vocals ({splitter})",
                    )
                    voc_track = _find_result_track(tracks1, track_type="stem", labels=("vocals",))
                    inst_track = _find_result_track(tracks1, track_type="back", labels=("no_vocals",))
                    if voc_track is None or inst_track is None:
                        raise LalalAiError(f"LALAL.AI vocals pass returned unexpected tracks: {tracks1}")
                    if progress_cb:
                        progress_cb("LALAL.AI [1/3]: Downloading vocals & clean instrumental...")
                    download_track_file(str(voc_track["url"]), vocals_raw)
                    download_track_file(str(inst_track["url"]), no_vocals_raw)
                except LalalAiError as exc:
                    if exc.code == "inference_error" and "vocal" in str(exc).lower():
                        # Instrumental track: no vocals detected -> silent vocals + reuse original upload!
                        if progress_cb:
                            progress_cb("LALAL.AI [1/3]: Instrumental track detected (no vocals); skipping to drums...")
                        _write_silent_wav_like(audio_path, vocals_raw.with_suffix(".wav"), cfg.sample_rate)
                        vocals_raw = vocals_raw.with_suffix(".wav")
                        instrumental_source_id = src1_id
                    else:
                        raise

                # Pass 2: Drums from clean instrumental
                if instrumental_source_id is None:
                    if progress_cb:
                        progress_cb("LALAL.AI [2/3]: Uploading clean instrumental for drums isolation...")
                    up2 = upload_source_file(no_vocals_raw, api_key, base_url=base_url)
                    instrumental_source_id = str(up2["id"])
                    uploaded_source_ids.append(instrumental_source_id)

                task2 = start_single_stem_task(
                    instrumental_source_id,
                    "drum",
                    api_key,
                    base_url=base_url,
                    splitter=splitter,
                    extraction_level=extraction,
                )
                tracks2 = poll_task_until_done(
                    task2,
                    api_key,
                    base_url=base_url,
                    poll_interval_sec=cfg.lalalai_poll_interval_sec,
                    timeout_sec=cfg.lalalai_timeout_sec,
                    progress_cb=progress_cb,
                    stage_label=f"LALAL.AI [2/3] Separating drums ({splitter})",
                )
                drums_track = _find_result_track(tracks2, track_type="stem", labels=("drum", "drums"))
                no_drum_track = _find_result_track(tracks2, track_type="back", labels=("no_drum", "no_drums"))
                if drums_track is None or no_drum_track is None:
                    raise LalalAiError(f"LALAL.AI drums pass returned unexpected tracks: {tracks2}")

                drums_raw = tmp_path / "drums_raw.flac"
                no_drum_raw = tmp_path / "no_drum_raw.flac"
                if progress_cb:
                    progress_cb("LALAL.AI [2/3]: Downloading drums & harmonic bed...")
                download_track_file(str(drums_track["url"]), drums_raw)
                download_track_file(str(no_drum_track["url"]), no_drum_raw)

                # Pass 3: Bass + Melody (residual) from harmonic bed
                if progress_cb:
                    progress_cb("LALAL.AI [3/3]: Uploading harmonic bed for bass & melody separation...")
                up3 = upload_source_file(no_drum_raw, api_key, base_url=base_url)
                src3_id = str(up3["id"])
                uploaded_source_ids.append(src3_id)

                task3 = start_single_stem_task(
                    src3_id,
                    "bass",
                    api_key,
                    base_url=base_url,
                    splitter=splitter,
                    extraction_level=extraction,
                )
                tracks3 = poll_task_until_done(
                    task3,
                    api_key,
                    base_url=base_url,
                    poll_interval_sec=cfg.lalalai_poll_interval_sec,
                    timeout_sec=cfg.lalalai_timeout_sec,
                    progress_cb=progress_cb,
                    stage_label=f"LALAL.AI [3/3] Separating bass & melody ({splitter})",
                )
                bass_track = _find_result_track(tracks3, track_type="stem", labels=("bass",))
                melody_track = _find_result_track(tracks3, track_type="back", labels=("no_bass",))
                if bass_track is None or melody_track is None:
                    raise LalalAiError(f"LALAL.AI bass pass returned unexpected tracks: {tracks3}")

                bass_raw = tmp_path / "bass_raw.flac"
                melody_raw = tmp_path / "melody_raw.flac"
                if progress_cb:
                    progress_cb("LALAL.AI [3/3]: Downloading bass & melody stems...")
                download_track_file(str(bass_track["url"]), bass_raw)
                download_track_file(str(melody_track["url"]), melody_raw)
            else:
                # --------------------------------------------------------------
                # Strategy B: Single-pass Multistem (Perseus / Orion / Phoenix)
                # --------------------------------------------------------------
                if progress_cb:
                    progress_cb(f"LALAL.AI: Uploading {upload_src.name} for 4-stem multistem split ({splitter})...")
                up = upload_source_file(upload_src, api_key, base_url=base_url)
                src_id = str(up["id"])
                uploaded_source_ids.append(src_id)

                dur_sec = float(up.get("duration") or 0.0)
                est_cost_min = (dur_sec * 3.0) / 60.0
                if (
                    isinstance(minutes_left, (int, float))
                    and dur_sec > 0
                    and minutes_left + 0.05 < est_cost_min
                ):
                    raise LalalAiError(
                        f"Insufficient LALAL.AI minutes: {upload_src.name} ({dur_sec / 60.0:.1f} min) "
                        f"needs ~{est_cost_min:.1f} min for 4 stems (3× track length), "
                        f"but only {minutes_left:.1f} min remain."
                    )

                task_id = start_multistem_task(
                    src_id,
                    api_key,
                    base_url=base_url,
                    splitter=splitter,
                    extraction_level=extraction,
                )
                tracks = poll_task_until_done(
                    task_id,
                    api_key,
                    base_url=base_url,
                    poll_interval_sec=cfg.lalalai_poll_interval_sec,
                    timeout_sec=cfg.lalalai_timeout_sec,
                    progress_cb=progress_cb,
                    stage_label=f"LALAL.AI multistem ({splitter})",
                )

                voc_track = _find_result_track(tracks, track_type="stem", labels=("vocals",))
                drums_track = _find_result_track(tracks, track_type="stem", labels=("drum", "drums"))
                bass_track = _find_result_track(tracks, track_type="stem", labels=("bass",))
                melody_track = _find_result_track(
                    tracks, track_type="back", labels=("no_multistem", "back", "instrumental")
                )
                if not all((voc_track, drums_track, bass_track, melody_track)):
                    raise LalalAiError(f"LALAL.AI multistem returned incomplete tracks: {tracks}")

                if progress_cb:
                    progress_cb("LALAL.AI: Downloading drums, bass, melody & vocals stems...")
                vocals_raw = download_track_file(str(voc_track["url"]), tmp_path / "vocals_raw.flac")  # type: ignore[index]
                drums_raw = download_track_file(str(drums_track["url"]), tmp_path / "drums_raw.flac")  # type: ignore[index]
                bass_raw = download_track_file(str(bass_track["url"]), tmp_path / "bass_raw.flac")  # type: ignore[index]
                melody_raw = download_track_file(str(melody_track["url"]), tmp_path / "melody_raw.flac")  # type: ignore[index]

            # Normalize all 4 stems to exact 44.1 kHz stereo float32 WAVs, then write unified 24-bit FLACs
            if progress_cb:
                progress_cb("Writing 24-bit lossless 4-stem FLACs to local cache...")
            drums_wav = _normalize_stem_wav(drums_raw, tmp_path / "drums_norm.wav", cfg.sample_rate)
            bass_wav = _normalize_stem_wav(bass_raw, tmp_path / "bass_norm.wav", cfg.sample_rate)
            melody_wav = _normalize_stem_wav(melody_raw, tmp_path / "melody_norm.wav", cfg.sample_rate)
            vocals_wav = _normalize_stem_wav(vocals_raw, tmp_path / "vocals_norm.wav", cfg.sample_rate)

            _write_unified_flacs(
                stem_sources={
                    "drums": [drums_wav],
                    "bass": [bass_wav],
                    "melody": [melody_wav],
                    "vocals": [vocals_wav],
                },
                paths=paths,
                restore_gain=1.0,
                target_sr=cfg.sample_rate,
            )
        finally:
            if cfg.lalalai_delete_after:
                for sid in uploaded_source_ids:
                    delete_source_file(sid, api_key, base_url=base_url)

    return paths
