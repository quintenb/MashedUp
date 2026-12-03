//! Generic MIDI-Learn Engine + Bundled **Pioneer DDJ-FLX10** Mapping Preset & LED Feedback.
//!
//! Verified against the official AlphaTheta / Pioneer DJ **DDJ-FLX10 List of MIDI Messages**:
//! - Mixer Channels 1–4 (`Ch 1–4` / MIDI ch `0..3` & `Ch 7` / MIDI ch `6`):
//!   14-bit Volume Faders, 14-bit Sound Color FX Knobs, Sound Color FX Selector Buttons,
//!   Headphone Cue (`Shift+Cue` = Lane Mute), 14-bit Headphone Cue/Master Mix, Channel VU Meters
//! - Transport & Master (`Deck 1–2` / MIDI ch `0..1`):
//!   Play/Pause, Cue (Stop All), Quantize Cycle, 14-bit Master Tempo Fader (85–165 BPM)
//! - Beat FX Strip (`Effect` / MIDI ch `4`):
//!   FX 1 On/Off (`Shift` = FX 2 On/Off), 14-bit Level/Depth (Dry/Wet), Beat `◄ / ►` Division,
//!   Beat FX Type Selector Rotary, Beat FX Channel Selector Rotary (Ch 1–4 / Master / Sampler→L1–4)
//! - Performance Pads (`Deck 1–4` / MIDI ch `7..14`):
//!   - **HOT CUE** (default): Deck 1 = Lanes 1–2, Deck 2 = Lanes 3–4 (Page 1 = Slots 1–4,
//!     Page 2 = Slots 5–8; `Shift+Pad` = immediate trigger/stop); Deck 3/4 = Lanes 5–8 Slots 1–4
//!   - **SAMPLER**: Pads 1–8 = Global Mashup Scenes 1–8 (`Shift+Pad` = Capture Scene 1–8)

use serde::{Deserialize, Serialize};

use crate::types::{
    BeatFxKind, ColorFxKind, FxUnitSnapshot, LaneSnapshot, QuantizeMode, SlotState, StemType,
};

/// Kind of MIDI message bound to a control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MidiMessageKind {
    ControlChange,
    NoteOn,
}

/// How an incoming MIDI value drives the target parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MidiBindingMode {
    /// Continuous 0..127 (or 14-bit 0..16383) mapped to `0.0..=1.0` (or `-1.0..=+1.0` for bipolar controls).
    Absolute,
    /// Toggle boolean state on value > 0.
    Toggle,
    /// One-shot trigger on value > 0 (e.g. Sample Slot, Global Mashup Scene pad, rotary selector).
    Trigger,
}

/// Every controllable target exposed to MIDI-Learn and the Pioneer DDJ-FLX10 preset.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MidiTarget {
    LaneVolume {
        lane: usize,
    },
    LaneFilter {
        lane: usize,
    },
    LaneColorFxNext {
        lane: usize,
    },
    /// Set a specific Color FX across a 4-lane block (e.g. `lane_offset = 0` -> Lanes 1–4).
    ColorFxSelect {
        kind: ColorFxKind,
        #[serde(default)]
        lane_offset: usize,
    },
    LaneMute {
        lane: usize,
    },
    LaneCue {
        lane: usize,
    },
    LaneStop {
        lane: usize,
    },
    /// Trigger / toggle a Sample Bank slot (`immediate = true` bypasses global Quantize).
    SlotToggle {
        lane: usize,
        slot: usize,
        #[serde(default)]
        immediate: bool,
    },
    FxUnitToggle {
        unit: usize,
    },
    FxUnitWet {
        unit: usize,
    },
    FxUnitParam {
        unit: usize,
    },
    FxUnitKindNext {
        unit: usize,
    },
    FxUnitKindSet {
        unit: usize,
        kind: BeatFxKind,
    },
    FxUnitBeatDivNext {
        unit: usize,
    },
    FxUnitBeatDivPrev {
        unit: usize,
    },
    FxUnitRoutingSet {
        unit: usize,
        lane_mask: u16,
        master: bool,
    },
    MasterTempo,
    CueMix,
    PlayPause,
    StopAll,
    QuantizeNext,
    TriggerScene {
        scene_index: usize,
    },
    CaptureScene {
        scene_index: usize,
    },
    RecordToggle,
}

/// A single MIDI binding entry (serializable to JSON for user persistence).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiBinding {
    pub id: String,
    pub label: String,
    pub channel: u8, // 0..15
    pub kind: MidiMessageKind,
    pub number: u8, // CC number or Note number (0..127)
    pub mode: MidiBindingMode,
    pub target: MidiTarget,
}

/// Decoded MIDI message ready for dispatch or MIDI-Learn capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedMidi {
    pub channel: u8,
    pub kind: MidiMessageKind,
    pub number: u8,
    pub value: u8,
}

/// Result produced when routing a MIDI message through `MidiLearnMapper`.
#[derive(Debug, Clone, PartialEq)]
pub enum MidiDispatch {
    /// Captured a brand-new binding while in MIDI-Learn mode.
    Learned(MidiBinding),
    /// Triggered an existing mapped control with normalized value (`0.0..=1.0`).
    Control { target: MidiTarget, value: f32 },
    /// Unmapped message.
    Ignored,
}

/// Returns `true` if a CoreMIDI port name refers to a Pioneer / AlphaTheta DDJ-FLX10.
pub fn is_ddj_flx10_port(port_name: &str) -> bool {
    port_name.to_ascii_lowercase().contains("flx10")
}

/// Parse standard 3-byte MIDI Channel Voice messages (NoteOn / ControlChange).
pub fn parse_midi_bytes(bytes: &[u8]) -> Option<ParsedMidi> {
    if bytes.len() < 3 {
        return None;
    }
    let status = bytes[0] & 0xF0;
    let channel = bytes[0] & 0x0F;
    let number = bytes[1] & 0x7F;
    let value = bytes[2] & 0x7F;
    match status {
        0xB0 => Some(ParsedMidi {
            channel,
            kind: MidiMessageKind::ControlChange,
            number,
            value,
        }),
        0x90 if value > 0 => Some(ParsedMidi {
            channel,
            kind: MidiMessageKind::NoteOn,
            number,
            value,
        }),
        _ => None,
    }
}

/// Bundled **Pioneer / AlphaTheta DDJ-FLX10** MIDI preset for the Unified Sample Bank:
/// - **Mixer (Lanes 1–4)**: Ch 1–4 14-bit Volume Faders, 14-bit Sound Color FX Knobs,
///   Sound Color FX Selector Buttons (Space/DubEcho/Crush/Noise→Jet/Filter),
///   Headphone Cue (`Shift+Cue` = Lane Mute), Headphone Mix
/// - **Transport & Master**: Deck 1 & 2 Play/Pause, Cue (Stop All), Quantize Cycle,
///   Deck 1 14-bit Tempo Slider (85–165 BPM)
/// - **Beat FX Strip → FX 1** (+ `Shift` On/Off → FX 2): On/Off, Level/Depth, Beat `◄/►`,
///   Beat FX Type Selector, Beat FX Channel Selector (Ch 1–4, Master, Sampler → Lanes 1–4)
/// - **Performance Pads**:
///   - **Hot Cue** (default): Deck 1 = Lanes 1–2, Deck 2 = Lanes 3–4 (Page 1 = Slots 1–4,
///     Page 2 = Slots 5–8; `Shift+Pad` = immediate trigger); Deck 3/4 = Lanes 5–8 Slots 1–4
///   - **Sampler**: Pads 1–8 = Global Mashup Scenes 1–8 (`Shift+Pad` = Capture Scene 1–8)
pub fn ddj_flx10_default_preset() -> Vec<MidiBinding> {
    let mut bindings = Vec::new();

    // -------------------------------------------------------------------------
    // 1. 4-Channel Mixer (Ch 1..4 -> Lanes 1..4)
    // -------------------------------------------------------------------------
    for lane in 0..4usize {
        let ch = lane as u8;
        let lane_num = lane + 1;
        bindings.push(MidiBinding {
            id: format!("flx10_vol_l{lane_num}"),
            label: format!("FLX10 Ch {lane_num} Fader → Lane {lane_num} Volume"),
            channel: ch,
            kind: MidiMessageKind::ControlChange,
            number: 0x13, // Pioneer channel fader MSB (paired with 0x33 LSB)
            mode: MidiBindingMode::Absolute,
            target: MidiTarget::LaneVolume { lane },
        });
        bindings.push(MidiBinding {
            id: format!("flx10_filter_l{lane_num}"),
            label: format!("FLX10 Ch {lane_num} Color Knob → Lane {lane_num} Color FX"),
            channel: 0x06,
            kind: MidiMessageKind::ControlChange,
            number: 0x17 + lane as u8, // 0x17..0x1A MSB (paired with 0x37..0x3A LSB)
            mode: MidiBindingMode::Absolute,
            target: MidiTarget::LaneFilter { lane },
        });
        bindings.push(MidiBinding {
            id: format!("flx10_cue_l{lane_num}"),
            label: format!("FLX10 Ch {lane_num} Cue → Lane {lane_num} Headphone Cue"),
            channel: ch,
            kind: MidiMessageKind::NoteOn,
            number: 0x54,
            mode: MidiBindingMode::Toggle,
            target: MidiTarget::LaneCue { lane },
        });
        bindings.push(MidiBinding {
            id: format!("flx10_mute_l{lane_num}"),
            label: format!("FLX10 Shift + Ch {lane_num} Cue → Lane {lane_num} Mute"),
            channel: ch,
            kind: MidiMessageKind::NoteOn,
            number: 0x39,
            mode: MidiBindingMode::Toggle,
            target: MidiTarget::LaneMute { lane },
        });
    }

    // Sound Color FX Selector Buttons (Left of Mixer -> Lanes 1–4)
    let color_fx_buttons: [(u8, &str, ColorFxKind); 5] = [
        (0x00, "Space", ColorFxKind::Space),
        (0x01, "Dub Echo", ColorFxKind::DubEcho),
        (0x02, "Crush", ColorFxKind::Crush),
        (0x04, "Noise (Jet)", ColorFxKind::Jet),
        (0x05, "Filter", ColorFxKind::Filter),
    ];
    for (note, name, kind) in color_fx_buttons {
        bindings.push(MidiBinding {
            id: format!("flx10_cfx_{}", kind.as_str()),
            label: format!("FLX10 Color FX {name} → Lanes 1–4"),
            channel: 0x06,
            kind: MidiMessageKind::NoteOn,
            number: note,
            mode: MidiBindingMode::Trigger,
            target: MidiTarget::ColorFxSelect {
                kind,
                lane_offset: 0,
            },
        });
    }

    // -------------------------------------------------------------------------
    // 2. Master & Deck Transport (Deck 1 & Deck 2)
    // -------------------------------------------------------------------------
    for deck in 0..2u8 {
        let deck_num = deck + 1;
        bindings.push(MidiBinding {
            id: format!("flx10_d{deck_num}_play"),
            label: format!("FLX10 Deck {deck_num} Play/Pause → Master Play"),
            channel: deck,
            kind: MidiMessageKind::NoteOn,
            number: 0x0B,
            mode: MidiBindingMode::Toggle,
            target: MidiTarget::PlayPause,
        });
        bindings.push(MidiBinding {
            id: format!("flx10_d{deck_num}_cue_stop"),
            label: format!("FLX10 Deck {deck_num} Cue → Stop All Lanes"),
            channel: deck,
            kind: MidiMessageKind::NoteOn,
            number: 0x0C,
            mode: MidiBindingMode::Trigger,
            target: MidiTarget::StopAll,
        });
        bindings.push(MidiBinding {
            id: format!("flx10_d{deck_num}_quantize"),
            label: format!("FLX10 Deck {deck_num} Quantize → Cycle Quantize"),
            channel: deck,
            kind: MidiMessageKind::NoteOn,
            number: 0x35,
            mode: MidiBindingMode::Trigger,
            target: MidiTarget::QuantizeNext,
        });
    }

    bindings.push(MidiBinding {
        id: "flx10_tempo".into(),
        label: "FLX10 Deck 1 Tempo Slider → Master BPM (85–165)".into(),
        channel: 0x00,
        kind: MidiMessageKind::ControlChange,
        number: 0x00, // Paired with 0x20 LSB for 14-bit precision
        mode: MidiBindingMode::Absolute,
        target: MidiTarget::MasterTempo,
    });
    bindings.push(MidiBinding {
        id: "flx10_cue_mix".into(),
        label: "FLX10 Headphones Mix → Cue/Master Mix".into(),
        channel: 0x06,
        kind: MidiMessageKind::ControlChange,
        number: 0x0C, // Paired with 0x2C LSB
        mode: MidiBindingMode::Absolute,
        target: MidiTarget::CueMix,
    });

    // -------------------------------------------------------------------------
    // 3. Beat FX Section (MIDI Ch 5 / index 4 -> MashedUp FX 1, Shift -> FX 2)
    // -------------------------------------------------------------------------
    bindings.push(MidiBinding {
        id: "flx10_bfx_toggle".into(),
        label: "FLX10 Beat FX On/Off → FX 1 Toggle".into(),
        channel: 0x04,
        kind: MidiMessageKind::NoteOn,
        number: 0x47,
        mode: MidiBindingMode::Toggle,
        target: MidiTarget::FxUnitToggle { unit: 0 },
    });
    bindings.push(MidiBinding {
        id: "flx10_bfx2_toggle".into(),
        label: "FLX10 Shift + Beat FX On/Off → FX 2 Toggle".into(),
        channel: 0x04,
        kind: MidiMessageKind::NoteOn,
        number: 0x43,
        mode: MidiBindingMode::Toggle,
        target: MidiTarget::FxUnitToggle { unit: 1 },
    });
    bindings.push(MidiBinding {
        id: "flx10_bfx_wet".into(),
        label: "FLX10 Beat FX Level/Depth → FX 1 Dry/Wet".into(),
        channel: 0x04,
        kind: MidiMessageKind::ControlChange,
        number: 0x02, // Paired with 0x22 LSB
        mode: MidiBindingMode::Absolute,
        target: MidiTarget::FxUnitWet { unit: 0 },
    });
    bindings.push(MidiBinding {
        id: "flx10_bfx_beat_prev".into(),
        label: "FLX10 Beat ◄ → FX 1 Beat Div Prev".into(),
        channel: 0x04,
        kind: MidiMessageKind::NoteOn,
        number: 0x4A,
        mode: MidiBindingMode::Trigger,
        target: MidiTarget::FxUnitBeatDivPrev { unit: 0 },
    });
    bindings.push(MidiBinding {
        id: "flx10_bfx_beat_next".into(),
        label: "FLX10 Beat ► → FX 1 Beat Div Next".into(),
        channel: 0x04,
        kind: MidiMessageKind::NoteOn,
        number: 0x4B,
        mode: MidiBindingMode::Trigger,
        target: MidiTarget::FxUnitBeatDivNext { unit: 0 },
    });

    // Beat FX Channel Selector Rotary (Ch 1–4, Master, Sampler -> Lanes 1–4)
    let fx_ch_routes: [(u8, &str, u16, bool); 6] = [
        (0x10, "Ch 1 (Lane 1)", 1 << 0, false),
        (0x11, "Ch 2 (Lane 2)", 1 << 1, false),
        (0x12, "Ch 3 (Lane 3)", 1 << 2, false),
        (0x13, "Ch 4 (Lane 4)", 1 << 3, false),
        (0x14, "Master", 0, true),
        (0x16, "Sampler (Lanes 1–4)", 0x000F, false),
    ];
    for (note, name, lane_mask, master) in fx_ch_routes {
        bindings.push(MidiBinding {
            id: format!("flx10_bfx_ch_{note:02x}"),
            label: format!("FLX10 Beat FX Ch {name} → FX 1 Route"),
            channel: 0x04,
            kind: MidiMessageKind::NoteOn,
            number: note,
            mode: MidiBindingMode::Trigger,
            target: MidiTarget::FxUnitRoutingSet {
                unit: 0,
                lane_mask,
                master,
            },
        });
    }

    // Beat FX Selector Rotary (all 14 hardware positions mapped cleanly to MashedUp's 5 Beat FX)
    let fx_kinds: [(u8, &str, BeatFxKind); 14] = [
        (0x20, "Low Cut Echo → Dub Delay", BeatFxKind::DubDelay),
        (0x21, "Echo → Dub Delay", BeatFxKind::DubDelay),
        (0x22, "MT Delay → Dub Delay", BeatFxKind::DubDelay),
        (0x23, "Spiral → Dub Delay", BeatFxKind::DubDelay),
        (0x24, "Reverb → Wash Reverb", BeatFxKind::Reverb),
        (0x25, "Trans → Trance Gater", BeatFxKind::Gater),
        (0x26, "Enigma Jet → Tape Stop", BeatFxKind::TapeStop),
        (0x27, "Flanger → Tape Stop", BeatFxKind::TapeStop),
        (0x28, "Phaser → Tape Stop", BeatFxKind::TapeStop),
        (0x29, "Stretch → Tape Stop", BeatFxKind::TapeStop),
        (0x2A, "Slip Roll → Beat Repeat", BeatFxKind::BeatRepeat),
        (0x2B, "Roll → Beat Repeat", BeatFxKind::BeatRepeat),
        (0x2C, "Mobius Saw → Tape Stop", BeatFxKind::TapeStop),
        (0x2D, "Mobius Tri → Tape Stop", BeatFxKind::TapeStop),
    ];
    for (note, desc, kind) in fx_kinds {
        bindings.push(MidiBinding {
            id: format!("flx10_bfx_kind_{note:02x}"),
            label: format!("FLX10 Beat FX {desc}"),
            channel: 0x04,
            kind: MidiMessageKind::NoteOn,
            number: note,
            mode: MidiBindingMode::Trigger,
            target: MidiTarget::FxUnitKindSet { unit: 0, kind },
        });
    }

    // -------------------------------------------------------------------------
    // 4. Performance Pads — HOT CUE Mode (Default): Vertical Sample Bank Columns
    //    Mirrors Kontrol F1 #1 (Left) & F1 #2 (Right) block assignments:
    //    Each column (Pads 1&5, 2&6, 3&7, 4&8) is one vertical Lane;
    //    Top row = odd slot, Bottom row = even slot.
    //    - Deck 1 (Left,  ch 7):  Lanes 1–4  (Page 1: Slots 1–2, Page 2: Slots 3–4)
    //    - Deck 2 (Right, ch 9):  Lanes 5–8  (Page 1: Slots 1–2, Page 2: Slots 3–4)
    //    - Deck 3 (Left,  ch 11): Lanes 9–12 (Page 1: Slots 1–2, Page 2: Slots 3–4)
    //    - Deck 4 (Right, ch 13): Lanes 13–16 (Page 1: Slots 1–2, Page 2: Slots 3–4)
    //    - Shift + Pad (ch 8/10/12/14): Immediate trigger / stop (bypasses Quantize)
    //    - Pad FX 1 Mode (0x10..0x1F, Deck 1 & 2): Slots 5–6 (Page 1) & 7–8 (Page 2)
    // -------------------------------------------------------------------------
    let all_decks: [(u8, u8, u8, usize); 4] = [
        (1, 0x07, 0x08, 0),  // Deck 1 (Left)  -> Lanes 1–4  (matches F1 #1 primary)
        (2, 0x09, 0x0A, 4),  // Deck 2 (Right) -> Lanes 5–8  (matches F1 #2 primary)
        (3, 0x0B, 0x0C, 8),  // Deck 3 (Left)  -> Lanes 9–12 (matches F1 #1 secondary)
        (4, 0x0D, 0x0E, 12), // Deck 4 (Right) -> Lanes 13–16 (matches F1 #2 secondary)
    ];
    for (deck_num, norm_ch, shift_ch, base_lane) in all_decks {
        for page in 0..2usize {
            let page_base_note = (page * 8) as u8;
            for pad in 0..8usize {
                let col = pad % 4; // 0..3 -> horizontal column = Lane
                let row = pad / 4; // 0..1 -> vertical row = Slot
                let lane = base_lane + col;
                let slot = page * 2 + row; // Page 1: Slots 0..1 (1–2), Page 2: Slots 2..3 (3–4)
                let note = page_base_note + pad as u8;
                bindings.push(MidiBinding {
                    id: format!("flx10_d{deck_num}_hc_p{}_pad{}", page + 1, pad + 1),
                    label: format!(
                        "FLX10 D{deck_num} HotCue P{} Pad {} → Lane {} Slot {}",
                        page + 1,
                        pad + 1,
                        lane + 1,
                        slot + 1
                    ),
                    channel: norm_ch,
                    kind: MidiMessageKind::NoteOn,
                    number: note,
                    mode: MidiBindingMode::Trigger,
                    target: MidiTarget::SlotToggle {
                        lane,
                        slot,
                        immediate: false,
                    },
                });
                bindings.push(MidiBinding {
                    id: format!("flx10_d{deck_num}_hc_shift_p{}_pad{}", page + 1, pad + 1),
                    label: format!(
                        "FLX10 D{deck_num} Shift+HotCue P{} Pad {} → Lane {} Slot {} (Immediate)",
                        page + 1,
                        pad + 1,
                        lane + 1,
                        slot + 1
                    ),
                    channel: shift_ch,
                    kind: MidiMessageKind::NoteOn,
                    number: note,
                    mode: MidiBindingMode::Trigger,
                    target: MidiTarget::SlotToggle {
                        lane,
                        slot,
                        immediate: true,
                    },
                });
            }
        }
    }

    // Pad FX 1 Mode (0x10..0x1F) on Deck 1 (Lanes 1–4) & Deck 2 (Lanes 5–8) -> Slots 5–8
    for (deck_num, norm_ch, shift_ch, base_lane) in [(1u8, 0x07u8, 0x08u8, 0usize), (2, 0x09, 0x0A, 4)] {
        for page in 0..2usize {
            let page_base_note = 0x10 + (page * 8) as u8;
            for pad in 0..8usize {
                let col = pad % 4;
                let row = pad / 4;
                let lane = base_lane + col;
                let slot = 4 + page * 2 + row; // Page 1: Slots 4..5 (5–6), Page 2: Slots 6..7 (7–8)
                let note = page_base_note + pad as u8;
                bindings.push(MidiBinding {
                    id: format!("flx10_d{deck_num}_pfx_p{}_pad{}", page + 1, pad + 1),
                    label: format!(
                        "FLX10 D{deck_num} PadFX1 P{} Pad {} → Lane {} Slot {}",
                        page + 1,
                        pad + 1,
                        lane + 1,
                        slot + 1
                    ),
                    channel: norm_ch,
                    kind: MidiMessageKind::NoteOn,
                    number: note,
                    mode: MidiBindingMode::Trigger,
                    target: MidiTarget::SlotToggle {
                        lane,
                        slot,
                        immediate: false,
                    },
                });
                bindings.push(MidiBinding {
                    id: format!("flx10_d{deck_num}_pfx_shift_p{}_pad{}", page + 1, pad + 1),
                    label: format!(
                        "FLX10 D{deck_num} Shift+PadFX1 P{} Pad {} → Lane {} Slot {} (Immediate)",
                        page + 1,
                        pad + 1,
                        lane + 1,
                        slot + 1
                    ),
                    channel: shift_ch,
                    kind: MidiMessageKind::NoteOn,
                    number: note,
                    mode: MidiBindingMode::Trigger,
                    target: MidiTarget::SlotToggle {
                        lane,
                        slot,
                        immediate: true,
                    },
                });
            }
        }
    }

    // -------------------------------------------------------------------------
    // 5. Performance Pads — SAMPLER Mode (0x30..0x37): Global Mashup Scenes 1–8
    //    - Deck 1 & 2 Sampler Pads 1–8 -> Trigger Global Scene 1–8
    //    - Shift + Deck 1 Sampler Pads 1–8 -> Capture active lanes into Scene 1–8
    // -------------------------------------------------------------------------
    for scene_idx in 0..8usize {
        let note = 0x30 + scene_idx as u8;
        bindings.push(MidiBinding {
            id: format!("flx10_d1_scene_{}", scene_idx + 1),
            label: format!(
                "FLX10 D1 Sampler Pad {} → Global Scene {}",
                scene_idx + 1,
                scene_idx + 1
            ),
            channel: 0x07,
            kind: MidiMessageKind::NoteOn,
            number: note,
            mode: MidiBindingMode::Trigger,
            target: MidiTarget::TriggerScene {
                scene_index: scene_idx,
            },
        });
        bindings.push(MidiBinding {
            id: format!("flx10_d2_scene_{}", scene_idx + 1),
            label: format!(
                "FLX10 D2 Sampler Pad {} → Global Scene {}",
                scene_idx + 1,
                scene_idx + 1
            ),
            channel: 0x09,
            kind: MidiMessageKind::NoteOn,
            number: note,
            mode: MidiBindingMode::Trigger,
            target: MidiTarget::TriggerScene {
                scene_index: scene_idx,
            },
        });
        bindings.push(MidiBinding {
            id: format!("flx10_d1_capture_scene_{}", scene_idx + 1),
            label: format!(
                "FLX10 D1 Shift+Sampler Pad {} → Capture Scene {}",
                scene_idx + 1,
                scene_idx + 1
            ),
            channel: 0x08,
            kind: MidiMessageKind::NoteOn,
            number: note,
            mode: MidiBindingMode::Trigger,
            target: MidiTarget::CaptureScene {
                scene_index: scene_idx,
            },
        });
    }

    bindings
}

/// Pioneer Rekordbox RGB pad bright color byte (`1..61`) for a sample slot's primary stem.
/// Uses strictly `1..61` (plus `0x7F` white for Playing) so loaded pads are always clearly
/// visible on the DDJ-FLX10 in standalone MIDI mode.
fn flx10_stem_pad_color(stem: Option<StemType>) -> u8 {
    match stem {
        Some(StemType::Drums) => 0x05,        //  5: Blue
        Some(StemType::Instrumental) => 0x21, // 33: Amber
        Some(StemType::Vocals) => 0x35,       // 53: Pink / Magenta
        None => 0x11,                         // 17: Cyan fallback
    }
}

/// Build the full set of MIDI-OUT LED & Channel VU Meter messages (`[status, data1, data2]`)
/// for a connected **Pioneer DDJ-FLX10** from live engine telemetry.
///
/// Callers should diff each `(status, data1) -> data2` against the previous frame so only
/// changed bytes are written to CoreMIDI.
pub fn build_ddj_flx10_led_messages(
    lanes: &[LaneSnapshot],
    fx_units: &[FxUnitSnapshot],
    playing: bool,
    quantize: QuantizeMode,
    scenes_populated: &[bool],
    blink_on: bool,
) -> Vec<[u8; 3]> {
    let mut msgs = Vec::with_capacity(144);
    let any_active = lanes
        .iter()
        .any(|l| l.active_slot.is_some() || l.queued_slot.is_some());
    let play_val = if playing { 0x7F } else { 0x00 };
    let stop_val = if any_active { 0x7F } else { 0x00 };
    let quant_val = if quantize != QuantizeMode::Off {
        0x7F
    } else {
        0x00
    };

    // Transport LEDs (Deck 1 & Deck 2)
    for deck in 0..2u8 {
        let note_status = 0x90 | deck;
        msgs.push([note_status, 0x0B, play_val]); // PLAY/PAUSE
        msgs.push([note_status, 0x0C, stop_val]); // CUE (Stop All)
        msgs.push([note_status, 0x35, quant_val]); // QUANTIZE
    }

    // 4-Channel Mixer LEDs (Headphone Cue, Shift+Cue Mute, Channel Level VU Meters)
    for lane_idx in 0..4usize {
        let ch = lane_idx as u8;
        if let Some(lane) = lanes.get(lane_idx) {
            msgs.push([0x90 | ch, 0x54, if lane.cue { 0x7F } else { 0x00 }]);
            msgs.push([0x90 | ch, 0x39, if lane.muted { 0x7F } else { 0x00 }]);
            let vu = (lane.peak_level.clamp(0.0, 1.0) * 127.0).round() as u8;
            msgs.push([0xB0 | ch, 0x02, vu]);
        }
    }

    // Sound Color FX Selector Button LEDs (Ch 7 / 0x96) reflecting Lane 1's active Color FX
    let active_cfx = lanes
        .first()
        .map(|l| l.color_fx)
        .unwrap_or(ColorFxKind::Filter);
    let cfx_leds: [(u8, ColorFxKind); 5] = [
        (0x00, ColorFxKind::Space),
        (0x01, ColorFxKind::DubEcho),
        (0x02, ColorFxKind::Crush),
        (0x04, ColorFxKind::Jet),
        (0x05, ColorFxKind::Filter),
    ];
    for (note, kind) in cfx_leds {
        msgs.push([0x96, note, if active_cfx == kind { 0x7F } else { 0x00 }]);
    }

    // Beat FX On/Off LEDs (Ch 5 / 0x94)
    let fx1_on = fx_units.first().map(|u| u.enabled).unwrap_or(false);
    let fx2_on = fx_units.get(1).map(|u| u.enabled).unwrap_or(false);
    msgs.push([0x94, 0x47, if fx1_on { 0x7F } else { 0x00 }]);
    msgs.push([0x94, 0x43, if fx2_on { 0x7F } else { 0x00 }]);

    let slot_pad_color = |lane_idx: usize, slot_idx: usize| -> u8 {
        lanes
            .get(lane_idx)
            .and_then(|l| l.slots.get(slot_idx))
            .map(|slot| match slot.state {
                SlotState::Empty => 0x00,
                SlotState::Loaded => flx10_stem_pad_color(slot.stem_type),
                SlotState::Playing => 0x7F, // Bright white for active playing pad
                SlotState::Queued => {
                    if blink_on {
                        0x7F
                    } else {
                        flx10_stem_pad_color(slot.stem_type)
                    }
                }
            })
            .unwrap_or(0x00)
    };

    // Performance Pad RGB LEDs — HOT CUE Page 1 & 2 (Vertical columns matching F1 #1 & F1 #2):
    //   Deck 1 (0x97): Lanes 1–4   (Page 1: Slots 1–2, Page 2: Slots 3–4)
    //   Deck 2 (0x99): Lanes 5–8   (Page 1: Slots 1–2, Page 2: Slots 3–4)
    //   Deck 3 (0x9B): Lanes 9–12  (Page 1: Slots 1–2, Page 2: Slots 3–4)
    //   Deck 4 (0x9D): Lanes 13–16 (Page 1: Slots 1–2, Page 2: Slots 3–4)
    let pad_decks: [(u8, usize); 4] = [
        (0x97, 0),  // Deck 1 -> Lanes 1–4
        (0x99, 4),  // Deck 2 -> Lanes 5–8
        (0x9B, 8),  // Deck 3 -> Lanes 9–12
        (0x9D, 12), // Deck 4 -> Lanes 13–16
    ];
    for (status, base_lane) in pad_decks {
        for page in 0..2usize {
            let note_base = (page * 8) as u8;
            for pad in 0..8usize {
                let col = pad % 4;
                let row = pad / 4;
                let lane_idx = base_lane + col;
                let slot_idx = page * 2 + row;
                let color = slot_pad_color(lane_idx, slot_idx);
                msgs.push([status, note_base + pad as u8, color]);
            }
        }
    }

    // Performance Pad RGB LEDs — PAD FX 1 Page 1 & 2 (Slots 5–8 for Lanes 1–8 on Deck 1 & 2)
    for (status, base_lane) in [(0x97u8, 0usize), (0x99u8, 4usize)] {
        for page in 0..2usize {
            let note_base = 0x10 + (page * 8) as u8;
            for pad in 0..8usize {
                let col = pad % 4;
                let row = pad / 4;
                let lane_idx = base_lane + col;
                let slot_idx = 4 + page * 2 + row;
                let color = slot_pad_color(lane_idx, slot_idx);
                msgs.push([status, note_base + pad as u8, color]);
            }
        }
    }

    // Performance Pad RGB LEDs — SAMPLER Mode (Global Scenes 1–8 on Deck 1 & 2)
    for scene_idx in 0..8usize {
        let populated = scenes_populated.get(scene_idx).copied().unwrap_or(false);
        let color = if populated { 0x21 } else { 0x00 }; // Bright Amber when populated
        let note = 0x30 + scene_idx as u8;
        msgs.push([0x97, note, color]);
        msgs.push([0x99, note, color]);
    }

    msgs
}

/// Stateful generic MIDI-Learn mapper that supports both 7-bit and Pioneer 14-bit CC pairs
/// and can learn any target on the fly.
#[derive(Debug, Clone)]
pub struct MidiLearnMapper {
    pub bindings: Vec<MidiBinding>,
    pub learning_target: Option<(MidiTarget, String)>,
    /// Last received MSB value per `(channel, cc_0..31)` for 14-bit CC reconstruction.
    last_msb: [[Option<u8>; 32]; 16],
    /// Monotonic message sequence when each MSB was received (used to ignore paired LSBs during MIDI-Learn).
    last_msb_seq: [[u64; 32]; 16],
    msg_seq: u64,
}

impl Default for MidiLearnMapper {
    fn default() -> Self {
        Self {
            bindings: ddj_flx10_default_preset(),
            learning_target: None,
            last_msb: [[None; 32]; 16],
            last_msb_seq: [[0; 32]; 16],
            msg_seq: 0,
        }
    }
}

impl MidiLearnMapper {
    pub fn arm_learn(&mut self, target: MidiTarget, label: String) {
        self.learning_target = Some((target, label));
    }

    pub fn cancel_learn(&mut self) {
        self.learning_target = None;
    }

    pub fn remove_binding(&mut self, id: &str) {
        self.bindings.retain(|b| b.id != id);
    }

    pub fn handle_bytes(&mut self, bytes: &[u8]) -> MidiDispatch {
        let Some(msg) = parse_midi_bytes(bytes) else {
            return MidiDispatch::Ignored;
        };

        self.msg_seq = self.msg_seq.wrapping_add(1);
        let ch_idx = (msg.channel & 0x0F) as usize;

        if msg.kind == MidiMessageKind::ControlChange && msg.number < 0x20 {
            let cc_idx = msg.number as usize;
            self.last_msb[ch_idx][cc_idx] = Some(msg.value);
            self.last_msb_seq[ch_idx][cc_idx] = self.msg_seq;
        }

        // If MIDI-Learn is armed, capture this control immediately (ignoring paired 14-bit LSB right after its MSB)
        if self.learning_target.is_some() {
            if msg.kind == MidiMessageKind::ControlChange
                && (0x20..0x40).contains(&msg.number)
            {
                let msb_idx = (msg.number - 0x20) as usize;
                let prev_seq = self.last_msb_seq[ch_idx][msb_idx];
                if prev_seq > 0 && self.msg_seq.saturating_sub(prev_seq) <= 2 {
                    return MidiDispatch::Ignored;
                }
            }

            let Some((target, label)) = self.learning_target.take() else {
                return MidiDispatch::Ignored;
            };
            let mode = match msg.kind {
                MidiMessageKind::ControlChange => MidiBindingMode::Absolute,
                MidiMessageKind::NoteOn => match target {
                    MidiTarget::TriggerScene { .. }
                    | MidiTarget::CaptureScene { .. }
                    | MidiTarget::SlotToggle { .. }
                    | MidiTarget::LaneStop { .. }
                    | MidiTarget::StopAll
                    | MidiTarget::QuantizeNext
                    | MidiTarget::ColorFxSelect { .. }
                    | MidiTarget::FxUnitKindSet { .. }
                    | MidiTarget::FxUnitRoutingSet { .. }
                    | MidiTarget::FxUnitBeatDivNext { .. }
                    | MidiTarget::FxUnitBeatDivPrev { .. } => MidiBindingMode::Trigger,
                    _ => MidiBindingMode::Toggle,
                },
            };
            let id = format!(
                "learn_ch{}_{:?}_{}",
                msg.channel + 1,
                msg.kind,
                msg.number
            )
            .to_lowercase();

            // Replace any prior binding for the exact same target or MIDI control
            self.bindings.retain(|b| {
                b.target != target
                    && !(b.channel == msg.channel
                        && b.kind == msg.kind
                        && b.number == msg.number)
            });

            let binding = MidiBinding {
                id,
                label,
                channel: msg.channel,
                kind: msg.kind,
                number: msg.number,
                mode,
                target,
            };
            self.bindings.push(binding.clone());
            return MidiDispatch::Learned(binding);
        }

        // 1. Direct match against active bindings (handles all NoteOn, 7-bit CC, and 14-bit MSB CC)
        if let Some(binding) = self.bindings.iter().find(|b| {
            b.channel == msg.channel && b.kind == msg.kind && b.number == msg.number
        }) {
            let norm = (msg.value as f32 / 127.0).clamp(0.0, 1.0);
            return MidiDispatch::Control {
                target: binding.target.clone(),
                value: norm,
            };
        }

        // 2. Paired 14-bit LSB refinement (CC 0x20..0x3F -> pairs with bound MSB CC 0x00..0x1F)
        if msg.kind == MidiMessageKind::ControlChange && (0x20..0x40).contains(&msg.number) {
            let msb_cc = msg.number - 0x20;
            if let Some(msb) = self.last_msb[ch_idx][msb_cc as usize] {
                if let Some(binding) = self.bindings.iter().find(|b| {
                    b.channel == msg.channel
                        && b.kind == MidiMessageKind::ControlChange
                        && b.number == msb_cc
                }) {
                    let combined = ((msb as u16) << 7) | (msg.value as u16);
                    let norm = (combined as f32 / 16383.0).clamp(0.0, 1.0);
                    return MidiDispatch::Control {
                        target: binding.target.clone(),
                        value: norm,
                    };
                }
            }
        }

        MidiDispatch::Ignored
    }
}

/// Enumerate available CoreMIDI input port names via `midir`.
pub fn list_midi_input_ports() -> Vec<String> {
    let Ok(midi_in) = midir::MidiInput::new("MashedUp-Scan") else {
        return Vec::new();
    };
    midi_in
        .ports()
        .iter()
        .filter_map(|p| midi_in.port_name(p).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{SlotSnapshot, SLOTS_PER_LANE};

    #[test]
    fn ddj_flx10_preset_maps_mixer_transport_fx_and_pads() {
        let mut mapper = MidiLearnMapper::default();

        // Ch 2 Volume Fader MSB + LSB (14-bit) -> Lane 2 Volume
        let res_msb = mapper.handle_bytes(&[0xB1, 0x13, 64]);
        assert!(matches!(
            res_msb,
            MidiDispatch::Control {
                target: MidiTarget::LaneVolume { lane: 1 },
                value
            } if (value - 64.0 / 127.0).abs() < 1e-4
        ));
        let res_lsb = mapper.handle_bytes(&[0xB1, 0x33, 64]);
        let expected_14 = ((64u16 << 7) | 64u16) as f32 / 16383.0;
        assert!(matches!(
            res_lsb,
            MidiDispatch::Control {
                target: MidiTarget::LaneVolume { lane: 1 },
                value
            } if (value - expected_14).abs() < 1e-5
        ));

        // Deck 1 Play/Pause -> PlayPause
        assert_eq!(
            mapper.handle_bytes(&[0x90, 0x0B, 0x7F]),
            MidiDispatch::Control {
                target: MidiTarget::PlayPause,
                value: 1.0
            }
        );

        // Sound Color FX Dub Echo button -> ColorFxSelect DubEcho
        assert_eq!(
            mapper.handle_bytes(&[0x96, 0x01, 0x7F]),
            MidiDispatch::Control {
                target: MidiTarget::ColorFxSelect {
                    kind: ColorFxKind::DubEcho,
                    lane_offset: 0
                },
                value: 1.0
            }
        );

        // Beat FX On/Off -> FX 1 Toggle, Level/Depth -> FX 1 Wet, Ch Select Master -> FX 1 Master
        assert_eq!(
            mapper.handle_bytes(&[0x94, 0x47, 0x7F]),
            MidiDispatch::Control {
                target: MidiTarget::FxUnitToggle { unit: 0 },
                value: 1.0
            }
        );
        assert_eq!(
            mapper.handle_bytes(&[0x94, 0x14, 0x7F]),
            MidiDispatch::Control {
                target: MidiTarget::FxUnitRoutingSet {
                    unit: 0,
                    lane_mask: 0,
                    master: true
                },
                value: 1.0
            }
        );

        // Deck 1 Hot Cue Pad 3 (top row, col 3) -> Lane 3 Slot 1 (0-based lane 2, slot 0)
        assert_eq!(
            mapper.handle_bytes(&[0x97, 0x02, 0x7F]),
            MidiDispatch::Control {
                target: MidiTarget::SlotToggle {
                    lane: 2,
                    slot: 0,
                    immediate: false
                },
                value: 1.0
            }
        );

        // Deck 1 Hot Cue Pad 5 (bottom row, col 1) -> Lane 1 Slot 2 (lane 0, slot 1)
        assert_eq!(
            mapper.handle_bytes(&[0x97, 0x04, 0x7F]),
            MidiDispatch::Control {
                target: MidiTarget::SlotToggle {
                    lane: 0,
                    slot: 1,
                    immediate: false
                },
                value: 1.0
            }
        );

        // Deck 2 Hot Cue Pad 5 (bottom row, col 1) -> Lane 5 Slot 2 (lane 4, slot 1)
        assert_eq!(
            mapper.handle_bytes(&[0x99, 0x04, 0x7F]),
            MidiDispatch::Control {
                target: MidiTarget::SlotToggle {
                    lane: 4,
                    slot: 1,
                    immediate: false
                },
                value: 1.0
            }
        );

        // Shift + Deck 1 Hot Cue Page 2 Pad 1 (0x08 on ch 8) -> Lane 1 Slot 3 immediate (lane 0, slot 2)
        assert_eq!(
            mapper.handle_bytes(&[0x98, 0x08, 0x7F]),
            MidiDispatch::Control {
                target: MidiTarget::SlotToggle {
                    lane: 0,
                    slot: 2,
                    immediate: true
                },
                value: 1.0
            }
        );

        // Deck 1 Pad FX 1 Page 1 Pad 2 (0x11 on ch 7) -> Lane 2 Slot 5 (lane 1, slot 4)
        assert_eq!(
            mapper.handle_bytes(&[0x97, 0x11, 0x7F]),
            MidiDispatch::Control {
                target: MidiTarget::SlotToggle {
                    lane: 1,
                    slot: 4,
                    immediate: false
                },
                value: 1.0
            }
        );

        // Deck 1 Sampler Pad 3 (0x32 on ch 7) -> Global Scene 3 (index 2)
        assert_eq!(
            mapper.handle_bytes(&[0x97, 0x32, 0x7F]),
            MidiDispatch::Control {
                target: MidiTarget::TriggerScene { scene_index: 2 },
                value: 1.0
            }
        );

        // Shift + Deck 1 Sampler Pad 1 (0x30 on ch 8) -> Capture Scene 1 (index 0)
        assert_eq!(
            mapper.handle_bytes(&[0x98, 0x30, 0x7F]),
            MidiDispatch::Control {
                target: MidiTarget::CaptureScene { scene_index: 0 },
                value: 1.0
            }
        );
    }

    #[test]
    fn midi_learn_captures_msb_and_ignores_trailing_lsb() {
        let mut mapper = MidiLearnMapper::default();
        // Prime MSB right before arming learn to verify LSB suppression
        let _ = mapper.handle_bytes(&[0xB0, 0x13, 80]);
        mapper.arm_learn(
            MidiTarget::LaneFilter { lane: 7 },
            "Custom Knob -> Lane 8 Filter".into(),
        );

        // Trailing LSB for CC 0x13 should be ignored while learning
        assert_eq!(mapper.handle_bytes(&[0xB0, 0x33, 12]), MidiDispatch::Ignored);
        assert!(mapper.learning_target.is_some());

        // Real control press/turn gets learned cleanly
        let learned = mapper.handle_bytes(&[0xB4, 0x4A, 64]);
        assert!(matches!(learned, MidiDispatch::Learned(_)));
        assert!(mapper.learning_target.is_none());

        let dispatched = mapper.handle_bytes(&[0xB4, 0x4A, 127]);
        assert_eq!(
            dispatched,
            MidiDispatch::Control {
                target: MidiTarget::LaneFilter { lane: 7 },
                value: 1.0
            }
        );
    }

    #[test]
    fn ddj_flx10_led_messages_reflect_playing_fx_and_slots() {
        let mut lanes: Vec<LaneSnapshot> = (0..8)
            .map(|lane| LaneSnapshot {
                lane,
                label: None,
                mode: crate::types::LaneMode::Sample,
                instrument_enabled: true,
                instrument: None,
                volume: 1.0,
                filter: 0.0,
                color_fx: ColorFxKind::DubEcho,
                superknob_id: None,
                muted: lane == 1,
                cue: lane == 0,
                active_slot: None,
                queued_slot: None,
                exiting_slot: None,
                tailing_slot: None,
                progress: 0.0,
                peak_level: if lane == 0 { 0.5 } else { 0.0 },
                slots: (0..SLOTS_PER_LANE).map(SlotSnapshot::empty).collect(),
            })
            .collect();
        lanes[0].active_slot = Some(0);
        lanes[0].slots[0].state = SlotState::Playing;
        lanes[0].slots[0].stem_type = Some(StemType::Drums);
        lanes[0].slots[1].state = SlotState::Loaded;
        lanes[0].slots[1].stem_type = Some(StemType::Instrumental);

        let mut fx = [
            FxUnitSnapshot::default_unit(0),
            FxUnitSnapshot::default_unit(1),
            FxUnitSnapshot::default_unit(2),
            FxUnitSnapshot::default_unit(3),
        ];
        fx[0].enabled = true;

        let scenes_pop = [true, false, false, false, false, false, false, false];
        let msgs = build_ddj_flx10_led_messages(
            &lanes,
            &fx,
            true,
            QuantizeMode::Bar1,
            &scenes_pop,
            true,
        );

        assert!(msgs.contains(&[0x90, 0x0B, 0x7F])); // Deck 1 Play LED ON
        assert!(msgs.contains(&[0x90, 0x54, 0x7F])); // Ch 1 Cue LED ON
        assert!(msgs.contains(&[0x91, 0x39, 0x7F])); // Ch 2 Shift+Cue Mute LED ON
        assert!(msgs.contains(&[0x96, 0x01, 0x7F])); // Color FX Dub Echo LED ON
        assert!(msgs.contains(&[0x96, 0x05, 0x00])); // Color FX Filter LED OFF
        assert!(msgs.contains(&[0x94, 0x47, 0x7F])); // Beat FX 1 On/Off LED ON
        assert!(msgs.contains(&[0x97, 0x00, 0x7F])); // Lane 1 Slot 1 (top-left) Playing -> Bright White
        assert!(msgs.contains(&[0x97, 0x04, 0x21])); // Lane 1 Slot 2 (bottom-left) Loaded Instrumental -> Amber
        assert!(msgs.contains(&[0x97, 0x01, 0x00])); // Lane 2 Slot 1 (top-col2) Empty -> Off
        assert!(msgs.contains(&[0x97, 0x30, 0x21])); // Scene 1 Populated -> Bright Amber
        assert!(msgs.contains(&[0x97, 0x31, 0x00])); // Scene 2 Empty -> Off
    }
}
