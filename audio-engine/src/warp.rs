//! Dynamic Beatgrid Warper (`Beat-Lock` & `Bar-Lock`) + `Signalsmith Stretch` DSP.
//!
//! Features:
//! - **Beat-Lock (Default):** Computes instantaneous local BPM between beat `k` and `k+1`
//!   so drifting live drums lock every single beat directly to the Master Clock.
//! - **Bar-Lock (Optional per loop):** Computes one constant stretch ratio per 4-beat bar
//!   (`downbeat[m]` -> `downbeat[m+1]`), locking Bar 1 dead-tight while preserving live swing.
//! - **Click-Free Wrap:** Applies a `6ms` equal-power crossfade across the loop wrap boundary.
//! - **Vocal Pickup Lead-In (`pickup_ms`):** Starts smoothly ahead of Bar 1 on initial trigger,
//!   then wraps cleanly on beat boundaries.
//! - **Vocal Formant Preservation:** Automatically compensates formants when pitch-shifting vocals.

use std::f32::consts::FRAC_PI_2;
use std::sync::Arc;

use signalsmith_stretch::Stretch;

use crate::decoder::StereoBuffer;
use crate::types::{BeatGridData, StemType, WarpMode};

const MAX_SCRATCH_FRAMES: usize = 8192;
const MODE_XFADE_FRAMES: usize = 128;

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
    /// Bypass Signalsmith Stretch and play raw samples at native speed & original pitch
    /// (used by Prep Editor sample auditioning so loops match whole-track playback 1:1).
    native_playback: bool,
    /// Tracks whether `stretch` is currently primed & active (false when running in 1:1 bypass).
    stretch_active: bool,
    /// True once at least one block has been rendered since trigger (controls mode-switch crossfade).
    has_rendered: bool,

    /// Current read cursor in source audio frames.
    read_pos_frames: f64,
    /// Fractional input-frame remainder carried across callbacks so non-integer tempo ratios
    /// never suffer systematic rounding drift or jitter into Signalsmith Stretch.
    frac_in_frames: f64,
    /// Current loop-relative musical beat offset (`0.0..(end_beat - start_beat)`).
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
            native_playback: false,
            stretch_active: false,
            has_rendered: false,
            read_pos_frames: 0.0,
            frac_in_frames: 0.0,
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
            if self.buffer.is_some() && !self.native_playback && self.stretch_active {
                self.prime_stretch_at_pos(self.read_pos_frames);
            }
        }
    }

    fn prime_stretch_at_pos(&mut self, anchor_frame: f64) {
        self.stretch.reset();
        self.apply_pitch_settings();
        self.read_pos_frames = anchor_frame;
        self.frac_in_frames = 0.0;

        let latency_in = self.stretch.input_latency().min(MAX_SCRATCH_FRAMES);
        if latency_in > 0 {
            self.fill_preroll_chunk(anchor_frame, latency_in);
            self.stretch.seek(&self.in_scratch[..latency_in * 2], 1.0);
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
        let prev = self.buffer.replace(buffer);
        let prev_grid = self.beatgrid.replace(beatgrid);
        self.start_beat = start_beat;
        self.end_beat = end_beat.max(start_beat + 1);
        self.warp_mode = warp_mode;
        self.pickup_sec = (pickup_ms / 1000.0).clamp(0.0, 0.75);
        self.semitones = semitones;
        self.preserve_formants = preserve_formants;
        self.native_playback = false;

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
        self.frac_in_frames = 0.0;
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

        // Defer Signalsmith priming until the first `render()` so 1:1 native-BPM unshifted stems
        // bypass STFT completely with zero priming overhead!
        if self.semitones != 0 {
            self.prime_stretch_at_pos(trigger_sec * src_sr);
        }

        (prev, prev_grid)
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
        let prev = self.buffer.replace(buffer);
        let prev_grid = self.beatgrid.replace(beatgrid);
        self.start_beat = start_beat;
        self.end_beat = end_beat.max(start_beat + 1);
        self.pickup_sec = (pickup_ms / 1000.0).clamp(0.0, 0.75);
        self.semitones = 0;
        self.preserve_formants = false;
        self.native_playback = true;

        self.stretch.reset();

        let start_sec = self.loop_start_sec();
        let trigger_sec = (start_sec - self.pickup_sec).max(0.0);
        let src_sr = self
            .buffer
            .as_ref()
            .map(|b| b.sample_rate as f64)
            .unwrap_or(self.output_sample_rate);
        self.read_pos_frames = trigger_sec * src_sr;
        self.frac_in_frames = 0.0;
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

    pub fn set_pitch(&mut self, semitones: i32, preserve_formants: bool) {
        if self.semitones != semitones || self.preserve_formants != preserve_formants {
            self.semitones = semitones;
            self.preserve_formants = preserve_formants;
            self.apply_pitch_settings();
        }
    }

    pub fn set_warp_mode(&mut self, warp_mode: WarpMode) {
        self.warp_mode = warp_mode;
    }

    pub fn stop(&mut self) {
        self.frac_in_frames = 0.0;
        self.stretch_active = false;
        self.has_rendered = false;
        self.stretch.reset();
    }

    /// Loop progress in `0.0..1.0` for live UI progress rings.
    pub fn progress(&self) -> f32 {
        let len_beats = (self.end_beat.saturating_sub(self.start_beat)).max(1) as f64;
        (self.loop_beat_pos.max(0.0) / len_beats).clamp(0.0, 1.0) as f32
    }

    /// Current source playhead position in seconds within the stem file.
    pub fn position_sec(&self) -> f64 {
        let Some(buf) = &self.buffer else {
            return 0.0;
        };
        self.read_pos_frames / (buf.sample_rate.max(1) as f64)
    }

    /// Compute instantaneous local BPM at the current loop beat position according to `WarpMode`.
    pub fn local_bpm_at_current_pos(&self) -> f64 {
        let Some(grid) = &self.beatgrid else {
            return 120.0;
        };
        let rel_beat = self.loop_beat_pos.max(0.0).floor() as usize;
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

    /// Render `out_frames` warped & pitch-shifted stereo frames into `out_interleaved`.
    pub fn render(&mut self, master_bpm: f64, out_interleaved: &mut [f32]) {
        let out_frames = (out_interleaved.len() / 2).min(MAX_SCRATCH_FRAMES);
        if out_frames == 0 || self.buffer.is_none() {
            out_interleaved.fill(0.0);
            return;
        }

        if self.native_playback {
            self.render_native(out_frames, out_interleaved);
            return;
        }

        let src_sr = self
            .buffer
            .as_ref()
            .map(|b| b.sample_rate as f64)
            .unwrap_or(self.output_sample_rate);

        // Ratio of source audio speed needed to match Master Clock BPM
        let local_bpm = self.local_bpm_at_current_pos().clamp(40.0, 240.0);
        let tempo_ratio = (master_bpm / local_bpm).clamp(0.4, 2.5);
        let sr_ratio = src_sr / self.output_sample_rate;

        // Zero-STFT fast bypass when playing at exact native tempo & 0 semitones!
        let can_bypass = self.semitones == 0 && (tempo_ratio - 1.0).abs() < 0.0005;

        if can_bypass {
            let xfade_n = if self.has_rendered && self.stretch_active {
                let n = out_frames.min(MODE_XFADE_FRAMES);
                // Render a brief stretch tail to crossfade seamlessly into dry bypass
                let tail_in = ((n as f64 * tempo_ratio * sr_ratio).round() as usize)
                    .clamp(1, MAX_SCRATCH_FRAMES);
                let saved_pos = self.read_pos_frames;
                self.fill_source_chunk(tail_in);
                self.stretch.process(
                    &self.in_scratch[..tail_in * 2],
                    &mut self.xfade_scratch[..n * 2],
                );
                // Rewind read cursor back to the output-aligned position before dry read
                let out_lat = self.stretch.output_latency() as f64;
                self.read_pos_frames = self.wrap_loop_pos(saved_pos - out_lat);
                self.stretch_active = false;
                self.stretch.reset();
                n
            } else {
                0
            };

            self.render_direct_into_out(out_frames, sr_ratio);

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
                self.prime_stretch_at_pos(self.read_pos_frames);
                n
            } else {
                0
            };

            let exact_in = out_frames as f64 * tempo_ratio * sr_ratio + self.frac_in_frames;
            let in_frames = (exact_in.floor() as usize).clamp(1, MAX_SCRATCH_FRAMES);
            self.frac_in_frames = (exact_in - in_frames as f64).clamp(0.0, 1.0);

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

        // Advance musical beat counter smoothly locked to Master BPM
        let beats_advanced = (master_bpm / 60.0) * (out_frames as f64 / self.output_sample_rate);
        let loop_beats = (self.end_beat.saturating_sub(self.start_beat)).max(1) as f64;
        self.loop_beat_pos += beats_advanced;
        if self.loop_beat_pos >= loop_beats {
            self.loop_beat_pos %= loop_beats;
        }
    }

    /// Wrap an arbitrary source frame position cleanly inside the loop boundaries.
    fn wrap_loop_pos(&self, pos: f64) -> f64 {
        let Some(buf) = &self.buffer else {
            return pos.max(0.0);
        };
        let src_sr = buf.sample_rate.max(1) as f64;
        let max_frame = buf.num_frames().saturating_sub(1) as f64;
        if max_frame <= 1.0 {
            return 0.0;
        }
        let start_f = (self.loop_start_sec() * src_sr).clamp(0.0, max_frame - 1.0);
        let end_f = (self.loop_end_sec() * src_sr).clamp(start_f + 64.0, max_frame);
        let loop_len = (end_f - start_f).max(64.0);
        if pos < start_f {
            let back = (start_f - pos) % loop_len;
            (end_f - back).clamp(start_f, max_frame)
        } else if pos >= end_f {
            start_f + ((pos - end_f) % loop_len)
        } else {
            pos
        }
    }

    /// Direct zero-STFT playback chunk into `self.out_scratch`.
    fn render_direct_into_out(&mut self, out_frames: usize, step: f64) {
        let start_sec = self.loop_start_sec();
        let end_sec = self.loop_end_sec();
        render_direct_chunk_raw(
            self.buffer.as_deref(),
            start_sec,
            end_sec,
            &mut self.read_pos_frames,
            out_frames,
            step,
            &mut self.out_scratch,
        );
    }

    /// Direct zero-STFT playback chunk into `self.xfade_scratch`.
    fn render_direct_into_xfade(&mut self, out_frames: usize, step: f64) {
        let start_sec = self.loop_start_sec();
        let end_sec = self.loop_end_sec();
        render_direct_chunk_raw(
            self.buffer.as_deref(),
            start_sec,
            end_sec,
            &mut self.read_pos_frames,
            out_frames,
            step,
            &mut self.xfade_scratch,
        );
    }

    /// Render `out_frames` at original tempo & pitch directly from the stereo buffer with
    /// linear sample-rate conversion, 6ms equal-power loop wrap crossfade, and 5ms startup ramp.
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
            let pos = self.read_pos_frames;
            let (mut l, mut r) = buf.sample_lerp(pos);

            if pos >= end_f - xfade_frames && pos < end_f {
                let u = ((pos - (end_f - xfade_frames)) / xfade_frames).clamp(0.0, 1.0) as f32;
                let fade_out = (u * FRAC_PI_2).cos();
                let fade_in = (u * FRAC_PI_2).sin();
                let wrap_pos = start_f + (pos - (end_f - xfade_frames));
                let (wl, wr) = buf.sample_lerp(wrap_pos);
                l = l * fade_out + wl * fade_in;
                r = r * fade_out + wr * fade_in;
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
                self.read_pos_frames = start_f + ((self.read_pos_frames - end_f) % loop_len);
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
        self.beatgrid
            .as_ref()
            .map(|g| g.beat_time(self.start_beat))
            .unwrap_or(0.0)
    }

    fn loop_end_sec(&self) -> f64 {
        self.beatgrid
            .as_ref()
            .map(|g| g.beat_time(self.end_beat))
            .unwrap_or(2.0)
    }

    /// Fill `len` frames of smoothly faded pre-roll immediately BEFORE `trigger_frame` for `seek()`.
    /// When `trigger_frame` is near the start of the file (e.g. Beat 0), wraps seamlessly into
    /// the tail of the loop so Signalsmith Stretch receives valid harmonic/rhythmic pre-roll.
    fn fill_preroll_chunk(&mut self, trigger_frame: f64, len: usize) {
        let Some(buf) = &self.buffer else {
            self.in_scratch[..len * 2].fill(0.0);
            return;
        };
        let src_sr = buf.sample_rate as f64;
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
            let offset_back = (len - i) as f64;
            let mut pos = trigger_frame - offset_back;
            if pos < 0.0 {
                // Wrap into the loop's tail (which naturally precedes Beat 1 on every loop wrap)
                let rem = (-pos) % loop_len;
                pos = (end_f - rem).clamp(start_f, max_frame);
            } else {
                pos = pos.clamp(0.0, max_frame);
            }
            let ramp = (i as f32 / denom).clamp(0.0, 1.0);
            let (l, r) = buf.sample_lerp(pos);
            self.in_scratch[i * 2] = l * ramp;
            self.in_scratch[i * 2 + 1] = r * ramp;
        }
    }

    /// Read `in_frames` stereo samples from the loop region with a **6ms equal-power wrap crossfade**.
    fn fill_source_chunk(&mut self, in_frames: usize) {
        let Some(buf) = &self.buffer else {
            self.in_scratch[..in_frames * 2].fill(0.0);
            return;
        };

        let src_sr = buf.sample_rate as f64;
        let max_frame = buf.num_frames().saturating_sub(1) as f64;
        if max_frame <= 1.0 {
            self.in_scratch[..in_frames * 2].fill(0.0);
            return;
        }

        let start_f = (self.loop_start_sec() * src_sr).clamp(0.0, max_frame - 1.0);
        let end_f = (self.loop_end_sec() * src_sr).clamp(start_f + 64.0, max_frame);
        let loop_len = (end_f - start_f).max(64.0);
        let xfade_frames = (0.006 * src_sr).min(loop_len * 0.15).max(8.0); // 6ms equal-power wrap crossfade

        for i in 0..in_frames {
            let pos = self.read_pos_frames;
            let (mut l, mut r) = buf.sample_lerp(pos);

            // Equal-power 6ms wrap crossfade near loop end into loop start
            if pos >= end_f - xfade_frames && pos < end_f {
                let u = ((pos - (end_f - xfade_frames)) / xfade_frames).clamp(0.0, 1.0) as f32;
                let fade_out = (u * FRAC_PI_2).cos();
                let fade_in = (u * FRAC_PI_2).sin();
                let wrap_pos = start_f + (pos - (end_f - xfade_frames));
                let (wl, wr) = buf.sample_lerp(wrap_pos);
                l = l * fade_out + wl * fade_in;
                r = r * fade_out + wr * fade_in;
            }

            self.in_scratch[i * 2] = l;
            self.in_scratch[i * 2 + 1] = r;

            self.read_pos_frames += 1.0;
            if self.read_pos_frames >= end_f {
                self.read_pos_frames = start_f + (self.read_pos_frames - end_f);
            }
        }
    }
}

/// Direct zero-STFT playback chunk with linear SRC and 6ms equal-power loop wrap crossfade.
fn render_direct_chunk_raw(
    buffer: Option<&StereoBuffer>,
    loop_start_sec: f64,
    loop_end_sec: f64,
    read_pos_frames: &mut f64,
    out_frames: usize,
    step: f64,
    dst: &mut [f32],
) {
    let Some(buf) = buffer else {
        dst[..out_frames * 2].fill(0.0);
        return;
    };
    let src_sr = buf.sample_rate.max(1) as f64;
    let max_frame = buf.num_frames().saturating_sub(1) as f64;
    if max_frame <= 1.0 {
        dst[..out_frames * 2].fill(0.0);
        return;
    }

    let start_f = (loop_start_sec * src_sr).clamp(0.0, max_frame - 1.0);
    let end_f = (loop_end_sec * src_sr).clamp(start_f + 64.0, max_frame);
    let loop_len = (end_f - start_f).max(64.0);
    let xfade_frames = (0.006 * src_sr).min(loop_len * 0.15).max(8.0);

    for i in 0..out_frames {
        let pos = *read_pos_frames;
        let (mut l, mut r) = buf.sample_lerp(pos);

        if pos >= end_f - xfade_frames && pos < end_f {
            let u = ((pos - (end_f - xfade_frames)) / xfade_frames).clamp(0.0, 1.0) as f32;
            let fade_out = (u * FRAC_PI_2).cos();
            let fade_in = (u * FRAC_PI_2).sin();
            let wrap_pos = start_f + (pos - (end_f - xfade_frames));
            let (wl, wr) = buf.sample_lerp(wrap_pos);
            l = l * fade_out + wl * fade_in;
            r = r * fade_out + wr * fade_in;
        }

        dst[i * 2] = l;
        dst[i * 2 + 1] = r;

        *read_pos_frames += step;
        if *read_pos_frames >= end_f {
            *read_pos_frames = start_f + ((*read_pos_frames - end_f) % loop_len);
        }
    }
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
}
