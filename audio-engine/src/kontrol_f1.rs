//! Native USB HID protocol & dual-unit driver for **2× NI Traktor Kontrol F1**.
//!
//! Hardware specs:
//! - USB Vendor ID:  `0x17CC` (Native Instruments)
//! - USB Product ID: `0x1120` (Traktor Kontrol F1)
//! - Distinguished reliably by USB serial number (`F1 #1 -> Deck A/C`, `F1 #2 -> Deck B/D`)
//! - Input Report `0x01` (22 bytes): 4×4 pads, 4 Stop/Mute buttons, Shift/Quant/Sync/Capture,
//!   Browse encoder, 4× 12-bit vertical faders, 4× 12-bit rotary filter knobs.
//! - Output Report `0x80` (81 bytes): 7-segment display (`A.`/`C.`/`B.`/`D.` + Bank `1`/`2`),
//!   16 RGB pad LEDs (Blue Drums, Teal Bass, Amber Melody, Purple Vocals; dim=loaded,
//!   bright=playing, blinking=queued), and control button LEDs.

use serde::{Deserialize, Serialize};

use crate::types::{ColorFxKind, DeckId, DeckSnapshot, FxUnitSnapshot, SlotState, StemType};

pub const NI_VENDOR_ID: u16 = 0x17CC;
pub const KONTROL_F1_PRODUCT_ID: u16 = 0x1120;

/// Deck pair owned by one physical Kontrol F1 unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum F1DeckPair {
    /// Unit #1 controls Deck A (primary) and Deck C (Shift / Deck toggle).
    AC,
    /// Unit #2 controls Deck B (primary) and Deck D (Shift / Deck toggle).
    BD,
}

impl F1DeckPair {
    pub const fn primary(self) -> DeckId {
        match self {
            F1DeckPair::AC => DeckId::A,
            F1DeckPair::BD => DeckId::B,
        }
    }

    pub const fn secondary(self) -> DeckId {
        match self {
            F1DeckPair::AC => DeckId::C,
            F1DeckPair::BD => DeckId::D,
        }
    }
}

/// Live state tracked for one connected Kontrol F1 unit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KontrolF1UnitState {
    pub serial: String,
    pub pair: F1DeckPair,
    pub secondary_active: bool,
    /// Bank 0 = Energy Slots 1..4 (indices 0..3), Bank 1 = Energy Slots 5..8 (indices 4..7).
    pub bank: u8,
    pub shift_held: bool,
    pub connected: bool,
}

impl KontrolF1UnitState {
    pub fn new(serial: String, pair: F1DeckPair) -> Self {
        Self {
            serial,
            pair,
            secondary_active: false,
            bank: 0,
            shift_held: false,
            connected: true,
        }
    }

    pub const fn active_deck(&self) -> DeckId {
        if self.secondary_active {
            self.pair.secondary()
        } else {
            self.pair.primary()
        }
    }

    pub fn toggle_deck(&mut self) {
        self.secondary_active = !self.secondary_active;
    }

    pub fn toggle_bank(&mut self) {
        self.bank = if self.bank == 0 { 1 } else { 0 };
    }

    pub fn set_bank(&mut self, bank: u8) {
        self.bank = bank.min(1);
    }
}

/// Semantic events decoded from a Kontrol F1 HID input report.
#[derive(Debug, Clone, PartialEq)]
pub enum F1Event {
    /// 4×4 RGB Pad press: `(column 0..3, slot 0..7)` on the unit's active deck.
    /// When `Shift` is held (`immediate == true`), launches the sample directly without waiting.
    PadPressed {
        deck: DeckId,
        stem: StemType,
        slot: usize,
        immediate: bool,
    },
    /// 4 Stop/Mute buttons at bottom of the 4 columns.
    ColumnMuteToggle {
        deck: DeckId,
        stem: StemType,
    },
    /// Shift + Stop/Mute button cycles that stem column's Color FX mode
    /// (`Filter -> Space -> DubEcho -> Crush -> Jet`).
    ColumnCycleColorFx {
        deck: DeckId,
        stem: StemType,
    },
    /// 4 Vertical Faders (`0.0..=1.0`).
    ColumnVolume {
        deck: DeckId,
        stem: StemType,
        value: f32,
    },
    /// 4 Rotary Filter Knobs (`-1.0..=+1.0`, center = 0.0).
    ColumnFilter {
        deck: DeckId,
        stem: StemType,
        value: f32,
    },
    /// Active deck switched between A<->C or B<->D.
    DeckToggled {
        deck: DeckId,
    },
    /// Bank switched between Bank 1 (Slots 1–4) and Bank 2 (Slots 5–8).
    BankChanged {
        deck: DeckId,
        bank: u8,
    },
    QuantToggle,
    SyncToggle {
        deck: DeckId,
    },
    /// Shift + Sync (printed "MASTER" on Kontrol F1 faceplate) promotes active deck to Master.
    SetMasterDeck {
        deck: DeckId,
    },
    /// `Type` button cycles active deck's Color FX (`Shift + Type` cycles all 4 stem columns' Color FX).
    CycleColorFx {
        deck: DeckId,
        columns: bool,
    },
    /// `Size` button cycles FX 1 Beat Division (`Shift + Size` cycles FX 2 Beat Division).
    CycleFxBeatDiv {
        unit: usize,
    },
    /// `Reverse` button (without Shift) toggles FX 1 On/Off.
    ToggleFxUnit {
        unit: usize,
    },
    CaptureScene,
}

/// Tracks previous HID input report to detect button edges & analog movement cleanly.
#[derive(Debug, Clone)]
pub struct F1InputDecoder {
    prev_buttons: [u8; 4],
    prev_encoder: Option<u8>,
    prev_knobs: [u16; 4],
    prev_faders: [u16; 4],
    analog_initialized: bool,
}

impl Default for F1InputDecoder {
    fn default() -> Self {
        Self {
            prev_buttons: [0; 4],
            prev_encoder: None,
            prev_knobs: [2048; 4],
            prev_faders: [0; 4],
            analog_initialized: false,
        }
    }
}

/// Kontrol F1 12-bit ADC endpoints (hardware reports roughly 0..=4092).
const ANALOG_MIN_RAW: u16 = 10;
const ANALOG_MAX_RAW: u16 = 4082;
const ANALOG_DEADBAND: u16 = 6;
const FILTER_CENTER_DEADZONE: f32 = 0.03;

#[inline]
fn analog_changed(raw: u16, prev: u16) -> bool {
    if raw.abs_diff(prev) >= ANALOG_DEADBAND {
        return true;
    }
    // Guarantee snapping all the way to 0.0 or 1.0 when reaching either physical stop.
    (raw <= ANALOG_MIN_RAW && prev > ANALOG_MIN_RAW)
        || (raw >= ANALOG_MAX_RAW && prev < ANALOG_MAX_RAW)
}

#[inline]
fn normalize_fader(raw: u16) -> f32 {
    if raw <= ANALOG_MIN_RAW {
        0.0
    } else if raw >= ANALOG_MAX_RAW {
        1.0
    } else {
        ((raw - ANALOG_MIN_RAW) as f32 / (ANALOG_MAX_RAW - ANALOG_MIN_RAW) as f32).clamp(0.0, 1.0)
    }
}

#[inline]
fn normalize_filter_knob(raw: u16) -> f32 {
    let norm = if raw <= ANALOG_MIN_RAW {
        -1.0
    } else if raw >= ANALOG_MAX_RAW {
        1.0
    } else {
        (((raw - ANALOG_MIN_RAW) as f32 / (ANALOG_MAX_RAW - ANALOG_MIN_RAW) as f32) * 2.0 - 1.0)
            .clamp(-1.0, 1.0)
    };
    if norm.abs() < FILTER_CENTER_DEADZONE {
        0.0
    } else {
        norm
    }
}

impl F1InputDecoder {
    /// Parse a 22-byte Kontrol F1 HID Input Report (`report[0] == 0x01`).
    ///
    /// Verified NI Traktor Kontrol F1 USB HID byte layout:
    /// - `report[0]`: Report ID `0x01`
    /// - `report[1]`: Top 2 pad rows (MSB-first: bit 7 = grid_1 [r0,c0] .. bit 0 = grid_8 [r1,c3])
    /// - `report[2]`: Bottom 2 pad rows (MSB-first: bit 7 = grid_9 [r2,c0] .. bit 0 = grid_16 [r3,c3])
    /// - `report[3]`: Control buttons (bit 7 Shift, bit 6 Reverse, bit 5 Type, bit 4 Size,
    ///                bit 3 Browse button, bit 2 Browse encoder push)
    /// - `report[4]`: Bottom Stop/Mute buttons (bit 7..4 -> col 0..3) +
    ///                top control buttons (bit 3 Sync, bit 2 Quant, bit 1 Capture)
    /// - `report[5]`: Browse rotary encoder counter (wrapping u8)
    /// - `report[6..14]`: 4× 12-bit rotary filter knobs (LE u16, 0..~4092)
    /// - `report[14..22]`: 4× 12-bit vertical volume faders (LE u16, 0..~4092)
    pub fn decode(&mut self, report: &[u8], unit: &mut KontrolF1UnitState) -> Vec<F1Event> {
        let mut events = Vec::new();
        if report.len() < 22 || report[0] != 0x01 {
            return events;
        }

        let btns = [report[1], report[2], report[3], report[4]];
        let enc = report[5];

        let mut knobs = [0u16; 4];
        let mut faders = [0u16; 4];
        for i in 0..4 {
            knobs[i] = u16::from_le_bytes([report[6 + i * 2], report[7 + i * 2]]) & 0x0FFF;
            faders[i] = u16::from_le_bytes([report[14 + i * 2], report[15 + i * 2]]) & 0x0FFF;
        }

        // Shift state (report[3] bit 7)
        unit.shift_held = (btns[2] & 0x80) != 0;

        // Rising edge helper for momentary buttons (safe even on the very first report
        // because all buttons are 0 at rest, so the first press is never swallowed!)
        let pressed = |byte_idx: usize, mask: u8| -> bool {
            (btns[byte_idx] & mask) != 0 && (self.prev_buttons[byte_idx] & mask) == 0
        };

        // Browse encoder push (0x04), Browse button (0x08), or Shift + Reverse toggles Deck A<->C / B<->D
        if pressed(2, 0x04) || pressed(2, 0x08) || (unit.shift_held && pressed(2, 0x40)) {
            unit.toggle_deck();
            events.push(F1Event::DeckToggled {
                deck: unit.active_deck(),
            });
        } else if !unit.shift_held && pressed(2, 0x40) {
            // Plain Reverse button toggles the active deck's Beat FX On/Off
            events.push(F1Event::ToggleFxUnit {
                unit: unit.active_deck().index(),
            });
        }

        // Type button (report[3] bit 5 = 0x20): cycle Deck Color FX (Shift + Type: cycle stem column Color FX)
        if pressed(2, 0x20) {
            events.push(F1Event::CycleColorFx {
                deck: unit.active_deck(),
                columns: unit.shift_held,
            });
        }

        // Size button (report[3] bit 4 = 0x10): cycle active deck's Beat FX beat division
        if pressed(2, 0x10) {
            events.push(F1Event::CycleFxBeatDiv {
                unit: unit.active_deck().index(),
            });
        }

        // Browse encoder rotation switches Bank 1 <-> Bank 2
        if let Some(prev_e) = self.prev_encoder {
            let delta = enc.wrapping_sub(prev_e) as i8;
            if delta > 0 && unit.bank != 1 {
                unit.set_bank(1);
                events.push(F1Event::BankChanged {
                    deck: unit.active_deck(),
                    bank: unit.bank,
                });
            } else if delta < 0 && unit.bank != 0 {
                unit.set_bank(0);
                events.push(F1Event::BankChanged {
                    deck: unit.active_deck(),
                    bank: unit.bank,
                });
            }
        }

        // Sync / Quant / Capture buttons (report[4] bits 3, 2, 1)
        // Shift + Sync = Master (per Kontrol F1 faceplate shift label)
        if pressed(3, 0x08) {
            if unit.shift_held {
                events.push(F1Event::SetMasterDeck {
                    deck: unit.active_deck(),
                });
            } else {
                events.push(F1Event::SyncToggle {
                    deck: unit.active_deck(),
                });
            }
        }
        if pressed(3, 0x04) {
            events.push(F1Event::QuantToggle);
        }
        if pressed(3, 0x02) {
            events.push(F1Event::CaptureScene);
        }

        // 16 RGB Pads (row 0..3, col 0..3; MSB-first within report[1] and report[2])
        for pad_idx in 0..16usize {
            let byte_idx = pad_idx / 8;
            let mask = 1u8 << (7 - (pad_idx % 8));
            if pressed(byte_idx, mask) {
                let row = pad_idx / 4;
                let col = pad_idx % 4;
                if let Some(stem) = StemType::from_index(col) {
                    let slot = (unit.bank as usize) * 4 + row;
                    events.push(F1Event::PadPressed {
                        deck: unit.active_deck(),
                        stem,
                        slot,
                        immediate: unit.shift_held,
                    });
                }
            }
        }

        // 4 Bottom Stop/Mute buttons (report[4] bits 7..4 -> columns 0..3)
        // Plain press toggles column mute; Shift + Stop cycles that lane's Color FX mode.
        for col in 0..4usize {
            let mask = 1u8 << (7 - col);
            if pressed(3, mask) {
                if let Some(stem) = StemType::from_index(col) {
                    if unit.shift_held {
                        events.push(F1Event::ColumnCycleColorFx {
                            deck: unit.active_deck(),
                            stem,
                        });
                    } else {
                        events.push(F1Event::ColumnMuteToggle {
                            deck: unit.active_deck(),
                            stem,
                        });
                    }
                }
            }
        }

        if !self.analog_initialized {
            self.prev_knobs = knobs;
            self.prev_faders = faders;
            self.analog_initialized = true;
        } else {
            // 4 Rotary Filter Knobs (-1.0..+1.0 with center detent snap)
            for col in 0..4usize {
                if analog_changed(knobs[col], self.prev_knobs[col]) {
                    if let Some(stem) = StemType::from_index(col) {
                        events.push(F1Event::ColumnFilter {
                            deck: unit.active_deck(),
                            stem,
                            value: normalize_filter_knob(knobs[col]),
                        });
                    }
                    self.prev_knobs[col] = knobs[col];
                }
            }

            // 4 Vertical Volume Faders (0.0..1.0)
            for col in 0..4usize {
                if analog_changed(faders[col], self.prev_faders[col]) {
                    if let Some(stem) = StemType::from_index(col) {
                        events.push(F1Event::ColumnVolume {
                            deck: unit.active_deck(),
                            stem,
                            value: normalize_fader(faders[col]),
                        });
                    }
                    self.prev_faders[col] = faders[col];
                }
            }
        }

        self.prev_buttons = btns;
        self.prev_encoder = Some(enc);
        events
    }
}

/// 7-segment display encoding for NI Traktor Kontrol F1.
/// Hardware byte order for each digit block is `[dp, g, c, b, a, f, e, d]`
/// (where `a`=top, `b`=top-right, `c`=bottom-right, `d`=bottom, `e`=bottom-left, `f`=top-left, `g`=middle).
pub fn seven_segment_glyph(ch: char, dot: bool) -> [u8; 8] {
    // [g, c, b, a, f, e, d]
    let segs: [u8; 7] = match ch {
        'A' => [1, 1, 1, 1, 1, 1, 0],
        'B' | 'b' => [1, 1, 0, 0, 1, 1, 1],
        'C' => [0, 0, 0, 1, 1, 1, 1],
        'D' | 'd' => [1, 1, 1, 0, 0, 1, 1],
        '1' => [0, 1, 1, 0, 0, 0, 0],
        '2' => [1, 0, 1, 1, 0, 1, 1],
        _ => [0; 7],
    };
    let on = 0x7F_u8;
    [
        if dot { on } else { 0 },
        if segs[0] != 0 { on } else { 0 },
        if segs[1] != 0 { on } else { 0 },
        if segs[2] != 0 { on } else { 0 },
        if segs[3] != 0 { on } else { 0 },
        if segs[4] != 0 { on } else { 0 },
        if segs[5] != 0 { on } else { 0 },
        if segs[6] != 0 { on } else { 0 },
    ]
}

/// Stem RGB color palette (0..=127 7-bit LED brightness per channel).
pub const fn stem_led_rgb(stem: StemType) -> (u8, u8, u8) {
    match stem {
        StemType::Drums => (0, 56, 127),   // Blue
        StemType::Bass => (0, 127, 92),    // Teal
        StemType::Melody => (127, 74, 0),  // Amber
        StemType::Vocals => (108, 16, 127), // Purple
    }
}

/// Resolve custom palette/hex color to 7-bit Kontrol F1 RGB tuple (0..=127 per channel).
pub fn custom_color_led_rgb(color: &str) -> Option<(u8, u8, u8)> {
    match color.trim().to_ascii_lowercase().as_str() {
        "red" => Some((127, 18, 18)),
        "orange" => Some((127, 60, 8)),
        "yellow" => Some((127, 108, 0)),
        "green" => Some((18, 127, 42)),
        "teal" => Some((0, 127, 92)),
        "blue" => Some((0, 56, 127)),
        "purple" => Some((108, 16, 127)),
        "pink" => Some((127, 24, 86)),
        hex if hex.starts_with('#') && hex.len() == 7 => {
            let r = u8::from_str_radix(&hex[1..3], 16).ok()?;
            let g = u8::from_str_radix(&hex[3..5], 16).ok()?;
            let b = u8::from_str_radix(&hex[5..7], 16).ok()?;
            Some((r >> 1, g >> 1, b >> 1))
        }
        _ => None,
    }
}

/// Build the 81-byte Kontrol F1 HID Output Report (`0x80`) driving:
/// - 7-segment display (`A.`/`C.`/`b.`/`d.` + Bank `1`/`2`)
/// - Control button LEDs (Browse, Shift, Capture, Quant, Sync)
/// - 16 RGB Pads (dim = loaded, bright = playing, blinking = queued)
/// - 4 Bottom Stop/Mute dual-LED buttons (bright = muted, dim = active, off = idle)
pub fn build_f1_led_report(
    unit: &KontrolF1UnitState,
    deck: &DeckSnapshot,
    fx_units: &[FxUnitSnapshot; 4],
    quantize_active: bool,
    blink_on: bool,
) -> [u8; 81] {
    let mut out = [0u8; 81];
    out[0] = 0x80; // Kontrol F1 LED report ID

    // Bytes 1..9: RIGHT 7-segment digit = Bank ('1' or '2')
    let bank_char = if unit.bank == 0 { '1' } else { '2' };
    let right_digit = seven_segment_glyph(bank_char, false);
    out[1..9].copy_from_slice(&right_digit);

    // Bytes 9..17: LEFT 7-segment digit = Active Deck ('A.'/'b.'/'C.'/'d.')
    let deck_char = unit.active_deck().label().chars().next().unwrap_or('A');
    let left_digit = seven_segment_glyph(deck_char, true);
    out[9..17].copy_from_slice(&left_digit);

    // Bytes 17..25: Control button LEDs (Browse, Size, Type, Reverse, Shift, Capture, Quant, Sync)
    let any_col_fx = deck.columns.iter().any(|c| c.color_fx != ColorFxKind::Filter);
    let type_lit = if unit.shift_held {
        any_col_fx
    } else {
        deck.color_fx != ColorFxKind::Filter
    };
    let fx_on = fx_units[unit.active_deck().index()].enabled;
    out[17] = if unit.secondary_active { 0x7F } else { 0x14 }; // Browse (lit bright on Deck C/D)
    out[18] = if fx_on { 0x7F } else { 0x10 }; // Size (Deck Beat FX division)
    out[19] = if type_lit { 0x7F } else { 0x10 }; // Type (Color FX mode)
    out[20] = if fx_on { 0x7F } else { 0x10 }; // Reverse (Deck Beat FX toggle)
    out[21] = if unit.shift_held { 0x7F } else { 0x08 }; // Shift
    out[22] = 0x18; // Capture ready dim glow
    out[23] = if quantize_active { 0x7F } else { 0x10 }; // Quant
    let sync_master_lit = if unit.shift_held {
        deck.is_master
    } else {
        deck.sync
    };
    out[24] = if sync_master_lit { 0x7F } else { 0x10 }; // Sync (Shift layer: Master)

    // Bytes 25..73: 16 RGB Pads (3 bytes per pad in Kontrol F1 BRG order: [B, R, G])
    let base_slot = (unit.bank as usize) * 4;
    for row in 0..4usize {
        for col in 0..4usize {
            let pad_idx = row * 4 + col;
            let offset = 25 + pad_idx * 3;
            let col_snap = &deck.columns[col];
            let slot_snap = &col_snap.slots[base_slot + row];
            let (r, g, b) = slot_snap
                .color
                .as_deref()
                .and_then(custom_color_led_rgb)
                .unwrap_or_else(|| {
                    stem_led_rgb(slot_snap.stem_type.unwrap_or(col_snap.stem_type))
                });

            let scale: f32 = match slot_snap.state {
                SlotState::Empty => 0.0,
                SlotState::Loaded => 0.10,
                SlotState::Playing => {
                    if col_snap.muted {
                        0.28
                    } else {
                        1.0
                    }
                }
                SlotState::Queued => {
                    if blink_on {
                        1.0
                    } else {
                        0.08
                    }
                }
            };

            let scale_ch = |ch: u8| -> u8 {
                if ch == 0 || scale <= 0.0 {
                    0
                } else {
                    (((ch as f32) * scale).round() as u8).clamp(1, 0x7F)
                }
            };

            out[offset] = scale_ch(b);
            out[offset + 1] = scale_ch(r);
            out[offset + 2] = scale_ch(g);
        }
    }

    // Bytes 73..81: 4 Bottom Stop/Mute button LEDs (2 LEDs per button, reversed column order:
    // col 3 [Vocals] = 73..75, col 2 [Melody] = 75..77, col 1 [Bass] = 77..79, col 0 [Drums] = 79..81)
    for col in 0..4usize {
        let off = 73 + (3 - col) * 2;
        let brightness = if unit.shift_held {
            if deck.columns[col].color_fx != ColorFxKind::Filter {
                0x7F
            } else {
                0x18
            }
        } else {
            let muted = deck.columns[col].muted;
            let active = deck.columns[col].active_slot.is_some();
            if muted {
                0x7F
            } else if active {
                0x18
            } else {
                0x00
            }
        };
        out[off] = brightness;
        out[off + 1] = brightness;
    }

    out
}

/// Enumerate connected NI Traktor Kontrol F1 units via `hidapi` (non-blocking, safe if none plugged in).
pub fn discover_kontrol_f1_serials() -> Vec<String> {
    let Ok(api) = hidapi::HidApi::new() else {
        return Vec::new();
    };
    let mut serials: Vec<String> = api
        .device_list()
        .filter(|d| d.vendor_id() == NI_VENDOR_ID && d.product_id() == KONTROL_F1_PRODUCT_ID)
        .map(|d| {
            d.serial_number()
                .map(|s| s.to_string())
                .unwrap_or_else(|| d.path().to_string_lossy().to_string())
        })
        .collect();
    serials.sort();
    serials.dedup();
    serials
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ColumnSnapshot, CrossfaderAssign, SlotSnapshot};

    fn dummy_deck(id: DeckId) -> DeckSnapshot {
        let cols = StemType::ALL.map(|stem| {
            let mut slots = std::array::from_fn(SlotSnapshot::empty);
            slots[0].state = SlotState::Playing;
            slots[1].state = SlotState::Queued;
            slots[2].state = SlotState::Loaded;
            ColumnSnapshot {
                stem_type: stem,
                column_index: stem.index(),
                label: None,
                volume: 0.9,
                filter: 0.0,
                color_fx: ColorFxKind::Filter,
                muted: false,
                cue: false,
                active_slot: Some(0),
                queued_slot: Some(1),
                progress: 0.25,
                peak_level: 0.5,
                slots,
            }
        });
        DeckSnapshot {
            deck_id: id,
            name: None,
            volume: 1.0,
            trim: 0.5,
            eq_low: 0.5,
            eq_mid: 0.5,
            eq_high: 0.5,
            filter: 0.0,
            color_fx: ColorFxKind::Filter,
            cue: false,
            is_master: id == DeckId::A,
            bpm: 124.0,
            effective_bpm: 124.0,
            sync: id != DeckId::A,
            camelot_key: "8A".into(),
            effective_camelot: "8A".into(),
            key_sync: id != DeckId::A,
            crossfader_assign: CrossfaderAssign::Thru,
            peak_l: 0.0,
            peak_r: 0.0,
            columns: cols,
        }
    }

    #[test]
    fn f1_input_decodes_pads_mute_controls_bank_fader_and_filter() {
        let mut unit = KontrolF1UnitState::new("F1-SN001".into(), F1DeckPair::AC);
        let mut dec = F1InputDecoder::default();

        // Very first report with Pad 1 (row=0, col=0 => Drums slot 0, report[1] bit 7 = 0x80)
        // must NOT be swallowed!
        let mut rep = [0u8; 22];
        rep[0] = 0x01;
        rep[1] = 0x80; // grid_1 (row 0, col 0)
        let first_events = dec.decode(&rep, &mut unit);
        assert!(first_events.contains(&F1Event::PadPressed {
            deck: DeckId::A,
            stem: StemType::Drums,
            slot: 0,
            immediate: false,
        }));

        // Release pad 1, then press Pad (row=1, col=2 => grid_7 = report[1] bit 1 = 0x02),
        // Bottom Mute col 1 (Bass = report[4] bit 6 = 0x40), Quant (report[4] bit 2 = 0x04),
        // turn encoder +1 (Bank 2), move fader 0 to top (4092), and turn filter knob 2 to center (2048) & knob 3 to max (4092)
        rep[1] = 0x02; // grid_7: row=1, col=2 (Melody)
        rep[4] = 0x40 | 0x04; // Mute Bass + Quant toggle
        rep[5] = 1; // encoder +1 -> bank 1
        let knob2 = 2048u16.to_le_bytes();
        rep[10] = knob2[0];
        rep[11] = knob2[1];
        let knob3 = 4092u16.to_le_bytes();
        rep[12] = knob3[0];
        rep[13] = knob3[1];
        let fader0 = 4092u16.to_le_bytes();
        rep[14] = fader0[0];
        rep[15] = fader0[1];

        let events = dec.decode(&rep, &mut unit);
        assert!(events.contains(&F1Event::BankChanged {
            deck: DeckId::A,
            bank: 1
        }));
        // Because bank switched to 1 in the same frame, pad row 1 maps to slot 4 + 1 = 5
        assert!(events.contains(&F1Event::PadPressed {
            deck: DeckId::A,
            stem: StemType::Melody,
            slot: 5,
            immediate: false,
        }));
        assert!(events.contains(&F1Event::ColumnMuteToggle {
            deck: DeckId::A,
            stem: StemType::Bass
        }));
        assert!(events.contains(&F1Event::QuantToggle));
        assert!(events.iter().any(|e| matches!(
            e,
            F1Event::ColumnVolume {
                deck: DeckId::A,
                stem: StemType::Drums,
                value
            } if (*value - 1.0).abs() < 1e-5
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            F1Event::ColumnFilter {
                deck: DeckId::A,
                stem: StemType::Melody,
                value
            } if *value == 0.0
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            F1Event::ColumnFilter {
                deck: DeckId::A,
                stem: StemType::Vocals,
                value
            } if (*value - 1.0).abs() < 1e-5
        )));
    }

    #[test]
    fn f1_led_report_encodes_7seg_controls_pads_and_reversed_mute_leds() {
        let unit = KontrolF1UnitState::new("F1-SN001".into(), F1DeckPair::AC);
        let mut deck = dummy_deck(DeckId::A);
        deck.columns[0].muted = true; // Mute Drums (col 0 -> bytes 79..81!)
        let fx_units: [FxUnitSnapshot; 4] = std::array::from_fn(FxUnitSnapshot::default_unit);

        let r_on = build_f1_led_report(&unit, &deck, &fx_units, true, true);
        let r_off = build_f1_led_report(&unit, &deck, &fx_units, true, false);

        assert_eq!(r_on[0], 0x80);
        // Right digit (bytes 1..9) = '1' (no dot, segments c & b at offsets 3 & 4)
        assert_eq!(r_on[1], 0x00);
        assert_eq!(r_on[3], 0x7F);
        assert_eq!(r_on[4], 0x7F);
        // Left digit (bytes 9..17) = 'A.' (dot at offset 9, all segments except bottom 'd' at offset 16)
        assert_eq!(r_on[9], 0x7F);
        assert_eq!(r_on[16], 0x00);
        // Quant LED is at byte 23, Sync LED is at byte 24
        assert_eq!(r_on[23], 0x7F);
        assert_eq!(r_on[24], 0x10); // Deck A is master -> sync false
        // Playing muted Drums slot 0 (pad 0, offset 25) is dimmed Blue; unmuted Bass slot 0 (pad 1, offset 28) is full bright
        assert!(r_on[25] > 0 && r_on[25] < 127);
        assert_eq!(r_on[30], 127); // Bass G channel full bright
        // Queued Drums slot 1 (pad 4, offset 25 + 4*3 = 37) blinks between bright and dim!
        assert!(r_on[37] > r_off[37]);
        // Empty slot 3 (pad 12, offset 25 + 12*3 = 61) is off
        assert_eq!(r_on[61], 0);
        // Bottom Mute LED for col 0 (Drums) is at bytes 79 and 80 (both full bright when muted!)
        assert_eq!(r_on[79], 0x7F);
        assert_eq!(r_on[80], 0x7F);
        // Bottom Mute LED for col 3 (Vocals, unmuted & active) is at bytes 73 and 74 (dim active glow)
        assert_eq!(r_on[73], 0x18);
        assert_eq!(r_on[74], 0x18);
    }

    #[test]
    fn f1_shift_sync_sets_active_deck_as_master_and_updates_led() {
        let mut unit = KontrolF1UnitState::new("F1-SN002".into(), F1DeckPair::BD);
        let mut dec = F1InputDecoder::default();

        // Plain Sync press -> SyncToggle on Deck B
        let mut rep = [0u8; 22];
        rep[0] = 0x01;
        rep[4] = 0x08; // Sync
        let ev_sync = dec.decode(&rep, &mut unit);
        assert!(ev_sync.contains(&F1Event::SyncToggle { deck: DeckId::B }));
        assert!(!ev_sync
            .iter()
            .any(|e| matches!(e, F1Event::SetMasterDeck { .. })));

        // Release Sync, hold Shift
        rep[3] = 0x80; // Shift
        rep[4] = 0x00;
        let _ = dec.decode(&rep, &mut unit);
        assert!(unit.shift_held);

        // Press Sync while holding Shift -> SetMasterDeck on Deck B
        rep[4] = 0x08; // Sync
        let ev_master_b = dec.decode(&rep, &mut unit);
        assert!(ev_master_b.contains(&F1Event::SetMasterDeck { deck: DeckId::B }));
        assert!(!ev_master_b
            .iter()
            .any(|e| matches!(e, F1Event::SyncToggle { .. })));

        // Switch active deck to D (secondary), release Sync then press Shift + Sync -> SetMasterDeck on Deck D
        unit.toggle_deck();
        rep[4] = 0x00;
        let _ = dec.decode(&rep, &mut unit);
        rep[4] = 0x08;
        let ev_master_d = dec.decode(&rep, &mut unit);
        assert!(ev_master_d.contains(&F1Event::SetMasterDeck { deck: DeckId::D }));

        // LED check: while Shift is held, Sync/Master LED reflects deck.is_master
        let mut deck_a = dummy_deck(DeckId::A); // is_master = true, sync = false
        let mut unit_ac = KontrolF1UnitState::new("F1-SN001".into(), F1DeckPair::AC);
        unit_ac.shift_held = true;
        let fx_units: [FxUnitSnapshot; 4] = std::array::from_fn(FxUnitSnapshot::default_unit);
        let r_master = build_f1_led_report(&unit_ac, &deck_a, &fx_units, false, false);
        assert_eq!(r_master[24], 0x7F);

        deck_a.is_master = false;
        deck_a.sync = true;
        let r_non_master = build_f1_led_report(&unit_ac, &deck_a, &fx_units, false, false);
        assert_eq!(r_non_master[24], 0x10);
    }

    #[test]
    fn f1_shift_stop_cycles_lane_color_fx_and_updates_stop_leds() {
        let mut unit = KontrolF1UnitState::new("F1-SN001".into(), F1DeckPair::AC);
        let mut dec = F1InputDecoder::default();

        // Plain Stop col 2 (Melody = report[4] bit 5 = 0x20) -> ColumnMuteToggle only
        let mut rep = [0u8; 22];
        rep[0] = 0x01;
        rep[4] = 0x20;
        let ev_mute = dec.decode(&rep, &mut unit);
        assert!(ev_mute.contains(&F1Event::ColumnMuteToggle {
            deck: DeckId::A,
            stem: StemType::Melody,
        }));
        assert!(!ev_mute
            .iter()
            .any(|e| matches!(e, F1Event::ColumnCycleColorFx { .. })));

        // Release Stop, hold Shift
        rep[3] = 0x80; // Shift
        rep[4] = 0x00;
        let _ = dec.decode(&rep, &mut unit);
        assert!(unit.shift_held);

        // Press Stop col 2 (Melody) while Shift is held -> ColumnCycleColorFx on Deck A Melody
        rep[4] = 0x20;
        let ev_fx_melody = dec.decode(&rep, &mut unit);
        assert!(ev_fx_melody.contains(&F1Event::ColumnCycleColorFx {
            deck: DeckId::A,
            stem: StemType::Melody,
        }));
        assert!(!ev_fx_melody
            .iter()
            .any(|e| matches!(e, F1Event::ColumnMuteToggle { .. })));

        // Switch active deck to C, release Stop, then Shift + Stop col 3 (Vocals = 0x10)
        unit.toggle_deck();
        rep[4] = 0x00;
        let _ = dec.decode(&rep, &mut unit);
        rep[4] = 0x10;
        let ev_fx_vocals = dec.decode(&rep, &mut unit);
        assert!(ev_fx_vocals.contains(&F1Event::ColumnCycleColorFx {
            deck: DeckId::C,
            stem: StemType::Vocals,
        }));

        // LED check: while Shift is held, Stop button LEDs show non-default Color FX per lane
        let mut deck_c = dummy_deck(DeckId::C);
        deck_c.columns[0].muted = true; // Drums muted, default Filter
        deck_c.columns[2].color_fx = ColorFxKind::DubEcho; // Melody non-default Color FX
        let fx_units: [FxUnitSnapshot; 4] = std::array::from_fn(FxUnitSnapshot::default_unit);

        let r_shift = build_f1_led_report(&unit, &deck_c, &fx_units, false, false);
        // Col 2 (Melody) is bytes 75..77 -> bright because DubEcho != Filter
        assert_eq!(r_shift[75], 0x7F);
        assert_eq!(r_shift[76], 0x7F);
        // Col 0 (Drums) is bytes 79..81 -> dim because Filter (even though muted)
        assert_eq!(r_shift[79], 0x18);
        assert_eq!(r_shift[80], 0x18);

        // Releasing Shift restores mute LED display
        unit.shift_held = false;
        let r_plain = build_f1_led_report(&unit, &deck_c, &fx_units, false, false);
        assert_eq!(r_plain[79], 0x7F);
        assert_eq!(r_plain[80], 0x7F);
        assert_eq!(r_plain[75], 0x18);
        assert_eq!(r_plain[76], 0x18);
    }

    #[test]
    fn f1_shift_pad_sets_immediate_flag() {
        let mut unit = KontrolF1UnitState::new("F1-SN001".into(), F1DeckPair::AC);
        let mut dec = F1InputDecoder::default();

        // Plain pad press (row=0, col=3 -> Vocals slot 0, report[1] bit 4 = 0x10)
        let mut rep = [0u8; 22];
        rep[0] = 0x01;
        rep[1] = 0x10;
        let ev_plain = dec.decode(&rep, &mut unit);
        assert!(ev_plain.contains(&F1Event::PadPressed {
            deck: DeckId::A,
            stem: StemType::Vocals,
            slot: 0,
            immediate: false,
        }));

        // Release pad, hold Shift, then press pad (row=1, col=3 -> Vocals slot 1, report[1] bit 0 = 0x01)
        rep[1] = 0x00;
        rep[3] = 0x80; // Shift
        let _ = dec.decode(&rep, &mut unit);
        assert!(unit.shift_held);

        rep[1] = 0x01;
        let ev_shift = dec.decode(&rep, &mut unit);
        assert!(ev_shift.contains(&F1Event::PadPressed {
            deck: DeckId::A,
            stem: StemType::Vocals,
            slot: 1,
            immediate: true,
        }));
    }

    #[test]
    fn f1_pad_leds_color_by_loaded_sample_stem_and_custom_color() {
        let unit = KontrolF1UnitState::new("F1-SN001".into(), F1DeckPair::AC);
        let mut deck = dummy_deck(DeckId::A);

        // Load a Vocals sample (purple) into numbered Column 0 (slot 0) and mark it playing
        deck.columns[0].slots[0].state = SlotState::Playing;
        deck.columns[0].slots[0].stem_type = Some(StemType::Vocals);
        deck.columns[0].active_slot = Some(0);

        // Load a sample with custom "green" color into numbered Column 1 (slot 0) and mark it playing
        deck.columns[1].slots[0].state = SlotState::Playing;
        deck.columns[1].slots[0].stem_type = Some(StemType::Drums);
        deck.columns[1].slots[0].color = Some("green".to_string());
        deck.columns[1].active_slot = Some(0);

        let fx_units: [FxUnitSnapshot; 4] = std::array::from_fn(FxUnitSnapshot::default_unit);
        let report = build_f1_led_report(&unit, &deck, &fx_units, false, false);

        // Pad (row=0, col=0) is pad_idx=0 -> bytes 25..28 in Kontrol F1 BRG order!
        let (vr, vg, vb) = stem_led_rgb(StemType::Vocals);
        assert_eq!([report[25], report[26], report[27]], [vb, vr, vg]);

        // Pad (row=0, col=1) is pad_idx=1 -> bytes 28..31 in Kontrol F1 BRG order!
        let (gr, gg, gb) = custom_color_led_rgb("green").unwrap();
        assert_eq!([report[28], report[29], report[30]], [gb, gr, gg]);
    }
}
