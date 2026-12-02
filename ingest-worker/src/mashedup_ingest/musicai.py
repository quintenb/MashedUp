"""Music.ai (Moises Developer API v1) cloud stem separation client for MashedUp.

Supports single-pass 3-stem, 4-stem, or 6-stem separation via any Music.ai Studio workflow
(e.g. Vocals, Drums, Instrumental/Other — or Vocals, Drums, Bass, Other — or Vocals,
Drums, Bass, Guitar, Piano, Other):

1. `GET  /v1/upload`   -> temporary signed upload URL + download URL
2. `PUT  <uploadUrl>`  -> upload source audio binary directly to cloud storage
3. `POST /v1/job`      -> submit async stem separation job for the chosen workflow slug
4. `GET  /v1/job/{id}` -> poll until `SUCCEEDED`, returning CDN links for all stems
5. Download & normalize into uniform stereo 44.1 kHz 24-bit FLACs in `stems_cache/`
   (`drums.flac`, `instrumental.flac`, `vocals.flac`, summing harmonic sub-stems like
   bass + guitar + piano + other into `instrumental.flac`).
6. Best-effort `DELETE /v1/job/{id}` cleanup on Music.ai servers.
"""

from __future__ import annotations

from collections.abc import Callable
import json
import logging
from pathlib import Path
import re
import tempfile
import time
from typing import Any

import requests

from mashedup_ingest.config import (
    DEFAULT_MUSICAI_BASE_URL,
    StemConfig,
)
from mashedup_ingest.lalalai import (
    _normalize_stem_wav,
    _write_silent_wav_like,
    download_track_file,
)
from mashedup_ingest.models import StemPaths
from mashedup_ingest.stems import _write_unified_flacs, get_cached_stem_paths

logger = logging.getLogger(__name__)

_DIRECT_UPLOAD_CONTENT_TYPES: dict[str, str] = {
    ".mp3": "audio/mpeg",
    ".wav": "audio/wav",
    ".flac": "audio/flac",
    ".m4a": "audio/mp4",
    ".aac": "audio/aac",
    ".ogg": "audio/ogg",
    ".aiff": "audio/aiff",
    ".aif": "audio/aiff",
}

_TERMINAL_FAILURE_STATUSES: frozenset[str] = frozenset(
    {"FAILED", "ERROR", "CANCELED", "CANCELLED", "TIMEOUT", "EXPIRED"}
)

# Keys that are NEVER standalone canonical stems (e.g. full mix or tracks that still contain drums)
_NON_STEM_KEY_RE = re.compile(
    r"(?:^|[^a-z])(no[_\s-]?vocals?|no[_\s-]?bass|karaoke|mix|full)(?:$|[^a-z])",
    re.IGNORECASE,
)

# Aggregate/residual instrumental keys valid ONLY for 3-stem workflows when dedicated
# sub-stems (bass, other, guitar, piano, etc.) are not present — prevents double-summing!
_FALLBACK_INSTRUMENTAL_KEY_RE = re.compile(
    r"(?:^|[^a-z])(no[_\s-]?drums?|instrumental|inst|accompaniments?|back(?:ing)?[_\s-]?track|music)(?:$|[^a-z])",
    re.IGNORECASE,
)

_NO_DRUMS_KEY_RE = re.compile(r"(?:^|[^a-z])no[_\s-]?drums?(?:$|[^a-z])", re.IGNORECASE)


class MusicAiError(RuntimeError):
    """Error raised when the Music.ai API returns an error response or failed job."""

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


def _auth_headers(api_key: str) -> dict[str, str]:
    # Music.ai REST API expects the raw API key in the Authorization header
    # (strip accidental leading "Bearer " if pasted by user).
    clean = api_key.strip()
    if clean.lower().startswith("bearer "):
        clean = clean[7:].strip()
    return {"Authorization": clean}


def _extract_error(resp: requests.Response) -> tuple[str, str | None]:
    code: str | None = None
    try:
        payload = resp.json()
        if isinstance(payload, dict):
            if isinstance(payload.get("code"), str):
                code = payload["code"]
            elif isinstance(payload.get("error"), dict) and isinstance(payload["error"].get("code"), str):
                code = payload["error"]["code"]
            detail = payload.get("message") or payload.get("detail") or payload.get("error")
            if isinstance(detail, str) and detail.strip():
                return detail.strip(), code
            if isinstance(detail, dict):
                inner = detail.get("message") or detail.get("detail")
                if isinstance(inner, str) and inner.strip():
                    return inner.strip(), code
                return json.dumps(detail), code
            if isinstance(detail, list) and detail:
                return "; ".join(str(x) for x in detail[:3]), code
    except Exception:
        pass
    text = (resp.text or "").strip()
    return (text[:300] if text else f"HTTP {resp.status_code}"), code


def list_workflows(
    api_key: str,
    base_url: str = DEFAULT_MUSICAI_BASE_URL,
    timeout_sec: float = 15.0,
) -> list[dict[str, str]]:
    """Fetch available workflow slugs & names from Music.ai `GET /v1/workflow`."""
    url = f"{base_url.rstrip('/')}/workflow"
    resp = requests.get(
        url,
        headers=_auth_headers(api_key),
        params={"page": 0, "size": 50},
        timeout=timeout_sec,
    )
    if resp.status_code >= 400:
        detail, code = _extract_error(resp)
        raise MusicAiError(
            f"Music.ai workflow listing failed ({resp.status_code}): {detail}",
            code=code,
            status_code=resp.status_code,
        )

    data = resp.json()
    raw_items: list[Any] = []
    if isinstance(data, dict):
        items = data.get("items") or data.get("workflows") or data.get("data")
        if isinstance(items, list):
            raw_items = items
    elif isinstance(data, list):
        raw_items = data

    workflows: list[dict[str, str]] = []
    seen: set[str] = set()
    for item in raw_items:
        if not isinstance(item, dict):
            continue
        slug = str(item.get("slug") or item.get("id") or "").strip()
        if not slug or slug in seen:
            continue
        seen.add(slug)
        name = str(item.get("name") or slug).strip()
        workflows.append({"slug": slug, "name": name})
    return workflows


def _pick_auto_stem_workflow(workflows: list[dict[str, str]]) -> str | None:
    """Heuristically pick a 3-stem, 4-stem, or 6-stem workflow from a user's Music.ai workflow list."""
    if not workflows:
        return None

    def _score(wf: dict[str, str]) -> int:
        text = f"{wf['slug']} {wf['name']}".lower()
        # Avoid 2-stem vocal/accompaniment-only workflows when looking for multi-stem splits
        if "accompaniment" in text and "drum" not in text and "bass" not in text:
            return -10
        score = 0
        if "3-stem" in text or "3 stem" in text or "3stem" in text:
            score += 55
        if "4-stem" in text or "4 stem" in text or "4stem" in text:
            score += 50
        if "6-stem" in text or "6 stem" in text or "6stem" in text:
            score += 45
        if "drum" in text:
            score += 15
        if "bass" in text or "instrumental" in text:
            score += 15
        if "vocal" in text:
            score += 10
        if "stem" in text or "separat" in text:
            score += 20
        return score

    ranked = sorted(workflows, key=_score, reverse=True)
    if _score(ranked[0]) >= 20:
        return ranked[0]["slug"]
    return None


def check_musicai_connection(
    api_key: str,
    workflow: str = "",
    base_url: str = DEFAULT_MUSICAI_BASE_URL,
    timeout_sec: float = 15.0,
) -> dict[str, Any]:
    """Verify Music.ai API key via `/v1/application` and inspect available workflows."""
    clean_key = (api_key or "").strip()
    clean_workflow = (workflow or "").strip()
    if not clean_key:
        return {
            "ok": False,
            "application_name": None,
            "workflow": clean_workflow,
            "workflow_found": False,
            "available_workflows": [],
            "message": "No Music.ai API key configured. Enter your key in Settings or set MUSICAI_API_KEY.",
        }

    base = base_url.rstrip("/")
    try:
        app_resp = requests.get(
            f"{base}/application",
            headers=_auth_headers(clean_key),
            timeout=timeout_sec,
        )
    except requests.RequestException as exc:
        return {
            "ok": False,
            "application_name": None,
            "workflow": clean_workflow,
            "workflow_found": False,
            "available_workflows": [],
            "message": f"Could not reach Music.ai API: {exc}",
        }

    if app_resp.status_code >= 400:
        detail, code = _extract_error(app_resp)
        hint = ""
        if app_resp.status_code in (401, 403):
            hint = " (Check your API key in the Music.ai developer dashboard at studio.music.ai.)"
        return {
            "ok": False,
            "application_name": None,
            "workflow": clean_workflow,
            "workflow_found": False,
            "available_workflows": [],
            "message": f"Music.ai rejected the key ({app_resp.status_code}{f' · {code}' if code else ''}): {detail}{hint}",
        }

    app_name = "Music.ai"
    try:
        app_data = app_resp.json()
        if isinstance(app_data, dict):
            app_name = str(app_data.get("name") or app_data.get("id") or "Music.ai")
    except Exception:
        pass

    available: list[dict[str, str]] = []
    wf_note = ""
    try:
        available = list_workflows(clean_key, base_url=base, timeout_sec=timeout_sec)
    except Exception as exc:
        wf_note = f" (Could not list workflows: {exc})"

    slugs = {wf["slug"] for wf in available}
    workflow_found = bool(clean_workflow and clean_workflow in slugs)

    if clean_workflow:
        if workflow_found:
            msg = f"Connected ({app_name}) · Workflow '{clean_workflow}' verified ({len(available)} workflows available)."
        elif available:
            msg = (
                f"Connected ({app_name}) · Key valid, but workflow '{clean_workflow}' was not in your "
                f"{len(available)} listed workflow(s). Pick one below or confirm the exact slug."
            )
        else:
            msg = f"Connected ({app_name}) · Key valid · Workflow '{clean_workflow}' configured.{wf_note}"
    else:
        suggested = _pick_auto_stem_workflow(available)
        if suggested:
            msg = (
                f"Connected ({app_name}) · Found {len(available)} workflow(s); "
                f"recommended stem workflow: '{suggested}'."
            )
        elif available:
            msg = (
                f"Connected ({app_name}) · Found {len(available)} workflow(s). "
                "Select a 3-stem, 4-stem, or 6-stem separation workflow below."
            )
        else:
            msg = (
                f"Connected ({app_name}) · Key valid. Create a 3-stem, 4-stem, or 6-stem workflow in "
                f"Music.ai Studio and enter its slug below.{wf_note}"
            )

    return {
        "ok": True,
        "application_name": app_name,
        "workflow": clean_workflow,
        "workflow_found": workflow_found,
        "available_workflows": available,
        "message": msg,
    }


def upload_source_file(
    file_path: Path,
    api_key: str,
    base_url: str = DEFAULT_MUSICAI_BASE_URL,
    timeout_sec: float = 300.0,
) -> str:
    """Request a signed upload URL from Music.ai, PUT the binary audio, and return `downloadUrl`."""
    base = base_url.rstrip("/")
    req_resp = requests.get(
        f"{base}/upload",
        headers=_auth_headers(api_key),
        timeout=30.0,
    )
    if req_resp.status_code >= 400:
        detail, code = _extract_error(req_resp)
        raise MusicAiError(
            f"Music.ai upload URL request failed ({req_resp.status_code}): {detail}",
            code=code,
            status_code=req_resp.status_code,
        )

    payload = req_resp.json()
    upload_url = str(payload.get("uploadUrl") or "").strip()
    download_url = str(payload.get("downloadUrl") or "").strip()
    if not upload_url or not download_url:
        raise MusicAiError(f"Music.ai /upload returned incomplete URLs: {payload}")

    content_type = _DIRECT_UPLOAD_CONTENT_TYPES.get(file_path.suffix.lower(), "audio/wav")
    with file_path.open("rb") as fh:
        put_resp = requests.put(
            upload_url,
            headers={"Content-Type": content_type},
            data=fh,
            timeout=timeout_sec,
        )
    if put_resp.status_code >= 400:
        detail, code = _extract_error(put_resp)
        raise MusicAiError(
            f"Music.ai file upload failed ({put_resp.status_code}): {detail}",
            code=code,
            status_code=put_resp.status_code,
        )

    return download_url


def create_job(
    name: str,
    workflow: str,
    input_url: str,
    api_key: str,
    base_url: str = DEFAULT_MUSICAI_BASE_URL,
    timeout_sec: float = 30.0,
) -> str:
    """Submit a Music.ai stem separation job via `POST /v1/job` and return the job ID."""
    url = f"{base_url.rstrip('/')}/job"
    headers = {
        **_auth_headers(api_key),
        "Content-Type": "application/json",
    }
    body = {
        "name": name,
        "workflow": workflow,
        "params": {
            "inputUrl": input_url,
        },
    }
    resp = requests.post(url, headers=headers, json=body, timeout=timeout_sec)
    if resp.status_code >= 400:
        detail, code = _extract_error(resp)
        raise MusicAiError(
            f"Music.ai job creation failed for workflow '{workflow}' ({resp.status_code}): {detail}",
            code=code,
            status_code=resp.status_code,
        )

    data = resp.json()
    job_id = str(data.get("id") or "").strip()
    if not job_id:
        raise MusicAiError(f"Music.ai /job response missing job id: {data}")
    return job_id


def poll_job_until_done(
    job_id: str,
    api_key: str,
    base_url: str = DEFAULT_MUSICAI_BASE_URL,
    *,
    poll_interval_sec: float = 2.0,
    timeout_sec: float = 600.0,
    progress_cb: Callable[[str], None] | None = None,
    stage_label: str = "Music.ai separation",
) -> dict[str, Any]:
    """Poll `GET /v1/job/{id}` until `SUCCEEDED` and return the `result` dictionary."""
    url = f"{base_url.rstrip('/')}/job/{job_id}"
    deadline = time.monotonic() + max(10.0, timeout_sec)
    last_status = ""

    while True:
        if time.monotonic() > deadline:
            raise MusicAiError(f"{stage_label} timed out after {int(timeout_sec)}s (job {job_id}).")

        resp = requests.get(url, headers=_auth_headers(api_key), timeout=30.0)
        if resp.status_code >= 400:
            detail, code = _extract_error(resp)
            raise MusicAiError(
                f"Music.ai job poll failed ({resp.status_code}): {detail}",
                code=code,
                status_code=resp.status_code,
            )

        data = resp.json()
        status = str(data.get("status") or "").upper()

        if status == "SUCCEEDED":
            result = data.get("result")
            if not isinstance(result, dict) or not result:
                wf_name = str(data.get("workflow") or stage_label)
                raise MusicAiError(
                    f"Music.ai workflow '{wf_name}' finished with empty outputs (job {job_id}). "
                    "Open the workflow in studio.music.ai, make sure the separated stems "
                    "(vocals, drums, instrumental/other) are connected to the Output node, and click Save."
                )
            return result

        if status in _TERMINAL_FAILURE_STATUSES:
            err = data.get("error") or data.get("message") or f"status={status}"
            if isinstance(err, dict):
                err = err.get("message") or json.dumps(err)
            raise MusicAiError(f"{stage_label} failed ({status}): {err}")

        if progress_cb and status and status != last_status:
            progress_cb(f"{stage_label}: {status.lower().replace('_', ' ')}...")
            last_status = status

        time.sleep(max(0.2, poll_interval_sec))


def delete_job(
    job_id: str,
    api_key: str,
    base_url: str = DEFAULT_MUSICAI_BASE_URL,
) -> None:
    """Best-effort deletion of a completed Music.ai job via `DELETE /v1/job/{id}`."""
    url = f"{base_url.rstrip('/')}/job/{job_id}"
    try:
        requests.delete(url, headers=_auth_headers(api_key), timeout=15.0)
    except Exception as exc:
        logger.debug("Music.ai job cleanup failed for %s: %s", job_id, exc)


def _extract_stem_url(value: Any) -> str | None:
    if isinstance(value, str) and value.strip().startswith(("http://", "https://")):
        return value.strip()
    if isinstance(value, dict):
        for k in ("url", "downloadUrl", "download_url", "href"):
            v = value.get(k)
            if isinstance(v, str) and v.strip().startswith(("http://", "https://")):
                return v.strip()
    return None


def _classify_stem_key(raw_key: str) -> str | None:
    """Map a Music.ai result stem key to one of MashedUp's 3 canonical stems (or fallback instrumental)."""
    key = raw_key.strip().lower()
    if not key or _NON_STEM_KEY_RE.search(key):
        return None
    # Check fallback/residual instrumental keys BEFORE 'drum' so `no_drums` is never misclassified as drums
    if _FALLBACK_INSTRUMENTAL_KEY_RE.search(key):
        return "instrumental_fallback"
    if any(tok in key for tok in ("vocal", "voice", "sing")):
        return "vocals"
    if any(tok in key for tok in ("drum", "perc", "kick", "snare", "hihat", "hi-hat", "hi_hat", "cymbal", "tom")):
        return "drums"
    if any(
        tok in key
        for tok in (
            "bass",
            "other",
            "melod",
            "guitar",
            "piano",
            "key",
            "synth",
            "string",
            "wind",
            "brass",
            "harmonic",
            "pad",
            "organ",
            "lead",
            "chord",
        )
    ):
        return "instrumental"
    return None


def map_result_stems(result: dict[str, Any]) -> dict[str, list[tuple[str, str]]]:
    """Group Music.ai `result` stem URLs into MashedUp's 3 canonical stem buckets.

    Supports 3-stem (`vocals`, `drums`, `instrumental`/`other`/`no_drums`),
    4-stem (`vocals`, `drums`, `bass`, `other`), and 6-stem workflows
    (`vocals`, `drums`, `bass`, `guitar`, `piano`, `other`), summing harmonic
    sub-stems into `instrumental` without double-summing residual keys, and
    summing lead/backing vocal sub-stems into `vocals`.
    """
    buckets: dict[str, list[tuple[str, str]]] = {
        "drums": [],
        "instrumental": [],
        "vocals": [],
    }
    fallback_instrumental: list[tuple[str, str]] = []

    for raw_key, raw_val in result.items():
        url = _extract_stem_url(raw_val)
        if not url:
            continue
        canonical = _classify_stem_key(str(raw_key))
        if canonical == "instrumental_fallback":
            fallback_instrumental.append((str(raw_key), url))
        elif canonical is not None:
            buckets[canonical].append((str(raw_key), url))

    # Only use aggregate/residual keys (e.g. `instrumental`, `no_drums`) when no dedicated
    # harmonic sub-stems (`bass`, `other`, `guitar`, `piano`, ...) were returned.
    if not buckets["instrumental"] and fallback_instrumental:
        no_drums_entries = [e for e in fallback_instrumental if _NO_DRUMS_KEY_RE.search(e[0])]
        buckets["instrumental"].append(no_drums_entries[0] if no_drums_entries else fallback_instrumental[0])

    missing_core = [st for st in ("drums", "instrumental") if not buckets[st]]
    if missing_core:
        returned = ", ".join(sorted(str(k) for k in result.keys()))
        raise MusicAiError(
            f"Music.ai workflow did not return all required stems "
            f"(missing: {', '.join(missing_core)}; returned keys: {returned}). "
            "Make sure your Music.ai workflow outputs 3 stems (vocals, drums, instrumental/other), "
            "4 stems (vocals, drums, bass, other), or 6 stems (vocals, drums, bass, guitar, piano, other)."
        )

    return buckets


def separate_stems_musicai(
    audio_path: Path,
    track_id: str,
    stems_cache_dir: Path,
    config: StemConfig | None = None,
    progress_cb: Callable[[str], None] | None = None,
    original_audio_path: Path | None = None,
) -> StemPaths:
    """Separate an audio track into 3 lossless 24-bit FLAC stems via Music.ai API v1."""
    cfg = config or StemConfig(backend="musicai")
    paths = get_cached_stem_paths(stems_cache_dir, track_id)

    if paths.all_exist() and not cfg.force_reseparate:
        if progress_cb:
            progress_cb(f"Using cached 3-stem FLACs in {paths.stems_dir}")
        return paths

    api_key = (cfg.musicai_api_key or "").strip()
    if not api_key:
        raise MusicAiError(
            "Music.ai API key is not configured. Add it in Audio, AI & Hardware settings "
            "or set the MUSICAI_API_KEY environment variable."
        )

    base_url = (cfg.musicai_base_url or DEFAULT_MUSICAI_BASE_URL).rstrip("/")
    workflow = (cfg.musicai_workflow or "").strip()

    if not workflow:
        workflows = list_workflows(api_key, base_url=base_url)
        auto_slug = _pick_auto_stem_workflow(workflows)
        if not auto_slug:
            avail_list = ", ".join(wf["slug"] for wf in workflows[:8]) or "none found"
            raise MusicAiError(
                "No Music.ai workflow slug configured and no 3-stem/4-stem/6-stem workflow could be "
                f"auto-detected (available: {avail_list}). Create a 3-stem, 4-stem, or 6-stem workflow "
                "in Music.ai Studio and set its slug in Settings."
            )
        workflow = auto_slug
        if progress_cb:
            progress_cb(f"Music.ai: Auto-selected workflow '{workflow}'...")

    # Prefer uploading the original file directly when in a standard audio format
    upload_src = audio_path
    if (
        original_audio_path is not None
        and original_audio_path.is_file()
        and original_audio_path.suffix.lower() in _DIRECT_UPLOAD_CONTENT_TYPES
    ):
        upload_src = original_audio_path

    job_id: str | None = None
    with tempfile.TemporaryDirectory(prefix=f"mashedup_musicai_{track_id}_") as tmp_root:
        tmp_path = Path(tmp_root)
        try:
            if progress_cb:
                progress_cb(f"Music.ai: Uploading {upload_src.name}...")
            input_url = upload_source_file(upload_src, api_key, base_url=base_url)

            if progress_cb:
                progress_cb(f"Music.ai: Starting job ({workflow})...")
            job_id = create_job(
                name=f"MashedUp: {upload_src.stem[:64]}",
                workflow=workflow,
                input_url=input_url,
                api_key=api_key,
                base_url=base_url,
            )

            result = poll_job_until_done(
                job_id,
                api_key,
                base_url=base_url,
                poll_interval_sec=cfg.musicai_poll_interval_sec,
                timeout_sec=cfg.musicai_timeout_sec,
                progress_cb=progress_cb,
                stage_label=f"Music.ai ({workflow})",
            )

            stem_buckets = map_result_stems(result)
            if progress_cb:
                progress_cb("Music.ai: Downloading separated stems...")

            stem_sources: dict[str, list[Path]] = {
                "drums": [],
                "instrumental": [],
                "vocals": [],
            }
            for canonical in ("drums", "instrumental", "vocals"):
                entries = stem_buckets[canonical]
                if not entries and canonical == "vocals":
                    # Instrumental track with no vocals output -> silent vocals track
                    silent_wav = _write_silent_wav_like(
                        audio_path, tmp_path / "vocals_silent.wav", cfg.sample_rate
                    )
                    stem_sources["vocals"].append(silent_wav)
                    continue
                for idx, (raw_key, url) in enumerate(entries):
                    safe_key = re.sub(r"[^A-Za-z0-9_-]+", "_", raw_key).strip("_") or f"{canonical}_{idx}"
                    raw_file = download_track_file(url, tmp_path / f"{canonical}_{idx}_{safe_key}.audio")
                    norm_wav = _normalize_stem_wav(
                        raw_file, tmp_path / f"{canonical}_{idx}_{safe_key}_norm.wav", cfg.sample_rate
                    )
                    stem_sources[canonical].append(norm_wav)

            if progress_cb:
                progress_cb("Writing 24-bit lossless 3-stem FLACs to local cache...")
            _write_unified_flacs(
                stem_sources=stem_sources,
                paths=paths,
                restore_gain=1.0,
                target_sr=cfg.sample_rate,
            )
        finally:
            if cfg.musicai_delete_after and job_id:
                delete_job(job_id, api_key, base_url=base_url)

    return paths
