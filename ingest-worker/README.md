# MashedUp Ingest Worker

Standalone Apple Silicon (MLX / MPS) Python AI ingest & smart auto-loop extraction worker for **MashedUp**.

## Setup (Native Apple Silicon `arm64`)

```bash
cd ingest-worker
uv venv --python cpython-3.12-macos-aarch64 .venv
uv pip install --python .venv/bin/python -e ".[dev]"
```

> **Optional Essentia Extra (`AGPL-3.0-only`):** Key detection works out of the box via the built-in `librosa` backend. If you optionally want Essentia EDMA key detection, install `uv pip install --python .venv/bin/python -e ".[essentia]"` and note Essentia's AGPL-3.0 license terms in [`../THIRD_PARTY_NOTICES.md`](../THIRD_PARTY_NOTICES.md).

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

## Tests

```bash
.venv/bin/pytest
```
