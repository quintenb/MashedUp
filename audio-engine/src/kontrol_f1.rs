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

use crate::types::{DeckId, DeckSnapshot, SlotState, StemType};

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
    PadPressed {
        deck: DeckId,
        stem: StemType,
        slot: usize,
    },
    /// 4 Stop/Mute buttons at bottom of the 4 columns.
    ColumnMuteToggle {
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
    CaptureScene,
}

/// Tracks previous HID input report to detect button edges & analog movement cleanly.
#[derive(Debug, Clone)]
pub struct F1InputDecoder {
    prev_buttons: [u8; 4],
    prev_encoder: Option<u8>,
    prev_knobs: [u16; 4],
    prev_faders: [u16; 4],
    initialized: bool,
}

impl Default for F1InputDecoder {
    fn default() -> Self {
        Self {
            prev_buttons: [0; 4],
            prev_encoder: None,
            prev_knobs: [2048; 4],
            prev_faders: [0; 4],
            initialized: false,
        }
    }
}

impl F1InputDecoder {
    /// Parse a 22-byte Kontrol F1 HID Input Report (`report[0] == 0x01`).
    ///
    /// Byte layout (NI Traktor Kontrol F1):
    /// - `report[0]`: Report ID `0x01`
    /// - `report[1..3]`: 16 RGB pad buttons (2 bytes, row-major 4x4)
    /// - `report[3]`: Control buttons (bit 7 Shift, bit 6 Reverse, bit 5 Type, bit 4 Size,
    ///                bit 3 Browse Push, bit 2 Quant, bit 1 Sync, bit 0 Capture)
    /// - `report[4]`: Bottom Stop/Mute buttons (bits 7..4 -> columns 0..3)
    /// - `report[5]`: Browse rotary encoder counter (wrapping u8)
    /// - `report[6..14]`: 4× 12-bit rotary filter knobs (LE u16, 0..4095)
    /// - `report[14..22]`: 4× 12-bit vertical faders (LE u16, 0..4095)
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

        if !self.initialized {
            self.prev_buttons = btns;
            self.prev_encoder = Some(enc);
            self.prev_knobs = knobs;
            self.prev_faders = faders;
            self.initialized = true;
            return events;
        }

        // Shift state (report[3] bit 7)
        unit.shift_held = (btns[2] & 0x80) != 0;

        // Rising edge helper for buttons
        let pressed = |byte_idx: usize, mask: u8| -> bool {
            (btns[byte_idx] & mask) != 0 && (self.prev_buttons[byte_idx] & mask) == 0
        };

        // Browse Push OR Shift + Reverse toggles Deck A<->C / B<->D
        if pressed(2, 0x08) || (unit.shift_held && pressed(2, 0x40)) {
            unit.toggle_deck();
            events.push(F1Event::DeckToggled {
                deck: unit.active_deck(),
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

        // Quant / Sync / Capture buttons
        if pressed(2, 0x04) {
            events.push(F1Event::QuantToggle);
        }
        if pressed(2, 0x02) {
            events.push(F1Event::SyncToggle {
                deck: unit.active_deck(),
            });
        }
        if pressed(2, 0x01) {
            events.push(F1Event::CaptureScene);
        }

        // 16 RGB Pads (row 0..3, col 0..3)
        let pad_bits = u16::from_le_bytes([btns[0], btns[1]]);
        let prev_pad_bits = u16::from_le_bytes([self.prev_buttons[0], self.prev_buttons[1]]);
        let rising_pads = pad_bits & !prev_pad_bits;
        if rising_pads != 0 {
            for pad_idx in 0..16usize {
                if (rising_pads & (1u16 << pad_idx)) != 0 {
                    let row = pad_idx / 4;
                    let col = pad_idx % 4;
                    if let Some(stem) = StemType::from_index(col) {
                        let slot = (unit.bank as usize) * 4 + row;
                        events.push(F1Event::PadPressed {
                            deck: unit.active_deck(),
                            stem,
                            slot,
                        });
                    }
                }
            }
        }

        // 4 Stop/Mute buttons (report[4] bits 7..4 -> columns 0..3)
        for col in 0..4usize {
            let mask = 1u8 << (7 - col);
            if pressed(3, mask) {
                if let Some(stem) = StemType::from_index(col) {
                    events.push(F1Event::ColumnMuteToggle {
                        deck: unit.active_deck(),
                        stem,
                    });
                }
            }
        }

        // 4 Rotary Filter Knobs (-1.0..+1.0 with deadzone)
        for col in 0..4usize {
            if knobs[col].abs_diff(self.prev_knobs[col]) >= 12 {
                if let Some(stem) = StemType::from_index(col) {
                    let norm = (knobs[col] as f32 / 4095.0) * 2.0 - 1.0;
                    events.push(F1Event::ColumnFilter {
                        deck: unit.active_deck(),
                        stem,
                        value: norm.clamp(-1.0, 1.0),
                    });
                }
                self.prev_knobs[col] = knobs[col];
            }
        }

        // 4 Vertical Volume Faders (0.0..1.0)
        for col in 0..4usize {
            if faders[col].abs_diff(self.prev_faders[col]) >= 12 {
                if let Some(stem) = StemType::from_index(col) {
                    let norm = (faders[col] as f32 / 4095.0).clamp(0.0, 1.0);
                    events.push(F1Event::ColumnVolume {
                        deck: unit.active_deck(),
                        stem,
                        value: norm,
                    });
                }
                self.prev_faders[col] = faders[col];
            }
        }

        self.prev_buttons = btns;
        self.prev_encoder = Some(enc);
        events
    }
}

/// 7-segment display bitmask encoding for Deck letters (`A`, `B`, `C`, `D`) and Bank (`1`, `2`).
/// Bits: `[a, b, c, d, e, f, g, dp]`.
pub fn seven_segment_glyph(ch: char, dot: bool) -> [u8; 8] {
    let segs: [u8; 7] = match ch {
        'A' => [1, 1, 1, 0, 1, 1, 1],
        'B' | 'b' => [0, 0, 1, 1, 1, 1, 1],
        'C' => [1, 0, 0, 1, 1, 1, 0],
        'D' | 'd' => [0, 1, 1, 1, 1, 0, 1],
        '1' => [0, 1, 1, 0, 0, 0, 0],
        '2' => [1, 1, 0, 1, 1, 0, 1],
        _ => [0; 7],
    };
    let on = 0x7F_u8;
    [
        if segs[0] != 0 { on } else { 0 },
        if segs[1] != 0 { on } else { 0 },
        if segs[2] != 0 { on } else { 0 },
        if segs[3] != 0 { on } else { 0 },
        if segs[4] != 0 { on } else { 0 },
        if segs[5] != 0 { on } else { 0 },
        if segs[6] != 0 { on } else { 0 },
        if dot { on } else { 0 },
    ]
}

/// Stem RGB color palette (0..=127 7-bit LED brightness per channel).
pub const fn stem_led_rgb(stem: StemType) -> (u8, u8, u8) {
    match stem {
        StemType::Drums => (20, 72, 127),  // Blue
        StemType::Bass => (10, 118, 102),  // Teal
        StemType::Melody => (127, 82, 8),  // Amber
        StemType::Vocals => (98, 28, 127), // Purple
    }
}

/// Build the 81-byte Kontrol F1 HID Output Report (`0x80`) driving:
/// - 7-segment display (`A.`/`C.`/`B.`/`D.` + Bank `1`/`2`)
/// - 16 RGB Pads (dim = loaded, bright = playing, blinking = queued)
/// - Quant / Sync / Capture / Stop-Mute button LEDs
pub fn build_f1_led_report(
    unit: &KontrolF1UnitState,
    deck: &DeckSnapshot,
    quantize_active: bool,
    blink_on: bool,
) -> [u8; 81] {
    let mut out = [0u8; 81];
    out[0] = 0x80; // Kontrol F1 LED report ID

    // Bytes 1..9: Left 7-segment digit = Active Deck ('A.'/'B.'/'C.'/'D.')
    let deck_char = unit.active_deck().label().chars().next().unwrap_or('A');
    let left_digit = seven_segment_glyph(deck_char, true);
    out[1..9].copy_from_slice(&left_digit);

    // Bytes 9..17: Right 7-segment digit = Bank ('1' or '2')
    let bank_char = if unit.bank == 0 { '1' } else { '2' };
    let right_digit = seven_segment_glyph(bank_char, false);
    out[9..17].copy_from_slice(&right_digit);

    // Bytes 17..25: Control button LEDs (Quant, Sync, Capture, Shift, etc.)
    out[17] = if quantize_active { 0x7F } else { 0x10 };
    out[18] = if deck.sync { 0x7F } else { 0x10 };
    out[19] = 0x20; // Capture ready dim glow
    out[20] = if unit.shift_held { 0x7F } else { 0x08 };

    // Bytes 25..73: 16 RGB Pads (3 bytes per pad in Kontrol F1 BRG order: [B, R, G])
    let base_slot = (unit.bank as usize) * 4;
    for row in 0..4usize {
        for col in 0..4usize {
            let pad_idx = row * 4 + col;
            let offset = 25 + pad_idx * 3;
            let col_snap = &deck.columns[col];
            let slot_snap = &col_snap.slots[base_slot + row];
            let (r, g, b) = stem_led_rgb(col_snap.stem_type);

            let scale: f32 = match slot_snap.state {
                SlotState::Empty => 0.0,
                SlotState::Loaded => 0.22,
                SlotState::Playing => 1.0,
                SlotState::Queued => {
                    if blink_on {
                        1.0
                    } else {
                        0.15
                    }
                }
            };

            out[offset] = ((b as f32) * scale).round() as u8;
            out[offset + 1] = ((r as f32) * scale).round() as u8;
            out[offset + 2] = ((g as f32) * scale).round() as u8;
        }
    }

    // Bytes 73..81: 4 Stop/Mute button LEDs (2 bytes per button on F1 hardware)
    for col in 0..4usize {
        let off = 73 + col * 2;
        let muted = deck.columns[col].muted;
        let active = deck.columns[col].active_slot.is_some();
        out[off] = if muted {
            0x7F
        } else if active {
            0x28
        } else {
            0x06
        };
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
                volume: 0.9,
                filter: 0.0,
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
            volume: 1.0,
            trim: 0.5,
            eq_low: 0.5,
            eq_mid: 0.5,
            eq_high: 0.5,
            filter: 0.0,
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
    fn f1_input_decodes_pads_bank_deck_fader_and_filter() {
        let mut unit = KontrolF1UnitState::new("F1-SN001".into(), F1DeckPair::AC);
        let mut dec = F1InputDecoder::default();

        // Initial baseline report
        let mut rep = [0u8; 22];
        rep[0] = 0x01;
        assert!(dec.decode(&rep, &mut unit).is_empty());

        // Press Pad (row=1, col=2 => Melody slot 1), turn encoder +1 (Bank 2), move fader 0 to full
        rep[1] = 1u8 << (1 * 4 + 2);
        rep[5] = 1; // encoder +1 -> bank 1
        let fader0 = 4095u16.to_le_bytes();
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
            slot: 5
        }));
        assert!(events.iter().any(|e| matches!(
            e,
            F1Event::ColumnVolume {
                deck: DeckId::A,
                stem: StemType::Drums,
                value
            } if *value > 0.99
        )));
    }

    #[test]
    fn f1_led_report_encodes_7seg_and_queued_blink() {
        let unit = KontrolF1UnitState::new("F1-SN001".into(), F1DeckPair::AC);
        let deck = dummy_deck(DeckId::A);

        let r_on = build_f1_led_report(&unit, &deck, true, true);
        let r_off = build_f1_led_report(&unit, &deck, true, false);

        assert_eq!(r_on[0], 0x80);
        // Dot on left digit ('A.') is lit
        assert_eq!(r_on[8], 0x7F);
        // Playing Drums slot 0 (pad 0, offset 25) is bright Blue (B=127)
        assert_eq!(r_on[25], 127);
        // Queued Drums slot 1 (pad 4, offset 25 + 4*3 = 37) blinks between bright and dim!
        assert!(r_on[37] > r_off[37]);
        // Empty slot 3 (pad 12, offset 25 + 12*3 = 61) is off
        assert_eq!(r_on[61], 0);
    }
}
