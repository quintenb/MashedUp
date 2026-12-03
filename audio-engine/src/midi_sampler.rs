//! Real-time zero-allocation polyphonic Sample Library Sampler for MashedUp MIDI Cards.
//!
//! Plays any decoded library sample (`StereoBuffer`) chromatically across a MIDI keyboard /
//! Piano Roll with key-aware root note mapping (`root_note`) and a toggleable pitch engine:
//! - [`SamplerPitchMode::Repitch`]: Classic 16-voice cubic Hermite resampling (zero latency,
//!   ultra-low CPU; higher notes play faster, lower notes slower).
//! - [`SamplerPitchMode::Warp`]: Time-preserving polyphonic pitch shifting via `Signalsmith Stretch`
//!   (up to 6 pre-allocated stretch voices with zero-latency onset priming and optional vocal
//!   formant preservation).
//!
//! Real-time invariants:
//! - `BuiltInSampler::process_rt` performs ZERO heap allocations, ZERO mutex locks, and ZERO
//!   syscalls on the CoreAudio callback thread.

use serde::{Deserialize, Serialize};
use signalsmith_stretch::Stretch;

use crate::decoder::StereoBuffer;
use crate::plugin::PluginMidiEvent;

/// Pitching algorithm used by the built-in MIDI Card Sampler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SamplerPitchMode {
    /// Classic hardware-style resampling (pitch changes playback speed; 16 voices, 0 ms latency).
    #[default]
    Repitch,
    /// Time-preserving STFT pitch shifting via Signalsmith Stretch (with optional formant preserve).
    Warp,
}

impl SamplerPitchMode {
    pub fn from_str_name(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "warp" | "stretch" | "time_preserve" => SamplerPitchMode::Warp,
            _ => SamplerPitchMode::Repitch,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            SamplerPitchMode::Repitch => "repitch",
            SamplerPitchMode::Warp => "warp",
        }
    }
}

/// Real-time playback configuration for a MIDI Card using a library sample as its instrument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SamplerConfig {
    /// MIDI pitch (`0..=127`) at which the sample plays at its native unshifted pitch.
    /// Automatically derived from the sample's Camelot key (`default_root_note_for_camelot`).
    pub root_note: u8,
    /// Classic repitch vs. time-preserving Signalsmith Stretch warp.
    pub pitch_mode: SamplerPitchMode,
    /// Keep vocal/harmonic formants natural when `pitch_mode == SamplerPitchMode::Warp`.
    pub preserve_formants: bool,
    /// When `false` (Gate), NoteOff smoothly releases the voice; when `true` (1-Shot),
    /// NoteOn plays the sample through to completion regardless of MIDI note duration.
    pub one_shot: bool,
}

impl Default for SamplerConfig {
    fn default() -> Self {
        Self {
            root_note: 60,
            pitch_mode: SamplerPitchMode::Repitch,
            preserve_formants: true,
            one_shot: false,
        }
    }
}

const MAX_SAMPLER_VOICES: usize = 16;
const MAX_WARP_VOICES: usize = 6;
const MAX_SCRATCH_FRAMES: usize = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VoiceEnvStage {
    Idle,
    Attack,
    Sustain,
    Release,
}

#[derive(Debug, Clone, Copy)]
struct SamplerVoice {
    active: bool,
    note: u8,
    velocity: f32,
    age: u64,
    /// Fractional read cursor into the source `StereoBuffer` (in source frames).
    pos_frames: f64,
    /// Source-frames-per-output-frame step for Repitch mode (or 1:1 rate in Warp mode).
    step_frames: f64,
    /// True if this voice is rendered through `warp_pool[warp_slot]`.
    using_warp: bool,
    warp_slot: usize,
    /// True when voice reached the end of the source sample and is draining STFT/release tail.
    eof_reached: bool,
    /// Remaining frames of tail after EOF before voice deactivates.
    eof_tail_frames: usize,
    one_shot: bool,
    env_stage: VoiceEnvStage,
    env: f32,
}

impl Default for SamplerVoice {
    fn default() -> Self {
        Self {
            active: false,
            note: 60,
            velocity: 0.8,
            age: 0,
            pos_frames: 0.0,
            step_frames: 1.0,
            using_warp: false,
            warp_slot: 0,
            eof_reached: false,
            eof_tail_frames: 0,
            one_shot: false,
            env_stage: VoiceEnvStage::Idle,
            env: 0.0,
        }
    }
}

/// Real-time polyphonic sample player supporting both Repitch (16 voices) and time-preserving
/// Signalsmith Stretch Warp (6 pre-allocated voices) with zero allocations on the audio thread.
pub struct BuiltInSampler {
    sample_rate: u32,
    voices: [SamplerVoice; MAX_SAMPLER_VOICES],
    warp_pool: [Stretch; MAX_WARP_VOICES],
    warp_in_use: [bool; MAX_WARP_VOICES],
    in_scratch: Vec<f32>,
    out_scratch: Vec<f32>,
    age_counter: u64,
}

impl BuiltInSampler {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8000);
        Self {
            sample_rate: sr,
            voices: [SamplerVoice::default(); MAX_SAMPLER_VOICES],
            warp_pool: std::array::from_fn(|_| Stretch::preset_cheaper(2, sr)),
            warp_in_use: [false; MAX_WARP_VOICES],
            in_scratch: vec![0.0; MAX_SCRATCH_FRAMES * 2],
            out_scratch: vec![0.0; MAX_SCRATCH_FRAMES * 2],
            age_counter: 0,
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        let sr = sample_rate.max(8000);
        if self.sample_rate != sr {
            self.sample_rate = sr;
            self.warp_pool = std::array::from_fn(|_| Stretch::preset_cheaper(2, sr));
            self.all_notes_off();
        }
    }

    pub fn all_notes_off(&mut self) {
        for v in &mut self.voices {
            if v.active && v.using_warp && v.warp_slot < MAX_WARP_VOICES {
                self.warp_in_use[v.warp_slot] = false;
            }
            v.active = false;
            v.using_warp = false;
            v.env_stage = VoiceEnvStage::Idle;
            v.env = 0.0;
        }
        self.warp_in_use = [false; MAX_WARP_VOICES];
    }

    pub fn has_active_voices(&self) -> bool {
        self.voices.iter().any(|v| v.active)
    }

    #[inline]
    fn sample_cubic(buffer: &StereoBuffer, pos: f64) -> (f32, f32) {
        let n = buffer.num_frames();
        if n == 0 || pos < 0.0 {
            return (0.0, 0.0);
        }
        let i1 = pos.floor() as isize;
        if i1 >= n as isize {
            return (0.0, 0.0);
        }
        let frac = (pos - i1 as f64) as f32;
        let max_i = (n - 1) as isize;
        let get = |idx: isize| -> (f32, f32) {
            if idx < 0 || idx > max_i {
                (0.0, 0.0)
            } else {
                let u = idx as usize;
                (buffer.samples[u * 2], buffer.samples[u * 2 + 1])
            }
        };
        let (l0, r0) = get(i1 - 1);
        let (l1, r1) = get(i1);
        let (l2, r2) = get(i1 + 1);
        let (l3, r3) = get(i1 + 2);

        let l = hermite(l0, l1, l2, l3, frac);
        let r = hermite(r0, r1, r2, r3, frac);
        (l, r)
    }

    fn alloc_voice_slot(&mut self, note: u8) -> usize {
        // 1. Reuse an idle voice if available.
        if let Some((idx, _)) = self.voices.iter().enumerate().find(|(_, v)| !v.active) {
            return idx;
        }
        // 2. Steal an existing releasing voice with the same note, or any releasing voice.
        if let Some((idx, _)) = self
            .voices
            .iter()
            .enumerate()
            .filter(|(_, v)| v.env_stage == VoiceEnvStage::Release && v.note == note)
            .min_by_key(|(_, v)| v.age)
        {
            self.release_warp_slot_of(idx);
            return idx;
        }
        if let Some((idx, _)) = self
            .voices
            .iter()
            .enumerate()
            .filter(|(_, v)| v.env_stage == VoiceEnvStage::Release)
            .min_by_key(|(_, v)| v.age)
        {
            self.release_warp_slot_of(idx);
            return idx;
        }
        // 3. Otherwise steal the oldest active voice.
        let idx = self
            .voices
            .iter()
            .enumerate()
            .min_by_key(|(_, v)| v.age)
            .map(|(i, _)| i)
            .unwrap_or(0);
        self.release_warp_slot_of(idx);
        idx
    }

    #[inline]
    fn release_warp_slot_of(&mut self, voice_idx: usize) {
        let v = &mut self.voices[voice_idx];
        if v.active && v.using_warp && v.warp_slot < MAX_WARP_VOICES {
            self.warp_in_use[v.warp_slot] = false;
        }
        v.using_warp = false;
    }

    fn alloc_warp_slot(&mut self) -> usize {
        if let Some((slot, _)) = self.warp_in_use.iter().enumerate().find(|(_, &used)| !used) {
            self.warp_in_use[slot] = true;
            return slot;
        }
        // Steal the warp slot belonging to the oldest releasing warp voice, else oldest active warp voice.
        let victim = self
            .voices
            .iter()
            .enumerate()
            .filter(|(_, v)| v.active && v.using_warp)
            .min_by_key(|(_, v)| (v.env_stage != VoiceEnvStage::Release, v.age))
            .map(|(i, _)| i);
        if let Some(vi) = victim {
            let slot = self.voices[vi].warp_slot;
            self.voices[vi].active = false;
            self.voices[vi].using_warp = false;
            self.voices[vi].env_stage = VoiceEnvStage::Idle;
            self.voices[vi].env = 0.0;
            self.warp_in_use[slot] = true;
            slot
        } else {
            self.warp_in_use[0] = true;
            0
        }
    }

    fn fill_source_chunk_resampled(
        buffer: &StereoBuffer,
        pos_frames: &mut f64,
        sr_ratio: f64,
        out_frames: usize,
        dst: &mut [f32],
    ) -> bool {
        let n = buffer.num_frames();
        let total = n as f64;
        let mut hit_eof = false;
        for i in 0..out_frames {
            if *pos_frames < total {
                let (l, r) = Self::sample_cubic(buffer, *pos_frames);
                dst[i * 2] = l;
                dst[i * 2 + 1] = r;
                *pos_frames += sr_ratio;
            } else {
                dst[i * 2] = 0.0;
                dst[i * 2 + 1] = 0.0;
                hit_eof = true;
            }
        }
        hit_eof
    }

    fn note_on(
        &mut self,
        buffer: &StereoBuffer,
        config: SamplerConfig,
        note: u8,
        velocity: u8,
    ) {
        if buffer.num_frames() == 0 {
            return;
        }
        let vel = (velocity.clamp(1, 127) as f32 / 127.0).powf(0.75);
        let root = config.root_note.min(127) as i32;
        let semitones = (note as i32 - root).clamp(-36, 36);
        let src_sr = buffer.sample_rate.max(8000) as f64;
        let dst_sr = self.sample_rate.max(8000) as f64;
        let sr_ratio = src_sr / dst_sr;

        let want_warp = config.pitch_mode == SamplerPitchMode::Warp && semitones != 0;
        let voice_idx = self.alloc_voice_slot(note);
        self.age_counter = self.age_counter.wrapping_add(1);
        let age = self.age_counter;

        let mut pos_frames = 0.0f64;
        let mut warp_slot = 0usize;
        let mut eof_reached = false;
        let mut eof_tail_frames = 0usize;

        if want_warp {
            warp_slot = self.alloc_warp_slot();
            let stretch = &mut self.warp_pool[warp_slot];
            stretch.reset();

            let tonality_limit = Some((8000.0 / dst_sr as f32).clamp(0.05, 0.45));
            stretch.set_transpose_factor_semitones(semitones as f32, tonality_limit);
            if config.preserve_formants {
                stretch.set_formant_factor_semitones(0.0, true);
            } else {
                stretch.set_formant_factor(1.0, false);
            }

            // Prime Signalsmith Stretch with zero-latency onset so frame 0 starts immediately:
            // pre-roll silence before frame 0 + `input_latency` frames from frame 0, then discard
            // `output_latency` frames of output.
            let lat_in = stretch.input_latency().min(MAX_SCRATCH_FRAMES / 2);
            if lat_in > 0 {
                let pre = lat_in;
                let total_seek = pre + lat_in;
                self.in_scratch[..pre * 2].fill(0.0);
                Self::fill_source_chunk_resampled(
                    buffer,
                    &mut pos_frames,
                    sr_ratio,
                    lat_in,
                    &mut self.in_scratch[pre * 2..total_seek * 2],
                );
                stretch.seek(&self.in_scratch[..total_seek * 2], 1.0);
            }
            let lat_out = stretch.output_latency().min(MAX_SCRATCH_FRAMES);
            if lat_out > 0 {
                let hit = Self::fill_source_chunk_resampled(
                    buffer,
                    &mut pos_frames,
                    sr_ratio,
                    lat_out,
                    &mut self.in_scratch[..lat_out * 2],
                );
                stretch.process(
                    &self.in_scratch[..lat_out * 2],
                    &mut self.out_scratch[..lat_out * 2],
                );
                if hit {
                    eof_reached = true;
                    eof_tail_frames = (lat_in + lat_out).min(self.sample_rate as usize / 2);
                }
            }
        }

        let step_frames = if want_warp {
            sr_ratio
        } else {
            sr_ratio * 2.0_f64.powf(semitones as f64 / 12.0)
        };

        self.voices[voice_idx] = SamplerVoice {
            active: true,
            note,
            velocity: vel,
            age,
            pos_frames,
            step_frames,
            using_warp: want_warp,
            warp_slot,
            eof_reached,
            eof_tail_frames,
            one_shot: config.one_shot,
            env_stage: VoiceEnvStage::Attack,
            env: 0.0,
        };
    }

    fn note_off(&mut self, note: u8) {
        for v in &mut self.voices {
            if v.active && v.note == note && !v.one_shot && v.env_stage != VoiceEnvStage::Release {
                v.env_stage = VoiceEnvStage::Release;
            }
        }
    }

    /// Render `frames` stereo samples into `out_l[..frames]` and `out_r[..frames]`, applying
    /// sample-accurate MIDI events. Zero allocations on the CoreAudio thread.
    pub fn process_rt(
        &mut self,
        buffer: &StereoBuffer,
        config: SamplerConfig,
        out_l: &mut [f32],
        out_r: &mut [f32],
        frames: usize,
        midi_events: &[PluginMidiEvent],
    ) {
        let n = frames.min(out_l.len()).min(out_r.len());
        if n == 0 {
            return;
        }
        out_l[..n].fill(0.0);
        out_r[..n].fill(0.0);

        if buffer.num_frames() == 0 {
            self.all_notes_off();
            return;
        }

        // Split the block into sub-slices at MIDI event sample offsets so note attacks are
        // sample-accurate in both Repitch and Warp modes!
        let mut cursor = 0usize;
        let mut ev_idx = 0usize;
        while cursor < n {
            while ev_idx < midi_events.len() && (midi_events[ev_idx].sample_offset as usize) <= cursor
            {
                self.dispatch_event(buffer, config, midi_events[ev_idx]);
                ev_idx += 1;
            }
            let next_stop = if ev_idx < midi_events.len() {
                (midi_events[ev_idx].sample_offset as usize).clamp(cursor + 1, n)
            } else {
                n
            };
            let seg_len = next_stop - cursor;
            self.render_segment(
                buffer,
                &mut out_l[cursor..next_stop],
                &mut out_r[cursor..next_stop],
                seg_len,
            );
            cursor = next_stop;
        }
        while ev_idx < midi_events.len() {
            self.dispatch_event(buffer, config, midi_events[ev_idx]);
            ev_idx += 1;
        }

        // Gentle soft-limiter safeguard so polyphonic chords never hard-clip CoreAudio.
        for i in 0..n {
            out_l[i] = soft_limit(out_l[i]);
            out_r[i] = soft_limit(out_r[i]);
        }
    }

    fn dispatch_event(
        &mut self,
        buffer: &StereoBuffer,
        config: SamplerConfig,
        ev: PluginMidiEvent,
    ) {
        let status = ev.status & 0xF0;
        match status {
            0x90 if ev.data2 > 0 => self.note_on(buffer, config, ev.data1, ev.data2),
            0x80 | 0x90 => self.note_off(ev.data1),
            0xB0 if ev.data1 == 120 || ev.data1 == 123 => self.all_notes_off(),
            _ => {}
        }
    }

    fn render_segment(
        &mut self,
        buffer: &StereoBuffer,
        out_l: &mut [f32],
        out_r: &mut [f32],
        seg_len: usize,
    ) {
        if seg_len == 0 {
            return;
        }
        let sr = self.sample_rate.max(8000) as f32;
        let atk_step = 1.0 / (0.0018 * sr).max(8.0); // 1.8 ms click-free attack
        let rel_coeff = (-1.0 / (0.032 * sr).max(32.0)).exp(); // ~32 ms smooth exponential release
        let total_src = buffer.num_frames() as f64;
        let end_fade_frames = (0.004 * buffer.sample_rate.max(8000) as f64).max(16.0);
        let src_sr = buffer.sample_rate.max(8000) as f64;
        let sr_ratio = src_sr / sr as f64;

        for vi in 0..MAX_SAMPLER_VOICES {
            if !self.voices[vi].active {
                continue;
            }
            if self.voices[vi].using_warp {
                // Process this voice in chunks capped at MAX_SCRATCH_FRAMES
                let mut offset = 0usize;
                while offset < seg_len && self.voices[vi].active {
                    let chunk = (seg_len - offset).min(MAX_SCRATCH_FRAMES);
                    let warp_slot = self.voices[vi].warp_slot;
                    let hit_eof = Self::fill_source_chunk_resampled(
                        buffer,
                        &mut self.voices[vi].pos_frames,
                        sr_ratio,
                        chunk,
                        &mut self.in_scratch[..chunk * 2],
                    );
                    if hit_eof && !self.voices[vi].eof_reached {
                        self.voices[vi].eof_reached = true;
                        let stretch = &self.warp_pool[warp_slot];
                        let tail = (stretch.input_latency() + stretch.output_latency())
                            .clamp(64, (sr as usize) / 2);
                        self.voices[vi].eof_tail_frames = tail;
                    }
                    self.warp_pool[warp_slot].process(
                        &self.in_scratch[..chunk * 2],
                        &mut self.out_scratch[..chunk * 2],
                    );
                    let v = &mut self.voices[vi];
                    let vel = v.velocity;
                    for i in 0..chunk {
                        match v.env_stage {
                            VoiceEnvStage::Attack => {
                                v.env += atk_step;
                                if v.env >= 1.0 {
                                    v.env = 1.0;
                                    v.env_stage = VoiceEnvStage::Sustain;
                                }
                            }
                            VoiceEnvStage::Sustain => {}
                            VoiceEnvStage::Release => {
                                v.env *= rel_coeff;
                                if v.env < 1e-4 {
                                    v.env = 0.0;
                                    v.active = false;
                                    v.env_stage = VoiceEnvStage::Idle;
                                    break;
                                }
                            }
                            VoiceEnvStage::Idle => {
                                v.active = false;
                                break;
                            }
                        }
                        let mut gain = v.env * vel;
                        if v.eof_reached {
                            if v.eof_tail_frames == 0 {
                                v.active = false;
                                v.env_stage = VoiceEnvStage::Idle;
                                break;
                            }
                            if v.eof_tail_frames < 256 {
                                gain *= v.eof_tail_frames as f32 / 256.0;
                            }
                            v.eof_tail_frames = v.eof_tail_frames.saturating_sub(1);
                        }
                        let l = self.out_scratch[i * 2];
                        let r = self.out_scratch[i * 2 + 1];
                        if l.is_finite() {
                            out_l[offset + i] += l * gain;
                        }
                        if r.is_finite() {
                            out_r[offset + i] += r * gain;
                        }
                    }
                    if !self.voices[vi].active {
                        self.release_warp_slot_of(vi);
                    }
                    offset += chunk;
                }
            } else {
                // Classic Repitch (or 0-semitone bypass): sample-by-sample cubic Hermite interpolation
                let v = &mut self.voices[vi];
                let vel = v.velocity;
                let step = v.step_frames;
                for i in 0..seg_len {
                    if v.pos_frames >= total_src {
                        v.active = false;
                        v.env_stage = VoiceEnvStage::Idle;
                        break;
                    }
                    match v.env_stage {
                        VoiceEnvStage::Attack => {
                            v.env += atk_step;
                            if v.env >= 1.0 {
                                v.env = 1.0;
                                v.env_stage = VoiceEnvStage::Sustain;
                            }
                        }
                        VoiceEnvStage::Sustain => {}
                        VoiceEnvStage::Release => {
                            v.env *= rel_coeff;
                            if v.env < 1e-4 {
                                v.env = 0.0;
                                v.active = false;
                                v.env_stage = VoiceEnvStage::Idle;
                                break;
                            }
                        }
                        VoiceEnvStage::Idle => {
                            v.active = false;
                            break;
                        }
                    }
                    let remaining = total_src - v.pos_frames;
                    let end_fade = if remaining < end_fade_frames {
                        (remaining / end_fade_frames).clamp(0.0, 1.0) as f32
                    } else {
                        1.0
                    };
                    let (l, r) = Self::sample_cubic(buffer, v.pos_frames);
                    let gain = v.env * vel * end_fade;
                    out_l[i] += l * gain;
                    out_r[i] += r * gain;
                    v.pos_frames += step;
                }
            }
        }
    }
}

#[inline]
fn hermite(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let c0 = y1;
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    ((c3 * t + c2) * t + c1) * t + c0
}

#[inline]
fn soft_limit(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let ax = x.abs();
    if ax <= 0.92 {
        x
    } else {
        let excess = ax - 0.92;
        x.signum() * (0.92 + 0.08 * (excess / (excess + 0.08)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn make_sine_buffer(sr: u32, freq_hz: f32, seconds: f32) -> StereoBuffer {
        let frames = (sr as f32 * seconds) as usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let s = (TAU * freq_hz * i as f32 / sr as f32).sin() * 0.7;
            samples.push(s);
            samples.push(s);
        }
        StereoBuffer {
            sample_rate: sr,
            samples,
            start_frame_offset: 0,
        }
    }

    fn estimate_zero_crossings(buf: &[f32]) -> usize {
        buf.windows(2)
            .filter(|w| w[0] <= 0.0 && w[1] > 0.0)
            .count()
    }

    #[test]
    fn repitch_shifts_frequency_accurately_relative_to_root_note() {
        let sr = 44100u32;
        let src = make_sine_buffer(sr, 440.0, 1.0); // A4 = 440 Hz
        let mut sampler = BuiltInSampler::new(sr);
        let cfg = SamplerConfig {
            root_note: 69, // A4
            pitch_mode: SamplerPitchMode::Repitch,
            preserve_formants: true,
            one_shot: false,
        };

        // Play A5 (+12 st -> should double pitch to ~880 Hz!)
        let mut l = vec![0.0f32; 4410]; // 100 ms
        let mut r = vec![0.0f32; 4410];
        sampler.process_rt(&src, cfg, &mut l, &mut r, 4410, &[PluginMidiEvent::note_on(0, 81, 120)]);

        let cycles = estimate_zero_crossings(&l[441..]); // skip attack (~90 ms => ~79 cycles @ 880 Hz)
        assert!(
            (74..=84).contains(&cycles),
            "Expected ~79 cycles at 880 Hz in 90 ms, got {cycles}"
        );
    }

    #[test]
    fn warp_mode_preserves_duration_while_shifting_pitch() {
        let sr = 44100u32;
        let src = make_sine_buffer(sr, 440.0, 0.5);
        let mut sampler = BuiltInSampler::new(sr);
        let cfg = SamplerConfig {
            root_note: 69,
            pitch_mode: SamplerPitchMode::Warp,
            preserve_formants: true,
            one_shot: true,
        };

        // Play +12 st in Warp mode — in Repitch, 0.5s sample finishes in 0.25s; in Warp it must
        // still be audible past 0.35s!
        let block = 512;
        let mut l = vec![0.0f32; block];
        let mut r = vec![0.0f32; block];
        sampler.process_rt(&src, cfg, &mut l, &mut r, block, &[PluginMidiEvent::note_on(0, 81, 120)]);

        let mut energy_at_350ms = 0.0f32;
        let target_block = (0.35 * sr as f64) as usize / block;
        for b in 1..=target_block + 2 {
            sampler.process_rt(&src, cfg, &mut l, &mut r, block, &[]);
            if b == target_block {
                energy_at_350ms = l.iter().map(|x| x.abs()).fold(0.0f32, f32::max);
            }
        }
        assert!(
            energy_at_350ms > 0.1,
            "Warp mode should still be playing at 350ms for a 500ms sample shifted +12st, peak={energy_at_350ms}"
        );
    }

    #[test]
    fn gate_vs_oneshot_release_behavior() {
        let sr = 44100u32;
        let src = make_sine_buffer(sr, 220.0, 1.0);
        let mut sampler = BuiltInSampler::new(sr);

        // Gate mode: NoteOff silences the voice quickly
        let gate_cfg = SamplerConfig {
            root_note: 60,
            pitch_mode: SamplerPitchMode::Repitch,
            preserve_formants: false,
            one_shot: false,
        };
        let mut l = vec![0.0f32; 512];
        let mut r = vec![0.0f32; 512];
        sampler.process_rt(
            &src,
            gate_cfg,
            &mut l,
            &mut r,
            512,
            &[
                PluginMidiEvent::new(0, 0x90, 60, 110),
                PluginMidiEvent::new(256, 0x80, 60, 0),
            ],
        );
        for _ in 0..35 {
            sampler.process_rt(&src, gate_cfg, &mut l, &mut r, 512, &[]);
        }
        assert!(!sampler.has_active_voices(), "Gate mode voice should release after NoteOff");

        // 1-Shot mode: ignores NoteOff and keeps playing through the sample
        let oneshot_cfg = SamplerConfig {
            one_shot: true,
            ..gate_cfg
        };
        sampler.process_rt(
            &src,
            oneshot_cfg,
            &mut l,
            &mut r,
            512,
            &[
                PluginMidiEvent::new(0, 0x90, 60, 110),
                PluginMidiEvent::new(256, 0x80, 60, 0),
            ],
        );
        for _ in 0..10 {
            sampler.process_rt(&src, oneshot_cfg, &mut l, &mut r, 512, &[]);
        }
        assert!(sampler.has_active_voices(), "1-Shot voice should ignore NoteOff and keep playing");
    }

    #[test]
    fn camelot_root_note_mapping_is_musically_correct() {
        use crate::camelot::{camelot_tonic_pitch_class, default_root_note_for_camelot};
        assert_eq!(camelot_tonic_pitch_class("8B"), Some(0)); // C major -> C
        assert_eq!(camelot_tonic_pitch_class("8A"), Some(9)); // A minor -> A
        assert_eq!(camelot_tonic_pitch_class("9A"), Some(4)); // E minor -> E
        assert_eq!(camelot_tonic_pitch_class("5A"), Some(0)); // C minor -> C
        assert_eq!(default_root_note_for_camelot(Some("8B")), 60); // C4
        assert_eq!(default_root_note_for_camelot(Some("8A")), 57); // A3
        assert_eq!(default_root_note_for_camelot(Some("9A")), 64); // E4
        assert_eq!(default_root_note_for_camelot(None), 60); // C4 fallback
    }
}
