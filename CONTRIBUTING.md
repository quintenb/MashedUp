# Contributing to MashedUp

Thank you for your interest in contributing to **MashedUp**! Whether you are fixing a bug, adding support for a new MIDI/HID controller, designing a new Superknob DSP module, or improving documentation, we appreciate your help.

---

## Development Setup (macOS Apple Silicon)

1. **Fork and clone** the repository:
   ```bash
   git clone https://github.com/<your-username>/MashedUp.git
   cd MashedUp
   ```
2. **Install prerequisites**:
   - macOS on Apple Silicon (M1+) & Xcode Command Line Tools (`xcode-select --install`)
   - Rust stable (`rustup`)
   - Node.js 20+ & `pnpm`
   - `uv` (Python environment manager)
   - `ffmpeg` (`brew install ffmpeg`, optional for `.m4a`/AAC)
3. **Set up the Python AI ingest worker**:
   ```bash
   cd ingest-worker
   uv venv --python cpython-3.12-macos-aarch64 .venv
   uv pip install --python .venv/bin/python -e ".[dev]"
   ```
4. **Run the Tauri desktop app**:
   ```bash
   cd app
   pnpm install
   pnpm tauri dev
   ```

---

## Codebase Guidelines

### Real-Time Audio Safety (`audio-engine/`)
The CoreAudio render callback must remain **strictly real-time safe**:
- **Never allocate or free heap memory** on the audio thread (`Vec::push`, `String`, `Box`, dropping `Arc` whose last strong ref is on the audio thread). Transfer ownership via lock-free `rtrb` ring buffers and route replaced objects back to the control thread via `DeferredDrop`.
- **Never acquire blocking mutexes, perform file/network I/O, or log** inside the render callback.
- Keep DSP math denormal-safe and lock-free.

### Dependencies & Licensing
MashedUp is licensed under the **MIT License**.
- Prefer MIT, Apache-2.0, BSD, or ISC dependencies for core components.
- **Do not add GPL or AGPL packages as required dependencies.** Weak copyleft (MPL-2.0 / LGPL-2.1) dependencies require discussion and an update to [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
- Never commit copyrighted audio files, trained model weights (`.ckpt`, `.safetensors`, `.onnx`), local SQLite databases, or API keys.

### Frontend (`app/` & `packs-hub/`)
- Keep TypeScript strict and warning-free (`pnpm build` in `app/`, `pnpm typecheck` in `packs-hub/`).
- Avoid blocking UI renders on high-frequency audio telemetry (meters and playheads use canvas / rAF pipelines).

---

## Running Checks Before Opening a PR

```bash
# Rust engine & Tauri backend tests
cargo test --workspace

# Python ingest worker tests
cd ingest-worker && .venv/bin/pytest

# Frontend TypeScript & Vite build
cd app && pnpm build

# Packs Hub TypeScript check (if modified)
cd packs-hub && pnpm typecheck
```

---

## Pull Request Process

1. Create a feature branch from `main` (e.g. `feat/controller-mapping` or `fix/warp-seam`).
2. Keep PRs focused and well-scoped. For large architectural changes, open an Issue first to align on the design.
3. Fill out the Pull Request template, including how you tested your changes.
4. By submitting a contribution, you agree that your work will be licensed under the repository's [MIT License](LICENSE).
