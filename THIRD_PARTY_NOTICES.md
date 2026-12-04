# Third-Party Notices & Attributions

MashedUp is licensed under the [MIT License](LICENSE). It builds upon the following open-source libraries, vendored components, AI models, and ecosystem tools. We are deeply grateful to their authors and maintainers.

---

## 1. Vendored Source Code

The following third-party code is included directly in [`vendor/`](vendor/) with local modifications (Apple Silicon `Accelerate.framework` / vDSP hardware FFT integration):

### `vendor/signalsmith-stretch`
- **Rust wrapper (`signalsmith-stretch-rs`)** — MIT License
  - Copyright (c) 2024 Colin Marc (<https://github.com/colinmarc/signalsmith-stretch-rs>)
  - License text: [`vendor/signalsmith-stretch/LICENSE.md`](vendor/signalsmith-stretch/LICENSE.md)
- **Signalsmith Stretch C++ DSP library** — MIT License
  - Copyright (c) 2022 Geraint Luff / Signalsmith Audio Ltd. (<https://github.com/Signalsmith-Audio/signalsmith-stretch>)
  - License text: [`vendor/signalsmith-stretch/signalsmith-stretch/LICENSE.txt`](vendor/signalsmith-stretch/signalsmith-stretch/LICENSE.txt)
- **Signalsmith Linear C++ FFT library** — MIT License
  - Copyright (c) 2025 Signalsmith Audio (<https://github.com/Signalsmith-Audio/linear>)
  - License text: [`vendor/signalsmith-stretch/signalsmith-linear/LICENSE.txt`](vendor/signalsmith-stretch/signalsmith-linear/LICENSE.txt)

---

## 2. Rust Crates (`audio-engine` & `app/src-tauri`)

| Crate | License | Purpose | Repository |
| :--- | :--- | :--- | :--- |
| `tauri` / `tauri-build` / `tauri-plugin-dialog` | MIT OR Apache-2.0 | Native macOS desktop shell & IPC bridge | <https://github.com/tauri-apps/tauri> |
| `cpal` | Apache-2.0 | Low-latency CoreAudio I/O streams | <https://github.com/rustaudio/cpal> |
| `symphonia` (`symphonia-*`) | **MPL-2.0** | Pure-Rust audio decoding (WAV, FLAC, MP3, AAC/M4A, AIFF, OGG) | <https://github.com/pdeljanov/Symphonia> |
| `signalsmith-stretch` | MIT | Real-time polyphonic time-stretching & formant-preserving pitch-shifting | <https://github.com/colinmarc/signalsmith-stretch-rs> |
| `vst3` | MIT OR Apache-2.0 | VST3 COM plugin hosting bindings | <https://github.com/coupler-rs/vst3-rs> |
| `rtrb` | MIT OR Apache-2.0 | Lock-free SPSC ring buffers for real-time audio safety | <https://github.com/mgeier/rtrb> |
| `flacenc` | Apache-2.0 | Live lossless FLAC set recording | <https://github.com/yotarok/flacenc-rs> |
| `hound` | Apache-2.0 | Live WAV recording & sample clip baking | <https://github.com/ruuda/hound> |
| `hidapi` | MIT | USB HID driver for NI Traktor Kontrol F1 | <https://github.com/ruabmbua/hidapi-rs> |
| `midir` | MIT | CoreMIDI I/O for Pioneer DDJ-FLX10 & MIDI-Learn | <https://github.com/Boddlnagg/midir> |
| `rusqlite` (bundled SQLite) | MIT (SQLite: Public Domain) | Embedded library, FTS5 lyrics & set database | <https://github.com/rusqlite/rusqlite> |
| `reqwest` | MIT OR Apache-2.0 | HTTP client for Packs Hub & cloud APIs | <https://github.com/seanmonstar/reqwest> |
| `serde` / `serde_json` | MIT OR Apache-2.0 | Serialization | <https://github.com/serde-rs/serde> |
| `zip` | MIT | `.mupack` / `.muset` archive packaging | <https://github.com/zip-rs/zip2> |
| `anyhow`, `base64`, `cc`, `chrono`, `url`, `uuid` | MIT OR Apache-2.0 | Core utilities | crates.io |

> **MPL-2.0 Notice:** `symphonia` (and a small number of transitive Tauri/HTML crates such as `cssparser`, `selectors`, `dtoa-short`, and `option-ext`) are licensed under the Mozilla Public License 2.0. MashedUp uses these crates unmodified from crates.io; their source code is publicly available at their respective upstream repositories.

---

## 3. Frontend & Packs Hub Packages (`app` & `packs-hub`)

| Package | License | Purpose | Repository |
| :--- | :--- | :--- | :--- |
| `react` / `react-dom` | MIT | UI rendering | <https://github.com/facebook/react> |
| `vite` / `@vitejs/plugin-react` | MIT | Frontend dev server & bundler | <https://github.com/vitejs/vite> |
| `tailwindcss` / `@tailwindcss/vite` / `@tailwindcss/postcss` | MIT | Utility-first styling | <https://github.com/tailwindlabs/tailwindcss> |
| `next` (`packs-hub`) | MIT | Sample Packs & Sets Hub web app | <https://github.com/vercel/next.js> |
| `@vercel/blob` (`packs-hub`) | Apache-2.0 | Pack & Set archive storage | <https://github.com/vercel/storage> |
| `@base-ui/react` | MIT | Accessible UI primitives | <https://github.com/mui/base-ui> |
| `@ui-sdk/core` / `@ui-sdk/react` | Apache-2.0 | Audio UI components | <https://github.com/vercel-labs/ui> |
| `lucide-react` | ISC | Iconography | <https://github.com/lucide-icons/lucide> |
| `sonner` | MIT | Toast notifications | <https://github.com/emilkowalski/sonner> |
| `class-variance-authority` | Apache-2.0 | Component variant styling | <https://github.com/joe-bell/cva> |
| `clsx`, `tailwind-merge`, `cn`, `next-themes`, `tw-animate-css` | MIT | Styling & theming utilities | npmjs.com |
| `typescript` | Apache-2.0 | Static typing | <https://github.com/microsoft/TypeScript> |

---

## 4. Python AI Ingest Worker Packages (`ingest-worker`)

| Package | License | Purpose |
| :--- | :--- | :--- |
| `audio-separator` | MIT | Mel-Band RoFormer & BS-RoFormer-SW stem separation |
| `demucs-mlx` | MIT | Apple Silicon MLX native HTDemucs / HTDemucs-FT stem separation |
| `beat-this` | MIT | Neural beat & downbeat tracking |
| `all-in-one-infer` | MIT | Musical phrase & structure segmentation |
| `mlx-whisper` | MIT | Apple Silicon MLX word-level vocal transcription |
| `librosa` | ISC | Audio MIR analysis, harmonic/percussive & key detection fallback |
| `soundfile` | BSD-3-Clause | Audio I/O (dynamically loads `libsndfile`, **LGPL-2.1-or-later**) |
| `tinytag` | MIT | Audio metadata (title, artist, duration, sample rate) |
| `audioread` | MIT | Fallback audio decoding |
| `pyloudnorm` | MIT | ITU-R BS.1770-4 LUFS loudness measurement |
| `numpy`, `scipy`, `scikit-learn` | BSD-3-Clause | Numerical & DSP foundations |
| `requests` | Apache-2.0 | HTTP client for LRCLIB & optional cloud backends |
| `typer`, `rich` | MIT | CLI & terminal output |

Transitive Python dependencies with weak copyleft licenses include `soxr` (**LGPL-2.1-or-later**, via `librosa`), `certifi` (**MPL-2.0**), and `tqdm` (**MPL-2.0 AND MIT**).

### Optional Extras (Not Installed by Default)

- **`essentia` (`AGPL-3.0-only`)** — Available as an opt-in extra (`pip install -e ".[essentia]"` / `uv pip install -e ".[essentia]"`) to enable Essentia EDMA key detection. MashedUp does **not** require or bundle Essentia; when omitted, key detection automatically uses the built-in `librosa`/Krumhansl backend. If you choose to install or redistribute a build that bundles Essentia, you are responsible for complying with the [GNU AGPLv3](https://www.gnu.org/licenses/agpl-3.0.html).
- **`allin1` (`MIT`)** — Optional legacy extra (`[allin1]`) superseded by `all-in-one-infer`.

---

## 5. Pre-Trained AI Model Weights

MashedUp does **not** redistribute AI model weights in this repository. Model checkpoints are downloaded on-demand into your local cache when you run the ingest pipeline. Each model's weights remain subject to their upstream authors' licenses:

- **HTDemucs / HTDemucs-FT** — Meta Research Demucs (MIT License)
- **Mel-Band RoFormer & BS-RoFormer-SW** — Community checkpoints downloaded via `python-audio-separator`
- **Beat This! (`final0`)** — CPJKU (<https://github.com/CPJKU/beat_this>; code is MIT — review upstream model checkpoint terms for commercial use)
- **All-In-One (`harmonix-all`)** — Taejun Kim / `all-in-one-infer` (review upstream model checkpoint terms)
- **Whisper / MLX Whisper** — OpenAI Whisper (MIT License)

---

## 6. External Tools & Optional Integrations

- **FFmpeg** — Invoked optionally as an external system subprocess (e.g., via Homebrew) to transcode container formats such as `.m4a`/AAC that `libsndfile` cannot open directly. FFmpeg is not linked into or bundled with MashedUp.
- **LRCLIB** (<https://lrclib.net>) — Optional best-effort public API lookup for time-synced lyrics.
- **Optional Cloud Backends (Bring Your Own Key)** — Users may optionally configure their own API keys for OpenRouter, LALAL.AI, or Music.ai in Settings. None are required to use MashedUp offline.

---

## 7. Trademarks & Affiliation

All product names, hardware names, logos, and brands are property of their respective owners and are used strictly for compatibility and identification purposes. MashedUp is an independent open-source project and is **not** affiliated with, endorsed by, or sponsored by any of the following companies:

- **Apple**, **macOS**, **Apple Silicon**, **CoreAudio**, and **Audio Unit** are trademarks of Apple Inc.
- **VST** is a trademark of Steinberg Media Technologies GmbH, registered in Europe and other countries.
- **Native Instruments**, **Traktor**, and **Kontrol F1** are trademarks of Native Instruments GmbH.
- **Pioneer DJ**, **AlphaTheta**, and **DDJ-FLX10** are trademarks of AlphaTheta Corporation.
- **Algoriddim** and **djay Pro** are trademarks of Algoriddim GmbH.
