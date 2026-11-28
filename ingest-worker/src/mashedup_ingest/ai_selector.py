"""OpenRouter multimodal AI sample selector for MashedUp.

Sends a lightweight compressed MP3 of the full track alongside the exact canonical
beatgrid bar map, per-bar 4-stem acoustic activity profile, and Whisper vocal transcript
to an audio-capable model on OpenRouter (default: `google/gemini-2.5-flash`).

The model listens to the actual music to pick DJ-ready, iconic, loopable samples per stem
(drums, bass, melody, vocals) and musical sections, then deterministic DSP post-processing
snaps every selection onto the exact beatgrid, verifies the isolated stem is actually active,
computes vocal anacrusis `pickup_ms` and real acoustic `seam_score`, and orders slots minimal -> peak.
"""

from __future__ import annotations

import base64
from dataclasses import dataclass, field
import json
import logging
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
from typing import Any
import uuid

import numpy as np
import requests
import soundfile as sf

from mashedup_ingest.audio_io import load_audio, rms_dbfs
from mashedup_ingest.config import (
    AI_SELECTOR_SETTINGS_KEY,
    AISelectorConfig,
    DEFAULT_OPENROUTER_BASE_URL,
    DEFAULT_OPENROUTER_MODEL,
    STEM_TYPES,
    InstrumentalLoopConfig,
    VocalLoopConfig,
)
from mashedup_ingest.db import LibraryDB
from mashedup_ingest.loop_extractor import _compute_seam_score
from mashedup_ingest.models import BeatGrid, LoopRecord, Section, StemPaths, WordToken
from mashedup_ingest.vocal_extractor import (
    _canonical_bar_downbeats,
    _compute_vocal_seam_score,
    _disambiguate_label,
    _evaluate_start_boundary,
)
from mashedup_ingest.vocals import filter_hallucinated_words, is_hallucination_phrase

logger = logging.getLogger(__name__)

_VALID_SECTION_LABELS: dict[str, str] = {
    "intro": "intro",
    "start": "intro",
    "verse": "verse",
    "pre-chorus": "verse",
    "prechorus": "verse",
    "build": "break",
    "buildup": "break",
    "build-up": "break",
    "break": "break",
    "breakdown": "break",
    "bridge": "bridge",
    "chorus": "chorus",
    "hook": "chorus",
    "refrain": "chorus",
    "drop": "drop",
    "instrumental": "drop",
    "solo": "drop",
    "outro": "outro",
    "end": "outro",
}

_TRAILING_BAR_TAG_RE = re.compile(r"\s*[·•|-]\s*\d+\s*(?:b|bars?)\s*$", re.IGNORECASE)
_CODE_FENCE_RE = re.compile(r"```(?:json)?\s*(.*?)\s*```", re.DOTALL | re.IGNORECASE)

SYSTEM_PROMPT = """You are a world-class live DJ, remix deck programmer, and stem mashup producer.
You are listening to an audio track AND given its exact beatgrid bar map + per-bar isolated stem activity levels (Drums, Bass, Melody, Vocals) + optional rough Whisper lyrics.

Your job is to pick the BEST, most iconic, cleanest-looping samples for each of the 4 Remix Deck stem columns (drums, bass, melody, vocals) AND identify the song's musical sections.

CRITICAL RULES FOR GREAT LIVE MASHUP LOOPS:
1. QUALITY OVER QUANTITY:
   - Select 3 to 8 distinct, genuinely useful loops per stem (NEVER pad with boring filler or near-duplicates!).
   - If a stem is absent (e.g. instrumental track with no vocals), return an empty list `[]` for that stem.
   - NEVER pick bars where that stem is marked `-` (silent) in the bar map!
2. EXACT MUSICAL PHRASING & LOOPABILITY:
   - Every loop is specified by integer `start_bar` (0-indexed from the bar map) and `bar_count`.
   - Use ONLY musical power-of-2 bar lengths: `4`, `8`, or `16` for drums/bass/melody; `2`, `4`, `8`, `16`, or `32` for vocals.
   - Prefer phrase-aligned starts (multiples of 4 or 8 bars, or exact section/hook entry bars).
   - Loops MUST loop cleanly! Avoid trapping sudden breakdown drop-outs, huge crash-cymbal transitions, or risers inside a steady groove loop (unless you explicitly label a 4b/8b loop as a Build/Riser).
   - Double-check timestamps in the bar map! Match what you HEAR in the audio to the exact timestamp (`mm:ss.t`) in the bar map to get the exact `start_bar`.
3. STEM-SPECIFIC CURATION (ordered minimal -> peak energy via `energy` 0.1..1.0):
   - **drums**: Progress from minimal/sparse (`Kick & Rim`, `Intro Groove`, `Stripped Beat`) -> mid (`Open Hat Groove`, `Verse Drums`, `Build Roll`) -> peak (`Full Drop Drums`, `Peak Groove`). Pick clean, tight percussion grooves DJs love layering under other tracks.
   - **bass**: Pick the track's actual distinct basslines (`Warm Sub Pulse`, `Funky Bass Riff`, `Drop Bassline`, `Breakdown Bass`). Check the `Bass` column in the bar map so the bass is genuinely playing!
   - **melody**: Pick the track's signature hooks, chords, synth leads, brass/horn stabs, guitar/piano riffs, and atmospheric pads (`Warm Pad`, `Piano Chords`, `Horn Riff`, `Main Synth Hook`). Check the `Mel` column so melody is actually active!
   - **vocals**: THIS IS THE MOST IMPORTANT COLUMN FOR MASHUPS!
     - Trust YOUR OWN EARS on the audio over the rough Whisper column (Whisper often hallucinates "Thank you" / "Transcribed by" or misses stylized singing).
     - Pick the track's iconic FULL CHORUS (8b/16b/32b), memorable verse/bridge phrases (8b/16b), AND punchy repeatable vocal hooks/chants (2b/4b) that sound killer looped over another track's drop!
     - Start on the exact bar where the vocal phrase enters (no multi-bar dead air at the start or end!).
     - Provide accurate `lyrics_text` for what is actually sung in that loop (or `null` if wordless vocalise/oohs/chops).
4. CONCISE DJ PAD LABELS:
   - Keep `label` crisp and descriptive (max ~28 chars), WITHOUT appending bar length (we append `· 8b` automatically).
   - Good examples: `Kick + Hats Intro`, `Slap Bass Groove`, `Funky Horn Riff`, `Chorus: Ain't Nobody`, `Hook: Put Your Hands Up`.
   - Bad examples: `Variation`, `Loop 1`, `Break Pad #2`.
5. SONG SECTIONS:
   - Identify clean musical sections covering the track (`intro`, `verse`, `break`, `chorus`, `drop`, `bridge`, `outro`) using exact `start_bar` and `end_bar`.

Respond with ONLY valid JSON matching this exact schema (no markdown commentary outside JSON):
{
  "sections": [
    {"label": "intro", "start_bar": 0, "end_bar": 16}
  ],
  "loops": {
    "drums": [
      {"start_bar": 0, "bar_count": 8, "label": "Kick & Rim Intro", "energy": 0.25}
    ],
    "bass": [
      {"start_bar": 16, "bar_count": 8, "label": "Funky Bass Riff", "energy": 0.70}
    ],
    "melody": [
      {"start_bar": 32, "bar_count": 8, "label": "Bright Piano Chords", "energy": 0.80}
    ],
    "vocals": [
      {"start_bar": 32, "bar_count": 16, "label": "Chorus: Main Hook", "lyrics_text": "exact sung lyrics here", "energy": 0.95}
    ]
  }
}"""


@dataclass(slots=True)
class AISelectionResult:
    """Validated loops and optional refined sections returned by OpenRouter AI."""

    loops: list[LoopRecord]
    sections: list[Section] = field(default_factory=list)
    model: str = DEFAULT_OPENROUTER_MODEL
    prompt_tokens: int | None = None
    completion_tokens: int | None = None
    stem_counts: dict[str, int] = field(default_factory=dict)


def load_ai_settings_from_db(db: LibraryDB | None) -> dict[str, Any]:
    """Load persisted OpenRouter AI sample selector settings from SQLite `app_settings`."""
    if db is None:
        return {}
    raw = db.get_setting(AI_SELECTOR_SETTINGS_KEY)
    if not raw:
        return {}
    try:
        parsed = json.loads(raw)
        return parsed if isinstance(parsed, dict) else {}
    except Exception:
        return {}


def resolve_ai_selector_config(
    config: AISelectorConfig | None = None,
    db: LibraryDB | None = None,
) -> AISelectorConfig:
    """Merge explicit config, environment variables, and SQLite `app_settings`."""
    base = config or AISelectorConfig()
    saved = load_ai_settings_from_db(db)

    # Determine enabled state: explicit False in config disables; otherwise honor DB setting (default True if key exists)
    if config is not None and config.enabled is False:
        enabled = False
    elif "enabled" in saved:
        enabled = bool(saved["enabled"])
    else:
        enabled = base.enabled

    env_key = os.environ.get("OPENROUTER_API_KEY", "").strip()
    saved_key = str(saved.get("api_key") or "").strip()
    api_key = (base.api_key or "").strip() or env_key or saved_key or None

    env_model = os.environ.get("MASHEDUP_OPENROUTER_MODEL", "").strip()
    saved_model = str(saved.get("model") or "").strip()
    if base.model and base.model != DEFAULT_OPENROUTER_MODEL:
        model = base.model.strip()
    else:
        model = env_model or saved_model or base.model or DEFAULT_OPENROUTER_MODEL

    if config is not None and config.update_sections is False:
        update_sections = False
    elif "update_sections" in saved:
        update_sections = bool(saved["update_sections"])
    else:
        update_sections = base.update_sections

    return AISelectorConfig(
        enabled=enabled,
        api_key=api_key,
        model=model,
        base_url=(base.base_url or DEFAULT_OPENROUTER_BASE_URL).rstrip("/"),
        timeout_sec=base.timeout_sec,
        audio_bitrate_kbps=base.audio_bitrate_kbps,
        audio_sample_rate=base.audio_sample_rate,
        max_loops_per_stem=base.max_loops_per_stem,
        update_sections=update_sections,
        fallback_to_heuristic=base.fallback_to_heuristic,
    )


def select_loops_with_openrouter(
    audio_path: Path | None,
    stems: StemPaths,
    beatgrid: BeatGrid,
    track_id: str,
    title: str | None = None,
    artist: str | None = None,
    musical_key: str | None = None,
    camelot_key: str | None = None,
    words: list[WordToken] | None = None,
    stem_audios: dict[str, tuple[np.ndarray, int]] | None = None,
    ai_config: AISelectorConfig | None = None,
    inst_config: InstrumentalLoopConfig | None = None,
    vocal_config: VocalLoopConfig | None = None,
) -> AISelectionResult:
    """Analyze track audio + beatgrid + 4-stem energy map via OpenRouter and return validated loops."""
    cfg = ai_config or AISelectorConfig()
    inst_cfg = inst_config or InstrumentalLoopConfig()
    voc_cfg = vocal_config or VocalLoopConfig()

    api_key = (cfg.api_key or "").strip()
    if not api_key:
        raise ValueError("OpenRouter API key is not configured.")

    downbeats = _canonical_bar_downbeats(beatgrid.num_beats, beatgrid.downbeat_indices)
    n_bars = len(downbeats) - 1
    if n_bars < 1:
        return AISelectionResult(loops=[], sections=[], model=cfg.model)

    # 1. Load isolated stems (reusing preloaded arrays if supplied)
    loaded_stems: dict[str, tuple[np.ndarray, int]] = {}
    for st in STEM_TYPES:
        if stem_audios and st in stem_audios:
            loaded_stems[st] = stem_audios[st]
        else:
            y, sr = load_audio(stems.path_for(st), sr=inst_cfg.analysis_sr, mono=True)
            loaded_stems[st] = (y.astype(np.float32, copy=False), sr)

    vocals_y, vocals_sr = loaded_stems["vocals"]
    clean_words = filter_hallucinated_words(
        words or [],
        audio=vocals_y,
        sr=vocals_sr,
        silence_threshold_dbfs=voc_cfg.silence_threshold_dbfs,
        min_confidence=voc_cfg.min_word_confidence,
    )

    # 2. Compute per-bar 4-stem RMS dBFS profile & activity matrix
    bar_db, bar_active, bar_tiers, stem_active_flags = _compute_bar_stem_profile(
        loaded_stems=loaded_stems,
        beatgrid=beatgrid,
        downbeats=downbeats,
        inst_silence_db=inst_cfg.silence_threshold_dbfs,
        vocal_silence_db=voc_cfg.silence_threshold_dbfs,
    )

    # 3. Build compact, beatgrid-grounded prompt text
    prompt_text = _build_user_prompt(
        title=title,
        artist=artist,
        beatgrid=beatgrid,
        downbeats=downbeats,
        musical_key=musical_key,
        camelot_key=camelot_key,
        bar_tiers=bar_tiers,
        stem_active_flags=stem_active_flags,
        clean_words=clean_words,
        max_loops_per_stem=cfg.max_loops_per_stem,
    )

    # 4. Encode track mix to lightweight mono MP3 for native multimodal listening
    duration_sec = beatgrid.beat_time(downbeats[-1])
    bitrate = cfg.audio_bitrate_kbps if duration_sec <= 540.0 else min(cfg.audio_bitrate_kbps, 32)
    audio_b64, audio_fmt = encode_track_for_openrouter(
        audio_path=audio_path,
        stems=stems,
        bitrate_kbps=bitrate,
        sample_rate=cfg.audio_sample_rate,
    )

    # 5. Call OpenRouter multimodal chat/completions API
    payload, usage = call_openrouter_audio_selector(
        api_key=api_key,
        model=cfg.model,
        base_url=cfg.base_url,
        prompt_text=prompt_text,
        audio_b64=audio_b64,
        audio_format=audio_fmt,
        timeout_sec=cfg.timeout_sec,
    )

    # 6. Ground, snap, validate, and score returned sections & loops on actual stems + beatgrid
    sections = _parse_and_validate_sections(
        raw_sections=payload.get("sections"),
        beatgrid=beatgrid,
        downbeats=downbeats,
    )

    effective_bg = BeatGrid(
        beat_times=beatgrid.beat_times,
        downbeat_indices=downbeats,
        sections=sections if (cfg.update_sections and sections) else beatgrid.sections,
        avg_bpm=beatgrid.avg_bpm,
        bpm_std=beatgrid.bpm_std,
        is_variable_bpm=beatgrid.is_variable_bpm,
        tracker_backend=beatgrid.tracker_backend,
        structure_backend=f"openrouter:{cfg.model}" if (cfg.update_sections and sections) else beatgrid.structure_backend,
    )

    loops, stem_counts = _ground_ai_loops(
        raw_loops=payload.get("loops"),
        loaded_stems=loaded_stems,
        bar_db=bar_db,
        bar_active=bar_active,
        beatgrid=effective_bg,
        downbeats=downbeats,
        clean_words=clean_words,
        track_id=track_id,
        max_loops_per_stem=cfg.max_loops_per_stem,
        inst_cfg=inst_cfg,
        voc_cfg=voc_cfg,
    )

    return AISelectionResult(
        loops=loops,
        sections=sections,
        model=cfg.model,
        prompt_tokens=usage.get("prompt_tokens"),
        completion_tokens=usage.get("completion_tokens"),
        stem_counts=stem_counts,
    )


def encode_track_for_openrouter(
    audio_path: Path | None,
    stems: StemPaths | None,
    bitrate_kbps: int = 48,
    sample_rate: int = 24000,
) -> tuple[str, str]:
    """Encode full track (or summed stems) into a compact base64 mono MP3 (or WAV fallback)."""
    ffmpeg = shutil.which("ffmpeg")

    with tempfile.TemporaryDirectory(prefix="mashedup_or_audio_") as tmp_dir:
        tmp_path = Path(tmp_dir)
        src_path: Path | None = audio_path if (audio_path and audio_path.is_file()) else None

        # If original source file was moved/deleted or is a demo stem path, mix the 4 cached stems
        if src_path is None or (
            stems is not None and src_path.parent.resolve() == stems.stems_dir.resolve()
        ):
            if stems is None:
                raise FileNotFoundError("No source audio or stems available to encode for OpenRouter.")
            mixed_wav = tmp_path / "mix.wav"
            _mix_stems_to_wav(stems, mixed_wav, target_sr=sample_rate)
            src_path = mixed_wav

        if ffmpeg:
            out_mp3 = tmp_path / "track.mp3"
            cmd = [
                ffmpeg,
                "-y",
                "-v",
                "error",
                "-i",
                str(src_path),
                "-vn",
                "-ac",
                "1",
                "-ar",
                str(sample_rate),
                "-b:a",
                f"{bitrate_kbps}k",
                str(out_mp3),
            ]
            proc = subprocess.run(cmd, capture_output=True, text=True, check=False)
            if proc.returncode == 0 and out_mp3.is_file() and out_mp3.stat().st_size > 0:
                return base64.b64encode(out_mp3.read_bytes()).decode("ascii"), "mp3"
            logger.warning("ffmpeg MP3 encode failed (%s); falling back to 16kHz mono WAV", proc.stderr.strip())

        # Fallback: 16kHz mono 16-bit WAV
        y, sr = load_audio(src_path, sr=16000, mono=True)
        out_wav = tmp_path / "track.wav"
        sf.write(str(out_wav), y, sr, subtype="PCM_16")
        return base64.b64encode(out_wav.read_bytes()).decode("ascii"), "wav"


def _mix_stems_to_wav(stems: StemPaths, out_wav: Path, target_sr: int = 24000) -> None:
    arrays: list[np.ndarray] = []
    for st in STEM_TYPES:
        p = stems.path_for(st)
        if p.is_file():
            y, _ = load_audio(p, sr=target_sr, mono=True)
            arrays.append(y.astype(np.float32, copy=False))
    if not arrays:
        raise FileNotFoundError(f"No stem files found in {stems.stems_dir}")
    max_len = max(len(a) for a in arrays)
    mixed = np.zeros(max_len, dtype=np.float32)
    for a in arrays:
        mixed[: len(a)] += a
    peak = float(np.max(np.abs(mixed))) if mixed.size else 0.0
    if peak > 0.98:
        mixed *= 0.96 / peak
    sf.write(str(out_wav), mixed, target_sr, subtype="PCM_16")


def call_openrouter_audio_selector(
    api_key: str,
    model: str,
    base_url: str,
    prompt_text: str,
    audio_b64: str,
    audio_format: str = "mp3",
    timeout_sec: float = 120.0,
) -> tuple[dict[str, Any], dict[str, Any]]:
    """Send multimodal audio + bar-map prompt to OpenRouter and return parsed JSON object + usage."""
    url = f"{base_url.rstrip('/')}/chat/completions"
    headers = {
        "Authorization": f"Bearer {api_key}",
        "Content-Type": "application/json",
        "HTTP-Referer": "https://mashedup.local",
        "X-Title": "MashedUp",
    }

    body: dict[str, Any] = {
        "model": model,
        "temperature": 0.2,
        "response_format": {"type": "json_object"},
        "messages": [
            {"role": "system", "content": SYSTEM_PROMPT},
            {
                "role": "user",
                "content": [
                    {"type": "text", "text": prompt_text},
                    {
                        "type": "input_audio",
                        "input_audio": {
                            "data": audio_b64,
                            "format": audio_format,
                        },
                    },
                ],
            },
        ],
    }

    resp = requests.post(url, headers=headers, json=body, timeout=timeout_sec)

    # Some providers/models reject `response_format: {"type": "json_object"}` — retry cleanly without it
    if resp.status_code == 400 and "response_format" in resp.text.lower():
        body.pop("response_format", None)
        resp = requests.post(url, headers=headers, json=body, timeout=timeout_sec)

    if resp.status_code >= 400:
        detail = _extract_error_message(resp)
        raise RuntimeError(f"OpenRouter API error ({resp.status_code}): {detail}")

    data = resp.json()
    if "error" in data:
        err_msg = data["error"].get("message") if isinstance(data["error"], dict) else str(data["error"])
        raise RuntimeError(f"OpenRouter error: {err_msg}")

    choices = data.get("choices") or []
    if not choices:
        raise RuntimeError("OpenRouter returned no choices.")

    message = choices[0].get("message") or {}
    content = message.get("content")
    if isinstance(content, list):
        text_parts = [
            str(part.get("text", ""))
            for part in content
            if isinstance(part, dict) and part.get("type") == "text"
        ]
        raw_text = "\n".join(text_parts).strip()
    else:
        raw_text = str(content or "").strip()

    if not raw_text:
        raise RuntimeError("OpenRouter returned an empty response.")

    parsed = parse_json_response(raw_text)
    usage = data.get("usage") if isinstance(data.get("usage"), dict) else {}
    return parsed, usage


def parse_json_response(raw_text: str) -> dict[str, Any]:
    """Parse a JSON object from model output, tolerating markdown fences or preamble."""
    text = raw_text.strip()
    try:
        obj = json.loads(text)
        if isinstance(obj, dict):
            return obj
    except json.JSONDecodeError:
        pass

    fence_match = _CODE_FENCE_RE.search(text)
    if fence_match:
        try:
            obj = json.loads(fence_match.group(1).strip())
            if isinstance(obj, dict):
                return obj
        except json.JSONDecodeError:
            pass

    start = text.find("{")
    end = text.rfind("}")
    if start != -1 and end > start:
        try:
            obj = json.loads(text[start : end + 1])
            if isinstance(obj, dict):
                return obj
        except json.JSONDecodeError as exc:
            raise ValueError(f"Failed to parse JSON from model response: {exc}") from exc

    raise ValueError("Model response did not contain a valid JSON object.")


def check_openrouter_connection(
    api_key: str,
    model: str = DEFAULT_OPENROUTER_MODEL,
    base_url: str = DEFAULT_OPENROUTER_BASE_URL,
    timeout_sec: float = 15.0,
) -> dict[str, Any]:
    """Validate OpenRouter API key and verify whether the chosen model accepts audio input."""
    key = api_key.strip()
    if not key:
        return {
            "ok": False,
            "model": model,
            "supports_audio": False,
            "message": "No OpenRouter API key provided.",
        }

    base = base_url.rstrip("/")
    headers = {
        "Authorization": f"Bearer {key}",
        "HTTP-Referer": "https://mashedup.local",
        "X-Title": "MashedUp",
    }

    # 1. Verify key validity via /key
    try:
        key_resp = requests.get(f"{base}/key", headers=headers, timeout=timeout_sec)
    except requests.RequestException as exc:
        return {
            "ok": False,
            "model": model,
            "supports_audio": False,
            "message": f"Network error reaching OpenRouter: {exc}",
        }

    if key_resp.status_code >= 400:
        return {
            "ok": False,
            "model": model,
            "supports_audio": False,
            "message": f"Invalid OpenRouter key ({key_resp.status_code}): {_extract_error_message(key_resp)}",
        }

    key_info = key_resp.json().get("data") or {}
    key_label = key_info.get("label") or "OpenRouter Key"

    # 2. Check model catalog for audio modality support
    supports_audio = True
    model_found = False
    model_note = ""
    try:
        models_resp = requests.get(f"{base}/models", timeout=timeout_sec)
        if models_resp.status_code == 200:
            all_models = models_resp.json().get("data") or []
            match = next((m for m in all_models if m.get("id") == model), None)
            if match is not None:
                model_found = True
                modalities = (match.get("architecture") or {}).get("input_modalities") or []
                supports_audio = "audio" in modalities
                if not supports_audio:
                    model_note = (
                        f" Warning: '{model}' does not advertise audio input "
                        f"(modalities: {', '.join(modalities) or 'text'}). Use a Gemini or GPT-Audio model."
                    )
            else:
                model_note = f" Note: '{model}' was not found in the public model catalog."
    except Exception:
        pass

    if not supports_audio:
        return {
            "ok": False,
            "model": model,
            "supports_audio": False,
            "key_label": key_label,
            "message": f"Key '{key_label}' is valid, but{model_note}",
        }

    status_note = "audio input verified" if model_found else "ready"
    return {
        "ok": True,
        "model": model,
        "supports_audio": True,
        "key_label": key_label,
        "message": f"Connected ({key_label}) · {model} ({status_note}).{model_note}",
    }


def _extract_error_message(resp: requests.Response) -> str:
    try:
        data = resp.json()
        if isinstance(data, dict):
            err = data.get("error")
            if isinstance(err, dict) and err.get("message"):
                return str(err["message"])
            if err:
                return str(err)
            if data.get("message"):
                return str(data["message"])
    except Exception:
        pass
    return resp.text.strip()[:240] or f"HTTP {resp.status_code}"


# ---------------------------------------------------------------------------
# Per-bar 4-stem acoustic profiler & prompt builder
# ---------------------------------------------------------------------------


def _compute_bar_stem_profile(
    loaded_stems: dict[str, tuple[np.ndarray, int]],
    beatgrid: BeatGrid,
    downbeats: list[int],
    inst_silence_db: float,
    vocal_silence_db: float,
) -> tuple[dict[str, list[float]], dict[str, list[bool]], dict[str, list[str]], dict[str, bool]]:
    """Compute per-bar RMS dBFS, active flags, and compact tier labels for all 4 stems."""
    n_bars = len(downbeats) - 1
    bar_db: dict[str, list[float]] = {}
    bar_active: dict[str, list[bool]] = {}
    bar_tiers: dict[str, list[str]] = {}
    stem_active_flags: dict[str, bool] = {}

    for st in STEM_TYPES:
        y, sr = loaded_stems[st]
        dur = len(y) / float(sr) if sr > 0 else 0.0
        silence_thresh = vocal_silence_db if st == "vocals" else inst_silence_db

        dbs: list[float] = []
        for b in range(n_bars):
            t0 = max(0.0, min(dur, beatgrid.beat_time(downbeats[b])))
            t1 = max(t0, min(dur, beatgrid.beat_time(downbeats[b + 1])))
            s0 = int(round(t0 * sr))
            s1 = int(round(t1 * sr))
            seg = y[s0:s1]
            db = rms_dbfs(seg) if seg.size > 32 else -120.0
            dbs.append(db)

        raw_active = [db >= silence_thresh for db in dbs]
        active_vals = [db for db, act in zip(dbs, raw_active) if act]

        if not active_vals:
            bar_db[st] = dbs
            bar_active[st] = [False] * n_bars
            bar_tiers[st] = ["-"] * n_bars
            stem_active_flags[st] = False
            continue

        p85 = float(np.percentile(active_vals, 85))
        # Adaptive active floor filters out quiet bleed/reverb tails
        adaptive_floor = max(silence_thresh, p85 - (11.0 if st == "vocals" else 13.0))
        active = [db >= adaptive_floor for db in dbs]
        if not any(active):
            active = raw_active

        tiers: list[str] = []
        for db, act in zip(dbs, active):
            if not act:
                tiers.append("-")
            elif db >= p85 - 1.5:
                tiers.append("PEAK")
            elif db >= p85 - 4.5:
                tiers.append("high")
            elif db >= p85 - 8.5:
                tiers.append("mid")
            else:
                tiers.append("low")

        bar_db[st] = dbs
        bar_active[st] = active
        bar_tiers[st] = tiers
        stem_active_flags[st] = any(active)

    return bar_db, bar_active, bar_tiers, stem_active_flags


def _fmt_mmss(sec: float) -> str:
    sec = max(0.0, sec)
    m = int(sec // 60)
    s = sec - m * 60
    return f"{m:02d}:{s:04.1f}"


def _build_user_prompt(
    title: str | None,
    artist: str | None,
    beatgrid: BeatGrid,
    downbeats: list[int],
    musical_key: str | None,
    camelot_key: str | None,
    bar_tiers: dict[str, list[str]],
    stem_active_flags: dict[str, bool],
    clean_words: list[WordToken],
    max_loops_per_stem: int,
) -> str:
    n_bars = len(downbeats) - 1
    duration_sec = beatgrid.beat_time(downbeats[-1])
    step = 1 if n_bars <= 220 else 2

    lines: list[str] = [
        f"Track: {title or 'Unknown'} — {artist or 'Unknown'}",
        f"BPM: {beatgrid.avg_bpm:.1f} ({'variable' if beatgrid.is_variable_bpm else 'fixed'}) | "
        f"Key: {camelot_key or '?'} ({musical_key or '?'}) | "
        f"Duration: {_fmt_mmss(duration_sec)} | Total Bars: {n_bars} (bar 0..{n_bars - 1})",
        f"Max loops per stem: {max_loops_per_stem} (pick 3–{max_loops_per_stem} great distinct loops; fewer if sparse; [] if silent)",
        "Active stems detected: "
        + ", ".join(f"{st}={'YES' if stem_active_flags[st] else 'SILENT'}" for st in STEM_TYPES),
        "",
        "BEATGRID BAR MAP (exact bar index -> timestamp, coarse section, isolated stem activity, rough Whisper lyrics):",
        "Bar | Time    | Sec    | Drm  | Bas  | Mel  | Vox  | Rough Lyrics",
    ]

    tier_rank = {"-": 0, "low": 1, "mid": 2, "high": 3, "PEAK": 4}
    rank_tier = {v: k for k, v in tier_rank.items()}

    for b in range(0, n_bars, step):
        b_end = min(n_bars, b + step)
        t0 = beatgrid.beat_time(downbeats[b])
        t1 = beatgrid.beat_time(downbeats[b_end])
        sec = beatgrid.section_at_beat(downbeats[b])
        sec_lbl = (sec.label[:6] if sec else "—").ljust(6)

        st_cells: list[str] = []
        for st in STEM_TYPES:
            best_rank = max(tier_rank[bar_tiers[st][k]] for k in range(b, b_end))
            st_cells.append(rank_tier[best_rank].ljust(4))

        bar_words = [
            w.clean_text
            for w in clean_words
            if t0 - 0.12 <= w.start_sec < t1 - 0.05
        ]
        lyric_str = " ".join(bar_words).strip()
        if lyric_str and is_hallucination_phrase(lyric_str):
            lyric_str = ""
        if len(lyric_str) > 64:
            lyric_str = lyric_str[:61].rstrip() + "..."

        lines.append(
            f"{b:3d} | {_fmt_mmss(t0)} | {sec_lbl} | "
            f"{st_cells[0]} | {st_cells[1]} | {st_cells[2]} | {st_cells[3]} | {lyric_str}"
        )

    lines.append("")
    lines.append(
        "Listen carefully to the full attached audio, cross-reference timestamps with the Bar Map above, "
        "and return ONLY the JSON object with `sections` and `loops` (`drums`, `bass`, `melody`, `vocals`)."
    )
    return "\n".join(lines)


# ---------------------------------------------------------------------------
# Deterministic beatgrid grounding, ±2 bar stem snapping & DSP validation
# ---------------------------------------------------------------------------


def _parse_and_validate_sections(
    raw_sections: Any,
    beatgrid: BeatGrid,
    downbeats: list[int],
) -> list[Section]:
    n_bars = len(downbeats) - 1
    if not isinstance(raw_sections, list) or n_bars < 1:
        return []

    parsed: list[tuple[int, int, str]] = []
    for item in raw_sections:
        if not isinstance(item, dict):
            continue
        raw_lbl = str(item.get("label") or "").strip().lower()
        label = _VALID_SECTION_LABELS.get(raw_lbl)
        if not label:
            continue

        s_bar = _coerce_bar_index(item.get("start_bar"), item.get("start_sec"), beatgrid, downbeats)
        e_bar = _coerce_bar_index(item.get("end_bar"), item.get("end_sec"), beatgrid, downbeats)
        if s_bar is None or e_bar is None:
            continue
        s_bar = max(0, min(n_bars - 1, s_bar))
        e_bar = max(s_bar + 1, min(n_bars, e_bar))
        parsed.append((s_bar, e_bar, label))

    if not parsed:
        return []

    parsed.sort(key=lambda x: (x[0], x[1]))

    # Resolve overlaps cleanly and merge adjacent same-label sections
    cleaned: list[list[Any]] = []
    for s_bar, e_bar, label in parsed:
        if cleaned:
            prev = cleaned[-1]
            if s_bar < prev[1]:
                # Clamp previous end to new start if non-empty, else advance new start
                if s_bar > prev[0]:
                    prev[1] = s_bar
                else:
                    s_bar = prev[1]
            if e_bar <= s_bar:
                continue
            if prev[2] == label and s_bar <= prev[1] + 2:
                prev[1] = max(prev[1], e_bar)
                continue
        cleaned.append([s_bar, e_bar, label])

    if not cleaned:
        return []

    # Extend first/last section slightly if within 2 bars of track boundaries
    if cleaned[0][0] <= 2:
        cleaned[0][0] = 0
    if n_bars - cleaned[-1][1] <= 2:
        cleaned[-1][1] = n_bars

    sections: list[Section] = []
    for s_bar, e_bar, label in cleaned:
        sb = downbeats[s_bar]
        eb = downbeats[e_bar]
        if eb <= sb:
            continue
        sections.append(
            Section(
                label=label,
                start_beat=sb,
                end_beat=eb,
                start_sec=round(beatgrid.beat_time(sb), 4),
                end_sec=round(beatgrid.beat_time(eb), 4),
            )
        )
    return sections


def _coerce_bar_index(
    bar_val: Any,
    sec_val: Any,
    beatgrid: BeatGrid,
    downbeats: list[int],
) -> int | None:
    if bar_val is not None:
        try:
            return int(round(float(bar_val)))
        except (TypeError, ValueError):
            pass
    if sec_val is not None:
        try:
            t = float(sec_val)
            db_times = [beatgrid.beat_time(b) for b in downbeats]
            return int(np.argmin(np.abs(np.asarray(db_times) - t)))
        except (TypeError, ValueError):
            pass
    return None


def _snap_bar_count(raw_bars: int, stem_type: str, n_bars: int) -> int:
    allowed = (2, 4, 8, 16, 32) if stem_type == "vocals" else (4, 8, 16)
    fitting = [b for b in allowed if b <= n_bars]
    if not fitting:
        return max(1, min(n_bars, raw_bars))
    # Snap to nearest allowed power-of-2 bar count
    return min(fitting, key=lambda b: (abs(b - raw_bars), -b))


def _refine_start_bar_for_stem(
    start_bar: int,
    bar_count: int,
    stem_type: str,
    bar_db: list[float],
    bar_active: list[bool],
    n_bars: int,
) -> int | None:
    """Verify the selected window is audible in the isolated stem; snap within ±2 bars if drifted."""
    max_start = n_bars - bar_count
    if max_start < 0:
        return None
    base_start = max(0, min(max_start, start_bar))

    def _window_score(s: int) -> tuple[float, float, float]:
        act_slice = bar_active[s : s + bar_count]
        db_slice = bar_db[s : s + bar_count]
        act_ratio = sum(1 for a in act_slice if a) / float(max(1, bar_count))
        starts_active = 1.0 if act_slice[0] else 0.0
        mean_db = float(np.mean(db_slice)) if db_slice else -120.0
        phrase_bonus = 0.08 if (s % 4 == 0) else 0.0
        dist_penalty = 0.04 * abs(s - base_start)
        score = act_ratio + 0.35 * starts_active + phrase_bonus - dist_penalty
        return score, act_ratio, mean_db

    base_score, base_ratio, base_db = _window_score(base_start)
    min_ratio = 0.45 if stem_type == "vocals" else 0.50

    # If the model's exact bar choice already starts active and has solid stem coverage, keep it!
    if base_ratio >= min_ratio and bar_active[base_start]:
        return base_start

    # Otherwise probe ±1 and ±2 bars to fix slight audio-to-bar drift
    best_s = base_start
    best_tuple = (base_score, base_ratio, base_db)
    for delta in (-1, 1, -2, 2):
        cand_s = base_start + delta
        if 0 <= cand_s <= max_start:
            t = _window_score(cand_s)
            if t[0] > best_tuple[0] + 0.05:
                best_tuple = t
                best_s = cand_s

    # Reject completely silent / dead-air picks
    if best_tuple[1] < (0.25 if bar_count <= 2 else 0.35):
        return None
    return best_s


def _clean_dj_label(raw_label: str, stem_type: str, bar_count: int, lyrics_text: str | None) -> str:
    txt = _TRAILING_BAR_TAG_RE.sub("", (raw_label or "").strip()).strip()
    if not txt:
        if stem_type == "vocals" and lyrics_text:
            snippet = lyrics_text.strip()
            if len(snippet) > 24:
                snippet = snippet[:21].rstrip(",.;:!? ") + "..."
            txt = f'"{snippet}"'
        else:
            txt = f"{stem_type.capitalize()} Loop"
    if len(txt) > 36:
        txt = txt[:33].rstrip(",.;:!? ") + "..."
    return f"{txt} · {bar_count}b"


def _detect_acoustic_pickup_ms(
    y: np.ndarray,
    sr: int,
    start_sec: float,
    max_pickup_sec: float,
    min_pickup_sec: float,
    silence_db: float,
) -> float:
    """Fallback acoustic pre-beat vocal onset detector when Whisper missed a pickup syllable."""
    if start_sec <= min_pickup_sec or y.size == 0:
        return 0.0
    s_downbeat = int(round(start_sec * sr))
    s_min = max(0, int(round((start_sec - max_pickup_sec) * sr)))
    if s_downbeat <= s_min + int(0.04 * sr):
        return 0.0

    # Check if vocal energy is already sounding right at the downbeat
    post_seg = y[s_downbeat : min(len(y), s_downbeat + int(0.18 * sr))]
    if post_seg.size < 64 or rms_dbfs(post_seg) < silence_db:
        return 0.0

    # Walk backward in 20ms hops from start_sec while audio stays above silence_db + 2dB
    hop = max(64, int(0.02 * sr))
    thresh = silence_db + 2.0
    pos = s_downbeat
    contiguous_start = s_downbeat
    while pos - hop >= s_min:
        chunk = y[pos - hop : pos]
        if rms_dbfs(chunk) >= thresh:
            contiguous_start = pos - hop
            pos -= hop
        else:
            break

    lead_sec = (s_downbeat - contiguous_start) / float(sr)
    # Only accept a clean pickup if there is real breath/silence right before it
    if min_pickup_sec <= lead_sec <= max_pickup_sec:
        pre_breath = y[max(0, contiguous_start - int(0.08 * sr)) : contiguous_start]
        if pre_breath.size < 32 or rms_dbfs(pre_breath) < thresh:
            return round(lead_sec * 1000.0, 1)
    return 0.0


def _ground_ai_loops(
    raw_loops: Any,
    loaded_stems: dict[str, tuple[np.ndarray, int]],
    bar_db: dict[str, list[float]],
    bar_active: dict[str, list[bool]],
    beatgrid: BeatGrid,
    downbeats: list[int],
    clean_words: list[WordToken],
    track_id: str,
    max_loops_per_stem: int,
    inst_cfg: InstrumentalLoopConfig,
    voc_cfg: VocalLoopConfig,
) -> tuple[list[LoopRecord], dict[str, int]]:
    if not isinstance(raw_loops, dict):
        return [], {st: 0 for st in STEM_TYPES}

    n_bars = len(downbeats) - 1
    beat_dur = beatgrid.median_beat_duration()
    max_pickup_sec = min(voc_cfg.max_pickup_beats * beat_dur, voc_cfg.max_pickup_ms / 1000.0)
    min_pickup_sec = voc_cfg.min_pickup_ms / 1000.0
    tol_sec = voc_cfg.word_boundary_tolerance_ms / 1000.0

    all_records: list[LoopRecord] = []
    stem_counts: dict[str, int] = {st: 0 for st in STEM_TYPES}

    for stem_type in STEM_TYPES:
        raw_items = raw_loops.get(stem_type)
        if not isinstance(raw_items, list) or not raw_items:
            continue

        y, sr = loaded_stems[stem_type]
        dur = len(y) / float(sr) if sr > 0 else 0.0
        silence_db = voc_cfg.silence_threshold_dbfs if stem_type == "vocals" else inst_cfg.silence_threshold_dbfs
        if rms_dbfs(y) < silence_db - 8.0:
            continue

        validated: list[dict[str, Any]] = []
        for item in raw_items:
            if not isinstance(item, dict):
                continue

            s_bar = _coerce_bar_index(item.get("start_bar"), item.get("start_sec"), beatgrid, downbeats)
            if s_bar is None:
                continue

            raw_bc = item.get("bar_count")
            if raw_bc is None and item.get("end_bar") is not None:
                try:
                    raw_bc = int(round(float(item["end_bar"]))) - s_bar
                except (TypeError, ValueError):
                    raw_bc = None
            if raw_bc is None:
                raw_bc = 8 if stem_type != "vocals" else 4
            try:
                raw_bc_int = max(1, int(round(float(raw_bc))))
            except (TypeError, ValueError):
                raw_bc_int = 8

            bar_count = _snap_bar_count(raw_bc_int, stem_type, n_bars)
            refined_start = _refine_start_bar_for_stem(
                start_bar=s_bar,
                bar_count=bar_count,
                stem_type=stem_type,
                bar_db=bar_db[stem_type],
                bar_active=bar_active[stem_type],
                n_bars=n_bars,
            )
            if refined_start is None:
                continue

            end_bar = refined_start + bar_count
            start_beat = downbeats[refined_start]
            end_beat = downbeats[end_bar]
            if end_beat <= start_beat:
                continue

            start_sec = beatgrid.beat_time(start_beat)
            end_sec = min(dur, beatgrid.beat_time(end_beat)) if dur > 0 else beatgrid.beat_time(end_beat)
            if end_sec <= start_sec + 0.35:
                continue

            # Deduplicate heavily overlapping loops of the same stem (allow short vocal hooks inside long choruses)
            is_dup = False
            for ex in validated:
                ov = max(0, min(end_beat, ex["end_beat"]) - max(start_beat, ex["start_beat"]))
                min_span = max(1, min(end_beat - start_beat, ex["end_beat"] - ex["start_beat"]))
                ov_ratio = ov / float(min_span)
                nested_vocal_ok = (
                    stem_type == "vocals"
                    and min(bar_count, ex["bar_count"]) <= 4
                    and max(bar_count, ex["bar_count"]) >= 8
                    and max(bar_count, ex["bar_count"]) >= min(bar_count, ex["bar_count"]) * 2
                )
                if not nested_vocal_ok and ov_ratio >= 0.65:
                    is_dup = True
                    break
                if start_beat == ex["start_beat"] and end_beat == ex["end_beat"]:
                    is_dup = True
                    break
            if is_dup:
                continue

            # Compute vocal pickup_ms + clean lyrics
            pickup_ms = 0.0
            lyrics_text: str | None = None
            if stem_type == "vocals":
                raw_lyr = item.get("lyrics_text")
                if isinstance(raw_lyr, str) and raw_lyr.strip() and not is_hallucination_phrase(raw_lyr):
                    lyrics_text = raw_lyr.strip()

                start_ok, pickup_sec = _evaluate_start_boundary(
                    start_sec=start_sec,
                    words=clean_words,
                    tol_sec=tol_sec,
                    min_pickup_sec=min_pickup_sec,
                    max_pickup_sec=max_pickup_sec,
                )
                if start_ok and pickup_sec > 0.0:
                    pickup_ms = round(pickup_sec * 1000.0, 1)
                else:
                    pickup_ms = _detect_acoustic_pickup_ms(
                        y=y,
                        sr=sr,
                        start_sec=start_sec,
                        max_pickup_sec=max_pickup_sec,
                        min_pickup_sec=min_pickup_sec,
                        silence_db=silence_db,
                    )

                eff_start_sec = max(0.0, start_sec - pickup_ms / 1000.0)
                if not lyrics_text and clean_words:
                    win_w = [
                        w.clean_text
                        for w in clean_words
                        if w.start_sec >= eff_start_sec - tol_sec and w.end_sec <= end_sec + tol_sec
                    ]
                    joined = " ".join(win_w).strip()
                    if joined and not is_hallucination_phrase(joined):
                        lyrics_text = joined

                seam = _compute_vocal_seam_score(y, sr, eff_start_sec, end_sec)
            else:
                eff_start_sec = start_sec
                seam = _compute_seam_score(y, sr, beatgrid, start_beat, end_beat)

            s_idx = max(0, int(round(eff_start_sec * sr)))
            e_idx = min(len(y), int(round(end_sec * sr)))
            seg = y[s_idx:e_idx]
            seg_rms_lin = float(np.sqrt(np.mean(np.square(seg, dtype=np.float64)))) if seg.size else 0.0

            try:
                model_energy = float(np.clip(float(item.get("energy", 0.5)), 0.05, 1.0))
            except (TypeError, ValueError):
                model_energy = 0.5

            sec_obj = beatgrid.section_at_beat(start_beat)
            sec_label = sec_obj.label if sec_obj else None

            validated.append(
                {
                    "start_beat": start_beat,
                    "end_beat": end_beat,
                    "bar_count": bar_count,
                    "start_sec": start_sec,
                    "end_sec": end_sec,
                    "pickup_ms": pickup_ms,
                    "lyrics_text": lyrics_text,
                    "raw_label": str(item.get("label") or ""),
                    "model_energy": model_energy,
                    "rms_lin": seg_rms_lin,
                    "seam_score": float(np.clip(seam, 0.0, 1.0)),
                    "section_label": sec_label,
                }
            )
            if len(validated) >= max_loops_per_stem:
                break

        if not validated:
            continue

        # Blend model's musical energy rank + actual isolated stem loudness, sort minimal -> peak
        rms_vals = [v["rms_lin"] for v in validated]
        r_lo, r_hi = min(rms_vals), max(rms_vals)
        for v in validated:
            rms_n = (v["rms_lin"] - r_lo) / (r_hi - r_lo) if (r_hi - r_lo) > 1e-8 else 0.5
            v["blended_energy"] = 0.60 * v["model_energy"] + 0.40 * rms_n

        validated.sort(key=lambda v: (v["blended_energy"], v["bar_count"], v["start_beat"]))

        e_vals = [v["blended_energy"] for v in validated]
        e_min, e_max = min(e_vals), max(e_vals)

        used_labels: dict[str, int] = {}
        for slot_idx, v in enumerate(validated):
            if len(validated) > 1 and (e_max - e_min) > 1e-6:
                norm_e = 0.12 + 0.88 * ((v["blended_energy"] - e_min) / (e_max - e_min))
            else:
                norm_e = float(np.clip(v["model_energy"], 0.15, 1.0))

            base_label = _clean_dj_label(v["raw_label"], stem_type, v["bar_count"], v["lyrics_text"])
            cnt = used_labels.get(base_label, 0) + 1
            used_labels[base_label] = cnt
            label = _disambiguate_label(base_label, cnt) if cnt > 1 else base_label

            all_records.append(
                LoopRecord(
                    id=f"{track_id}_{stem_type}_{slot_idx}_{uuid.uuid4().hex[:6]}",
                    track_id=track_id,
                    stem_type=stem_type,
                    slot_order=slot_idx,
                    label=label,
                    lyrics_text=v["lyrics_text"],
                    start_beat=v["start_beat"],
                    end_beat=v["end_beat"],
                    bar_count=v["bar_count"],
                    pickup_ms=v["pickup_ms"],
                    energy_score=round(float(np.clip(norm_e, 0.0, 1.0)), 4),
                    seam_score=round(v["seam_score"], 4),
                    warp_mode="beat_lock",
                    is_pinned=0,
                    is_hidden=0,
                    start_sec=round(v["start_sec"], 4),
                    end_sec=round(v["end_sec"], 4),
                    section_label=v["section_label"],
                )
            )
        stem_counts[stem_type] = len(validated)

    return all_records, stem_counts
