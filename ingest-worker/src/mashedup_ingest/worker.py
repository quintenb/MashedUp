"""Persistent JSON-line ingest worker with warm model reuse and automatic idle unload.

Run via `mashedup-ingest worker [--idle-timeout 180] [--parent-pid <pid>]`.

Protocol (newline-delimited JSON on stdin/stdout; third-party tqdm/logs stay on stderr):
- Startup emits:
    {"type": "ready", "pid": <int>}
- Parent sends one JSON request line on stdin:
    {"cmd": "analyze", "audio_path": "...", "db_path": "...", "cache_dir": "...",
     "report_dir": "...", "force_stems": false, "no_report": true}
    {"cmd": "reselect", "track_id": "...", "db_path": "...", "use_ai": true,
     "replace_pinned": false, "openrouter_model": null}
    {"cmd": "unload"}
    {"cmd": "shutdown"}
- Worker emits progress lines while running:
    {"type": "progress", "message": "..."}
- Worker completes each job with exactly one terminal line:
    {"type": "done", "result": {...}}
    {"type": "error", "message": "..."}

Keeping this process warm across consecutive queued tracks eliminates repeated Python,
PyTorch/MLX, `beat-this`, and `allin1_infer` cold-start overhead. When idle for
`idle_timeout_sec` seconds (default 180s), cached ML models are unloaded and unified
RAM/MPS memory is released back to macOS so live CoreAudio DJ performance stays crisp.
"""

from __future__ import annotations

import contextlib
import gc
import json
import logging
import os
import sys
import threading
import time
from pathlib import Path
from typing import Any

from mashedup_ingest.config import (
    DEFAULT_OPENROUTER_MODEL,
    AISelectorConfig,
    PipelineConfig,
    StemConfig,
)
from mashedup_ingest.pipeline import reselect_track_loops, run_ingest_pipeline

logger = logging.getLogger(__name__)


def reclaim_scratch_memory() -> None:
    """Reclaim transient per-job Python, MLX Metal, and PyTorch MPS scratch buffers.

    Keeps warm ML models (`demucs-mlx`, `beat-this`, `allin1`) resident so consecutive
    queued tracks stay fast, while preventing MLX/MPS Metal allocator free-lists from
    growing to 10+ GB across tracks of varying lengths.
    """
    gc.collect()

    mx = sys.modules.get("mlx.core")
    if mx is not None:
        try:
            if hasattr(mx, "clear_cache"):
                mx.clear_cache()
            elif hasattr(mx, "metal") and hasattr(mx.metal, "clear_cache"):
                mx.metal.clear_cache()
        except Exception:
            pass

    torch = sys.modules.get("torch")
    if torch is not None and hasattr(torch, "mps") and torch.backends.mps.is_available():
        try:
            torch.mps.synchronize()
            torch.mps.empty_cache()
        except Exception:
            pass


def release_all_cached_models() -> None:
    """Unload warm in-process ML models and reclaim Python + Apple Silicon MLX/MPS memory."""
    try:
        from mashedup_ingest.beatgrid import unload_beat_this_model

        unload_beat_this_model()
    except Exception:
        pass

    try:
        from mashedup_ingest.structure import unload_allin1_model

        unload_allin1_model()
    except Exception:
        pass

    try:
        from mashedup_ingest.vocal_restore import unload_apollo_model

        unload_apollo_model()
    except Exception:
        pass

    try:
        from mashedup_ingest.mlx_stems import unload_mlx_stem_models

        unload_mlx_stem_models()
    except Exception:
        pass

    try:
        from mashedup_ingest.vocals import unload_whisper_model

        unload_whisper_model()
    except Exception:
        pass

    try:
        from mashedup_ingest.djay import clear_djay_index_cache

        clear_djay_index_cache()
    except Exception:
        pass

    torch = sys.modules.get("torch")
    if torch is not None:
        try:
            if hasattr(torch, "compiler") and hasattr(torch.compiler, "reset"):
                torch.compiler.reset()
            elif hasattr(torch, "_dynamo") and hasattr(torch._dynamo, "reset"):
                torch._dynamo.reset()
        except Exception:
            pass

    reclaim_scratch_memory()


def _is_pid_alive(pid: int) -> bool:
    if pid <= 1:
        return False
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    except OSError:
        return False


def _emit_json(stream: Any, payload: dict[str, Any]) -> None:
    stream.write(json.dumps(payload, ensure_ascii=False) + "\n")
    stream.flush()


def run_worker_loop(
    idle_timeout_sec: float = 180.0,
    parent_pid: int | None = None,
    exit_on_idle: bool = True,
) -> int:
    """Serve JSON-line ingest requests from `sys.stdin` and write responses to `sys.stdout`."""
    # Keep real stdout for protocol frames; redirect accidental library print() calls to stderr.
    proto_out = sys.stdout
    sys.stdout = sys.stderr

    state_lock = threading.Lock()
    busy = False
    last_activity = time.monotonic()
    stop_event = threading.Event()
    idle_exited = False

    def _watchdog() -> None:
        nonlocal idle_exited
        while not stop_event.wait(2.0):
            if parent_pid is not None and not _is_pid_alive(parent_pid):
                release_all_cached_models()
                os._exit(0)
            if idle_timeout_sec > 0:
                with state_lock:
                    is_busy = busy
                    idle_for = time.monotonic() - last_activity
                if not is_busy and idle_for >= idle_timeout_sec:
                    release_all_cached_models()
                    if exit_on_idle:
                        idle_exited = True
                        os._exit(0)
                    else:
                        with state_lock:
                            last_activity = time.monotonic()

    watcher = threading.Thread(target=_watchdog, name="mashedup-worker-watchdog", daemon=True)
    watcher.start()

    _emit_json(proto_out, {"type": "ready", "pid": os.getpid()})

    try:
        for raw_line in sys.stdin:
            line = raw_line.strip()
            if not line:
                continue

            with state_lock:
                busy = True
                last_activity = time.monotonic()

            try:
                req = json.loads(line)
                if not isinstance(req, dict):
                    raise ValueError("Worker request must be a JSON object")
                cmd = str(req.get("cmd", "")).strip().lower()

                if cmd == "shutdown":
                    release_all_cached_models()
                    _emit_json(proto_out, {"type": "done", "result": {"shutdown": True}})
                    return 0

                if cmd == "unload":
                    release_all_cached_models()
                    _emit_json(proto_out, {"type": "done", "result": {"unloaded": True}})
                    continue

                if cmd == "ping":
                    _emit_json(proto_out, {"type": "done", "result": {"pong": True}})
                    continue

                def _progress(msg: str) -> None:
                    _emit_json(proto_out, {"type": "progress", "message": msg})

                def _stem_written(stem_name: str) -> None:
                    _emit_json(proto_out, {"type": "stem_ready", "stem": stem_name})

                def _meta_ready(meta_payload: dict[str, Any]) -> None:
                    _emit_json(proto_out, {"type": "meta_ready", **meta_payload})

                if cmd == "analyze":
                    audio_path = Path(str(req["audio_path"]))
                    db_path = Path(str(req.get("db_path", "data/library.db")))
                    cache_dir = Path(str(req.get("cache_dir", "stems_cache")))
                    report_dir = Path(str(req.get("report_dir", "data/reports")))
                    force_stems = bool(req.get("force_stems", False))
                    no_report = bool(req.get("no_report", True))
                    quick_mode = bool(req.get("quick_mode", False))
                    skip_loops = bool(req.get("skip_loops", True))
                    raw_backend_override = req.get("backend_override")
                    backend_override = (
                        str(raw_backend_override).strip().lower()
                        if raw_backend_override and str(raw_backend_override).strip()
                        else None
                    )

                    stem_cfg = (
                        StemConfig(
                            backend=backend_override,
                            backend_explicit=True,
                            force_reseparate=force_stems,
                        )
                        if backend_override
                        else StemConfig(force_reseparate=force_stems)
                    )

                    cfg = PipelineConfig(
                        db_path=db_path,
                        stems_cache_dir=cache_dir,
                        report_dir=report_dir,
                        stems=stem_cfg,
                    )
                    with contextlib.redirect_stdout(sys.stderr):
                        result = run_ingest_pipeline(
                            audio_path=audio_path,
                            config=cfg,
                            generate_report=not no_report,
                            quick_mode=quick_mode,
                            skip_loops=skip_loops,
                            progress_cb=_progress,
                            on_stem_written=_stem_written,
                            on_meta_ready=_meta_ready,
                        )
                    summary = {
                        "track_id": result.track.id,
                        "title": result.track.title,
                        "avg_bpm": result.beatgrid.avg_bpm,
                        "camelot_key": result.key.camelot_key,
                        "integrated_lufs": result.track.integrated_lufs,
                        "loop_count": len(result.loops),
                    }
                    del result
                    _emit_json(
                        proto_out,
                        {
                            "type": "done",
                            "result": summary,
                        },
                    )
                elif cmd == "reselect":
                    track_id = str(req["track_id"])
                    db_path = Path(str(req.get("db_path", "data/library.db")))
                    use_ai = bool(req.get("use_ai", True))
                    replace_pinned = bool(req.get("replace_pinned", False))
                    model_override = req.get("openrouter_model")

                    cfg = PipelineConfig(
                        db_path=db_path,
                        ai_selector=AISelectorConfig(
                            enabled=use_ai,
                            model=(
                                str(model_override).strip()
                                if model_override and str(model_override).strip()
                                else DEFAULT_OPENROUTER_MODEL
                            ),
                            fallback_to_heuristic=not use_ai,
                        ),
                    )
                    with contextlib.redirect_stdout(sys.stderr):
                        res = reselect_track_loops(
                            track_id=track_id,
                            config=cfg,
                            use_ai=use_ai,
                            preserve_pinned=not replace_pinned,
                            progress_cb=_progress,
                        )
                    payload = res.to_dict()
                    del res
                    _emit_json(proto_out, {"type": "done", "result": payload})
                else:
                    raise ValueError(f"Unknown worker command: {cmd!r}")
            except Exception as exc:
                msg = " ".join(str(exc).split()).strip() or exc.__class__.__name__
                _emit_json(proto_out, {"type": "error", "message": msg})
            finally:
                reclaim_scratch_memory()
                with state_lock:
                    busy = False
                    last_activity = time.monotonic()
    finally:
        stop_event.set()
        if not idle_exited:
            release_all_cached_models()
        sys.stdout = proto_out

    return 0
