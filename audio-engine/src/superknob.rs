//! Modular zero-allocation 1-Knob "Superknobs" Multi-FX Macro Rack Engine.
//!
//! Each Superknob chains up to `MAX_SUPERKNOB_STAGES` native real-time stereo DSP stages
//! and binds up to `MAX_SUPERKNOB_MAPPINGS` stage parameters to a single bipolar lane knob
//! (`-1.0 .. 0.0 (true bypass) .. +1.0`), matching the physical center detent of the
//! NI Traktor Kontrol F1 and Pioneer DDJ-FLX10.
//!
//! Real-time safety contract:
//! - `SuperknobProcessor` is always instantiated OFF the CoreAudio thread and transferred
//!   into a lane's `ColorFxProcessor` via lock-free `AudioCommand`.
//! - Replaced processors are returned via `DeferredDrop` so deallocation never happens on
//!   the audio render thread.
//! - Live parameter/mapping tweaks send a lightweight `Arc<CompiledSuperknob>` that swaps
//!   in place without resetting delay/reverb tail buffers.

use std::f32::consts::PI;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::dsp::{
    fast_sin_turns, fast_tanh, flush_denormal, GainSmoother, StereoDelayLine, StereoOnePole,
    StereoReverb,
};

pub const MAX_SUPERKNOB_STAGES: usize = 6;
pub const MAX_SUPERKNOB_MAPPINGS: usize = 24;
pub const MAX_STAGE_PARAMS: usize = 5;

/// Organizational category for browsing Superknobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SuperknobCategory {
    #[default]
    Transition,
    Space,
    Drive,
    Rhythm,
    LoFi,
    Polish,
    Creative,
    Custom,
}

/// Native zero-allocation stereo DSP building blocks usable inside a Superknob chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuperknobModuleKind {
    /// Multi-mode Cytomic SVF Filter: `[mode (LP/BP/HP/Notch), cutoff, resonance, mix]`.
    Filter,
    /// Multi-character Saturation / Tube / Wavefold Drive: `[amount, character, tone, mix]`.
    Drive,
    /// Lo-Fi Sample-Rate Decimation & Bitcrusher: `[downsample, bits, mix]`.
    Crush,
    /// Stereo Chorus / Hollow Flanger / Jet Flanger: `[rate, depth, delay_ms, feedback, mix]`.
    Chorus,
    /// 4-Stage Stereo All-Pass Phaser: `[rate, depth, feedback, mix]`.
    Phaser,
    /// Tempo-Synced Flutter / Trance Gate / Auto-Pan: `[rate_sync, depth, shape, stereo_pan]`.
    Tremolo,
    /// Stereo Metallic / Sci-Fi Ring Modulator: `[freq, stereo_spread, mix]`.
    RingMod,
    /// Tempo-Synced Stereo Ping-Pong / Tape Dub Delay: `[division, feedback, tone, ping_pong, mix]`.
    Delay,
    /// Algorithmic Stereo Hall / Room Wash Reverb: `[size, damp, hp_cut, mix]`.
    Reverb,
    /// Mono-Safe M/S Stereo Width, OTT-Style Punch & Dry Ducking: `[width, punch, dry_duck]`.
    WidthPunch,
}

impl SuperknobModuleKind {
    pub const fn param_count(self) -> usize {
        match self {
            SuperknobModuleKind::Filter => 4,
            SuperknobModuleKind::Drive => 4,
            SuperknobModuleKind::Crush => 3,
            SuperknobModuleKind::Chorus => 5,
            SuperknobModuleKind::Phaser => 4,
            SuperknobModuleKind::Tremolo => 4,
            SuperknobModuleKind::RingMod => 3,
            SuperknobModuleKind::Delay => 5,
            SuperknobModuleKind::Reverb => 4,
            SuperknobModuleKind::WidthPunch => 3,
        }
    }

    pub const fn default_params(self) -> [f32; MAX_STAGE_PARAMS] {
        match self {
            SuperknobModuleKind::Filter => [0.0, 0.5, 0.22, 0.0, 0.0],
            SuperknobModuleKind::Drive => [0.35, 0.2, 0.78, 0.0, 0.0],
            SuperknobModuleKind::Crush => [0.35, 0.35, 0.0, 0.0, 0.0],
            SuperknobModuleKind::Chorus => [0.28, 0.45, 0.35, 0.5, 0.0],
            SuperknobModuleKind::Phaser => [0.25, 0.65, 0.45, 0.0, 0.0],
            SuperknobModuleKind::Tremolo => [0.55, 0.0, 0.35, 0.3, 0.0],
            SuperknobModuleKind::RingMod => [0.4, 0.25, 0.0, 0.0, 0.0],
            SuperknobModuleKind::Delay => [0.75, 0.48, 0.55, 0.6, 0.0],
            SuperknobModuleKind::Reverb => [0.72, 0.35, 0.35, 0.0, 0.0],
            SuperknobModuleKind::WidthPunch => [0.5, 0.0, 0.0, 0.0, 0.0],
        }
    }

    pub const fn has_tail_capability(self) -> bool {
        matches!(self, SuperknobModuleKind::Delay | SuperknobModuleKind::Reverb)
    }
}

/// Response curve applied to the macro knob before interpolating `[min..max]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MacroCurve {
    #[default]
    Linear,
    /// Slow start, dramatic push near 100% (`t^2`).
    Exp,
    /// Immediate grab near 0%, gentle finish (`1 - (1 - t)^2`).
    Log,
    /// Smooth Hermite S-curve (`t^2 * (3 - 2t)`).
    SCurve,
}

impl MacroCurve {
    #[inline]
    pub fn apply(self, t: f32) -> f32 {
        let x = t.clamp(0.0, 1.0);
        match self {
            MacroCurve::Linear => x,
            MacroCurve::Exp => x * x,
            MacroCurve::Log => {
                let u = 1.0 - x;
                1.0 - u * u
            }
            MacroCurve::SCurve => x * x * (3.0 - 2.0 * x),
        }
    }
}

/// Which side of the center-detent lane knob drives a macro mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MacroPolarity {
    /// Symmetric: turning either left or right sweeps `0..1` (`|p|`).
    #[default]
    Both,
    /// Right side only (`p > 0`): sweeps `0..1` as knob turns clockwise from center.
    Right,
    /// Left side only (`p < 0`): sweeps `0..1` as knob turns counter-clockwise from center.
    Left,
    /// Full bipolar sweep: `-1.0 -> 0.0`, `0.0 -> 0.5`, `+1.0 -> 1.0`.
    Bipolar,
}

/// One DSP stage inside a Superknob rack.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SuperknobStage {
    pub kind: SuperknobModuleKind,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Resting parameter values (`0.0..=1.0`, padded to 5 entries).
    pub base_params: [f32; MAX_STAGE_PARAMS],
}

fn default_true() -> bool {
    true
}

/// One parameter binding driven by the single Superknob dial.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SuperknobMapping {
    pub stage_idx: usize,
    pub param_idx: usize,
    pub min: f32,
    pub max: f32,
    #[serde(default)]
    pub curve: MacroCurve,
    #[serde(default)]
    pub polarity: MacroPolarity,
}

/// Complete serializable Superknob preset definition (factory or user-created).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SuperknobPreset {
    pub id: String,
    pub name: String,
    /// Compact 3–4 character label displayed under the lane knob (e.g. `"WSH"`, `"SHD"`).
    pub short: String,
    #[serde(default)]
    pub category: SuperknobCategory,
    /// Accent hex color (e.g. `"#38bdf8"`).
    pub accent: String,
    /// Label shown in knob readout when turned left of center.
    pub left_label: String,
    /// Label shown in knob readout when turned right of center.
    pub right_label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub builtin: bool,
    /// When true, runs post-fader so delay/reverb tails ring out after muting/stopping the lane.
    #[serde(default)]
    pub post_fader: bool,
    pub stages: Vec<SuperknobStage>,
    pub mappings: Vec<SuperknobMapping>,
}

impl SuperknobPreset {
    /// Sanitize user-edited fields and clamp stage/mapping bounds before compiling or saving.
    pub fn sanitized(mut self) -> Self {
        self.id = self.id.trim().to_string();
        if self.id.is_empty() {
            self.id = "sk_custom".to_string();
        }
        self.name = self.name.trim().chars().take(36).collect();
        if self.name.is_empty() {
            self.name = "Custom Knob".to_string();
        }
        self.short = self
            .short
            .trim()
            .to_uppercase()
            .chars()
            .take(4)
            .collect();
        if self.short.is_empty() {
            self.short = self
                .name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(3)
                .collect::<String>()
                .to_uppercase();
            if self.short.is_empty() {
                self.short = "SK".to_string();
            }
        }
        if !self.accent.starts_with('#') || (self.accent.len() != 7 && self.accent.len() != 4) {
            self.accent = "#38bdf8".to_string();
        }
        self.left_label = self.left_label.trim().to_uppercase().chars().take(8).collect();
        if self.left_label.is_empty() {
            self.left_label = "LEFT".to_string();
        }
        self.right_label = self.right_label.trim().to_uppercase().chars().take(8).collect();
        if self.right_label.is_empty() {
            self.right_label = "RIGHT".to_string();
        }
        self.stages.truncate(MAX_SUPERKNOB_STAGES);
        for st in &mut self.stages {
            for v in &mut st.base_params {
                *v = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
            }
        }
        let n_stages = self.stages.len();
        self.mappings.retain(|m| {
            m.stage_idx < n_stages
                && m.param_idx < self.stages[m.stage_idx].kind.param_count()
        });
        self.mappings.truncate(MAX_SUPERKNOB_MAPPINGS);
        for m in &mut self.mappings {
            m.min = if m.min.is_finite() { m.min.clamp(0.0, 1.0) } else { 0.0 };
            m.max = if m.max.is_finite() { m.max.clamp(0.0, 1.0) } else { 1.0 };
        }
        // Automatically run post-fader whenever an enabled Delay or Reverb stage is present.
        self.post_fader = self
            .stages
            .iter()
            .any(|s| s.enabled && s.kind.has_tail_capability());
        self
    }

    pub fn compile(&self) -> CompiledSuperknob {
        let mut stage_kinds = [SuperknobModuleKind::Filter; MAX_SUPERKNOB_STAGES];
        let mut stage_enabled = [false; MAX_SUPERKNOB_STAGES];
        let mut base_params = [[0.0_f32; MAX_STAGE_PARAMS]; MAX_SUPERKNOB_STAGES];
        let stage_count = self.stages.len().min(MAX_SUPERKNOB_STAGES);
        for (i, st) in self.stages.iter().take(stage_count).enumerate() {
            stage_kinds[i] = st.kind;
            stage_enabled[i] = st.enabled;
            for p in 0..MAX_STAGE_PARAMS {
                let v = st.base_params[p];
                base_params[i][p] = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
            }
        }

        let mut mappings = [CompiledMapping::default(); MAX_SUPERKNOB_MAPPINGS];
        let mut mapping_count = 0usize;
        for m in &self.mappings {
            if mapping_count >= MAX_SUPERKNOB_MAPPINGS {
                break;
            }
            if m.stage_idx < stage_count
                && m.param_idx < stage_kinds[m.stage_idx].param_count()
            {
                mappings[mapping_count] = CompiledMapping {
                    stage_idx: m.stage_idx as u8,
                    param_idx: m.param_idx as u8,
                    min: m.min.clamp(0.0, 1.0),
                    max: m.max.clamp(0.0, 1.0),
                    curve: m.curve,
                    polarity: m.polarity,
                };
                mapping_count += 1;
            }
        }

        let post_fader = self.post_fader
            || (0..stage_count)
                .any(|i| stage_enabled[i] && stage_kinds[i].has_tail_capability());

        CompiledSuperknob {
            stage_count,
            stage_kinds,
            stage_enabled,
            base_params,
            mapping_count,
            mappings,
            post_fader,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct CompiledMapping {
    stage_idx: u8,
    param_idx: u8,
    min: f32,
    max: f32,
    curve: MacroCurve,
    polarity: MacroPolarity,
}

/// Plain fixed-size RT configuration evaluated per sample with zero allocations.
#[derive(Debug, Clone)]
pub struct CompiledSuperknob {
    stage_count: usize,
    stage_kinds: [SuperknobModuleKind; MAX_SUPERKNOB_STAGES],
    stage_enabled: [bool; MAX_SUPERKNOB_STAGES],
    base_params: [[f32; MAX_STAGE_PARAMS]; MAX_SUPERKNOB_STAGES],
    mapping_count: usize,
    mappings: [CompiledMapping; MAX_SUPERKNOB_MAPPINGS],
    pub post_fader: bool,
}

impl CompiledSuperknob {
    /// Compute all stage parameters for a smoothed knob value `p` in `[-1.0..+1.0]`.
    #[inline]
    fn evaluate(&self, p: f32, out: &mut [[f32; MAX_STAGE_PARAMS]; MAX_SUPERKNOB_STAGES]) {
        for s in 0..self.stage_count {
            out[s] = self.base_params[s];
        }
        let abs_p = ((p.abs() - 0.015) / 0.985).clamp(0.0, 1.0);
        let right_p = if p > 0.015 { abs_p } else { 0.0 };
        let left_p = if p < -0.015 { abs_p } else { 0.0 };

        for i in 0..self.mapping_count {
            let m = self.mappings[i];
            let active_t = match m.polarity {
                MacroPolarity::Both => {
                    if abs_p > 0.0 {
                        Some(abs_p)
                    } else {
                        None
                    }
                }
                MacroPolarity::Right => {
                    if right_p > 0.0 {
                        Some(right_p)
                    } else {
                        None
                    }
                }
                MacroPolarity::Left => {
                    if left_p > 0.0 {
                        Some(left_p)
                    } else {
                        None
                    }
                }
                MacroPolarity::Bipolar => {
                    if abs_p > 0.0 {
                        Some((p.clamp(-1.0, 1.0) + 1.0) * 0.5)
                    } else {
                        None
                    }
                }
            };
            if let Some(raw_t) = active_t {
                let shaped = m.curve.apply(raw_t);
                let val = (m.min + (m.max - m.min) * shaped).clamp(0.0, 1.0);
                out[m.stage_idx as usize][m.param_idx as usize] = val;
            }
        }
    }
}

// ============================================================================
// Per-Stage Zero-Allocation DSP State Machines
// ============================================================================

#[derive(Debug, Clone)]
struct SvfStageState {
    ic1_l: f32,
    ic2_l: f32,
    ic1_r: f32,
    ic2_r: f32,
    cached_cutoff: f32,
    cached_res: f32,
    a1: f32,
    a2: f32,
    a3: f32,
    k: f32,
}

impl SvfStageState {
    fn new() -> Self {
        Self {
            ic1_l: 0.0,
            ic2_l: 0.0,
            ic1_r: 0.0,
            ic2_r: 0.0,
            cached_cutoff: f32::NAN,
            cached_res: f32::NAN,
            a1: 0.0,
            a2: 0.0,
            a3: 0.0,
            k: 1.0,
        }
    }

    fn reset(&mut self) {
        self.ic1_l = 0.0;
        self.ic2_l = 0.0;
        self.ic1_r = 0.0;
        self.ic2_r = 0.0;
    }

    #[inline]
    fn process(&mut self, sr: f32, in_l: f32, in_r: f32, params: &[f32; MAX_STAGE_PARAMS], fade: f32) -> (f32, f32) {
        let mix = (params[3] * fade).clamp(0.0, 1.0);
        if mix <= 1e-4 {
            self.ic1_l *= 0.99;
            self.ic2_l *= 0.99;
            self.ic1_r *= 0.99;
            self.ic2_r *= 0.99;
            return (in_l, in_r);
        }
        let cutoff_norm = params[1].clamp(0.0, 1.0);
        let res_norm = params[2].clamp(0.0, 1.0);
        if self.cached_cutoff.is_nan()
            || (cutoff_norm - self.cached_cutoff).abs() > 1e-4
            || (res_norm - self.cached_res).abs() > 1e-4
        {
            self.cached_cutoff = cutoff_norm;
            self.cached_res = res_norm;
            let hz = 25.0 * (18000.0_f32 / 25.0).powf(cutoff_norm);
            let nyq_safe = (sr * 0.45).min(hz.max(20.0));
            let g = (PI * nyq_safe / sr).tan();
            let q = 0.65 + res_norm * res_norm * 7.2;
            let k = 1.0 / q;
            let a1 = 1.0 / (1.0 + g * (g + k));
            let a2 = g * a1;
            let a3 = g * a2;
            self.k = k;
            self.a1 = a1;
            self.a2 = a2;
            self.a3 = a3;
        }

        let k = self.k;
        let a1 = self.a1;
        let a2 = self.a2;
        let a3 = self.a3;

        let v3_l = in_l - self.ic2_l;
        let v1_l = a1 * self.ic1_l + a2 * v3_l;
        let v2_l = self.ic2_l + a2 * self.ic1_l + a3 * v3_l;
        self.ic1_l = flush_denormal(2.0 * v1_l - self.ic1_l);
        self.ic2_l = flush_denormal(2.0 * v2_l - self.ic2_l);

        let v3_r = in_r - self.ic2_r;
        let v1_r = a1 * self.ic1_r + a2 * v3_r;
        let v2_r = self.ic2_r + a2 * self.ic1_r + a3 * v3_r;
        self.ic1_r = flush_denormal(2.0 * v1_r - self.ic1_r);
        self.ic2_r = flush_denormal(2.0 * v2_r - self.ic2_r);

        let mode = params[0];
        let (wet_l, wet_r) = if mode < 0.25 {
            // Low-Pass
            (v2_l, v2_r)
        } else if mode < 0.58 {
            // Band-Pass (with gentle makeup so resonant BP cuts through)
            (v1_l * 1.15, v1_r * 1.15)
        } else if mode < 0.85 {
            // High-Pass
            (in_l - k * v1_l - v2_l, in_r - k * v1_r - v2_r)
        } else {
            // Notch
            (in_l - k * v1_l, in_r - k * v1_r)
        };
        // Gentle ceiling guard against high-Q peaks
        let wl = fast_tanh(wet_l * 0.72) / 0.72;
        let wr = fast_tanh(wet_r * 0.72) / 0.72;
        (in_l + (wl - in_l) * mix, in_r + (wr - in_r) * mix)
    }
}

#[derive(Debug, Clone)]
struct DriveStageState {
    tone_lp: StereoOnePole,
}

impl DriveStageState {
    fn new(sr: f32) -> Self {
        Self {
            tone_lp: StereoOnePole::new(sr, 12000.0),
        }
    }

    fn reset(&mut self) {
        self.tone_lp.reset();
    }

    #[inline]
    fn shape_sample(x: f32, drive: f32, character: f32) -> f32 {
        let driven = x * drive;
        let norm = 1.0 / fast_tanh(drive * 0.72).max(0.35);
        // 0.0: warm symmetric tape tanh
        let tape = fast_tanh(driven) * norm;
        if character <= 0.02 {
            return tape.clamp(-1.15, 1.15);
        }
        // 0.5: asymmetric tube grit (even harmonics)
        let asym = (fast_tanh(driven + 0.22 * (drive - 1.0).min(2.5) * 0.12) - 0.08 * (drive - 1.0).min(2.5) * 0.12) * norm;
        if character <= 0.5 {
            let t = character * 2.0;
            return (tape + (asym - tape) * t).clamp(-1.15, 1.15);
        }
        // 1.0: aggressive harmonic wavefolder
        let fold_in = (driven * 0.45).clamp(-3.5, 3.5);
        let folded = fast_tanh(fast_sin_turns(fold_in * 0.25 + 0.25) * 1.45 + fast_tanh(driven * 0.65) * 0.45);
        let t = (character - 0.5) * 2.0;
        (asym + (folded - asym) * t).clamp(-1.15, 1.15)
    }

    #[inline]
    fn process(&mut self, sr: f32, in_l: f32, in_r: f32, params: &[f32; MAX_STAGE_PARAMS], fade: f32) -> (f32, f32) {
        let mix = (params[3] * fade).clamp(0.0, 1.0);
        if mix <= 1e-4 {
            return (in_l, in_r);
        }
        let amount = params[0].clamp(0.0, 1.0);
        let character = params[1].clamp(0.0, 1.0);
        let tone = params[2].clamp(0.0, 1.0);

        let drive = 1.0 + amount * amount * 14.0 + amount * 2.5;
        let sl = Self::shape_sample(in_l, drive, character);
        let sr_s = Self::shape_sample(in_r, drive, character);

        let tone_hz = 700.0 * (16000.0_f32 / 700.0).powf(tone);
        self.tone_lp.set_cutoff(sr, tone_hz);
        let (tl, tr) = self.tone_lp.process_lp(sl, sr_s);
        (in_l + (tl - in_l) * mix, in_r + (tr - in_r) * mix)
    }
}

#[derive(Debug, Clone)]
struct CrushStageState {
    phase: f32,
    hold_l: f32,
    hold_r: f32,
    cached_bits: f32,
    cached_steps: f32,
}

impl CrushStageState {
    fn new() -> Self {
        Self {
            phase: 0.0,
            hold_l: 0.0,
            hold_r: 0.0,
            cached_bits: f32::NAN,
            cached_steps: 256.0,
        }
    }

    fn reset(&mut self) {
        self.phase = 0.0;
        self.hold_l = 0.0;
        self.hold_r = 0.0;
    }

    #[inline]
    fn process(&mut self, in_l: f32, in_r: f32, params: &[f32; MAX_STAGE_PARAMS], fade: f32) -> (f32, f32) {
        let mix = (params[2] * fade).clamp(0.0, 1.0);
        if mix <= 1e-4 {
            return (in_l, in_r);
        }
        let ds = params[0].clamp(0.0, 1.0);
        let bit_amt = params[1].clamp(0.0, 1.0);
        let sr_div = 1.0 + ds * ds * 30.0;
        self.phase += 1.0;
        if self.phase >= sr_div {
            self.phase -= sr_div;
            if self.cached_bits.is_nan() || (bit_amt - self.cached_bits).abs() > 1e-4 {
                self.cached_bits = bit_amt;
                let bits = (16.0 - bit_amt * 13.5).clamp(2.5, 16.0);
                self.cached_steps = 2.0_f32.powf(bits - 1.0);
            }
            let steps = self.cached_steps;
            let inv = 1.0 / steps;
            self.hold_l = (in_l * steps).round() * inv;
            self.hold_r = (in_r * steps).round() * inv;
        }
        (
            in_l + (self.hold_l - in_l) * mix,
            in_r + (self.hold_r - in_r) * mix,
        )
    }
}

#[derive(Debug, Clone)]
struct ChorusStageState {
    delay: StereoDelayLine,
    lfo_phase: f32,
}

impl ChorusStageState {
    fn new(sr: f32) -> Self {
        // 45 ms stereo delay buffer covers chorus, flanger, and pitch warble
        let cap = (sr * 0.045).ceil() as usize;
        Self {
            delay: StereoDelayLine::new(cap.max(256)),
            lfo_phase: 0.0,
        }
    }

    fn reset(&mut self) {
        self.delay.reset();
        self.lfo_phase = 0.0;
    }

    #[inline]
    fn process(&mut self, sr: f32, in_l: f32, in_r: f32, params: &[f32; MAX_STAGE_PARAMS], fade: f32) -> (f32, f32) {
        let mix = (params[4] * fade).clamp(0.0, 1.0);
        if mix <= 1e-4 {
            // Keep delay line warm to avoid discontinuity when engaging
            self.delay.write(in_l, in_r);
            return (in_l, in_r);
        }
        let rate_hz = 0.08 * (7.0_f32 / 0.08).powf(params[0].clamp(0.0, 1.0));
        let depth_ms = 0.3 + params[1].clamp(0.0, 1.0) * 9.5;
        let base_ms = 0.4 + params[2].clamp(0.0, 1.0) * 18.0;
        // 0.5 = 0 feedback (chorus); <0.5 = negative hollow flanger; >0.5 = bright positive jet
        let fb = ((params[3].clamp(0.0, 1.0) - 0.5) * 2.0 * 0.82).clamp(-0.82, 0.82);

        self.lfo_phase = (self.lfo_phase + rate_hz / sr).fract();
        let lfo_l = 0.5 + 0.5 * fast_sin_turns(self.lfo_phase);
        let lfo_r = 0.5 + 0.5 * fast_sin_turns(self.lfo_phase + 0.25);

        let max_ms = ((self.delay.capacity() - 4) as f32 / sr) * 1000.0;
        let d_l = ((base_ms + lfo_l * depth_ms).min(max_ms) * 0.001 * sr).max(2.0);
        let d_r = ((base_ms + lfo_r * depth_ms).min(max_ms) * 0.001 * sr).max(2.0);
        let (wl, _) = self.delay.read_lerp(d_l);
        let (_, wr) = self.delay.read_lerp(d_r);
        self.delay
            .write(fast_tanh(in_l + wl * fb), fast_tanh(in_r + wr * fb));

        (
            in_l * (1.0 - mix * 0.38) + wl * mix * 0.82,
            in_r * (1.0 - mix * 0.38) + wr * mix * 0.82,
        )
    }
}

#[derive(Debug, Clone)]
struct PhaserStageState {
    ap_l: [f32; 4],
    ap_r: [f32; 4],
    fb_l: f32,
    fb_r: f32,
    lfo_phase: f32,
}

impl PhaserStageState {
    fn new() -> Self {
        Self {
            ap_l: [0.0; 4],
            ap_r: [0.0; 4],
            fb_l: 0.0,
            fb_r: 0.0,
            lfo_phase: 0.0,
        }
    }

    fn reset(&mut self) {
        self.ap_l = [0.0; 4];
        self.ap_r = [0.0; 4];
        self.fb_l = 0.0;
        self.fb_r = 0.0;
        self.lfo_phase = 0.0;
    }

    #[inline]
    fn run_allpass(x: f32, st: &mut [f32; 4], coeff: f32) -> f32 {
        let mut y = x;
        for z in st.iter_mut() {
            let out = -coeff * y + *z;
            *z = flush_denormal(y + coeff * out);
            y = out;
        }
        y
    }

    #[inline]
    fn process(&mut self, sr: f32, in_l: f32, in_r: f32, params: &[f32; MAX_STAGE_PARAMS], fade: f32) -> (f32, f32) {
        let mix = (params[3] * fade).clamp(0.0, 1.0);
        if mix <= 1e-4 {
            return (in_l, in_r);
        }
        let rate_hz = 0.05 * (5.5_f32 / 0.05).powf(params[0].clamp(0.0, 1.0));
        let depth = params[1].clamp(0.0, 1.0);
        let fb = (params[2].clamp(0.0, 1.0) * 0.82).clamp(0.0, 0.82);

        self.lfo_phase = (self.lfo_phase + rate_hz / sr).fract();
        let lfo_l = 0.5 + 0.5 * fast_sin_turns(self.lfo_phase);
        let lfo_r = 0.5 + 0.5 * fast_sin_turns(self.lfo_phase + 0.25);

        let f_min = 180.0_f32;
        let f_max = f_min + depth * 3800.0;
        let hz_l = f_min + lfo_l * (f_max - f_min);
        let hz_r = f_min + lfo_r * (f_max - f_min);
        let w_l = (PI * hz_l / sr).min(1.3);
        let w_r = (PI * hz_r / sr).min(1.3);
        let c_l = (1.0 - w_l) / (1.0 + w_l);
        let c_r = (1.0 - w_r) / (1.0 + w_r);

        let xl = fast_tanh(in_l + self.fb_l * fb);
        let xr = fast_tanh(in_r + self.fb_r * fb);
        let yl = Self::run_allpass(xl, &mut self.ap_l, c_l);
        let yr = Self::run_allpass(xr, &mut self.ap_r, c_r);
        self.fb_l = flush_denormal(yl);
        self.fb_r = flush_denormal(yr);

        let wet_l = (in_l + yl) * 0.55;
        let wet_r = (in_r + yr) * 0.55;
        (in_l + (wet_l - in_l) * mix, in_r + (wet_r - in_r) * mix)
    }
}

#[derive(Debug, Clone)]
struct TremoloStageState {
    phase: f32,
    env_l: f32,
    env_r: f32,
}

impl TremoloStageState {
    const BEAT_DIVS: [f32; 7] = [2.0, 1.0, 0.5, 0.375, 0.25, 0.125, 0.0625];

    fn new() -> Self {
        Self {
            phase: 0.0,
            env_l: 1.0,
            env_r: 1.0,
        }
    }

    fn reset(&mut self) {
        self.phase = 0.0;
        self.env_l = 1.0;
        self.env_r = 1.0;
    }

    #[inline]
    fn shape_wave(phase: f32, shape: f32) -> f32 {
        let p = phase.fract();
        let sine = 0.5 + 0.5 * fast_sin_turns(p);
        let gate = if p < 0.52 { 1.0 } else { 0.0 };
        if shape <= 0.02 {
            sine
        } else if shape >= 0.98 {
            gate
        } else {
            // Smooth morph sine -> pulse -> trance gate
            sine + (gate - sine) * shape
        }
    }

    #[inline]
    fn process(
        &mut self,
        sr: f32,
        bpm: f64,
        in_l: f32,
        in_r: f32,
        params: &[f32; MAX_STAGE_PARAMS],
        fade: f32,
    ) -> (f32, f32) {
        let depth = (params[1] * fade).clamp(0.0, 1.0);
        if depth <= 1e-4 {
            self.env_l += (1.0 - self.env_l) * 0.02;
            self.env_r += (1.0 - self.env_r) * 0.02;
            return (in_l, in_r);
        }
        let idx = ((params[0].clamp(0.0, 1.0) * (Self::BEAT_DIVS.len() - 1) as f32).round()
            as usize)
            .min(Self::BEAT_DIVS.len() - 1);
        let div_beats = Self::BEAT_DIVS[idx];
        let safe_bpm = bpm.clamp(40.0, 240.0) as f32;
        let hz = (safe_bpm / 60.0) / div_beats;
        self.phase = (self.phase + hz / sr).fract();

        let shape = params[2].clamp(0.0, 1.0);
        let pan = params[3].clamp(0.0, 1.0);
        let w_l = Self::shape_wave(self.phase, shape);
        let w_r = Self::shape_wave(self.phase + 0.5 * pan, shape);

        let target_l = 1.0 - depth * (1.0 - w_l);
        let target_r = 1.0 - depth * (1.0 - w_r);
        // ~1.5ms click-free envelope smoothing on hard gates
        let s = (1.0 / (0.0015 * sr).max(4.0)).min(0.5);
        self.env_l += (target_l - self.env_l) * s;
        self.env_r += (target_r - self.env_r) * s;
        (in_l * self.env_l, in_r * self.env_r)
    }
}

#[derive(Debug, Clone)]
struct RingModStageState {
    phase_l: f32,
    phase_r: f32,
}

impl RingModStageState {
    fn new() -> Self {
        Self {
            phase_l: 0.0,
            phase_r: 0.0,
        }
    }

    fn reset(&mut self) {
        self.phase_l = 0.0;
        self.phase_r = 0.0;
    }

    #[inline]
    fn process(&mut self, sr: f32, in_l: f32, in_r: f32, params: &[f32; MAX_STAGE_PARAMS], fade: f32) -> (f32, f32) {
        let mix = (params[2] * fade).clamp(0.0, 1.0);
        if mix <= 1e-4 {
            return (in_l, in_r);
        }
        let freq_l = 22.0 * (2400.0_f32 / 22.0).powf(params[0].clamp(0.0, 1.0));
        let spread = 1.0 + params[1].clamp(0.0, 1.0) * 0.08;
        let freq_r = freq_l * spread;
        self.phase_l = (self.phase_l + freq_l / sr).fract();
        self.phase_r = (self.phase_r + freq_r / sr).fract();
        let mod_l = fast_sin_turns(self.phase_l);
        let mod_r = fast_sin_turns(self.phase_r);
        let wl = in_l * mod_l;
        let wr = in_r * mod_r;
        (in_l + (wl - in_l) * mix, in_r + (wr - in_r) * mix)
    }
}

#[derive(Debug, Clone)]
struct DelayStageState {
    delay: StereoDelayLine,
    smooth_samples: f32,
    fb_hp: StereoOnePole,
    fb_lp: StereoOnePole,
    tail_env: f32,
    tail_hold: usize,
}

impl DelayStageState {
    const DIVS: [f32; 8] = [0.0625, 0.125, 0.1875, 0.25, 0.375, 0.5, 0.75, 1.0];

    fn new(sr: f32) -> Self {
        // 1.6s covers 1 full beat at 40 BPM (1.5s)
        let cap = (sr * 1.6).ceil() as usize;
        Self {
            delay: StereoDelayLine::new(cap.max(1024)),
            smooth_samples: sr * 0.36,
            fb_hp: StereoOnePole::new(sr, 220.0),
            fb_lp: StereoOnePole::new(sr, 4800.0),
            tail_env: 0.0,
            tail_hold: 0,
        }
    }

    fn reset(&mut self) {
        self.delay.reset();
        self.fb_hp.reset();
        self.fb_lp.reset();
        self.tail_env = 0.0;
        self.tail_hold = 0;
    }

    #[inline]
    fn has_tail(&self) -> bool {
        self.tail_env > 1e-4 || self.tail_hold > 0
    }

    #[inline]
    fn process(
        &mut self,
        sr: f32,
        bpm: f64,
        in_l: f32,
        in_r: f32,
        params: &[f32; MAX_STAGE_PARAMS],
        active: bool,
        fade: f32,
    ) -> (f32, f32) {
        let mix = if active {
            (params[4] * fade).clamp(0.0, 1.0)
        } else {
            0.0
        };
        if mix <= 1e-4 && !self.has_tail() {
            return (in_l, in_r);
        }

        let idx = ((params[0].clamp(0.0, 1.0) * (Self::DIVS.len() - 1) as f32).round() as usize)
            .min(Self::DIVS.len() - 1);
        let beats = Self::DIVS[idx];
        let safe_bpm = bpm.clamp(40.0, 240.0) as f32;
        let target_samples = ((60.0 / safe_bpm) * beats * sr)
            .clamp(64.0, (self.delay.capacity() - 8) as f32);
        self.smooth_samples += (target_samples - self.smooth_samples) * 0.002;

        let pp = params[3].clamp(0.0, 1.0);
        let (dl_l, dl_r) = self.delay.read_lerp(self.smooth_samples);
        let (_, dl_r_off) = self.delay.read_lerp(
            (self.smooth_samples * (1.0 + pp * 0.02)).min((self.delay.capacity() - 4) as f32),
        );
        let tap_l = dl_l;
        let tap_r = dl_r + (dl_r_off - dl_r) * pp;

        let tone = params[2].clamp(0.0, 1.0);
        let hp_hz = 110.0 + tone * tone * 950.0;
        let lp_hz = 1800.0 + tone * 7200.0;
        self.fb_hp.set_cutoff(sr, hp_hz);
        self.fb_lp.set_cutoff(sr, lp_hz);
        let (fl, fr) = self.fb_hp.process_hp(tap_l, tap_r);
        let (fl, fr) = self.fb_lp.process_lp(fl, fr);

        let fb = if mix > 1e-4 {
            (params[1].clamp(0.0, 1.0) * 0.86).clamp(0.0, 0.86)
        } else {
            0.55
        };
        let send = (mix * 1.15).min(1.0);
        let fb_in_l = fl * (1.0 - pp) + fr * pp;
        let fb_in_r = fr * (1.0 - pp) + fl * pp;
        let next_l = fast_tanh(in_l * send + fb_in_l * fb);
        let next_r = fast_tanh(in_r * send + fb_in_r * fb);
        self.delay.write(next_l, next_r);

        let peak = tap_l.abs().max(tap_r.abs());
        let write_peak = next_l.abs().max(next_r.abs());
        if write_peak > 1e-4 {
            self.tail_hold = (self.smooth_samples.ceil() as usize).saturating_add(1024);
        } else {
            self.tail_hold = self.tail_hold.saturating_sub(1);
        }
        if peak > self.tail_env {
            self.tail_env = peak;
        } else {
            self.tail_env = flush_denormal(self.tail_env * 0.9995);
            if self.tail_env < 1e-6 {
                self.tail_env = 0.0;
            }
        }

        let wet_gain = if mix > 1e-4 {
            0.3 + mix * 0.65
        } else {
            0.55
        };
        (in_l + tap_l * wet_gain, in_r + tap_r * wet_gain)
    }
}

#[derive(Debug, Clone)]
struct ReverbStageState {
    reverb: StereoReverb,
}

impl ReverbStageState {
    fn new(sr: f32) -> Self {
        Self {
            reverb: StereoReverb::new(sr),
        }
    }

    fn reset(&mut self) {
        self.reverb.reset();
    }

    #[inline]
    fn has_tail(&self) -> bool {
        self.reverb.has_tail()
    }

    #[inline]
    fn process(
        &mut self,
        in_l: f32,
        in_r: f32,
        params: &[f32; MAX_STAGE_PARAMS],
        active: bool,
        fade: f32,
    ) -> (f32, f32) {
        let mix = if active {
            (params[3] * fade).clamp(0.0, 1.0)
        } else {
            0.0
        };
        if mix <= 1e-4 && !self.reverb.has_tail() {
            return (in_l, in_r);
        }
        let room = 0.35 + params[0].clamp(0.0, 1.0) * 0.60;
        let damp = 0.08 + params[1].clamp(0.0, 1.0) * 0.74;
        let hp_hz = 60.0 * (2200.0_f32 / 60.0).powf(params[2].clamp(0.0, 1.0));
        let send = (mix * 1.15).min(1.0);
        let (wl, wr) = self
            .reverb
            .process_wet(in_l * send, in_r * send, room, damp, hp_hz);
        let wet_level = if mix > 1e-4 {
            0.35 + mix * 0.75
        } else {
            0.55
        };
        let dry_gain = 1.0 - mix * 0.25;
        (
            in_l * dry_gain + wl * wet_level,
            in_r * dry_gain + wr * wet_level,
        )
    }
}

#[derive(Debug, Clone)]
struct WidthPunchStageState {
    sub_lp: StereoOnePole,
    env: f32,
}

impl WidthPunchStageState {
    fn new(sr: f32) -> Self {
        Self {
            sub_lp: StereoOnePole::new(sr, 140.0),
            env: 0.05,
        }
    }

    fn reset(&mut self) {
        self.sub_lp.reset();
        self.env = 0.05;
    }

    #[inline]
    fn process(&mut self, in_l: f32, in_r: f32, params: &[f32; MAX_STAGE_PARAMS], fade: f32) -> (f32, f32) {
        let width_raw = params[0].clamp(0.0, 1.0);
        let punch = (params[1] * fade).clamp(0.0, 1.0);
        let duck = (params[2] * fade).clamp(0.0, 0.85);
        let width_delta = (width_raw - 0.5) * fade;
        if width_delta.abs() <= 1e-4 && punch <= 1e-4 && duck <= 1e-4 {
            return (in_l, in_r);
        }

        // Split sub (<140Hz) so widening keeps club bass phase-coherent and mono-safe
        let (sub_l, sub_r) = self.sub_lp.process_lp(in_l, in_r);
        let hi_l = in_l - sub_l;
        let hi_r = in_r - sub_r;

        let sub_m = (sub_l + sub_r) * 0.5;
        let sub_s = (sub_l - sub_r) * 0.5;
        // Gently tighten sub width when widening highs
        let sub_side_scale = if width_delta > 0.0 {
            1.0 - (width_delta * 1.4).min(0.85)
        } else {
            (1.0 + width_delta * 2.0).max(0.0)
        };
        let out_sub_l = sub_m + sub_s * sub_side_scale;
        let out_sub_r = sub_m - sub_s * sub_side_scale;

        let hi_m = (hi_l + hi_r) * 0.5;
        let hi_s = (hi_l - hi_r) * 0.5;
        let width_gain = if width_delta >= 0.0 {
            1.0 + width_delta * 2.4
        } else {
            (1.0 + width_delta * 2.0).max(0.0)
        };
        let mut l = out_sub_l + hi_m + hi_s * width_gain;
        let mut r = out_sub_r + hi_m - hi_s * width_gain;

        // OTT-style upward/downward dynamic glue
        if punch > 1e-4 {
            let level = l.abs().max(r.abs());
            let coeff = if level > self.env { 0.015 } else { 0.0008 };
            self.env = flush_denormal(self.env + (level - self.env) * coeff);
            let target = 0.32_f32;
            let ratio_gain = (target / self.env.max(0.035)).clamp(0.55, 2.35);
            let dyn_gain = 1.0 + (ratio_gain - 1.0) * punch * 0.55;
            l = fast_tanh(l * dyn_gain * 0.92) / 0.92;
            r = fast_tanh(r * dyn_gain * 0.92) / 0.92;
        }

        let level_trim = 1.0 - duck * 0.65;
        (l * level_trim, r * level_trim)
    }
}

#[derive(Debug, Clone)]
enum StageDspState {
    Filter(SvfStageState),
    Drive(DriveStageState),
    Crush(CrushStageState),
    Chorus(ChorusStageState),
    Phaser(PhaserStageState),
    Tremolo(TremoloStageState),
    RingMod(RingModStageState),
    Delay(DelayStageState),
    Reverb(ReverbStageState),
    WidthPunch(WidthPunchStageState),
}

impl StageDspState {
    fn new(kind: SuperknobModuleKind, sr: f32) -> Self {
        match kind {
            SuperknobModuleKind::Filter => StageDspState::Filter(SvfStageState::new()),
            SuperknobModuleKind::Drive => StageDspState::Drive(DriveStageState::new(sr)),
            SuperknobModuleKind::Crush => StageDspState::Crush(CrushStageState::new()),
            SuperknobModuleKind::Chorus => StageDspState::Chorus(ChorusStageState::new(sr)),
            SuperknobModuleKind::Phaser => StageDspState::Phaser(PhaserStageState::new()),
            SuperknobModuleKind::Tremolo => StageDspState::Tremolo(TremoloStageState::new()),
            SuperknobModuleKind::RingMod => StageDspState::RingMod(RingModStageState::new()),
            SuperknobModuleKind::Delay => StageDspState::Delay(DelayStageState::new(sr)),
            SuperknobModuleKind::Reverb => StageDspState::Reverb(ReverbStageState::new(sr)),
            SuperknobModuleKind::WidthPunch => {
                StageDspState::WidthPunch(WidthPunchStageState::new(sr))
            }
        }
    }

    fn kind(&self) -> SuperknobModuleKind {
        match self {
            StageDspState::Filter(_) => SuperknobModuleKind::Filter,
            StageDspState::Drive(_) => SuperknobModuleKind::Drive,
            StageDspState::Crush(_) => SuperknobModuleKind::Crush,
            StageDspState::Chorus(_) => SuperknobModuleKind::Chorus,
            StageDspState::Phaser(_) => SuperknobModuleKind::Phaser,
            StageDspState::Tremolo(_) => SuperknobModuleKind::Tremolo,
            StageDspState::RingMod(_) => SuperknobModuleKind::RingMod,
            StageDspState::Delay(_) => SuperknobModuleKind::Delay,
            StageDspState::Reverb(_) => SuperknobModuleKind::Reverb,
            StageDspState::WidthPunch(_) => SuperknobModuleKind::WidthPunch,
        }
    }

    fn reset(&mut self) {
        match self {
            StageDspState::Filter(s) => s.reset(),
            StageDspState::Drive(s) => s.reset(),
            StageDspState::Crush(s) => s.reset(),
            StageDspState::Chorus(s) => s.reset(),
            StageDspState::Phaser(s) => s.reset(),
            StageDspState::Tremolo(s) => s.reset(),
            StageDspState::RingMod(s) => s.reset(),
            StageDspState::Delay(s) => s.reset(),
            StageDspState::Reverb(s) => s.reset(),
            StageDspState::WidthPunch(s) => s.reset(),
        }
    }

    #[inline]
    fn has_tail(&self) -> bool {
        match self {
            StageDspState::Delay(s) => s.has_tail(),
            StageDspState::Reverb(s) => s.has_tail(),
            _ => false,
        }
    }

    #[inline]
    fn process(
        &mut self,
        sr: f32,
        bpm: f64,
        in_l: f32,
        in_r: f32,
        params: &[f32; MAX_STAGE_PARAMS],
        active: bool,
        fade: f32,
    ) -> (f32, f32) {
        match self {
            StageDspState::Filter(s) => s.process(sr, in_l, in_r, params, fade),
            StageDspState::Drive(s) => s.process(sr, in_l, in_r, params, fade),
            StageDspState::Crush(s) => s.process(in_l, in_r, params, fade),
            StageDspState::Chorus(s) => s.process(sr, in_l, in_r, params, fade),
            StageDspState::Phaser(s) => s.process(sr, in_l, in_r, params, fade),
            StageDspState::Tremolo(s) => s.process(sr, bpm, in_l, in_r, params, fade),
            StageDspState::RingMod(s) => s.process(sr, in_l, in_r, params, fade),
            StageDspState::Delay(s) => s.process(sr, bpm, in_l, in_r, params, active, fade),
            StageDspState::Reverb(s) => s.process(in_l, in_r, params, active, fade),
            StageDspState::WidthPunch(s) => s.process(in_l, in_r, params, fade),
        }
    }
}

/// Real-time stereo processor for one active Superknob on a lane.
#[derive(Debug, Clone)]
pub struct SuperknobProcessor {
    sample_rate: f32,
    preset_id_hash: u64,
    config: Arc<CompiledSuperknob>,
    stages: Vec<StageDspState>,
    param_smooth: GainSmoother,
    eval_buf: [[f32; MAX_STAGE_PARAMS]; MAX_SUPERKNOB_STAGES],
}

/// Stable FNV-1a 64-bit hash used to match `preset_id` on the audio thread without String allocs.
pub fn hash_preset_id(id: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in id.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

impl SuperknobProcessor {
    /// Instantiate a ready-to-run RT processor OFF the audio thread.
    pub fn from_preset(preset: &SuperknobPreset, sample_rate: f32, initial_param: f32) -> Self {
        let sr = sample_rate.max(8000.0);
        let compiled = Arc::new(preset.compile());
        let mut stages = Vec::with_capacity(compiled.stage_count);
        for i in 0..compiled.stage_count {
            stages.push(StageDspState::new(compiled.stage_kinds[i], sr));
        }
        Self {
            sample_rate: sr,
            preset_id_hash: hash_preset_id(&preset.id),
            config: compiled,
            stages,
            param_smooth: GainSmoother::new(initial_param.clamp(-1.0, 1.0), sr, 8.0),
            eval_buf: [[0.0; MAX_STAGE_PARAMS]; MAX_SUPERKNOB_STAGES],
        }
    }

    pub fn preset_id_hash(&self) -> u64 {
        self.preset_id_hash
    }

    pub fn is_post_fader(&self) -> bool {
        self.config.post_fader
    }

    /// True if `compiled` has identical stage count and module kinds, so it can be hot-swapped
    /// without resetting delay/reverb buffers or reallocating stages.
    pub fn matches_topology(&self, compiled: &CompiledSuperknob) -> bool {
        if self.stages.len() != compiled.stage_count {
            return false;
        }
        for i in 0..compiled.stage_count {
            if self.stages[i].kind() != compiled.stage_kinds[i] {
                return false;
            }
        }
        true
    }

    /// Hot-swap parameters/mappings in place on the RT thread, returning the old `Arc` for
    /// deferred drop off-thread.
    pub fn swap_config(&mut self, next: Arc<CompiledSuperknob>) -> Arc<CompiledSuperknob> {
        std::mem::replace(&mut self.config, next)
    }

    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let sr = sample_rate.max(8000.0);
        let target = self.param_smooth.current();
        self.sample_rate = sr;
        self.param_smooth = GainSmoother::new(target, sr, 8.0);
        for i in 0..self.stages.len() {
            let kind = self.stages[i].kind();
            self.stages[i] = StageDspState::new(kind, sr);
        }
    }

    pub fn reset(&mut self) {
        for s in &mut self.stages {
            s.reset();
        }
    }

    #[inline]
    pub fn set_param(&mut self, value: f32) {
        self.param_smooth.set_target(value.clamp(-1.0, 1.0));
    }

    #[inline]
    pub fn has_tail(&self) -> bool {
        self.stages.iter().any(StageDspState::has_tail)
    }

    #[inline]
    pub fn is_fast_bypass(&self) -> bool {
        self.param_smooth.is_settled()
            && self.param_smooth.current().abs() < 0.015
            && !self.has_tail()
    }

    #[inline]
    pub fn process_stereo(&mut self, in_l: f32, in_r: f32, bpm: f64) -> (f32, f32) {
        let p = self.param_smooth.next();
        let active = p.abs() >= 0.015;
        if !active && !self.has_tail() {
            return (in_l, in_r);
        }
        let amount = ((p.abs() - 0.015) / 0.985).clamp(0.0, 1.0);
        let fade = if active { (amount / 0.05).min(1.0) } else { 0.0 };

        self.config.evaluate(p, &mut self.eval_buf);
        let mut l = in_l;
        let mut r = in_r;
        let sr = self.sample_rate;
        let n = self.stages.len().min(self.config.stage_count);
        for i in 0..n {
            if !self.config.stage_enabled[i] {
                continue;
            }
            let (nl, nr) =
                self.stages[i].process(sr, bpm, l, r, &self.eval_buf[i], active, fade);
            l = nl;
            r = nr;
        }
        (
            if l.is_finite() { l.clamp(-4.0, 4.0) } else { 0.0 },
            if r.is_finite() { r.clamp(-4.0, 4.0) } else { 0.0 },
        )
    }

    #[inline]
    pub fn process_block(&mut self, buf: &mut [f32], frames: usize, bpm: f64) {
        if frames == 0 || self.is_fast_bypass() {
            return;
        }
        let n = frames.min(buf.len() / 2);
        for i in 0..n {
            let (l, r) = self.process_stereo(buf[i * 2], buf[i * 2 + 1], bpm);
            buf[i * 2] = l;
            buf[i * 2 + 1] = r;
        }
    }
}

// ============================================================================
// Curated Factory Superknobs Library (14 DJ / Mashup-Tuned 1-Knob Racks)
// ============================================================================

fn st(kind: SuperknobModuleKind, base_params: [f32; MAX_STAGE_PARAMS]) -> SuperknobStage {
    SuperknobStage {
        kind,
        enabled: true,
        base_params,
    }
}

fn mp(
    stage_idx: usize,
    param_idx: usize,
    min: f32,
    max: f32,
    curve: MacroCurve,
    polarity: MacroPolarity,
) -> SuperknobMapping {
    SuperknobMapping {
        stage_idx,
        param_idx,
        min,
        max,
        curve,
        polarity,
    }
}

/// Returns the built-in curated catalog of 14 musical 1-knob Superknobs.
pub fn builtin_superknobs() -> Vec<SuperknobPreset> {
    use MacroCurve::*;
    use MacroPolarity::*;
    use SuperknobCategory as Cat;
    use SuperknobModuleKind::*;

    vec![
        // 1. WASH OUT — Ultimate DJ Build & Transition Wash
        SuperknobPreset {
            id: "sk_wash_out".into(),
            name: "Wash Out".into(),
            short: "WSH".into(),
            category: Cat::Transition,
            accent: "#38bdf8".into(),
            left_label: "SINK".into(),
            right_label: "WASH".into(),
            description: "Left sinks into a dark muffled room; right sweeps HP + ping-pong echo + festival hall wash.".into(),
            builtin: true,
            post_fader: true,
            stages: vec![
                st(Filter, [0.67, 0.08, 0.25, 0.0, 0.0]),
                st(Delay, [0.86, 0.4, 0.85, 0.85, 0.0]),
                st(Reverb, [0.75, 0.2, 0.45, 0.0, 0.0]),
                st(WidthPunch, [0.5, 0.0, 0.0, 0.0, 0.0]),
            ],
            mappings: vec![
                // Left: LP sink + dark room
                mp(0, 0, 0.0, 0.0, Linear, Left),
                mp(0, 1, 0.92, 0.16, Log, Left),
                mp(0, 3, 0.0, 1.0, Log, Left),
                mp(2, 0, 0.55, 0.82, Linear, Left),
                mp(2, 1, 0.65, 0.85, Linear, Left),
                mp(2, 3, 0.0, 0.68, Linear, Left),
                // Right: HP build + dotted-8th ping-pong + airy hall + subtle dry duck
                mp(0, 0, 0.67, 0.67, Linear, Right),
                mp(0, 1, 0.08, 0.68, Exp, Right),
                mp(0, 2, 0.18, 0.42, Linear, Right),
                mp(0, 3, 0.0, 1.0, Log, Right),
                mp(1, 1, 0.35, 0.78, Linear, Right),
                mp(1, 4, 0.0, 0.58, SCurve, Right),
                mp(2, 0, 0.74, 0.95, Linear, Right),
                mp(2, 1, 0.25, 0.08, Linear, Right),
                mp(2, 2, 0.35, 0.88, Linear, Right),
                mp(2, 3, 0.0, 0.88, SCurve, Right),
                mp(3, 0, 0.5, 0.88, Linear, Right),
                mp(3, 2, 0.0, 0.42, Exp, Right),
            ],
        },
        // 2. FAT SHREDDER — Analog Punch to Wavefold Shred
        SuperknobPreset {
            id: "sk_fat_shredder".into(),
            name: "Fat Shredder".into(),
            short: "SHD".into(),
            category: Cat::Drive,
            accent: "#ef4444".into(),
            left_label: "FAT".into(),
            right_label: "SHRED".into(),
            description: "Left adds warm OTT glue & analog tape weight; right unleashes aggressive wavefold shred + width.".into(),
            builtin: true,
            post_fader: false,
            stages: vec![
                st(WidthPunch, [0.5, 0.0, 0.0, 0.0, 0.0]),
                st(Drive, [0.25, 0.1, 0.82, 0.0, 0.0]),
                st(Filter, [0.0, 0.95, 0.2, 0.0, 0.0]),
            ],
            mappings: vec![
                // Left: Fat analog glue
                mp(0, 1, 0.0, 0.85, Linear, Left),
                mp(1, 0, 0.15, 0.62, Linear, Left),
                mp(1, 1, 0.0, 0.22, Linear, Left),
                mp(1, 2, 0.75, 0.52, Linear, Left),
                mp(1, 3, 0.0, 0.88, Log, Left),
                // Right: Aggressive wavefold shred + stereo width
                mp(0, 0, 0.5, 0.84, Linear, Right),
                mp(0, 1, 0.2, 0.95, Linear, Right),
                mp(1, 0, 0.3, 0.96, SCurve, Right),
                mp(1, 1, 0.35, 1.0, Linear, Right),
                mp(1, 2, 0.75, 0.95, Linear, Right),
                mp(1, 3, 0.0, 0.95, Log, Right),
            ],
        },
        // 3. INTERGALACTIC TELEPHONE — Vintage Radio to Sci-Fi Comms
        SuperknobPreset {
            id: "sk_telephone".into(),
            name: "Telephone".into(),
            short: "TEL".into(),
            category: Cat::LoFi,
            accent: "#f59e0b".into(),
            left_label: "RADIO".into(),
            right_label: "COMMS".into(),
            description: "Left dials in dusty lo-fi radio warmth; right focuses a nasal telephone band with bitcrush & alien shimmer.".into(),
            builtin: true,
            post_fader: false,
            stages: vec![
                st(Filter, [0.38, 0.52, 0.35, 0.0, 0.0]),
                st(Drive, [0.4, 0.35, 0.62, 0.0, 0.0]),
                st(Crush, [0.2, 0.2, 0.0, 0.0, 0.0]),
                st(RingMod, [0.55, 0.3, 0.0, 0.0, 0.0]),
            ],
            mappings: vec![
                // Left: Warm vintage radio
                mp(0, 0, 0.38, 0.38, Linear, Left),
                mp(0, 1, 0.48, 0.56, Linear, Left),
                mp(0, 2, 0.2, 0.45, Linear, Left),
                mp(0, 3, 0.0, 0.95, Log, Left),
                mp(1, 0, 0.2, 0.55, Linear, Left),
                mp(1, 3, 0.0, 0.72, Linear, Left),
                mp(2, 0, 0.05, 0.22, Exp, Left),
                mp(2, 2, 0.0, 0.32, Linear, Left),
                // Right: Intergalactic comms
                mp(0, 0, 0.38, 0.38, Linear, Right),
                mp(0, 1, 0.52, 0.68, Linear, Right),
                mp(0, 2, 0.35, 0.62, Linear, Right),
                mp(0, 3, 0.0, 1.0, Log, Right),
                mp(2, 0, 0.15, 0.52, Linear, Right),
                mp(2, 1, 0.2, 0.58, Linear, Right),
                mp(2, 2, 0.0, 0.55, Linear, Right),
                mp(3, 0, 0.48, 0.76, Linear, Right),
                mp(3, 2, 0.0, 0.32, Exp, Right),
            ],
        },
        // 4. GHOST IN THE SYSTEM — Haunted Echoes & Ethereal Blur
        SuperknobPreset {
            id: "sk_ghost_system".into(),
            name: "Ghost System".into(),
            short: "GHO".into(),
            category: Cat::Space,
            accent: "#8b5cf6".into(),
            left_label: "HAUNT".into(),
            right_label: "GHOST".into(),
            description: "Left creates dark hollow tape reflections; right spins a phaser-washed ethereal cloud.".into(),
            builtin: true,
            post_fader: true,
            stages: vec![
                st(Phaser, [0.22, 0.65, 0.5, 0.0, 0.0]),
                st(Chorus, [0.18, 0.55, 0.18, 0.22, 0.0]),
                st(Delay, [0.58, 0.52, 0.45, 0.75, 0.0]),
                st(Reverb, [0.78, 0.3, 0.4, 0.0, 0.0]),
            ],
            mappings: vec![
                // Left: Haunted hollow echo
                mp(1, 3, 0.35, 0.14, Linear, Left),
                mp(1, 4, 0.0, 0.65, Linear, Left),
                mp(2, 0, 0.55, 0.55, Linear, Left),
                mp(2, 1, 0.35, 0.78, Linear, Left),
                mp(2, 2, 0.32, 0.15, Linear, Left),
                mp(2, 4, 0.0, 0.68, Linear, Left),
                mp(3, 1, 0.55, 0.8, Linear, Left),
                mp(3, 3, 0.0, 0.55, Linear, Left),
                // Right: Ethereal phaser cloud
                mp(0, 0, 0.18, 0.58, Linear, Right),
                mp(0, 2, 0.35, 0.76, Linear, Right),
                mp(0, 3, 0.0, 0.78, Linear, Right),
                mp(2, 0, 0.86, 0.86, Linear, Right),
                mp(2, 1, 0.42, 0.82, Linear, Right),
                mp(2, 2, 0.65, 0.92, Linear, Right),
                mp(2, 4, 0.0, 0.65, SCurve, Right),
                mp(3, 0, 0.72, 0.94, Linear, Right),
                mp(3, 1, 0.25, 0.08, Linear, Right),
                mp(3, 3, 0.0, 0.82, SCurve, Right),
            ],
        },
        // 5. LESS GO FLUTTER — Rhythmic Auto-Pan & Stutter Gate
        SuperknobPreset {
            id: "sk_flutter".into(),
            name: "Flutter".into(),
            short: "FLR".into(),
            category: Cat::Rhythm,
            accent: "#10b981".into(),
            left_label: "SWIRL".into(),
            right_label: "GATE".into(),
            description: "Left spins a beat-synced stereo auto-pan flutter; right chops into a tight 1/16 trance gate with airy echo.".into(),
            builtin: true,
            post_fader: true,
            stages: vec![
                st(Tremolo, [0.65, 0.0, 0.2, 0.85, 0.0]),
                st(Chorus, [0.35, 0.55, 0.42, 0.5, 0.0]),
                st(Filter, [0.67, 0.1, 0.25, 0.0, 0.0]),
                st(Delay, [0.72, 0.42, 0.75, 0.8, 0.0]),
            ],
            mappings: vec![
                // Left: Smooth auto-pan flutter + lush chorus
                mp(0, 0, 0.45, 0.75, Linear, Left),
                mp(0, 1, 0.0, 0.92, Log, Left),
                mp(0, 2, 0.05, 0.25, Linear, Left),
                mp(0, 3, 0.65, 1.0, Linear, Left),
                mp(1, 4, 0.0, 0.58, Linear, Left),
                // Right: Sharp rhythmic gate + HP lift + echo tail
                mp(0, 0, 0.65, 0.92, Linear, Right),
                mp(0, 1, 0.0, 1.0, Log, Right),
                mp(0, 2, 0.65, 1.0, Linear, Right),
                mp(0, 3, 0.15, 0.45, Linear, Right),
                mp(2, 1, 0.12, 0.48, Exp, Right),
                mp(2, 3, 0.0, 0.85, Exp, Right),
                mp(3, 4, 0.0, 0.42, Exp, Right),
            ],
        },
        // 6. BASSMOVER — Sub Focus & Resonant Growl
        SuperknobPreset {
            id: "sk_bassmover".into(),
            name: "Bassmover".into(),
            short: "BAS".into(),
            category: Cat::Drive,
            accent: "#f97316".into(),
            left_label: "SUB".into(),
            right_label: "GROWL".into(),
            description: "Left locks mono sub weight with warm tape compression; right morphs into a talking phaser bass growl.".into(),
            builtin: true,
            post_fader: false,
            stages: vec![
                st(WidthPunch, [0.5, 0.0, 0.0, 0.0, 0.0]),
                st(Drive, [0.3, 0.45, 0.7, 0.0, 0.0]),
                st(Phaser, [0.28, 0.7, 0.55, 0.0, 0.0]),
                st(Filter, [0.0, 0.8, 0.3, 0.0, 0.0]),
            ],
            mappings: vec![
                // Left: Mono-focused sub glue
                mp(0, 0, 0.5, 0.15, Linear, Left),
                mp(0, 1, 0.0, 0.9, Linear, Left),
                mp(1, 0, 0.1, 0.42, Linear, Left),
                mp(1, 1, 0.0, 0.18, Linear, Left),
                mp(1, 3, 0.0, 0.65, Linear, Left),
                mp(3, 0, 0.0, 0.0, Linear, Left),
                mp(3, 1, 0.85, 0.35, Linear, Left),
                mp(3, 3, 0.0, 0.85, Linear, Left),
                // Right: Growling phaser bass
                mp(0, 0, 0.5, 0.82, Linear, Right),
                mp(0, 1, 0.25, 0.85, Linear, Right),
                mp(1, 0, 0.25, 0.82, Linear, Right),
                mp(1, 1, 0.35, 0.78, Linear, Right),
                mp(1, 3, 0.0, 0.92, Log, Right),
                mp(2, 0, 0.18, 0.62, Linear, Right),
                mp(2, 2, 0.35, 0.78, Linear, Right),
                mp(2, 3, 0.0, 0.82, Linear, Right),
            ],
        },
        // 7. SWEETNESS — Lush Chorus, Width & Airy Sparkle
        SuperknobPreset {
            id: "sk_sweetness".into(),
            name: "Sweetness".into(),
            short: "SWT".into(),
            category: Cat::Polish,
            accent: "#ec4899".into(),
            left_label: "WARM".into(),
            right_label: "GLOW".into(),
            description: "Left wraps stems in warm analog glue & micro-chorus; right opens stereo width with dreamy sparkle.".into(),
            builtin: true,
            post_fader: true,
            stages: vec![
                st(Drive, [0.18, 0.05, 0.72, 0.0, 0.0]),
                st(Chorus, [0.22, 0.45, 0.52, 0.5, 0.0]),
                st(WidthPunch, [0.5, 0.0, 0.0, 0.0, 0.0]),
                st(Reverb, [0.68, 0.18, 0.55, 0.0, 0.0]),
            ],
            mappings: vec![
                // Left: Warm analog sweetness
                mp(0, 0, 0.08, 0.34, Linear, Left),
                mp(0, 3, 0.0, 0.58, Linear, Left),
                mp(1, 4, 0.0, 0.48, Linear, Left),
                mp(2, 1, 0.0, 0.55, Linear, Left),
                // Right: Wide dreamy sparkle
                mp(1, 0, 0.18, 0.36, Linear, Right),
                mp(1, 1, 0.35, 0.72, Linear, Right),
                mp(1, 4, 0.0, 0.68, Linear, Right),
                mp(2, 0, 0.5, 0.94, Linear, Right),
                mp(2, 1, 0.0, 0.45, Linear, Right),
                mp(3, 0, 0.62, 0.86, Linear, Right),
                mp(3, 1, 0.22, 0.06, Linear, Right),
                mp(3, 3, 0.0, 0.62, SCurve, Right),
            ],
        },
        // 8. JET RISER — Tension Flanger + HP Build
        SuperknobPreset {
            id: "sk_jet_riser".into(),
            name: "Jet Riser".into(),
            short: "RSR".into(),
            category: Cat::Transition,
            accent: "#06b6d4".into(),
            left_label: "HOLLOW".into(),
            right_label: "RISER".into(),
            description: "Left dives into a dark hollow flanger; right ramps jet resonance + HP sweep + hall tension into a drop.".into(),
            builtin: true,
            post_fader: true,
            stages: vec![
                st(Chorus, [0.3, 0.5, 0.08, 0.5, 0.0]),
                st(Filter, [0.67, 0.08, 0.35, 0.0, 0.0]),
                st(Reverb, [0.78, 0.18, 0.5, 0.0, 0.0]),
            ],
            mappings: vec![
                // Left: Deep hollow flanger + LP
                mp(0, 0, 0.18, 0.42, Linear, Left),
                mp(0, 2, 0.12, 0.06, Linear, Left),
                mp(0, 3, 0.35, 0.06, Linear, Left),
                mp(0, 4, 0.0, 0.82, Log, Left),
                mp(1, 0, 0.0, 0.0, Linear, Left),
                mp(1, 1, 0.92, 0.24, Linear, Left),
                mp(1, 3, 0.0, 0.85, Linear, Left),
                // Right: Jet tension riser
                mp(0, 0, 0.25, 0.82, Exp, Right),
                mp(0, 2, 0.08, 0.02, Linear, Right),
                mp(0, 3, 0.68, 0.96, Linear, Right),
                mp(0, 4, 0.0, 0.88, Log, Right),
                mp(1, 0, 0.67, 0.67, Linear, Right),
                mp(1, 1, 0.1, 0.72, Exp, Right),
                mp(1, 2, 0.22, 0.58, Linear, Right),
                mp(1, 3, 0.0, 1.0, Log, Right),
                mp(2, 0, 0.72, 0.92, Linear, Right),
                mp(2, 3, 0.0, 0.68, Exp, Right),
            ],
        },
        // 9. LO-FI MELT — Vinyl Warble to Digital Crunch
        SuperknobPreset {
            id: "sk_lofi_melt".into(),
            name: "Lo-Fi Melt".into(),
            short: "LFI".into(),
            category: Cat::LoFi,
            accent: "#eab308".into(),
            left_label: "TAPE".into(),
            right_label: "MELT".into(),
            description: "Left adds dusty vinyl pitch wobble & warm LP roll-off; right melts stems into resonant bitcrushed grit.".into(),
            builtin: true,
            post_fader: false,
            stages: vec![
                st(Chorus, [0.35, 0.4, 0.25, 0.5, 0.0]),
                st(Crush, [0.3, 0.3, 0.0, 0.0, 0.0]),
                st(Drive, [0.25, 0.15, 0.55, 0.0, 0.0]),
                st(Filter, [0.0, 0.85, 0.2, 0.0, 0.0]),
            ],
            mappings: vec![
                // Left: Dusty tape warble
                mp(0, 0, 0.22, 0.48, Linear, Left),
                mp(0, 1, 0.25, 0.72, Linear, Left),
                mp(0, 4, 0.0, 0.72, Linear, Left),
                mp(2, 0, 0.15, 0.45, Linear, Left),
                mp(2, 3, 0.0, 0.58, Linear, Left),
                mp(3, 0, 0.0, 0.0, Linear, Left),
                mp(3, 1, 0.88, 0.36, Linear, Left),
                mp(3, 3, 0.0, 0.9, Linear, Left),
                // Right: Digital melt
                mp(1, 0, 0.1, 0.85, Exp, Right),
                mp(1, 1, 0.15, 0.82, Linear, Right),
                mp(1, 2, 0.0, 0.92, Log, Right),
                mp(3, 0, 0.67, 0.67, Linear, Right),
                mp(3, 1, 0.12, 0.45, Linear, Right),
                mp(3, 2, 0.25, 0.55, Linear, Right),
                mp(3, 3, 0.0, 0.75, Linear, Right),
            ],
        },
        // 10. DUB CAVERN — Tape Dub to Infinite Dotted-8th Cavern
        SuperknobPreset {
            id: "sk_dub_cavern".into(),
            name: "Dub Cavern".into(),
            short: "CVN".into(),
            category: Cat::Space,
            accent: "#14b8a6".into(),
            left_label: "TAPE".into(),
            right_label: "CAVERN".into(),
            description: "Left feeds warm 1/2-beat tape dubs into a cozy room; right opens an endless dotted-8th cavern.".into(),
            builtin: true,
            post_fader: true,
            stages: vec![
                st(Delay, [0.72, 0.45, 0.5, 0.7, 0.0]),
                st(Reverb, [0.7, 0.35, 0.35, 0.0, 0.0]),
                st(Filter, [0.67, 0.06, 0.18, 0.0, 0.0]),
            ],
            mappings: vec![
                // Left: 1/2-beat warm tape dub
                mp(0, 0, 0.71, 0.71, Linear, Left),
                mp(0, 1, 0.32, 0.76, Linear, Left),
                mp(0, 2, 0.32, 0.16, Linear, Left),
                mp(0, 3, 0.2, 0.35, Linear, Left),
                mp(0, 4, 0.0, 0.78, Log, Left),
                mp(1, 0, 0.5, 0.72, Linear, Left),
                mp(1, 1, 0.55, 0.75, Linear, Left),
                mp(1, 3, 0.0, 0.45, Linear, Left),
                // Right: Dotted-8th cavern + dry HP lift
                mp(0, 0, 0.86, 0.86, Linear, Right),
                mp(0, 1, 0.42, 0.86, Linear, Right),
                mp(0, 2, 0.65, 0.95, Linear, Right),
                mp(0, 3, 0.75, 1.0, Linear, Right),
                mp(0, 4, 0.0, 0.86, Log, Right),
                mp(1, 0, 0.74, 0.94, Linear, Right),
                mp(1, 1, 0.22, 0.08, Linear, Right),
                mp(1, 2, 0.42, 0.78, Linear, Right),
                mp(1, 3, 0.0, 0.78, SCurve, Right),
                mp(2, 1, 0.08, 0.52, Exp, Right),
                mp(2, 3, 0.0, 0.72, Exp, Right),
            ],
        },
        // 11. SCI-FI RAY — Alien Phaser & Laser Ring Sweep
        SuperknobPreset {
            id: "sk_scifi_ray".into(),
            name: "Sci-Fi Ray".into(),
            short: "RAY".into(),
            category: Cat::Creative,
            accent: "#a855f7".into(),
            left_label: "ALIEN".into(),
            right_label: "LASER".into(),
            description: "Left twists audio through a deep alien phaser; right fires a sweeping stereo ring-mod laser with echo.".into(),
            builtin: true,
            post_fader: true,
            stages: vec![
                st(Phaser, [0.3, 0.75, 0.65, 0.0, 0.0]),
                st(RingMod, [0.35, 0.45, 0.0, 0.0, 0.0]),
                st(Delay, [0.43, 0.55, 0.75, 0.9, 0.0]),
            ],
            mappings: vec![
                // Left: Deep alien phaser + subtle ring
                mp(0, 0, 0.15, 0.72, Linear, Left),
                mp(0, 2, 0.45, 0.88, Linear, Left),
                mp(0, 3, 0.0, 0.92, Log, Left),
                mp(1, 0, 0.22, 0.42, Linear, Left),
                mp(1, 2, 0.0, 0.28, Exp, Left),
                // Right: Sweeping stereo ring-mod + fast echo
                mp(1, 0, 0.28, 0.92, Exp, Right),
                mp(1, 1, 0.2, 0.85, Linear, Right),
                mp(1, 2, 0.0, 0.78, Log, Right),
                mp(2, 1, 0.35, 0.75, Linear, Right),
                mp(2, 4, 0.0, 0.58, SCurve, Right),
            ],
        },
        // 12. VOCAL AIR — Intimate Doubler to Stadium Vocal Wash
        SuperknobPreset {
            id: "sk_vocal_air".into(),
            name: "Vocal Air".into(),
            short: "VOX".into(),
            category: Cat::Polish,
            accent: "#60a5fa".into(),
            left_label: "DOUBLE".into(),
            right_label: "AIR".into(),
            description: "Left widens vocals into an intimate stereo doubler; right adds airy HP sheen, dotted echo & stadium hall.".into(),
            builtin: true,
            post_fader: true,
            stages: vec![
                st(Filter, [0.67, 0.14, 0.12, 0.0, 0.0]),
                st(Chorus, [0.16, 0.38, 0.48, 0.5, 0.0]),
                st(WidthPunch, [0.5, 0.0, 0.0, 0.0, 0.0]),
                st(Delay, [0.86, 0.38, 0.82, 0.85, 0.0]),
                st(Reverb, [0.74, 0.14, 0.62, 0.0, 0.0]),
            ],
            mappings: vec![
                // Left: Intimate stereo doubler + presence punch
                mp(1, 4, 0.0, 0.65, Linear, Left),
                mp(2, 0, 0.5, 0.88, Linear, Left),
                mp(2, 1, 0.0, 0.62, Linear, Left),
                // Right: Stadium vocal air
                mp(0, 1, 0.1, 0.38, Linear, Right),
                mp(0, 3, 0.0, 0.75, Linear, Right),
                mp(2, 0, 0.5, 0.92, Linear, Right),
                mp(3, 1, 0.28, 0.65, Linear, Right),
                mp(3, 4, 0.0, 0.52, SCurve, Right),
                mp(4, 0, 0.68, 0.9, Linear, Right),
                mp(4, 3, 0.0, 0.78, SCurve, Right),
            ],
        },
        // 13. HYPER GATE — 1/8 Bounce to 1/16 Ratchet Build
        SuperknobPreset {
            id: "sk_hyper_gate".into(),
            name: "Hyper Gate".into(),
            short: "GAT".into(),
            category: Cat::Rhythm,
            accent: "#22c55e".into(),
            left_label: "BOUNCE".into(),
            right_label: "RATCHET".into(),
            description: "Left pumps a bouncy 1/8 groove gate; right accelerates to a sharp 1/16 club ratchet with drive & HP.".into(),
            builtin: true,
            post_fader: false,
            stages: vec![
                st(Tremolo, [0.68, 0.0, 0.85, 0.25, 0.0]),
                st(Drive, [0.25, 0.35, 0.85, 0.0, 0.0]),
                st(Filter, [0.67, 0.12, 0.32, 0.0, 0.0]),
                st(WidthPunch, [0.5, 0.0, 0.0, 0.0, 0.0]),
            ],
            mappings: vec![
                // Left: 1/8 rhythmic bounce
                mp(0, 0, 0.66, 0.66, Linear, Left),
                mp(0, 1, 0.0, 0.95, Log, Left),
                mp(0, 2, 0.45, 0.85, Linear, Left),
                mp(0, 3, 0.1, 0.45, Linear, Left),
                mp(3, 0, 0.5, 0.78, Linear, Left),
                // Right: 1/16 -> 1/32 sharp ratchet + drive + HP
                mp(0, 0, 0.82, 1.0, Exp, Right),
                mp(0, 1, 0.0, 1.0, Log, Right),
                mp(0, 2, 0.85, 1.0, Linear, Right),
                mp(0, 3, 0.0, 0.25, Linear, Right),
                mp(1, 0, 0.2, 0.65, Linear, Right),
                mp(1, 3, 0.0, 0.62, Linear, Right),
                mp(2, 1, 0.12, 0.58, Exp, Right),
                mp(2, 3, 0.0, 0.9, Exp, Right),
            ],
        },
        // 14. CLUB SMASH — OTT Punch to Crunch Smash
        SuperknobPreset {
            id: "sk_club_smash".into(),
            name: "Club Smash".into(),
            short: "SMS".into(),
            category: Cat::Drive,
            accent: "#f43f5e".into(),
            left_label: "PUNCH".into(),
            right_label: "SMASH".into(),
            description: "Left tightens drums & synths with OTT-style punch; right crushes & widens into a festival smash.".into(),
            builtin: true,
            post_fader: false,
            stages: vec![
                st(WidthPunch, [0.5, 0.0, 0.0, 0.0, 0.0]),
                st(Drive, [0.25, 0.4, 0.85, 0.0, 0.0]),
                st(Crush, [0.15, 0.2, 0.0, 0.0, 0.0]),
            ],
            mappings: vec![
                // Left: Pure punch & subtle warmth
                mp(0, 1, 0.0, 1.0, Linear, Left),
                mp(0, 0, 0.5, 0.68, Linear, Left),
                mp(1, 0, 0.1, 0.32, Linear, Left),
                mp(1, 1, 0.0, 0.15, Linear, Left),
                mp(1, 3, 0.0, 0.45, Linear, Left),
                // Right: Heavy drive + subtle crush + wide punch
                mp(0, 0, 0.5, 0.92, Linear, Right),
                mp(0, 1, 0.35, 1.0, Linear, Right),
                mp(1, 0, 0.3, 0.88, Linear, Right),
                mp(1, 1, 0.45, 0.88, Linear, Right),
                mp(1, 3, 0.0, 0.88, Log, Right),
                mp(2, 0, 0.05, 0.35, Exp, Right),
                mp(2, 1, 0.15, 0.48, Linear, Right),
                mp(2, 2, 0.0, 0.42, Exp, Right),
            ],
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_superknobs_compile_and_process_cleanly() {
        let presets = builtin_superknobs();
        assert!(presets.len() >= 14);

        for preset in &presets {
            let clean = preset.clone().sanitized();
            assert!(!clean.id.is_empty());
            assert!(!clean.stages.is_empty());
            assert!(!clean.mappings.is_empty());

            let mut proc = SuperknobProcessor::from_preset(&clean, 48000.0, 0.0);
            assert!(proc.is_fast_bypass(), "knob at 0 should fast-bypass for {}", clean.name);

            // Bypass test: bit-exact dry passthrough at 0.0
            let (bl, br) = proc.process_stereo(0.42, -0.37, 128.0);
            assert!((bl - 0.42).abs() < 1e-6);
            assert!((br - (-0.37)).abs() < 1e-6);

            // Sweep both right (+0.85) and left (-0.85) and verify finite non-NaN output
            for &target in &[0.85_f32, -0.85_f32] {
                proc.set_param(target);
                let mut max_abs = 0.0_f32;
                for i in 0..2048 {
                    let t = i as f32 / 48000.0;
                    let sig_l = (2.0 * PI * 220.0 * t).sin() * 0.45;
                    let sig_r = (2.0 * PI * 330.0 * t).sin() * 0.45;
                    let (ol, or) = proc.process_stereo(sig_l, sig_r, 128.0);
                    assert!(ol.is_finite() && or.is_finite(), "non-finite output in {}", clean.name);
                    max_abs = max_abs.max(ol.abs()).max(or.abs());
                }
                assert!(max_abs > 0.01, "silent output in {} at {}", clean.name, target);
                assert!(max_abs <= 4.0, "runaway output in {} at {}", clean.name, target);
            }
        }
    }

    #[test]
    fn wash_out_rings_out_tail_after_returning_to_zero() {
        let wash = builtin_superknobs()
            .into_iter()
            .find(|p| p.id == "sk_wash_out")
            .unwrap();
        let mut proc = SuperknobProcessor::from_preset(&wash, 48000.0, 0.9);
        assert!(proc.is_post_fader());

        // Feed an impulse burst with knob right
        for i in 0..4096 {
            let s = if i < 512 { 0.5 } else { 0.0 };
            proc.process_stereo(s, s, 128.0);
        }
        assert!(proc.has_tail(), "Wash Out should retain reverb/delay tail");

        // Snap knob back to 0 and feed silence: tail should continue ringing smoothly
        proc.set_param(0.0);
        let mut tail_energy = 0.0_f32;
        for _ in 0..2048 {
            let (l, r) = proc.process_stereo(0.0, 0.0, 128.0);
            tail_energy += l.abs() + r.abs();
        }
        assert!(tail_energy > 0.1, "Tail should ring out smoothly when knob returns to 0");
    }

    #[test]
    fn live_config_hot_swap_preserves_topology_and_buffers() {
        let mut preset = builtin_superknobs()[0].clone();
        let mut proc = SuperknobProcessor::from_preset(&preset, 48000.0, 0.8);
        preset.mappings[0].max = 0.5;
        let compiled = Arc::new(preset.compile());
        assert!(proc.matches_topology(&compiled));
        let _old = proc.swap_config(compiled);
        let (l, r) = proc.process_stereo(0.25, -0.25, 128.0);
        assert!(l.is_finite() && r.is_finite());
    }
}
