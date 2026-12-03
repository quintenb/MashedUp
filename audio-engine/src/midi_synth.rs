//! Real-time zero-allocation polyphonic MIDI synthesizer, 808 drum kit, and sample-accurate
//! beat-synced MIDI loop sequencer for MashedUp MIDI Cards.
//!
//! Real-time invariants:
//! - `BuiltInSynth::process_rt` and `MidiSlotSequencer::advance_block` perform ZERO heap
//!   allocations, ZERO mutex locks, and ZERO syscalls on the CoreAudio callback thread.
//! - Output is guaranteed finite and soft-limited cleanly.

use std::f32::consts::TAU;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::plugin::PluginMidiEvent;
use crate::types::MidiClipPattern;

/// Built-in zero-latency synth & drum kit presets selectable for any MIDI Card alongside AU/VST3 plugins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BuiltInPreset {
    #[default]
    PolySynth,
    SubBass,
    ElectricPiano,
    SawLead,
    Pluck,
    WarmPad,
    Acid303,
    Drums808,
}

/// UI descriptor for a built-in instrument preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuiltInInstrumentInfo {
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub is_drum_kit: bool,
}

impl BuiltInPreset {
    pub const ALL: [BuiltInPreset; 8] = [
        BuiltInPreset::PolySynth,
        BuiltInPreset::SubBass,
        BuiltInPreset::ElectricPiano,
        BuiltInPreset::SawLead,
        BuiltInPreset::Pluck,
        BuiltInPreset::WarmPad,
        BuiltInPreset::Acid303,
        BuiltInPreset::Drums808,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            BuiltInPreset::PolySynth => "builtin:poly_synth",
            BuiltInPreset::SubBass => "builtin:sub_bass",
            BuiltInPreset::ElectricPiano => "builtin:electric_piano",
            BuiltInPreset::SawLead => "builtin:saw_lead",
            BuiltInPreset::Pluck => "builtin:pluck",
            BuiltInPreset::WarmPad => "builtin:warm_pad",
            BuiltInPreset::Acid303 => "builtin:acid_303",
            BuiltInPreset::Drums808 => "builtin:drums_808",
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            BuiltInPreset::PolySynth => "Warm Poly Synth",
            BuiltInPreset::SubBass => "Sub & Reese Bass",
            BuiltInPreset::ElectricPiano => "Electric Piano",
            BuiltInPreset::SawLead => "SuperSaw Lead",
            BuiltInPreset::Pluck => "Synth Pluck",
            BuiltInPreset::WarmPad => "Lush Pad",
            BuiltInPreset::Acid303 => "Acid 303",
            BuiltInPreset::Drums808 => "808 Drum Kit",
        }
    }

    pub const fn category(self) -> &'static str {
        match self {
            BuiltInPreset::PolySynth => "Synth",
            BuiltInPreset::SubBass => "Bass",
            BuiltInPreset::ElectricPiano => "Keys",
            BuiltInPreset::SawLead => "Lead",
            BuiltInPreset::Pluck => "Pluck",
            BuiltInPreset::WarmPad => "Pad",
            BuiltInPreset::Acid303 => "Bass",
            BuiltInPreset::Drums808 => "Drums",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            BuiltInPreset::PolySynth => "Detuned stereo analog poly synth for chords and hooks",
            BuiltInPreset::SubBass => "Punchy sub sine + filtered Reese saw bassline",
            BuiltInPreset::ElectricPiano => "Warm FM tine electric piano with glassy attack",
            BuiltInPreset::SawLead => "Bright stacked supersaw lead for anthemic toplines",
            BuiltInPreset::Pluck => "Snappy resonant house & arp synth pluck",
            BuiltInPreset::WarmPad => "Slow-blooming wide stereo atmospheric pad",
            BuiltInPreset::Acid303 => "Squelchy resonant 303-style acid bass synthesizer",
            BuiltInPreset::Drums808 => "Classic synthesized 808 kick, snare, clap, hats & toms",
        }
    }

    pub const fn is_drum_kit(self) -> bool {
        matches!(self, BuiltInPreset::Drums808)
    }

    pub fn from_instrument_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "builtin:poly_synth" | "poly_synth" => Some(BuiltInPreset::PolySynth),
            "builtin:sub_bass" | "sub_bass" => Some(BuiltInPreset::SubBass),
            "builtin:electric_piano" | "electric_piano" => Some(BuiltInPreset::ElectricPiano),
            "builtin:saw_lead" | "saw_lead" => Some(BuiltInPreset::SawLead),
            "builtin:pluck" | "pluck" => Some(BuiltInPreset::Pluck),
            "builtin:warm_pad" | "warm_pad" => Some(BuiltInPreset::WarmPad),
            "builtin:acid_303" | "acid_303" => Some(BuiltInPreset::Acid303),
            "builtin:drums_808" | "drums_808" => Some(BuiltInPreset::Drums808),
            _ => None,
        }
    }

    pub fn info(self) -> BuiltInInstrumentInfo {
        BuiltInInstrumentInfo {
            id: self.id().to_string(),
            name: self.name().to_string(),
            category: self.category().to_string(),
            description: self.description().to_string(),
            is_drum_kit: self.is_drum_kit(),
        }
    }
}

pub fn list_builtin_instruments() -> Vec<BuiltInInstrumentInfo> {
    BuiltInPreset::ALL.iter().map(|p| p.info()).collect()
}

// ============================================================================
// Built-in Zero-Allocation Polyphonic Synthesizer + 808 Drum Synthesizer
// ============================================================================

const MAX_SYNTH_VOICES: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EnvStage {
    Idle,
    Attack,
    Decay,
    Sustain,
    Release,
}

#[derive(Debug, Clone, Copy)]
struct SynthVoice {
    active: bool,
    preset: BuiltInPreset,
    note: u8,
    velocity: f32,
    age: u64,
    phase1: f32,
    phase2: f32,
    phase3: f32,
    freq: f32,
    amp_stage: EnvStage,
    amp_env: f32,
    filt_env: f32,
    // 2-pole SVF state (L & R for subtle stereo width)
    lp_l: f32,
    bp_l: f32,
    lp_r: f32,
    bp_r: f32,
    pan_l: f32,
    pan_r: f32,
    // Drum helper state
    drum_time: f32,
    drum_kind: u8,
}

impl Default for SynthVoice {
    fn default() -> Self {
        Self {
            active: false,
            preset: BuiltInPreset::PolySynth,
            note: 60,
            velocity: 0.8,
            age: 0,
            phase1: 0.0,
            phase2: 0.0,
            phase3: 0.0,
            freq: 261.63,
            amp_stage: EnvStage::Idle,
            amp_env: 0.0,
            filt_env: 0.0,
            lp_l: 0.0,
            bp_l: 0.0,
            lp_r: 0.0,
            bp_r: 0.0,
            pan_l: 0.707,
            pan_r: 0.707,
            drum_time: 0.0,
            drum_kind: 0,
        }
    }
}

#[inline]
fn midi_note_to_hz(note: u8) -> f32 {
    440.0 * 2.0_f32.powf((note as f32 - 69.0) / 12.0)
}

#[inline]
fn poly_blep(t: f32, dt: f32) -> f32 {
    if dt <= 0.0 {
        return 0.0;
    }
    if t < dt {
        let x = t / dt;
        x + x - x * x - 1.0
    } else if t > 1.0 - dt {
        let x = (t - 1.0) / dt;
        x * x + x + x + 1.0
    } else {
        0.0
    }
}

#[inline]
fn blep_saw(phase: f32, dt: f32) -> f32 {
    let naive = 2.0 * phase - 1.0;
    naive - poly_blep(phase, dt)
}

#[inline]
fn soft_sat(x: f32) -> f32 {
    x / (1.0 + 0.35 * x.abs())
}

/// Real-time 16-voice stereo synthesizer & 808 drum machine.
pub struct BuiltInSynth {
    sample_rate: f32,
    voices: [SynthVoice; MAX_SYNTH_VOICES],
    age_counter: u64,
    rng_state: u32,
}

impl BuiltInSynth {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(8000) as f32,
            voices: [SynthVoice::default(); MAX_SYNTH_VOICES],
            age_counter: 0,
            rng_state: 0x9E37_79B9,
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate.max(8000) as f32;
    }

    pub fn reset(&mut self) {
        for v in &mut self.voices {
            *v = SynthVoice::default();
        }
    }

    pub fn all_notes_off(&mut self) {
        for v in &mut self.voices {
            if v.active && !v.preset.is_drum_kit() {
                v.amp_stage = EnvStage::Release;
            }
        }
    }

    pub fn has_active_voices(&self) -> bool {
        self.voices.iter().any(|v| v.active)
    }

    #[inline]
    fn next_noise(&mut self) -> f32 {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng_state = x;
        ((x as f32) / (u32::MAX as f32)) * 2.0 - 1.0
    }

    fn trigger_note(&mut self, preset: BuiltInPreset, note: u8, velocity: u8) {
        let vel = (velocity.max(1) as f32 / 127.0).clamp(0.05, 1.0);
        // Mono behavior for Acid303 & SubBass, or retrigger same pitch cleanly
        let is_mono = matches!(preset, BuiltInPreset::Acid303);
        let slot_idx = if is_mono {
            0
        } else if let Some(idx) = self
            .voices
            .iter()
            .position(|v| v.active && v.note == note && v.preset == preset)
        {
            idx
        } else if let Some(idx) = self.voices.iter().position(|v| !v.active) {
            idx
        } else {
            // Steal oldest releasing voice first, else oldest active voice
            self.voices
                .iter()
                .enumerate()
                .min_by_key(|(_, v)| {
                    (
                        if v.amp_stage == EnvStage::Release { 0u8 } else { 1u8 },
                        v.age,
                    )
                })
                .map(|(i, _)| i)
                .unwrap_or(0)
        };

        self.age_counter = self.age_counter.wrapping_add(1);
        let v = &mut self.voices[slot_idx];
        v.active = true;
        v.preset = preset;
        v.note = note;
        v.velocity = vel;
        v.age = self.age_counter;
        v.freq = midi_note_to_hz(note);
        v.phase1 = 0.0;
        v.phase2 = 0.25;
        v.phase3 = 0.5;
        v.amp_stage = EnvStage::Attack;
        v.amp_env = if v.amp_env > 0.01 && is_mono {
            v.amp_env
        } else {
            0.0
        };
        v.filt_env = 1.0;
        v.lp_l = 0.0;
        v.bp_l = 0.0;
        v.lp_r = 0.0;
        v.bp_r = 0.0;
        v.drum_time = 0.0;
        v.drum_kind = map_drum_kind(note);

        // Gentle stereo spread across notes/voice slots (keep kick & sub-bass centered!)
        let pan: f32 = if matches!(preset, BuiltInPreset::SubBass | BuiltInPreset::Acid303)
            || (preset.is_drum_kit() && matches!(v.drum_kind, 0 | 2))
        {
            0.0
        } else {
            let spread = ((note as i32 - 60) as f32 / 36.0).clamp(-0.45, 0.45);
            if preset.is_drum_kit() {
                match v.drum_kind {
                    3 => 0.18,  // clap
                    4 => -0.22, // closed hat
                    5 => 0.24,  // open hat
                    6 => -0.3,  // low tom
                    7 => 0.05,  // mid tom
                    8 => 0.3,   // hi tom
                    9 => -0.28, // crash/ride
                    _ => 0.12,
                }
            } else {
                spread * 0.5
            }
        };
        let angle = (pan + 1.0) * 0.25 * std::f32::consts::PI;
        v.pan_l = angle.cos();
        v.pan_r = angle.sin();
    }

    fn release_note(&mut self, note: u8) {
        for v in &mut self.voices {
            if v.active && v.note == note && !v.preset.is_drum_kit() {
                v.amp_stage = EnvStage::Release;
            }
        }
    }

    /// Render `frames` stereo planar audio samples, applying sample-accurate MIDI events.
    pub fn process_rt(
        &mut self,
        preset: BuiltInPreset,
        out_l: &mut [f32],
        out_r: &mut [f32],
        frames: usize,
        midi: &[PluginMidiEvent],
    ) {
        let n = frames.min(out_l.len()).min(out_r.len());
        if n == 0 {
            return;
        }
        out_l[..n].fill(0.0);
        out_r[..n].fill(0.0);

        let inv_sr = 1.0 / self.sample_rate.max(8000.0);
        let mut ev_idx = 0usize;

        for i in 0..n {
            while ev_idx < midi.len() && (midi[ev_idx].sample_offset as usize) <= i {
                let ev = midi[ev_idx];
                ev_idx += 1;
                let msg_type = ev.status & 0xF0;
                match msg_type {
                    0x90 if ev.data2 > 0 => self.trigger_note(preset, ev.data1, ev.data2),
                    0x80 | 0x90 => self.release_note(ev.data1),
                    0xB0 if ev.data1 == 123 || ev.data1 == 120 => self.all_notes_off(),
                    _ => {}
                }
            }

            let mut sum_l = 0.0_f32;
            let mut sum_r = 0.0_f32;

            for vi in 0..MAX_SYNTH_VOICES {
                if !self.voices[vi].active {
                    continue;
                }
                let noise = if self.voices[vi].preset.is_drum_kit() {
                    self.next_noise()
                } else {
                    0.0
                };
                let (vl, vr) = render_voice_sample(&mut self.voices[vi], inv_sr, noise);
                sum_l += vl;
                sum_r += vr;
            }

            // Soft ceiling so dense chords stay warm and punchy without hard clipping
            out_l[i] = soft_sat(sum_l * 0.55);
            out_r[i] = soft_sat(sum_r * 0.55);
        }

        // Process any events whose offset was >= n (e.g. loop-end note offs at exact block end)
        while ev_idx < midi.len() {
            let ev = midi[ev_idx];
            ev_idx += 1;
            let msg_type = ev.status & 0xF0;
            match msg_type {
                0x90 if ev.data2 > 0 => self.trigger_note(preset, ev.data1, ev.data2),
                0x80 | 0x90 => self.release_note(ev.data1),
                0xB0 if ev.data1 == 123 || ev.data1 == 120 => self.all_notes_off(),
                _ => {}
            }
        }
    }
}

/// Map GM MIDI drum notes (35..60+) to synthesized 808 voices.
#[inline]
fn map_drum_kind(note: u8) -> u8 {
    match note {
        35 | 36 => 0,      // Kick
        37 => 1,           // Rimshot
        38 | 40 => 2,      // Snare
        39 => 3,           // Clap
        42 | 44 => 4,      // Closed Hat
        46 => 5,           // Open Hat
        41 | 43 => 6,      // Low Tom
        45 | 47 => 7,      // Mid Tom
        48 | 50 => 8,      // Hi Tom
        49 | 51 | 52 | 55 | 57 | 59 => 9, // Crash / Ride
        56 => 10,          // Cowbell
        other => other % 11,
    }
}

#[inline]
fn step_adsr(
    stage: &mut EnvStage,
    env: &mut f32,
    inv_sr: f32,
    attack_s: f32,
    decay_s: f32,
    sustain: f32,
    release_s: f32,
) -> bool {
    match *stage {
        EnvStage::Idle => return false,
        EnvStage::Attack => {
            let step = inv_sr / attack_s.max(0.0015);
            *env += step;
            if *env >= 1.0 {
                *env = 1.0;
                *stage = EnvStage::Decay;
            }
        }
        EnvStage::Decay => {
            let coeff = (-inv_sr / decay_s.max(0.005)).exp();
            *env = sustain + (*env - sustain) * coeff;
            if (*env - sustain).abs() < 1e-4 {
                *env = sustain;
                *stage = if sustain <= 1e-4 {
                    EnvStage::Idle
                } else {
                    EnvStage::Sustain
                };
            }
        }
        EnvStage::Sustain => {
            *env = sustain;
        }
        EnvStage::Release => {
            let coeff = (-inv_sr / release_s.max(0.005)).exp();
            *env *= coeff;
            if *env <= 1e-4 {
                *env = 0.0;
                *stage = EnvStage::Idle;
                return false;
            }
        }
    }
    *stage != EnvStage::Idle
}

#[inline]
fn svf_lowpass(input: f32, lp: &mut f32, bp: &mut f32, cutoff_hz: f32, q: f32, inv_sr: f32) -> f32 {
    let f = (2.0 * (std::f32::consts::PI * cutoff_hz * inv_sr).sin()).clamp(0.001, 0.85);
    let damp = (1.0 / q.max(0.5)).clamp(0.12, 2.0);
    let hp = input - *lp - damp * *bp;
    *bp += f * hp;
    *lp += f * *bp;
    *lp
}

#[inline]
fn svf_highpass(input: f32, lp: &mut f32, bp: &mut f32, cutoff_hz: f32, q: f32, inv_sr: f32) -> f32 {
    let f = (2.0 * (std::f32::consts::PI * cutoff_hz * inv_sr).sin()).clamp(0.001, 0.85);
    let damp = (1.0 / q.max(0.5)).clamp(0.12, 2.0);
    let hp = input - *lp - damp * *bp;
    *bp += f * hp;
    *lp += f * *bp;
    hp
}

fn render_voice_sample(v: &mut SynthVoice, inv_sr: f32, noise: f32) -> (f32, f32) {
    if v.preset.is_drum_kit() {
        return render_drum_sample(v, inv_sr, noise);
    }

    let (atk, dec, sus, rel, filt_dec, base_cut, env_cut, res_q) = match v.preset {
        BuiltInPreset::PolySynth => (0.006, 0.28, 0.68, 0.22, 0.22, 420.0, 3200.0, 1.3),
        BuiltInPreset::SubBass => (0.004, 0.18, 0.82, 0.11, 0.14, 140.0, 900.0, 1.1),
        BuiltInPreset::ElectricPiano => (0.002, 0.55, 0.22, 0.28, 0.18, 600.0, 3600.0, 0.8),
        BuiltInPreset::SawLead => (0.005, 0.20, 0.80, 0.18, 0.18, 900.0, 5200.0, 1.5),
        BuiltInPreset::Pluck => (0.002, 0.24, 0.0, 0.10, 0.12, 260.0, 4800.0, 2.2),
        BuiltInPreset::WarmPad => (0.18, 0.50, 0.82, 0.65, 0.55, 340.0, 1800.0, 1.0),
        BuiltInPreset::Acid303 => (0.002, 0.18, 0.35, 0.08, 0.11, 180.0, 4200.0, 4.2),
        BuiltInPreset::Drums808 => unreachable!(),
    };

    if !step_adsr(&mut v.amp_stage, &mut v.amp_env, inv_sr, atk, dec, sus, rel) {
        v.active = false;
        return (0.0, 0.0);
    }
    v.filt_env *= (-inv_sr / filt_dec).exp();

    let dt1 = (v.freq * inv_sr).clamp(1e-5, 0.48);
    let (raw_l, raw_r) = match v.preset {
        BuiltInPreset::PolySynth => {
            let dt2 = (v.freq * 1.0055 * inv_sr).clamp(1e-5, 0.48);
            let dt3 = (v.freq * 0.9945 * inv_sr).clamp(1e-5, 0.48);
            let s1 = blep_saw(v.phase1, dt1);
            let s2 = blep_saw(v.phase2, dt2);
            let s3 = blep_saw(v.phase3, dt3);
            v.phase1 = (v.phase1 + dt1) % 1.0;
            v.phase2 = (v.phase2 + dt2) % 1.0;
            v.phase3 = (v.phase3 + dt3) % 1.0;
            ((s1 * 0.45 + s2 * 0.35 + s3 * 0.20), (s1 * 0.45 + s3 * 0.35 + s2 * 0.20))
        }
        BuiltInPreset::SubBass => {
            let dt_sub = (v.freq * 0.5 * inv_sr).clamp(1e-5, 0.48);
            let dt2 = (v.freq * 1.004 * inv_sr).clamp(1e-5, 0.48);
            let sub = (v.phase1 * TAU).sin();
            let saw1 = blep_saw(v.phase2, dt1);
            let saw2 = blep_saw(v.phase3, dt2);
            v.phase1 = (v.phase1 + dt_sub) % 1.0;
            v.phase2 = (v.phase2 + dt1) % 1.0;
            v.phase3 = (v.phase3 + dt2) % 1.0;
            let body = sub * 0.72 + (saw1 + saw2) * 0.22;
            (body, body)
        }
        BuiltInPreset::ElectricPiano => {
            let mod_idx = 2.4 * v.filt_env * v.velocity;
            let fm_mod = (v.phase2 * TAU).sin() * mod_idx;
            let carrier = (v.phase1 * TAU + fm_mod).sin();
            let bell = (v.phase3 * TAU).sin() * 0.16 * v.filt_env;
            v.phase1 = (v.phase1 + dt1) % 1.0;
            v.phase2 = (v.phase2 + (dt1 * 14.0).min(0.48)) % 1.0;
            v.phase3 = (v.phase3 + (dt1 * 3.0).min(0.48)) % 1.0;
            let sig = carrier * 0.82 + bell;
            (sig, sig)
        }
        BuiltInPreset::SawLead => {
            let dt2 = (v.freq * 1.0085 * inv_sr).clamp(1e-5, 0.48);
            let dt3 = (v.freq * 0.9915 * inv_sr).clamp(1e-5, 0.48);
            let s1 = blep_saw(v.phase1, dt1);
            let s2 = blep_saw(v.phase2, dt2);
            let s3 = blep_saw(v.phase3, dt3);
            v.phase1 = (v.phase1 + dt1) % 1.0;
            v.phase2 = (v.phase2 + dt2) % 1.0;
            v.phase3 = (v.phase3 + dt3) % 1.0;
            ((s1 * 0.4 + s2 * 0.45 + s3 * 0.15), (s1 * 0.4 + s3 * 0.45 + s2 * 0.15))
        }
        BuiltInPreset::Pluck => {
            let dt2 = (v.freq * 1.004 * inv_sr).clamp(1e-5, 0.48);
            let s1 = blep_saw(v.phase1, dt1);
            let s2 = if v.phase2 < 0.5 { 1.0 } else { -1.0 };
            v.phase1 = (v.phase1 + dt1) % 1.0;
            v.phase2 = (v.phase2 + dt2) % 1.0;
            let mix = s1 * 0.65 + s2 * 0.35;
            (mix, mix)
        }
        BuiltInPreset::WarmPad => {
            let dt2 = (v.freq * 1.007 * inv_sr).clamp(1e-5, 0.48);
            let dt3 = (v.freq * 0.993 * inv_sr).clamp(1e-5, 0.48);
            let s1 = blep_saw(v.phase1, dt1);
            let s2 = blep_saw(v.phase2, dt2);
            let s3 = (v.phase3 * TAU).sin();
            v.phase1 = (v.phase1 + dt1) % 1.0;
            v.phase2 = (v.phase2 + dt2) % 1.0;
            v.phase3 = (v.phase3 + dt3) % 1.0;
            ((s1 * 0.45 + s2 * 0.35 + s3 * 0.25), (s2 * 0.45 + s1 * 0.35 + s3 * 0.25))
        }
        BuiltInPreset::Acid303 => {
            let s1 = blep_saw(v.phase1, dt1);
            v.phase1 = (v.phase1 + dt1) % 1.0;
            (s1, s1)
        }
        BuiltInPreset::Drums808 => unreachable!(),
    };

    let cutoff = (base_cut + env_cut * v.filt_env * (0.45 + 0.55 * v.velocity)).clamp(60.0, 14000.0);
    let fl = svf_lowpass(raw_l, &mut v.lp_l, &mut v.bp_l, cutoff, res_q, inv_sr);
    let fr = svf_lowpass(raw_r, &mut v.lp_r, &mut v.bp_r, cutoff, res_q, inv_sr);
    let gain = v.amp_env * v.velocity;
    (fl * gain * v.pan_l, fr * gain * v.pan_r)
}

fn render_drum_sample(v: &mut SynthVoice, inv_sr: f32, noise: f32) -> (f32, f32) {
    let t = v.drum_time;
    v.drum_time += inv_sr;

    let (mono, done) = match v.drum_kind {
        0 => {
            // 808 Kick: exponential pitch sweep 165 Hz -> 46 Hz + warm sub tail
            let pitch_env = (-t / 0.032).exp();
            let inst_hz = 46.0 + 125.0 * pitch_env;
            v.phase1 = (v.phase1 + inst_hz * inv_sr) % 1.0;
            let amp = (-t / 0.24).exp();
            let click = (-t / 0.004).exp() * 0.35;
            let body = (v.phase1 * TAU).sin();
            (soft_sat((body * 1.25 + click) * amp), t > 0.65 || amp < 1e-4)
        }
        1 => {
            // 808 Rimshot / SideStick
            let amp = (-t / 0.025).exp();
            v.phase1 = (v.phase1 + 490.0 * inv_sr) % 1.0;
            v.phase2 = (v.phase2 + 1680.0 * inv_sr) % 1.0;
            let sig = ((v.phase1 * TAU).sin() * 0.5 + (v.phase2 * TAU).sin() * 0.5 + noise * 0.2) * amp;
            (sig, t > 0.09 || amp < 1e-4)
        }
        2 => {
            // 808 Snare: punchy 195 Hz body + crispy high-passed noise snap
            let body_amp = (-t / 0.085).exp();
            let noise_amp = (-t / 0.13).exp();
            let hz = 180.0 + 85.0 * (-t / 0.014).exp();
            v.phase1 = (v.phase1 + hz * inv_sr) % 1.0;
            let body = (v.phase1 * TAU).sin() * body_amp * 0.72;
            let snap = svf_highpass(noise, &mut v.lp_l, &mut v.bp_l, 1800.0, 0.9, inv_sr)
                * noise_amp
                * 0.68;
            (body + snap, t > 0.36 || (body_amp < 1e-4 && noise_amp < 1e-4))
        }
        3 => {
            // 808 Clap: multi-burst transient + bandpass tail
            let burst = if t < 0.032 {
                let b = (t % 0.0105) / 0.0105;
                (1.0 - b).powf(2.2)
            } else {
                0.0
            };
            let tail = if t >= 0.028 {
                (-(t - 0.028) / 0.115).exp()
            } else {
                0.0
            };
            let env = (burst * 0.95 + tail * 0.72).min(1.0);
            let hp = svf_highpass(noise, &mut v.lp_l, &mut v.bp_l, 1100.0, 1.3, inv_sr);
            let bp = svf_lowpass(hp, &mut v.lp_r, &mut v.bp_r, 3400.0, 1.1, inv_sr);
            (bp * env * 1.35, t > 0.38 || (t > 0.04 && tail < 1e-4))
        }
        4 => {
            // 808 Closed Hi-Hat: metallic high-passed noise
            let amp = (-t / 0.036).exp();
            let hp = svf_highpass(noise, &mut v.lp_l, &mut v.bp_l, 6800.0, 1.2, inv_sr);
            (hp * amp * 0.72, t > 0.14 || amp < 1e-4)
        }
        5 => {
            // 808 Open Hi-Hat
            let amp = (-t / 0.24).exp();
            let hp = svf_highpass(noise, &mut v.lp_l, &mut v.bp_l, 6200.0, 1.3, inv_sr);
            (hp * amp * 0.68, t > 0.75 || amp < 1e-4)
        }
        6 | 7 | 8 => {
            // 808 Low / Mid / Hi Toms
            let base = match v.drum_kind {
                6 => 88.0,
                7 => 126.0,
                _ => 176.0,
            };
            let hz = base + base * 0.65 * (-t / 0.025).exp();
            v.phase1 = (v.phase1 + hz * inv_sr) % 1.0;
            let amp = (-t / 0.17).exp();
            ((v.phase1 * TAU).sin() * amp * 0.95, t > 0.55 || amp < 1e-4)
        }
        9 => {
            // Crash / Ride cymbal
            let amp = (-t / 0.48).exp();
            let hp = svf_highpass(noise, &mut v.lp_l, &mut v.bp_l, 4800.0, 1.0, inv_sr);
            (hp * amp * 0.55, t > 1.4 || amp < 1e-4)
        }
        _ => {
            // 808 Cowbell (540 Hz + 800 Hz square blend)
            let amp = (-t / 0.14).exp();
            v.phase1 = (v.phase1 + 540.0 * inv_sr) % 1.0;
            v.phase2 = (v.phase2 + 800.0 * inv_sr) % 1.0;
            let s1 = if v.phase1 < 0.5 { 1.0 } else { -1.0 };
            let s2 = if v.phase2 < 0.5 { 1.0 } else { -1.0 };
            let raw = (s1 + s2) * 0.35;
            let bp = svf_lowpass(
                svf_highpass(raw, &mut v.lp_l, &mut v.bp_l, 500.0, 1.1, inv_sr),
                &mut v.lp_r,
                &mut v.bp_r,
                2200.0,
                1.1,
                inv_sr,
            );
            (bp * amp, t > 0.42 || amp < 1e-4)
        }
    };

    if done {
        v.active = false;
    }
    let scaled = mono * v.velocity * 1.15;
    (scaled * v.pan_l, scaled * v.pan_r)
}

// ============================================================================
// Sample-Accurate Real-Time MIDI Loop Sequencer (Zero-Allocation)
// ============================================================================

const MAX_ACTIVE_SEQ_NOTES: usize = 32;

#[derive(Debug, Clone, Copy, Default)]
struct SequencerActiveNote {
    active: bool,
    played_pitch: u8,
    remaining_beats: f64,
}

/// Real-time beat-synced MIDI clip loop sequencer driven by Master BPM.
pub struct MidiSlotSequencer {
    pattern: Option<Arc<MidiClipPattern>>,
    beat_pos: f64,
    length_beats: f64,
    active_notes: [SequencerActiveNote; MAX_ACTIVE_SEQ_NOTES],
    one_shot: bool,
    finish_at_end: bool,
    finished: bool,
    transpose_semitones: i32,
    start_delay_frames: usize,
    just_started: bool,
}

impl Default for MidiSlotSequencer {
    fn default() -> Self {
        Self::new()
    }
}

impl MidiSlotSequencer {
    pub fn new() -> Self {
        Self {
            pattern: None,
            beat_pos: 0.0,
            length_beats: 16.0,
            active_notes: [SequencerActiveNote::default(); MAX_ACTIVE_SEQ_NOTES],
            one_shot: false,
            finish_at_end: false,
            finished: true,
            transpose_semitones: 0,
            start_delay_frames: 0,
            just_started: false,
        }
    }

    /// Start playing `pattern` from beat `0.0`. Returns any previously held `Arc<MidiClipPattern>`
    /// for off-thread drop.
    pub fn start(
        &mut self,
        pattern: Arc<MidiClipPattern>,
        one_shot: bool,
        transpose_semitones: i32,
        out_events: &mut Vec<PluginMidiEvent>,
    ) -> Option<Arc<MidiClipPattern>> {
        self.flush_active_notes(0, out_events);
        self.length_beats = pattern.length_beats.clamp(0.25, 256.0);
        self.beat_pos = 0.0;
        self.one_shot = one_shot;
        self.finish_at_end = false;
        self.finished = false;
        self.transpose_semitones = transpose_semitones.clamp(-24, 24);
        self.start_delay_frames = 0;
        self.just_started = true;
        self.pattern.replace(pattern)
    }

    /// Atomically replace the pattern while preserving the current beat phase (live editing!).
    pub fn swap_pattern_preserving_phase(
        &mut self,
        pattern: Arc<MidiClipPattern>,
        one_shot: bool,
        transpose_semitones: i32,
        out_events: &mut Vec<PluginMidiEvent>,
    ) -> Option<Arc<MidiClipPattern>> {
        let next_len = pattern.length_beats.clamp(0.25, 256.0);
        if self.transpose_semitones != transpose_semitones.clamp(-24, 24) {
            self.flush_active_notes(0, out_events);
            self.transpose_semitones = transpose_semitones.clamp(-24, 24);
        }
        self.length_beats = next_len;
        if next_len > 0.0 {
            self.beat_pos = self.beat_pos.rem_euclid(next_len);
        }
        self.one_shot = one_shot;
        self.pattern.replace(pattern)
    }

    pub fn set_transpose(&mut self, semitones: i32, out_events: &mut Vec<PluginMidiEvent>) {
        let clamped = semitones.clamp(-24, 24);
        if clamped != self.transpose_semitones {
            self.flush_active_notes(0, out_events);
            self.transpose_semitones = clamped;
        }
    }

    pub fn set_one_shot(&mut self, one_shot: bool) {
        self.one_shot = one_shot;
    }

    pub fn set_start_delay_frames(&mut self, delay: usize) {
        self.start_delay_frames = delay;
    }

    /// Align beat phase to Master Clock when launching immediately while other lanes are already active.
    pub fn align_to_master_beat(&mut self, master_beat: f64) {
        if self.length_beats > 0.0 && master_beat.is_finite() {
            let aligned = master_beat.rem_euclid(self.length_beats);
            self.beat_pos = aligned;
            self.just_started = aligned <= 1e-6;
        }
    }

    pub fn arm_finish_at_end(&mut self) {
        if !self.finished && !self.one_shot {
            self.finish_at_end = true;
        }
    }

    pub fn cancel_finish_at_end(&mut self) {
        self.finish_at_end = false;
    }

    #[inline]
    pub fn is_exiting(&self) -> bool {
        self.finish_at_end && !self.finished
    }

    #[inline]
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    #[inline]
    pub fn length_beats(&self) -> f64 {
        self.length_beats
    }

    #[inline]
    pub fn progress(&self) -> f32 {
        if self.length_beats <= 1e-6 {
            0.0
        } else {
            (self.beat_pos / self.length_beats).clamp(0.0, 1.0) as f32
        }
    }

    pub fn frames_until_loop_end(&self, master_bpm: f64, sample_rate: u32) -> Option<usize> {
        if self.finished || self.length_beats <= 1e-6 {
            return None;
        }
        let rem_beats = (self.length_beats - self.beat_pos).max(0.0);
        let bps = (master_bpm.clamp(40.0, 240.0) / 60.0) / (sample_rate.max(8000) as f64);
        if bps <= 1e-12 {
            return None;
        }
        Some((rem_beats / bps).round() as usize)
    }

    /// Stop playback immediately, flushing NoteOffs for all held notes + CC 123 All Notes Off.
    pub fn stop(&mut self, out_events: &mut Vec<PluginMidiEvent>) -> Option<Arc<MidiClipPattern>> {
        self.flush_active_notes(0, out_events);
        push_midi_bounded(out_events, PluginMidiEvent::all_notes_off(0));
        self.finish_at_end = false;
        self.finished = true;
        self.just_started = false;
        self.start_delay_frames = 0;
        self.pattern.take()
    }

    fn flush_active_notes(&mut self, sample_offset: u32, out_events: &mut Vec<PluginMidiEvent>) {
        for slot in &mut self.active_notes {
            if slot.active {
                push_midi_bounded(
                    out_events,
                    PluginMidiEvent::new(sample_offset, 0x80, slot.played_pitch, 0),
                );
                slot.active = false;
            }
        }
    }

    /// Advance the sequencer by `frames` output samples at `master_bpm` and push sample-accurate
    /// MIDI events into `out_events` (sorted by `sample_offset`).
    pub fn advance_block(
        &mut self,
        master_bpm: f64,
        sample_rate: u32,
        frames: usize,
        out_events: &mut Vec<PluginMidiEvent>,
    ) {
        if self.finished || frames == 0 {
            return;
        }
        let Some(ref pat) = self.pattern else {
            self.finished = true;
            return;
        };

        let delay = self.start_delay_frames.min(frames);
        self.start_delay_frames = self.start_delay_frames.saturating_sub(frames);
        let active_frames = frames.saturating_sub(delay);
        if active_frames == 0 {
            return;
        }

        let sr = sample_rate.max(8000) as f64;
        let bpf = (master_bpm.clamp(40.0, 240.0) / 60.0) / sr;
        if bpf <= 1e-12 {
            return;
        }
        let block_beats = active_frames as f64 * bpf;
        let max_off = frames.saturating_sub(1) as u32;

        // 1. Advance currently sounding notes and emit NoteOffs that expire inside this block
        for slot in &mut self.active_notes {
            if !slot.active {
                continue;
            }
            if slot.remaining_beats <= block_beats + 1e-9 {
                let off_frame = (delay as f64 + (slot.remaining_beats / bpf)).round() as u32;
                push_midi_bounded(
                    out_events,
                    PluginMidiEvent::new(off_frame.min(max_off), 0x80, slot.played_pitch, 0),
                );
                slot.active = false;
            } else {
                slot.remaining_beats -= block_beats;
            }
        }

        // 2. Scan beat interval(s) across loop wrap(s) and schedule NoteOns (+ same-block NoteOffs)
        let loop_len = self.length_beats.max(0.25);
        let mut remaining_block = block_beats;
        let mut block_beat_cursor = 0.0_f64;
        let mut include_left_edge = self.just_started;
        self.just_started = false;
        let mut guard = 0usize;

        while remaining_block > 1e-9 && !self.finished && guard < 8 {
            guard += 1;
            let seg_start = self.beat_pos;
            let dist_to_end = (loop_len - seg_start).max(0.0);
            let seg_len = remaining_block.min(dist_to_end);
            let seg_end = seg_start + seg_len;

            for note in &pat.notes {
                let ns = note.start_beat;
                if ns < 0.0 || ns >= loop_len {
                    continue;
                }
                let in_seg = if include_left_edge {
                    ns >= seg_start - 1e-9 && ns < seg_end - 1e-9
                } else {
                    ns > seg_start - 1e-9 && ns < seg_end - 1e-9
                };
                if !in_seg {
                    continue;
                }

                let rel_beats = (block_beat_cursor + (ns - seg_start)).max(0.0);
                let on_frame = ((delay as f64 + rel_beats / bpf).round() as u32).min(max_off);
                let played_pitch = (note.pitch as i32 + self.transpose_semitones).clamp(0, 127) as u8;
                let vel = note.velocity.clamp(1, 127);
                let dur = note.duration_beats.max(0.03125);

                // If same pitch is already active, release it cleanly right before retriggering
                for active in &mut self.active_notes {
                    if active.active && active.played_pitch == played_pitch {
                        push_midi_bounded(
                            out_events,
                            PluginMidiEvent::new(on_frame, 0x80, played_pitch, 0),
                        );
                        active.active = false;
                    }
                }

                push_midi_bounded(
                    out_events,
                    PluginMidiEvent::new(on_frame, 0x90, played_pitch, vel),
                );

                let beats_left_in_block = (block_beats - rel_beats).max(0.0);
                if dur <= beats_left_in_block + 1e-9 {
                    let off_frame =
                        ((delay as f64 + (rel_beats + dur) / bpf).round() as u32).min(max_off);
                    push_midi_bounded(
                        out_events,
                        PluginMidiEvent::new(off_frame.max(on_frame), 0x80, played_pitch, 0),
                    );
                } else {
                    let rem_after_block = dur - beats_left_in_block;
                    // Find free active slot or steal shortest-remaining slot
                    let idx = self
                        .active_notes
                        .iter()
                        .position(|a| !a.active)
                        .unwrap_or_else(|| {
                            self.active_notes
                                .iter()
                                .enumerate()
                                .min_by(|(_, a), (_, b)| {
                                    a.remaining_beats
                                        .partial_cmp(&b.remaining_beats)
                                        .unwrap_or(std::cmp::Ordering::Equal)
                                })
                                .map(|(i, _)| i)
                                .unwrap_or(0)
                        });
                    self.active_notes[idx] = SequencerActiveNote {
                        active: true,
                        played_pitch,
                        remaining_beats: rem_after_block,
                    };
                }
            }

            block_beat_cursor += seg_len;
            remaining_block -= seg_len;
            self.beat_pos = seg_end;
            include_left_edge = false;

            if self.beat_pos >= loop_len - 1e-9 {
                if self.one_shot || self.finish_at_end {
                    let end_frame = ((delay as f64 + block_beat_cursor / bpf).round() as u32).min(max_off);
                    self.flush_active_notes(end_frame, out_events);
                    self.beat_pos = loop_len;
                    self.finish_at_end = false;
                    self.finished = true;
                    break;
                } else {
                    self.beat_pos = 0.0;
                    include_left_edge = true; // Trigger beat-0 notes on exact loop wrap!
                }
            }
        }

        // Insertion sort by sample_offset (note-offs before note-ons at equal sample_offset!)
        for i in 1..out_events.len() {
            let key = out_events[i];
            let mut j = i;
            while j > 0 && midi_event_order(&out_events[j - 1], &key) == std::cmp::Ordering::Greater {
                out_events[j] = out_events[j - 1];
                j -= 1;
            }
            out_events[j] = key;
        }
    }
}

#[inline]
fn midi_event_order(a: &PluginMidiEvent, b: &PluginMidiEvent) -> std::cmp::Ordering {
    a.sample_offset.cmp(&b.sample_offset).then_with(|| {
        // Put NoteOff (0x80) before NoteOn (0x90) at the exact same sample_offset
        let a_is_on = (a.status & 0xF0) == 0x90 && a.data2 > 0;
        let b_is_on = (b.status & 0xF0) == 0x90 && b.data2 > 0;
        a_is_on.cmp(&b_is_on)
    })
}

#[inline]
fn push_midi_bounded(buf: &mut Vec<PluginMidiEvent>, ev: PluginMidiEvent) {
    if buf.len() < buf.capacity() {
        buf.push(ev);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::MidiNoteEvent;

    #[test]
    fn all_builtin_presets_synthesize_audible_finite_audio_and_release_cleanly() {
        for preset in BuiltInPreset::ALL {
            let mut synth = BuiltInSynth::new(44100);
            let frames = 256;
            let mut out_l = vec![0.0_f32; frames];
            let mut out_r = vec![0.0_f32; frames];

            let note = if preset.is_drum_kit() { 36 } else { 60 };
            let on = [PluginMidiEvent::note_on(0, note, 110)];
            let off = [PluginMidiEvent::note_off(0, note)];

            let mut peak = 0.0_f32;
            for blk in 0..20 {
                let evs: &[PluginMidiEvent] = if blk == 0 {
                    &on
                } else if blk == 12 {
                    &off
                } else {
                    &[]
                };
                synth.process_rt(preset, &mut out_l, &mut out_r, frames, evs);
                for &v in out_l.iter().chain(out_r.iter()) {
                    assert!(v.is_finite(), "Non-finite output for {preset:?}");
                    peak = peak.max(v.abs());
                }
            }
            assert!(
                peak > 0.02,
                "Expected audible output for {preset:?}, got peak={peak}"
            );
        }
    }

    #[test]
    fn sequencer_loops_beat_zero_and_stops_cleanly_at_end() {
        let pattern = Arc::new(MidiClipPattern {
            length_beats: 4.0,
            notes: vec![
                MidiNoteEvent {
                    pitch: 60,
                    start_beat: 0.0,
                    duration_beats: 0.5,
                    velocity: 100,
                },
                MidiNoteEvent {
                    pitch: 64,
                    start_beat: 2.0,
                    duration_beats: 0.5,
                    velocity: 100,
                },
            ],
        });
        let mut seq = MidiSlotSequencer::new();
        let mut evs = Vec::with_capacity(128);
        seq.start(pattern, false, 0, &mut evs);

        // At 120 BPM & 48000 Hz, 1 beat = 24000 frames, 4 beats = 96000 frames
        let mut note_on_pitches = Vec::new();
        let mut note_off_count = 0usize;
        for blk in 0..420 {
            evs.clear();
            seq.advance_block(120.0, 48000, 256, &mut evs);
            for e in &evs {
                if (e.status & 0xF0) == 0x90 && e.data2 > 0 {
                    note_on_pitches.push(e.data1);
                } else if (e.status & 0xF0) == 0x80 {
                    note_off_count += 1;
                }
            }
            // Arm finish_at_end during loop 2
            if blk == 380 {
                seq.arm_finish_at_end();
            }
        }

        // Loop 1 (0..96000 frames = 375 blocks) played 60 & 64; Loop 2 started at block 375 and played 60!
        assert!(
            note_on_pitches.len() >= 3,
            "Expected beat-0 wrap retrigger, got {note_on_pitches:?}"
        );
        assert_eq!(note_on_pitches[0], 60);
        assert_eq!(note_on_pitches[1], 64);
        assert_eq!(note_on_pitches[2], 60);

        // Continue until finish_at_end completes loop 2
        for _ in 0..400 {
            evs.clear();
            seq.advance_block(120.0, 48000, 256, &mut evs);
            for e in &evs {
                if (e.status & 0xF0) == 0x80 {
                    note_off_count += 1;
                }
            }
            if seq.is_finished() {
                break;
            }
        }
        assert!(seq.is_finished(), "Expected sequencer to finish cleanly at loop end");
        assert!(note_off_count >= 3, "Expected matching NoteOffs");
    }
}
