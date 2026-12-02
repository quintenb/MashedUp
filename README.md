# MashedUp

A standalone macOS (Apple Silicon) DJ performance application — a next-generation evolution of **Traktor Remix Decks** built for live multi-song stem mashups.

Drop audio files into your library and let the offline Apple Silicon AI pipeline automatically generate:
- **Dynamic beatgrids** & musical phrase boundaries (`beat-this` + `allin1` / bar-synchronous novelty fallback)
- **Studio-grade 3-stem separations** (`Mel-Band RoFormer` / `BS-RoFormer-SW` / `HTDemucs MLX` — Drums, Instrumental, Vocals)
- **Harmonic key detection** (Camelot wheel) with **always-on Auto-Key-Sync** (relative major/minor aware + vocal formant preservation)
- **8 energy-ordered loops per stem column** (minimal → peak drop), including **lyric-aligned, loopable vocal hooks & chops** (`mlx-whisper` + SQLite FTS5 lyric search)

Designed around **4 Remix Decks (A/B/C/D)** controlled natively via **2× NI Traktor Kontrol F1** (USB HID with full RGB pad feedback, queued blink & 7-segment display) and a **Pioneer DDJ-FLX10** (4-channel mixer + multi-channel Master/Headphone Cue CoreAudio routing + generic MIDI-Learn).

---

## Repository Structure

| Directory | Role |
| :--- | :--- |
| [`ingest-worker/`](ingest-worker/) | **Phase 1 — Python 3.12 (`arm64`) AI Ingest Worker** (`audio-separator`, `beat-this`, `mlx-whisper`, `essentia`/`librosa`, SQLite + FTS5, HTML audition report CLI) |
| [`audio-engine/`](audio-engine/) | **Phase 2 & 4 — Rust Real-Time CoreAudio Engine & Hardware Drivers** (`cpal`, `signalsmith-stretch`, `symphonia`, `rtrb`, `hound`/`flacenc`, `hidapi` Kontrol F1, `midir` DDJ-FLX10 + MIDI-Learn) |
| [`app/`](app/) | **Phase 3 — Tauri v2 + React + TypeScript + Canvas Desktop App** (Performance View, Smart Library & FTS5 Lyric Browser, Prep & Loop Editor, Audio Routing & Hardware Settings) |
| [`docs/`](docs/) | [Architecture & Build Plan](docs/architecture-and-plan.md) · [Audio & MIR Research Notes](docs/research-notes.md) |

---

## Quick Start (macOS Apple Silicon)

### 1. Set Up the Python AI Ingest Worker (`arm64`)

```bash
cd ingest-worker
uv venv --python cpython-3.12-macos-aarch64 .venv
uv pip install --python .venv/bin/python -e ".[dev,essentia]"
.venv/bin/mashedup-ingest env-check
```

### 2. Run the Standalone Desktop App (Tauri v2)

```bash
cd app
pnpm install
pnpm tauri dev
```

To build a native macOS `.app` bundle:

```bash
cd app
pnpm tauri build
```

> **Tip:** On first launch, open the **Library** tab and click **Generate 2 Demo Mashup Tracks** (or add your own WAV/FLAC/MP3/AIFF/M4A files) to immediately test 4-deck mashups, Auto-Key-Sync, Beat-Lock/Bar-Lock warping, Global Mashup Scenes, Prep & Loop Editor, and live WAV/FLAC recording.

### 3. Run Tests

```bash
# Phase 1: Python AI ingest & loop extraction suite (17 tests)
cd ingest-worker && .venv/bin/pytest

# Phase 2 & 4: Rust real-time audio DSP, warp, Camelot, recorder, Kontrol F1 HID & MIDI-Learn suite (15 tests)
cargo test -p mashedup-audio-engine
```
