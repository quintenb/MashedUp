"""End-to-end MashedUp Phase 1 ingest & auto-loop extraction orchestrator."""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass, field
import logging
from pathlib import Path
import tempfile
from typing import Any

from mashedup_ingest.ai_selector import (
    AISelectionResult,
    resolve_ai_selector_config,
    select_loops_with_openrouter,
)
from mashedup_ingest.audio_io import (
    compute_track_id,
    ensure_soundfile_readable,
    load_audio,
    read_audio_metadata,
)
from mashedup_ingest.beatgrid import analyze_beatgrid
from mashedup_ingest.config import (
    AISelectorConfig,
    INSTRUMENTAL_STEM_TYPES,
    STEM_TYPES,
    PipelineConfig,
)
from mashedup_ingest.db import LibraryDB
from mashedup_ingest.djay import DjayTrackImport, lookup_djay_track
from mashedup_ingest.key_detection import detect_harmonic_key
from mashedup_ingest.lalalai import resolve_stem_config, separate_stems_lalalai
from mashedup_ingest.loop_extractor import extract_instrumental_loops
from mashedup_ingest.loudness import measure_file_integrated_lufs
from mashedup_ingest.lyrics_lookup import enrich_words_with_lrclib
from mashedup_ingest.models import AnalysisResult, BeatGrid, LoopRecord, StemPaths, TrackRecord, WordToken
from mashedup_ingest.mlx_stems import separate_stems_mlx
from mashedup_ingest.musicai import separate_stems_musicai
from mashedup_ingest.report import generate_audition_report
from mashedup_ingest.section_loops import extract_section_loops
from mashedup_ingest.stems import (
    load_preseparated_stems,
    separate_stems_two_stage,
    split_lead_backing_vocals,
)
from mashedup_ingest.structure import analyze_structure
from mashedup_ingest.vocal_extractor import extract_vocal_loops
from mashedup_ingest.vocals import transcribe_vocals_mlx

logger = logging.getLogger(__name__)


@dataclass(slots=True)
class ReselectTrackResult:
    """Result summary from re-selecting loops on an already-analyzed track."""

    track_id: str
    title: str
    backend: str  # "openrouter:<model>" | "heuristic"
    loop_count: int
    sections_updated: int
    stem_counts: dict[str, int] = field(default_factory=dict)
    fallback_reason: str | None = None

    def to_dict(self) -> dict[str, Any]:
        return {
            "track_id": self.track_id,
            "title": self.title,
            "backend": self.backend,
            "loop_count": self.loop_count,
            "sections_updated": self.sections_updated,
            "stem_counts": self.stem_counts,
            "fallback_reason": self.fallback_reason,
        }


def _extract_loops_heuristic(
    stem_audios: dict[str, tuple[Any, int]],
    beatgrid: BeatGrid,
    words: list[WordToken],
    track_id: str,
    cfg: PipelineConfig,
    log_fn: Callable[[str], None],
    stems_subset: tuple[str, ...] = STEM_TYPES,
) -> list[LoopRecord]:
    log_fn(
        f"Extracting section-based samples across {len(beatgrid.sections)} detected sections..."
    )
    return extract_section_loops(
        sections=beatgrid.sections,
        stem_audios=stem_audios,
        beatgrid=beatgrid,
        track_id=track_id,
        words=words,
        inst_config=cfg.instrumental_loops,
        vocal_config=cfg.vocal_loops,
        max_loops_per_stem=cfg.instrumental_loops.max_loops_per_stem,
        stems_subset=stems_subset,
    )


def _select_track_loops(
    audio_path: Path | None,
    stems: StemPaths,
    beatgrid: BeatGrid,
    track: TrackRecord,
    words: list[WordToken],
    cfg: PipelineConfig,
    ai_cfg: AISelectorConfig,
    log_fn: Callable[[str], None],
) -> tuple[list[LoopRecord], str, int, str | None]:
    """Select loops via OpenRouter AI (when enabled + configured) or heuristic DSP fallback."""
    stem_audios: dict[str, tuple[Any, int]] = {}
    for st in STEM_TYPES:
        target_sr = cfg.vocal_loops.analysis_sr if st == "vocals" else cfg.instrumental_loops.analysis_sr
        stem_audios[st] = load_audio(stems.path_for(st), sr=target_sr, mono=True)

    if ai_cfg.enabled and ai_cfg.api_key:
        log_fn(f"Selecting best DJ loops via OpenRouter AI ({ai_cfg.model})...")
        try:
            ai_res: AISelectionResult = select_loops_with_openrouter(
                audio_path=audio_path,
                stems=stems,
                beatgrid=beatgrid,
                track_id=track.id,
                title=track.title,
                artist=track.artist,
                musical_key=track.musical_key,
                camelot_key=track.camelot_key,
                words=words,
                stem_audios=stem_audios,
                ai_config=ai_cfg,
                inst_config=cfg.instrumental_loops,
                vocal_config=cfg.vocal_loops,
            )
            sections_updated = 0
            if ai_cfg.update_sections and ai_res.sections:
                beatgrid.sections = ai_res.sections
                beatgrid.structure_backend = f"openrouter:{ai_res.model}"
                sections_updated = len(ai_res.sections)

            if ai_res.loops:
                return ai_res.loops, f"openrouter:{ai_res.model}", sections_updated, None

            raise RuntimeError("OpenRouter returned 0 valid loops on active stems.")
        except Exception as exc:
            logger.warning("OpenRouter AI sample selection failed: %s", exc)
            if not ai_cfg.fallback_to_heuristic:
                raise
            log_fn(f"OpenRouter AI selection failed ({exc}); falling back to local DSP extractor...")
            fallback_loops = _extract_loops_heuristic(
                stem_audios=stem_audios,
                beatgrid=beatgrid,
                words=words,
                track_id=track.id,
                cfg=cfg,
                log_fn=log_fn,
            )
            return fallback_loops, "heuristic", 0, str(exc)

    loops = _extract_loops_heuristic(
        stem_audios=stem_audios,
        beatgrid=beatgrid,
        words=words,
        track_id=track.id,
        cfg=cfg,
        log_fn=log_fn,
    )
    return loops, "heuristic", 0, None


def run_ingest_pipeline(
    audio_path: Path,
    config: PipelineConfig | None = None,
    preseparated_stems_dir: Path | None = None,
    precomputed_words: list[WordToken] | None = None,
    generate_report: bool = True,
    quick_mode: bool = False,
    skip_loops: bool = True,
    progress_cb: Callable[[str], None] | None = None,
    on_stem_written: Callable[[str], None] | None = None,
    on_meta_ready: Callable[[dict[str, Any]], None] | None = None,
) -> AnalysisResult:
    """Analyze an audio track (stems + beatgrid + key + lightweight sections), persist to SQLite."""
    cfg = config or PipelineConfig()
    audio_path = audio_path.resolve()
    if not audio_path.is_file():
        raise FileNotFoundError(f"Audio file not found: {audio_path}")

    def _log(msg: str) -> None:
        if progress_cb:
            progress_cb(msg)

    _log(f"Reading metadata & hashing {audio_path.name}...")
    track_id = compute_track_id(audio_path)
    meta = read_audio_metadata(audio_path)

    track = TrackRecord(
        id=track_id,
        file_path=str(audio_path),
        title=meta.title,
        artist=meta.artist,
        duration_sec=meta.duration_sec,
        analysis_status="processing",
    )

    with LibraryDB(cfg.db_path) as db, tempfile.TemporaryDirectory(
        prefix=f"mashedup_work_{track_id}_"
    ) as work_tmp:
        db.upsert_track(track)
        try:
            # Transcode container formats (e.g. .m4a/AAC) once to a lossless temp WAV
            # so audio-separator, beat-this, and structure analysis all read it natively.
            work_audio_path = ensure_soundfile_readable(
                audio_path,
                Path(work_tmp),
                sample_rate=cfg.stems.sample_rate,
            )
            if work_audio_path != audio_path:
                _log(f"Decoded {audio_path.suffix.lower()} container to temporary lossless WAV...")

            # Measure integrated ITU-R BS.1770 LUFS loudness for automatic DJ deck gain matching
            lufs_val = measure_file_integrated_lufs(work_audio_path)
            if lufs_val is not None:
                track.integrated_lufs = lufs_val
                _log(f"Measured integrated loudness: {lufs_val:.1f} LUFS...")

            # Fast djay Pro lookup BEFORE stem separation so BPM/Key/Beatgrid appear instantly in Prepare Mode!
            djay_match: DjayTrackImport | None = None
            if cfg.beatgrid.use_djay_beatgrid:
                djay_match = lookup_djay_track(
                    audio_path=audio_path,
                    title=meta.title,
                    artist=meta.artist,
                    duration_sec=meta.duration_sec,
                    djay_db_path=cfg.beatgrid.djay_db_path,
                    metadata_dir=cfg.beatgrid.djay_metadata_dir,
                )
            if djay_match is not None:
                track.avg_bpm = djay_match.beatgrid.avg_bpm
                track.is_variable_bpm = 1 if djay_match.beatgrid.is_variable_bpm else 0
                if djay_match.key is not None:
                    track.musical_key = djay_match.key.musical_key
                    track.camelot_key = djay_match.key.camelot_key
                db.upsert_track(track)
                db.save_beatgrid(track_id, djay_match.beatgrid)
                if on_meta_ready is not None:
                    on_meta_ready(
                        {
                            "track_id": track_id,
                            "avg_bpm": track.avg_bpm,
                            "camelot_key": track.camelot_key,
                            "musical_key": track.musical_key,
                        }
                    )

            # 1. Stem separation (Local MLX Fast/High, Local Studio RoFormer, LALAL.AI, or Music.ai)
            if preseparated_stems_dir is not None:
                _log(f"Loading pre-separated stems from {preseparated_stems_dir}...")
                stems = load_preseparated_stems(preseparated_stems_dir)
                if on_stem_written is not None:
                    for name in ("drums", "bass", "melody", "vocals"):
                        on_stem_written(name)
            else:
                resolved_stem_cfg = resolve_stem_config(cfg.stems, db=db)
                if resolved_stem_cfg.backend in ("local_mlx_fast", "local_mlx_ft"):
                    stems = separate_stems_mlx(
                        audio_path=work_audio_path,
                        track_id=track_id,
                        stems_cache_dir=cfg.stems_cache_dir,
                        config=resolved_stem_cfg,
                        progress_cb=progress_cb,
                        on_stem_written=on_stem_written,
                    )
                elif resolved_stem_cfg.backend == "lalalai":
                    stems = separate_stems_lalalai(
                        audio_path=work_audio_path,
                        track_id=track_id,
                        stems_cache_dir=cfg.stems_cache_dir,
                        config=resolved_stem_cfg,
                        progress_cb=progress_cb,
                        original_audio_path=audio_path,
                    )
                    if on_stem_written is not None:
                        for name in ("drums", "bass", "melody", "vocals"):
                            on_stem_written(name)
                elif resolved_stem_cfg.backend == "musicai":
                    stems = separate_stems_musicai(
                        audio_path=work_audio_path,
                        track_id=track_id,
                        stems_cache_dir=cfg.stems_cache_dir,
                        config=resolved_stem_cfg,
                        progress_cb=progress_cb,
                        original_audio_path=audio_path,
                    )
                    if on_stem_written is not None:
                        for name in ("drums", "bass", "melody", "vocals"):
                            on_stem_written(name)
                else:
                    stems = separate_stems_two_stage(
                        audio_path=work_audio_path,
                        track_id=track_id,
                        stems_cache_dir=cfg.stems_cache_dir,
                        config=resolved_stem_cfg,
                        progress_cb=progress_cb,
                    )
                    if on_stem_written is not None:
                        for name in ("drums", "bass", "melody", "vocals"):
                            on_stem_written(name)
                if resolved_stem_cfg.split_lead_vocals:
                    try:
                        split_lead_backing_vocals(
                            vocals_path=stems.vocals,
                            out_dir=stems.stems_dir,
                            karaoke_model=resolved_stem_cfg.karaoke_model,
                            model_cache_dir=resolved_stem_cfg.model_cache_dir,
                            replace_vocals=False,
                            progress_cb=progress_cb,
                        )
                    except Exception as exc:
                        logger.warning("Optional lead/backing vocal split failed (%s); keeping full vocals", exc)
            track.stems_dir = str(stems.stems_dir.resolve())

            # 2. Dynamic Beatgrid + lightweight Phrase Structure (prefer djay Pro when available)
            if djay_match is not None:
                beatgrid = djay_match.beatgrid
                edits_note = " + manual edits" if djay_match.had_manual_edits else ""
                _log(
                    f"Imported beatgrid from djay Pro ({beatgrid.avg_bpm:.1f} BPM, "
                    f"{'dynamic' if beatgrid.is_variable_bpm else 'steady'}, "
                    f"{beatgrid.num_beats} beats{edits_note})..."
                )
            else:
                _log("Tracking dynamic beatgrid & downbeats...")
                beatgrid = analyze_beatgrid(
                    audio_path=work_audio_path,
                    drums_path=stems.drums,
                    config=cfg.beatgrid,
                )

            _log("Analyzing musical phrases & song structure...")
            sections, struct_backend = analyze_structure(
                audio_path=work_audio_path,
                beatgrid=beatgrid,
                use_allin1=False if (quick_mode or skip_loops) else cfg.beatgrid.use_allin1,
                stems=stems,
                model_name=cfg.beatgrid.allin1_model,
            )
            beatgrid.sections = sections
            beatgrid.structure_backend = struct_backend

            # 3. Harmonic Key & Camelot detection on isolated bass + melody (or djay Pro key)
            if (cfg.prefer_djay_key or quick_mode or skip_loops) and djay_match is not None and djay_match.key is not None:
                key_result = djay_match.key
                _log(
                    f"Imported harmonic key from djay Pro ({key_result.camelot_key} · {key_result.musical_key})..."
                )
            else:
                _log("Detecting harmonic key & Camelot code on bass + melody stems...")
                key_result = detect_harmonic_key(stems.bass, stems.melody)

            track.avg_bpm = beatgrid.avg_bpm
            track.musical_key = key_result.musical_key
            track.camelot_key = key_result.camelot_key
            track.is_variable_bpm = 1 if beatgrid.is_variable_bpm else 0

            if on_meta_ready is not None:
                on_meta_ready(
                    {
                        "track_id": track_id,
                        "avg_bpm": track.avg_bpm,
                        "camelot_key": track.camelot_key,
                        "musical_key": track.musical_key,
                    }
                )

            # 4 & 5. Manual-first sample workflow: skip automatic loop generation & ASR by default!
            words: list[WordToken] = precomputed_words or []
            if skip_loops:
                all_loops: list[LoopRecord] = []
                persisted_loops: list[LoopRecord] = []
            else:
                if precomputed_words is None and not quick_mode:
                    _log(
                        "Skipping vocal ASR (--skip-vocals-asr)"
                        if cfg.vocal_loops.skip_asr
                        else f"Aligning vocal words with mlx-whisper ({cfg.vocal_loops.whisper_model})..."
                    )
                    words = transcribe_vocals_mlx(stems.vocals, config=cfg.vocal_loops)
                    if cfg.vocal_loops.use_lrclib:
                        words, lrc_res = enrich_words_with_lrclib(
                            vocals_path=stems.vocals,
                            whisper_words=words,
                            title=track.title,
                            artist=track.artist,
                            duration_sec=track.duration_sec,
                            enabled=True,
                        )
                        if lrc_res is not None:
                            shift_note = (
                                f", shifted {lrc_res.applied_offset_sec:+.2f}s"
                                if abs(lrc_res.applied_offset_sec) >= 0.16
                                else ""
                            )
                            _log(
                                f"Enriched vocal lyrics via LRCLIB ({len(lrc_res.lines)} synced lines{shift_note})..."
                            )

                resolved_ai_cfg = AISelectorConfig(enabled=False, fallback_to_heuristic=True)
                all_loops, _selector_backend, _sec_upd, _fb_reason = _select_track_loops(
                    audio_path=work_audio_path,
                    stems=stems,
                    beatgrid=beatgrid,
                    track=track,
                    words=words,
                    cfg=cfg,
                    ai_cfg=resolved_ai_cfg,
                    log_fn=_log,
                )

            # 6. Persist to SQLite (tracks, beatgrids; preserve any user-created samples!)
            track.analysis_status = "ready"

            db.upsert_track(track)
            db.save_beatgrid(track_id, beatgrid)
            if not skip_loops:
                persisted_loops = db.replace_loops(track_id, all_loops, preserve_pinned=True)
                meta_by_id = {lp.id: lp for lp in all_loops}
                for lp in persisted_loops:
                    orig = meta_by_id.get(lp.id)
                    if orig:
                        lp.start_sec = orig.start_sec
                        lp.end_sec = orig.end_sec
                        lp.section_label = orig.section_label
                    else:
                        lp.start_sec = beatgrid.beat_time(lp.start_beat)
                        lp.end_sec = beatgrid.beat_time(lp.end_beat)
                        sec = beatgrid.section_at_beat(lp.start_beat)
                        lp.section_label = sec.label if sec else None

        except Exception:
            db.set_track_status(track_id, "error")
            raise

    result = AnalysisResult(
        track=track,
        stems=stems,
        beatgrid=beatgrid,
        key=key_result,
        words=words,
        loops=persisted_loops,
    )

    if generate_report:
        _log("Rendering audition WAV clips & interactive HTML report...")
        generate_audition_report(
            result=result,
            report_root=cfg.report_dir,
            export_clips=cfg.export_report_clips,
            crossfade_ms=cfg.loop_crossfade_ms,
        )

    return result


def reselect_track_loops(
    track_id: str,
    config: PipelineConfig | None = None,
    use_ai: bool | None = None,
    preserve_pinned: bool = True,
    precomputed_words: list[WordToken] | None = None,
    progress_cb: Callable[[str], None] | None = None,
) -> ReselectTrackResult:
    """Fast loop-only re-selection for an already-analyzed track (skips stem separation!)."""
    cfg = config or PipelineConfig()

    def _log(msg: str) -> None:
        if progress_cb:
            progress_cb(msg)

    with LibraryDB(cfg.db_path) as db:
        track = db.get_track(track_id)
        if track is None:
            raise ValueError(f"Track not found: {track_id}")
        if not track.stems_dir or not Path(track.stems_dir).is_dir():
            raise ValueError(f"Track '{track.title or track_id}' has no cached stems directory.")
        beatgrid = db.get_beatgrid(track_id)
        if beatgrid is None or beatgrid.num_beats < 4:
            raise ValueError(f"Track '{track.title or track_id}' has no beatgrid.")

        stems = load_preseparated_stems(Path(track.stems_dir))
        resolved_ai = resolve_ai_selector_config(cfg.ai_selector, db=db)

        if use_ai is True:
            resolved_ai.enabled = True
            resolved_ai.fallback_to_heuristic = False
            if not resolved_ai.api_key:
                raise ValueError(
                    "OpenRouter API key is not configured. Add it in Audio, AI & Hardware settings "
                    "or set OPENROUTER_API_KEY."
                )
        elif use_ai is False:
            resolved_ai.enabled = False

        if precomputed_words is not None:
            words = precomputed_words
        elif cfg.vocal_loops.skip_asr:
            words = []
        else:
            _log(f"Aligning vocal words with mlx-whisper ({cfg.vocal_loops.whisper_model})...")
            try:
                words = transcribe_vocals_mlx(stems.vocals, config=cfg.vocal_loops)
            except Exception as exc:
                logger.warning("mlx-whisper skipped/failed during reselect (%s); continuing without ASR", exc)
                words = []

        src_path = Path(track.file_path) if track.file_path else None
        loops, backend, sections_updated, fb_reason = _select_track_loops(
            audio_path=src_path if (src_path and src_path.is_file()) else None,
            stems=stems,
            beatgrid=beatgrid,
            track=track,
            words=words,
            cfg=cfg,
            ai_cfg=resolved_ai,
            log_fn=_log,
        )

        if sections_updated > 0:
            db.save_beatgrid(track_id, beatgrid)
        persisted = db.replace_loops(track_id, loops, preserve_pinned=preserve_pinned)

        counts = {st: 0 for st in STEM_TYPES}
        for lp in persisted:
            counts[lp.stem_type] = counts.get(lp.stem_type, 0) + 1

        return ReselectTrackResult(
            track_id=track_id,
            title=track.title or track_id,
            backend=backend,
            loop_count=len(persisted),
            sections_updated=sections_updated,
            stem_counts=counts,
            fallback_reason=fb_reason,
        )
