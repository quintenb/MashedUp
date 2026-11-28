"""LRCLIB synced lyrics lookup, vocal-envelope offset alignment, and Whisper word hybrid merge.

Provides ground-truth spelled lyrics from LRCLIB (free, no API key) so vocal Remix Deck
slot labels and SQLite FTS5 lyric search stay clean even on heavily reverbed, pitched, or
stylized vocals where pure ASR mishears words.

Design:
1. Best-effort lookup against `https://lrclib.net/api/get` then `/api/search` using audio
   tags (artist, title, duration). Offline / timeout errors never fail ingest.
2. Parse synced LRC `[mm:ss.xx]` lines (and `[offset:ms]` tag).
3. Align line timestamps against the isolated vocal stem's short-time RMS attack envelope
   (pure CPU cross-correlation over `[-15s, +15s]`) to correct intro/single-edit offsets.
4. Hybrid merge with `mlx-whisper` word tokens:
   - If Whisper produced words inside a matched LRCLIB line window, keep Whisper's exact
     frame-level word timing (`start_sec`/`end_sec` for mid-word & `pickup_ms` safety)
     while replacing misheard spellings with LRCLIB's clean text.
   - If Whisper missed a line (or `--skip-vocals-asr` was passed), synthesize evenly-timed
     `WordToken`s across the voiced span of each LRCLIB line.
"""

from __future__ import annotations

import logging
import re
import unicodedata
from dataclasses import dataclass
from difflib import SequenceMatcher
from pathlib import Path
from typing import Any

import numpy as np
import requests

from mashedup_ingest.audio_io import load_audio, rms_dbfs
from mashedup_ingest.models import WordToken

logger = logging.getLogger(__name__)

LRCLIB_BASE_URL = "https://lrclib.net/api"
LRCLIB_USER_AGENT = "MashedUp/0.1 (https://github.com/mashedup-dj)"
LRCLIB_TIMEOUT_SEC = 6.0

_OFFSET_TAG_RE = re.compile(r"^\s*\[offset:\s*([+-]?\d+)\s*\]\s*$", re.IGNORECASE)
_TIMESTAMP_RE = re.compile(r"\[(\d{1,3}):(\d{1,2}(?:[.:]\d{1,3})?)\]")
_WORD_SPLIT_RE = re.compile(r"\S+")
_CLEAN_KEY_RE = re.compile(r"[^a-z0-9\s]+")
_PARENS_NOISE_RE = re.compile(
    r"\s*[\(\[](?:feat\.?|ft\.?|official|video|audio|lyric|lyrics|remaster(?:ed)?|"
    r"radio\s+edit|extended|original\s+mix|club\s+mix|clean|explicit)[^\)\]]*[\)\]]",
    re.IGNORECASE,
)


@dataclass(slots=True)
class SyncedLyricLine:
    """One timestamped lyric line parsed from LRC format."""

    start_sec: float
    end_sec: float
    text: str


@dataclass(slots=True)
class LrcLookupResult:
    """Result of an LRCLIB synced lyrics lookup."""

    lines: list[SyncedLyricLine]
    source: str = "lrclib"
    track_name: str | None = None
    artist_name: str | None = None
    duration_sec: float | None = None
    applied_offset_sec: float = 0.0
    alignment_confidence: float = 0.0


def _fold_text(text: str | None) -> str:
    if not text:
        return ""
    norm = unicodedata.normalize("NFKD", text).encode("ascii", "ignore").decode("ascii")
    norm = _PARENS_NOISE_RE.sub(" ", norm)
    return " ".join(_CLEAN_KEY_RE.sub(" ", norm.lower()).split())


def _split_title_artist_fallback(title: str | None, artist: str | None) -> tuple[str, str]:
    clean_title = (title or "").strip()
    clean_artist = (artist or "").strip()
    if not clean_artist and " - " in clean_title:
        left, right = clean_title.split(" - ", 1)
        if left.strip() and right.strip():
            return right.strip(), left.strip()
    return clean_title, clean_artist


def parse_lrc_lines(lrc_text: str, total_duration_sec: float | None = None) -> list[SyncedLyricLine]:
    """Parse LRC text into sorted non-empty `SyncedLyricLine`s with estimated end times."""
    if not lrc_text or not lrc_text.strip():
        return []

    global_offset_sec = 0.0
    entries: list[tuple[float, str]] = []

    for raw_line in lrc_text.splitlines():
        offset_match = _OFFSET_TAG_RE.match(raw_line)
        if offset_match:
            try:
                global_offset_sec = int(offset_match.group(1)) / 1000.0
            except ValueError:
                pass
            continue

        matches = list(_TIMESTAMP_RE.finditer(raw_line))
        if not matches:
            continue
        lyric_body = _TIMESTAMP_RE.sub("", raw_line).strip()
        for m in matches:
            mins = int(m.group(1))
            secs = float(m.group(2).replace(":", "."))
            # LRC [offset:+ms] shifts lyrics earlier
            ts = max(0.0, mins * 60.0 + secs - global_offset_sec)
            entries.append((ts, lyric_body))

    if not entries:
        return []

    entries.sort(key=lambda item: item[0])

    lines: list[SyncedLyricLine] = []
    for i, (start_sec, text) in enumerate(entries):
        if not text:
            continue
        # End at next timestamp (including empty instrumental break markers), capped at 8s
        if i + 1 < len(entries):
            next_ts = entries[i + 1][0]
            end_sec = min(next_ts, start_sec + 8.0)
        elif total_duration_sec is not None and total_duration_sec > start_sec:
            end_sec = min(total_duration_sec, start_sec + 5.0)
        else:
            end_sec = start_sec + 4.0

        if end_sec <= start_sec + 0.15:
            end_sec = start_sec + 1.5

        lines.append(
            SyncedLyricLine(
                start_sec=round(start_sec, 4),
                end_sec=round(end_sec, 4),
                text=text,
            )
        )

    return lines


def lookup_lrclib_lyrics(
    title: str | None,
    artist: str | None,
    duration_sec: float | None = None,
    timeout_sec: float = LRCLIB_TIMEOUT_SEC,
    base_url: str = LRCLIB_BASE_URL,
) -> LrcLookupResult | None:
    """Query LRCLIB for synced lyrics matching `(title, artist, duration_sec)`.

    Returns `None` on network errors, missing metadata, or when no synced match belongs
    to the requested artist/title.
    """
    clean_title, clean_artist = _split_title_artist_fallback(title, artist)
    norm_title = _fold_text(clean_title)
    norm_artist = _fold_text(clean_artist)
    if not norm_title:
        return None

    headers = {"User-Agent": LRCLIB_USER_AGENT}
    session = requests.Session()
    session.headers.update(headers)

    # 1. Exact lookup via /api/get when artist + title are available
    if norm_artist:
        params: dict[str, Any] = {
            "track_name": clean_title,
            "artist_name": clean_artist,
        }
        if duration_sec is not None and duration_sec > 10.0:
            params["duration"] = int(round(duration_sec))
        try:
            resp = session.get(f"{base_url}/get", params=params, timeout=timeout_sec)
            if resp.status_code == 200:
                data = resp.json()
                synced = data.get("syncedLyrics") if isinstance(data, dict) else None
                if isinstance(synced, str) and synced.strip():
                    lines = parse_lrc_lines(synced, total_duration_sec=duration_sec)
                    if lines:
                        return LrcLookupResult(
                            lines=lines,
                            source="lrclib:get",
                            track_name=data.get("trackName"),
                            artist_name=data.get("artistName"),
                            duration_sec=float(data["duration"]) if data.get("duration") else None,
                        )
        except Exception as exc:
            logger.debug("LRCLIB /get failed for '%s - %s': %s", clean_artist, clean_title, exc)

    # 2. Ranked search fallback via /api/search
    search_params: dict[str, str] = {"track_name": clean_title}
    if norm_artist:
        search_params["artist_name"] = clean_artist
    try:
        resp = session.get(f"{base_url}/search", params=search_params, timeout=timeout_sec)
        if resp.status_code != 200:
            return None
        candidates = resp.json()
        if not isinstance(candidates, list) or not candidates:
            return None
    except Exception as exc:
        logger.debug("LRCLIB /search failed for '%s - %s': %s", clean_artist, clean_title, exc)
        return None

    best_score = -1.0
    best_item: dict[str, Any] | None = None
    best_lines: list[SyncedLyricLine] = []

    for item in candidates:
        if not isinstance(item, dict):
            continue
        synced = item.get("syncedLyrics")
        if not isinstance(synced, str) or not synced.strip():
            continue

        cand_title = _fold_text(item.get("trackName"))
        cand_artist = _fold_text(item.get("artistName"))
        if not cand_title:
            continue

        title_sim = SequenceMatcher(None, norm_title, cand_title).ratio()
        if title_sim < 0.65 and norm_title not in cand_title and cand_title not in norm_title:
            continue

        if norm_artist:
            artist_sim = SequenceMatcher(None, norm_artist, cand_artist).ratio()
            artist_match = (
                artist_sim >= 0.60
                or norm_artist in cand_artist
                or cand_artist in norm_artist
            )
            if not artist_match:
                continue
        else:
            # Without an artist tag, require tight duration & title match to avoid wrong songs
            if duration_sec is None or duration_sec <= 10.0:
                continue
            artist_sim = 0.5
            if title_sim < 0.82:
                continue

        dur_bonus = 0.0
        cand_dur = item.get("duration")
        if duration_sec is not None and duration_sec > 10.0 and isinstance(cand_dur, (int, float)):
            diff = abs(float(cand_dur) - duration_sec)
            if diff > 25.0:
                continue
            dur_bonus = max(0.0, 1.0 - diff / 25.0)

        lines = parse_lrc_lines(synced, total_duration_sec=duration_sec)
        if len(lines) < 3:
            continue

        score = 0.45 * title_sim + 0.35 * artist_sim + 0.20 * dur_bonus
        if score > best_score:
            best_score = score
            best_item = item
            best_lines = lines

    if best_item is None or not best_lines:
        return None

    return LrcLookupResult(
        lines=best_lines,
        source="lrclib:search",
        track_name=best_item.get("trackName"),
        artist_name=best_item.get("artistName"),
        duration_sec=float(best_item["duration"]) if best_item.get("duration") else None,
    )


def align_lrc_to_vocals(
    lines: list[SyncedLyricLine],
    vocals_audio: np.ndarray,
    sr: int,
    max_offset_sec: float = 15.0,
    hop_sec: float = 0.04,
) -> tuple[list[SyncedLyricLine], float, float]:
    """Align LRC timestamps against the vocal stem's RMS attack envelope.

    Finds a global constant shift `offset_sec` (added to every LRC timestamp) when a
    distinct vocal onset correlation peak stands out above competing shifts.
    Returns `(aligned_lines, applied_offset_sec, confidence_z)`.
    """
    if len(lines) < 4 or vocals_audio.size < sr:
        return list(lines), 0.0, 0.0

    y = np.asarray(vocals_audio, dtype=np.float32)
    if y.ndim > 1:
        y = np.mean(y, axis=0, dtype=np.float32)

    hop = max(64, int(round(hop_sec * sr)))
    win = max(hop * 2, int(round(0.08 * sr)))
    if y.size < win + hop * 8:
        return list(lines), 0.0, 0.0

    n_frames = 1 + (y.size - win) // hop
    env_db = np.empty(n_frames, dtype=np.float64)
    for i in range(n_frames):
        seg = y[i * hop : i * hop + win]
        rms = float(np.sqrt(np.mean(seg * seg)))
        env_db[i] = 20.0 * np.log10(max(rms, 1e-6))

    loud_db = float(np.percentile(env_db, 95))
    if loud_db < -45.0:
        return list(lines), 0.0, 0.0

    voice_floor = max(-50.0, loud_db - 22.0)
    # Smooth over 3 frames (~120ms) and measure positive onset rise (syllable attacks)
    kernel = np.array([0.25, 0.5, 0.25], dtype=np.float64)
    smooth_db = np.convolve(env_db, kernel, mode="same")
    rise = np.zeros_like(smooth_db)
    rise[3:] = np.maximum(0.0, smooth_db[3:] - smooth_db[:-3])
    voiced_mask = (smooth_db >= voice_floor).astype(np.float64)
    # Combined score: strong vocal attack + active singing right after line start
    attack_score = rise * voiced_mask + 0.35 * np.maximum(0.0, smooth_db - voice_floor)

    # Local max pooling (±2 frames = ±80ms tolerance) so small human LRC jitter still hits
    pooled = np.copy(attack_score)
    for shift_f in (-2, -1, 1, 2):
        shifted = np.roll(attack_score, shift_f)
        if shift_f > 0:
            shifted[:shift_f] = 0.0
        else:
            shifted[shift_f:] = 0.0
        pooled = np.maximum(pooled, shifted)

    line_starts = np.array([ln.start_sec for ln in lines], dtype=np.float64)
    max_shift_frames = int(round(max_offset_sec / hop_sec))
    shifts = np.arange(-max_shift_frames, max_shift_frames + 1, dtype=np.int64)
    scores = np.zeros(shifts.size, dtype=np.float64)

    base_frames = np.round(line_starts / hop_sec).astype(np.int64)
    for idx, sf_shift in enumerate(shifts):
        f_idx = base_frames + sf_shift
        valid = (f_idx >= 0) & (f_idx < n_frames)
        if int(np.sum(valid)) >= max(4, len(lines) // 3):
            scores[idx] = float(np.mean(pooled[f_idx[valid]]))

    best_i = int(np.argmax(scores))
    best_val = float(scores[best_i])
    mean_val = float(np.mean(scores))
    std_val = float(np.std(scores)) + 1e-9
    z_score = (best_val - mean_val) / std_val

    # Check uniqueness: runner-up >= 1.0s away must be clearly weaker
    min_sep_frames = max(1, int(round(1.0 / hop_sec)))
    far_mask = np.abs(shifts - shifts[best_i]) >= min_sep_frames
    second_val = float(np.max(scores[far_mask])) if np.any(far_mask) else 0.0
    ratio = best_val / max(second_val, 1e-6)

    best_offset_sec = float(shifts[best_i] * hop_sec)
    # Require clear statistical peak before rewriting timestamps
    if z_score < 2.2 or ratio < 1.12 or abs(best_offset_sec) < 0.16:
        return list(lines), 0.0, round(z_score, 2)

    aligned: list[SyncedLyricLine] = []
    for ln in lines:
        new_start = max(0.0, ln.start_sec + best_offset_sec)
        new_end = max(new_start + 0.15, ln.end_sec + best_offset_sec)
        aligned.append(
            SyncedLyricLine(
                start_sec=round(new_start, 4),
                end_sec=round(new_end, 4),
                text=ln.text,
            )
        )
    return aligned, round(best_offset_sec, 3), round(z_score, 2)


def merge_lrclib_with_whisper_words(
    lrc_lines: list[SyncedLyricLine],
    whisper_words: list[WordToken],
    vocals_audio: np.ndarray | None = None,
    sr: int | None = None,
) -> list[WordToken]:
    """Combine LRCLIB's accurate lyrics with Whisper's tight word timestamps.

    - For each LRCLIB line, find overlapping Whisper words (within ±0.35s margin).
    - When Whisper words exist for that line, map the LRCLIB words onto the Whisper
      word spans (preserving Whisper's exact audio-aligned word start/end times for
      clean mid-word protection and `pickup_ms` calculation, while fixing misheard text!).
    - When Whisper missed a line (or was skipped), synthesize word tokens across the
      active vocal envelope inside that line's window.
    - Keep any extra non-overlapping Whisper words (e.g. ad-libs/outro chants not in LRC).
    """
    if not lrc_lines:
        return list(whisper_words)

    used_whisper: set[int] = set()
    merged: list[WordToken] = []
    margin = 0.35

    for line in lrc_lines:
        lrc_tokens = _WORD_SPLIT_RE.findall(line.text)
        if not lrc_tokens:
            continue

        # Collect Whisper words whose midpoint falls within this line's time window
        line_w_indices = [
            idx
            for idx, w in enumerate(whisper_words)
            if idx not in used_whisper
            and (line.start_sec - margin) <= 0.5 * (w.start_sec + w.end_sec) <= (line.end_sec + margin)
        ]

        if line_w_indices:
            for idx in line_w_indices:
                used_whisper.add(idx)
            w_group = [whisper_words[idx] for idx in line_w_indices]
            span_start = w_group[0].start_sec
            span_end = max(span_start + 0.1, w_group[-1].end_sec)

            if len(lrc_tokens) == len(w_group):
                # 1-to-1 exact word timing preservation with LRCLIB spelling!
                for txt, w in zip(lrc_tokens, w_group):
                    merged.append(
                        WordToken(
                            text=txt,
                            start_sec=w.start_sec,
                            end_sec=w.end_sec,
                            confidence=max(w.confidence, 0.85),
                        )
                    )
            else:
                # Distribute LRCLIB words across Whisper's verified vocal span weighted by character length
                merged.extend(_distribute_words_across_span(lrc_tokens, span_start, span_end, confidence=0.85))
        else:
            # Whisper had nothing here; tighten the LRC window using vocal energy when available
            s_sec, e_sec = _tighten_line_span_with_audio(
                line.start_sec, line.end_sec, vocals_audio=vocals_audio, sr=sr
            )
            merged.extend(_distribute_words_across_span(lrc_tokens, s_sec, e_sec, confidence=0.75))

    # Retain high-confidence Whisper ad-libs / chants outside all LRC lines
    for idx, w in enumerate(whisper_words):
        if idx not in used_whisper and w.confidence >= 0.35:
            overlaps = any(
                (ln.start_sec - 0.1) <= 0.5 * (w.start_sec + w.end_sec) <= (ln.end_sec + 0.1)
                for ln in lrc_lines
            )
            if not overlaps:
                merged.append(w)

    merged.sort(key=lambda t: (t.start_sec, t.end_sec))
    return merged


def _distribute_words_across_span(
    tokens: list[str],
    start_sec: float,
    end_sec: float,
    confidence: float = 0.80,
) -> list[WordToken]:
    total_dur = max(0.08 * len(tokens), end_sec - start_sec)
    weights = [max(1, len(re.sub(r"[^a-zA-Z0-9]", "", t))) for t in tokens]
    total_w = float(sum(weights))
    out: list[WordToken] = []
    cur = start_sec
    for tok, w in zip(tokens, weights):
        dur = total_dur * (w / total_w)
        nxt = min(start_sec + total_dur, cur + dur)
        out.append(
            WordToken(
                text=tok,
                start_sec=round(cur, 4),
                end_sec=round(max(cur + 0.02, nxt), 4),
                confidence=confidence,
            )
        )
        cur = nxt
    return out


def _tighten_line_span_with_audio(
    start_sec: float,
    end_sec: float,
    vocals_audio: np.ndarray | None,
    sr: int | None,
) -> tuple[float, float]:
    if vocals_audio is None or sr is None or sr <= 0 or vocals_audio.size == 0:
        return start_sec, end_sec
    y = vocals_audio
    if y.ndim > 1:
        y = np.mean(y, axis=0)
    s0 = max(0, int(round(start_sec * sr)))
    e0 = min(len(y), int(round(end_sec * sr)))
    if e0 <= s0 + int(0.15 * sr):
        return start_sec, end_sec

    seg = y[s0:e0]
    hop = max(64, int(0.03 * sr))
    frame_len = max(hop * 2, int(0.06 * sr))
    if seg.size < frame_len:
        return start_sec, end_sec

    n_frames = 1 + (seg.size - frame_len) // hop
    dbs = np.array(
        [rms_dbfs(seg[i * hop : i * hop + frame_len]) for i in range(n_frames)],
        dtype=np.float32,
    )
    peak_db = float(np.max(dbs))
    if peak_db < -46.0:
        return start_sec, end_sec

    active = np.nonzero(dbs >= max(-46.0, peak_db - 20.0))[0]
    if active.size == 0:
        return start_sec, end_sec

    new_s = start_sec + (int(active[0]) * hop) / float(sr)
    new_e = min(end_sec, start_sec + (int(active[-1]) * hop + frame_len) / float(sr))
    if new_e <= new_s + 0.1:
        return start_sec, end_sec
    return round(new_s, 4), round(new_e, 4)


def enrich_words_with_lrclib(
    vocals_path: Path,
    whisper_words: list[WordToken],
    title: str | None,
    artist: str | None,
    duration_sec: float | None = None,
    enabled: bool = True,
) -> tuple[list[WordToken], LrcLookupResult | None]:
    """Best-effort LRCLIB lookup + vocal alignment + merge with `whisper_words`."""
    if not enabled or not title:
        return list(whisper_words), None

    res = lookup_lrclib_lyrics(title=title, artist=artist, duration_sec=duration_sec)
    if res is None or not res.lines:
        return list(whisper_words), None

    vocals_audio: np.ndarray | None = None
    vocals_sr: int | None = None
    if vocals_path.is_file():
        try:
            vocals_audio, vocals_sr = load_audio(vocals_path, sr=16000, mono=True)
            aligned_lines, offset_sec, z_score = align_lrc_to_vocals(
                res.lines, vocals_audio, vocals_sr
            )
            res.lines = aligned_lines
            res.applied_offset_sec = offset_sec
            res.alignment_confidence = z_score
        except Exception as exc:
            logger.debug("Vocal envelope alignment skipped for LRCLIB lyrics: %s", exc)

    merged = merge_lrclib_with_whisper_words(
        res.lines,
        whisper_words,
        vocals_audio=vocals_audio,
        sr=vocals_sr,
    )
    return merged, res
