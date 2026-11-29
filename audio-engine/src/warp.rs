//! Dynamic Beatgrid Warper (`Beat-Lock` & `Bar-Lock`) + `Signalsmith Stretch` DSP.
//!
//! Features:
//! - **Closed-Loop Elastic Beat Mapping:** Maps each callback's musical beat target directly
//!   through the track's dynamic beatgrid (`time_at_loop_beat`), eliminating cumulative
//!   open-loop dead-reckoning drift across variable-BPM tracks and unlimited loop wraps.
//! - **Beat-Lock (Default):** Locks every individual beat `k` dead-tight to the Master Clock.
//! - **Bar-Lock (Optional per loop):** Locks every 4-beat bar boundary (`downbeat[m]` -> `downbeat[m+1]`)
//!   while keeping constant playback speed inside each bar to preserve live drummer swing.
//! - **Auto Half-Time / Double-Time (`0.5×` / `2×`) Octave Matching:** Automatically folds extreme
//!   tempo ratios (e.g. 70 BPM <-> 140 BPM or 150 BPM <-> 75 BPM) into the nearest natural groove.
//! - **Smooth Live Phase Sync:** When `SYNC` is engaged mid-playback, smoothly slews audio phase
//!   into lockstep with Master Clock without clicks or restarts.
//! - **Click-Free Wrap & Vocal Pickup Lead-In (`pickup_ms`) + Formant Preservation.**

use std::f32::consts::FRAC_PI_2;
use std::sync::Arc;

use signalsmith_stretch::Stretch;

use crate::decoder::StereoBuffer;
use crate::types::{BeatGridData, StemType, WarpMode};

const MAX_SCRATCH_FRAMES: usize = 8192;
const MODE_XFADE_FRAMES: usize = 128;

/// Compute djay-style half-time (`0.5`) / normal (`1.0`) / double-time (`2.0`) beat-rate multiplier
/// with hysteresis so sweeping BPM across the octave boundary never chatters.
pub fn resolve_octave_tempo_scale(master_bpm: f64, loop_nominal_bpm: f64, prev_scale: f64) -> f64 {
    let ratio = (master_bpm / loop_nominal_bpm.max(20.0)).clamp(0.1, 10.0);
    if prev_scale <= 0.0 {
        // Initial selection on trigger: geometric-ish thresholds around sqrt(2) / 1/sqrt(2)
        if ratio >= 1.48 {
            0.5
        } else if ratio <= 0.68 {
            2.0
        } else {
            1.0
        }
    } else if prev_scale < 0.75 {
        // Currently half-time (0.5): require ratio to drop below 1.38 to return to 1.0
        if ratio <= 1.38 {
            1.0
        } else {
            0.5
        }
    } else if prev_scale > 1.5 {
        // Currently double-time (2.0): require ratio to rise above 0.73 to return to 1.0
        if ratio >= 0.73 {
            1.0
        } else {
            2.0
        }
    } else if ratio >= 1.50 {
        0.5
    } else if ratio <= 0.67 {
        2.0
    } else {
        1.0
    }
}

/// Active loop geometry + beatgrid warp engine backed by `Signalsmith Stretch`.
pub struct LoopWarper {
    stretch: Stretch,
    use_cheaper_preset: bool,
    output_sample_rate: f64,
    buffer: Option<Arc<StereoBuffer>>,
    beatgrid: Option<Arc<BeatGridData>>,
    start_beat: usize,
    end_beat: usize,
    warp_mode: WarpMode,
    pickup_sec: f64,
    preserve_formants: bool,
    semitones: i32,
    /// True when the loop spans a variable-BPM / dynamic beatgrid segment (disables dry bypass flicker).
    is_variable_grid: bool,
    /// Nominal average BPM across `[start_beat, end_beat]` for stable octave tempo matching.
    loop_nominal_bpm: f64,
    /// Active octave multiplier (`0.0` = unset, otherwise `0.5`, `1.0`, or `2.0`).
    octave_scale: f64,
    /// Bypass Signalsmith Stretch and play raw samples at native speed & original pitch
    /// (used by Prep Editor sample auditioning so loops match whole-track playback 1:1).
    native_playback: bool,
    /// When `true`, play once from start to end and stop (no wrap).
    one_shot: bool,
    /// When `false`, play at original tempo (still allowing pitch shift via Signalsmith if `semitones != 0`).
    warp_enabled: bool,
    /// Explicit free-time start/end bounds (seconds), overriding beatgrid boundaries when present.
    free_start_sec: Option<f64>,
    free_end_sec: Option<f64>,
    /// True once a one-shot has played past its end timestamp.
    finished: bool,
    /// Tracks whether `stretch` is currently primed & active (false when running in 1:1 bypass).
    stretch_active: bool,
    /// True once at least one block has been rendered since trigger (controls mode-switch crossfade).
    has_rendered: bool,
    /// Sample-accurate sub-block launch delay for quantized triggers (`0` for immediate launch).
    start_delay_frames: usize,

    /// Current read cursor in source audio frames.
    read_pos_frames: f64,
    /// Current loop-relative heard musical beat offset (`0.0..(end_beat - start_beat)`).
    /// Negative during initial vocal `pickup_ms` lead-in.
    loop_beat_pos: f64,
    /// Pre-allocated scratch buffers so CoreAudio callback NEVER allocates!
    in_scratch: Vec<f32>,
    out_scratch: Vec<f32>,
    xfade_scratch: Vec<f32>,
    /// Micro raised-cosine fade-in (~5ms) on trigger so sample start NEVER produces a tick/pop.
    fade_in_pos: usize,
    fade_in_frames: usize,
}

impl LoopWarper {
    pub fn new(output_sample_rate: u32) -> Self {
        Self::new_with_preset(output_sample_rate, false)
    }

    /// Create a warper tuned for `stem`:
    /// - Drums use Signalsmith's 2.5×-overlap `preset_cheaper` (tighter transients & ~40% less CPU).
    /// - Bass, Melody, and Vocals use the full 4×-overlap `preset_default` for phase coherence.
    pub fn new_for_stem(stem: StemType, output_sample_rate: u32) -> Self {
        Self::new_with_preset(output_sample_rate, matches!(stem, StemType::Drums))
    }

    fn new_with_preset(output_sample_rate: u32, use_cheaper_preset: bool) -> Self {
        let sr = output_sample_rate.max(8000);
        let stretch = if use_cheaper_preset {
            Stretch::preset_cheaper(2, sr)
        } else {
            Stretch::preset_default(2, sr)
        };
        Self {
            stretch,
            use_cheaper_preset,
            output_sample_rate: sr as f64,
            buffer: None,
            beatgrid: None,
            start_beat: 0,
            end_beat: 4,
            warp_mode: WarpMode::BeatLock,
            pickup_sec: 0.0,
            preserve_formants: false,
            semitones: 0,
            is_variable_grid: false,
            loop_nominal_bpm: 120.0,
            octave_scale: 0.0,
            native_playback: false,
            one_shot: false,
            warp_enabled: true,
            free_start_sec: None,
            free_end_sec: None,
            finished: false,
            stretch_active: false,
            has_rendered: false,
            start_delay_frames: 0,
            read_pos_frames: 0.0,
            loop_beat_pos: 0.0,
            in_scratch: vec![0.0; MAX_SCRATCH_FRAMES * 2],
            out_scratch: vec![0.0; MAX_SCRATCH_FRAMES * 2],
            xfade_scratch: vec![0.0; MODE_XFADE_FRAMES * 2],
            fade_in_pos: 0,
            fade_in_frames: ((sr as f64) * 0.005).round().max(32.0) as usize,
        }
    }

    pub fn set_output_sample_rate(&mut self, sr: u32) {
        let sr = sr.max(8000);
        if (sr as f64 - self.output_sample_rate).abs() > 1.0 {
            self.output_sample_rate = sr as f64;
            self.stretch = if self.use_cheaper_preset {
                Stretch::preset_cheaper(2, sr)
            } else {
                Stretch::preset_default(2, sr)
            };
            self.fade_in_frames = ((sr as f64) * 0.005).round().max(32.0) as usize;
            self.fade_in_pos = 0;
            self.apply_pitch_settings();
            // Re-prime cleanly on the next render() using the exact loop_beat_pos & master_bpm
            self.stretch_active = false;
            self.has_rendered = false;
            if self.buffer.is_some() && !self.native_playback {
                self.read_pos_frames = self.loop_beat_to_frame(self.loop_beat_pos);
            }
        }
    }

    fn prime_stretch_at_beat(&mut self, anchor_beat: f64, effective_master_bpm: f64) {
        self.stretch.reset();
        self.apply_pitch_settings();

        let src_sr = self
            .buffer
            .as_ref()
            .map(|b| b.sample_rate as f64)
            .unwrap_or(self.output_sample_rate);
        let sr_ratio = src_sr / self.output_sample_rate;

        let anchor_frame = self.loop_beat_to_frame(anchor_beat);
        let local_bpm = self.local_bpm_at_beat(anchor_beat).clamp(40.0, 240.0);
        let initial_ratio = (effective_master_bpm / local_bpm).clamp(0.4, 2.5);
        self.read_pos_frames = anchor_frame;

        // Signalsmith Stretch's analysis window is centered `input_latency()` frames BEFORE the
        // end of the seek buffer. Feed pre-roll before `anchor_frame` followed by `input_latency()`
        // frames starting AT `anchor_frame` so `anchor_frame` lands on the exact analysis center
        // and `self.read_pos_frames` advances to `anchor_frame + input_latency * sr_ratio`.
        let latency_in = self.stretch.input_latency().min(MAX_SCRATCH_FRAMES);
        if latency_in > 0 {
            let pre_frames = latency_in.min(MAX_SCRATCH_FRAMES.saturating_sub(latency_in));
            let total_seek = self.fill_seek_centered_chunk(anchor_frame, pre_frames, latency_in);
            self.stretch
                .seek(&self.in_scratch[..total_seek * 2], initial_ratio);
        }
        let latency_out = self.stretch.output_latency().min(MAX_SCRATCH_FRAMES);
        if latency_out > 0 {
            let lat_beats =
                (effective_master_bpm / 60.0) * (latency_out as f64 / self.output_sample_rate);
            let target_beat = anchor_beat + lat_beats;
            let ideal_src = self.beatgrid_span_src_frames(
                anchor_beat,
                target_beat,
                latency_out as f64 * initial_ratio * sr_ratio,
            );
            let in_lat = ((ideal_src / sr_ratio).round() as usize).clamp(1, MAX_SCRATCH_FRAMES);
            self.fill_source_chunk(in_lat);
            self.stretch.process(
                &self.in_scratch[..in_lat * 2],
                &mut self.out_scratch[..latency_out * 2],
            );
        }
        self.stretch_active = true;
    }

    /// Configure this warper for a loop or one-shot sample and return the previous `Arc<StereoBuffer>` (if any)
    /// so the caller can drop it off the audio thread.
    #[allow(clippy::too_many_arguments)]
    pub fn trigger_sample(
        &mut self,
        buffer: Arc<StereoBuffer>,
        beatgrid: Arc<BeatGridData>,
        start_beat: usize,
        end_beat: usize,
        warp_mode: WarpMode,
        pickup_ms: f64,
        semitones: i32,
        preserve_formants: bool,
        one_shot: bool,
        warp_enabled: bool,
        free_start_sec: Option<f64>,
        free_end_sec: Option<f64>,
    ) -> (Option<Arc<StereoBuffer>>, Option<Arc<BeatGridData>>) {
        let end_clamped = end_beat.max(start_beat + 1);
        let has_free_bounds = free_start_sec.is_some() && free_end_sec.is_some();
        self.free_start_sec = if has_free_bounds { free_start_sec } else { None };
        self.free_end_sec = if has_free_bounds { free_end_sec } else { None };
        self.one_shot = one_shot;
        self.warp_enabled = warp_enabled && !has_free_bounds;
        self.finished = false;

        self.is_variable_grid =
            self.warp_enabled && beatgrid.is_variable_in_range(start_beat, end_clamped);
        self.loop_nominal_bpm = beatgrid.nominal_loop_bpm(start_beat, end_clamped);
        self.octave_scale = 0.0;

        let prev = self.buffer.replace(buffer);
        let prev_grid = self.beatgrid.replace(beatgrid);
        self.start_beat = start_beat;
        self.end_beat = end_clamped;
        self.warp_mode = warp_mode;
        self.pickup_sec = (pickup_ms / 1000.0).clamp(0.0, 0.75);
        self.semitones = semitones;
        self.preserve_formants = preserve_formants;
        self.native_playback = !self.warp_enabled && semitones == 0;
        self.start_delay_frames = 0;

        self.stretch.reset();
        self.apply_pitch_settings();

        let start_sec = self.loop_start_sec();
        let trigger_sec = (start_sec - self.pickup_sec).max(0.0);
        let src_sr = self
            .buffer
            .as_ref()
            .map(|b| b.sample_rate as f64)
            .unwrap_or(self.output_sample_rate);
        self.read_pos_frames = trigger_sec * src_sr;
        self.loop_beat_pos = if self.pickup_sec > 0.001 {
            let lead_step = self
                .beatgrid
                .as_ref()
                .map(|g| {
                    if self.start_beat > 0 {
                        (g.beat_time(self.start_beat) - g.beat_time(self.start_beat - 1))
                            .clamp(0.18, 2.0)
                    } else {
                        (g.beat_time(1) - g.beat_time(0)).clamp(0.18, 2.0)
                    }
                })
                .unwrap_or(0.5);
            let actual_pickup_sec = (start_sec - trigger_sec).max(0.0);
            -(actual_pickup_sec / lead_step)
        } else {
            0.0
        };

        self.fade_in_pos = 0;
        self.stretch_active = false;
        self.has_rendered = false;

        (prev, prev_grid)
    }

    /// Configure this warper for a loop and return the previous `Arc<StereoBuffer>` (if any)
    /// so the caller can drop it off the audio thread.
    #[allow(clippy::too_many_arguments)]
    pub fn trigger_loop(
        &mut self,
        buffer: Arc<StereoBuffer>,
        beatgrid: Arc<BeatGridData>,
        start_beat: usize,
        end_beat: usize,
        warp_mode: WarpMode,
        pickup_ms: f64,
        semitones: i32,
        preserve_formants: bool,
    ) -> (Option<Arc<StereoBuffer>>, Option<Arc<BeatGridData>>) {
        self.trigger_sample(
            buffer,
            beatgrid,
            start_beat,
            end_beat,
            warp_mode,
            pickup_ms,
            semitones,
            preserve_formants,
            false,
            true,
            None,
            None,
        )
    }

    /// Configure this warper for unwarped, unshifted native playback (original tempo & pitch,
    /// bypassing Signalsmith Stretch completely while keeping click-free loop wrap & startup ramp).
    pub fn trigger_loop_native(
        &mut self,
        buffer: Arc<StereoBuffer>,
        beatgrid: Arc<BeatGridData>,
        start_beat: usize,
        end_beat: usize,
        pickup_ms: f64,
    ) -> (Option<Arc<StereoBuffer>>, Option<Arc<BeatGridData>>) {
        self.trigger_loop_native_with_options(
            buffer,
            beatgrid,
            start_beat,
            end_beat,
            pickup_ms,
            false,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn trigger_loop_native_with_options(
        &mut self,
        buffer: Arc<StereoBuffer>,
        beatgrid: Arc<BeatGridData>,
        start_beat: usize,
        end_beat: usize,
        pickup_ms: f64,
        one_shot: bool,
        free_start_sec: Option<f64>,
        free_end_sec: Option<f64>,
    ) -> (Option<Arc<StereoBuffer>>, Option<Arc<BeatGridData>>) {
        let end_clamped = end_beat.max(start_beat + 1);
        let has_free_bounds = free_start_sec.is_some() && free_end_sec.is_some();
        self.free_start_sec = if has_free_bounds { free_start_sec } else { None };
        self.free_end_sec = if has_free_bounds { free_end_sec } else { None };
        self.one_shot = one_shot;
        self.warp_enabled = false;
        self.finished = false;
        self.is_variable_grid = false;
        self.loop_nominal_bpm = beatgrid.nominal_loop_bpm(start_beat, end_clamped);
        self.octave_scale = 1.0;

        let prev = self.buffer.replace(buffer);
        let prev_grid = self.beatgrid.replace(beatgrid);
        self.start_beat = start_beat;
        self.end_beat = end_clamped;
        self.pickup_sec = (pickup_ms / 1000.0).clamp(0.0, 0.75);
        self.semitones = 0;
        self.preserve_formants = false;
        self.native_playback = true;
        self.start_delay_frames = 0;

        self.stretch.reset();

        let start_sec = self.loop_start_sec();
        let trigger_sec = (start_sec - self.pickup_sec).max(0.0);
        let src_sr = self
            .buffer
            .as_ref()
            .map(|b| b.sample_rate as f64)
            .unwrap_or(self.output_sample_rate);
        self.read_pos_frames = trigger_sec * src_sr;
        self.loop_beat_pos = if self.pickup_sec > 0.001 {
            let bdur = self
                .beatgrid
                .as_ref()
                .map(|g| g.median_beat_duration())
                .unwrap_or(0.5);
            -(self.pickup_sec / bdur.max(0.1))
        } else {
            0.0
        };
        self.fade_in_pos = 0;
        self.stretch_active = false;
        self.has_rendered = false;

        (prev, prev_grid)
    }

    /// Delay the start of a newly quantized trigger by `delay_frames` samples inside the current
    /// audio callback so the loop launches sample-accurately on the Master Clock beat boundary.
    pub fn set_start_delay_frames(&mut self, delay_frames: usize) {
        self.start_delay_frames = delay_frames;
    }

    /// Position a newly triggered warped sample at an explicit `loop_beat` (positive for mid-bar
    /// beat-synced starts, negative for quantized `pickup_ms` lead-in, `0.0` for exact Beat 1)
    /// before its first `render()` call so beat alignment is sample-accurate from frame 0.
    pub fn set_initial_loop_beat(&mut self, loop_beat: f64, master_bpm: f64) {
        if !self.warp_enabled || self.buffer.is_none() || !loop_beat.is_finite() {
            return;
        }
        let _ = self.resolve_octave_scale(master_bpm);
        let loop_beats = (self.end_beat.saturating_sub(self.start_beat)).max(1) as f64;
        self.loop_beat_pos = if loop_beat < 0.0 {
            loop_beat
        } else {
            loop_beat.rem_euclid(loop_beats)
        };
        self.read_pos_frames = self.loop_beat_to_frame(self.loop_beat_pos);
        self.stretch_active = false;
        self.has_rendered = false;
    }

    /// Snap a newly triggered warped loop's starting position to match `master_beat_pos`'s bar phase
    /// (inside Bar 1 of the loop) so even immediate / unquantized triggers (`Shift+Click` or
    /// `Quantize::Off`) lock dead-tight to the Master Clock beat and bar grid immediately!
    pub fn align_start_to_master_beat(&mut self, master_beat_pos: f64, master_bpm: f64) {
        if !self.warp_enabled || self.one_shot || self.buffer.is_none() {
            return;
        }
        let scale = self.resolve_octave_scale(master_bpm);
        let loop_beats = (self.end_beat.saturating_sub(self.start_beat)).max(1) as f64;
        let bar_span = 4.0_f64.min(loop_beats);
        let phase = (master_beat_pos * scale).rem_euclid(bar_span);
        self.set_initial_loop_beat(phase, master_bpm);
    }

    /// Drop any negative `pickup_ms` pre-roll offset so Beat 1 starts directly at `loop_beat_pos = 0.0`.
    pub fn clear_pickup_offset(&mut self) {
        if self.loop_beat_pos < 0.0 && self.buffer.is_some() {
            self.loop_beat_pos = 0.0;
            self.read_pos_frames = self.loop_beat_to_frame(0.0);
            self.stretch_active = false;
            self.has_rendered = false;
        }
    }

    #[inline]
    pub fn is_warp_enabled(&self) -> bool {
        self.warp_enabled
    }

    #[inline]
    pub fn loop_len_beats(&self) -> f64 {
        (self.end_beat.saturating_sub(self.start_beat)).max(1) as f64
    }

    /// Returns `true` if this running warped loop's current beat phase is aligned with `master_beat`
    /// (and its octave-scaled loop cycle ends cleanly on a beat/bar boundary).
    pub fn is_aligned_to_master_beat(&self, master_beat: f64, master_bpm: f64) -> bool {
        if !self.warp_enabled || self.one_shot || self.buffer.is_none() || self.loop_beat_pos < 0.0
        {
            return false;
        }
        let scale = resolve_octave_tempo_scale(master_bpm, self.loop_nominal_bpm, self.octave_scale);
        let expected_phase = (master_beat * scale).rem_euclid(1.0);
        let actual_phase = self.loop_beat_pos.rem_euclid(1.0);
        let err = ((expected_phase - actual_phase + 0.5).rem_euclid(1.0) - 0.5).abs();
        err < 0.04
    }

    /// Master-clock beat duration of one full loop cycle (accounting for half/double-time octave scale).
    pub fn master_beats_per_loop(&self, master_bpm: f64) -> f64 {
        let scale = resolve_octave_tempo_scale(master_bpm, self.loop_nominal_bpm, self.octave_scale);
        self.loop_len_beats() / scale.max(0.25)
    }

    /// Smoothly phase-align this active warper's beat phase to `master_beat_pos` (nearest beat
    /// within `±0.5` beat, accounting for half/double-time octave scaling). The closed-loop servo
    /// glides the audio into dead-tight phase alignment without clicks or restarts.
    pub fn sync_phase_to_master_beat(&mut self, master_beat_pos: f64, master_bpm: f64) {
        if self.native_playback || self.buffer.is_none() || self.loop_beat_pos < 0.0 {
            return;
        }
        let scale = self.resolve_octave_scale(master_bpm);
        let loop_beats = (self.end_beat.saturating_sub(self.start_beat)).max(1) as f64;
        let target_phase = (master_beat_pos * scale).rem_euclid(1.0);
        let current_phase = self.loop_beat_pos.rem_euclid(1.0);
        let delta = (target_phase - current_phase + 0.5).rem_euclid(1.0) - 0.5;
        self.loop_beat_pos = (self.loop_beat_pos + delta).rem_euclid(loop_beats);
    }

    pub fn set_pitch(&mut self, semitones: i32, preserve_formants: bool) {
        if self.semitones != semitones || self.preserve_formants != preserve_formants {
            self.semitones = semitones;
            self.preserve_formants = preserve_formants;
            if !self.warp_enabled {
                self.native_playback = semitones == 0;
            }
            self.apply_pitch_settings();
        }
    }

    pub fn set_warp_mode(&mut self, warp_mode: WarpMode) {
        self.warp_mode = warp_mode;
    }

    /// Toggle tempo warping live on an active voice without stopping playback.
    pub fn set_warp_enabled(&mut self, warp_enabled: bool) {
        let has_free_bounds = self.free_start_sec.is_some() && self.free_end_sec.is_some();
        let next = warp_enabled && !has_free_bounds;
        if self.warp_enabled == next {
            return;
        }
        self.warp_enabled = next;
        self.is_variable_grid = next
            && self
                .beatgrid
                .as_ref()
                .map(|g| g.is_variable_in_range(self.start_beat, self.end_beat))
                .unwrap_or(false);
        self.native_playback = !self.warp_enabled && self.semitones == 0;
        self.stretch_active = false;
        self.has_rendered = false;
        if self.buffer.is_some() {
            if self.warp_enabled {
                self.read_pos_frames = self.loop_beat_to_frame(self.loop_beat_pos);
            } else {
                // Keep current heard source position seamlessly when disabling tempo warp
                self.read_pos_frames = self.loop_beat_to_frame(self.loop_beat_pos);
            }
        }
    }

    pub fn stop(&mut self) {
        self.stretch_active = false;
        self.has_rendered = false;
        self.start_delay_frames = 0;
        self.octave_scale = 0.0;
        self.finished = false;
        self.stretch.reset();
    }

    #[inline]
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn pitch_semitones(&self) -> i32 {
        self.semitones
    }

    /// Current loop-relative musical beat position (`0.0..(end_beat - start_beat)`).
    pub fn loop_beat_pos(&self) -> f64 {
        self.loop_beat_pos
    }

    /// Active half/normal/double-time octave multiplier (`0.5`, `1.0`, or `2.0`).
    pub fn active_octave_scale(&self) -> f64 {
        if self.octave_scale > 0.0 {
            self.octave_scale
        } else {
            1.0
        }
    }

    /// Loop or one-shot progress in `0.0..1.0` for live UI progress rings.
    pub fn progress(&self) -> f32 {
        if !self.warp_enabled {
            let Some(buf) = &self.buffer else {
                return 0.0;
            };
            let src_sr = buf.sample_rate.max(1) as f64;
            let start_f = self.loop_start_sec() * src_sr;
            let end_f = self.loop_end_sec() * src_sr;
            let len = (end_f - start_f).max(1.0);
            return ((self.read_pos_frames - start_f) / len).clamp(0.0, 1.0) as f32;
        }
        let len_beats = (self.end_beat.saturating_sub(self.start_beat)).max(1) as f64;
        (self.loop_beat_pos.max(0.0) / len_beats).clamp(0.0, 1.0) as f32
    }

    /// Exact number of output frames until the current loop iteration finishes (`end_beat`),
    /// accounting for half/double-time octave scaling and any pending sub-block `start_delay_frames`.
    pub fn frames_until_loop_end(&self, master_bpm: f64) -> Option<usize> {
        self.buffer.as_ref()?;
        let loop_beats = (self.end_beat.saturating_sub(self.start_beat)).max(1) as f64;
        let remaining_beats = (loop_beats - self.loop_beat_pos).max(0.0);
        let octave_scale =
            resolve_octave_tempo_scale(master_bpm, self.loop_nominal_bpm, self.octave_scale);
        let effective_master_bpm = master_bpm * octave_scale;
        let beats_per_frame = (effective_master_bpm / 60.0) / self.output_sample_rate.max(1.0);
        if beats_per_frame <= 0.0 || !beats_per_frame.is_finite() {
            return None;
        }
        let remaining_frames = (remaining_beats / beats_per_frame).round().max(0.0) as usize;
        Some(self.start_delay_frames.saturating_add(remaining_frames))
    }

    /// Current heard source playhead position in seconds within the stem file.
    pub fn position_sec(&self) -> f64 {
        let Some(buf) = &self.buffer else {
            return 0.0;
        };
        if self.native_playback {
            self.read_pos_frames / (buf.sample_rate.max(1) as f64)
        } else {
            self.loop_beat_to_sec(self.loop_beat_pos)
        }
    }

    fn resolve_octave_scale(&mut self, master_bpm: f64) -> f64 {
        let next = resolve_octave_tempo_scale(master_bpm, self.loop_nominal_bpm, self.octave_scale);
        self.octave_scale = next;
        next
    }

    fn local_bpm_at_beat(&self, loop_beat: f64) -> f64 {
        let Some(grid) = &self.beatgrid else {
            return 120.0;
        };
        let rel_beat = loop_beat.max(0.0).floor() as usize;
        let abs_beat = (self.start_beat + rel_beat).min(self.end_beat.saturating_sub(1));

        match self.warp_mode {
            WarpMode::BeatLock => {
                // Exact beat-to-beat duration: 60 / (beat_times[k+1] - beat_times[k])
                let t0 = grid.beat_time(abs_beat);
                let t1 = grid.beat_time(abs_beat + 1);
                let dt = (t1 - t0).clamp(0.18, 2.0);
                60.0 / dt
            }
            WarpMode::BarLock => {
                // Constant stretch ratio across each 4-beat bar (preserves live drummer swing inside bar)
                let bar_offset = (abs_beat - self.start_beat) / 4;
                let bar_start_beat = self.start_beat + bar_offset * 4;
                let bar_end_beat = (bar_start_beat + 4).min(self.end_beat);
                let beats_in_span = (bar_end_beat - bar_start_beat).max(1) as f64;
                let t0 = grid.beat_time(bar_start_beat);
                let t1 = grid.beat_time(bar_end_beat);
                let dt_per_beat = ((t1 - t0) / beats_in_span).clamp(0.18, 2.0);
                60.0 / dt_per_beat
            }
        }
    }

    /// Compute instantaneous local BPM at the current loop beat position according to `WarpMode`.
    pub fn local_bpm_at_current_pos(&self) -> f64 {
        self.local_bpm_at_beat(self.loop_beat_pos)
    }

    fn loop_beat_to_sec(&self, loop_beat: f64) -> f64 {
        let Some(grid) = &self.beatgrid else {
            return (loop_beat.max(0.0) * 0.5).max(0.0);
        };
        grid.time_at_loop_beat(self.start_beat, self.end_beat, loop_beat, self.warp_mode)
    }

    fn loop_beat_to_frame(&self, loop_beat: f64) -> f64 {
        let Some(buf) = &self.buffer else {
            return 0.0;
        };
        let src_sr = buf.sample_rate.max(1) as f64;
        let max_frame = buf.num_frames().saturating_sub(1) as f64;
        if max_frame <= 1.0 {
            return 0.0;
        }
        let f = self.loop_beat_to_sec(loop_beat) * src_sr;
        if loop_beat < 0.0 {
            f.clamp(0.0, max_frame)
        } else {
            let start_f = (self.loop_start_sec() * src_sr).clamp(0.0, max_frame - 1.0);
            let end_f = (self.loop_end_sec() * src_sr).clamp(start_f + 64.0, max_frame);
            f.clamp(start_f, end_f)
        }
    }

    /// Compute exact unwrapped source frame span between two loop-relative beat coordinates
    /// (`from_beat <= to_beat`), accurately handling beat boundaries, pickup transitions, and loop wraps.
    fn beatgrid_span_src_frames(&self, from_beat: f64, to_beat: f64, fallback: f64) -> f64 {
        let Some(buf) = &self.buffer else {
            return fallback.max(1.0);
        };
        let src_sr = buf.sample_rate.max(1) as f64;
        let max_frame = buf.num_frames().saturating_sub(1) as f64;
        if max_frame <= 1.0 {
            return fallback.max(1.0);
        }
        let start_f = (self.loop_start_sec() * src_sr).clamp(0.0, max_frame - 1.0);
        let end_f = (self.loop_end_sec() * src_sr).clamp(start_f + 64.0, max_frame);
        let loop_len_f = (end_f - start_f).max(64.0);
        let loop_beats = (self.end_beat.saturating_sub(self.start_beat)).max(1) as f64;

        let f0 = self.loop_beat_to_frame(from_beat);
        let f1 = self.loop_beat_to_frame(to_beat);

        if from_beat < 0.0 && to_beat < 0.0 {
            return (f1 - f0).max(0.0);
        }
        if from_beat < 0.0 && to_beat >= 0.0 {
            let wraps = (to_beat / loop_beats).floor().max(0.0);
            return ((start_f - f0) + (f1 - start_f) + wraps * loop_len_f).max(0.0);
        }

        let w0 = (from_beat / loop_beats).floor();
        let w1 = (to_beat / loop_beats).floor();
        let full_wraps = (w1 - w0).max(0.0);
        let span = (f1 - f0) + full_wraps * loop_len_f;
        if span.is_finite() && span >= 0.0 {
            span
        } else {
            fallback.max(1.0)
        }
    }

    /// Advance a source frame position forward by `delta_src_frames` (e.g. `input_latency * sr_ratio`),
    /// wrapping cleanly around the loop ring `[start_f, end_f)` (or clamping to `end_f` for one-shots).
    fn advance_frame_in_ring(&self, frame: f64, delta_src_frames: f64) -> f64 {
        let Some(buf) = &self.buffer else {
            return (frame + delta_src_frames).max(0.0);
        };
        let src_sr = buf.sample_rate.max(1) as f64;
        let max_frame = buf.num_frames().saturating_sub(1) as f64;
        if max_frame <= 1.0 {
            return 0.0;
        }
        let start_f = (self.loop_start_sec() * src_sr).clamp(0.0, max_frame - 1.0);
        let end_f = (self.loop_end_sec() * src_sr).clamp(start_f + 64.0, max_frame);
        let loop_len_f = (end_f - start_f).max(64.0);

        let moved = frame + delta_src_frames;
        if self.one_shot {
            return moved.clamp(0.0, end_f);
        }
        if moved < start_f {
            moved.max(0.0)
        } else if moved >= end_f {
            start_f + (moved - start_f).rem_euclid(loop_len_f)
        } else {
            moved
        }
    }

    /// Compute signed phase error (in source frames) between predicted cursor `cur_pos + ideal_span`
    /// and the beatgrid target frame `target_center_frame + extra_src_offset`, respecting loop ring wrap-around.
    fn signed_ring_phase_error(
        &self,
        cur_pos: f64,
        ideal_span: f64,
        target_center_frame: f64,
        extra_src_offset: f64,
        cur_beat: f64,
        target_beat: f64,
    ) -> f64 {
        let Some(buf) = &self.buffer else {
            return 0.0;
        };
        let src_sr = buf.sample_rate.max(1) as f64;
        let max_frame = buf.num_frames().saturating_sub(1) as f64;
        if max_frame <= 1.0 {
            return 0.0;
        }
        let start_f = (self.loop_start_sec() * src_sr).clamp(0.0, max_frame - 1.0);
        let end_f = (self.loop_end_sec() * src_sr).clamp(start_f + 64.0, max_frame);
        let loop_len_f = (end_f - start_f).max(64.0);

        if self.one_shot {
            let linear_target = (target_center_frame + extra_src_offset).clamp(0.0, end_f);
            return linear_target - (cur_pos + ideal_span);
        }

        if cur_pos < start_f {
            // Pre-loop pickup region: unwrap target linearly relative to start_f
            let loop_beats = (self.end_beat.saturating_sub(self.start_beat)).max(1) as f64;
            let linear_target = if target_beat < 0.0 {
                target_center_frame + extra_src_offset
            } else {
                let wraps = (target_beat / loop_beats).floor().max(0.0);
                target_center_frame + wraps * loop_len_f + extra_src_offset
            };
            return linear_target - (cur_pos + ideal_span);
        }

        let target_frame = self.advance_frame_in_ring(target_center_frame, extra_src_offset);
        if cur_beat < 0.0 && target_frame < start_f {
            return target_frame - (cur_pos + ideal_span);
        }
        let predicted = cur_pos + ideal_span;
        let diff = target_frame - predicted;
        ((diff + 0.5 * loop_len_f).rem_euclid(loop_len_f)) - 0.5 * loop_len_f
    }

    /// Render `out_frames` warped & pitch-shifted stereo frames into `out_interleaved`.
    pub fn render(&mut self, master_bpm: f64, out_interleaved: &mut [f32]) {
        let total_frames = (out_interleaved.len() / 2).min(MAX_SCRATCH_FRAMES);
        if total_frames == 0 || self.buffer.is_none() {
            out_interleaved.fill(0.0);
            return;
        }

        // Sample-accurate sub-block launch offset for quantized triggers
        if self.start_delay_frames > 0 {
            let delay = self.start_delay_frames.min(total_frames);
            out_interleaved[..delay * 2].fill(0.0);
            self.start_delay_frames -= delay;
            if delay >= total_frames {
                return;
            }
            self.render_inner(master_bpm, &mut out_interleaved[delay * 2..total_frames * 2]);
            return;
        }

        self.render_inner(master_bpm, &mut out_interleaved[..total_frames * 2]);
    }

    fn render_inner(&mut self, master_bpm: f64, out_interleaved: &mut [f32]) {
        let out_frames = (out_interleaved.len() / 2).min(MAX_SCRATCH_FRAMES);
        if out_frames == 0 || self.buffer.is_none() || self.finished {
            out_interleaved.fill(0.0);
            return;
        }

        if self.native_playback {
            self.render_native(out_frames, out_interleaved);
            return;
        }

        if !self.warp_enabled {
            // Unwarped tempo with pitch shifting via Signalsmith Stretch (1:1 tempo ratio)
            if !self.stretch_active {
                self.stretch.reset();
                self.apply_pitch_settings();
                let latency_in = self.stretch.input_latency().min(MAX_SCRATCH_FRAMES);
                if latency_in > 0 {
                    let pre_frames =
                        latency_in.min(MAX_SCRATCH_FRAMES.saturating_sub(latency_in));
                    let total_seek =
                        self.fill_seek_centered_chunk(self.read_pos_frames, pre_frames, latency_in);
                    self.stretch.seek(&self.in_scratch[..total_seek * 2], 1.0);
                }
                let latency_out = self.stretch.output_latency().min(MAX_SCRATCH_FRAMES);
                if latency_out > 0 {
                    self.fill_source_chunk(latency_out);
                    self.stretch.process(
                        &self.in_scratch[..latency_out * 2],
                        &mut self.out_scratch[..latency_out * 2],
                    );
                }
                self.stretch_active = true;
            }
            self.fill_source_chunk(out_frames);
            self.stretch.process(
                &self.in_scratch[..out_frames * 2],
                &mut self.out_scratch[..out_frames * 2],
            );
            self.has_rendered = true;
            if self.fade_in_pos < self.fade_in_frames {
                let total = self.fade_in_frames as f32;
                for i in 0..out_frames {
                    if self.fade_in_pos >= self.fade_in_frames {
                        break;
                    }
                    let u = self.fade_in_pos as f32 / total;
                    let gain = 0.5 - 0.5 * (std::f32::consts::PI * u).cos();
                    self.out_scratch[i * 2] *= gain;
                    self.out_scratch[i * 2 + 1] *= gain;
                    self.fade_in_pos += 1;
                }
            }
            out_interleaved[..out_frames * 2].copy_from_slice(&self.out_scratch[..out_frames * 2]);
            return;
        }

        let src_sr = self
            .buffer
            .as_ref()
            .map(|b| b.sample_rate as f64)
            .unwrap_or(self.output_sample_rate);
        let sr_ratio = src_sr / self.output_sample_rate;

        let octave_scale = self.resolve_octave_scale(master_bpm);
        let effective_master_bpm = master_bpm * octave_scale;
        let beats_advanced =
            (effective_master_bpm / 60.0) * (out_frames as f64 / self.output_sample_rate);
        let next_heard_beat = self.loop_beat_pos + beats_advanced;

        // Instantaneous beatgrid tempo ratio (with half/double-time octave folding)
        let local_bpm = self.local_bpm_at_current_pos().clamp(40.0, 240.0);
        let nominal_ratio = (effective_master_bpm / local_bpm).clamp(0.4, 2.5);

        // Compute dry phase error to decide whether 1:1 bypass is phase-locked
        let dry_ideal_span = self.beatgrid_span_src_frames(
            self.loop_beat_pos,
            next_heard_beat,
            out_frames as f64 * nominal_ratio * sr_ratio,
        );
        let dry_target_frame = self.loop_beat_to_frame(next_heard_beat);
        let dry_phase_err = if !self.stretch_active {
            self.signed_ring_phase_error(
                self.read_pos_frames,
                dry_ideal_span,
                dry_target_frame,
                0.0,
                self.loop_beat_pos,
                next_heard_beat,
            )
        } else {
            // Check if the stretch input cursor is also tightly locked before exiting STFT
            let lat_beats = (effective_master_bpm / 60.0)
                * (self.stretch.output_latency() as f64 / self.output_sample_rate);
            let in_lat_src = self.stretch.input_latency() as f64 * sr_ratio;
            let cur_in_beat = self.loop_beat_pos + lat_beats;
            let next_in_beat = next_heard_beat + lat_beats;
            let in_span = self.beatgrid_span_src_frames(
                cur_in_beat,
                next_in_beat,
                out_frames as f64 * nominal_ratio * sr_ratio,
            );
            let in_center_target = self.loop_beat_to_frame(next_in_beat);
            self.signed_ring_phase_error(
                self.read_pos_frames,
                in_span,
                in_center_target,
                in_lat_src,
                cur_in_beat,
                next_in_beat,
            )
        };

        // Zero-STFT fast bypass with hysteresis (disabled on variable-BPM grids to prevent flicker)
        let bypass_tol = if self.stretch_active { 0.0003 } else { 0.0015 };
        let can_bypass = self.semitones == 0
            && !self.is_variable_grid
            && (nominal_ratio - 1.0).abs() < bypass_tol
            && dry_phase_err.abs() < 2.5 * sr_ratio;

        if can_bypass {
            let xfade_n = if self.has_rendered && self.stretch_active {
                let n = out_frames.min(MODE_XFADE_FRAMES);
                let tail_in = ((n as f64 * nominal_ratio).round() as usize)
                    .clamp(1, MAX_SCRATCH_FRAMES);
                self.fill_source_chunk(tail_in);
                self.stretch.process(
                    &self.in_scratch[..tail_in * 2],
                    &mut self.xfade_scratch[..n * 2],
                );
                // Re-anchor dry read cursor exactly to the heard beatgrid timestamp (zero latency error!)
                self.read_pos_frames = self.loop_beat_to_frame(self.loop_beat_pos);
                self.stretch_active = false;
                self.stretch.reset();
                n
            } else {
                0
            };

            let step = ((dry_ideal_span + dry_phase_err.clamp(-2.5 * sr_ratio, 2.5 * sr_ratio))
                / out_frames as f64)
                .clamp(0.4 * sr_ratio, 2.5 * sr_ratio);
            self.render_direct_into_out(out_frames, step);

            if xfade_n > 0 {
                let denom = xfade_n as f32;
                for i in 0..xfade_n {
                    let t = i as f32 / denom;
                    let fade_out = (t * FRAC_PI_2).cos();
                    let fade_in = (t * FRAC_PI_2).sin();
                    self.out_scratch[i * 2] =
                        self.xfade_scratch[i * 2] * fade_out + self.out_scratch[i * 2] * fade_in;
                    self.out_scratch[i * 2 + 1] = self.xfade_scratch[i * 2 + 1] * fade_out
                        + self.out_scratch[i * 2 + 1] * fade_in;
                }
            }
        } else {
            let xfade_n = if !self.stretch_active {
                let n = if self.has_rendered {
                    let n = out_frames.min(MODE_XFADE_FRAMES);
                    let saved_pos = self.read_pos_frames;
                    self.render_direct_into_xfade(n, sr_ratio);
                    self.read_pos_frames = saved_pos;
                    n
                } else {
                    0
                };
                self.prime_stretch_at_beat(self.loop_beat_pos, effective_master_bpm);
                n
            } else {
                0
            };

            // Closed-loop elastic beatgrid servo: target the exact STFT input write cursor for
            // `next_heard_beat + output_latency` plus `input_latency()` so stretched audio aligns
            // sample-accurately with the Master Clock, bypassed voices, and across stem presets!
            let lat_beats = (effective_master_bpm / 60.0)
                * (self.stretch.output_latency() as f64 / self.output_sample_rate);
            let in_lat_src = self.stretch.input_latency() as f64 * sr_ratio;
            let cur_in_beat = self.loop_beat_pos + lat_beats;
            let target_in_beat = next_heard_beat + lat_beats;
            let ideal_span_src = self.beatgrid_span_src_frames(
                cur_in_beat,
                target_in_beat,
                out_frames as f64 * nominal_ratio * sr_ratio,
            );
            let target_center_frame = self.loop_beat_to_frame(target_in_beat);
            let phase_err_src = self.signed_ring_phase_error(
                self.read_pos_frames,
                ideal_span_src,
                target_center_frame,
                in_lat_src,
                cur_in_beat,
                target_in_beat,
            );

            // Apply 100% of sub-beat tracking error immediately, and smoothly slew larger phase
            // offsets (e.g. live SYNC alignment or abrupt tempo jumps) at up to ±25% rate nudge!
            let max_slew = (ideal_span_src * 0.25).max(8.0 * sr_ratio);
            let corr_src = phase_err_src.clamp(-max_slew, max_slew);
            let desired_in_out_sr = (ideal_span_src + corr_src) / sr_ratio;

            let min_in = (out_frames as f64 * 0.4).max(1.0);
            let max_in = (out_frames as f64 * 2.5).min(MAX_SCRATCH_FRAMES as f64);
            let in_frames = (desired_in_out_sr.clamp(min_in, max_in).round() as usize)
                .clamp(1, MAX_SCRATCH_FRAMES);

            self.fill_source_chunk(in_frames);
            self.stretch.process(
                &self.in_scratch[..in_frames * 2],
                &mut self.out_scratch[..out_frames * 2],
            );

            if xfade_n > 0 {
                let denom = xfade_n as f32;
                for i in 0..xfade_n {
                    let t = i as f32 / denom;
                    let fade_out = (t * FRAC_PI_2).cos();
                    let fade_in = (t * FRAC_PI_2).sin();
                    self.out_scratch[i * 2] =
                        self.xfade_scratch[i * 2] * fade_out + self.out_scratch[i * 2] * fade_in;
                    self.out_scratch[i * 2 + 1] = self.xfade_scratch[i * 2 + 1] * fade_out
                        + self.out_scratch[i * 2 + 1] * fade_in;
                }
            }
        }

        self.has_rendered = true;

        // Apply smooth 5ms raised-cosine micro fade-in on loop start to eliminate any startup tick
        if self.fade_in_pos < self.fade_in_frames {
            let total = self.fade_in_frames as f32;
            for i in 0..out_frames {
                if self.fade_in_pos >= self.fade_in_frames {
                    break;
                }
                let u = self.fade_in_pos as f32 / total;
                let gain = 0.5 - 0.5 * (std::f32::consts::PI * u).cos();
                self.out_scratch[i * 2] *= gain;
                self.out_scratch[i * 2 + 1] *= gain;
                self.fade_in_pos += 1;
            }
        }

        out_interleaved[..out_frames * 2].copy_from_slice(&self.out_scratch[..out_frames * 2]);

        // Advance musical beat counter smoothly locked to Master BPM (with octave scaling)
        let loop_beats = (self.end_beat.saturating_sub(self.start_beat)).max(1) as f64;
        self.loop_beat_pos = next_heard_beat;
        if self.loop_beat_pos >= loop_beats {
            if self.one_shot {
                self.loop_beat_pos = loop_beats;
                self.finished = true;
            } else {
                self.loop_beat_pos = self.loop_beat_pos.rem_euclid(loop_beats);
            }
        }
    }

    /// Direct zero-STFT playback chunk into `self.out_scratch`.
    fn render_direct_into_out(&mut self, out_frames: usize, step: f64) {
        let start_sec = self.loop_start_sec();
        let end_sec = self.loop_end_sec();
        let finished = render_direct_chunk_raw(
            self.buffer.as_deref(),
            start_sec,
            end_sec,
            self.one_shot,
            &mut self.read_pos_frames,
            out_frames,
            step,
            &mut self.out_scratch,
        );
        if finished {
            self.finished = true;
        }
    }

    /// Direct zero-STFT playback chunk into `self.xfade_scratch`.
    fn render_direct_into_xfade(&mut self, out_frames: usize, step: f64) {
        let start_sec = self.loop_start_sec();
        let end_sec = self.loop_end_sec();
        render_direct_chunk_raw(
            self.buffer.as_deref(),
            start_sec,
            end_sec,
            self.one_shot,
            &mut self.read_pos_frames,
            out_frames,
            step,
            &mut self.xfade_scratch,
        );
    }

    /// Render `out_frames` at original tempo & pitch directly from the stereo buffer with
    /// linear sample-rate conversion, 6ms equal-power loop wrap crossfade (or one-shot fade-out), and 5ms startup ramp.
    fn render_native(&mut self, out_frames: usize, out_interleaved: &mut [f32]) {
        let Some(buf) = &self.buffer else {
            out_interleaved[..out_frames * 2].fill(0.0);
            return;
        };

        let src_sr = buf.sample_rate.max(1) as f64;
        let max_frame = buf.num_frames().saturating_sub(1) as f64;
        if max_frame <= 1.0 {
            out_interleaved[..out_frames * 2].fill(0.0);
            return;
        }

        let start_f = (self.loop_start_sec() * src_sr).clamp(0.0, max_frame - 1.0);
        let end_f = (self.loop_end_sec() * src_sr).clamp(start_f + 64.0, max_frame);
        let loop_len = (end_f - start_f).max(64.0);
        let xfade_frames = (0.006 * src_sr).min(loop_len * 0.15).max(8.0);
        let step = src_sr / self.output_sample_rate;
        let fade_total = self.fade_in_frames.max(1) as f32;

        for i in 0..out_frames {
            if self.one_shot && self.read_pos_frames >= end_f {
                out_interleaved[i * 2] = 0.0;
                out_interleaved[i * 2 + 1] = 0.0;
                self.finished = true;
                continue;
            }
            let pos = self.read_pos_frames;
            let (mut l, mut r) = buf.sample_lerp(pos);

            if pos >= end_f - xfade_frames && pos < end_f {
                let u = ((pos - (end_f - xfade_frames)) / xfade_frames).clamp(0.0, 1.0) as f32;
                let fade_out = (u * FRAC_PI_2).cos();
                if self.one_shot {
                    l *= fade_out;
                    r *= fade_out;
                } else {
                    let fade_in = (u * FRAC_PI_2).sin();
                    let wrap_pos = start_f + (pos - (end_f - xfade_frames));
                    let (wl, wr) = buf.sample_lerp(wrap_pos);
                    l = l * fade_out + wl * fade_in;
                    r = r * fade_out + wr * fade_in;
                }
            }

            if self.fade_in_pos < self.fade_in_frames {
                let u = self.fade_in_pos as f32 / fade_total;
                let gain = 0.5 - 0.5 * (std::f32::consts::PI * u).cos();
                l *= gain;
                r *= gain;
                self.fade_in_pos += 1;
            }

            out_interleaved[i * 2] = l;
            out_interleaved[i * 2 + 1] = r;

            self.read_pos_frames += step;
            if self.read_pos_frames >= end_f {
                if self.one_shot {
                    self.read_pos_frames = end_f;
                    self.finished = true;
                } else {
                    self.read_pos_frames = start_f + ((self.read_pos_frames - end_f) % loop_len);
                }
            }
        }

        let loop_beats = (self.end_beat.saturating_sub(self.start_beat)).max(1) as f64;
        if self.read_pos_frames >= start_f {
            self.loop_beat_pos =
                (((self.read_pos_frames - start_f) / loop_len) * loop_beats).clamp(0.0, loop_beats);
        } else {
            let bdur = self
                .beatgrid
                .as_ref()
                .map(|g| g.median_beat_duration())
                .unwrap_or(0.5);
            self.loop_beat_pos = -(((start_f - self.read_pos_frames) / src_sr) / bdur.max(0.1));
        }
    }

    fn apply_pitch_settings(&mut self) {
        // Keep high-frequency air/sibilance above ~8 kHz natural when pitch-shifting vocals/melody
        let tonality_limit = if self.semitones != 0 {
            Some((8000.0 / self.output_sample_rate as f32).clamp(0.05, 0.45))
        } else {
            None
        };
        self.stretch
            .set_transpose_factor_semitones(self.semitones as f32, tonality_limit);
        if self.preserve_formants && self.semitones != 0 {
            // Compensate pitch shift so vocal formants remain natural!
            self.stretch.set_formant_factor_semitones(0.0, true);
        } else {
            self.stretch.set_formant_factor(1.0, false);
        }
    }

    fn loop_start_sec(&self) -> f64 {
        if let Some(s) = self.free_start_sec {
            return s.max(0.0);
        }
        self.beatgrid
            .as_ref()
            .map(|g| g.beat_time(self.start_beat))
            .unwrap_or(0.0)
    }

    fn loop_end_sec(&self) -> f64 {
        if let Some(e) = self.free_end_sec {
            return e.max(self.loop_start_sec() + 0.05);
        }
        self.beatgrid
            .as_ref()
            .map(|g| g.beat_time(self.end_beat))
            .unwrap_or(2.0)
    }

    /// Fill `pre_frames` of smoothly faded pre-roll immediately BEFORE `anchor_frame` followed by
    /// `post_frames` (`= input_latency()`) read forward starting AT `anchor_frame`, leaving
    /// `self.read_pos_frames` advanced to `anchor_frame + post_frames * sr_ratio` (with exact
    /// loop-wrap/one-shot handling). This places `anchor_frame` on Signalsmith Stretch's exact
    /// STFT analysis center so stretched output has 0 ms latency relative to the Master Clock.
    fn fill_seek_centered_chunk(
        &mut self,
        anchor_frame: f64,
        pre_frames: usize,
        post_frames: usize,
    ) -> usize {
        let pre = pre_frames.min(MAX_SCRATCH_FRAMES);
        let post = post_frames.min(MAX_SCRATCH_FRAMES.saturating_sub(pre));
        if pre > 0 {
            self.fill_preroll_chunk(anchor_frame, pre);
        }
        self.read_pos_frames = anchor_frame;
        if post > 0 {
            self.fill_source_chunk_into(pre, post, false);
        }
        pre + post
    }

    /// Fill `len` frames (at `output_sample_rate`) of smoothly faded pre-roll immediately BEFORE
    /// `trigger_frame` for `seek()`. When `trigger_frame` is near the start of the file (e.g. Beat 0),
    /// wraps seamlessly into the tail of the loop so Signalsmith Stretch receives valid pre-roll.
    fn fill_preroll_chunk(&mut self, trigger_frame: f64, len: usize) {
        let Some(buf) = &self.buffer else {
            self.in_scratch[..len * 2].fill(0.0);
            return;
        };
        let src_sr = buf.sample_rate as f64;
        let step = src_sr / self.output_sample_rate;
        let max_frame = buf.num_frames().saturating_sub(1) as f64;
        if max_frame <= 1.0 {
            self.in_scratch[..len * 2].fill(0.0);
            return;
        }
        let start_f = (self.loop_start_sec() * src_sr).clamp(0.0, max_frame - 1.0);
        let end_f = (self.loop_end_sec() * src_sr).clamp(start_f + 64.0, max_frame);
        let loop_len = (end_f - start_f).max(64.0);
        let denom = (len.max(1)) as f32;

        for i in 0..len {
            let offset_back = (len - i) as f64 * step;
            let mut pos = trigger_frame - offset_back;
            if pos < 0.0 {
                // Wrap into the loop's tail (which naturally precedes Beat 1 on every loop wrap)
                let rem = (-pos) % loop_len;
                pos = (end_f - rem).clamp(start_f, max_frame);
            } else {
                pos = pos.clamp(0.0, max_frame);
            }
            let ramp = (i as f32 / denom).clamp(0.0, 1.0);
            let (l, r) = buf.sample_cubic(pos);
            self.in_scratch[i * 2] = l * ramp;
            self.in_scratch[i * 2 + 1] = r * ramp;
        }
    }

    /// Read `in_frames` stereo samples resampled to `output_sample_rate` from the loop region with
    /// a **6ms equal-power wrap crossfade**, so Signalsmith Stretch always receives device-rate PCM
    /// and never shifts pitch when `src_sr != output_sample_rate` (e.g. 44.1 kHz stems on 48 kHz).
    fn fill_source_chunk(&mut self, in_frames: usize) {
        self.fill_source_chunk_into(0, in_frames, true);
    }

    fn fill_source_chunk_into(
        &mut self,
        dst_frame_offset: usize,
        in_frames: usize,
        mark_finished: bool,
    ) {
        let Some(buf) = &self.buffer else {
            self.in_scratch[dst_frame_offset * 2..(dst_frame_offset + in_frames) * 2].fill(0.0);
            return;
        };

        let src_sr = buf.sample_rate as f64;
        let step = src_sr / self.output_sample_rate;
        let max_frame = buf.num_frames().saturating_sub(1) as f64;
        if max_frame <= 1.0 {
            self.in_scratch[dst_frame_offset * 2..(dst_frame_offset + in_frames) * 2].fill(0.0);
            return;
        }

        let start_f = (self.loop_start_sec() * src_sr).clamp(0.0, max_frame - 1.0);
        let end_f = (self.loop_end_sec() * src_sr).clamp(start_f + 64.0, max_frame);
        let loop_len = (end_f - start_f).max(64.0);
        let xfade_frames = (0.006 * src_sr).min(loop_len * 0.15).max(8.0); // 6ms equal-power wrap crossfade

        for i in 0..in_frames {
            let dst = dst_frame_offset + i;
            if self.one_shot && self.read_pos_frames >= end_f {
                self.in_scratch[dst * 2] = 0.0;
                self.in_scratch[dst * 2 + 1] = 0.0;
                if mark_finished && !self.warp_enabled {
                    self.finished = true;
                }
                continue;
            }
            let pos = self.read_pos_frames;
            let (mut l, mut r) = buf.sample_cubic(pos);

            // Equal-power 6ms wrap crossfade near loop end (or fade-out for one-shot)
            if pos >= end_f - xfade_frames && pos < end_f {
                let u = ((pos - (end_f - xfade_frames)) / xfade_frames).clamp(0.0, 1.0) as f32;
                let fade_out = (u * FRAC_PI_2).cos();
                if self.one_shot {
                    l *= fade_out;
                    r *= fade_out;
                } else {
                    let fade_in = (u * FRAC_PI_2).sin();
                    let wrap_pos = start_f + (pos - (end_f - xfade_frames));
                    let (wl, wr) = buf.sample_cubic(wrap_pos);
                    l = l * fade_out + wl * fade_in;
                    r = r * fade_out + wr * fade_in;
                }
            }

            self.in_scratch[dst * 2] = l;
            self.in_scratch[dst * 2 + 1] = r;

            self.read_pos_frames += step;
            if self.read_pos_frames >= end_f {
                if self.one_shot {
                    self.read_pos_frames = end_f;
                    if mark_finished && !self.warp_enabled {
                        self.finished = true;
                    }
                } else {
                    self.read_pos_frames = start_f + ((self.read_pos_frames - end_f) % loop_len);
                }
            }
        }
    }
}

/// Direct zero-STFT playback chunk with cubic SRC and 6ms equal-power loop wrap crossfade (or one-shot fade-out).
/// Returns `true` if a one-shot finished during this chunk.
#[allow(clippy::too_many_arguments)]
fn render_direct_chunk_raw(
    buffer: Option<&StereoBuffer>,
    loop_start_sec: f64,
    loop_end_sec: f64,
    one_shot: bool,
    read_pos_frames: &mut f64,
    out_frames: usize,
    step: f64,
    dst: &mut [f32],
) -> bool {
    let Some(buf) = buffer else {
        dst[..out_frames * 2].fill(0.0);
        return false;
    };
    let src_sr = buf.sample_rate.max(1) as f64;
    let max_frame = buf.num_frames().saturating_sub(1) as f64;
    if max_frame <= 1.0 {
        dst[..out_frames * 2].fill(0.0);
        return false;
    }

    let start_f = (loop_start_sec * src_sr).clamp(0.0, max_frame - 1.0);
    let end_f = (loop_end_sec * src_sr).clamp(start_f + 64.0, max_frame);
    let loop_len = (end_f - start_f).max(64.0);
    let xfade_frames = (0.006 * src_sr).min(loop_len * 0.15).max(8.0);
    let mut finished = false;

    for i in 0..out_frames {
        if one_shot && *read_pos_frames >= end_f {
            dst[i * 2] = 0.0;
            dst[i * 2 + 1] = 0.0;
            finished = true;
            continue;
        }
        let pos = *read_pos_frames;
        let (mut l, mut r) = buf.sample_cubic(pos);

        if pos >= end_f - xfade_frames && pos < end_f {
            let u = ((pos - (end_f - xfade_frames)) / xfade_frames).clamp(0.0, 1.0) as f32;
            let fade_out = (u * FRAC_PI_2).cos();
            if one_shot {
                l *= fade_out;
                r *= fade_out;
            } else {
                let fade_in = (u * FRAC_PI_2).sin();
                let wrap_pos = start_f + (pos - (end_f - xfade_frames));
                let (wl, wr) = buf.sample_cubic(wrap_pos);
                l = l * fade_out + wl * fade_in;
                r = r * fade_out + wr * fade_in;
            }
        }

        dst[i * 2] = l;
        dst[i * 2 + 1] = r;

        *read_pos_frames += step;
        if *read_pos_frames >= end_f {
            if one_shot {
                *read_pos_frames = end_f;
                finished = true;
            } else {
                *read_pos_frames = start_f + ((*read_pos_frames - end_f) % loop_len);
            }
        }
    }
    finished
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beat_lock_vs_bar_lock_compute_accurate_local_bpm() {
        // Bar 0 has swinging beat durations: 0.45s, 0.55s, 0.45s, 0.55s (total bar = 2.0s => 120 BPM bar avg!)
        let grid = Arc::new(BeatGridData {
            beat_times: vec![0.0, 0.45, 1.0, 1.45, 2.0],
            downbeat_indices: vec![0, 4],
            avg_bpm: 120.0,
        });
        let buf = Arc::new(StereoBuffer::new(vec![0.1; 44100 * 4 * 2], 44100));

        let mut warper = LoopWarper::new(44100);
        warper.trigger_loop(buf.clone(), grid.clone(), 0, 4, WarpMode::BeatLock, 0.0, 0, false);
        // Beat 0 duration = 0.45s => local BPM ~ 133.33
        assert!((warper.local_bpm_at_current_pos() - (60.0 / 0.45)).abs() < 0.01);

        // Bar-Lock uses constant bar average = 120.0 BPM across the whole bar, preserving internal swing!
        warper.set_warp_mode(WarpMode::BarLock);
        assert!((warper.local_bpm_at_current_pos() - 120.0).abs() < 0.01);

        // Render warped + formant-preserved output without NaNs
        warper.set_pitch(2, true);
        let mut out = vec![0.0_f32; 512 * 2];
        warper.render(128.0, &mut out);
        assert!(out.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn trigger_loop_starts_at_zero_with_no_startup_tick() {
        // Loud full-scale DC/sine waveform starting right at beat 0 (worst case for startup pop!)
        let mut samples = Vec::with_capacity(44100 * 4 * 2);
        for i in 0..44100 * 4 {
            let s = (2.0 * std::f32::consts::PI * 110.0 * i as f32 / 44100.0 + 1.2).sin() * 0.9;
            samples.push(s);
            samples.push(s);
        }
        let buf = Arc::new(StereoBuffer::new(samples, 44100));
        let grid = Arc::new(BeatGridData {
            beat_times: (0..16).map(|i| i as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4, 8, 12],
            avg_bpm: 120.0,
        });

        let mut warper = LoopWarper::new(44100);
        warper.trigger_loop(buf, grid, 4, 8, WarpMode::BeatLock, 0.0, 0, false);

        let mut out = vec![0.0_f32; 1024 * 2];
        warper.render(120.0, &mut out);

        // Frame 0 MUST start at exact 0.0 (no vertical step discontinuity / tick!)
        assert!(out[0].abs() < 1e-4, "Startup tick detected at frame 0: {}", out[0]);
        assert!(out[1].abs() < 1e-4, "Startup tick detected at frame 0 R: {}", out[1]);

        // Check max sample-to-sample jump across the first 512 frames is smooth
        let mut max_delta = 0.0_f32;
        for i in 1..512 {
            let dl = (out[i * 2] - out[(i - 1) * 2]).abs();
            max_delta = max_delta.max(dl);
        }
        assert!(max_delta < 0.08, "Abrupt discontinuity detected on start: max_delta={max_delta}");

        // Signal should still reach healthy amplitude right after the 5ms ramp
        let tail_peak = out[600..1024 * 2]
            .iter()
            .fold(0.0_f32, |acc, &v| acc.max(v.abs()));
        assert!(tail_peak > 0.2, "Signal should reach full level after ramp: peak={tail_peak}");
    }

    #[test]
    fn native_playback_bypasses_stretch_and_matches_original_speed_and_pitch() {
        let sr = 44100;
        let mut samples = Vec::with_capacity(sr * 4 * 2);
        for i in 0..sr * 4 {
            let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.7;
            samples.push(s);
            samples.push(s);
        }
        let buf = Arc::new(StereoBuffer::new(samples.clone(), sr as u32));
        // Source grid is 100 BPM (0.6s per beat), loop starts at beat 2 (1.2s)
        let grid = Arc::new(BeatGridData {
            beat_times: (0..8).map(|i| i as f64 * 0.6).collect(),
            downbeat_indices: vec![0, 4],
            avg_bpm: 100.0,
        });

        let mut warper = LoopWarper::new(sr as u32);
        warper.trigger_loop_native(buf, grid, 2, 6, 0.0);

        // Render with a drastically different master BPM (160 BPM) — native mode must ignore it!
        let mut out = vec![0.0_f32; 1024 * 2];
        warper.render(160.0, &mut out);

        // Position should advance by exactly 1024 / 44100 s from 1.2s (1.0x speed, zero stretch!)
        let expected_sec = 1.2 + (1024.0 / sr as f64);
        assert!(
            (warper.position_sec() - expected_sec).abs() < 1e-5,
            "Expected native position {expected_sec}, got {}",
            warper.position_sec()
        );

        // After the 5ms startup fade-in (~221 frames), output samples must match raw source 1:1
        let start_frame = (1.2 * sr as f64).round() as usize;
        for i in 400..1024 {
            let expected = samples[(start_frame + i) * 2];
            assert!(
                (out[i * 2] - expected).abs() < 1e-4,
                "Sample mismatch at frame {i}: got {}, expected {expected}",
                out[i * 2]
            );
        }
    }

    /// Estimate fundamental frequency (Hz) of a clean mono sine slice via interpolated zero crossings.
    fn estimate_sine_freq_hz(samples: &[f32], sample_rate: f64) -> f64 {
        let mut crossings = Vec::new();
        for i in 1..samples.len() {
            let prev = samples[i - 1];
            let curr = samples[i];
            if prev <= 0.0 && curr > 0.0 {
                let frac = (-prev) / (curr - prev);
                crossings.push((i - 1) as f64 + frac as f64);
            }
        }
        assert!(crossings.len() >= 10, "Not enough zero crossings: {}", crossings.len());
        let span = crossings.last().unwrap() - crossings.first().unwrap();
        let cycles = (crossings.len() - 1) as f64;
        (cycles / span) * sample_rate
    }

    #[test]
    fn stretched_44100_stem_on_48000_output_preserves_exact_pitch() {
        let src_sr = 44100_u32;
        let out_sr = 48000_u32;
        let target_hz = 440.0_f64;

        let mut samples = Vec::with_capacity(src_sr as usize * 4 * 2);
        for i in 0..(src_sr as usize * 4) {
            let s = (2.0 * std::f64::consts::PI * target_hz * i as f64 / src_sr as f64).sin() as f32
                * 0.8;
            samples.push(s);
            samples.push(s);
        }
        let buf = Arc::new(StereoBuffer::new(samples, src_sr));
        // Slight beat-to-beat jitter (~127.8 BPM) so `can_bypass` is false at 128.0 BPM master
        let grid = Arc::new(BeatGridData {
            beat_times: (0..9).map(|i| i as f64 * (60.0 / 127.8)).collect(),
            downbeat_indices: vec![0, 4, 8],
            avg_bpm: 128.0,
        });

        let mut warper = LoopWarper::new(out_sr);
        warper.trigger_loop(buf.clone(), grid.clone(), 0, 8, WarpMode::BeatLock, 0.0, 0, false);

        // Render 0.5 seconds in 512-frame callbacks so Signalsmith Stretch reaches steady state
        let mut block = vec![0.0_f32; 512 * 2];
        let mut mono = Vec::with_capacity(out_sr as usize / 2);
        for _ in 0..48 {
            warper.render(128.0, &mut block);
            for i in 0..512 {
                mono.push(block[i * 2]);
            }
        }

        // Measure steady-state second half (skipping initial startup ramp & stretcher settle)
        let steady = &mono[mono.len() / 2..];
        let measured_hz = estimate_sine_freq_hz(steady, out_sr as f64);
        assert!(
            (measured_hz - target_hz).abs() < 3.0,
            "44.1kHz stem on 48kHz output shifted pitch! Expected ~{target_hz} Hz, got {measured_hz:.2} Hz"
        );

        // Now verify explicit +2 semitone shift lands at 440 * 2^(2/12) ≈ 493.88 Hz
        warper.trigger_loop(buf, grid, 0, 8, WarpMode::BeatLock, 0.0, 2, false);
        mono.clear();
        for _ in 0..48 {
            warper.render(128.0, &mut block);
            for i in 0..512 {
                mono.push(block[i * 2]);
            }
        }
        let expected_shifted = target_hz * 2.0_f64.powf(2.0 / 12.0);
        let measured_shifted = estimate_sine_freq_hz(&mono[mono.len() / 2..], out_sr as f64);
        assert!(
            (measured_shifted - expected_shifted).abs() < 4.0,
            "44.1kHz stem with +2st on 48kHz output wrong pitch! Expected ~{expected_shifted:.2} Hz, got {measured_shifted:.2} Hz"
        );
    }

    #[test]
    fn closed_loop_dynamic_beatgrid_has_zero_cumulative_drift_across_wraps() {
        let sr = 44100_u32;
        // Wildly variable dynamic beatgrid: 100 BPM -> 132 BPM -> 108 BPM -> 124 BPM across 8 beats
        let beat_durs = [0.60, 0.56, 0.48, 0.4545, 0.555, 0.52, 0.49, 0.4839];
        let mut beat_times = vec![0.25];
        for &d in &beat_durs {
            beat_times.push(beat_times.last().unwrap() + d);
        }
        let total_sec = beat_times.last().unwrap() + 1.0;
        let total_frames = (total_sec * sr as f64).ceil() as usize;
        let buf = Arc::new(StereoBuffer::new(vec![0.2; total_frames * 2], sr));
        let grid = Arc::new(BeatGridData {
            beat_times,
            downbeat_indices: vec![0, 4, 8],
            avg_bpm: 116.0,
        });

        let mut warper = LoopWarper::new(sr);
        warper.trigger_loop(buf.clone(), grid.clone(), 0, 8, WarpMode::BeatLock, 0.0, 0, false);

        // Render 400 blocks (~4.6 seconds = ~10 beats at 128 BPM, wrapping past beat 8 cleanly)
        let master_bpm = 128.0;
        let mut out = vec![0.0_f32; 512 * 2];
        for _ in 0..400 {
            warper.render(master_bpm, &mut out);
            assert!(out.iter().all(|v| v.is_finite()));
        }

        // Verify the STFT input cursor stayed locked to exact `loop_beat_pos + output_latency + input_latency`
        let lat_beats = (master_bpm / 60.0) * (warper.stretch.output_latency() as f64 / sr as f64);
        let center_frame = warper.loop_beat_to_frame(warper.loop_beat_pos + lat_beats);
        let expected_in_frame =
            warper.advance_frame_in_ring(center_frame, warper.stretch.input_latency() as f64);
        let start_f = grid.beat_time(0) * sr as f64;
        let end_f = grid.beat_time(8) * sr as f64;
        let loop_len = end_f - start_f;
        let raw_diff = expected_in_frame - warper.read_pos_frames;
        let ring_err = ((raw_diff + 0.5 * loop_len).rem_euclid(loop_len)) - 0.5 * loop_len;
        assert!(
            ring_err.abs() < 2.0,
            "Closed-loop dynamic beatgrid drifted! ring_err={ring_err:.3} frames"
        );
    }

    #[test]
    fn octave_tempo_matching_handles_half_time_and_double_time() {
        assert_eq!(resolve_octave_tempo_scale(140.0, 70.0, 0.0), 0.5);
        assert_eq!(resolve_octave_tempo_scale(128.0, 85.0, 0.0), 0.5);
        assert_eq!(resolve_octave_tempo_scale(128.0, 120.0, 0.0), 1.0);
        assert_eq!(resolve_octave_tempo_scale(75.0, 150.0, 0.0), 2.0);
        assert_eq!(resolve_octave_tempo_scale(87.0, 174.0, 0.0), 2.0);
        // Hysteresis prevents chatter around the 1.48x boundary
        assert_eq!(resolve_octave_tempo_scale(142.0, 100.0, 0.5), 0.5);
        assert_eq!(resolve_octave_tempo_scale(136.0, 100.0, 0.5), 1.0);

        // Verify a 70 BPM 4-beat loop synced to 140 BPM advances at 0.5 loop beats per master beat
        let sr = 44100_u32;
        let step_70 = 60.0 / 70.0;
        let grid = Arc::new(BeatGridData {
            beat_times: (0..9).map(|i| i as f64 * step_70).collect(),
            downbeat_indices: vec![0, 4, 8],
            avg_bpm: 70.0,
        });
        let buf = Arc::new(StereoBuffer::new(vec![0.15; sr as usize * 8 * 2], sr));
        let mut warper = LoopWarper::new(sr);
        warper.trigger_loop(buf, grid, 0, 4, WarpMode::BeatLock, 0.0, 0, false);

        // Render exactly 1.0 second at 140 BPM master (= 2.333 master beats = 1.167 half-time loop beats!)
        let mut out = vec![0.0_f32; 441 * 2];
        for _ in 0..100 {
            warper.render(140.0, &mut out);
        }
        assert_eq!(warper.active_octave_scale(), 0.5);
        let expected_loop_beats = (140.0 * 0.5) / 60.0; // 1.1667 beats in 1.0s
        assert!(
            (warper.loop_beat_pos() - expected_loop_beats).abs() < 0.01,
            "Expected ~{expected_loop_beats:.4} loop beats in 1s at half-time, got {:.4}",
            warper.loop_beat_pos()
        );
    }

    #[test]
    fn live_phase_sync_slews_smoothly_onto_master_beat() {
        let sr = 44100_u32;
        let grid = Arc::new(BeatGridData {
            beat_times: (0..9).map(|i| i as f64 * 0.5).collect(), // 120 BPM
            downbeat_indices: vec![0, 4, 8],
            avg_bpm: 120.0,
        });
        let buf = Arc::new(StereoBuffer::new(vec![0.25; sr as usize * 5 * 2], sr));
        let mut warper = LoopWarper::new(sr);
        warper.trigger_loop(buf, grid, 0, 8, WarpMode::BeatLock, 0.0, 0, false);

        let mut out = vec![0.0_f32; 512 * 2];
        for _ in 0..10 {
            warper.render(120.0, &mut out);
        }
        // Shift phase by ~+0.35 beats to match a master clock at phase 0.75
        let master_beat = 10.75;
        warper.sync_phase_to_master_beat(master_beat, 120.0);
        let synced_phase = warper.loop_beat_pos().rem_euclid(1.0);
        assert!(
            (synced_phase - 0.75).abs() < 1e-6,
            "Expected beat phase 0.75 immediately after sync, got {synced_phase}"
        );

        // Render 40 callbacks (~460ms) and verify closed-loop servo pulls read cursor into lock
        for _ in 0..40 {
            warper.render(120.0, &mut out);
            assert!(out.iter().all(|v| v.is_finite()));
        }
        let target_frame = warper.loop_beat_to_frame(warper.loop_beat_pos());
        let start_f = 0.0;
        let end_f = 4.0 * sr as f64;
        let loop_len = end_f - start_f;
        let expected_cur = if warper.stretch_active {
            let lat_beats = (120.0 / 60.0) * (warper.stretch.output_latency() as f64 / sr as f64);
            let center_frame = warper.loop_beat_to_frame(warper.loop_beat_pos() + lat_beats);
            warper.advance_frame_in_ring(center_frame, warper.stretch.input_latency() as f64)
        } else {
            target_frame
        };
        let raw_diff = expected_cur - warper.read_pos_frames;
        let err = ((raw_diff + 0.5 * loop_len).rem_euclid(loop_len)) - 0.5 * loop_len;
        assert!(
            err.abs() < 3.0,
            "Live SYNC phase servo failed to converge: err={err:.3} frames"
        );
    }

    /// Build a synthetic beat-click track with short 4ms burst pulses centered on each beat.
    fn make_beat_pulse_buffer(bpm: f64, num_beats: usize, sr: u32) -> (Arc<StereoBuffer>, Arc<BeatGridData>) {
        let beat_sec = 60.0 / bpm;
        let total_sec = (num_beats as f64 + 2.0) * beat_sec;
        let total_frames = (total_sec * sr as f64).ceil() as usize;
        let mut samples = vec![0.0_f32; total_frames * 2];
        // Add low-level background bed so Signalsmith's silence gate stays open between kicks
        for f in 0..total_frames {
            let bed = (2.0 * std::f64::consts::PI * 120.0 * f as f64 / sr as f64).sin() as f32 * 0.02;
            samples[f * 2] = bed;
            samples[f * 2 + 1] = bed;
        }
        let pulse_half = (sr as f64 * 0.002).round() as isize;
        let mut beat_times = Vec::with_capacity(num_beats + 1);
        for b in 0..=num_beats {
            let t = b as f64 * beat_sec;
            beat_times.push(t);
            let center = (t * sr as f64).round() as isize;
            for d in -pulse_half..=pulse_half {
                let idx = center + d;
                if idx >= 0 && (idx as usize) < total_frames {
                    let u = d as f32 / (pulse_half.max(1) as f32);
                    let env = 0.5 * (1.0 + (std::f32::consts::PI * u).cos());
                    let burst = env * 0.9 * (2.0 * std::f32::consts::PI * 1000.0 * (d as f32) / sr as f32).cos();
                    samples[idx as usize * 2] += burst;
                    samples[idx as usize * 2 + 1] += burst;
                }
            }
        }
        let downbeats = (0..=num_beats).step_by(4).collect();
        (
            Arc::new(StereoBuffer::new(samples, sr)),
            Arc::new(BeatGridData {
                beat_times,
                downbeat_indices: downbeats,
                avg_bpm: bpm,
            }),
        )
    }

    fn find_peak_offset_ms(mono: &[f32], expected_frame: usize, window_frames: usize, sr: u32) -> f64 {
        let lo = expected_frame.saturating_sub(window_frames);
        let hi = (expected_frame + window_frames).min(mono.len());
        let mut best_idx = expected_frame;
        let mut best_val = -1.0_f32;
        for i in lo..hi {
            let v = mono[i].abs();
            if v > best_val {
                best_val = v;
                best_idx = i;
            }
        }
        assert!(best_val > 0.15, "Beat transient missing near frame {expected_frame} (peak={best_val:.3})");
        (best_idx as f64 - expected_frame as f64) * 1000.0 / sr as f64
    }

    #[test]
    fn stretched_125_bpm_drums_align_tightly_with_126_bpm_master_transients() {
        let out_sr = 48000_u32;
        let src_sr = 44100_u32;
        let master_bpm = 126.0_f64;

        let (buf_126, grid_126) = make_beat_pulse_buffer(126.0, 8, src_sr);
        let (buf_125, grid_125) = make_beat_pulse_buffer(125.0, 8, src_sr);

        // Voice A: 126 BPM Vocals (runs in zero-STFT bypass at 126 Master)
        let mut vox_126 = LoopWarper::new_for_stem(StemType::Vocals, out_sr);
        vox_126.trigger_loop(buf_126, grid_126, 0, 8, WarpMode::BeatLock, 0.0, 0, false);

        // Voice B: 125 BPM Drums (stretched +0.8% via preset_cheaper)
        let mut drm_125 = LoopWarper::new_for_stem(StemType::Drums, out_sr);
        drm_125.trigger_loop(buf_125.clone(), grid_125.clone(), 0, 8, WarpMode::BeatLock, 0.0, 0, false);

        // Voice C: 125 BPM Bass (stretched +0.8% via preset_default)
        let mut bas_125 = LoopWarper::new_for_stem(StemType::Bass, out_sr);
        bas_125.trigger_loop(buf_125, grid_125, 0, 8, WarpMode::BeatLock, 0.0, 0, false);

        // Render ~5.5 seconds (>11 master beats, wrapping across the 8-beat loop boundary)
        let block_frames = 512usize;
        let num_blocks = 520usize;
        let mut vox_mono = Vec::with_capacity(block_frames * num_blocks);
        let mut drm_mono = Vec::with_capacity(block_frames * num_blocks);
        let mut bas_mono = Vec::with_capacity(block_frames * num_blocks);
        let mut tmp = vec![0.0_f32; block_frames * 2];

        for _ in 0..num_blocks {
            vox_126.render(master_bpm, &mut tmp);
            for i in 0..block_frames {
                vox_mono.push(tmp[i * 2]);
            }
            drm_125.render(master_bpm, &mut tmp);
            for i in 0..block_frames {
                drm_mono.push(tmp[i * 2]);
            }
            bas_125.render(master_bpm, &mut tmp);
            for i in 0..block_frames {
                bas_mono.push(tmp[i * 2]);
            }
        }

        // Check beats 1..=10 against exact 126 BPM Master Clock timestamps (window ±100ms)
        let master_beat_frames = (60.0 / master_bpm) * out_sr as f64;
        let search_win = (out_sr as f64 * 0.10) as usize;
        for beat in 1..=10 {
            let expected = (beat as f64 * master_beat_frames).round() as usize;
            let vox_err_ms = find_peak_offset_ms(&vox_mono, expected, search_win, out_sr);
            let drm_err_ms = find_peak_offset_ms(&drm_mono, expected, search_win, out_sr);
            let bas_err_ms = find_peak_offset_ms(&bas_mono, expected, search_win, out_sr);

            assert!(
                vox_err_ms.abs() < 2.5,
                "Beat {beat}: 126 BPM bypassed voice misaligned by {vox_err_ms:+.2} ms"
            );
            assert!(
                drm_err_ms.abs() < 6.0,
                "Beat {beat}: 125 BPM stretched Drums misaligned by {drm_err_ms:+.2} ms (vs 126 BPM master)"
            );
            assert!(
                bas_err_ms.abs() < 6.0,
                "Beat {beat}: 125 BPM stretched Bass misaligned by {bas_err_ms:+.2} ms (vs 126 BPM master)"
            );
            assert!(
                (drm_err_ms - bas_err_ms).abs() < 6.0,
                "Beat {beat}: Drums ({drm_err_ms:+.2} ms) vs Bass ({bas_err_ms:+.2} ms) out of phase"
            );
        }
    }
}
