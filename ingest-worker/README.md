# MashedUp Ingest Worker (Phase 1)

Standalone Apple Silicon (MPS / MLX) Python AI ingest & smart auto-loop extraction worker for **MashedUp**.

## Setup (Native Apple Silicon arm64)

```bash
cd ingest-worker
uv venv --python cpython-3.12-macos-aarch64
uv pip install -e ".[dev,essentia]"
```

## Usage

```bash
# Verify Apple Silicon MPS, MLX, and installed models/libraries
.venv/bin/mashedup-ingest env-check

# Analyze a track end-to-end and generate an interactive HTML audition report
.venv/bin/mashedup-ingest analyze /path/to/track.flac --open-report

# List analyzed tracks in SQLite
.venv/bin/mashedup-ingest list

# Search vocal hooks by lyrics (SQLite FTS5)
.venv/bin/mashedup-ingest search-lyrics "feel the sun"
```
