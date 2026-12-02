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
    /// Continuous start beat coordinate (`beat_at_time(free_start_sec)` for free bounds, else `start_beat`).
    free_start_beat: f64,
    /// Raw beatgrid span across `[free_start_sec, free_end_sec]` (or `end_beat - start_beat`).
    free_span_beats: f64,
    /// Effective musical loop/sample length in beats (snapped to clean beat divisions for free-bounds loops).
    loop_beats: f64,
    /// Optional musical intro length in loop beats before Beat 1 (`0.0` = no explicit intro).
    intro_beats: f64,
    /// Optional musical outro length in loop beats after loop end (`0.0` = no explicit outro).
    outro_beats: f64,
    /// True once a looping sample with an outro has been told to finish its current loop and play the outro.
    exiting_outro: bool,
    /// True once a one-shot or outro has played past its end timestamp.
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
    /// - Instrumental and Vocals use the full 4×-overlap `preset_default` for phase coherence.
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
            free_start_beat: 0.0,
            free_span_beats: 4.0,
            loop_beats: 4.0,
            intro_beats: 0.0,
            outro_beats: 0.0,
            exiting_outro: false,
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
        self.trigger_sample_with_wings(
            buffer,
            beatgrid,
            start_beat,
            end_beat,
            warp_mode,
            pickup_ms,
            0.0,
            0.0,
            semitones,
            preserve_formants,
            one_shot,
            warp_enabled,
            free_start_sec,
            free_end_sec,
        )
    }

    /// Configure this warper for a loop or one-shot sample with optional musical `intro_beats`
    /// (played once before Beat 1) and `outro_beats` (played seamlessly after loop end when stopped).
    #[allow(clippy::too_many_arguments)]
    pub fn trigger_sample_with_wings(
        &mut self,
        buffer: Arc<StereoBuffer>,
        beatgrid: Arc<BeatGridData>,
        start_beat: usize,
        end_beat: usize,
        warp_mode: WarpMode,
        pickup_ms: f64,
        intro_beats: f64,
        outro_beats: f64,
        semitones: i32,
        preserve_formants: bool,
        one_shot: bool,
        warp_enabled: bool,
        free_start_sec: Option<f64>,
        free_end_sec: Option<f64>,
    ) -> (Option<Arc<StereoBuffer>>, Option<Arc<BeatGridData>>) {
        let end_clamped = end_beat.max(start_beat + 1);
        let free_bounds = match (free_start_sec, free_end_sec) {
            (Some(s), Some(e)) if s.is_finite() && e.is_finite() && e > s + 0.01 => {
                let s_clamped = s.max(0.0);
                let e_clamped = e.max(s_clamped + 0.05);
                Some((s_clamped, e_clamped))
            }
            _ => None,
        };
        self.free_start_sec = free_bounds.map(|(s, _)| s);
        self.free_end_sec = free_bounds.map(|(_, e)| e);
        self.one_shot = one_shot;
        self.warp_enabled = warp_enabled;
        self.exiting_outro = false;
        self.finished = false;

        let (start_coord, end_coord) = if let Some((s, e)) = free_bounds {
            let raw_start = beatgrid.beat_at_time(s);
            let raw_end = beatgrid.beat_at_time(e);
            let raw_span = (raw_end - raw_start).max(0.05);
            let target_beats = if one_shot {
                raw_span
            } else {
                BeatGridData::snap_free_loop_beats(raw_span)
            };
            self.free_start_beat = raw_start;
            self.free_span_beats = raw_span;
            self.loop_beats = target_beats;
            self.loop_nominal_bpm = (60.0 * target_beats / (e - s)).clamp(40.0, 240.0);
            (raw_start, raw_end)
        } else {
            let int_span = (end_clamped.saturating_sub(start_beat)).max(1) as f64;
            self.free_start_beat = start_beat as f64;
            self.free_span_beats = int_span;
            self.loop_beats = int_span;
            self.loop_nominal_bpm = beatgrid.nominal_loop_bpm(start_beat, end_clamped);
            (start_beat as f64, end_clamped as f64)
        };

        // Clamp intro & outro beats to actual available audio inside [buf_start, buf_dur]
        let buf_start = buffer.start_sec();
        let buf_dur =
            buffer.end_frame().saturating_sub(1) as f64 / buffer.sample_rate.max(1) as f64;
        let max_intro = (start_coord - beatgrid.beat_at_time(buf_start)).max(0.0);
        let max_outro = (beatgrid.beat_at_time(buf_dur) - end_coord).max(0.0);
        self.intro_beats = if intro_beats.is_finite() && intro_beats > 1e-4 {
            intro_beats.clamp(0.0, 64.0).min(max_intro)
        } else {
            0.0
        };
        self.outro_beats = if outro_beats.is_finite() && outro_beats > 1e-4 {
            outro_beats.clamp(0.0, 64.0).min(max_outro)
        } else {
            0.0
        };

        let check_lo = (start_coord - self.intro_beats).floor().max(0.0) as usize;
        let check_hi = ((end_coord + self.outro_beats).ceil().max(0.0) as usize).max(check_lo + 1);
        self.is_variable_grid = self.warp_enabled
            && (beatgrid.is_variable_in_range(check_lo, check_hi)
                || (free_bounds.is_some() && (self.free_span_beats - self.loop_beats).abs() > 1e-4));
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
        let trigger_sec = self.loop_intro_start_sec();
        let src_sr = self
            .buffer
            .as_ref()
            .map(|b| b.sample_rate as f64)
            .unwrap_or(self.output_sample_rate);
        self.read_pos_frames = trigger_sec * src_sr;
        self.loop_beat_pos = if self.intro_beats > 1e-4 {
            -self.intro_beats
        } else if self.pickup_sec > 0.001 {
            let lead_step = self
                .beatgrid
                .as_ref()
                .map(|g| {
                    if self.has_free_bounds() {
                        g.beat_duration_at(self.free_start_beat)
                    } else if self.start_beat > 0 {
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
        self.trigger_loop_native_with_wings(
            buffer,
            beatgrid,
            start_beat,
            end_beat,
            pickup_ms,
            0.0,
            0.0,
            one_shot,
            free_start_sec,
            free_end_sec,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn trigger_loop_native_with_wings(
        &mut self,
        buffer: Arc<StereoBuffer>,
        beatgrid: Arc<BeatGridData>,
        start_beat: usize,
        end_beat: usize,
        pickup_ms: f64,
        intro_beats: f64,
        outro_beats: f64,
        one_shot: bool,
        free_start_sec: Option<f64>,
        free_end_sec: Option<f64>,
    ) -> (Option<Arc<StereoBuffer>>, Option<Arc<BeatGridData>>) {
        let end_clamped = end_beat.max(start_beat + 1);
        let free_bounds = match (free_start_sec, free_end_sec) {
            (Some(s), Some(e)) if s.is_finite() && e.is_finite() && e > s + 0.01 => {
                let s_clamped = s.max(0.0);
                let e_clamped = e.max(s_clamped + 0.05);
                Some((s_clamped, e_clamped))
            }
            _ => None,
        };
        self.free_start_sec = free_bounds.map(|(s, _)| s);
        self.free_end_sec = free_bounds.map(|(_, e)| e);
        self.one_shot = one_shot;
        self.warp_enabled = false;
        self.exiting_outro = false;
        self.finished = false;
        self.is_variable_grid = false;
        let (start_coord, end_coord) = if let Some((s, e)) = free_bounds {
            let raw_start = beatgrid.beat_at_time(s);
            let raw_end = beatgrid.beat_at_time(e);
            let raw_span = (raw_end - raw_start).max(0.05);
            let target_beats = if one_shot {
                raw_span
            } else {
                BeatGridData::snap_free_loop_beats(raw_span)
            };
            self.free_start_beat = raw_start;
            self.free_span_beats = raw_span;
            self.loop_beats = target_beats;
            self.loop_nominal_bpm = (60.0 * target_beats / (e - s)).clamp(40.0, 240.0);
            (raw_start, raw_end)
        } else {
            let int_span = (end_clamped.saturating_sub(start_beat)).max(1) as f64;
            self.free_start_beat = start_beat as f64;
            self.free_span_beats = int_span;
            self.loop_beats = int_span;
            self.loop_nominal_bpm = beatgrid.nominal_loop_bpm(start_beat, end_clamped);
            (start_beat as f64, end_clamped as f64)
        };

        let buf_start = buffer.start_sec();
        let buf_dur =
            buffer.end_frame().saturating_sub(1) as f64 / buffer.sample_rate.max(1) as f64;
        let max_intro = (start_coord - beatgrid.beat_at_time(buf_start)).max(0.0);
        let max_outro = (beatgrid.beat_at_time(buf_dur) - end_coord).max(0.0);
        self.intro_beats = if intro_beats.is_finite() && intro_beats > 1e-4 {
            intro_beats.clamp(0.0, 64.0).min(max_intro)
        } else {
            0.0
        };
        self.outro_beats = if outro_beats.is_finite() && outro_beats > 1e-4 {
            outro_beats.clamp(0.0, 64.0).min(max_outro)
        } else {
            0.0
        };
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

        let trigger_sec = self.loop_intro_start_sec();
        let src_sr = self
            .buffer
            .as_ref()
            .map(|b| b.sample_rate as f64)
            .unwrap_or(self.output_sample_rate);
        self.read_pos_frames = trigger_sec * src_sr;
        self.loop_beat_pos = if self.intro_beats > 1e-4 {
            -self.intro_beats
        } else if self.pickup_sec > 0.001 {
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

    #[inline]
    fn has_free_bounds(&self) -> bool {
        self.free_start_sec.is_some() && self.free_end_sec.is_some()
    }

    #[inline]
    fn is_linear_exit(&self) -> bool {
        self.one_shot || self.exiting_outro
    }

    #[inline]
    fn start_beat_coord(&self) -> f64 {
        if self.has_free_bounds() {
            self.free_start_beat
        } else {
            self.start_beat as f64
        }
    }

    #[inline]
    fn end_beat_coord(&self) -> f64 {
        if self.has_free_bounds() {
            self.free_start_beat + self.free_span_beats
        } else {
            self.end_beat as f64
        }
    }

    #[inline]
    pub fn intro_beats(&self) -> f64 {
        self.intro_beats
    }

    #[inline]
    pub fn outro_beats(&self) -> f64 {
        self.outro_beats
    }

    #[inline]
    pub fn is_exiting_outro(&self) -> bool {
        self.exiting_outro
    }

    /// Arm seamless exit at the end of the current loop iteration (and any configured `outro_beats`),
    /// so the sample plays cleanly till the end before stopping.
    /// Returns `true` if armed (or already finishing linearly); `false` if no buffer or already finished.
    pub fn arm_finish_at_end(&mut self) -> bool {
        if self.buffer.is_none() || self.finished {
            return false;
        }
        if self.one_shot {
            return true;
        }
        if self.exiting_outro {
            return true;
        }
        self.exiting_outro = true;
        if self.stretch_active && self.warp_enabled && self.loop_beat_pos >= 0.0 {
            let loop_beats = self.loop_len_beats();
            let cur_frame = self.loop_beat_to_frame(self.loop_beat_pos);
            if self.loop_beat_pos > loop_beats * 0.25 && self.read_pos_frames + 64.0 < cur_frame {
                self.read_pos_frames = cur_frame;
                self.stretch_active = false;
            }
        }
        true
    }

    /// Returns `true` if an armed finish-at-end exit can still be cancelled cleanly without jumping
    /// (i.e. playback has not yet crossed past the end of the loop body into an outro).
    #[inline]
    pub fn can_cancel_finish_at_end(&self) -> bool {
        self.exiting_outro
            && !self.one_shot
            && !self.finished
            && self.buffer.is_some()
            && self.loop_beat_pos < self.loop_len_beats()
    }

    /// Cancel an armed finish-at-end exit if playback is still inside the loop body, resuming seamless
    /// looping. Returns `true` if cancelled.
    pub fn cancel_finish_at_end(&mut self) -> bool {
        if !self.can_cancel_finish_at_end() {
            return false;
        }
        self.exiting_outro = false;
        if let Some(buf) = &self.buffer {
            let src_sr = buf.sample_rate.max(1) as f64;
            let min_frame = buf.start_frame_offset as f64;
            let max_frame = buf.end_frame().saturating_sub(1) as f64;
            let start_f = (self.loop_start_sec() * src_sr)
                .clamp(min_frame, (max_frame - 1.0).max(min_frame));
            let end_f = (self.loop_end_sec() * src_sr)
                .clamp((start_f + 64.0).min(max_frame), max_frame);
            let loop_len = (end_f - start_f).max(64.0);
            let xfade_frames = (0.006 * src_sr).min(loop_len * 0.15).max(8.0);
            if self.read_pos_frames >= end_f - xfade_frames {
                if self.warp_enabled {
                    self.read_pos_frames = self.loop_beat_to_frame(self.loop_beat_pos);
                    self.stretch_active = false;
                } else {
                    self.read_pos_frames =
                        start_f + (self.read_pos_frames - start_f).rem_euclid(loop_len);
                }
            }
        }
        true
    }

    /// Arm seamless exit into the sample's outro after the current loop iteration completes.
    /// Returns `true` if the sample has an outro and will finish into it; `false` if caller should
    /// perform a normal stop (no outro, already finished, or still playing the intro).
    pub fn arm_outro_exit(&mut self) -> bool {
        if self.outro_beats <= 1e-4 || self.loop_beat_pos < 0.0 {
            return false;
        }
        self.arm_finish_at_end()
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
        let loop_beats = self.loop_len_beats();
        self.loop_beat_pos = if loop_beat < 0.0 {
            loop_beat
        } else if self.one_shot {
            loop_beat.clamp(0.0, loop_beats + self.outro_beats)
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
        let loop_beats = self.loop_len_beats();
        let bar_span = 4.0_f64.min(loop_beats);
        let phase = (master_beat_pos * scale).rem_euclid(bar_span);
        self.set_initial_loop_beat(phase, master_bpm);
    }

    /// Align an immediate / unquantized launch of a warped loop that has an explicit musical intro
    /// so Beat 1 of the loop lands dead-on a Master Clock bar (or beat) entry point:
    /// - Prefer the furthest bar boundary within `[master_beat_pos, master_beat_pos + intro_master]`
    ///   so as much of the intro plays immediately while landing Beat 1 on the bar downbeat.
    /// - Otherwise fall back to the furthest beat boundary within that window.
    /// - If the intro is shorter than the remaining fraction of the current beat, fall back to
    ///   `align_start_to_master_beat` so the loop stays beat-locked immediately.
    pub fn align_intro_start_to_master_beat(&mut self, master_beat_pos: f64, master_bpm: f64) {
        if !self.warp_enabled || self.one_shot || self.buffer.is_none() {
            return;
        }
        let scale = self.resolve_octave_scale(master_bpm).max(0.25);
        let intro_master = self.intro_beats / scale;
        if intro_master <= 1e-4 {
            self.clear_pickup_offset();
            self.align_start_to_master_beat(master_beat_pos, master_bpm);
            return;
        }
        let loop_master = self.loop_len_beats() / scale;
        let bar_span = 4.0_f64.min(loop_master);
        let beat_span = 1.0_f64.min(loop_master);

        let target_bar = ((master_beat_pos + intro_master + 1e-6) / bar_span).floor() * bar_span;
        if target_bar >= master_beat_pos - 1e-6 {
            let rem_master = (target_bar - master_beat_pos).clamp(0.0, intro_master);
            self.set_initial_loop_beat(-(rem_master * scale), master_bpm);
            return;
        }

        let target_beat =
            ((master_beat_pos + intro_master + 1e-6) / beat_span).floor() * beat_span;
        if target_beat >= master_beat_pos - 1e-6 {
            let rem_master = (target_beat - master_beat_pos).clamp(0.0, intro_master);
            self.set_initial_loop_beat(-(rem_master * scale), master_bpm);
            return;
        }

        self.clear_pickup_offset();
        self.align_start_to_master_beat(master_beat_pos, master_bpm);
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
        self.loop_beats.max(0.05)
    }

    /// Returns `true` if this running warped loop's current beat phase is aligned with `master_beat`
    /// (including during a beat-aligned intro/pickup lead-in).
    pub fn is_aligned_to_master_beat(&self, master_beat: f64, master_bpm: f64) -> bool {
        if !self.warp_enabled
            || self.one_shot
            || (self.exiting_outro
                && (self.outro_beats > 1e-4 || self.loop_beat_pos >= self.loop_len_beats()))
            || self.buffer.is_none()
        {
            return false;
        }
        let scale = resolve_octave_tempo_scale(master_bpm, self.loop_nominal_bpm, self.octave_scale);
        let period = 1.0_f64.min(self.loop_len_beats());
        let expected_phase = (master_beat * scale).rem_euclid(period);
        let actual_phase = self.loop_beat_pos.rem_euclid(period);
        let err = ((expected_phase - actual_phase + 0.5 * period).rem_euclid(period) - 0.5 * period)
            .abs();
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
        if !self.warp_enabled
            || self.native_playback
            || self.buffer.is_none()
            || self.loop_beat_pos < 0.0
        {
            return;
        }
        let scale = self.resolve_octave_scale(master_bpm);
        let loop_beats = self.loop_len_beats();
        let period = 1.0_f64.min(loop_beats);
        let target_phase = (master_beat_pos * scale).rem_euclid(period);
        let current_phase = self.loop_beat_pos.rem_euclid(period);
        let delta =
            (target_phase - current_phase + 0.5 * period).rem_euclid(period) - 0.5 * period;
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

    /// Synchronize this warper's phase (`loop_beat_pos` and `read_pos_frames`) to another
    /// currently running warper of the same slot so a newly enabled stem enters in lockstep.
    pub fn sync_phase_from(&mut self, other: &LoopWarper) {
        self.loop_beat_pos = other.loop_beat_pos;
        self.octave_scale = other.octave_scale;
        self.exiting_outro = other.exiting_outro;
        self.stretch_active = false;
        self.has_rendered = false;
        self.fade_in_pos = 0;
        if self.buffer.is_some() {
            if other.native_playback || !self.warp_enabled {
                self.read_pos_frames = other.read_pos_frames;
            } else {
                self.read_pos_frames = self.loop_beat_to_frame(self.loop_beat_pos);
            }
        }
    }

    /// Map a source frame position back to loop-relative beat position (`-intro_beats..loop_beats + outro_beats`).
    fn frame_to_loop_beat(&self, frame: f64) -> f64 {
        let Some(buf) = &self.buffer else {
            return 0.0;
        };
        let src_sr = buf.sample_rate.max(1) as f64;
        let sec = (frame / src_sr).max(0.0);
        let start_sec = self.loop_start_sec();
        let end_sec = self.loop_end_sec();
        let loop_beats = self.loop_len_beats();
        if sec < start_sec {
            if let Some(grid) = &self.beatgrid {
                return (grid.beat_at_time(sec) - self.start_beat_coord()).min(0.0);
            }
            return -((start_sec - sec) / 0.5);
        }
        if sec > end_sec && self.outro_beats > 1e-4 {
            if let Some(grid) = &self.beatgrid {
                let extra = (grid.beat_at_time(sec) - self.end_beat_coord())
                    .clamp(0.0, self.outro_beats);
                return loop_beats + extra;
            }
            return loop_beats + ((sec - end_sec) / 0.5).clamp(0.0, self.outro_beats);
        }
        if let Some(grid) = &self.beatgrid {
            if self.has_free_bounds() {
                let raw_b = grid.beat_at_time(sec);
                let rel_raw = (raw_b - self.free_start_beat).clamp(0.0, self.free_span_beats);
                return (rel_raw * (loop_beats / self.free_span_beats.max(0.05)))
                    .clamp(0.0, loop_beats);
            }
            let raw_b = grid.beat_at_time(sec);
            return (raw_b - self.start_beat as f64).clamp(0.0, loop_beats);
        }
        let span = (end_sec - start_sec).max(0.05);
        (((sec - start_sec) / span) * loop_beats).clamp(0.0, loop_beats)
    }

    /// Toggle tempo warping live on an active voice without stopping playback.
    pub fn set_warp_enabled(&mut self, warp_enabled: bool) {
        if self.warp_enabled == warp_enabled {
            return;
        }
        let was_warped = self.warp_enabled;
        self.warp_enabled = warp_enabled;
        self.is_variable_grid = warp_enabled
            && self
                .beatgrid
                .as_ref()
                .map(|g| {
                    if self.has_free_bounds() {
                        let b_lo = self.free_start_beat.floor().max(0.0) as usize;
                        let b_hi = ((self.free_start_beat + self.free_span_beats).ceil().max(0.0)
                            as usize)
                            .max(b_lo + 1);
                        g.is_variable_in_range(b_lo, b_hi)
                            || (self.free_span_beats - self.loop_beats).abs() > 1e-4
                    } else {
                        g.is_variable_in_range(self.start_beat, self.end_beat)
                    }
                })
                .unwrap_or(false);
        self.native_playback = !self.warp_enabled && self.semitones == 0;
        self.stretch_active = false;
        self.has_rendered = false;
        if self.buffer.is_some() {
            if self.warp_enabled && !was_warped {
                // Reconstruct current musical beat position from the actual unwarped read cursor
                self.loop_beat_pos = self.frame_to_loop_beat(self.read_pos_frames);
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
        self.exiting_outro = false;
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

    /// Loop or one-shot progress in `0.0..1.0` for live UI progress rings & card playheads.
    pub fn progress(&self) -> f32 {
        let has_wings = self.intro_beats > 1e-4 || self.outro_beats > 1e-4;
        if !self.warp_enabled {
            let Some(buf) = &self.buffer else {
                return 0.0;
            };
            let src_sr = buf.sample_rate.max(1) as f64;
            let start_f = if has_wings {
                self.loop_intro_start_sec() * src_sr
            } else {
                self.loop_start_sec() * src_sr
            };
            let end_f = if has_wings {
                self.loop_outro_end_sec() * src_sr
            } else {
                self.loop_end_sec() * src_sr
            };
            let len = (end_f - start_f).max(1.0);
            return ((self.read_pos_frames - start_f) / len).clamp(0.0, 1.0) as f32;
        }
        let len_beats = self.loop_len_beats();
        if has_wings {
            let total = (self.intro_beats + len_beats + self.outro_beats).max(0.05);
            return ((self.loop_beat_pos + self.intro_beats) / total).clamp(0.0, 1.0) as f32;
        }
        (self.loop_beat_pos.max(0.0) / len_beats).clamp(0.0, 1.0) as f32
    }

    /// Exact number of output frames until the current loop iteration finishes (`end_beat`),
    /// accounting for half/double-time octave scaling and any pending sub-block `start_delay_frames`.
    pub fn frames_until_loop_end(&self, master_bpm: f64) -> Option<usize> {
        self.buffer.as_ref()?;
        let loop_beats = self.loop_len_beats();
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
        if self.native_playback || !self.warp_enabled {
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
        let loop_len = self.loop_len_beats();
        if loop_beat < 0.0 {
            let src_beat = self.start_beat_coord() + loop_beat;
            let dt = grid.beat_duration_at(src_beat);
            return (60.0 / dt.max(0.05)).clamp(40.0, 240.0);
        }
        if self.is_linear_exit() && loop_beat >= loop_len {
            let outro_rel = (loop_beat - loop_len).min(self.outro_beats);
            let src_beat = self.end_beat_coord() + outro_rel;
            let dt = grid.beat_duration_at(src_beat);
            return (60.0 / dt.max(0.05)).clamp(40.0, 240.0);
        }
        if self.has_free_bounds() {
            let scale = self.free_span_beats / loop_len;
            let pos = if self.is_linear_exit() {
                loop_beat.clamp(0.0, loop_len)
            } else {
                loop_beat.rem_euclid(loop_len)
            };
            let src_beat = self.free_start_beat + pos * scale;
            let dt = grid.beat_duration_at(src_beat);
            return (60.0 / (dt * scale).max(0.05)).clamp(40.0, 240.0);
        }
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
        let loop_len = self.loop_len_beats();
        let linear_exit = self.is_linear_exit();

        if loop_beat < 0.0 {
            return grid.time_at_beat(self.start_beat_coord() + loop_beat).max(0.0);
        }
        if linear_exit && loop_beat >= loop_len {
            if self.outro_beats > 1e-4 {
                let outro_rel = (loop_beat - loop_len).min(self.outro_beats);
                return grid.time_at_beat(self.end_beat_coord() + outro_rel);
            }
            return self.loop_end_sec();
        }
        if self.has_free_bounds() {
            let pos = if linear_exit {
                loop_beat.min(loop_len)
            } else {
                loop_beat.rem_euclid(loop_len)
            };
            let src_beat = self.free_start_beat + pos * (self.free_span_beats / loop_len);
            return grid.time_at_beat(src_beat);
        }
        grid.time_at_loop_beat(self.start_beat, self.end_beat, loop_beat, self.warp_mode)
    }

    fn loop_beat_to_frame(&self, loop_beat: f64) -> f64 {
        let Some(buf) = &self.buffer else {
            return 0.0;
        };
        let src_sr = buf.sample_rate.max(1) as f64;
        if buf.num_frames() <= 2 {
            return buf.start_frame_offset as f64;
        }
        let min_frame = buf.start_frame_offset as f64;
        let max_frame = buf.end_frame().saturating_sub(1) as f64;
        let f = self.loop_beat_to_sec(loop_beat) * src_sr;
        if loop_beat < 0.0 {
            f.clamp(min_frame, max_frame)
        } else {
            let start_f = (self.loop_start_sec() * src_sr)
                .clamp(min_frame, (max_frame - 1.0).max(min_frame));
            let play_end_sec = if self.is_linear_exit() {
                self.loop_outro_end_sec()
            } else {
                self.loop_end_sec()
            };
            let end_f = (play_end_sec * src_sr)
                .clamp((start_f + 64.0).min(max_frame), max_frame);
            f.clamp(start_f, end_f)
        }
    }

    /// Compute exact unwrapped source frame span between two loop-relative beat coordinates
    /// (`from_beat <= to_beat`), accurately handling beat boundaries, intro/outro transitions, and loop wraps.
    fn beatgrid_span_src_frames(&self, from_beat: f64, to_beat: f64, fallback: f64) -> f64 {
        let Some(buf) = &self.buffer else {
            return fallback.max(1.0);
        };
        let src_sr = buf.sample_rate.max(1) as f64;
        if buf.num_frames() <= 2 {
            return fallback.max(1.0);
        }
        let min_frame = buf.start_frame_offset as f64;
        let max_frame = buf.end_frame().saturating_sub(1) as f64;
        let start_f = (self.loop_start_sec() * src_sr)
            .clamp(min_frame, (max_frame - 1.0).max(min_frame));
        let end_f = (self.loop_end_sec() * src_sr)
            .clamp((start_f + 64.0).min(max_frame), max_frame);
        let loop_len_f = (end_f - start_f).max(64.0);
        let loop_beats = self.loop_len_beats();

        if self.is_linear_exit() {
            let total_end = loop_beats + self.outro_beats;
            if to_beat > total_end {
                return fallback.max(1.0);
            }
            let f0 = self.loop_beat_to_frame(from_beat);
            let f1 = self.loop_beat_to_frame(to_beat);
            let span = f1 - f0;
            return if span.is_finite() && span >= 0.0 {
                span
            } else {
                fallback.max(1.0)
            };
        }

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
    /// wrapping cleanly around the loop ring `[start_f, end_f)` (or clamping to `outro_end_f` on linear exit).
    fn advance_frame_in_ring(&self, frame: f64, delta_src_frames: f64) -> f64 {
        let Some(buf) = &self.buffer else {
            return (frame + delta_src_frames).max(0.0);
        };
        let src_sr = buf.sample_rate.max(1) as f64;
        if buf.num_frames() <= 2 {
            return buf.start_frame_offset as f64;
        }
        let min_frame = buf.start_frame_offset as f64;
        let max_frame = buf.end_frame().saturating_sub(1) as f64;
        let start_f = (self.loop_start_sec() * src_sr)
            .clamp(min_frame, (max_frame - 1.0).max(min_frame));
        let end_f = (self.loop_end_sec() * src_sr)
            .clamp((start_f + 64.0).min(max_frame), max_frame);
        let loop_len_f = (end_f - start_f).max(64.0);

        let moved = frame + delta_src_frames;
        if self.is_linear_exit() {
            let outro_end_f = (self.loop_outro_end_sec() * src_sr).clamp(end_f, max_frame);
            return moved.clamp(min_frame, outro_end_f);
        }
        if moved < start_f {
            moved.max(min_frame)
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
        if buf.num_frames() <= 2 {
            return 0.0;
        }
        let min_frame = buf.start_frame_offset as f64;
        let max_frame = buf.end_frame().saturating_sub(1) as f64;
        let start_f = (self.loop_start_sec() * src_sr)
            .clamp(min_frame, (max_frame - 1.0).max(min_frame));
        let end_f = (self.loop_end_sec() * src_sr)
            .clamp((start_f + 64.0).min(max_frame), max_frame);
        let loop_len_f = (end_f - start_f).max(64.0);

        if self.is_linear_exit() {
            let total_end = self.loop_len_beats() + self.outro_beats;
            if target_beat > total_end {
                return 0.0;
            }
            let outro_end_f = (self.loop_outro_end_sec() * src_sr).clamp(end_f, max_frame);
            let linear_target = (target_center_frame + extra_src_offset).clamp(min_frame, outro_end_f);
            return linear_target - (cur_pos + ideal_span);
        }

        if cur_pos < start_f {
            // Pre-loop pickup region: unwrap target linearly relative to start_f
            let loop_beats = self.loop_len_beats();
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
            self.loop_beat_pos = self.frame_to_loop_beat(self.read_pos_frames);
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
        let loop_beats = self.loop_len_beats();
        let linear_exit = self.is_linear_exit();
        let exit_end_beats = loop_beats + self.outro_beats;
        self.loop_beat_pos = next_heard_beat;
        if linear_exit {
            if self.loop_beat_pos >= exit_end_beats {
                self.loop_beat_pos = exit_end_beats;
                self.finished = true;
            }
        } else if self.loop_beat_pos >= loop_beats {
            self.loop_beat_pos = self.loop_beat_pos.rem_euclid(loop_beats);
        }
    }

    /// Direct zero-STFT playback chunk into `self.out_scratch`.
    fn render_direct_into_out(&mut self, out_frames: usize, step: f64) {
        let start_sec = self.loop_start_sec();
        let linear_exit = self.is_linear_exit();
        let end_sec = if linear_exit {
            self.loop_outro_end_sec()
        } else {
            self.loop_end_sec()
        };
        let finished = render_direct_chunk_raw(
            self.buffer.as_deref(),
            start_sec,
            end_sec,
            linear_exit,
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
        let linear_exit = self.is_linear_exit();
        let end_sec = if linear_exit {
            self.loop_outro_end_sec()
        } else {
            self.loop_end_sec()
        };
        render_direct_chunk_raw(
            self.buffer.as_deref(),
            start_sec,
            end_sec,
            linear_exit,
            &mut self.read_pos_frames,
            out_frames,
            step,
            &mut self.xfade_scratch,
        );
    }

    /// Render `out_frames` at original tempo & pitch directly from the stereo buffer with
    /// linear sample-rate conversion, 6ms equal-power loop wrap crossfade (or one-shot/outro fade-out), and 5ms startup ramp.
    fn render_native(&mut self, out_frames: usize, out_interleaved: &mut [f32]) {
        let Some(buf) = &self.buffer else {
            out_interleaved[..out_frames * 2].fill(0.0);
            return;
        };

        let src_sr = buf.sample_rate.max(1) as f64;
        if buf.num_frames() <= 2 {
            out_interleaved[..out_frames * 2].fill(0.0);
            return;
        }
        let min_frame = buf.start_frame_offset as f64;
        let max_frame = buf.end_frame().saturating_sub(1) as f64;

        let linear_exit = self.is_linear_exit();
        let start_f = (self.loop_start_sec() * src_sr)
            .clamp(min_frame, (max_frame - 1.0).max(min_frame));
        let play_end_sec = if linear_exit {
            self.loop_outro_end_sec()
        } else {
            self.loop_end_sec()
        };
        let end_f = (play_end_sec * src_sr)
            .clamp((start_f + 64.0).min(max_frame), max_frame);
        let loop_len = (end_f - start_f).max(64.0);
        let xfade_frames = (0.006 * src_sr).min(loop_len * 0.15).max(8.0);
        let step = src_sr / self.output_sample_rate;
        let fade_total = self.fade_in_frames.max(1) as f32;

        for i in 0..out_frames {
            if linear_exit && self.read_pos_frames >= end_f {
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
                if linear_exit {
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
                if linear_exit {
                    self.read_pos_frames = end_f;
                    self.finished = true;
                } else {
                    self.read_pos_frames = start_f + ((self.read_pos_frames - end_f) % loop_len);
                }
            }
        }

        self.loop_beat_pos = self.frame_to_loop_beat(self.read_pos_frames);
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

    fn loop_intro_start_sec(&self) -> f64 {
        let min_sec = self
            .buffer
            .as_ref()
            .map(|b| b.start_sec())
            .unwrap_or(0.0);
        if self.intro_beats > 1e-4 {
            if let Some(grid) = &self.beatgrid {
                return grid
                    .time_at_beat(self.start_beat_coord() - self.intro_beats)
                    .max(min_sec);
            }
            return (self.loop_start_sec() - self.intro_beats * 0.5).max(min_sec);
        }
        (self.loop_start_sec() - self.pickup_sec).max(min_sec)
    }

    fn loop_outro_end_sec(&self) -> f64 {
        let base_end = self.loop_end_sec();
        if self.outro_beats <= 1e-4 {
            return base_end;
        }
        let raw_end = if let Some(grid) = &self.beatgrid {
            grid.time_at_beat(self.end_beat_coord() + self.outro_beats)
        } else {
            base_end + self.outro_beats * 0.5
        };
        if let Some(buf) = &self.buffer {
            let buf_dur =
                buf.end_frame().saturating_sub(1) as f64 / buf.sample_rate.max(1) as f64;
            raw_end.clamp(base_end, buf_dur.max(base_end))
        } else {
            raw_end.max(base_end)
        }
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
        if buf.num_frames() <= 2 {
            self.in_scratch[..len * 2].fill(0.0);
            return;
        }
        let min_frame = buf.start_frame_offset as f64;
        let max_frame = buf.end_frame().saturating_sub(1) as f64;
        let start_f = (self.loop_start_sec() * src_sr)
            .clamp(min_frame, (max_frame - 1.0).max(min_frame));
        let end_f = (self.loop_end_sec() * src_sr)
            .clamp((start_f + 64.0).min(max_frame), max_frame);
        let loop_len = (end_f - start_f).max(64.0);
        let denom = (len.max(1)) as f32;

        for i in 0..len {
            let offset_back = (len - i) as f64 * step;
            let mut pos = trigger_frame - offset_back;
            if pos < min_frame {
                // Wrap into the loop's tail (which naturally precedes Beat 1 on every loop wrap)
                let rem = (min_frame - pos) % loop_len;
                pos = (end_f - rem).clamp(start_f, max_frame);
            } else {
                pos = pos.clamp(min_frame, max_frame);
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
        if buf.num_frames() <= 2 {
            self.in_scratch[dst_frame_offset * 2..(dst_frame_offset + in_frames) * 2].fill(0.0);
            return;
        }
        let min_frame = buf.start_frame_offset as f64;
        let max_frame = buf.end_frame().saturating_sub(1) as f64;

        let linear_exit = self.is_linear_exit();
        let start_f = (self.loop_start_sec() * src_sr)
            .clamp(min_frame, (max_frame - 1.0).max(min_frame));
        let play_end_sec = if linear_exit {
            self.loop_outro_end_sec()
        } else {
            self.loop_end_sec()
        };
        let end_f = (play_end_sec * src_sr)
            .clamp((start_f + 64.0).min(max_frame), max_frame);
        let loop_len = (end_f - start_f).max(64.0);
        let xfade_frames = (0.006 * src_sr).min(loop_len * 0.15).max(8.0); // 6ms equal-power wrap crossfade

        for i in 0..in_frames {
            let dst = dst_frame_offset + i;
            if linear_exit && self.read_pos_frames >= end_f {
                self.in_scratch[dst * 2] = 0.0;
                self.in_scratch[dst * 2 + 1] = 0.0;
                if mark_finished && !self.warp_enabled {
                    self.finished = true;
                }
                continue;
            }
            let pos = self.read_pos_frames;
            let (mut l, mut r) = buf.sample_cubic(pos);

            // Equal-power 6ms wrap crossfade near loop end (or fade-out for one-shot / outro)
            if pos >= end_f - xfade_frames && pos < end_f {
                let u = ((pos - (end_f - xfade_frames)) / xfade_frames).clamp(0.0, 1.0) as f32;
                let fade_out = (u * FRAC_PI_2).cos();
                if linear_exit {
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
                if linear_exit {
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
    if buf.num_frames() <= 2 {
        dst[..out_frames * 2].fill(0.0);
        return false;
    }
    let min_frame = buf.start_frame_offset as f64;
    let max_frame = buf.end_frame().saturating_sub(1) as f64;

    let start_f = (loop_start_sec * src_sr).clamp(min_frame, (max_frame - 1.0).max(min_frame));
    let end_f = (loop_end_sec * src_sr).clamp((start_f + 64.0).min(max_frame), max_frame);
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

/// Offline high-quality time-stretching and/or pitch-shifting for interleaved stereo `f32` audio
/// using `Signalsmith Stretch`, with exact input/output latency compensation so transients stay
/// sample-aligned at frame 0.
///
/// - When `semitones == 0` and `target_frames == input.len() / 2`, returns an exact copy with 0 DSP overhead.
/// - Drums use `preset_cheaper` (tighter transients); Instrumental & Vocals use `preset_default`.
/// - Vocals enable formant preservation automatically when pitch-shifted.
pub fn offline_stretch_and_pitch_stereo(
    input: &[f32],
    sample_rate: u32,
    target_frames: usize,
    semitones: i32,
    stem: StemType,
) -> Vec<f32> {
    let in_frames = input.len() / 2;
    if target_frames == 0 || in_frames == 0 {
        return vec![0.0; target_frames * 2];
    }
    let clamped_st = semitones.clamp(-24, 24);
    if clamped_st == 0 && target_frames == in_frames {
        return input[..in_frames * 2].to_vec();
    }

    let sr = sample_rate.max(8000);
    let mut stretch = if matches!(stem, StemType::Drums) {
        Stretch::preset_cheaper(2, sr)
    } else {
        Stretch::preset_default(2, sr)
    };

    let tonality_limit = if clamped_st != 0 {
        Some((8000.0 / sr as f32).clamp(0.05, 0.45))
    } else {
        None
    };
    stretch.set_transpose_factor_semitones(clamped_st as f32, tonality_limit);
    if stem.preserve_formants() && clamped_st != 0 {
        stretch.set_formant_factor_semitones(0.0, true);
    } else {
        stretch.set_formant_factor(1.0, false);
    }

    let in_lat = stretch.input_latency();
    let out_lat = stretch.output_latency();
    let rate = in_frames as f64 / target_frames as f64;

    // Pad input with `in_lat` silent pre-roll and `in_lat + ceil(out_lat * rate)` silent post-roll
    // so the analysis window centers cleanly on frame 0 and drains the full output latency.
    let seek_pre = in_lat;
    let seek_post = in_lat;
    let mut seek_buf = vec![0.0_f32; (seek_pre + seek_post) * 2];
    let copy_seek = seek_post.min(in_frames);
    seek_buf[seek_pre * 2..(seek_pre + copy_seek) * 2].copy_from_slice(&input[..copy_seek * 2]);
    stretch.seek(&seek_buf, rate.clamp(0.25, 4.0));

    let total_out_needed = target_frames + out_lat;
    let mut raw_out = vec![0.0_f32; total_out_needed * 2];

    // Feed audio in 1024-frame output blocks while mapping input cursor proportionally.
    const OUT_BLOCK: usize = 1024;
    let mut in_cursor: f64 = seek_post as f64;
    let mut out_written = 0usize;
    let mut in_chunk = Vec::<f32>::with_capacity(4096 * 2);

    while out_written < total_out_needed {
        let out_n = (total_out_needed - out_written).min(OUT_BLOCK);
        let next_in_cursor = in_cursor + out_n as f64 * rate;
        let in_start = in_cursor.floor() as usize;
        let in_end = next_in_cursor.floor() as usize;
        let in_n = in_end.saturating_sub(in_start);

        in_chunk.clear();
        in_chunk.resize(in_n * 2, 0.0);
        if in_start < in_frames && in_n > 0 {
            let avail = (in_frames - in_start).min(in_n);
            in_chunk[..avail * 2].copy_from_slice(&input[in_start * 2..(in_start + avail) * 2]);
        }

        stretch.process(
            &in_chunk,
            &mut raw_out[out_written * 2..(out_written + out_n) * 2],
        );

        in_cursor = next_in_cursor;
        out_written += out_n;
    }

    raw_out[out_lat * 2..(out_lat + target_frames) * 2].to_vec()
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

        // Voice C: 125 BPM Instrumental (stretched +0.8% via preset_default)
        let mut bas_125 = LoopWarper::new_for_stem(StemType::Instrumental, out_sr);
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

    #[test]
    fn free_bounds_trimmed_123_bpm_loop_warps_and_beatsyncs_to_121_bpm_master() {
        let out_sr = 48000_u32;
        let src_sr = 44100_u32;
        let master_bpm = 121.0_f64;

        let (buf_121, grid_121) = make_beat_pulse_buffer(121.0, 16, src_sr);
        let (buf_123, grid_123) = make_beat_pulse_buffer(123.0, 16, src_sr);

        // Reference: standard beat-snapped 121 BPM 8-beat loop
        let mut ref_121 = LoopWarper::new_for_stem(StemType::Drums, out_sr);
        ref_121.trigger_loop(buf_121, grid_121, 0, 8, WarpMode::BeatLock, 0.0, 0, false);

        // Free-bounds trimmed 123 BPM loop: beat 4..12 with end trimmed 6ms early (just like Groove!)
        let free_start = grid_123.beat_time(4);
        let free_end = grid_123.beat_time(12) - 0.006;
        let mut free_123 = LoopWarper::new_for_stem(StemType::Vocals, out_sr);
        free_123.trigger_sample(
            buf_123,
            grid_123,
            4,
            12,
            WarpMode::BeatLock,
            0.0,
            -2,
            true,
            false,
            true,
            Some(free_start),
            Some(free_end),
        );
        assert!(free_123.is_warp_enabled());
        assert!((free_123.loop_len_beats() - 8.0).abs() < 1e-6);

        // Render >10 seconds (>20 master beats = 2.5 full loop wraps!)
        let block_frames = 512usize;
        let num_blocks = 1000usize;
        let mut ref_mono = Vec::with_capacity(block_frames * num_blocks);
        let mut free_mono = Vec::with_capacity(block_frames * num_blocks);
        let mut tmp = vec![0.0_f32; block_frames * 2];

        for _ in 0..num_blocks {
            ref_121.render(master_bpm, &mut tmp);
            for i in 0..block_frames {
                ref_mono.push(tmp[i * 2]);
            }
            free_123.render(master_bpm, &mut tmp);
            for i in 0..block_frames {
                free_mono.push(tmp[i * 2]);
            }
        }

        let master_beat_frames = (60.0 / master_bpm) * out_sr as f64;
        let search_win = (out_sr as f64 * 0.10) as usize;
        // Check beats 1..=18 across TWO full loop wraps — must NEVER drift!
        for beat in 1..=18 {
            let expected = (beat as f64 * master_beat_frames).round() as usize;
            let ref_err_ms = find_peak_offset_ms(&ref_mono, expected, search_win, out_sr);
            let free_err_ms = find_peak_offset_ms(&free_mono, expected, search_win, out_sr);
            assert!(
                ref_err_ms.abs() < 3.0,
                "Beat {beat}: 121 BPM reference misaligned by {ref_err_ms:+.2} ms"
            );
            assert!(
                free_err_ms.abs() < 10.0,
                "Beat {beat}: Free-bounds 123 BPM loop drifted by {free_err_ms:+.2} ms vs 121 BPM master"
            );
        }
    }

    #[test]
    fn free_bounds_warped_one_shot_plays_at_master_bpm_and_finishes() {
        let out_sr = 48000_u32;
        let src_sr = 44100_u32;
        let master_bpm = 121.0_f64;
        let (buf_123, grid_123) = make_beat_pulse_buffer(123.0, 12, src_sr);

        // 2-beat vocal chop trimmed 35ms early at start (just like "Work it, make it")
        let free_start = grid_123.beat_time(4) - 0.035;
        let free_end = grid_123.beat_time(6);
        let expected_beats = grid_123.beat_at_time(free_end) - grid_123.beat_at_time(free_start);

        let mut warper = LoopWarper::new_for_stem(StemType::Vocals, out_sr);
        warper.trigger_sample(
            buf_123,
            grid_123,
            4,
            6,
            WarpMode::BeatLock,
            0.0,
            -2,
            true,
            true,
            true,
            Some(free_start),
            Some(free_end),
        );
        assert!(warper.is_warp_enabled());
        assert!((warper.loop_len_beats() - expected_beats).abs() < 1e-6);

        let mut out = vec![0.0_f32; 512 * 2];
        let mut rendered_frames = 0usize;
        while !warper.is_finished() && rendered_frames < out_sr as usize * 3 {
            warper.render(master_bpm, &mut out);
            assert!(out.iter().all(|v| v.is_finite()));
            rendered_frames += 512;
        }
        assert!(warper.is_finished(), "Warped free-bounds one-shot must auto-finish");
        let rendered_sec = rendered_frames as f64 / out_sr as f64;
        let expected_sec = expected_beats * (60.0 / master_bpm);
        assert!(
            (rendered_sec - expected_sec).abs() < 0.03,
            "One-shot warped duration {rendered_sec:.3}s != expected {expected_sec:.3}s"
        );
    }

    #[test]
    fn toggling_warp_on_live_for_pitch_shifted_raw_voice_preserves_pos_and_syncs() {
        let sr = 44100_u32;
        let (buf, grid) = make_beat_pulse_buffer(123.0, 12, sr);
        let mut warper = LoopWarper::new_for_stem(StemType::Vocals, sr);
        warper.trigger_sample(
            buf,
            grid,
            0,
            8,
            WarpMode::BeatLock,
            0.0,
            -2,
            true,
            false,
            false, // start RAW (unwarped) with -2 semitones pitch shift!
            None,
            None,
        );
        assert!(!warper.is_warp_enabled());

        let mut out = vec![0.0_f32; 512 * 2];
        // Render ~1.0s unwarped (~2.05 beats at 123 BPM)
        for _ in 0..86 {
            warper.render(121.0, &mut out);
        }
        assert!(
            warper.loop_beat_pos() > 1.5,
            "Unwarped pitch-shifted voice must track loop_beat_pos, got {}",
            warper.loop_beat_pos()
        );
        assert!(
            warper.position_sec() > 0.7,
            "Unwarped pitch-shifted voice must report advancing position_sec, got {}",
            warper.position_sec()
        );

        // Toggle warp ON live and phase-sync to master beat 10.25
        warper.set_warp_enabled(true);
        assert!(warper.is_warp_enabled());
        warper.sync_phase_to_master_beat(10.25, 121.0);
        let phase = warper.loop_beat_pos().rem_euclid(1.0);
        assert!(
            (phase - 0.25).abs() < 1e-6,
            "Expected phase 0.25 after enabling warp & syncing, got {phase}"
        );
    }

    #[test]
    fn offset_sliced_clip_matches_full_track_audio_and_playhead_exactly() {
        let sr = 44100_u32;
        // 24 beats at 120 BPM = 12 seconds total
        let (full_buf, grid) = make_beat_pulse_buffer(120.0, 24, sr);

        // Slice beats 8..16 (4.0s..8.0s) with 1 beat intro (3.5s) and 1 beat outro (8.5s),
        // padded by 1.0s on each side -> [2.5s .. 9.5s]
        let slice_start_frame = (2.5 * sr as f64).floor() as usize;
        let slice_end_frame = ((9.5 * sr as f64).ceil() as usize).min(full_buf.num_frames());
        let sliced_samples =
            full_buf.samples[slice_start_frame * 2..slice_end_frame * 2].to_vec();
        let clip_buf = Arc::new(StereoBuffer::with_offset(
            sliced_samples,
            sr,
            slice_start_frame,
        ));

        let mut w_full = LoopWarper::new_for_stem(StemType::Instrumental, sr);
        let mut w_clip = LoopWarper::new_for_stem(StemType::Instrumental, sr);

        w_full.trigger_sample_with_wings(
            Arc::clone(&full_buf),
            Arc::clone(&grid),
            8,
            16,
            WarpMode::BeatLock,
            0.0,
            1.0,
            1.0,
            0,
            false,
            false,
            true,
            None,
            None,
        );
        w_clip.trigger_sample_with_wings(
            Arc::clone(&clip_buf),
            Arc::clone(&grid),
            8,
            16,
            WarpMode::BeatLock,
            0.0,
            1.0,
            1.0,
            0,
            false,
            false,
            true,
            None,
            None,
        );

        let mut out_full = vec![0.0_f32; 512 * 2];
        let mut out_clip = vec![0.0_f32; 512 * 2];
        let mut max_diff = 0.0_f32;

        // Render across intro + full loop + wrap (128 BPM warped!)
        for _ in 0..450 {
            w_full.render(128.0, &mut out_full);
            w_clip.render(128.0, &mut out_clip);
            for (a, b) in out_full.iter().zip(out_clip.iter()) {
                max_diff = max_diff.max((a - b).abs());
            }
            assert!(
                (w_full.position_sec() - w_clip.position_sec()).abs() < 1e-6,
                "Playhead mismatch: full={} vs clip={}",
                w_full.position_sec(),
                w_clip.position_sec()
            );
        }
        assert!(
            max_diff < 1e-5,
            "Offset-sliced clip audio diverged from full-track buffer (max_diff={max_diff})"
        );

        // Verify waveform peaks also match identically
        let wf_full = crate::engine::compute_slot_waveform_peaks_with_wings(
            &[None, Some(full_buf), None],
            StemType::Instrumental.bit(),
            &grid,
            8,
            16,
            None,
            None,
            1.0,
            1.0,
            128,
        );
        let wf_clip = crate::engine::compute_slot_waveform_peaks_with_wings(
            &[None, Some(clip_buf), None],
            StemType::Instrumental.bit(),
            &grid,
            8,
            16,
            None,
            None,
            1.0,
            1.0,
            128,
        );
        assert_eq!(wf_full.peaks, wf_clip.peaks);
    }
}
