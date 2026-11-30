"""Apple Silicon MLX vocal word-level transcription (`mlx-whisper`) with hallucination filtering."""

from __future__ import annotations

import gc
import logging
import re
import sys
from pathlib import Path
from typing import Any

import numpy as np

from mashedup_ingest.audio_io import load_audio, rms_dbfs
from mashedup_ingest.config import VocalLoopConfig
from mashedup_ingest.models import WordToken

logger = logging.getLogger(__name__)

_PUNCT_RE = re.compile(r"[^a-z0-9'\s]+")

# Classic Whisper hallucination boilerplate emitted on silent/instrumental/reverbed segments
_HALLUCINATION_PHRASES: frozenset[str] = frozenset(
    {
        "thank you",
        "thank you very much",
        "thank you so much",
        "thanks",
        "thanks for watching",
        "thanks for listening",
        "thank you for watching",
        "thank you for listening",
        "please subscribe",
        "subscribe",
        "like and subscribe",
        "see you next time",
        "bye",
        "bye bye",
        "you",
        "the",
        "mbc",
        "amara org",
        "subtitles by",
        "captioned by",
        "transcribed by",
        "music",
        "applause",
        "laughter",
    }
)


def _norm_phrase(text: str) -> str:
    return " ".join(_PUNCT_RE.sub(" ", text.lower()).split())


def is_hallucination_phrase(text: str) -> bool:
    """Return True if `text` matches known Whisper phantom boilerplate."""
    norm = _norm_phrase(text)
    if not norm:
        return True
    if norm in _HALLUCINATION_PHRASES:
        return True
    # Repeated boilerplate like "thank you thank you"
    parts = norm.split()
    if len(parts) >= 2 and all(p in {"thank", "you", "thanks"} for p in parts):
        return True
    return False


def unload_whisper_model() -> None:
    """Release any cached `mlx-whisper` model (`ModelHolder`) and reclaim MLX Metal cache."""
    mod = sys.modules.get("mlx_whisper.transcribe")
    if mod is not None:
        holder = getattr(mod, "ModelHolder", None)
        if holder is not None:
            holder.model = None
            holder.model_path = None
    gc.collect()
    try:
        from mashedup_ingest.mlx_stems import release_mlx_cache

        release_mlx_cache()
    except Exception:
        pass


def transcribe_vocals_mlx(
    vocals_path: Path,
    config: VocalLoopConfig | None = None,
) -> list[WordToken]:
    """Run `mlx-whisper` with `word_timestamps=True` on the clean isolated vocal stem."""
    cfg = config or VocalLoopConfig()
    if cfg.skip_asr or not vocals_path.is_file():
        return []

    # Skip ASR immediately on purely instrumental tracks
    y, sr = load_audio(vocals_path, sr=16000, mono=True)
    if rms_dbfs(y) < cfg.silence_threshold_dbfs - 8.0:
        logger.info("Vocal stem is silent (%.1f dBFS); skipping mlx-whisper", rms_dbfs(y))
        return []

    from mashedup_ingest.mlx_stems import _configure_mlx_memory_limits, release_mlx_cache

    _configure_mlx_memory_limits()

    import mlx_whisper

    kwargs: dict[str, Any] = {
        "path_or_hf_repo": cfg.whisper_model,
        "word_timestamps": True,
        "condition_on_previous_text": False,
        "no_speech_threshold": 0.55,
        "compression_ratio_threshold": 2.4,
        "logprob_threshold": -1.0,
        "verbose": False,
    }
    if cfg.language:
        kwargs["language"] = cfg.language

    try:
        result = mlx_whisper.transcribe(str(vocals_path), **kwargs)
    finally:
        release_mlx_cache()
    return parse_whisper_words(
        result,
        audio=y,
        sr=sr,
        silence_threshold_dbfs=cfg.silence_threshold_dbfs,
        min_confidence=cfg.min_word_confidence,
    )


def parse_whisper_words(
    whisper_result: dict[str, Any],
    audio: np.ndarray | None = None,
    sr: int | None = None,
    silence_threshold_dbfs: float = -38.0,
    min_confidence: float = 0.15,
) -> list[WordToken]:
    """Convert raw `mlx_whisper.transcribe` dict output into clean, hallucination-filtered `WordToken`s."""
    tokens: list[WordToken] = []
    segments = whisper_result.get("segments") or []

    for seg in segments:
        # Reject segments Whisper itself flagged as likely non-speech or severe hallucination loops
        no_speech_prob = float(seg.get("no_speech_prob", 0.0) or 0.0)
        compression_ratio = float(seg.get("compression_ratio", 1.0) or 1.0)
        avg_logprob = float(seg.get("avg_logprob", 0.0) or 0.0)
        if no_speech_prob > 0.65 or compression_ratio > 2.6 or avg_logprob < -1.35:
            continue

        seg_text = str(seg.get("text", "")).strip()
        if is_hallucination_phrase(seg_text):
            continue

        seg_tokens: list[WordToken] = []
        words = seg.get("words") or []
        if words:
            for w in words:
                text = str(w.get("word", "")).strip()
                if not text:
                    continue
                start = float(w.get("start", seg.get("start", 0.0)))
                end = float(w.get("end", start))
                prob = float(w.get("probability", 1.0))
                if end > start and prob >= min_confidence:
                    seg_tokens.append(WordToken(text=text, start_sec=start, end_sec=end, confidence=prob))
        else:
            # Fallback if a segment omitted word-level entries: evenly space words across segment
            s_sec = float(seg.get("start", 0.0))
            e_sec = float(seg.get("end", s_sec))
            parts = seg_text.split()
            if parts and e_sec > s_sec:
                step = (e_sec - s_sec) / len(parts)
                for i, part in enumerate(parts):
                    seg_tokens.append(
                        WordToken(
                            text=part,
                            start_sec=s_sec + i * step,
                            end_sec=s_sec + (i + 1) * step,
                            confidence=0.75,
                        )
                    )

        # Strip degenerate repetition loops inside a segment (e.g. "I. I. I. I. I.")
        seg_tokens = _strip_token_spam_runs(seg_tokens)
        tokens.extend(seg_tokens)

    tokens.sort(key=lambda t: (t.start_sec, t.end_sec))
    if audio is not None and sr is not None and sr > 0:
        tokens = filter_hallucinated_words(
            tokens,
            audio=audio,
            sr=sr,
            silence_threshold_dbfs=silence_threshold_dbfs,
            min_confidence=min_confidence,
        )
    return tokens


def filter_hallucinated_words(
    words: list[WordToken],
    audio: np.ndarray | None = None,
    sr: int | None = None,
    silence_threshold_dbfs: float = -38.0,
    min_confidence: float = 0.15,
) -> list[WordToken]:
    """Remove silent phantom words, isolated Whisper boilerplate, and degenerate single-token loops."""
    if not words:
        return []

    ordered = sorted(
        [w for w in words if w.clean_text and w.end_sec > w.start_sec and w.confidence >= min_confidence],
        key=lambda w: (w.start_sec, w.end_sec),
    )
    if not ordered:
        return []

    # 1. Verify each word overlaps real vocal energy and trim Whisper's bloated silent margins
    if audio is not None and sr is not None and sr > 0 and audio.size > 0:
        y = audio.astype(np.float32, copy=False)
        if y.ndim > 1:
            y = np.mean(y, axis=0, dtype=np.float32)
        n = len(y)
        pad = int(0.05 * sr)
        min_word_db = silence_threshold_dbfs - 6.0
        voiced: list[WordToken] = []
        for w in ordered:
            s_idx = max(0, int(round(w.start_sec * sr)) - pad)
            e_idx = min(n, int(round(w.end_sec * sr)) + pad)
            if e_idx > s_idx and rms_dbfs(y[s_idx:e_idx]) >= min_word_db:
                trimmed = _trim_word_silence(w, y, sr, min_word_db)
                if trimmed is not None:
                    voiced.append(trimmed)
        ordered = voiced

    if not ordered:
        return []

    # 2. Group words into contiguous utterance clusters (gap > 1.2s splits clusters)
    #    and drop clusters whose full text is Whisper phantom boilerplate ("Thank you.", etc.)
    clusters: list[list[WordToken]] = [[ordered[0]]]
    for w in ordered[1:]:
        if w.start_sec - clusters[-1][-1].end_sec > 1.2:
            clusters.append([w])
        else:
            clusters[-1].append(w)

    cleaned: list[WordToken] = []
    for cluster in clusters:
        cluster_text = " ".join(w.clean_text for w in cluster)
        if is_hallucination_phrase(cluster_text):
            continue
        cleaned.extend(_strip_token_spam_runs(cluster))

    return cleaned


def _trim_word_silence(
    word: WordToken,
    y: np.ndarray,
    sr: int,
    silence_db: float,
) -> WordToken | None:
    """Tighten bloated Whisper word timestamps that swallow leading/trailing breath silence."""
    dur = word.end_sec - word.start_sec
    if dur <= 0.35:
        return word

    n = len(y)
    s0 = max(0, int(round(word.start_sec * sr)))
    e0 = min(n, int(round(word.end_sec * sr)))
    if e0 <= s0 + int(0.06 * sr):
        return word

    frame_len = max(64, int(0.025 * sr))
    hop = max(32, int(0.015 * sr))
    seg = y[s0:e0]
    if seg.size < frame_len:
        return word

    n_frames = 1 + (seg.size - frame_len) // hop
    dbs = np.empty(n_frames, dtype=np.float32)
    for i in range(n_frames):
        chunk = seg[i * hop : i * hop + frame_len]
        dbs[i] = rms_dbfs(chunk)

    peak_db = float(np.max(dbs))
    if peak_db < silence_db:
        return None

    thresh = max(silence_db, peak_db - 18.0)
    active = np.nonzero(dbs >= thresh)[0]
    if active.size == 0:
        return None

    new_start = word.start_sec + (int(active[0]) * hop) / float(sr)
    new_end = min(word.end_sec, word.start_sec + (int(active[-1]) * hop + frame_len) / float(sr))
    if new_end <= new_start + 0.03:
        return word
    return WordToken(
        text=word.text,
        start_sec=round(new_start, 4),
        end_sec=round(new_end, 4),
        confidence=word.confidence,
    )


def _strip_token_spam_runs(tokens: list[WordToken]) -> list[WordToken]:
    """Remove runs of 4+ identical short tokens (e.g. Whisper's 'I. I. I. I. I.' loop)."""
    if len(tokens) < 4:
        return list(tokens)

    out: list[WordToken] = []
    i = 0
    n = len(tokens)
    while i < n:
        norm = _norm_phrase(tokens[i].clean_text)
        j = i + 1
        while j < n and _norm_phrase(tokens[j].clean_text) == norm:
            j += 1
        run_len = j - i
        if run_len >= 4 and len(norm) <= 2:
            # Drop degenerate 1-2 character Whisper hallucination loop
            pass
        else:
            out.extend(tokens[i:j])
        i = j
    return out
