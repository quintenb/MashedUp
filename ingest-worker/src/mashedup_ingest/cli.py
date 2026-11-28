"""Typer + Rich CLI for MashedUp Phase 1 offline AI ingest worker."""

from __future__ import annotations

import importlib.util
import json
import platform
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Optional

import typer
from rich.console import Console
from rich.table import Table

from mashedup_ingest.ai_selector import (
    check_openrouter_connection,
    resolve_ai_selector_config,
)
from mashedup_ingest.config import (
    DEFAULT_LALALAI_EXTRACTION_LEVEL,
    DEFAULT_LALALAI_SPLITTER,
    DEFAULT_MUSICAI_WORKFLOW,
    DEFAULT_OPENROUTER_MODEL,
    DEFAULT_STAGE1_MODEL,
    DEFAULT_STAGE2_MODEL,
    DEFAULT_STEM_BACKEND,
    DEFAULT_VOCAL_RESTORE_MODEL,
    DEFAULT_WHISPER_MODEL,
    AISelectorConfig,
    BeatGridConfig,
    PipelineConfig,
    StemConfig,
    VocalLoopConfig,
)
from mashedup_ingest.db import LibraryDB
from mashedup_ingest.djay import (
    DEFAULT_DJAY_DB_PATH,
    DEFAULT_DJAY_METADATA_DIR,
    import_djay_into_library,
)
from mashedup_ingest.lalalai import (
    LalalAiError,
    check_lalalai_connection,
    resolve_stem_config,
)
from mashedup_ingest.models import AnalysisResult, KeyResult
from mashedup_ingest.musicai import MusicAiError, check_musicai_connection
from mashedup_ingest.pipeline import reselect_track_loops, run_ingest_pipeline
from mashedup_ingest.report import generate_audition_report
from mashedup_ingest.stems import load_preseparated_stems

app = typer.Typer(
    name="mashedup-ingest",
    help="MashedUp Phase 1 — Apple Silicon AI stem separation, beatgrid & smart auto-loop extractor.",
    no_args_is_help=True,
)
console = Console()


def _emit_cli_error(exc: Exception) -> None:
    """Write a single unwrapped error line to stderr so Tauri/UI never truncates wrapped tracebacks."""
    msg = " ".join(str(exc).split()).strip() or exc.__class__.__name__
    sys.stderr.write(f"ERROR: {msg}\n")
    sys.stderr.flush()


@app.command("analyze")
def analyze_cmd(
    audio_path: Path = typer.Argument(..., exists=True, readable=True, help="Path to audio file (WAV/FLAC/MP3/AIFF/M4A)."),
    db_path: Path = typer.Option(Path("data/library.db"), "--db", help="SQLite library database path."),
    cache_dir: Path = typer.Option(Path("stems_cache"), "--cache-dir", help="Directory for cached lossless stems."),
    report_dir: Path = typer.Option(Path("data/reports"), "--report-dir", help="Output directory for HTML audition reports."),
    stem_backend: Optional[str] = typer.Option(None, "--stem-backend", help="Stem separation backend ('local', 'local_mlx_fast', 'local_mlx_ft', 'lalalai', or 'musicai'). Defaults to Settings / DB."),
    lalalai_splitter: Optional[str] = typer.Option(None, "--lalalai-splitter", help=f"LALAL.AI splitter model ('andromeda', 'perseus', 'orion', 'phoenix', 'auto'; default: {DEFAULT_LALALAI_SPLITTER})."),
    lalalai_extraction: Optional[str] = typer.Option(None, "--lalalai-extraction", help=f"LALAL.AI extraction level ('deep_extraction' or 'clear_cut'; default: {DEFAULT_LALALAI_EXTRACTION_LEVEL})."),
    lalalai_dereverb: bool = typer.Option(False, "--lalalai-dereverb", help="Enable LALAL.AI vocal de-reverb (Andromeda cascade mode)."),
    musicai_workflow: Optional[str] = typer.Option(None, "--musicai-workflow", help="Music.ai 4-stem or 6-stem workflow slug (defaults to Settings / DB or auto-detect)."),
    stage1_model: str = typer.Option(DEFAULT_STAGE1_MODEL, "--stage1-model", help="Stage 1 vocal/instrumental model ('mel_ft2_bleedless', 'bs_viperx_1297', 'none', or filename)."),
    stage2_model: str = typer.Option(DEFAULT_STAGE2_MODEL, "--stage2-model", help="Stage 2 instrumental split model ('bs_roformer_sw', 'htdemucs_ft', or filename)."),
    mdxc_overlap: int = typer.Option(2, "--overlap", min=1, max=8, help="RoFormer chunk overlap (2 = fast default, 4 = extra-high archival quality)."),
    vocal_restore: Optional[bool] = typer.Option(None, "--vocal-restore/--no-vocal-restore", help="Override Apollo vocal restoration pass (defaults to Settings / DB, enabled by default)."),
    vocal_restore_mix: float = typer.Option(1.0, "--vocal-restore-mix", min=0.0, max=1.0, help="Wet/dry mix for Apollo vocal restoration (1.0 = 100% restored)."),
    fast_single_stage: bool = typer.Option(False, "--fast", help="Single-stage BS-RoFormer-SW mode (~2.5x faster than 2-stage)."),
    quick_mode: bool = typer.Option(False, "--quick", help="Fast drop-and-play mode (skips Whisper ASR, allin1 & cloud AI loop selection)."),
    fp32: bool = typer.Option(False, "--fp32", help="Disable native FP16 / torch.compile MPS acceleration."),
    whisper_model: str = typer.Option(DEFAULT_WHISPER_MODEL, "--whisper-model", help="HuggingFace repo or local path for mlx-whisper."),
    language: Optional[str] = typer.Option(None, "--language", help="Optional language hint for mlx-whisper (e.g. 'en')."),
    stems_dir: Optional[Path] = typer.Option(None, "--stems-dir", help="Skip separation and load pre-separated stems from this folder."),
    force_stems: bool = typer.Option(False, "--force-stems", help="Re-run stem separation even if cached FLACs exist."),
    no_beat_this: bool = typer.Option(False, "--no-beat-this", help="Use librosa fallback instead of beat-this."),
    no_djay_beatgrid: bool = typer.Option(False, "--no-djay-beatgrid", help="Ignore local djay Pro beatgrids and always track beats from audio."),
    prefer_djay_key: bool = typer.Option(False, "--prefer-djay-key", help="Use djay Pro's detected key when a matching track exists in djay."),
    no_allin1: bool = typer.Option(False, "--no-allin1", help="Use built-in bar-synchronous novelty segmenter instead of all-in-one-infer."),
    skip_vocals_asr: bool = typer.Option(False, "--skip-vocals-asr", help="Skip mlx-whisper transcription (uses energy-based vocal chops)."),
    no_lrclib: bool = typer.Option(False, "--no-lrclib", help="Disable LRCLIB synced lyrics lookup & enrichment."),
    split_lead_vocals: bool = typer.Option(False, "--split-lead-vocals", help="Also split isolated vocals into lead_vocals.flac + backing_vocals.flac."),
    openrouter_model: Optional[str] = typer.Option(None, "--openrouter-model", help=f"OpenRouter audio-capable model for AI sample selection (default: {DEFAULT_OPENROUTER_MODEL})."),
    no_ai_selector: bool = typer.Option(False, "--no-ai-selector", help="Disable OpenRouter AI sample selection and use local DSP heuristics."),
    no_report: bool = typer.Option(False, "--no-report", help="Skip HTML audition report generation."),
    open_report: bool = typer.Option(False, "--open-report", help="Open generated HTML audition report in your default browser."),
) -> None:
    """Run the full AI ingest & auto-loop extraction pipeline on an audio track."""
    cfg = PipelineConfig(
        db_path=db_path,
        stems_cache_dir=cache_dir,
        report_dir=report_dir,
        stems=StemConfig(
            backend=stem_backend or DEFAULT_STEM_BACKEND,
            backend_explicit=stem_backend is not None,
            stage1_model="none" if fast_single_stage else stage1_model,
            stage2_model=stage2_model,
            vocal_restore=(
                DEFAULT_VOCAL_RESTORE_MODEL
                if vocal_restore is None or vocal_restore
                else "none"
            ),
            vocal_restore_explicit=vocal_restore is not None,
            vocal_restore_mix=vocal_restore_mix,
            mdxc_overlap=mdxc_overlap,
            use_native_fp16=not fp32,
            use_torch_compile=not fp32,
            force_reseparate=force_stems,
            split_lead_vocals=split_lead_vocals,
            lalalai_splitter=lalalai_splitter or DEFAULT_LALALAI_SPLITTER,
            lalalai_extraction_level=lalalai_extraction or DEFAULT_LALALAI_EXTRACTION_LEVEL,
            lalalai_dereverb=lalalai_dereverb,
            musicai_workflow=musicai_workflow or DEFAULT_MUSICAI_WORKFLOW,
        ),
        beatgrid=BeatGridConfig(
            use_djay_beatgrid=not no_djay_beatgrid,
            use_beat_this=not no_beat_this,
            use_allin1=not no_allin1,
        ),
        vocal_loops=VocalLoopConfig(
            whisper_model=whisper_model,
            language=language,
            skip_asr=skip_vocals_asr,
            use_lrclib=not no_lrclib,
        ),
        ai_selector=AISelectorConfig(
            enabled=not no_ai_selector,
            model=openrouter_model or DEFAULT_OPENROUTER_MODEL,
        ),
        prefer_djay_key=prefer_djay_key,
    )

    console.print(f"[bold cyan]MashedUp Ingest[/bold cyan] — Analyzing [bold]{audio_path.name}[/bold]")
    try:
        result = run_ingest_pipeline(
            audio_path=audio_path,
            config=cfg,
            preseparated_stems_dir=stems_dir,
            generate_report=not no_report,
            quick_mode=quick_mode,
            progress_cb=lambda msg: console.print(f"  [dim]•[/dim] {msg}"),
        )
    except (MusicAiError, LalalAiError, FileNotFoundError, ValueError, RuntimeError) as exc:
        _emit_cli_error(exc)
        raise typer.Exit(code=1) from None

    _print_analysis_summary(result)

    if result.report_path:
        console.print(f"\n[bold green]Audition Report:[/bold green] {result.report_path.resolve()}")
        if open_report and shutil.which("open"):
            subprocess.run(["open", str(result.report_path.resolve())], check=False)


@app.command("env-check")
def env_check_cmd() -> None:
    """Verify Apple Silicon architecture, PyTorch MPS, MLX GPU, FFmpeg, and MIR packages."""
    table = Table(title="MashedUp Apple Silicon Environment Check")
    table.add_column("Component", style="bold cyan")
    table.add_column("Status")
    table.add_column("Details", style="dim")

    arch = platform.machine()
    arch_ok = "[green]OK (Apple Silicon)[/green]" if arch == "arm64" else f"[red]WARN ({arch})[/red]"
    table.add_row("Python", arch_ok, f"{platform.python_version()} ({arch})")

    try:
        import torch

        mps_ok = torch.backends.mps.is_available()
        table.add_row(
            "PyTorch MPS",
            "[green]AVAILABLE[/green]" if mps_ok else "[yellow]CPU ONLY[/yellow]",
            f"torch {torch.__version__}",
        )
    except Exception as exc:
        table.add_row("PyTorch MPS", "[red]MISSING[/red]", str(exc))

    try:
        import mlx.core as mx

        table.add_row("Apple MLX", "[green]AVAILABLE[/green]", str(mx.default_device()))
    except Exception as exc:
        table.add_row("Apple MLX", "[red]MISSING[/red]", str(exc))

    for pkg_label, mod_name in (
        ("audio-separator", "audio_separator"),
        ("beat-this", "beat_this"),
        ("all-in-one-infer", "allin1_infer"),
        ("pyloudnorm", "pyloudnorm"),
        ("essentia (optional)", "essentia"),
        ("mlx-whisper", "mlx_whisper"),
        ("librosa", "librosa"),
        ("soundfile", "soundfile"),
    ):
        found = importlib.util.find_spec(mod_name) is not None
        status = "[green]INSTALLED[/green]" if found else "[yellow]NOT INSTALLED (fallback active)[/yellow]"
        table.add_row(pkg_label, status, mod_name)

    ffmpeg_path = shutil.which("ffmpeg")
    table.add_row(
        "FFmpeg",
        "[green]FOUND[/green]" if ffmpeg_path else "[yellow]NOT FOUND[/yellow]",
        ffmpeg_path or "Install via Homebrew: brew install ffmpeg",
    )

    djay_meta_ok = DEFAULT_DJAY_METADATA_DIR.is_dir()
    djay_db_ok = DEFAULT_DJAY_DB_PATH.is_file()
    table.add_row(
        "djay Pro Library",
        "[green]FOUND[/green]" if djay_meta_ok else "[dim]NOT FOUND[/dim]",
        f"Metadata={'OK' if djay_meta_ok else 'missing'}, MediaLibrary.db={'OK' if djay_db_ok else 'missing'}",
    )

    from mashedup_ingest.vocal_restore import default_apollo_checkpoint_path

    apollo_ckpt = default_apollo_checkpoint_path()
    table.add_row(
        "Apollo Vocal Restore",
        "[green]CACHED[/green]" if apollo_ckpt.is_file() else "[yellow]AUTO-DOWNLOAD (63 MB)[/yellow]",
        str(apollo_ckpt),
    )

    console.print(table)


@app.command("import-djay")
def import_djay_cmd(
    db_path: Path = typer.Option(Path("data/library.db"), "--db", help="MashedUp SQLite library database path."),
    track_id: Optional[list[str]] = typer.Option(None, "--track-id", help="Limit import to one or more specific MashedUp track IDs."),
    djay_db: Optional[Path] = typer.Option(None, "--djay-db", help="Override path to djay MediaLibrary.db."),
    djay_metadata_dir: Optional[Path] = typer.Option(None, "--djay-metadata-dir", help="Override path to djay Metadata directory."),
    no_key: bool = typer.Option(False, "--no-key", help="Import beatgrids & BPM only; keep existing musical/Camelot keys."),
    dry_run: bool = typer.Option(False, "--dry-run", help="Preview matches without modifying MashedUp's database."),
    json_output: bool = typer.Option(False, "--json", help="Emit machine-readable JSON summary to stdout."),
) -> None:
    """Import beatgrids (+ manual grid edits, BPM & keys) from Algoriddim djay Pro."""
    summary = import_djay_into_library(
        db_path=db_path,
        track_ids=track_id if track_id else None,
        djay_db_path=djay_db,
        metadata_dir=djay_metadata_dir,
        import_key=not no_key,
        dry_run=dry_run,
    )

    if json_output:
        typer.echo(json.dumps(summary.to_dict()))
        return

    if not summary.djay_metadata_found:
        console.print(
            f"[red]djay Pro Metadata folder not found[/red] at {djay_metadata_dir or DEFAULT_DJAY_METADATA_DIR}"
        )
        raise typer.Exit(code=1)

    mode = "DRY RUN — " if dry_run else ""
    console.print(
        f"[bold cyan]{mode}djay Pro Import[/bold cyan] — "
        f"Matched [bold green]{summary.matched}/{summary.total_tracks}[/bold green] track(s) · "
        f"Updated [bold]{summary.updated}[/bold] · "
        f"Manual edits applied: [bold]{summary.manual_edits_applied}[/bold] "
        f"(indexed {summary.djay_metadata_count} djay tracks)"
    )

    table = Table(title="djay Pro Beatgrid Import Results")
    table.add_column("Track", style="bold")
    table.add_column("Match")
    table.add_column("BPM", justify="right")
    table.add_column("Key")
    table.add_column("Beats", justify="right")
    table.add_column("Edits")

    for item in summary.details:
        if item.matched:
            bpm_s = f"{item.avg_bpm:.1f}" + (" *" if item.is_variable_bpm else "") if item.avg_bpm else "-"
            key_s = f"{item.camelot_key} ({item.musical_key})" if item.camelot_key else "-"
            table.add_row(
                item.title,
                f"[green]{item.match_source}[/green]",
                bpm_s,
                key_s,
                str(item.num_beats),
                "[yellow]manual[/yellow]" if item.had_manual_edits else "[dim]auto[/dim]",
            )
        else:
            table.add_row(
                item.title,
                f"[dim]{item.reason or 'unmatched'}[/dim]",
                "-",
                "-",
                "-",
                "-",
            )
    console.print(table)


@app.command("list")
def list_cmd(
    db_path: Path = typer.Option(Path("data/library.db"), "--db", help="SQLite library database path."),
) -> None:
    """List all analyzed tracks in the SQLite library."""
    with LibraryDB(db_path) as db:
        tracks = db.list_tracks()
        table = Table(title=f"MashedUp Library ({len(tracks)} tracks)")
        table.add_column("ID", style="cyan")
        table.add_column("Title", style="bold")
        table.add_column("Artist")
        table.add_column("BPM", justify="right")
        table.add_column("Key / Camelot")
        table.add_column("Loops", justify="right")
        table.add_column("Status")

        for t in tracks:
            loops = db.get_loops(t.id)
            bpm_txt = f"{t.avg_bpm:.1f}" + (" *" if t.is_variable_bpm else "") if t.avg_bpm else "-"
            key_txt = f"{t.camelot_key} · {t.musical_key}" if t.camelot_key else "-"
            table.add_row(
                t.id,
                t.title or Path(t.file_path).stem,
                t.artist or "-",
                bpm_txt,
                key_txt,
                str(len(loops)),
                t.analysis_status,
            )
    console.print(table)


@app.command("search-lyrics")
def search_lyrics_cmd(
    query: str = typer.Argument(..., help="FTS5 search query over vocal hook lyrics."),
    db_path: Path = typer.Option(Path("data/library.db"), "--db", help="SQLite library database path."),
    limit: int = typer.Option(20, "--limit", help="Maximum number of results."),
) -> None:
    """Search extracted vocal hooks & chops using SQLite FTS5."""
    with LibraryDB(db_path) as db:
        hits = db.search_lyrics(query, limit=limit)

    table = Table(title=f'Vocal Lyric Search: "{query}" ({len(hits)} matches)')
    table.add_column("Track", style="bold")
    table.add_column("BPM", justify="right")
    table.add_column("Key")
    table.add_column("Slot")
    table.add_column("Label", style="magenta")
    table.add_column("Lyrics")
    table.add_column("Pickup")

    for h in hits:
        table.add_row(
            str(h.get("track_title") or h["track_id"]),
            f"{h['track_bpm']:.1f}" if h.get("track_bpm") else "-",
            str(h.get("track_camelot") or "-"),
            f"#{int(h['slot_order']) + 1} ({h['bar_count']}b)",
            str(h["label"]),
            str(h.get("lyrics_text") or ""),
            f"+{int(round(h['pickup_ms']))}ms" if h.get("pickup_ms") else "-",
        )
    console.print(table)


@app.command("report")
def report_cmd(
    track_id: str = typer.Argument(..., help="Track ID from `mashedup-ingest list`."),
    db_path: Path = typer.Option(Path("data/library.db"), "--db", help="SQLite library database path."),
    report_dir: Path = typer.Option(Path("data/reports"), "--report-dir", help="Output directory for HTML audition reports."),
    open_report: bool = typer.Option(False, "--open-report", help="Open generated report in default browser."),
) -> None:
    """Regenerate the HTML audition report for an already-analyzed track."""
    with LibraryDB(db_path) as db:
        track = db.get_track(track_id)
        if track is None:
            console.print(f"[red]Track not found:[/red] {track_id}")
            raise typer.Exit(code=1)
        beatgrid = db.get_beatgrid(track_id)
        loops = db.get_loops(track_id)

    if beatgrid is None or not track.stems_dir:
        console.print("[red]Track is missing beatgrid or cached stems directory.[/red]")
        raise typer.Exit(code=1)

    stems = load_preseparated_stems(Path(track.stems_dir))
    res = AnalysisResult(
        track=track,
        stems=stems,
        beatgrid=beatgrid,
        key=KeyResult(
            musical_key=track.musical_key or "C major",
            camelot_key=track.camelot_key or "8B",
            confidence=1.0,
            backend="sqlite",
        ),
        words=[],
        loops=loops,
    )
    out = generate_audition_report(res, report_root=report_dir, export_clips=True)
    console.print(f"[bold green]Audition Report:[/bold green] {out.resolve()}")
    if open_report and shutil.which("open"):
        subprocess.run(["open", str(out.resolve())], check=False)


@app.command("reselect")
def reselect_cmd(
    track_id: Optional[str] = typer.Argument(None, help="Track ID to re-select loops for (omit with --all)."),
    all_tracks: bool = typer.Option(False, "--all", help="Re-select loops for all ready tracks in the library."),
    db_path: Path = typer.Option(Path("data/library.db"), "--db", help="SQLite library database path."),
    openrouter_model: Optional[str] = typer.Option(None, "--openrouter-model", help="Override OpenRouter audio model ID."),
    use_ai: bool = typer.Option(True, "--ai/--heuristic", help="Use OpenRouter AI selector (default) or local DSP heuristic."),
    replace_pinned: bool = typer.Option(False, "--replace-pinned", help="Also replace user-pinned loops."),
    skip_vocals_asr: bool = typer.Option(False, "--skip-vocals-asr", help="Skip mlx-whisper transcription during re-selection."),
    update_sections: bool = typer.Option(True, "--update-sections/--keep-sections", help="Allow AI to refine song section boundaries."),
    json_output: bool = typer.Option(False, "--json", help="Emit machine-readable JSON result to stdout."),
) -> None:
    """Re-select samples for already-analyzed track(s) using OpenRouter AI (skips slow stem separation!)."""
    if not track_id and not all_tracks:
        console.print("[red]Provide a TRACK_ID or pass --all.[/red]")
        raise typer.Exit(code=1)

    target_ids: list[str] = []
    if all_tracks:
        with LibraryDB(db_path) as db:
            target_ids = [
                t.id
                for t in db.list_tracks()
                if t.analysis_status == "ready" and t.stems_dir and not t.id.startswith("demo_")
            ]
    elif track_id:
        target_ids = [track_id]

    cfg = PipelineConfig(
        db_path=db_path,
        vocal_loops=VocalLoopConfig(skip_asr=skip_vocals_asr),
        ai_selector=AISelectorConfig(
            enabled=use_ai,
            model=openrouter_model or DEFAULT_OPENROUTER_MODEL,
            update_sections=update_sections,
            fallback_to_heuristic=not use_ai,
        ),
    )

    results = []
    try:
        for tid in target_ids:
            res = reselect_track_loops(
                track_id=tid,
                config=cfg,
                use_ai=use_ai,
                preserve_pinned=not replace_pinned,
                progress_cb=(None if json_output else lambda msg: console.print(f"  [dim]•[/dim] {msg}")),
            )
            results.append(res)
    except (MusicAiError, LalalAiError, FileNotFoundError, ValueError, RuntimeError) as exc:
        _emit_cli_error(exc)
        raise typer.Exit(code=1) from None

    if json_output:
        payload = results[0].to_dict() if (len(results) == 1 and not all_tracks) else {
            "count": len(results),
            "results": [r.to_dict() for r in results],
        }
        typer.echo(json.dumps(payload))
        return

    for r in results:
        sec_note = f" · updated {r.sections_updated} sections" if r.sections_updated else ""
        counts = " / ".join(f"{k}:{v}" for k, v in r.stem_counts.items())
        console.print(
            f"[bold green]Re-selected[/bold green] [bold]{r.title}[/bold] "
            f"via [cyan]{r.backend}[/cyan] -> {r.loop_count} loops ({counts}){sec_note}"
        )


@app.command("restore-vocals")
def restore_vocals_cmd(
    track_id: Optional[str] = typer.Argument(None, help="Track ID to restore cached vocals for (omit with --all)."),
    all_tracks: bool = typer.Option(False, "--all", help="Restore cached vocal stems for all ready tracks in the library."),
    db_path: Path = typer.Option(Path("data/library.db"), "--db", help="SQLite library database path."),
    mix: float = typer.Option(1.0, "--mix", min=0.0, max=1.0, help="Wet/dry mix (1.0 = 100% Apollo restored)."),
    backup: bool = typer.Option(False, "--backup", help="Save a copy of the pre-restoration stem as vocals.pre_apollo.flac."),
    cpu: bool = typer.Option(False, "--cpu", help="Force CPU execution instead of Apple Silicon MPS."),
) -> None:
    """Run Apollo (Lew's Vocal Enhancer) on already-cached vocals.flac stems without re-separating."""
    if not track_id and not all_tracks:
        console.print("[red]Provide a TRACK_ID or pass --all.[/red]")
        raise typer.Exit(code=1)

    from mashedup_ingest.vocal_restore import restore_vocal_file

    with LibraryDB(db_path) as db:
        if all_tracks:
            targets = [
                t
                for t in db.list_tracks()
                if t.analysis_status == "ready" and t.stems_dir and not t.id.startswith("demo_")
            ]
        else:
            t = db.get_track(track_id or "")
            if t is None:
                console.print(f"[red]Track not found:[/red] {track_id}")
                raise typer.Exit(code=1)
            targets = [t]

    if not targets:
        console.print("[yellow]No eligible tracks found.[/yellow]")
        return

    for idx, t in enumerate(targets, start=1):
        stems = load_preseparated_stems(Path(t.stems_dir or ""))
        voc_path = stems.vocals
        console.print(
            f"[bold cyan][{idx}/{len(targets)}][/bold cyan] Restoring vocals for "
            f"[bold]{t.title or t.id}[/bold] ({voc_path.name})..."
        )
        if backup:
            bak_path = voc_path.with_name(f"{voc_path.stem}.pre_apollo{voc_path.suffix}")
            if not bak_path.exists():
                shutil.copy2(voc_path, bak_path)

        fmt = voc_path.suffix.lstrip(".").upper() or "FLAC"
        sub = "PCM_24" if fmt == "FLAC" else "PCM_16"
        restore_vocal_file(
            input_path=voc_path,
            output_path=voc_path,
            use_mps=not cpu,
            wet_mix=mix,
            output_format=fmt,
            subtype=sub,
            progress_cb=lambda msg: console.print(f"  [dim]•[/dim] {msg}"),
        )
        console.print(f"  [green]✓[/green] Updated {voc_path}")


@app.command("test-openrouter")
def test_openrouter_cmd(
    db_path: Path = typer.Option(Path("data/library.db"), "--db", help="SQLite library database path."),
    model: Optional[str] = typer.Option(None, "--model", help="OpenRouter model ID to verify."),
    json_output: bool = typer.Option(False, "--json", help="Emit machine-readable JSON result to stdout."),
) -> None:
    """Verify OpenRouter API key and confirm the selected model supports audio input."""
    with LibraryDB(db_path) as db:
        resolved = resolve_ai_selector_config(
            AISelectorConfig(model=model or DEFAULT_OPENROUTER_MODEL) if model else None,
            db=db,
        )
    result = check_openrouter_connection(
        api_key=resolved.api_key or "",
        model=model or resolved.model,
        base_url=resolved.base_url,
    )
    if json_output:
        typer.echo(json.dumps(result))
        return
    if result["ok"]:
        console.print(f"[bold green]OK:[/bold green] {result['message']}")
    else:
        console.print(f"[bold red]ERROR:[/bold red] {result['message']}")
        raise typer.Exit(code=1)


@app.command("test-lalalai")
def test_lalalai_cmd(
    db_path: Path = typer.Option(Path("data/library.db"), "--db", help="SQLite library database path."),
    json_output: bool = typer.Option(False, "--json", help="Emit machine-readable JSON result to stdout."),
) -> None:
    """Verify LALAL.AI license key and report remaining processing minutes."""
    with LibraryDB(db_path) as db:
        resolved = resolve_stem_config(None, db=db)
    result = check_lalalai_connection(
        api_key=resolved.lalalai_api_key or "",
        base_url=resolved.lalalai_base_url,
    )
    if json_output:
        typer.echo(json.dumps(result))
        return
    if result["ok"]:
        console.print(f"[bold green]OK:[/bold green] {result['message']}")
    else:
        console.print(f"[bold red]ERROR:[/bold red] {result['message']}")
        raise typer.Exit(code=1)


@app.command("test-musicai")
def test_musicai_cmd(
    db_path: Path = typer.Option(Path("data/library.db"), "--db", help="SQLite library database path."),
    workflow: Optional[str] = typer.Option(None, "--workflow", help="Optional Music.ai workflow slug to verify."),
    json_output: bool = typer.Option(False, "--json", help="Emit machine-readable JSON result to stdout."),
) -> None:
    """Verify Music.ai API key and list available stem separation workflows."""
    with LibraryDB(db_path) as db:
        resolved = resolve_stem_config(None, db=db)
    target_workflow = workflow.strip() if workflow is not None else resolved.musicai_workflow
    result = check_musicai_connection(
        api_key=resolved.musicai_api_key or "",
        workflow=target_workflow,
        base_url=resolved.musicai_base_url,
    )
    if json_output:
        typer.echo(json.dumps(result))
        return
    if result["ok"]:
        console.print(f"[bold green]OK:[/bold green] {result['message']}")
    else:
        console.print(f"[bold red]ERROR:[/bold red] {result['message']}")
        raise typer.Exit(code=1)


@app.command("worker")
def worker_cmd(
    idle_timeout: float = typer.Option(
        180.0,
        "--idle-timeout",
        min=0.0,
        help="Seconds of inactivity before unloading cached models and exiting (0 = never).",
    ),
    parent_pid: Optional[int] = typer.Option(
        None,
        "--parent-pid",
        help="Optional parent process PID; worker exits automatically if the parent terminates.",
    ),
) -> None:
    """Run persistent JSON-line ingest worker keeping ML models warm across batch queues."""
    from mashedup_ingest.worker import run_worker_loop

    code = run_worker_loop(
        idle_timeout_sec=idle_timeout,
        parent_pid=parent_pid,
        exit_on_idle=True,
    )
    if code != 0:
        raise typer.Exit(code=code)


@app.command("split-vocals")
def split_vocals_cmd(
    track_id: str = typer.Argument(..., help="Track ID whose cached vocals.flac should be split into lead & backing."),
    db_path: Path = typer.Option(Path("data/library.db"), "--db", help="SQLite library database path."),
    use_lead_as_vocals: bool = typer.Option(
        False,
        "--use-lead-as-vocals",
        help="Replace vocals.flac with lead_vocals.flac (backing up original as vocals.full.flac).",
    ),
    json_output: bool = typer.Option(False, "--json", help="Emit machine-readable JSON result to stdout."),
) -> None:
    """Split a track's isolated vocal stem into lead_vocals.flac and backing_vocals.flac."""
    from mashedup_ingest.stems import split_lead_backing_vocals

    with LibraryDB(db_path) as db:
        track = db.get_track(track_id)
        if track is None:
            _emit_cli_error(ValueError(f"Track not found: {track_id}"))
            raise typer.Exit(code=1)
        if not track.stems_dir:
            _emit_cli_error(ValueError(f"Track '{track.title or track_id}' has no cached stems directory."))
            raise typer.Exit(code=1)

    stems = load_preseparated_stems(Path(track.stems_dir))
    try:
        lead_path, backing_path = split_lead_backing_vocals(
            vocals_path=stems.vocals,
            out_dir=stems.stems_dir,
            replace_vocals=use_lead_as_vocals,
            progress_cb=(None if json_output else lambda msg: console.print(f"  [dim]•[/dim] {msg}")),
        )
    except Exception as exc:
        _emit_cli_error(exc)
        raise typer.Exit(code=1) from None

    if json_output:
        typer.echo(
            json.dumps(
                {
                    "track_id": track_id,
                    "lead_vocals": str(lead_path),
                    "backing_vocals": str(backing_path),
                    "replaced_vocals": use_lead_as_vocals,
                }
            )
        )
        return

    console.print(
        f"[bold green]Split vocals[/bold green] for [bold]{track.title or track_id}[/bold]: "
        f"{lead_path.name} + {backing_path.name}"
    )


def _print_analysis_summary(result: AnalysisResult) -> None:
    t = result.track
    bg = result.beatgrid
    k = result.key
    lufs_note = f" · {t.integrated_lufs:.1f} LUFS" if t.integrated_lufs is not None else ""
    console.print()
    console.print(
        f"[bold green]Done![/bold green] ID=[cyan]{t.id}[/cyan] · "
        f"[bold]{bg.avg_bpm:.1f} BPM[/bold] ({'dynamic' if bg.is_variable_bpm else 'steady'}) · "
        f"[magenta]{k.camelot_key} ({k.musical_key})[/magenta]{lufs_note} · "
        f"{len(bg.sections)} sections · {len(result.loops)} loops extracted"
    )

    table = Table(title="Extracted Energy-Ordered Loop Slots (Minimal -> Peak)")
    table.add_column("Stem", style="bold")
    table.add_column("Slot", justify="right")
    table.add_column("Label")
    table.add_column("Bars", justify="right")
    table.add_column("Energy", justify="right")
    table.add_column("Seam", justify="right")
    table.add_column("Pickup", justify="right")

    colors = {"drums": "blue", "bass": "cyan", "melody": "yellow", "vocals": "magenta"}
    grouped = result.loops_by_stem()
    for stem in ("drums", "bass", "melody", "vocals"):
        for lp in grouped[stem]:
            c = colors[stem]
            table.add_row(
                f"[{c}]{stem}[/{c}]",
                str(lp.slot_order + 1),
                lp.label,
                str(lp.bar_count),
                f"{int(round(lp.energy_score * 100))}%",
                f"{int(round(lp.seam_score * 100))}%",
                f"+{int(round(lp.pickup_ms))}ms" if lp.pickup_ms > 0.5 else "-",
            )
    console.print(table)
