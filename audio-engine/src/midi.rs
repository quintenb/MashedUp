//! Generic MIDI-Learn Engine + Bundled **Pioneer DDJ-FLX10** Mapping Preset.

use serde::{Deserialize, Serialize};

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
    /// Continuous 0..127 mapped to `0.0..=1.0` (or `-1.0..=+1.0` for bipolar controls).
    Absolute,
    /// Toggle boolean state on value > 0.
    Toggle,
    /// One-shot trigger on value > 0 (e.g. Global Mashup Scene pad).
    Trigger,
}

/// Every controllable target exposed to MIDI-Learn and the Pioneer DDJ-FLX10 preset.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MidiTarget {
    LaneVolume { lane: usize },
    LaneFilter { lane: usize },
    LaneColorFxNext { lane: usize },
    LaneMute { lane: usize },
    LaneCue { lane: usize },
    LaneStop { lane: usize },
    FxUnitToggle { unit: usize },
    FxUnitWet { unit: usize },
    FxUnitParam { unit: usize },
    FxUnitKindNext { unit: usize },
    FxUnitBeatDivNext { unit: usize },
    MasterTempo,
    CueMix,
    PlayPause,
    StopAll,
    TriggerScene { scene_index: usize },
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

/// Bundled **Pioneer DDJ-FLX10** MIDI preset for the Unified Sample Bank:
/// - Channels 1–4 Faders (Ch 0..3 -> Lanes 1–4), Color FX Filter, Headphone Cue
/// - Master Tempo, Headphone Cue/Master Mix
/// - Performance Pads 1–8 (Ch 7, Notes 0x00..0x07) -> Global Mashup Scenes 1–8
pub fn ddj_flx10_default_preset() -> Vec<MidiBinding> {
    let mut bindings = Vec::new();

    for lane in 0..4usize {
        let ch = lane as u8;
        let lane_num = lane + 1;
        bindings.push(MidiBinding {
            id: format!("flx10_vol_l{lane_num}"),
            label: format!("FLX10 Ch {lane_num} Volume (Lane {lane_num})"),
            channel: ch,
            kind: MidiMessageKind::ControlChange,
            number: 0x13, // Pioneer channel fader MSB
            mode: MidiBindingMode::Absolute,
            target: MidiTarget::LaneVolume { lane },
        });
        bindings.push(MidiBinding {
            id: format!("flx10_filter_l{lane_num}"),
            label: format!("FLX10 Ch {lane_num} Color FX / Filter (Lane {lane_num})"),
            channel: 0x06,
            kind: MidiMessageKind::ControlChange,
            number: 0x17 + lane as u8,
            mode: MidiBindingMode::Absolute,
            target: MidiTarget::LaneFilter { lane },
        });
        bindings.push(MidiBinding {
            id: format!("flx10_cue_l{lane_num}"),
            label: format!("FLX10 Ch {lane_num} Headphone Cue (Lane {lane_num})"),
            channel: ch,
            kind: MidiMessageKind::NoteOn,
            number: 0x54,
            mode: MidiBindingMode::Toggle,
            target: MidiTarget::LaneCue { lane },
        });
    }

    // Master section
    bindings.push(MidiBinding {
        id: "flx10_tempo".into(),
        label: "FLX10 Master Tempo".into(),
        channel: 0x00,
        kind: MidiMessageKind::ControlChange,
        number: 0x00,
        mode: MidiBindingMode::Absolute,
        target: MidiTarget::MasterTempo,
    });
    bindings.push(MidiBinding {
        id: "flx10_cue_mix".into(),
        label: "FLX10 Headphone Mixing".into(),
        channel: 0x06,
        kind: MidiMessageKind::ControlChange,
        number: 0x0C,
        mode: MidiBindingMode::Absolute,
        target: MidiTarget::CueMix,
    });

    // Performance Pads 1..8 -> Global Mashup Scenes 1..8
    for scene_idx in 0..8usize {
        bindings.push(MidiBinding {
            id: format!("flx10_scene_{}", scene_idx + 1),
            label: format!(
                "FLX10 Pad {} -> Global Scene {}",
                scene_idx + 1,
                scene_idx + 1
            ),
            channel: 0x07,
            kind: MidiMessageKind::NoteOn,
            number: scene_idx as u8,
            mode: MidiBindingMode::Trigger,
            target: MidiTarget::TriggerScene {
                scene_index: scene_idx,
            },
        });
    }

    bindings
}

/// Stateful generic MIDI-Learn mapper that can learn any target on the fly.
#[derive(Debug, Clone)]
pub struct MidiLearnMapper {
    pub bindings: Vec<MidiBinding>,
    pub learning_target: Option<(MidiTarget, String)>,
}

impl Default for MidiLearnMapper {
    fn default() -> Self {
        Self {
            bindings: ddj_flx10_default_preset(),
            learning_target: None,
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

        // If MIDI-Learn is armed, capture this control immediately!
        if let Some((target, label)) = self.learning_target.take() {
            let mode = match msg.kind {
                MidiMessageKind::ControlChange => MidiBindingMode::Absolute,
                MidiMessageKind::NoteOn => match target {
                    MidiTarget::TriggerScene { .. }
                    | MidiTarget::LaneStop { .. }
                    | MidiTarget::StopAll => MidiBindingMode::Trigger,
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

        // Otherwise dispatch against active bindings
        if let Some(binding) = self.bindings.iter().find(|b| {
            b.channel == msg.channel && b.kind == msg.kind && b.number == msg.number
        }) {
            let norm = (msg.value as f32 / 127.0).clamp(0.0, 1.0);
            return MidiDispatch::Control {
                target: binding.target.clone(),
                value: norm,
            };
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

    #[test]
    fn ddj_flx10_preset_maps_lanes_and_scenes() {
        let mut mapper = MidiLearnMapper::default();
        // Ch 2 Volume Fader (MIDI ch 1, CC 0x13, val 100) -> Lane 2 (index 1) Volume
        let res = mapper.handle_bytes(&[0xB1, 0x13, 100]);
        assert!(matches!(
            res,
            MidiDispatch::Control {
                target: MidiTarget::LaneVolume { lane: 1 },
                value
            } if (value - 100.0 / 127.0).abs() < 1e-4
        ));

        // Performance Pad 3 (MIDI ch 7, NoteOn 0x02, vel 127) -> Global Scene 2 (0-based)
        let pad = mapper.handle_bytes(&[0x97, 0x02, 127]);
        assert_eq!(
            pad,
            MidiDispatch::Control {
                target: MidiTarget::TriggerScene { scene_index: 2 },
                value: 1.0
            }
        );
    }

    #[test]
    fn midi_learn_captures_and_dispatches_custom_control() {
        let mut mapper = MidiLearnMapper::default();
        mapper.arm_learn(
            MidiTarget::LaneFilter { lane: 7 },
            "Custom Knob -> Lane 8 Filter".into(),
        );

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
}
