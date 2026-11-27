# MashedUp

A standalone macOS (Apple Silicon) DJ performance application — an upgraded evolution of **Traktor Remix Decks** built for live multi-song stem mashups.

Drop audio files into your library and let the offline AI pipeline automatically generate:
- **Dynamic beatgrids** & musical phrase boundaries (`beat-this` + `allin1`)
- **Studio-grade 4-stem separations** (`BS-RoFormer` vocals + `HTDemucs_ft` / `SCNet XL` drums, bass, melody)
- **Harmonic key detection** (Camelot wheel) with **always-on Auto-Key-Sync**
- **8 energy-ordered loops per stem column** (minimal → peak drop), including **lyric-aligned, loopable vocal hooks & chops** (`mlx-whisper`)

Designed around **4 Remix Decks (A/B/C/D)** controlled natively via **2× NI Traktor Kontrol F1** (USB HID with full RGB pad feedback & 7-segment display) and a **Pioneer DDJ-FLX10** (4-channel mixer + multi-channel Master/Headphone Cue audio interface).

## Documentation

- [Architecture & Build Plan](docs/architecture-and-plan.md) — Complete product spec, system architecture, hardware mapping, SQLite schema, and 4-phase implementation roadmap.
- [Audio & MIR Research Notes](docs/research-notes.md) — Evaluated open-source libraries for stem separation, dynamic beatgrids, vocal alignment, real-time DSP stretching, and DJ formats (`OneLibrary`).
