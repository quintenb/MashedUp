# Audio & MIR Research Notes

Summary of open-source libraries, models, and DJ standards evaluated for **MashedUp**.

---

## 1. Stem Separation (Offline, Studio Quality)

| Library / Model | Role | Notes |
| :--- | :--- | :--- |
| **`audio-separator`** (`nomadkaraoke/python-audio-separator`) | Unified Python API + CLI wrapper | Runs BS-RoFormer, Mel-Band RoFormer, SCNet, MDX-Net, and Demucs with auto-download and Apple Silicon (MPS) acceleration. |
| **BS-RoFormer / Mel-Band RoFormer** | Stage 1: Vocals vs. Instrumental | SOTA vocal isolation (`mel_band_roformer_kim_ft2_bleedless_unwa.ckpt` for zero bleed; `bs_roformer_vocals_resurrection_unwa.ckpt` also available). |
| **Apollo (Lew's Vocal Enhancer)** | Stage 1.5: Neural Vocal Restoration | Band-sequence GAN (`apollo_lew_vocal.ckpt`, 63 MB, native MPS) run on the bleed-free vocal stem to reconstruct 10–20 kHz air & clarity while preserving stereo width and unity gain. |
| **BS-RoFormer-SW / HTDemucs (`htdemucs_ft`)** | Stage 2: Drums / Bass / Melody | Running `BS-Roformer-SW.ckpt` on the clean Stage-1 instrumental eliminates vocal bleed in drums/synths. |
| **SCNet XL** | Alternative Stage 2 for drums/bass | Strong transient & low-end preservation; competitive with RoFormer on percussion and basslines. |
| **`stemgen`** | `.stem.mp4` packaging | Optional reference if ever exporting Native Instruments multi-track `.stem.mp4` containers. |

---

## 2. Dynamic Beatgrids & Song Structure

| Library | Role | Notes |
| :--- | :--- | :--- |
| **`beat-this`** (`CPJKU/beat_this`) | Dynamic beat & downbeat tracking | Deep-learning tracker without rigid constant-BPM DBN assumptions; excels on live drums, disco, funk, and tempo shifts. |
| **`allin1`** | Song structure & phrase boundaries | Jointly predicts BPM, beats, downbeats, and structural segments (`intro`, `verse`, `chorus`, `break`, `outro`) using demixing internally. |
| **`librosa`** | Feature extraction & novelty curves | Beat-synchronous CQT chroma, MFCCs, onset strength, RMS energy, and self-similarity/novelty curves for build-up detection. |

---

## 3. Vocal Lyrics & Word-Level Alignment (Apple Silicon)

| Library | Role | Notes |
| :--- | :--- | :--- |
| **`mlx-whisper`** | Fast Apple Silicon transcription + word timestamps | Native MLX GPU acceleration on M1–M4 Macs (`word_timestamps=True`). |
| **`whispermlx`** | Forced wav2vec2 alignment on Apple Silicon | Apple Silicon port of WhisperX; tighter frame-level word boundaries on sung/melodic vocals. |

---

## 4. Harmonic Key Detection & Camelot Mapping

| Library | Role | Notes |
| :--- | :--- | :--- |
| **`essentia`** | `KeyExtractor` (HPCP) | High-accuracy musical key estimation; run on isolated `bass + melody` stems for best results. |
| **`librosa` Chroma** | Krumhansl-Schmuckler / Temperley correlation | Lightweight fallback using CQT chroma on harmonic stems, mapped to Camelot (`1A`–`12B`). |

---

## 5. Real-Time Time-Stretching & Pitch-Shifting

| Library | Language / License | Notes |
| :--- | :--- | :--- |
| **`Signalsmith Stretch`** | C++11 header-only + Rust crate `signalsmith-stretch` (**MIT**) | Modern spectral stretcher, low CPU overhead for 16 concurrent stem voices, explicit latency reporting, supports formant preservation. **Chosen for MashedUp.** |
| **`Rubber Band Library`** | C++ (**GPL** / commercial) | `OptionProcessRealTime` mode with strong transient preservation; heavier CPU and GPL licensing constraints. |

---

## 6. DJ Ecosystem Standards (Reference / Future Export)

* **OneLibrary** (AlphaTheta / Algoriddim djay Pro / Native Instruments): Unified USB library database standard (`PIONEER/rekordbox/exportLibrary.db` — SQLCipher-encrypted SQLite + `ANLZ` beatgrid/waveform files). Supported natively by CDJ-3000X, XDJ-AZ, OPUS-QUAD, OMNIS-DUO, djay Pro, rekordbox, and Traktor.
* Open-source Python/Rust tooling if we ever add OneLibrary import/export later:
  * `pyrekordbox` (`OneLibrary` + XML `<TEMPO>` support)
  * `rbox` (Rust + Python/JS bindings for `exportLibrary.db`)
  * `serato-tools` (`Serato BeatGrid` ID3 GEOB tags)
