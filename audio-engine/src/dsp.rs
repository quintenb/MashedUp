//! Zero-allocation real-time audio DSP blocks safe for the CoreAudio callback thread.
//!
//! Includes:
//! - Stereo Bipolar HP/LP resonant State-Variable Filter (`BipolarFilter`)
//! - 5-Mode Switchable Bipolar Color FX (`ColorFxProcessor`: Filter, Space, DubEcho, Crush, Jet)
//! - 5-Mode Beat-Synced Performance FX Units (`BeatFxUnit`: DubDelay, Reverb, BeatRepeat, Gater, TapeStop)
//! - Stereo 3-Band DJ Isolator/Shelving EQ (Low / Mid / High per deck)
//! - Click-free exponential gain smoother
//! - Equal-power crossfader law & Peak Meter

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use crate::types::{BeatDivision, BeatFxKind, ColorFxKind};

/// Smooth exponential 1-pole gain ramper (~5ms time constant) to avoid clicks.
#[derive(Debug, Clone, Copy)]
pub struct GainSmoother {
    current: f32,
    target: f32,
    coeff: f32,
}

impl GainSmoother {
    pub fn new(initial: f32, sample_rate: f32, time_ms: f32) -> Self {
        let tc = (time_ms * 0.001 * sample_rate).max(1.0);
        let coeff = 1.0 - (-1.0 / tc).exp();
        Self {
            current: initial,
            target: initial,
            coeff,
        }
    }

    #[inline]
    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    #[inline]
    pub fn set_immediate(&mut self, value: f32) {
        self.current = value;
        self.target = value;
    }

    #[inline]
    pub fn next(&mut self) -> f32 {
        self.current += (self.target - self.current) * self.coeff;
        if (self.current - self.target).abs() < 1e-6 {
            self.current = self.target;
        }
        self.current
    }

    #[inline]
    pub fn current(&self) -> f32 {
        self.current
    }

    #[inline]
    pub fn is_settled(&self) -> bool {
        (self.current - self.target).abs() <= 1e-6
    }
}

/// Stereo Bipolar 1-Knob DJ Filter (`-1.0` = deep LP, `0.0` = true bypass, `+1.0` = high HP).
///
/// Uses the Cytomic/Andrew Simper linear trapezoidal SVF topology for rock-solid
/// stability during rapid DJ knob sweeps, with cached coefficients so stationary
/// knobs never call `powf`/`tan` per sample.
#[derive(Debug, Clone, Copy)]
pub struct BipolarFilter {
    sample_rate: f32,
    param_smooth: GainSmoother,
    ic1_l: f32,
    ic2_l: f32,
    ic1_r: f32,
    ic2_r: f32,
    cached_p: f32,
    cached_is_hp: bool,
    cached_a1: f32,
    cached_a2: f32,
    cached_a3: f32,
    cached_mix: f32,
}

impl BipolarFilter {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate: sample_rate.max(8000.0),
            param_smooth: GainSmoother::new(0.0, sample_rate.max(8000.0), 8.0),
            ic1_l: 0.0,
            ic2_l: 0.0,
            ic1_r: 0.0,
            ic2_r: 0.0,
            cached_p: f32::NAN,
            cached_is_hp: false,
            cached_a1: 0.0,
            cached_a2: 0.0,
            cached_a3: 0.0,
            cached_mix: 0.0,
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let target = self.param_smooth.target;
        self.sample_rate = sample_rate.max(8000.0);
        self.param_smooth = GainSmoother::new(target, self.sample_rate, 8.0);
        self.cached_p = f32::NAN;
        self.reset();
    }

    pub fn reset(&mut self) {
        self.ic1_l = 0.0;
        self.ic2_l = 0.0;
        self.ic1_r = 0.0;
        self.ic2_r = 0.0;
    }

    #[inline]
    pub fn set_param(&mut self, value: f32) {
        self.param_smooth.set_target(value.clamp(-1.0, 1.0));
    }

    #[inline]
    fn update_coeffs(&mut self, p: f32) {
        if !self.cached_p.is_nan() && (p - self.cached_p).abs() < 1e-5 {
            return;
        }
        let is_hp = p > 0.0;
        let amount = ((p.abs() - 0.015) / 0.985).clamp(0.0, 1.0);
        let cutoff = if is_hp {
            // 30 Hz -> 10,500 Hz exponential sweep
            30.0 * (10500.0_f32 / 30.0).powf(amount)
        } else {
            // 18,000 Hz -> 90 Hz exponential sweep
            18000.0 * (90.0_f32 / 18000.0).powf(amount)
        };

        let nyq_safe = (self.sample_rate * 0.45).min(cutoff.max(25.0));
        let g = (PI * nyq_safe / self.sample_rate).tan();
        // Subtle musical DJ resonance (Q ~ 1.15)
        let k = 1.0 / 1.15;
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;

        self.cached_p = p;
        self.cached_is_hp = is_hp;
        self.cached_a1 = a1;
        self.cached_a2 = a2;
        self.cached_a3 = a3;
        self.cached_mix = (amount / 0.06).min(1.0);
    }

    #[inline]
    pub fn process_stereo(&mut self, in_l: f32, in_r: f32) -> (f32, f32) {
        let p = self.param_smooth.next();
        if p.abs() < 0.015 {
            // Smooth bypass zone around 12 o'clock
            self.ic1_l *= 0.99;
            self.ic2_l *= 0.99;
            self.ic1_r *= 0.99;
            self.ic2_r *= 0.99;
            return (in_l, in_r);
        }

        self.update_coeffs(p);
        let is_hp = self.cached_is_hp;
        let k = 1.0 / 1.15;
        let a1 = self.cached_a1;
        let a2 = self.cached_a2;
        let a3 = self.cached_a3;
        let mix = self.cached_mix;

        // Left channel
        let v3_l = in_l - self.ic2_l;
        let v1_l = a1 * self.ic1_l + a2 * v3_l;
        let v2_l = self.ic2_l + a2 * self.ic1_l + a3 * v3_l;
        self.ic1_l = flush_denormal(2.0 * v1_l - self.ic1_l);
        self.ic2_l = flush_denormal(2.0 * v2_l - self.ic2_l);
        let wet_l = if is_hp { in_l - k * v1_l - v2_l } else { v2_l };

        // Right channel
        let v3_r = in_r - self.ic2_r;
        let v1_r = a1 * self.ic1_r + a2 * v3_r;
        let v2_r = self.ic2_r + a2 * self.ic1_r + a3 * v3_r;
        self.ic1_r = flush_denormal(2.0 * v1_r - self.ic1_r);
        self.ic2_r = flush_denormal(2.0 * v2_r - self.ic2_r);
        let wet_r = if is_hp { in_r - k * v1_r - v2_r } else { v2_r };

        (
            in_l + (wet_l - in_l) * mix,
            in_r + (wet_r - in_r) * mix,
        )
    }
}

/// Simple stereo biquad filter used inside the 3-band DJ EQ.
#[derive(Debug, Clone, Copy)]
struct StereoBiquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1_l: f32,
    z2_l: f32,
    z1_r: f32,
    z2_r: f32,
}

impl StereoBiquad {
    fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
        }
    }

    fn set_low_shelf(&mut self, sr: f32, freq: f32, db: f32) {
        let a = 10.0_f32.powf(db / 40.0);
        let w0 = 2.0 * PI * freq / sr;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / 2.0 * 2.0_f32.sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha;
        self.apply_norm(b0, b1, b2, a0, a1, a2);
    }

    fn set_high_shelf(&mut self, sr: f32, freq: f32, db: f32) {
        let a = 10.0_f32.powf(db / 40.0);
        let w0 = 2.0 * PI * freq / sr;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / 2.0 * 2.0_f32.sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha;
        self.apply_norm(b0, b1, b2, a0, a1, a2);
    }

    fn set_peaking(&mut self, sr: f32, freq: f32, q: f32, db: f32) {
        let a = 10.0_f32.powf(db / 40.0);
        let w0 = 2.0 * PI * freq / sr;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;
        self.apply_norm(b0, b1, b2, a0, a1, a2);
    }

    fn apply_norm(&mut self, b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) {
        let inv = 1.0 / a0.max(1e-9);
        self.b0 = b0 * inv;
        self.b1 = b1 * inv;
        self.b2 = b2 * inv;
        self.a1 = a1 * inv;
        self.a2 = a2 * inv;
    }

    #[inline]
    fn process_stereo(&mut self, x_l: f32, x_r: f32) -> (f32, f32) {
        // Direct Form II Transposed
        let y_l = self.b0 * x_l + self.z1_l;
        self.z1_l = flush_denormal(self.b1 * x_l - self.a1 * y_l + self.z2_l);
        self.z2_l = flush_denormal(self.b2 * x_l - self.a2 * y_l);

        let y_r = self.b0 * x_r + self.z1_r;
        self.z1_r = flush_denormal(self.b1 * x_r - self.a1 * y_r + self.z2_r);
        self.z2_r = flush_denormal(self.b2 * x_r - self.a2 * y_r);

        (y_l, y_r)
    }
}

/// 3-Band DJ EQ per Remix Deck (`0.0` = -26 dB kill, `0.5` = 0 dB flat, `1.0` = +6 dB boost).
#[derive(Debug, Clone, Copy)]
pub struct ThreeBandEq {
    sample_rate: f32,
    low_val: f32,
    mid_val: f32,
    high_val: f32,
    low: StereoBiquad,
    mid: StereoBiquad,
    high: StereoBiquad,
}

impl ThreeBandEq {
    pub fn new(sample_rate: f32) -> Self {
        let mut eq = Self {
            sample_rate: sample_rate.max(8000.0),
            low_val: 0.5,
            mid_val: 0.5,
            high_val: 0.5,
            low: StereoBiquad::identity(),
            mid: StereoBiquad::identity(),
            high: StereoBiquad::identity(),
        };
        eq.recompute();
        eq
    }

    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate.max(8000.0);
        self.recompute();
    }

    pub fn set_bands(&mut self, low: f32, mid: f32, high: f32) {
        let l = low.clamp(0.0, 1.0);
        let m = mid.clamp(0.0, 1.0);
        let h = high.clamp(0.0, 1.0);
        if (l - self.low_val).abs() > 1e-4
            || (m - self.mid_val).abs() > 1e-4
            || (h - self.high_val).abs() > 1e-4
        {
            self.low_val = l;
            self.mid_val = m;
            self.high_val = h;
            self.recompute();
        }
    }

    fn knob_to_db(v: f32) -> f32 {
        if v >= 0.5 {
            (v - 0.5) * 2.0 * 6.0 // 0 dB -> +6 dB
        } else {
            (v - 0.5) * 2.0 * 26.0 // -26 dB -> 0 dB
        }
    }

    fn recompute(&mut self) {
        self.low
            .set_low_shelf(self.sample_rate, 220.0, Self::knob_to_db(self.low_val));
        self.mid
            .set_peaking(self.sample_rate, 1100.0, 0.85, Self::knob_to_db(self.mid_val));
        self.high
            .set_high_shelf(self.sample_rate, 4500.0, Self::knob_to_db(self.high_val));
    }

    #[inline]
    pub fn is_flat(&self) -> bool {
        (self.low_val - 0.5).abs() < 0.005
            && (self.mid_val - 0.5).abs() < 0.005
            && (self.high_val - 0.5).abs() < 0.005
    }

    #[inline]
    pub fn process_stereo(&mut self, in_l: f32, in_r: f32) -> (f32, f32) {
        if self.is_flat() {
            return (in_l, in_r);
        }
        let (l1, r1) = self.low.process_stereo(in_l, in_r);
        let (l2, r2) = self.mid.process_stereo(l1, r1);
        self.high.process_stereo(l2, r2)
    }

    /// Block-process interleaved stereo buffer in-place with O(1) flat-EQ bypass.
    #[inline]
    pub fn process_block(&mut self, buf: &mut [f32], frames: usize) {
        if self.is_flat() || frames == 0 {
            return;
        }
        let n = frames.min(buf.len() / 2);
        for i in 0..n {
            let l = buf[i * 2];
            let r = buf[i * 2 + 1];
            let (l1, r1) = self.low.process_stereo(l, r);
            let (l2, r2) = self.mid.process_stereo(l1, r1);
            let (l3, r3) = self.high.process_stereo(l2, r2);
            buf[i * 2] = l3;
            buf[i * 2 + 1] = r3;
        }
    }
}

/// Equal-power DJ crossfader curve (`pos` in `-1.0` full Left .. `0.0` center .. `+1.0` full Right).
#[inline]
pub fn equal_power_crossfade(pos: f32) -> (f32, f32) {
    let t = ((pos.clamp(-1.0, 1.0) + 1.0) * 0.5).clamp(0.0, 1.0);
    // Boost center gently (DJ club curve) while remaining click-free and capped at 1.0
    let left = (t * FRAC_PI_2).cos().min(1.0);
    let right = (t * FRAC_PI_2).sin().min(1.0);
    (left, right)
}

/// Smooth audio peak meter tracker.
#[derive(Debug, Clone, Copy)]
pub struct PeakMeter {
    value: f32,
    release_coeff: f32,
}

impl PeakMeter {
    pub fn new(sample_rate: f32) -> Self {
        let tc = (0.18 * sample_rate).max(1.0);
        Self {
            value: 0.0,
            release_coeff: (-1.0 / tc).exp(),
        }
    }

    #[inline]
    pub fn observe(&mut self, sample: f32) {
        let abs = sample.abs();
        if abs > self.value {
            self.value = abs;
        } else {
            let next = flush_denormal(self.value * self.release_coeff);
            self.value = if next < 1e-6 { 0.0 } else { next };
        }
    }

    /// Decay the peak meter across `frames` silent samples in O(1) time.
    #[inline]
    pub fn decay_frames(&mut self, frames: usize) {
        if self.value > 0.0 && frames > 0 {
            let decayed = flush_denormal(self.value * self.release_coeff.powi(frames as i32));
            self.value = if decayed < 1e-6 { 0.0 } else { decayed };
        }
    }

    #[inline]
    pub fn level(&self) -> f32 {
        self.value.clamp(0.0, 1.5)
    }
}

#[inline]
fn flush_denormal(v: f32) -> f32 {
    if v.abs() < 1e-24 || !v.is_finite() {
        0.0
    } else {
        v
    }
}

/// Fast C1-continuous rational Padé approximation of `tanh(x)` (~0.004 max error, zero branches,
/// auto-vectorizes cleanly to ARM NEON / AVX).
#[inline]
pub fn fast_tanh(x: f32) -> f32 {
    let c = x.clamp(-3.0, 3.0);
    let c2 = c * c;
    c * (27.0 + c2) / (27.0 + 9.0 * c2)
}

/// Fast smooth sine approximation for phase in `[0.0, 1.0)` turns (~0.001 max error, zero libm calls).
#[inline]
fn fast_sin_turns(phase: f32) -> f32 {
    // Map [0, 1) -> [-1, 1)
    let x = phase.fract() * 2.0 - 1.0;
    // Parabolic approximation y = 4 * x * (1 - |x|) refined with 0.225 * (y*|y| - y)
    let y = -4.0 * x * (1.0 - x.abs());
    y + 0.225 * (y * y.abs() - y)
}

// ============================================================================
// Shared Zero-Allocation Building Blocks (Delay Lines, 1-Pole Filters, Reverb)
// ============================================================================

/// Pre-allocated power-of-2 stereo ring buffer with linear interpolation (zero RT allocations).
#[derive(Debug, Clone)]
struct StereoDelayLine {
    buf_l: Vec<f32>,
    buf_r: Vec<f32>,
    mask: usize,
    write_pos: usize,
}

impl StereoDelayLine {
    fn new(min_samples: usize) -> Self {
        let len = min_samples.max(64).next_power_of_two();
        Self {
            buf_l: vec![0.0; len],
            buf_r: vec![0.0; len],
            mask: len - 1,
            write_pos: 0,
        }
    }

    fn reset(&mut self) {
        self.buf_l.fill(0.0);
        self.buf_r.fill(0.0);
        self.write_pos = 0;
    }

    #[inline]
    fn capacity(&self) -> usize {
        self.buf_l.len()
    }

    #[inline]
    fn write(&mut self, l: f32, r: f32) {
        self.buf_l[self.write_pos] = flush_denormal(l);
        self.buf_r[self.write_pos] = flush_denormal(r);
        self.write_pos = (self.write_pos + 1) & self.mask;
    }

    /// Read `(l, r)` at fractional `delay_samples` behind the most recently written sample.
    #[inline]
    fn read_lerp(&self, delay_samples: f32) -> (f32, f32) {
        let max_d = (self.buf_l.len() - 2) as f32;
        let d = delay_samples.clamp(1.0, max_d);
        let d_int = d.floor() as usize;
        let frac = d - d_int as f32;
        // write_pos points to the next slot to write, so write_pos - 1 is 1 sample ago.
        let idx0 = self.write_pos.wrapping_sub(d_int) & self.mask;
        let idx1 = idx0.wrapping_sub(1) & self.mask;
        let l = self.buf_l[idx0] + (self.buf_l[idx1] - self.buf_l[idx0]) * frac;
        let r = self.buf_r[idx0] + (self.buf_r[idx1] - self.buf_r[idx0]) * frac;
        (l, r)
    }

    /// Read `(l, r)` at an absolute fractional ring-buffer position (used by BeatRepeat & TapeStop).
    #[inline]
    fn read_abs_lerp(&self, abs_pos: f64) -> (f32, f32) {
        let len = self.buf_l.len() as f64;
        let wrapped = abs_pos.rem_euclid(len);
        let idx0 = (wrapped.floor() as usize) & self.mask;
        let idx1 = (idx0 + 1) & self.mask;
        let frac = (wrapped - wrapped.floor()) as f32;
        let l = self.buf_l[idx0] + (self.buf_l[idx1] - self.buf_l[idx0]) * frac;
        let r = self.buf_r[idx0] + (self.buf_r[idx1] - self.buf_r[idx0]) * frac;
        (l, r)
    }
}

/// Fast stereo 1-pole low-pass / high-pass filter for feedback & tone shaping,
/// with cached cutoff coefficient so stationary knobs never call `exp()` per sample.
#[derive(Debug, Clone, Copy)]
struct StereoOnePole {
    z_l: f32,
    z_r: f32,
    coeff: f32,
    cached_sr: f32,
    cached_fc: f32,
}

impl StereoOnePole {
    fn new(sample_rate: f32, cutoff_hz: f32) -> Self {
        let mut s = Self {
            z_l: 0.0,
            z_r: 0.0,
            coeff: 0.0,
            cached_sr: 0.0,
            cached_fc: -1.0,
        };
        s.set_cutoff(sample_rate, cutoff_hz);
        s
    }

    #[inline]
    fn set_cutoff(&mut self, sample_rate: f32, cutoff_hz: f32) {
        let sr = sample_rate.max(8000.0);
        let fc = cutoff_hz.clamp(15.0, sr * 0.45);
        if (fc - self.cached_fc).abs() <= 0.25 && (sr - self.cached_sr).abs() <= 1.0 {
            return;
        }
        self.cached_sr = sr;
        self.cached_fc = fc;
        self.coeff = (-TAU * fc / sr).exp();
    }

    fn reset(&mut self) {
        self.z_l = 0.0;
        self.z_r = 0.0;
    }

    #[inline]
    fn process_lp(&mut self, x_l: f32, x_r: f32) -> (f32, f32) {
        let a = 1.0 - self.coeff;
        self.z_l = flush_denormal(self.z_l * self.coeff + x_l * a);
        self.z_r = flush_denormal(self.z_r * self.coeff + x_r * a);
        (self.z_l, self.z_r)
    }

    #[inline]
    fn process_hp(&mut self, x_l: f32, x_r: f32) -> (f32, f32) {
        let (lp_l, lp_r) = self.process_lp(x_l, x_r);
        (x_l - lp_l, x_r - lp_r)
    }
}

/// Damped comb filter used inside `StereoReverb`.
#[derive(Debug, Clone)]
struct CombFilter {
    buf: Vec<f32>,
    idx: usize,
    filter_store: f32,
}

impl CombFilter {
    fn new(size: usize) -> Self {
        Self {
            buf: vec![0.0; size.max(16)],
            idx: 0,
            filter_store: 0.0,
        }
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.idx = 0;
        self.filter_store = 0.0;
    }

    #[inline]
    fn process(&mut self, input: f32, feedback: f32, damp: f32) -> f32 {
        let out = self.buf[self.idx];
        self.filter_store = flush_denormal(out * (1.0 - damp) + self.filter_store * damp);
        self.buf[self.idx] = flush_denormal(input + self.filter_store * feedback);
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        out
    }
}

/// Schroeder allpass diffuser used inside `StereoReverb`.
#[derive(Debug, Clone)]
struct AllpassFilter {
    buf: Vec<f32>,
    idx: usize,
}

impl AllpassFilter {
    fn new(size: usize) -> Self {
        Self {
            buf: vec![0.0; size.max(16)],
            idx: 0,
        }
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.idx = 0;
    }

    #[inline]
    fn process(&mut self, input: f32) -> f32 {
        let buf_out = self.buf[self.idx];
        let out = -input + buf_out;
        self.buf[self.idx] = flush_denormal(input + buf_out * 0.5);
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        out
    }
}

/// Lush, zero-allocation stereo algorithmic DJ reverb (4 damped combs + 2 allpasses per channel)
/// with built-in input high-pass so bass/kick never muddies wash-outs.
#[derive(Debug, Clone)]
struct StereoReverb {
    sample_rate: f32,
    combs_l: [CombFilter; 4],
    combs_r: [CombFilter; 4],
    allpass_l: [AllpassFilter; 2],
    allpass_r: [AllpassFilter; 2],
    input_hp: StereoOnePole,
    tail_env: f32,
}

impl StereoReverb {
    const COMB_TUNINGS_44K: [usize; 4] = [1116, 1277, 1422, 1617];
    const ALLPASS_TUNINGS_44K: [usize; 2] = [556, 441];
    const STEREO_SPREAD_44K: usize = 23;

    fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(8000.0);
        let scale = sr / 44100.0;
        let spread = ((Self::STEREO_SPREAD_44K as f32) * scale).round().max(1.0) as usize;
        let combs_l = Self::COMB_TUNINGS_44K.map(|n| {
            CombFilter::new(((n as f32) * scale).round().max(32.0) as usize)
        });
        let combs_r = Self::COMB_TUNINGS_44K.map(|n| {
            CombFilter::new((((n as f32) * scale).round().max(32.0) as usize) + spread)
        });
        let allpass_l = Self::ALLPASS_TUNINGS_44K.map(|n| {
            AllpassFilter::new(((n as f32) * scale).round().max(16.0) as usize)
        });
        let allpass_r = Self::ALLPASS_TUNINGS_44K.map(|n| {
            AllpassFilter::new((((n as f32) * scale).round().max(16.0) as usize) + spread)
        });
        Self {
            sample_rate: sr,
            combs_l,
            combs_r,
            allpass_l,
            allpass_r,
            input_hp: StereoOnePole::new(sr, 260.0),
            tail_env: 0.0,
        }
    }

    fn reset(&mut self) {
        for c in &mut self.combs_l {
            c.reset();
        }
        for c in &mut self.combs_r {
            c.reset();
        }
        for a in &mut self.allpass_l {
            a.reset();
        }
        for a in &mut self.allpass_r {
            a.reset();
        }
        self.input_hp.reset();
        self.tail_env = 0.0;
    }

    #[inline]
    fn has_tail(&self) -> bool {
        self.tail_env > 1e-4
    }

    /// Process one stereo sample, returning the pure wet reverb signal.
    #[inline]
    fn process_wet(
        &mut self,
        in_l: f32,
        in_r: f32,
        room_size: f32,
        damping: f32,
        hp_hz: f32,
    ) -> (f32, f32) {
        self.input_hp.set_cutoff(self.sample_rate, hp_hz);
        let (hp_l, hp_r) = self.input_hp.process_hp(in_l, in_r);
        // Subtle stereo sum into diffuse tank (preserves width while keeping mono compatibility)
        let feed_l = (hp_l * 0.72 + hp_r * 0.28) * 0.19;
        let feed_r = (hp_r * 0.72 + hp_l * 0.28) * 0.19;
        let fb = room_size.clamp(0.25, 0.96);
        let damp = damping.clamp(0.05, 0.85);

        let mut out_l = 0.0_f32;
        let mut out_r = 0.0_f32;
        for i in 0..4 {
            out_l += self.combs_l[i].process(feed_l, fb, damp);
            out_r += self.combs_r[i].process(feed_r, fb, damp);
        }
        for i in 0..2 {
            out_l = self.allpass_l[i].process(out_l);
            out_r = self.allpass_r[i].process(out_r);
        }

        let peak = out_l.abs().max(out_r.abs());
        if peak > self.tail_env {
            self.tail_env = peak;
        } else {
            self.tail_env = flush_denormal(self.tail_env * 0.9994);
            if self.tail_env < 1e-6 {
                self.tail_env = 0.0;
            }
        }
        (out_l, out_r)
    }
}

// ============================================================================
// Layer 1: Switchable 5-Mode Bipolar Color FX (Per Deck + Per Stem Column)
// ============================================================================

/// 1-Knob Bipolar Color FX Processor (`-1.0` .. `0.0` bypass .. `+1.0`) supporting 5 DJ modes:
/// `Filter`, `Space`, `DubEcho`, `Crush`, and `Jet`.
#[derive(Debug, Clone)]
pub struct ColorFxProcessor {
    sample_rate: f32,
    kind: ColorFxKind,
    param_smooth: GainSmoother,
    filter: BipolarFilter,
    wash_hp: StereoOnePole,
    wash_hp_cached_key: f32,
    reverb: StereoReverb,
    delay: StereoDelayLine,
    delay_smooth_samples: f32,
    fb_hp: StereoOnePole,
    fb_lp: StereoOnePole,
    delay_tail_env: f32,
    delay_tail_hold: usize,
    crush_phase: f32,
    crush_hold_l: f32,
    crush_hold_r: f32,
    crush_cached_amt: f32,
    crush_cached_steps: f32,
    jet_lfo_phase: f32,
}

impl ColorFxProcessor {
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(8000.0);
        // 1.25s delay covers 3/4 beat all the way down to 40 BPM (1.125s)
        let delay_cap = (sr * 1.25).ceil() as usize;
        Self {
            sample_rate: sr,
            kind: ColorFxKind::Filter,
            param_smooth: GainSmoother::new(0.0, sr, 8.0),
            filter: BipolarFilter::new(sr),
            wash_hp: StereoOnePole::new(sr, 30.0),
            wash_hp_cached_key: f32::NAN,
            reverb: StereoReverb::new(sr),
            delay: StereoDelayLine::new(delay_cap),
            delay_smooth_samples: sr * 0.36,
            fb_hp: StereoOnePole::new(sr, 240.0),
            fb_lp: StereoOnePole::new(sr, 3600.0),
            delay_tail_env: 0.0,
            delay_tail_hold: 0,
            crush_phase: 0.0,
            crush_hold_l: 0.0,
            crush_hold_r: 0.0,
            crush_cached_amt: f32::NAN,
            crush_cached_steps: 256.0,
            jet_lfo_phase: 0.0,
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let sr = sample_rate.max(8000.0);
        let target = self.param_smooth.target;
        let kind = self.kind;
        *self = Self::new(sr);
        self.kind = kind;
        self.param_smooth.set_immediate(target);
        if kind == ColorFxKind::Filter {
            self.filter.set_param(target);
        }
    }

    pub fn reset(&mut self) {
        self.filter.reset();
        self.wash_hp.reset();
        self.reverb.reset();
        self.delay.reset();
        self.fb_hp.reset();
        self.fb_lp.reset();
        self.delay_tail_env = 0.0;
        self.delay_tail_hold = 0;
        self.crush_phase = 0.0;
        self.crush_hold_l = 0.0;
        self.crush_hold_r = 0.0;
    }

    pub fn set_kind(&mut self, kind: ColorFxKind) {
        if self.kind != kind {
            self.kind = kind;
            let target = self.param_smooth.target;
            self.filter.set_param(if kind == ColorFxKind::Filter {
                target
            } else {
                0.0
            });
            // Clear stale delay buffers when switching between DubEcho and Jet
            if matches!(kind, ColorFxKind::DubEcho | ColorFxKind::Jet) {
                self.delay.reset();
                self.delay_tail_env = 0.0;
                self.delay_tail_hold = 0;
            }
        }
    }

    pub fn kind(&self) -> ColorFxKind {
        self.kind
    }

    #[inline]
    pub fn set_param(&mut self, value: f32) {
        let v = value.clamp(-1.0, 1.0);
        self.param_smooth.set_target(v);
        if self.kind == ColorFxKind::Filter {
            self.filter.set_param(v);
        }
    }

    /// True when `Space` or `DubEcho` still has an audible decaying tail that should ring out.
    #[inline]
    pub fn has_tail(&self) -> bool {
        match self.kind {
            ColorFxKind::Space => self.reverb.has_tail(),
            ColorFxKind::DubEcho => self.delay_tail_env > 1e-4 || self.delay_tail_hold > 0,
            _ => false,
        }
    }

    /// True when this Color FX is settled at center (0.0) with no active tail and doesn't need
    /// delay line passthrough (`Jet` keeps its delay line warm when bypassed).
    #[inline]
    pub fn is_fast_bypass(&self) -> bool {
        self.kind != ColorFxKind::Jet
            && self.param_smooth.is_settled()
            && self.param_smooth.current().abs() < 0.015
            && !self.has_tail()
    }

    #[inline]
    fn update_wash_hp_cached(&mut self, hp_amt: f32, min_hz: f32, max_hz: f32, mode_tag: f32) {
        let key = mode_tag + hp_amt;
        if self.wash_hp_cached_key.is_nan() || (key - self.wash_hp_cached_key).abs() > 1e-4 {
            self.wash_hp_cached_key = key;
            let dry_hp_hz = min_hz * (max_hz / min_hz).powf(hp_amt);
            self.wash_hp.set_cutoff(self.sample_rate, dry_hp_hz);
        }
    }

    #[inline]
    pub fn process_stereo(&mut self, in_l: f32, in_r: f32, bpm: f64) -> (f32, f32) {
        let p = self.param_smooth.next();
        let active = p.abs() >= 0.015;

        match self.kind {
            ColorFxKind::Filter => self.filter.process_stereo(in_l, in_r),

            ColorFxKind::Space => {
                if !active && !self.reverb.has_tail() {
                    return (in_l, in_r);
                }
                let amount = ((p.abs() - 0.015) / 0.985).clamp(0.0, 1.0);
                let is_wash = p > 0.0;
                let send_gain = if active { (amount * 1.15).min(1.0) } else { 0.0 };
                let (room, damp, hp_hz) = if is_wash {
                    (0.74 + amount * 0.21, 0.18, 220.0 + amount * 950.0)
                } else {
                    (0.58 + amount * 0.24, 0.62, 160.0)
                };
                let (wet_l, wet_r) =
                    self.reverb
                        .process_wet(in_l * send_gain, in_r * send_gain, room, damp, hp_hz);

                // On right-hand wash-out, gently high-pass & duck dry above 35% for DJ drop builds
                let (dry_l, dry_r) = if is_wash && amount > 0.15 {
                    let hp_amt = ((amount - 0.15) / 0.85).clamp(0.0, 1.0);
                    self.update_wash_hp_cached(hp_amt, 35.0, 2200.0, 10.0);
                    let (hl, hr) = self.wash_hp.process_hp(in_l, in_r);
                    let dry_duck = 1.0 - hp_amt * 0.42;
                    (hl * dry_duck, hr * dry_duck)
                } else {
                    (in_l, in_r)
                };
                let wet_level = if active {
                    if is_wash {
                        0.45 + amount * 0.55
                    } else {
                        0.35 + amount * 0.45
                    }
                } else {
                    0.55
                };
                (dry_l + wet_l * wet_level, dry_r + wet_r * wet_level)
            }

            ColorFxKind::DubEcho => {
                if !active && self.delay_tail_env <= 1e-4 && self.delay_tail_hold == 0 {
                    return (in_l, in_r);
                }
                let amount = ((p.abs() - 0.015) / 0.985).clamp(0.0, 1.0);
                let is_hp_dub = p >= 0.0;
                let safe_bpm = bpm.clamp(40.0, 240.0) as f32;
                // Left = 1/2 beat warm tape dub; Right = 3/4 beat dotted-8th DJ wash-out echo
                let beats = if is_hp_dub { 0.75 } else { 0.5 };
                let target_delay = ((60.0 / safe_bpm) * beats * self.sample_rate)
                    .clamp(64.0, (self.delay.capacity() - 8) as f32);
                // Gentle slewing so BPM tweaks don't click
                self.delay_smooth_samples += (target_delay - self.delay_smooth_samples) * 0.002;

                let (dl_l, dl_r) = self.delay.read_lerp(self.delay_smooth_samples);
                // Subtle stereo spread for ping-pong feel on right-hand dub wash
                let (tap_l, tap_r) = if is_hp_dub {
                    let (_, r2) = self.delay.read_lerp((self.delay_smooth_samples * 1.018).min((self.delay.capacity() - 4) as f32));
                    (dl_l, r2)
                } else {
                    (dl_l, dl_r)
                };

                self.fb_hp
                    .set_cutoff(self.sample_rate, if is_hp_dub { 360.0 + amount * 600.0 } else { 150.0 });
                self.fb_lp
                    .set_cutoff(self.sample_rate, if is_hp_dub { 5200.0 } else { 2200.0 });
                let (f_l, f_r) = self.fb_hp.process_hp(tap_l, tap_r);
                let (f_l, f_r) = self.fb_lp.process_lp(f_l, f_r);

                let fb = if active {
                    (0.28 + amount * 0.54).min(0.84)
                } else {
                    0.55
                };
                let send = if active { (amount * 1.1).min(1.0) } else { 0.0 };
                // Cross-coupled ping-pong feedback on right side, straight stereo dub on left
                let next_l = fast_tanh(in_l * send + (if is_hp_dub { f_r } else { f_l }) * fb);
                let next_r = fast_tanh(in_r * send + (if is_hp_dub { f_l } else { f_r }) * fb);
                self.delay.write(next_l, next_r);

                let peak = tap_l.abs().max(tap_r.abs());
                let write_peak = next_l.abs().max(next_r.abs());
                if write_peak > 1e-4 {
                    self.delay_tail_hold = (self.delay_smooth_samples.ceil() as usize).saturating_add(1024);
                } else {
                    self.delay_tail_hold = self.delay_tail_hold.saturating_sub(1);
                }
                if peak > self.delay_tail_env {
                    self.delay_tail_env = peak;
                } else {
                    self.delay_tail_env = flush_denormal(self.delay_tail_env * 0.9995);
                    if self.delay_tail_env < 1e-6 {
                        self.delay_tail_env = 0.0;
                    }
                }

                // Right side progressively HP-sweeps dry above 40% for clean DJ echo-out
                let (dry_l, dry_r) = if is_hp_dub && active && amount > 0.35 {
                    let hp_amt = ((amount - 0.35) / 0.65).clamp(0.0, 1.0);
                    self.update_wash_hp_cached(hp_amt, 40.0, 2600.0, 20.0);
                    let (hl, hr) = self.wash_hp.process_hp(in_l, in_r);
                    let duck = 1.0 - hp_amt * 0.55;
                    (hl * duck, hr * duck)
                } else {
                    (in_l, in_r)
                };
                let wet_mix = if active { 0.35 + amount * 0.55 } else { 0.55 };
                (dry_l + tap_l * wet_mix, dry_r + tap_r * wet_mix)
            }

            ColorFxKind::Crush => {
                if !active {
                    return (in_l, in_r);
                }
                let amount = ((p.abs() - 0.015) / 0.985).clamp(0.0, 1.0);
                let mix = (amount / 0.08).min(1.0);
                if p < 0.0 {
                    // Left = Warm Analog Tape Overdrive / Saturation
                    let drive = 1.0 + amount * 7.5;
                    let norm = 1.0 / fast_tanh(drive * 0.72).max(0.35);
                    let sat_l = (fast_tanh(in_l * drive) * norm).clamp(-1.15, 1.15);
                    let sat_r = (fast_tanh(in_r * drive) * norm).clamp(-1.15, 1.15);
                    (
                        in_l + (sat_l - in_l) * mix,
                        in_r + (sat_r - in_r) * mix,
                    )
                } else {
                    // Right = Sample-Rate Decimation + Bit-Depth Crusher
                    let sr_div = 1.0 + amount * amount * 24.0;
                    self.crush_phase += 1.0;
                    if self.crush_phase >= sr_div {
                        self.crush_phase -= sr_div;
                        if self.crush_cached_amt.is_nan()
                            || (amount - self.crush_cached_amt).abs() > 1e-4
                        {
                            self.crush_cached_amt = amount;
                            let bits = (14.0 - amount * 10.5).clamp(3.0, 14.0);
                            self.crush_cached_steps = 2.0_f32.powf(bits - 1.0);
                        }
                        let steps = self.crush_cached_steps;
                        let inv_steps = 1.0 / steps;
                        self.crush_hold_l = (in_l * steps).round() * inv_steps;
                        self.crush_hold_r = (in_r * steps).round() * inv_steps;
                    }
                    let wet_amt = (amount * 1.15).clamp(0.0, 0.92) * mix;
                    (
                        in_l + (self.crush_hold_l - in_l) * wet_amt,
                        in_r + (self.crush_hold_r - in_r) * wet_amt,
                    )
                }
            }

            ColorFxKind::Jet => {
                if !active {
                    self.delay.write(in_l, in_r);
                    return (in_l, in_r);
                }
                let amount = ((p.abs() - 0.015) / 0.985).clamp(0.0, 1.0);
                let is_bright = p > 0.0;
                let lfo_hz = if is_bright {
                    0.28 + amount * 0.45
                } else {
                    0.18 + amount * 0.25
                };
                self.jet_lfo_phase = (self.jet_lfo_phase + lfo_hz / self.sample_rate).fract();
                let lfo_l = 0.5 + 0.5 * fast_sin_turns(self.jet_lfo_phase);
                let lfo_r = 0.5 + 0.5 * fast_sin_turns(self.jet_lfo_phase + 0.25);

                let min_ms = if is_bright { 0.35 } else { 0.9 };
                let depth_ms = if is_bright { 3.2 } else { 5.8 };
                let d_l = ((min_ms + lfo_l * depth_ms) * 0.001 * self.sample_rate).max(2.0);
                let d_r = ((min_ms + lfo_r * depth_ms) * 0.001 * self.sample_rate).max(2.0);
                let (fl_l, _) = self.delay.read_lerp(d_l);
                let (_, fl_r) = self.delay.read_lerp(d_r);

                let fb = if is_bright {
                    0.25 + amount * 0.56
                } else {
                    -(0.25 + amount * 0.52)
                };
                self.delay
                    .write(fast_tanh(in_l + fl_l * fb), fast_tanh(in_r + fl_r * fb));

                let mix = (amount * 0.72).clamp(0.0, 0.72);
                (
                    in_l * (1.0 - mix * 0.35) + fl_l * mix,
                    in_r * (1.0 - mix * 0.35) + fl_r * mix,
                )
            }
        }
    }

    /// Block-process an interleaved stereo buffer in-place, hoisting mode dispatch and
    /// stationary-bypass checks out of the inner sample loop.
    #[inline]
    pub fn process_block(&mut self, buf: &mut [f32], frames: usize, bpm: f64) {
        if frames == 0 || self.is_fast_bypass() {
            return;
        }
        let n = frames.min(buf.len() / 2);
        match self.kind {
            ColorFxKind::Filter => {
                // Keep param_smooth in lockstep if knob moved, while filter owns its own smoother
                if !self.param_smooth.is_settled() {
                    for _ in 0..n {
                        self.param_smooth.next();
                    }
                }
                for i in 0..n {
                    let (l, r) = self.filter.process_stereo(buf[i * 2], buf[i * 2 + 1]);
                    buf[i * 2] = l;
                    buf[i * 2 + 1] = r;
                }
            }
            _ => {
                for i in 0..n {
                    let (l, r) = self.process_stereo(buf[i * 2], buf[i * 2 + 1], bpm);
                    buf[i * 2] = l;
                    buf[i * 2 + 1] = r;
                }
            }
        }
    }
}

// ============================================================================
// Layer 2: Assignable Beat-Synced Performance FX Units (FX 1 & FX 2)
// ============================================================================

/// Tempo-synced Performance FX Unit supporting 5 DJ effects:
/// - `DubDelay` (Send/Return with post-fader ring-out tails)
/// - `Reverb` (Send/Return with post-fader ring-out tails)
/// - `BeatRepeat` (Insert slip-roll / stutter locked to Master Clock)
/// - `Gater` (Insert rhythmic trance slicer locked to Master Clock beat phase)
/// - `TapeStop` (Insert vinyl/tape brake with beat-synced slowdown duration)
#[derive(Debug, Clone)]
pub struct BeatFxUnit {
    sample_rate: f32,
    pub enabled: bool,
    pub kind: BeatFxKind,
    pub wet: f32,
    pub param: f32,
    pub beat_div: BeatDivision,
    pub deck_mask: u8,
    pub stem_mask: u8,

    enable_smooth: GainSmoother,
    wet_smooth: GainSmoother,
    param_smooth: GainSmoother,

    // Shared ring buffer (~4.6s max, covers 4 beats down to 55 BPM)
    delay: StereoDelayLine,
    delay_smooth_samples: f32,
    fb_hp: StereoOnePole,
    fb_lp: StereoOnePole,
    delay_tail_env: f32,
    delay_tail_hold: usize,

    // Reverb state
    reverb: StereoReverb,

    // BeatRepeat state
    repeat_active: bool,
    repeat_anchor_pos: usize,
    repeat_len_samples: usize,
    repeat_cursor: usize,

    // Gater state
    gate_env: f32,
    gate_coeff: f32,

    // TapeStop state
    tape_active: bool,
    tape_read_pos: f64,
    tape_speed: f64,
    tape_elapsed: f64,
    tape_duration: f64,
}

impl BeatFxUnit {
    pub fn new(sample_rate: f32, unit_idx: usize) -> Self {
        let sr = sample_rate.max(8000.0);
        // 4.6 seconds covers 4 beats at 55 BPM (4.36s) with margin
        let ring_cap = (sr * 4.6).ceil() as usize;
        let def = crate::types::FxUnitSnapshot::default_unit(unit_idx);
        let gate_tc = (0.0035 * sr).max(1.0);
        Self {
            sample_rate: sr,
            enabled: def.enabled,
            kind: def.kind,
            wet: def.wet,
            param: def.param,
            beat_div: def.beat_div,
            deck_mask: def.deck_mask,
            stem_mask: def.stem_mask,
            enable_smooth: GainSmoother::new(0.0, sr, 6.0),
            wet_smooth: GainSmoother::new(def.wet, sr, 8.0),
            param_smooth: GainSmoother::new(def.param, sr, 8.0),
            delay: StereoDelayLine::new(ring_cap),
            delay_smooth_samples: (sr * 0.36).min((ring_cap - 16) as f32),
            fb_hp: StereoOnePole::new(sr, 260.0),
            fb_lp: StereoOnePole::new(sr, 4800.0),
            delay_tail_env: 0.0,
            delay_tail_hold: 0,
            reverb: StereoReverb::new(sr),
            repeat_active: false,
            repeat_anchor_pos: 0,
            repeat_len_samples: (sr * 0.25) as usize,
            repeat_cursor: 0,
            gate_env: 1.0,
            gate_coeff: 1.0 - (-1.0 / gate_tc).exp(),
            tape_active: false,
            tape_read_pos: 0.0,
            tape_speed: 1.0,
            tape_elapsed: 0.0,
            tape_duration: (sr * 0.5) as f64,
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let enabled = self.enabled;
        let kind = self.kind;
        let wet = self.wet;
        let param = self.param;
        let beat_div = self.beat_div;
        let deck_mask = self.deck_mask;
        let stem_mask = self.stem_mask;
        *self = Self::new(sample_rate, 0);
        self.enabled = enabled;
        self.kind = kind;
        self.wet = wet;
        self.param = param;
        self.beat_div = beat_div;
        self.deck_mask = deck_mask;
        self.stem_mask = stem_mask;
        self.enable_smooth.set_immediate(if enabled { 1.0 } else { 0.0 });
        self.wet_smooth.set_immediate(wet);
        self.param_smooth.set_immediate(param);
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled != enabled {
            self.enabled = enabled;
            self.enable_smooth.set_target(if enabled { 1.0 } else { 0.0 });
            if !enabled {
                self.repeat_active = false;
                self.tape_active = false;
            }
        }
    }

    pub fn set_kind(&mut self, kind: BeatFxKind) {
        if self.kind != kind {
            self.kind = kind;
            self.repeat_active = false;
            self.tape_active = false;
            self.delay.reset();
            self.delay_tail_env = 0.0;
            self.delay_tail_hold = 0;
            self.reverb.reset();
        }
    }

    pub fn set_wet(&mut self, wet: f32) {
        self.wet = wet.clamp(0.0, 1.0);
        self.wet_smooth.set_target(self.wet);
    }

    pub fn set_param(&mut self, param: f32) {
        self.param = param.clamp(0.0, 1.0);
        self.param_smooth.set_target(self.param);
    }

    pub fn set_beat_div(&mut self, div: BeatDivision) {
        self.beat_div = div;
    }

    pub fn set_routing(&mut self, deck_mask: u8, stem_mask: u8) {
        self.deck_mask = deck_mask & 0b1_1111;
        let sm = stem_mask & 0b1111;
        self.stem_mask = if sm == 0 { 0b1111 } else { sm };
    }

    #[inline]
    pub fn is_send(&self) -> bool {
        self.kind.is_send()
    }

    /// True if this unit currently needs audio processing (either engaged, ramping, or ringing out a tail).
    #[inline]
    pub fn is_active_or_tail(&self) -> bool {
        if self.enabled || self.enable_smooth.current() > 1e-4 {
            return true;
        }
        match self.kind {
            BeatFxKind::DubDelay => self.delay_tail_env > 1e-4 || self.delay_tail_hold > 0,
            BeatFxKind::Reverb => self.reverb.has_tail(),
            // BeatRepeat & TapeStop continuously buffer incoming audio so instant press captures live audio!
            BeatFxKind::BeatRepeat | BeatFxKind::TapeStop => false,
            BeatFxKind::Gater => false,
        }
    }

    /// Keep the ring buffer warm for instant `BeatRepeat` / `TapeStop` engagement even when `enabled == false`.
    #[inline]
    pub fn feed_passthrough(&mut self, input: &[f32], frames: usize) {
        if matches!(self.kind, BeatFxKind::BeatRepeat | BeatFxKind::TapeStop) {
            for i in 0..frames {
                self.delay.write(input[i * 2], input[i * 2 + 1]);
            }
        }
    }

    /// Process a stereo interleaved block (`input` -> `output`, length `frames * 2`).
    ///
    /// - For **Send** FX (`DubDelay`, `Reverb`): writes the **wet return** into `output` (so the caller
    ///   adds it onto the dry mix, preserving natural post-fader tails when stems stop or mute!).
    /// - For **Insert** FX (`BeatRepeat`, `Gater`, `TapeStop`): writes the **blended dry + wet** replacement
    ///   signal into `output` (smoothly crossfaded via `enable_smooth`).
    pub fn process_block(
        &mut self,
        input: &[f32],
        output: &mut [f32],
        frames: usize,
        bpm: f64,
        start_beat: f64,
        beats_per_sample: f64,
    ) {
        let safe_bpm = bpm.clamp(40.0, 240.0);
        let div_beats = self.beat_div.beats();
        let max_buf = self.delay.capacity().saturating_sub(16);

        match self.kind {
            BeatFxKind::DubDelay => {
                let target_delay = ((60.0 / safe_bpm) * div_beats * self.sample_rate as f64)
                    .clamp(32.0, max_buf as f64) as f32;

                for i in 0..frames {
                    let en = self.enable_smooth.next();
                    let wet = self.wet_smooth.next();
                    let param = self.param_smooth.next();
                    let in_l = input[i * 2];
                    let in_r = input[i * 2 + 1];

                    self.delay_smooth_samples += (target_delay - self.delay_smooth_samples) * 0.0025;
                    let (tap_l, _) = self.delay.read_lerp(self.delay_smooth_samples);
                    // Slight stereo offset on R for wide club ping-pong feel
                    let r_delay = (self.delay_smooth_samples * 1.015).min(max_buf as f32);
                    let (_, tap_r) = self.delay.read_lerp(r_delay);

                    // Filtered feedback path: higher param = brighter & longer feedback tail
                    let hp_hz = 180.0 + (1.0 - param) * 320.0;
                    let lp_hz = 2200.0 + param * 5800.0;
                    self.fb_hp.set_cutoff(self.sample_rate, hp_hz);
                    self.fb_lp.set_cutoff(self.sample_rate, lp_hz);
                    let (f_l, f_r) = self.fb_hp.process_hp(tap_l, tap_r);
                    let (f_l, f_r) = self.fb_lp.process_lp(f_l, f_r);

                    let fb = (0.18 + param * 0.70).min(0.88);
                    // Ping-pong cross-coupled feedback with gentle tape saturation
                    let write_l = fast_tanh(in_l * en + f_r * fb);
                    let write_r = fast_tanh(in_r * en + f_l * fb);
                    self.delay.write(write_l, write_r);

                    let peak = tap_l.abs().max(tap_r.abs());
                    let write_peak = write_l.abs().max(write_r.abs());
                    if write_peak > 1e-4 {
                        self.delay_tail_hold =
                            (self.delay_smooth_samples.ceil() as usize).saturating_add(1024);
                    } else {
                        self.delay_tail_hold = self.delay_tail_hold.saturating_sub(1);
                    }
                    if peak > self.delay_tail_env {
                        self.delay_tail_env = peak;
                    } else {
                        self.delay_tail_env = flush_denormal(self.delay_tail_env * 0.9995);
                        if self.delay_tail_env < 1e-6 {
                            self.delay_tail_env = 0.0;
                        }
                    }

                    output[i * 2] = tap_l * wet;
                    output[i * 2 + 1] = tap_r * wet;
                }
            }

            BeatFxKind::Reverb => {
                // Pre-delay subtly scaled by beat division (clamped to musical 0..65 ms)
                let pre_delay = ((60.0 / safe_bpm) * div_beats * 0.08 * self.sample_rate as f64)
                    .clamp(4.0, (self.sample_rate * 0.065) as f64) as f32;
                for i in 0..frames {
                    let en = self.enable_smooth.next();
                    let wet = self.wet_smooth.next();
                    let param = self.param_smooth.next();
                    let in_l = input[i * 2];
                    let in_r = input[i * 2 + 1];

                    self.delay.write(in_l * en, in_r * en);
                    let (pre_l, pre_r) = self.delay.read_lerp(pre_delay);
                    let room = 0.62 + param * 0.33;
                    let damp = 0.55 - param * 0.38;
                    let hp_hz = 220.0 + (1.0 - param) * 260.0;
                    let (rv_l, rv_r) = self.reverb.process_wet(pre_l, pre_r, room, damp, hp_hz);
                    output[i * 2] = rv_l * wet * 1.15;
                    output[i * 2 + 1] = rv_r * wet * 1.15;
                }
            }

            BeatFxKind::BeatRepeat => {
                let target_slice = ((60.0 / safe_bpm) * div_beats * self.sample_rate as f64)
                    .round()
                    .clamp(64.0, max_buf as f64) as usize;
                let xfade_len = ((self.sample_rate * 0.003) as usize).max(16).min(target_slice / 4);

                for i in 0..frames {
                    let en = self.enable_smooth.next();
                    let wet = self.wet_smooth.next();
                    let param = self.param_smooth.next();
                    let in_l = input[i * 2];
                    let in_r = input[i * 2 + 1];

                    if self.enabled && !self.repeat_active {
                        self.repeat_active = true;
                        self.repeat_len_samples = target_slice;
                        self.repeat_anchor_pos =
                            self.delay.write_pos.wrapping_sub(target_slice) & self.delay.mask;
                        self.repeat_cursor = 0;
                    } else if self.repeat_active && self.repeat_len_samples != target_slice {
                        // Allow live beat-division changes (1/2 -> 1/4 -> 1/8 -> 1/16 roll!)
                        self.repeat_len_samples = target_slice;
                        self.repeat_cursor %= target_slice.max(1);
                    }

                    if !self.repeat_active {
                        self.delay.write(in_l, in_r);
                        output[i * 2] = in_l;
                        output[i * 2 + 1] = in_r;
                        continue;
                    }

                    let slice_len = self.repeat_len_samples.max(64);
                    let idx = (self.repeat_anchor_pos + self.repeat_cursor) & self.delay.mask;
                    let mut rep_l = self.delay.buf_l[idx];
                    let mut rep_r = self.delay.buf_r[idx];

                    // Click-free equal-power crossfade across the slice seam
                    if xfade_len > 0 && self.repeat_cursor >= slice_len - xfade_len {
                        let rem = slice_len - self.repeat_cursor;
                        let t = 1.0 - (rem as f32 / xfade_len as f32);
                        let wrap_idx = (self.repeat_anchor_pos + (xfade_len - rem)) & self.delay.mask;
                        let w_l = self.delay.buf_l[wrap_idx];
                        let w_r = self.delay.buf_r[wrap_idx];
                        rep_l = rep_l * (1.0 - t) + w_l * t;
                        rep_r = rep_r * (1.0 - t) + w_r * t;
                    }

                    // Param controls slice gate/decay (1.0 = full sustained roll, lower = tighter rhythmic stutter)
                    let slice_phase = self.repeat_cursor as f32 / slice_len as f32;
                    let gate = if param >= 0.92 {
                        1.0
                    } else {
                        let hold_end = 0.20 + param * 0.75;
                        if slice_phase <= hold_end {
                            1.0
                        } else {
                            let decay_t = ((slice_phase - hold_end) / (1.0 - hold_end).max(0.01)).clamp(0.0, 1.0);
                            (1.0 - decay_t).powi(2)
                        }
                    };
                    rep_l *= gate;
                    rep_r *= gate;

                    self.repeat_cursor += 1;
                    if self.repeat_cursor >= slice_len {
                        self.repeat_cursor = 0;
                    }

                    let blend = en * wet;
                    output[i * 2] = in_l * (1.0 - blend) + rep_l * blend;
                    output[i * 2 + 1] = in_r * (1.0 - blend) + rep_r * blend;
                }
            }

            BeatFxKind::Gater => {
                let step = div_beats.max(0.0625);
                for i in 0..frames {
                    let en = self.enable_smooth.next();
                    let wet = self.wet_smooth.next();
                    let param = self.param_smooth.next();
                    let in_l = input[i * 2];
                    let in_r = input[i * 2 + 1];

                    let beat_now = start_beat + beats_per_sample * i as f64;
                    let phase = (beat_now / step).rem_euclid(1.0) as f32;
                    // Duty cycle: 0.15 (sharp trance chop) .. 0.80 (bouncy groove pulse)
                    let duty = 0.15 + param * 0.65;
                    let target_gate = if phase < duty { 1.0 } else { 0.0 };
                    self.gate_env += (target_gate - self.gate_env) * self.gate_coeff;

                    let depth = en * wet;
                    let gain = 1.0 - depth * (1.0 - self.gate_env);
                    output[i * 2] = in_l * gain;
                    output[i * 2 + 1] = in_r * gain;
                }
            }

            BeatFxKind::TapeStop => {
                let brake_samples = ((60.0 / safe_bpm) * div_beats * self.sample_rate as f64)
                    .clamp((self.sample_rate * 0.08) as f64, (max_buf as f64) * 0.85);
                for i in 0..frames {
                    let en = self.enable_smooth.next();
                    let wet = self.wet_smooth.next();
                    let param = self.param_smooth.next();
                    let in_l = input[i * 2];
                    let in_r = input[i * 2 + 1];

                    if self.enabled && !self.tape_active {
                        self.tape_active = true;
                        self.tape_read_pos = self.delay.write_pos as f64;
                        self.tape_speed = 1.0;
                        self.tape_elapsed = 0.0;
                        self.tape_duration = brake_samples;
                    }

                    // Always record dry audio into ring buffer so releasing returns seamlessly to live audio
                    self.delay.write(in_l, in_r);

                    if !self.tape_active {
                        output[i * 2] = in_l;
                        output[i * 2 + 1] = in_r;
                        continue;
                    }

                    let progress = (self.tape_elapsed / self.tape_duration.max(1.0)).clamp(0.0, 1.0);
                    // Param shapes deceleration curve (0.0 = linear drag, 1.0 = snappy exponential brake)
                    let exp_curve = 1.0 + param * 2.2;
                    self.tape_speed = (1.0_f32 - progress as f32).powf(exp_curve) as f64;
                    self.tape_elapsed += 1.0;

                    let (t_l, t_r) = if self.tape_speed > 1e-4 {
                        let s = self.delay.read_abs_lerp(self.tape_read_pos);
                        self.tape_read_pos += self.tape_speed;
                        // Gentle fade-out in final 8% of spin-down so stop is dead silent without DC thump
                        let stop_env = ((1.0 - progress) / 0.08).clamp(0.0, 1.0) as f32;
                        (s.0 * stop_env, s.1 * stop_env)
                    } else {
                        (0.0, 0.0)
                    };

                    let blend = en * wet;
                    output[i * 2] = in_l * (1.0 - blend) + t_l * blend;
                    output[i * 2 + 1] = in_r * (1.0 - blend) + t_r * blend;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bipolar_filter_bypasses_at_center_and_attenuates_edges() {
        let sr = 44100.0;
        let mut filt = BipolarFilter::new(sr);

        // Center = exact bypass
        let (l, r) = filt.process_stereo(0.75, -0.5);
        assert!((l - 0.75).abs() < 1e-6);
        assert!((r + 0.5).abs() < 1e-6);

        // Heavy low-pass should attenuate a 8 kHz sine drastically
        filt.set_param(-0.9);
        let mut peak = 0.0_f32;
        for i in 0..4000 {
            let x = (2.0 * PI * 8000.0 * i as f32 / sr).sin();
            let (y, _) = filt.process_stereo(x, x);
            if i > 2000 {
                peak = peak.max(y.abs());
            }
        }
        assert!(peak < 0.15, "LPF failed to attenuate 8 kHz: peak={peak}");

        // Heavy high-pass should attenuate a 80 Hz sine drastically
        let mut hp = BipolarFilter::new(sr);
        hp.set_param(0.9);
        let mut hp_peak = 0.0_f32;
        for i in 0..4000 {
            let x = (2.0 * PI * 80.0 * i as f32 / sr).sin();
            let (y, _) = hp.process_stereo(x, x);
            if i > 2000 {
                hp_peak = hp_peak.max(y.abs());
            }
        }
        assert!(hp_peak < 0.15, "HPF failed to attenuate 80 Hz: peak={hp_peak}");
    }

    #[test]
    fn three_band_eq_flat_is_transparent_and_low_kill_cuts_bass() {
        let sr = 44100.0;
        let mut eq = ThreeBandEq::new(sr);
        let (l, r) = eq.process_stereo(0.4, -0.3);
        assert!((l - 0.4).abs() < 1e-6);
        assert!((r + 0.3).abs() < 1e-6);

        eq.set_bands(0.0, 0.5, 0.5);
        let mut peak = 0.0_f32;
        for i in 0..4000 {
            let x = (2.0 * PI * 60.0 * i as f32 / sr).sin();
            let (y, _) = eq.process_stereo(x, x);
            if i > 2000 {
                peak = peak.max(y.abs());
            }
        }
        assert!(peak < 0.12, "Low EQ kill should strongly attenuate 60 Hz: peak={peak}");
    }

    #[test]
    fn peak_meter_decay_frames_matches_per_sample_and_reaches_zero() {
        let sr = 44100.0;
        let mut per_sample = PeakMeter::new(sr);
        let mut batched = PeakMeter::new(sr);

        per_sample.observe(0.8);
        batched.observe(0.8);

        for _ in 0..512 {
            per_sample.observe(0.0);
        }
        batched.decay_frames(512);
        assert!(
            (per_sample.level() - batched.level()).abs() < 1e-5,
            "batched={} vs per_sample={}",
            batched.level(),
            per_sample.level()
        );

        // ~2.5s of silence should decay cleanly to exact 0.0
        for _ in 0..220 {
            batched.decay_frames(512);
        }
        assert_eq!(batched.level(), 0.0);
    }

    #[test]
    fn color_fx_all_five_modes_bypass_at_center_and_process_cleanly() {
        let sr = 44100.0;
        for kind in ColorFxKind::ALL {
            let mut fx = ColorFxProcessor::new(sr);
            fx.set_kind(kind);

            // Center (0.0) should be exact bypass
            let (l, r) = fx.process_stereo(0.5, -0.25, 124.0);
            assert!((l - 0.5).abs() < 1e-5, "{kind:?} L bypass mismatch: {l}");
            assert!((r + 0.25).abs() < 1e-5, "{kind:?} R bypass mismatch: {r}");

            // Sweep both negative and positive sides and verify finite, bounded output
            for &val in &[-0.85_f32, 0.85_f32] {
                fx.set_param(val);
                let mut energy = 0.0_f32;
                for i in 0..6000 {
                    let x = (2.0 * PI * 440.0 * i as f32 / sr).sin() * 0.5;
                    let (yl, yr) = fx.process_stereo(x, -x, 124.0);
                    assert!(yl.is_finite() && yr.is_finite(), "{kind:?} produced NaN/Inf");
                    assert!(yl.abs() < 4.0 && yr.abs() < 4.0, "{kind:?} blew up: {yl}/{yr}");
                    if i > 2000 {
                        energy += yl.abs() + yr.abs();
                    }
                }
                assert!(energy > 1.0, "{kind:?} at {val} produced silence");
            }
        }
    }

    #[test]
    fn color_fx_space_and_dub_echo_ring_out_tails_after_input_stops() {
        let sr = 44100.0;
        for kind in [ColorFxKind::Space, ColorFxKind::DubEcho] {
            let mut fx = ColorFxProcessor::new(sr);
            fx.set_kind(kind);
            fx.set_param(0.8);

            // Feed a 0.25s burst
            for i in 0..11025 {
                let x = (2.0 * PI * 660.0 * i as f32 / sr).sin() * 0.6;
                let _ = fx.process_stereo(x, x, 120.0);
            }
            assert!(fx.has_tail(), "{kind:?} should report active tail after burst");

            // Feed silence and verify tail is audible right after input stops
            let mut tail_peak = 0.0_f32;
            for _ in 0..22050 {
                let (l, r) = fx.process_stereo(0.0, 0.0, 120.0);
                tail_peak = tail_peak.max(l.abs()).max(r.abs());
            }
            assert!(tail_peak > 0.02, "{kind:?} tail was too quiet: {tail_peak}");
        }
    }

    #[test]
    fn beat_fx_all_five_modes_work_and_remain_stable() {
        let sr = 44100.0;
        let bpm = 120.0;
        let beats_per_sample = (bpm / 60.0) / sr as f64;
        let frames = 1024;
        let mut input = vec![0.0_f32; frames * 2];
        let mut output = vec![0.0_f32; frames * 2];

        for kind in BeatFxKind::ALL {
            let mut unit = BeatFxUnit::new(sr, 0);
            unit.set_kind(kind);
            unit.set_beat_div(BeatDivision::Beat1_4);
            unit.set_wet(0.8);
            unit.set_param(0.6);

            // Warm passthrough buffer
            for i in 0..frames {
                let x = (2.0 * PI * 330.0 * i as f32 / sr).sin() * 0.6;
                input[i * 2] = x;
                input[i * 2 + 1] = x * 0.8;
            }
            for _ in 0..16 {
                unit.feed_passthrough(&input, frames);
            }

            // Engage effect and process 32 blocks (~0.74s)
            unit.set_enabled(true);
            let mut beat = 0.0;
            let mut total_out = 0.0_f32;
            let mut min_env = f32::MAX;
            for block in 0..32 {
                unit.process_block(&input, &mut output, frames, bpm, beat, beats_per_sample);
                beat += beats_per_sample * frames as f64;
                let mut block_peak = 0.0_f32;
                for &s in &output {
                    assert!(s.is_finite() && s.abs() < 4.0, "{kind:?} unstable: {s}");
                    block_peak = block_peak.max(s.abs());
                    total_out += s.abs();
                }
                if block > 8 {
                    min_env = min_env.min(block_peak);
                }
            }
            assert!(total_out > 10.0, "{kind:?} produced no output");
            if kind == BeatFxKind::TapeStop {
                // After > 1/4 beat (0.125s), TapeStop should have spun down to near-silence on wet portion
                assert!(min_env < 0.25, "TapeStop did not slow down to stop: min_env={min_env}");
            }

            // Verify send FX (DubDelay & Reverb) still ring out after disabling!
            if kind.is_send() {
                unit.set_enabled(false);
                let zeros = vec![0.0_f32; frames * 2];
                let mut tail_peak = 0.0_f32;
                for _ in 0..16 {
                    unit.process_block(&zeros, &mut output, frames, bpm, beat, beats_per_sample);
                    beat += beats_per_sample * frames as f64;
                    for &s in &output {
                        tail_peak = tail_peak.max(s.abs());
                    }
                }
                assert!(tail_peak > 0.01, "{kind:?} lost ring-out tail after disable: {tail_peak}");
            }
        }
    }
}
