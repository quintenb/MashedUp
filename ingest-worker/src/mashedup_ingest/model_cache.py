"""Self-healing model checkpoint loader for MashedUp AI ingest.

Upstream loaders (`torch.hub` for `beat-this`, `audio-separator`, `allin1_infer`)
generally treat a cached file's *existence* as proof it is complete. If a download
drops mid-transfer, the truncated file sits on disk and causes permanent silent
fallbacks or repeated load failures until manually deleted.

`load_or_heal()` catches load failures (never `ImportError`), deletes any existing
cached artifacts once per process, and retries the load cleanly.
"""

from __future__ import annotations

import logging
import os
import shutil
from collections.abc import Callable, Iterable
from pathlib import Path
from typing import TypeVar

logger = logging.getLogger(__name__)

T = TypeVar("T")

# Track artifacts already healed once in this process so a non-cache failure never
# triggers an infinite re-download loop.
_HEALED_ARTIFACTS: set[Path] = set()


def reset_healed_cache() -> None:
    """Clear per-process healed tracking (intended for unit tests)."""
    _HEALED_ARTIFACTS.clear()


def _delete_artifact(path: Path) -> bool:
    try:
        if path.is_dir():
            shutil.rmtree(path, ignore_errors=True)
            return not path.exists()
        if path.exists() or path.is_symlink():
            path.unlink(missing_ok=True)
            return not path.exists()
    except OSError as exc:
        logger.warning("Could not remove stale cached model artifact %s: %s", path, exc)
    return False


def load_or_heal(
    load_fn: Callable[[], T],
    artifact_paths_fn: Callable[[], Iterable[Path]],
    label: str = "model",
) -> T:
    """Execute `load_fn()`; if it fails due to a damaged cache, remove cached files and retry once."""
    try:
        return load_fn()
    except ImportError:
        raise
    except Exception as first_exc:
        try:
            candidates = [Path(p) for p in artifact_paths_fn()]
        except Exception as resolve_exc:
            logger.debug("Could not resolve cache paths for %s: %s", label, resolve_exc)
            raise first_exc from None

        fresh = [p for p in candidates if p not in _HEALED_ARTIFACTS]
        if not fresh:
            raise first_exc

        removed_any = False
        for path in fresh:
            _HEALED_ARTIFACTS.add(path)
            if path.exists() or path.is_symlink():
                if _delete_artifact(path):
                    removed_any = True
                    logger.warning(
                        "Removed potentially corrupted cached %s artifact %s after load failure (%s); retrying once",
                        label,
                        path,
                        first_exc,
                    )

        if not removed_any:
            raise first_exc

        return load_fn()


def beat_this_cache_paths(checkpoint_name: str = "final0") -> list[Path]:
    """Return likely `torch.hub` cache paths for a `beat-this` checkpoint."""
    paths: list[Path] = []
    try:
        import torch.hub

        hub_dir = Path(torch.hub.get_dir())
    except Exception:
        torch_home = os.environ.get("TORCH_HOME")
        if torch_home:
            hub_dir = Path(torch_home).expanduser() / "hub"
        else:
            xdg = os.environ.get("XDG_CACHE_HOME")
            base = Path(xdg).expanduser() if xdg else Path.home() / ".cache"
            hub_dir = base / "torch" / "hub"

    ckpt_dir = hub_dir / "checkpoints"
    if ckpt_dir.is_dir():
        for candidate in ckpt_dir.glob(f"*{checkpoint_name}*"):
            paths.append(candidate)
    else:
        paths.append(ckpt_dir / f"beat_this-{checkpoint_name}.ckpt")
    return paths


def audio_separator_cache_paths(
    model_filename: str,
    model_cache_dir: Path | None = None,
) -> list[Path]:
    """Return likely cached file paths for an `audio-separator` checkpoint and its YAML config."""
    search_dirs: list[Path] = []
    if model_cache_dir is not None:
        search_dirs.append(Path(model_cache_dir))
    env_dir = os.environ.get("AUDIO_SEPARATOR_MODEL_DIR")
    if env_dir:
        search_dirs.append(Path(env_dir).expanduser())
    search_dirs.extend(
        [
            Path("/tmp/audio-separator-models"),
            Path.home() / ".cache" / "audio-separator",
        ]
    )

    stem = Path(model_filename).stem
    out: list[Path] = []
    seen: set[Path] = set()
    for base in search_dirs:
        for candidate in (
            base / model_filename,
            base / f"{stem}.yaml",
            base / f"{stem}.json",
        ):
            if candidate not in seen:
                seen.add(candidate)
                out.append(candidate)
    return out


def allin1_cache_paths(model_name: str = "harmonix-all") -> list[Path]:
    """Return HuggingFace cache directories used by `allin1_infer`."""
    hf_home = os.environ.get("HF_HOME")
    if hf_home:
        hub_dir = Path(hf_home).expanduser() / "hub"
    else:
        hub_dir = Path.home() / ".cache" / "huggingface" / "hub"

    out: list[Path] = []
    if hub_dir.is_dir():
        for entry in hub_dir.glob("*allin1*"):
            out.append(entry)
        for entry in hub_dir.glob(f"*{model_name}*"):
            if entry not in out:
                out.append(entry)
    return out
