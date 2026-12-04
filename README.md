<p align="center">
  <img src="assets/icon.svg" alt="MashedUp Icon" width="96" height="96" />
</p>

<h1 align="center">MashedUp</h1>

<p align="center">
  <strong>Open-source macOS (Apple Silicon) live stem mashup studio &amp; performance instrument.</strong><br />
  Drop songs in, extract tempo-locked 3-stem loops and vocal hooks offline on Apple Silicon, and perform live mashups across 16 sample &amp; instrument lanes with hardware controllers and AU/VST3 plugins.
</p>

<p align="center">
  <a href="https://mashedup.nl"><strong>mashedup.nl</strong></a>
</p>

<p align="center">
  <a href="https://mashedup.nl"><img src="https://img.shields.io/badge/website-mashedup.nl-111827.svg" alt="Website: mashedup.nl" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="MIT License" /></a>
  <img src="https://img.shields.io/badge/platform-macOS%20Apple%20Silicon-black.svg" alt="macOS Apple Silicon" />
  <img src="https://img.shields.io/badge/engine-Rust%20%2B%20CoreAudio-orange.svg" alt="Rust + CoreAudio" />
  <img src="https://img.shields.io/badge/desktop-Tauri%20v2%20%2B%20React-24C8DB.svg" alt="Tauri v2 + React" />
  <a href=".github/workflows/ci.yml"><img src="https://github.com/quintenb/MashedUp/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
</p>

<p align="center">
  <a href="https://mashedup.nl">
    <img src="assets/live-view.png" alt="MashedUp Live Performance View — 3-stem sample bank, Beat FX, AU/VST3 plugins, MIDI clips, and hardware controller status" width="100%" />
  </a>
</p>

---

## Highlights

### Real-Time 16-Lane Performance Engine (`audio-engine/`)
- **Unified 16-Lane × 8-Slot Sample Bank (128 pads)** with switchable 4 / 8 / 16-lane layouts, 2 pages per lane, per-slot 3-stem toggles (**Drums / Instrumental / Vocals**), and Global Sample Sets & Scenes.
- **Always-On Auto-Key-Sync & Dynamic Warping** powered by an Apple Silicon `Accelerate.framework` (vDSP) patched build of [Signalsmith Stretch](vendor/signalsmith-stretch) — relative major/minor Camelot wheel matching, automatic vocal formant preservation, **Beat-Lock** & **Bar-Lock** warping, and 5 quantize grids (`Off`, `1 Beat`, `1 Bar`, `4 Bars`, `Phrase`).
- **Modular FX, Superknobs & Stop FX:**
  - **2 Assignable Beat-Synced FX Units**: Dub Delay, Wash Reverb, Beat Repeat, Trance Gater, Tape Stop.
  - **Per-Lane Bipolar Color FX & Custom Superknobs**: Filter, Space, Dub Echo, Crush, Jet — or build custom multi-stage zero-allocation macro chains mapped to a single bipolar knob.
  - **Per-Sample Stop FX**: Echo Out, Reverb Out, Dub Wash, Fade Out, Tape Stop.
- **Native AU & VST3 Plugin Hosting + MIDI Instruments**: Host macOS Audio Units and VST3 effects/instruments directly on lanes, trigger built-in poly synth, 808 drum kit, or melodic sampler, and edit tempo-synced **MIDI Clips** in the built-in piano roll.
- **Live Recording & Multi-Channel Routing**: Lock-free live **WAV** & **FLAC** recording, Master + Headphone Cue CoreAudio routing with Split Cue, and zero-allocation real-time safety on the audio thread.

### Offline Apple Silicon AI Ingest (`ingest-worker/`)
- **Studio-Grade 3-Stem Separation (Drums, Instrumental, Vocals)**:
  - **Local MLX Fast / High**: Native Apple Silicon `demucs-mlx` (`htdemucs` / `htdemucs_ft`).
  - **Local Studio Quality**: 2-stage Mel-Band RoFormer + BS-RoFormer-SW via `audio-separator`.
  - **Optional BYOK Cloud Backends**: LALAL.AI, Music.ai, and OpenRouter AI loop selection (all strictly optional — MashedUp works 100% offline).
- **Neural Beatgrids, Phrases & Smart Loop Extraction**: Dynamic beat/downbeat tracking (`beat-this`), structural phrase segmentation (`all-in-one-infer`), harmonic key detection, LUFS normalization, and energy-ordered loop extraction.
- **Vocal Lyric Indexing**: Word-level vocal transcription via `mlx-whisper` (with optional LRCLIB sync enrichment) indexed in **SQLite FTS5** for instant lyric search across your library.
- **Prep & Sample Editing**: Beatgrid & section Prep Editor, destructive/non-destructive Sample Editor & Mini-DAW for baking custom clips, plus Algoriddim djay Pro library import.

### Native Hardware Control
- **2× Native Instruments Traktor Kontrol F1** (native USB HID): RGB pad feedback, queued-slot blink, 7-segment display, filter knobs, and faders.
- **Pioneer DDJ-FLX10 & Generic MIDI Controllers**: CoreMIDI integration, 4-channel mixer mapping, multi-channel Master/Cue audio routing, full **MIDI-Learn**, and customizable computer keyboard mapping.

### Shareable Sample Packs & Sets (BYOK Vercel Blob + Offline Archives)
- Package and exchange self-contained **`.mupack`** (Sample Packs) and **`.muset`** (Sample Sets) archives offline — or connect your own **Vercel Blob** token (`BLOB_READ_WRITE_TOKEN`) in **Settings → Cloud Storage** to publish and share direct links from your own store (with optional self-hostable Next.js web UI in [`packs-hub/`](packs-hub/)).

---

## Architecture

```mermaid
flowchart LR
    UI["Desktop UI<br/>(Tauri v2 + React + TypeScript)"]
    IPC["Tauri Backend<br/>(SQLite + FTS5 + Pack/Set IPC)"]
    ENG["Rust Real-Time Audio Engine<br/>(CoreAudio + Signalsmith + AU/VST3 + DSP)"]
    HW["Hardware Drivers<br/>(Kontrol F1 HID + DDJ-FLX10 / CoreMIDI)"]
    PY["Python AI Ingest Worker<br/>(MLX Demucs + RoFormer + Beat This + Whisper)"]
    HUB["Packs Hub (Optional)<br/>(Next.js + Vercel Blob)"]

    UI <--> IPC
    IPC <--> ENG
    IPC <--> HW
    HW <--> ENG
    IPC --> PY
    PY --> IPC
    IPC <--> HUB
```

---

## Repository Structure

| Directory | Description |
| :--- | :--- |
| [`app/`](app/) | Tauri v2 + React 19 + TypeScript + Tailwind CSS v4 desktop application (Performance View, Smart Library & FTS5 Lyric Browser, Prep Editor, Sample Editor & Mini-DAW, MIDI Editor, Superknob Editor, Recordings, Hardware & Audio Settings) |
| [`audio-engine/`](audio-engine/) | Rust real-time CoreAudio engine (`cpal`, `signalsmith-stretch`, `symphonia`, `rtrb`, `hound`, `flacenc`), DSP/Superknobs, AU & VST3 plugin host, built-in MIDI synths/sampler, Kontrol F1 HID & CoreMIDI drivers |
| [`ingest-worker/`](ingest-worker/) | Python 3.12 (`arm64`) offline AI ingest & loop extraction CLI/worker (`demucs-mlx`, `audio-separator`, `beat-this`, `all-in-one-infer`, `mlx-whisper`, `librosa`, SQLite + FTS5) |
| [`packs-hub/`](packs-hub/) | Optional Next.js web hub for publishing and sharing `.mupack` Sample Packs and `.muset` Sample Sets |
| [`vendor/signalsmith-stretch/`](vendor/signalsmith-stretch/) | MIT-licensed `signalsmith-stretch` Rust/C++ library patched to use macOS `Accelerate.framework` (vDSP) hardware FFTs |
| [`docs/`](docs/) | [Architecture & Build Plan](docs/architecture-and-plan.md) · [Audio & MIR Research Notes](docs/research-notes.md) |

---

## Quick Start (macOS Apple Silicon)

### Prerequisites

- **macOS on Apple Silicon** (M1 / M2 / M3 / M4) with Xcode Command Line Tools (`xcode-select --install`)
- **Rust** (stable toolchain via [rustup](https://rustup.rs))
- **Node.js 20+** and **[pnpm](https://pnpm.io)**
- **[uv](https://docs.astral.sh/uv/)** (Python package & environment manager)
- **FFmpeg** (recommended for `.m4a` / AAC support): `brew install ffmpeg`

### 1. Set Up the Python AI Ingest Worker (`arm64`)

```bash
cd ingest-worker
uv venv --python cpython-3.12-macos-aarch64 .venv
uv pip install --python .venv/bin/python -e ".[dev]"
.venv/bin/mashedup-ingest env-check
```

> **Optional AGPL-3.0 Key Detection Extra:** By default, key detection uses the built-in `librosa`/Krumhansl backend (MIT/ISC compatible). If you want Essentia's EDMA key detector for personal use, you can optionally install the `[essentia]` extra (`uv pip install --python .venv/bin/python -e ".[essentia]"`). Note that `essentia` is licensed under **AGPL-3.0-only** — see [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).

### 2. Run the Desktop App (Tauri v2)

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

> **Tip:** On first launch, open the **Library** tab and generate demo tracks or drop in your own `WAV`, `FLAC`, `MP3`, `AIFF`, or `M4A` files to test 16-lane stem mashups, Auto-Key-Sync, Beat-Lock/Bar-Lock warping, Superknobs, MIDI instruments, AU/VST3 plugins, and live WAV/FLAC recording.

### 3. Run the Test Suites

```bash
# Rust real-time audio engine, DSP, warp, Camelot, AU/VST3, Superknobs, Kontrol F1 & MIDI tests
cargo test -p mashedup-audio-engine

# Tauri backend tests
cargo test -p mashedup-app

# Python AI ingest & loop extraction tests
cd ingest-worker && .venv/bin/pytest

# Frontend TypeScript & Vite build check
cd app && pnpm build
```

### 4. Self-Host the Packs Hub (Optional)

See [`packs-hub/README.md`](packs-hub/README.md) to run or deploy your own Sample Packs & Sets Hub on Vercel or locally.

---

## Contributing

Contributions are welcome! Whether it's hardware controller mappings, DSP/Superknob modules, UI polish, ingest improvements, or bug reports, please read [`CONTRIBUTING.md`](CONTRIBUTING.md) and our [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md) before opening a PR.

For security vulnerabilities (especially related to plugin hosting, archive imports, or local credentials), please see [`SECURITY.md`](SECURITY.md).

---

## Acknowledgments & Open-Source Libraries

MashedUp stands on the shoulders of many great open-source audio, DSP, and ML projects — including [Tauri](https://tauri.app), [Signalsmith Stretch](https://github.com/Signalsmith-Audio/signalsmith-stretch), [Symphonia](https://github.com/pdeljanov/Symphonia), [cpal](https://github.com/rustaudio/cpal), [vst3-rs](https://github.com/coupler-rs/vst3-rs), [demucs-mlx](https://github.com/adefossez/demucs), [python-audio-separator](https://github.com/nomadkaraoke/python-audio-separator), [Beat This!](https://github.com/CPJKU/beat_this), [all-in-one-infer](https://github.com/mir-aidj/all-in-one), [mlx-whisper](https://github.com/ml-explore/mlx-examples), and [librosa](https://librosa.org).

See [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) for the complete list of third-party licenses, vendored copyright notices, AI model weight notes, and trademark disclaimers.

---

## License

MashedUp is released under the **[MIT License](LICENSE)**.
