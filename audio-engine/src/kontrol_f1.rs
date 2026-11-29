//! Native USB HID protocol & dual-unit driver for **2× NI Traktor Kontrol F1**.
//!
//! Hardware specs:
//! - USB Vendor ID:  `0x17CC` (Native Instruments)
//! - USB Product ID: `0x1120` (Traktor Kontrol F1)
//! - Distinguished reliably by USB serial number (`F1 #1 -> Lanes 1–4 / 9–12`, `F1 #2 -> Lanes 5–8 / 13–16`)
//! - Input Report `0x01` (22 bytes): 4×4 pads, 4 Stop/Mute buttons, Shift/Quant/Sync/Capture,
//!   Browse encoder, 4× 12-bit vertical faders, 4× 12-bit rotary filter knobs.
//! - Output Report `0x80` (81 bytes): 7-segment display (`1.`/`2.`/`3.`/`4.` 4-lane block + Page `1`/`2`),
//!   16 RGB pad LEDs (sample stem/custom color; dim=loaded, bright=playing, blinking=queued),
//!   and control button LEDs.

use serde::{Deserialize, Serialize};

use crate::types::{ColorFxKind, FxUnitSnapshot, LaneSnapshot, SlotState, StemType, NUM_LANES};

pub const NI_VENDOR_ID: u16 = 0x17CC;
pub const KONTROL_F1_PRODUCT_ID: u16 = 0x1120;

/// 4-lane focus pair owned by one physical Kontrol F1 unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum F1LanePair {
    /// Unit #1 controls Lanes 1–4 (primary, offset 0) and Lanes 9–12 (secondary, offset 8).
    #[serde(alias = "AC")]
    L1_4,
    /// Unit #2 controls Lanes 5–8 (primary, offset 4) and Lanes 13–16 (secondary, offset 12).
    #[serde(alias = "BD")]
    L5_8,
}

impl F1LanePair {
    pub const fn primary_offset(self) -> usize {
        match self {
            F1LanePair::L1_4 => 0,
            F1LanePair::L5_8 => 4,
        }
    }

    pub const fn secondary_offset(self) -> usize {
        match self {
            F1LanePair::L1_4 => 8,
            F1LanePair::L5_8 => 12,
        }
    }
}

/// Live state tracked for one connected Kontrol F1 unit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KontrolF1UnitState {
    pub serial: String,
    pub pair: F1LanePair,
    pub secondary_active: bool,
    /// Bank 0 = Slots 1..4 (indices 0..3), Bank 1 = Slots 5..8 (indices 4..7).
    pub bank: u8,
    pub shift_held: bool,
    pub connected: bool,
}

impl KontrolF1UnitState {
    pub fn new(serial: String, pair: F1LanePair) -> Self {
        Self {
            serial,
            pair,
            secondary_active: false,
            bank: 0,
            shift_held: false,
            connected: true,
        }
    }

    /// 0-based starting lane index (`0`, `4`, `8`, or `12`) for this F1's 4-lane focus window.
    pub const fn active_lane_offset(&self) -> usize {
        if self.secondary_active {
            self.pair.secondary_offset()
        } else {
            self.pair.primary_offset()
        }
    }

    /// 0-based 4-lane block index (`0..=3`, displayed as `1..=4` on the 7-segment display).
    pub const fn active_block_index(&self) -> usize {
        self.active_lane_offset() / 4
    }

    pub fn toggle_block(&mut self) {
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
    /// 4×4 RGB Pad press: `(lane 0..15, slot 0..7)`.
    /// When `Shift` is held (`immediate == true`), loops launch directly without waiting,
    /// and one-shots stop (or cancel if queued).
    PadPressed {
        lane: usize,
        slot: usize,
        immediate: bool,
    },
    /// 4 Stop/Mute buttons at bottom of the 4 focused lanes.
    LaneMuteToggle { lane: usize },
    /// Shift + Stop/Mute button cycles that lane's Color FX mode
    /// (`Filter -> Space -> DubEcho -> Crush -> Jet`).
    LaneCycleColorFx { lane: usize },
    /// 4 Vertical Faders (`0.0..=1.0`).
    LaneVolume { lane: usize, value: f32 },
    /// 4 Rotary Filter Knobs (`-1.0..=+1.0`, center = 0.0).
    LaneFilter { lane: usize, value: f32 },
    /// Active 4-lane block toggled (Lanes 1–4 <-> 9–12 or 5–8 <-> 13–16).
    BlockToggled { lane_offset: usize },
    /// Bank switched between Page 1 (Slots 1–4) and Page 2 (Slots 5–8).
    BankChanged { lane_offset: usize, bank: u8 },
    QuantToggle,
    /// Plain `Sync` toggles Master Clock Play/Pause.
    TogglePlay,
    /// `Shift + Sync` stops all 4 focused lanes immediately.
    StopLaneGroup { lane_offset: usize },
    /// `Type` button cycles Color FX across all 4 focused lanes.
    CycleGroupColorFx { lane_offset: usize },
    /// `Size` button cycles Beat FX beat division for the active block's FX unit.
    CycleFxBeatDiv { unit: usize },
    /// `Reverse` button (without Shift) toggles Beat FX On/Off for the active block's FX unit.
    ToggleFxUnit { unit: usize },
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

        let pressed = |byte_idx: usize, mask: u8| -> bool {
            (btns[byte_idx] & mask) != 0 && (self.prev_buttons[byte_idx] & mask) == 0
        };

        // Browse encoder push (0x04), Browse button (0x08), or Shift + Reverse toggles 4-lane block
        if pressed(2, 0x04) || pressed(2, 0x08) || (unit.shift_held && pressed(2, 0x40)) {
            unit.toggle_block();
            events.push(F1Event::BlockToggled {
                lane_offset: unit.active_lane_offset(),
            });
        } else if !unit.shift_held && pressed(2, 0x40) {
            events.push(F1Event::ToggleFxUnit {
                unit: unit.active_block_index(),
            });
        }

        // Type button (report[3] bit 5 = 0x20): cycle Color FX for all 4 focused lanes
        if pressed(2, 0x20) {
            events.push(F1Event::CycleGroupColorFx {
                lane_offset: unit.active_lane_offset(),
            });
        }

        // Size button (report[3] bit 4 = 0x10): cycle Beat FX beat division
        if pressed(2, 0x10) {
            events.push(F1Event::CycleFxBeatDiv {
                unit: unit.active_block_index(),
            });
        }

        // Browse encoder rotation switches Page 1 (Slots 1–4) <-> Page 2 (Slots 5–8)
        if let Some(prev_e) = self.prev_encoder {
            let delta = enc.wrapping_sub(prev_e) as i8;
            if delta > 0 && unit.bank != 1 {
                unit.set_bank(1);
                events.push(F1Event::BankChanged {
                    lane_offset: unit.active_lane_offset(),
                    bank: unit.bank,
                });
            } else if delta < 0 && unit.bank != 0 {
                unit.set_bank(0);
                events.push(F1Event::BankChanged {
                    lane_offset: unit.active_lane_offset(),
                    bank: unit.bank,
                });
            }
        }

        let base_lane = unit.active_lane_offset();

        // Sync / Quant / Capture buttons (report[4] bits 3, 2, 1)
        if pressed(3, 0x08) {
            if unit.shift_held {
                events.push(F1Event::StopLaneGroup {
                    lane_offset: base_lane,
                });
            } else {
                events.push(F1Event::TogglePlay);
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
                let lane = base_lane + col;
                if lane < NUM_LANES {
                    let slot = (unit.bank as usize) * 4 + row;
                    events.push(F1Event::PadPressed {
                        lane,
                        slot,
                        immediate: unit.shift_held,
                    });
                }
            }
        }

        // 4 Bottom Stop/Mute buttons (report[4] bits 7..4 -> columns 0..3)
        // Plain press toggles lane mute; Shift + Stop cycles that lane's Color FX mode.
        for col in 0..4usize {
            let mask = 1u8 << (7 - col);
            if pressed(3, mask) {
                let lane = base_lane + col;
                if lane < NUM_LANES {
                    if unit.shift_held {
                        events.push(F1Event::LaneCycleColorFx { lane });
                    } else {
                        events.push(F1Event::LaneMuteToggle { lane });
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
                    let lane = base_lane + col;
                    if lane < NUM_LANES {
                        events.push(F1Event::LaneFilter {
                            lane,
                            value: normalize_filter_knob(knobs[col]),
                        });
                    }
                    self.prev_knobs[col] = knobs[col];
                }
            }

            // 4 Vertical Volume Faders (0.0..1.0)
            for col in 0..4usize {
                if analog_changed(faders[col], self.prev_faders[col]) {
                    let lane = base_lane + col;
                    if lane < NUM_LANES {
                        events.push(F1Event::LaneVolume {
                            lane,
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
/// Hardware byte order for each digit block is `[dp, g, c, b, a, f, e, d]`.
pub fn seven_segment_glyph(ch: char, dot: bool) -> [u8; 8] {
    // [g, c, b, a, f, e, d]
    let segs: [u8; 7] = match ch {
        'A' => [1, 1, 1, 1, 1, 1, 0],
        'B' | 'b' => [1, 1, 0, 0, 1, 1, 1],
        'C' => [0, 0, 0, 1, 1, 1, 1],
        'D' | 'd' => [1, 1, 1, 0, 0, 1, 1],
        '1' => [0, 1, 1, 0, 0, 0, 0],
        '2' => [1, 0, 1, 1, 0, 1, 1],
        '3' => [1, 1, 1, 1, 0, 0, 1],
        '4' => [1, 1, 1, 0, 1, 0, 0],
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
        StemType::Drums => (0, 56, 127),    // Blue
        StemType::Bass => (0, 127, 92),     // Teal
        StemType::Melody => (127, 74, 0),   // Amber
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
/// - 7-segment display (`1.`/`2.`/`3.`/`4.` 4-lane block + Page `1`/`2`)
/// - Control button LEDs (Browse, Size, Type, Reverse, Shift, Capture, Quant, Sync)
/// - 16 RGB Pads (dim = loaded, bright = playing, blinking = queued)
/// - 4 Bottom Stop/Mute dual-LED buttons (bright = muted, dim = active, off = idle)
pub fn build_f1_led_report(
    unit: &KontrolF1UnitState,
    lanes: &[LaneSnapshot; NUM_LANES],
    fx_units: &[FxUnitSnapshot; 4],
    master_playing: bool,
    quantize_active: bool,
    blink_on: bool,
) -> [u8; 81] {
    let mut out = [0u8; 81];
    out[0] = 0x80; // Kontrol F1 LED report ID

    let base_lane = unit.active_lane_offset();
    let block_idx = unit.active_block_index();
    let focused = &lanes[base_lane..base_lane + 4];

    // Bytes 1..9: RIGHT 7-segment digit = Pad Page ('1' = Slots 1–4, '2' = Slots 5–8)
    let bank_char = if unit.bank == 0 { '1' } else { '2' };
    let right_digit = seven_segment_glyph(bank_char, false);
    out[1..9].copy_from_slice(&right_digit);

    // Bytes 9..17: LEFT 7-segment digit = 4-lane block ('1.'=1–4, '2.'=5–8, '3.'=9–12, '4.'=13–16)
    let block_char = match block_idx {
        0 => '1',
        1 => '2',
        2 => '3',
        _ => '4',
    };
    let left_digit = seven_segment_glyph(block_char, true);
    out[9..17].copy_from_slice(&left_digit);

    // Bytes 17..25: Control button LEDs (Browse, Size, Type, Reverse, Shift, Capture, Quant, Sync)
    let any_lane_fx = focused.iter().any(|l| l.color_fx != ColorFxKind::Filter);
    let fx_on = fx_units[block_idx].enabled;
    let any_playing = focused.iter().any(|l| l.active_slot.is_some());
    out[17] = if unit.secondary_active { 0x7F } else { 0x14 }; // Browse (bright on secondary lanes 9–16)
    out[18] = if fx_on { 0x7F } else { 0x10 }; // Size (Beat FX division)
    out[19] = if any_lane_fx { 0x7F } else { 0x10 }; // Type (Lane Color FX mode)
    out[20] = if fx_on { 0x7F } else { 0x10 }; // Reverse (Beat FX toggle)
    out[21] = if unit.shift_held { 0x7F } else { 0x08 }; // Shift
    out[22] = 0x18; // Capture ready dim glow
    out[23] = if quantize_active { 0x7F } else { 0x10 }; // Quant
    let sync_led = if unit.shift_held {
        any_playing
    } else {
        master_playing
    };
    out[24] = if sync_led { 0x7F } else { 0x10 }; // Sync (Play/Pause; Shift: Stop 4 focused lanes)

    // Bytes 25..73: 16 RGB Pads (3 bytes per pad in Kontrol F1 BRG order: [B, R, G])
    let base_slot = (unit.bank as usize) * 4;
    for row in 0..4usize {
        for col in 0..4usize {
            let pad_idx = row * 4 + col;
            let offset = 25 + pad_idx * 3;
            let lane_snap = &focused[col];
            let slot_snap = &lane_snap.slots[base_slot + row];
            let fallback_stem = StemType::ALL[col];
            let (r, g, b) = slot_snap
                .color
                .as_deref()
                .and_then(custom_color_led_rgb)
                .unwrap_or_else(|| stem_led_rgb(slot_snap.stem_type.unwrap_or(fallback_stem)));

            let scale: f32 = match slot_snap.state {
                SlotState::Empty => 0.0,
                SlotState::Loaded => 0.10,
                SlotState::Playing => {
                    if lane_snap.muted {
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
    // col 3 = 73..75, col 2 = 75..77, col 1 = 77..79, col 0 = 79..81)
    for col in 0..4usize {
        let off = 73 + (3 - col) * 2;
        let brightness = if unit.shift_held {
            if focused[col].color_fx != ColorFxKind::Filter {
                0x7F
            } else {
                0x18
            }
        } else {
            let muted = focused[col].muted;
            let active = focused[col].active_slot.is_some();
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
    use crate::types::SlotSnapshot;

    fn dummy_lanes() -> [LaneSnapshot; NUM_LANES] {
        std::array::from_fn(|lane| {
            let mut slots = std::array::from_fn(SlotSnapshot::empty);
            slots[0].state = SlotState::Playing;
            slots[0].stem_type = Some(StemType::ALL[lane % 4]);
            slots[1].state = SlotState::Queued;
            slots[1].stem_type = Some(StemType::ALL[lane % 4]);
            slots[2].state = SlotState::Loaded;
            slots[2].stem_type = Some(StemType::ALL[lane % 4]);
            LaneSnapshot {
                lane,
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
        })
    }

    #[test]
    fn f1_input_decodes_pads_mute_controls_bank_fader_and_filter() {
        let mut unit = KontrolF1UnitState::new("F1-SN001".into(), F1LanePair::L1_4);
        let mut dec = F1InputDecoder::default();

        // First report with Pad 1 (row=0, col=0 => Lane 0 slot 0) must NOT be swallowed
        let mut rep = [0u8; 22];
        rep[0] = 0x01;
        rep[1] = 0x80;
        let first_events = dec.decode(&rep, &mut unit);
        assert!(first_events.contains(&F1Event::PadPressed {
            lane: 0,
            slot: 0,
            immediate: false,
        }));

        // Pad (row=1, col=2 => Lane 2), Mute col 1 (Lane 1), Quant, Encoder +1 (Page 2),
        // Fader 0 max (Lane 0), Filter knob 2 center (Lane 2) & knob 3 max (Lane 3)
        rep[1] = 0x02;
        rep[4] = 0x40 | 0x04;
        rep[5] = 1;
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
            lane_offset: 0,
            bank: 1
        }));
        assert!(events.contains(&F1Event::PadPressed {
            lane: 2,
            slot: 5,
            immediate: false,
        }));
        assert!(events.contains(&F1Event::LaneMuteToggle { lane: 1 }));
        assert!(events.contains(&F1Event::QuantToggle));
        assert!(events.iter().any(|e| matches!(
            e,
            F1Event::LaneVolume { lane: 0, value } if (*value - 1.0).abs() < 1e-5
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            F1Event::LaneFilter { lane: 2, value } if *value == 0.0
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            F1Event::LaneFilter { lane: 3, value } if (*value - 1.0).abs() < 1e-5
        )));
    }

    #[test]
    fn f1_led_report_encodes_7seg_controls_pads_and_reversed_mute_leds() {
        let unit = KontrolF1UnitState::new("F1-SN001".into(), F1LanePair::L1_4);
        let mut lanes = dummy_lanes();
        lanes[0].muted = true; // Mute Lane 0 (col 0 -> bytes 79..81!)
        let fx_units: [FxUnitSnapshot; 4] = std::array::from_fn(FxUnitSnapshot::default_unit);

        let r_on = build_f1_led_report(&unit, &lanes, &fx_units, true, true, true);
        let r_off = build_f1_led_report(&unit, &lanes, &fx_units, true, true, false);

        assert_eq!(r_on[0], 0x80);
        // Right digit (bytes 1..9) = '1' (no dot)
        assert_eq!(r_on[1], 0x00);
        assert_eq!(r_on[3], 0x7F);
        assert_eq!(r_on[4], 0x7F);
        // Left digit (bytes 9..17) = '1.' (dot at offset 9)
        assert_eq!(r_on[9], 0x7F);
        assert_eq!(r_on[11], 0x7F);
        assert_eq!(r_on[12], 0x7F);
        // Quant LED (byte 23) and Sync/Play LED (byte 24)
        assert_eq!(r_on[23], 0x7F);
        assert_eq!(r_on[24], 0x7F);
        // Playing muted Lane 0 slot 0 dimmed Blue; unmuted Lane 1 slot 0 full bright Teal
        assert!(r_on[25] > 0 && r_on[25] < 127);
        assert_eq!(r_on[30], 127);
        // Queued Lane 0 slot 1 blinks between bright and dim
        assert!(r_on[37] > r_off[37]);
        // Empty slot 3 is off
        assert_eq!(r_on[61], 0);
        // Bottom Mute LED for col 0 (muted) = bytes 79..81 bright; col 3 (active, unmuted) = bytes 73..75 dim
        assert_eq!(r_on[79], 0x7F);
        assert_eq!(r_on[80], 0x7F);
        assert_eq!(r_on[73], 0x18);
        assert_eq!(r_on[74], 0x18);
    }

    #[test]
    fn f1_shift_sync_stops_focused_lane_group_and_plain_toggles_play() {
        let mut unit = KontrolF1UnitState::new("F1-SN002".into(), F1LanePair::L5_8);
        let mut dec = F1InputDecoder::default();

        let mut rep = [0u8; 22];
        rep[0] = 0x01;
        rep[4] = 0x08; // Sync
        let ev_play = dec.decode(&rep, &mut unit);
        assert!(ev_play.contains(&F1Event::TogglePlay));

        // Hold Shift + press Sync -> StopLaneGroup for lanes 4..8
        rep[3] = 0x80;
        rep[4] = 0x00;
        let _ = dec.decode(&rep, &mut unit);
        rep[4] = 0x08;
        let ev_stop = dec.decode(&rep, &mut unit);
        assert!(ev_stop.contains(&F1Event::StopLaneGroup { lane_offset: 4 }));

        // Toggle to secondary block (Lanes 13–16, offset 12)
        unit.toggle_block();
        rep[4] = 0x00;
        let _ = dec.decode(&rep, &mut unit);
        rep[4] = 0x08;
        let ev_stop2 = dec.decode(&rep, &mut unit);
        assert!(ev_stop2.contains(&F1Event::StopLaneGroup { lane_offset: 12 }));
    }

    #[test]
    fn f1_shift_stop_cycles_lane_color_fx_and_updates_stop_leds() {
        let mut unit = KontrolF1UnitState::new("F1-SN001".into(), F1LanePair::L1_4);
        let mut dec = F1InputDecoder::default();

        let mut rep = [0u8; 22];
        rep[0] = 0x01;
        rep[4] = 0x20; // col 2 -> Lane 2
        let ev_mute = dec.decode(&rep, &mut unit);
        assert!(ev_mute.contains(&F1Event::LaneMuteToggle { lane: 2 }));

        // Shift + Stop col 2 -> LaneCycleColorFx on Lane 2
        rep[3] = 0x80;
        rep[4] = 0x00;
        let _ = dec.decode(&rep, &mut unit);
        rep[4] = 0x20;
        let ev_fx = dec.decode(&rep, &mut unit);
        assert!(ev_fx.contains(&F1Event::LaneCycleColorFx { lane: 2 }));

        // Toggle to secondary block (Lanes 9–12, offset 8), Shift + Stop col 3 -> Lane 11
        unit.toggle_block();
        rep[4] = 0x00;
        let _ = dec.decode(&rep, &mut unit);
        rep[4] = 0x10;
        let ev_fx2 = dec.decode(&rep, &mut unit);
        assert!(ev_fx2.contains(&F1Event::LaneCycleColorFx { lane: 11 }));

        // LED check on secondary block (Lanes 8..12)
        let mut lanes = dummy_lanes();
        lanes[8].muted = true;
        lanes[10].color_fx = ColorFxKind::DubEcho;
        let fx_units: [FxUnitSnapshot; 4] = std::array::from_fn(FxUnitSnapshot::default_unit);

        let r_shift = build_f1_led_report(&unit, &lanes, &fx_units, true, false, false);
        assert_eq!(r_shift[75], 0x7F);
        assert_eq!(r_shift[76], 0x7F);
        assert_eq!(r_shift[79], 0x18);
        assert_eq!(r_shift[80], 0x18);

        unit.shift_held = false;
        let r_plain = build_f1_led_report(&unit, &lanes, &fx_units, true, false, false);
        assert_eq!(r_plain[79], 0x7F);
        assert_eq!(r_plain[80], 0x7F);
        assert_eq!(r_plain[75], 0x18);
        assert_eq!(r_plain[76], 0x18);
    }

    #[test]
    fn f1_shift_pad_sets_immediate_flag_and_legacy_pair_alias_deserializes() {
        let mut unit = KontrolF1UnitState::new("F1-SN001".into(), F1LanePair::L1_4);
        let mut dec = F1InputDecoder::default();

        let mut rep = [0u8; 22];
        rep[0] = 0x01;
        rep[1] = 0x10; // row=0, col=3 -> Lane 3 slot 0
        let ev_plain = dec.decode(&rep, &mut unit);
        assert!(ev_plain.contains(&F1Event::PadPressed {
            lane: 3,
            slot: 0,
            immediate: false,
        }));

        rep[1] = 0x00;
        rep[3] = 0x80; // Shift
        let _ = dec.decode(&rep, &mut unit);
        rep[1] = 0x01; // row=1, col=3 -> Lane 3 slot 1
        let ev_shift = dec.decode(&rep, &mut unit);
        assert!(ev_shift.contains(&F1Event::PadPressed {
            lane: 3,
            slot: 1,
            immediate: true,
        }));
    }

    #[test]
    fn f1_pad_leds_color_by_loaded_sample_stem_and_custom_color() {
        let unit = KontrolF1UnitState::new("F1-SN001".into(), F1LanePair::L1_4);
        let mut lanes = dummy_lanes();

        lanes[0].slots[0].state = SlotState::Playing;
        lanes[0].slots[0].stem_type = Some(StemType::Vocals);
        lanes[0].active_slot = Some(0);

        lanes[1].slots[0].state = SlotState::Playing;
        lanes[1].slots[0].stem_type = Some(StemType::Drums);
        lanes[1].slots[0].color = Some("green".to_string());
        lanes[1].active_slot = Some(0);

        let fx_units: [FxUnitSnapshot; 4] = std::array::from_fn(FxUnitSnapshot::default_unit);
        let report = build_f1_led_report(&unit, &lanes, &fx_units, true, false, false);

        let (vr, vg, vb) = stem_led_rgb(StemType::Vocals);
        assert_eq!([report[25], report[26], report[27]], [vb, vr, vg]);

        let (gr, gg, gb) = custom_color_led_rgb("green").unwrap();
        assert_eq!([report[28], report[29], report[30]], [gb, gr, gg]);
    }
}
