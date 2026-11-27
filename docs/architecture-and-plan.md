# MashedUp — Product Spec & Architecture Plan

A standalone macOS (Apple Silicon) DJ performance application designed as a next-generation evolution of **Traktor Remix Decks**: drop audio files into your library and let an automated offline AI pipeline generate **dynamic beatgrids**, **studio-grade 4-stem splits**, **harmonic key metadata**, and **up to 8 energy-ordered loops per stem column** (including lyric-aligned vocal hooks & chops) ready for live cross-song mashups.

---

## 1. Locked-In Product Decisions

| Area | Decision |
| :--- | :--- |
| **Role** | Standalone DJ application for live mashup performance |
| **Deck Architecture** | **4 Remix Decks (A, B, C, D)** × **4 Stem Columns** (`Drums`, `Bass`, `Melody`, `Vocals`) × **8 Loop Slots per column** (ordered minimal → peak energy) + **Global Mashup Scenes** |
| **Target Platform** | **macOS Apple Silicon** first (CoreAudio + Apple MLX / MPS) |
| **Audio Routing** | Multi-channel DJ routing from v1 (**Master Out** + separate **Headphone Cue** pre-listen via DDJ-FLX10 / CoreAudio) |
| **Hardware Setup** | **2× NI Traktor Kontrol F1** (native USB HID for RGB pads, queued blink, 7-segment display; F1 #1 → Deck A/C, F1 #2 → Deck B/D) + **Pioneer DDJ-FLX10** (4-channel mixer, EQ, filters, audio interface via generic MIDI-Learn + CoreAudio) |
| **Stem Separation** | **Max-quality 2-stage pipeline**: `BS-RoFormer` (vocals/instrumental) → `HTDemucs_ft` / `SCNet XL` (drums/bass/melody from clean instrumental) |
| **Harmonic Sync** | **Always-on Auto-Key-Sync** to Master Key for Bass, Melody, and Vocals (Drums unpitched), with smart relative-key matching, formant preservation on vocals, and manual semitone override |
| **Dynamic Beatgrid Warp** | **Beat-by-beat warp lock** by default + per-loop **"Bar/Downbeat lock"** toggle (preserves natural live swing inside each bar) |
| **Prep & Manual Editing** | Built-in **Prep / Loop Editor** in v1 (nudge dynamic beatgrid, audition stems, adjust/add/pin/rename any of the 8 slots & vocal bounds) |
| **Library & Recording** | Local folder watch / drag-and-drop (`WAV`, `AIFF`, `FLAC`, `MP3`, `M4A`), **Mashup Sets / Scenes** save & recall, built-in **WAV/FLAC live set recorder** |

---

## 2. High-Level System Architecture

MashedUp separates **non-real-time AI ingest** from **hard real-time audio DSP** via a shared local **SQLite library + lossless stem cache**.

```mermaid
flowchart LR
    subgraph UI["Tauri Desktop UI (React + TypeScript + Canvas)"]
        PERF["Performance View (4 Decks + Scenes)"]
        LIB["Library & Camelot/Lyric Browser"]
        PREP["Prep & Loop Editor"]
    end

    subgraph RUST["Rust Core & Real-Time Audio Engine"]
        CTRL["Session Controller & Quantizer"]
        AUDIO["CoreAudio Callback (cpal · 16 Voices)"]
        STRETCH["Signalsmith Stretch (Warp + Key-Sync)"]
        REC["Master WAV/FLAC Recorder"]
        HID["Kontrol F1 Native USB HID (x2)"]
        MIDI["Generic MIDI-Learn (DDJ-FLX10)"]
    end

    subgraph PY["Python AI Ingest Sidecar (Apple Silicon MPS/MLX)"]
        GRID["beat-this + allin1 (Dynamic Grid + Phrases)"]
        STEM["audio-separator (BS-RoFormer + HTDemucs_ft)"]
        KEY["Essentia / Chroma (Camelot Key)"]
        VOC["mlx-whisper / whispermlx (Word Timestamps)"]
        LOOP["Smart Build-Up & Vocal Loop Extractor"]
    end

    subgraph DATA["Local Storage"]
        DB["SQLite Library (tracks, beatgrids, loops, scenes)"]
        CACHE["Stem Cache (FLAC/WAV per track)"]
    end

    UI <--> CTRL
    HID <--> CTRL
    MIDI <--> CTRL
    CTRL <--> DB
    CTRL -->|"Lock-free ringbuf"| AUDIO
    AUDIO <--> STRETCH
    AUDIO --> REC
    CACHE -->|"Pre-loaded RAM buffers"| AUDIO
    CTRL -->|"Background jobs"| PY
    PY --> DB
    PY --> CACHE
```

### Core Tech Stack
* **Desktop App Shell & UI:** **Tauri v2** + **React / TypeScript** + **HTML5 Canvas** (60fps waveforms, beatgrids, energy meters, low-latency pad feedback).
* **Real-Time Audio & Hardware Engine (Rust):**
  * `cpal` (CoreAudio backend, explicit channel routing for DDJ-FLX10 Master + Cue outputs)
  * `signalsmith-stretch` (MIT-licensed real-time time-stretch & pitch-shift — low CPU for up to 16 active stereo stem voices, with formant preservation support)
  * `symphonia` (fast audio decoding to f32 PCM)
  * `rtrb` (lock-free SPSC ring buffers — zero allocations or locks on the CoreAudio callback thread)
  * `hidapi` (native USB HID driver for 2× Traktor Kontrol F1 distinguished by USB serial number)
  * `midir` (generic MIDI-Learn engine for Pioneer DDJ-FLX10 & any future controller)
  * `hound` / `flacenc` (streaming lock-free live set recording)
* **Offline AI Analysis Sidecar (Python 3.11+):**
  * `audio-separator` (`BS-RoFormer` + `HTDemucs_ft` / `SCNet XL` on Apple Silicon MPS)
  * `beat-this` (CPJKU dynamic beat & downbeat tracker)
  * `allin1` (musical phrase / section segmentation: intro, verse, chorus, drop, break, outro)
  * `mlx-whisper` / `whispermlx` (native Apple Silicon word-level lyric alignment on the isolated vocal stem)
  * `librosa` + `essentia` / Krumhansl-Schmuckler chroma (key & Camelot detection on Bass + Melody stems)
  * `numpy` / `scipy` / `scikit-learn` (build-up change detection, clustering, deduplication, loopability scoring)

---

## 3. Offline AI Ingest & Smart Auto-Loop Extraction

Every track dropped into the library runs through an asynchronous background queue (so you can keep DJing while new tracks analyze).

```mermaid
flowchart TD
    IN["Raw Audio File (WAV/FLAC/MP3/AIFF/M4A)"] --> S1["1. Two-Stage Stem Separation (BS-RoFormer -> HTDemucs_ft)"]
    S1 --> D["drums.flac"]
    S1 --> B["bass.flac"]
    S1 --> M["melody.flac"]
    S1 --> V["vocals.flac"]

    IN --> S2["2. Dynamic Beatgrid & Phrases (beat-this + allin1)"]
    D -->|"Transient refinement"| S2
    S2 --> G["beat_times[] + downbeats[] + sections[]"]

    B --> S3["3. Key Detection (Harmonic Chroma -> Camelot)"]
    M --> S3

    V --> S4["4. Vocal Word Alignment (mlx-whisper / whispermlx)"]

    D & B & M & G --> S5["5A. Instrumental Loop Extractor (8 Energy-Ordered Loops/Stem)"]
    V & G & S4 --> S5V["5B. Vocal Hook & Chop Extractor (8 Loopable Vocal Slots)"]

    S5 & S5V & S3 --> DB["Write Metadata to SQLite (Non-Destructive Loop Pointers)"]
```

### 3A. Instrumental Loop Extraction (`Drums`, `Bass`, `Melody`)
Tracks typically introduce new instruments every **8 or 16 bars** during build-ups. To capture those exact progressions automatically:
1. **Phrase-Aligned Candidate Grid:** Anchor candidate windows (`4`, `8`, and `16` bars) to downbeats aligned with `allin1` phrase boundaries (and every 8-bar subdivision inside long sections).
2. **Silence Rejection:** Discard blocks whose RMS energy is below `-40 dBFS` (e.g., drums silent during a breakdown).
3. **Per-Block Descriptors:**
   * **Drums:** RMS energy, onset density (hits/beat), high-frequency ratio (kick-only vs. +hi-hats/rides/claps), MFCC mean/variance.
   * **Bass & Melody:** RMS energy, beat-synchronous CQT Chroma (captures chord/riff identity), spectral centroid/bandwidth (pad vs. full bright lead).
4. **Build-Up & Variation Detection:** Compare adjacent 8/16-bar windows. When cosine distance in timbre/chroma or onset density crosses a novelty threshold, mark a **distinct musical stage** (e.g., *Kick Only* → *+ Hats* → *Full Drop*).
5. **Deduplication & Seam Scoring:**
   * Cluster near-duplicate loops (cosine similarity > 0.92) and keep the cleanest representative (highest loop-seam continuity between final beat and beat 1).
   * Select up to **8 distinct loops per stem** and sort them **Slot 1 → Slot 8 by composite Energy Score** (minimal/sparse at top → peak drop at bottom).
   * Auto-label each slot cleanly (e.g. `Minimal · 8b`, `Build +Hats · 8b`, `Full Drop · 16b`, `Break · 8b`).

### 3B. Catchy Vocal Loop Extraction (`Vocals`)
Vocals cannot be blindly sliced on bar lines without chopping syllables in half. Using the clean `BS-RoFormer` vocal stem + `mlx-whisper` word timestamps:
1. **Word-Gap Boundary Constraint:** Only allow loop start/end boundaries that fall in a **gap between words** (or low-energy breath pause), never mid-word.
2. **Pickup-Beat (Anacrusis) Support:** If a catchy vocal line starts up to `0.5–1.0` beat *before* Bar 1, store a `pickup_ms` lead-in offset so the vocal triggers naturally ahead of the downbeat (or cleanly trims to silence on loop wrap).
3. **Catchiness & Loopability Scoring:** Rank candidate **1-, 2-, 4-, and 8-bar** vocal windows by:
   * **Repetition score:** Does this lyric/melodic phrase repeat multiple times in the song? (Hooks, choruses, chants, and ad-libs score highest!)
   * **Vocal density & breathing room:** Prefer phrases that leave a clean tail/rest before wrapping back to beat 1 rather than dense continuous storytelling verses.
   * **Section weight:** Boost loops inside `allin1` `chorus` / `hook` / `drop` sections.
4. **Auto-Labeling & Search:** Name each vocal slot with its actual lyric snippet (e.g., `"Feel the sun" · 2b`, `"Don't stop now" · 4b`, `Chorus: "All night..." · 8b`) and index lyrics in SQLite FTS5 for instant vocal-hook search during a set!

---

## 4. Real-Time Mashup Engine (Warp, Auto-Key-Sync & Audio Routing)

### Dynamic Beatgrid Warping
* Loops are stored **non-destructively** as beat indices (`start_beat_idx`, `end_beat_idx`) into the track's `beat_times[]` array.
* **Beat-Lock Mode (Default):** Between beat `k` and `k+1`, the engine computes the instantaneous local BPM `60 / (beat_times[k+1] - beat_times[k])` and sets the `Signalsmith Stretch` time ratio to lock every single beat directly to the **Master Clock** (even on drifting live drums).
* **Bar-Lock Mode (Optional per loop):** Computes one constant stretch ratio per 4-beat bar (`downbeat[m]` → `downbeat[m+1]`), locking Bar 1 dead-tight while preserving natural drummer swing/push-pull inside the bar.
* **Click-Free Wrap:** Apply a `6ms` equal-power crossfade across the loop wrap boundary.

### Always-On Auto-Key-Sync (Smart Harmonic Logic)
* **Drums:** Always `0 st` (time-stretch only, never pitch-shifted).
* **Bass / Melody / Vocals:** Automatically pitch-shifted to match the **Master Key** using circular shortest-path semitone distance, with **relative major/minor awareness** (e.g., `8A` A minor ↔ `8B` C major requires `0 st` shift!).
* **Vocal Formant Preservation:** Enabled automatically on `Vocals` columns so pitch shifts don't create chipmunk/monster artifacts.
* **Distance Indicator & Override:** If a loaded loop requires `> ±3 semitones` shift, highlight its key pill in amber so you notice immediately; per-slot semitone override (`-12..+12`) and octave jump (`±12`) remain one click away.
* **Library Smart Filter:** Browser automatically highlights loops within `0` to `±2 st` of the current Master Key.

### Multi-Channel Audio Routing (DDJ-FLX10 / CoreAudio)
* Configurable stereo output buses in Settings:
  * **Master Bus** → e.g. DDJ-FLX10 Ch 1–2 (Main Out)
  * **Headphone Cue Bus** → e.g. DDJ-FLX10 Ch 3–4 (Cue Out) with Cue/Master mix knob + Split Cue toggle
* **Pre-Listen Anything:** Hold Cue on any deck, stem column, or library loop to audition it beat-synced & key-matched in your headphones before bringing it into the Master mix!

---

## 5. Hardware Mapping (`2× Kontrol F1` + `Pioneer DDJ-FLX10`)

| Hardware Unit | Role | Exact Control Mapping |
| :--- | :--- | :--- |
| **Kontrol F1 #1** *(Native USB HID)* | **Deck A** *(toggle to **Deck C** via Shift/Deck btn)* | • **4×4 RGB Pads:** 4 stem columns × 4 visible slots (Bank 1 = Energy Slots 1–4; Bank 2 = Energy Slots 5–8 via Browse Encoder / Page)<br>• **Pad LEDs:** Stem color (Blue Drums, Teal Bass, Amber Melody, Purple Vocals); dim = loaded, bright = playing, blinking = queued for next quantized beat/bar<br>• **4 Vertical Faders:** Stem column volume (Drums / Bass / Melody / Vocals)<br>• **4 Rotary Knobs:** Per-column Bipolar HP/LP Filter<br>• **4 Stop/Mute Buttons:** Instant column Mute / Punch-in<br>• **7-Segment Display:** Active deck (`A.` / `C.`) + Bank (`1` / `2`)<br>• **Quant / Sync / Capture:** Quantize toggle, Deck Key/Beat sync, quick Scene capture |
| **Kontrol F1 #2** *(Native USB HID)* | **Deck B** *(toggle to **Deck D**)* | Identical 1:1 mapping for Deck B / D |
| **Pioneer DDJ-FLX10** *(CoreAudio + MIDI-Learn)* | **4-Channel Master Mixer & Audio Interface** | • **Channels 1–4 Faders + 3-Band EQ + Trim + Color FX:** Master channel strip for Decks A, B, C, D<br>• **Headphone Cue Buttons (Ch 1–4):** Route each Remix Deck to Headphone Cue bus<br>• **Master Tempo / Crossfader / Beat FX:** Global Master BPM, crossfader assign, master FX<br>• **Performance Pads (optional MIDI map):** Trigger **Global Mashup Scenes 1–8** across all 4 decks simultaneously! |

---

## 6. SQLite Data Model (Non-Destructive)

```sql
CREATE TABLE tracks (
    id TEXT PRIMARY KEY,
    file_path TEXT NOT NULL UNIQUE,
    title TEXT,
    artist TEXT,
    duration_sec REAL,
    avg_bpm REAL,
    musical_key TEXT,         -- e.g. 'A minor'
    camelot_key TEXT,         -- e.g. '8A'
    is_variable_bpm INTEGER,  -- 1 if dynamic tempo variance detected
    stems_dir TEXT,           -- path to cached drums/bass/melody/vocals.flac
    analysis_status TEXT,     -- pending | processing | ready | error
    created_at TEXT
);

CREATE TABLE beatgrids (
    track_id TEXT PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
    beat_times_json TEXT NOT NULL,       -- [0.412, 0.896, ...] exact timestamps (sec)
    downbeat_indices_json TEXT NOT NULL, -- [0, 4, 8, ...] indices into beat_times
    sections_json TEXT                   -- [{label, start_beat, end_beat}, ...]
);

CREATE TABLE loops (
    id TEXT PRIMARY KEY,
    track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    stem_type TEXT NOT NULL,             -- drums | bass | melody | vocals
    slot_order INTEGER NOT NULL,         -- 0..7 (ordered minimal -> peak energy)
    label TEXT NOT NULL,                 -- e.g. 'Build +Hats' or '"Feel the sun"'
    lyrics_text TEXT,                    -- populated for vocals (indexed in FTS5)
    start_beat INTEGER NOT NULL,         -- index into beatgrids.beat_times
    end_beat INTEGER NOT NULL,
    bar_count INTEGER NOT NULL,          -- 1, 2, 4, 8, 16
    pickup_ms REAL DEFAULT 0.0,          -- vocal anacrusis lead-in
    energy_score REAL NOT NULL,          -- 0.0..1.0
    seam_score REAL NOT NULL,            -- 0.0..1.0 loop boundary smoothness
    warp_mode TEXT DEFAULT 'beat_lock',  -- beat_lock | bar_lock
    is_pinned INTEGER DEFAULT 0,         -- user-edited/locked from re-analysis
    is_hidden INTEGER DEFAULT 0
);

CREATE TABLE mashup_sets (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    master_bpm REAL,
    master_camelot TEXT,
    decks_state_json TEXT NOT NULL,      -- loaded loops in Deck A/B/C/D slots
    scenes_json TEXT NOT NULL,           -- [{name, active_slots_per_deck}, ...]
    updated_at TEXT
);
```

---

## 7. Phased Implementation Roadmap

### Phase 1 — Python AI Ingest & Auto-Loop CLI Prototype (Validate Quality First!)
* Build the standalone Python analysis package (`ingest-worker/`) on Apple Silicon:
  * 2-stage separation (`audio-separator`: `BS-RoFormer` + `HTDemucs_ft`).
  * Dynamic beatgrid + structure (`beat-this` + `allin1`) + Camelot key detection.
  * Vocal word alignment (`mlx-whisper`) + smart vocal hook/chop extractor.
  * Energy-ordered 8-slot instrumental build-up extractor (Drums, Bass, Melody).
  * Write results to SQLite + generate an HTML/audio audition report so you can listen to the extracted loops on 3–5 real tracks and tune thresholds before building the desktop UI.

### Phase 2 — Rust Real-Time Audio Engine & CoreAudio Multi-Channel Routing
* Build the Tauri v2 + Rust core (`audio-engine/`):
  * Lock-free 4-deck × 4-column (16-voice) loop player with `cpal` (Master + Headphone Cue buses).
  * Dynamic beatgrid warper (`beat_lock` + `bar_lock`) backed by `signalsmith-stretch`.
  * Always-on Auto-Key-Sync + formant-preserving vocal pitch shift + per-column bipolar filter/volume/mute + 3-band deck EQ.
  * Quantized clip launching (1 beat / 1 bar / 4 bars / phrase) + Master WAV/FLAC recorder.

### Phase 3 — Performance UI, Library Browser & Built-in Prep/Loop Editor
* **Performance View:** 4 Remix Decks (compact/expanded toggle), color-coded 4×8 energy pads, live playhead/loop progress rings, Master BPM/Key header, **Global Mashup Scenes** bar, and one-click Mashup Set save/load.
* **Smart Library Browser:** Drag-and-drop folder ingest queue, filter by **Stem Type + Compatible Camelot Key + BPM + Energy + Lyric Search**, drag any single loop from any song directly into any deck slot.
* **Prep / Loop Editor:** Full waveform + 4-stem audition view, nudge/edit dynamic beatgrid anchors, drag loop start/end bars, adjust vocal pickup offset, pin/rename/reorder the 8 slots.

### Phase 4 — Hardware Integration (`2× Kontrol F1` HID + `DDJ-FLX10` MIDI)
* Native Rust `hidapi` driver for both Traktor Kontrol F1 units (auto-detect & remember Deck A/C vs B/D by serial number, full RGB pad colors, queued blink, 7-segment display, faders/filters/mutes).
* Generic MIDI-Learn mapper + bundled preset for **Pioneer DDJ-FLX10** (4-channel mixer, EQ, Cue buttons, Master tempo, Scene pads).
