//! Zero-allocation real-time audio DSP blocks safe for the CoreAudio callback thread.
//!
//! Includes:
//! - Stereo Bipolar HP/LP resonant State-Variable Filter (`BipolarFilter`)
//! - 5-Mode Switchable Bipolar Color FX (`ColorFxProcessor`: Filter, Space, DubEcho, Crush, Jet)
//! - 5-Mode Beat-Synced Performance FX Units (`BeatFxUnit`: DubDelay, Reverb, BeatRepeat, Gater, TapeStop)
//! - Stereo 3-Band DJ Isolator/Shelving EQ (Low / Mid / High per deck)
//! - Click-free exponential gain smoother
//! - Equal-power crossfader law & Peak Meter

use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_2, PI, TAU};
use std::sync::Arc;

use crate::superknob::{CompiledSuperknob, SuperknobProcessor};
use crate::types::{BeatDivision, BeatFxKind, ColorFxKind, StopFxKind};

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

    fn set_high_pass(&mut self, sr: f32, freq: f32, q: f32) {
        let fc = freq.clamp(5.0, sr * 0.45);
        let w0 = 2.0 * PI * fc / sr;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.1));

        let b0 = (1.0 + cos_w0) * 0.5;
        let b1 = -(1.0 + cos_w0);
        let b2 = (1.0 + cos_w0) * 0.5;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;
        self.apply_norm(b0, b1, b2, a0, a1, a2);
    }

    fn reset(&mut self) {
        self.z1_l = 0.0;
        self.z2_l = 0.0;
        self.z1_r = 0.0;
        self.z2_r = 0.0;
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
pub(crate) fn flush_denormal(v: f32) -> f32 {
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

/// C1-continuous safety soft clipper: bit-transparent below `0.95` (-0.45 dBFS),
/// smoothly saturating asymptotically to `0.995` with continuous value and slope at the knee.
#[inline]
pub fn soft_clip(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    const KNEE: f32 = 0.95;
    const CEIL: f32 = 0.995;
    const HEADROOM: f32 = CEIL - KNEE;
    let ax = x.abs();
    if ax <= KNEE {
        x
    } else {
        let excess = (ax - KNEE) / HEADROOM;
        let y = KNEE + HEADROOM * fast_tanh(excess);
        y.copysign(x)
    }
}

/// 28 Hz 2nd-order Butterworth stereo subsonic high-pass filter / DC blocker.
/// Strips inaudible DC offset and sub-25 Hz rumble before the Master Limiter so stacked beats
/// don't waste headroom or trigger false gain reduction.
#[derive(Debug, Clone, Copy)]
pub struct SubsonicFilter {
    biquad: StereoBiquad,
    cutoff_hz: f32,
}

impl SubsonicFilter {
    pub fn new(sample_rate: f32) -> Self {
        let mut s = Self {
            biquad: StereoBiquad::identity(),
            cutoff_hz: 28.0,
        };
        s.set_sample_rate(sample_rate);
        s
    }

    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let sr = sample_rate.max(8000.0);
        self.biquad.set_high_pass(sr, self.cutoff_hz, FRAC_1_SQRT_2);
        self.biquad.reset();
    }

    pub fn reset(&mut self) {
        self.biquad.reset();
    }

    #[inline]
    pub fn process_stereo(&mut self, in_l: f32, in_r: f32) -> (f32, f32) {
        self.biquad.process_stereo(in_l, in_r)
    }
}

/// Zero-allocation, stereo-linked 3 ms lookahead brickwall limiter with exact O(1) sliding-window
/// peak detection, dual-stage musical release, and moving-average attack envelope.
///
/// Guarantees **zero overshoot** above `ceiling` (`-0.5 dBFS` by default) for any transient or
/// multi-beat stacked overload while keeping kicks punchy and distortion-free.
#[derive(Debug, Clone)]
pub struct LookaheadLimiter {
    ceiling: f32,
    lookahead: usize,

    delay_l: Vec<f32>,
    delay_r: Vec<f32>,
    delay_mask: usize,
    delay_write: usize,

    deque_pos: Vec<u64>,
    deque_val: Vec<f32>,
    deque_mask: usize,
    deque_head: usize,
    deque_tail: usize,
    tick: u64,

    held_gain: f32,
    slow_gain: f32,
    slow_attack_coeff: f32,
    fast_release_coeff: f32,
    slow_release_coeff: f32,

    ma_buf: Vec<f32>,
    ma_idx: usize,
    ma_sum: f64,

    gr_db_env: f32,
    gr_release_coeff: f32,
}

impl LookaheadLimiter {
    /// Create a new stereo-linked 3 ms lookahead brickwall limiter with `ceiling_db` (e.g. `-0.5`).
    pub fn new(sample_rate: f32, ceiling_db: f32) -> Self {
        let sr = sample_rate.max(8000.0);
        let ceiling = 10.0_f32.powf(ceiling_db.clamp(-12.0, -0.05) / 20.0);
        let lookahead = (0.003 * sr).round().clamp(16.0, 512.0) as usize;
        let cap = (lookahead + 1).next_power_of_two();
        let mask = cap - 1;

        Self {
            ceiling,
            lookahead,
            delay_l: vec![0.0; cap],
            delay_r: vec![0.0; cap],
            delay_mask: mask,
            delay_write: 0,
            deque_pos: vec![0; cap],
            deque_val: vec![0.0; cap],
            deque_mask: mask,
            deque_head: 0,
            deque_tail: 0,
            tick: 0,
            held_gain: 1.0,
            slow_gain: 1.0,
            slow_attack_coeff: (-1.0 / (0.015 * sr).max(1.0)).exp(),
            fast_release_coeff: (-1.0 / (0.045 * sr).max(1.0)).exp(),
            slow_release_coeff: (-1.0 / (0.180 * sr).max(1.0)).exp(),
            ma_buf: vec![1.0; lookahead],
            ma_idx: 0,
            ma_sum: lookahead as f64,
            gr_db_env: 0.0,
            gr_release_coeff: (-1.0 / (0.180 * sr).max(1.0)).exp(),
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        let ceiling_db = 20.0 * self.ceiling.log10();
        *self = Self::new(sample_rate, ceiling_db);
    }

    pub fn reset(&mut self) {
        self.delay_l.fill(0.0);
        self.delay_r.fill(0.0);
        self.delay_write = 0;
        self.deque_head = 0;
        self.deque_tail = 0;
        self.tick = 0;
        self.held_gain = 1.0;
        self.slow_gain = 1.0;
        self.ma_buf.fill(1.0);
        self.ma_idx = 0;
        self.ma_sum = self.lookahead as f64;
        self.gr_db_env = 0.0;
    }

    #[inline]
    pub fn ceiling(&self) -> f32 {
        self.ceiling
    }

    /// Delay introduced in samples (`lookahead - 1`, ~3 ms).
    #[inline]
    pub fn latency_frames(&self) -> usize {
        self.lookahead.saturating_sub(1)
    }

    /// Smoothed active gain reduction in dB (`0.0` = idle, positive dB = attenuation).
    #[inline]
    pub fn gr_db(&self) -> f32 {
        self.gr_db_env
    }

    /// Decay the GR meter across `frames` silent/bypassed samples in O(1) time.
    #[inline]
    pub fn decay_gr(&mut self, frames: usize) {
        if self.gr_db_env > 0.0 && frames > 0 {
            let next = flush_denormal(self.gr_db_env * self.gr_release_coeff.powi(frames as i32));
            self.gr_db_env = if next < 1e-3 { 0.0 } else { next };
        }
    }

    #[inline]
    pub fn process_stereo(&mut self, in_l: f32, in_r: f32) -> (f32, f32) {
        let safe_l = if in_l.is_finite() { in_l } else { 0.0 };
        let safe_r = if in_r.is_finite() { in_r } else { 0.0 };

        // 1. Push into lookahead delay line and read the sample exiting after `lookahead - 1` frames
        self.delay_l[self.delay_write] = safe_l;
        self.delay_r[self.delay_write] = safe_r;
        let read_idx = self.delay_write.wrapping_sub(self.lookahead - 1) & self.delay_mask;
        let del_l = self.delay_l[read_idx];
        let del_r = self.delay_r[read_idx];
        self.delay_write = (self.delay_write + 1) & self.delay_mask;

        // 2. Stereo-linked exact sliding-window peak over `[tick - lookahead + 1 ..= tick]`
        let peak = safe_l.abs().max(safe_r.abs());
        let t = self.tick;
        let min_valid_tick = t.saturating_sub((self.lookahead - 1) as u64);
        while self.deque_head != self.deque_tail && self.deque_pos[self.deque_head] < min_valid_tick
        {
            self.deque_head = (self.deque_head + 1) & self.deque_mask;
        }
        while self.deque_head != self.deque_tail {
            let back = self.deque_tail.wrapping_sub(1) & self.deque_mask;
            if self.deque_val[back] <= peak {
                self.deque_tail = back;
            } else {
                break;
            }
        }
        self.deque_pos[self.deque_tail] = t;
        self.deque_val[self.deque_tail] = peak;
        self.deque_tail = (self.deque_tail + 1) & self.deque_mask;
        self.tick = t + 1;

        let win_peak = self.deque_val[self.deque_head];
        let target_gain = if win_peak > self.ceiling {
            (self.ceiling / win_peak).clamp(1e-4, 1.0)
        } else {
            1.0
        };

        // 3. Dual-stage adaptive release (fast on isolated transients, smooth on sustained stacked beats)
        if target_gain < self.slow_gain {
            self.slow_gain = target_gain + (self.slow_gain - target_gain) * self.slow_attack_coeff;
        } else {
            self.slow_gain =
                target_gain + (self.slow_gain - target_gain) * self.slow_release_coeff;
        }

        if target_gain < self.held_gain {
            self.held_gain = target_gain;
        } else {
            let fast_target = target_gain.min(self.slow_gain);
            if self.held_gain < fast_target {
                self.held_gain =
                    fast_target + (self.held_gain - fast_target) * self.fast_release_coeff;
            } else {
                self.held_gain =
                    target_gain + (self.held_gain - target_gain) * self.slow_release_coeff;
            }
        }

        // 4. Exact `lookahead`-sample moving-average gain ramp -> guarantees zero overshoot at peak exit!
        let old = self.ma_buf[self.ma_idx];
        self.ma_buf[self.ma_idx] = self.held_gain;
        self.ma_sum += (self.held_gain - old) as f64;
        self.ma_idx += 1;
        if self.ma_idx >= self.lookahead {
            self.ma_idx = 0;
            let mut sum = 0.0_f64;
            for &v in &self.ma_buf {
                sum += v as f64;
            }
            self.ma_sum = sum;
        }
        let env_gain = ((self.ma_sum / self.lookahead as f64) as f32).clamp(0.0, 1.0);

        // 5. Track peak-held gain reduction in dB (skip log10 when idle)
        if env_gain < 0.9995 {
            let inst_gr_db = (-20.0 * env_gain.max(1e-4).log10()).clamp(0.0, 24.0);
            if inst_gr_db > self.gr_db_env {
                self.gr_db_env = inst_gr_db;
            } else {
                self.gr_db_env = flush_denormal(self.gr_db_env * self.gr_release_coeff);
            }
        } else if self.gr_db_env > 0.0 {
            let next = flush_denormal(self.gr_db_env * self.gr_release_coeff);
            self.gr_db_env = if next < 1e-3 { 0.0 } else { next };
        }

        (del_l * env_gain, del_r * env_gain)
    }
}

/// Fast smooth sine approximation for phase in `[0.0, 1.0)` turns (~0.001 max error, zero libm calls).
#[inline]
pub(crate) fn fast_sin_turns(phase: f32) -> f32 {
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
pub(crate) struct StereoDelayLine {
    buf_l: Vec<f32>,
    buf_r: Vec<f32>,
    mask: usize,
    write_pos: usize,
}

impl StereoDelayLine {
    pub(crate) fn new(min_samples: usize) -> Self {
        let len = min_samples.max(64).next_power_of_two();
        Self {
            buf_l: vec![0.0; len],
            buf_r: vec![0.0; len],
            mask: len - 1,
            write_pos: 0,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.buf_l.fill(0.0);
        self.buf_r.fill(0.0);
        self.write_pos = 0;
    }

    #[inline]
    pub(crate) fn capacity(&self) -> usize {
        self.buf_l.len()
    }

    #[inline]
    pub(crate) fn write(&mut self, l: f32, r: f32) {
        self.buf_l[self.write_pos] = flush_denormal(l);
        self.buf_r[self.write_pos] = flush_denormal(r);
        self.write_pos = (self.write_pos + 1) & self.mask;
    }

    /// Read `(l, r)` at fractional `delay_samples` behind the most recently written sample.
    #[inline]
    pub(crate) fn read_lerp(&self, delay_samples: f32) -> (f32, f32) {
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
    pub(crate) fn read_abs_lerp(&self, abs_pos: f64) -> (f32, f32) {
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
pub(crate) struct StereoOnePole {
    z_l: f32,
    z_r: f32,
    coeff: f32,
    cached_sr: f32,
    cached_fc: f32,
}

impl StereoOnePole {
    pub(crate) fn new(sample_rate: f32, cutoff_hz: f32) -> Self {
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
    pub(crate) fn set_cutoff(&mut self, sample_rate: f32, cutoff_hz: f32) {
        let sr = sample_rate.max(8000.0);
        let fc = cutoff_hz.clamp(15.0, sr * 0.45);
        if (fc - self.cached_fc).abs() <= 0.25 && (sr - self.cached_sr).abs() <= 1.0 {
            return;
        }
        self.cached_sr = sr;
        self.cached_fc = fc;
        self.coeff = (-TAU * fc / sr).exp();
    }

    pub(crate) fn reset(&mut self) {
        self.z_l = 0.0;
        self.z_r = 0.0;
    }

    #[inline]
    pub(crate) fn process_lp(&mut self, x_l: f32, x_r: f32) -> (f32, f32) {
        let a = 1.0 - self.coeff;
        self.z_l = flush_denormal(self.z_l * self.coeff + x_l * a);
        self.z_r = flush_denormal(self.z_r * self.coeff + x_r * a);
        (self.z_l, self.z_r)
    }

    #[inline]
    pub(crate) fn process_hp(&mut self, x_l: f32, x_r: f32) -> (f32, f32) {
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
pub(crate) struct StereoReverb {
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

    pub(crate) fn new(sample_rate: f32) -> Self {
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

    pub(crate) fn reset(&mut self) {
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
    pub(crate) fn has_tail(&self) -> bool {
        self.tail_env > 1e-4
    }

    /// Process one stereo sample, returning the pure wet reverb signal.
    #[inline]
    pub(crate) fn process_wet(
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

/// 1-Knob Bipolar Color FX Processor (`-1.0` .. `0.0` bypass .. `+1.0`) supporting 5 DJ modes
/// (`Filter`, `Space`, `DubEcho`, `Crush`, `Jet`) plus any modular multi-FX `SuperknobProcessor`.
#[derive(Debug, Clone)]
pub struct ColorFxProcessor {
    sample_rate: f32,
    kind: ColorFxKind,
    superknob: Option<Box<SuperknobProcessor>>,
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
            superknob: None,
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
        let mut superknob = self.superknob.take();
        *self = Self::new(sr);
        self.kind = kind;
        self.param_smooth.set_immediate(target);
        if let Some(sk) = superknob.as_mut() {
            sk.set_sample_rate(sr);
            sk.set_param(target);
        }
        self.superknob = superknob;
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
        if let Some(sk) = self.superknob.as_mut() {
            sk.reset();
        }
    }

    /// Switch to a classic Color FX mode, returning any previously installed `SuperknobProcessor`
    /// so the caller can defer-drop it off the real-time thread.
    pub fn set_kind(&mut self, kind: ColorFxKind) -> Option<Box<SuperknobProcessor>> {
        let old_sk = self.superknob.take();
        if self.kind != kind || old_sk.is_some() {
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
        old_sk
    }

    /// Install a pre-built `SuperknobProcessor` onto this lane, returning any previous one
    /// for deferred drop off the audio thread.
    pub fn set_superknob(
        &mut self,
        mut processor: Box<SuperknobProcessor>,
    ) -> Option<Box<SuperknobProcessor>> {
        processor.set_param(self.param_smooth.target);
        self.superknob.replace(processor)
    }

    /// Hot-swap a live Superknob's compiled mappings/base parameters without resetting delay/reverb
    /// buffers, when its `preset_id_hash` and stage topology match. Returns the replaced `Arc`
    /// for deferred drop off-thread.
    pub fn update_superknob_config(
        &mut self,
        preset_id_hash: u64,
        compiled: &Arc<CompiledSuperknob>,
    ) -> Option<Arc<CompiledSuperknob>> {
        if let Some(sk) = self.superknob.as_mut() {
            if sk.preset_id_hash() == preset_id_hash && sk.matches_topology(compiled) {
                return Some(sk.swap_config(Arc::clone(compiled)));
            }
        }
        None
    }

    pub fn kind(&self) -> ColorFxKind {
        self.kind
    }

    /// True when this lane's active FX should run post-fader so reverb/delay tails ring out cleanly.
    #[inline]
    pub fn is_post_fader(&self) -> bool {
        if let Some(sk) = self.superknob.as_deref() {
            return sk.is_post_fader();
        }
        matches!(self.kind, ColorFxKind::Space | ColorFxKind::DubEcho)
    }

    #[inline]
    pub fn set_param(&mut self, value: f32) {
        let v = value.clamp(-1.0, 1.0);
        self.param_smooth.set_target(v);
        if let Some(sk) = self.superknob.as_mut() {
            sk.set_param(v);
        } else if self.kind == ColorFxKind::Filter {
            self.filter.set_param(v);
        }
    }

    /// True when `Space`, `DubEcho`, or an active Superknob still has an audible decaying tail.
    #[inline]
    pub fn has_tail(&self) -> bool {
        if let Some(sk) = self.superknob.as_deref() {
            return sk.has_tail();
        }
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
        if let Some(sk) = self.superknob.as_deref() {
            return sk.is_fast_bypass();
        }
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
        if let Some(sk) = self.superknob.as_mut() {
            let _ = self.param_smooth.next();
            return sk.process_stereo(in_l, in_r, bpm);
        }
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
        if let Some(sk) = self.superknob.as_mut() {
            if !self.param_smooth.is_settled() {
                for _ in 0..n {
                    self.param_smooth.next();
                }
            }
            sk.process_block(buf, n, bpm);
            return;
        }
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
    pub lane_mask: u16,
    pub master: bool,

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
            lane_mask: def.lane_mask,
            master: def.master,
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
        let lane_mask = self.lane_mask;
        let master = self.master;
        *self = Self::new(sample_rate, 0);
        self.enabled = enabled;
        self.kind = kind;
        self.wet = wet;
        self.param = param;
        self.beat_div = beat_div;
        self.lane_mask = lane_mask;
        self.master = master;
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

    pub fn set_routing(&mut self, lane_mask: u16, master: bool) {
        self.lane_mask = lane_mask;
        self.master = master;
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

// ============================================================================
// Layer 3: Per-Sample Stop Transition FX (`StopTailFx`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TailBankState {
    Idle,
    /// Silently pre-capturing dry audio from the currently playing slot (0% wet output).
    Armed,
    /// Ringing out a post-stop EchoOut / ReverbOut / DubWash tail.
    Tailing,
    /// Rapid 6 ms click-free mute ramp (triggered by panic / double-stop).
    Killing,
}

/// One pre-allocated Stop FX bank (2 banks per `StopTailFx` allow overlapping same-lane tails
/// with zero real-time allocations and zero buffer copies).
#[derive(Debug, Clone)]
struct StopTailBank {
    sample_rate: f32,
    state: TailBankState,
    kind: StopFxKind,
    slot_idx: Option<usize>,
    beats: f32,
    decay: f32,
    dirty: bool,

    delay: StereoDelayLine,
    delay_smooth_samples: f32,
    fb_hp: StereoOnePole,
    fb_lp: StereoOnePole,
    delay_tail_env: f32,
    delay_tail_hold: usize,

    reverb: StereoReverb,

    wet_env: f32,
    wet_step: f32,
    kill_env: f32,
    kill_step: f32,
    /// True while the stopped voice is still executing its ~20 ms dry fade-out into this bank.
    accepting_fade_feed: bool,
}

impl StopTailBank {
    fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(8000.0);
        // 2.6 s ring buffer covers up to 2 beats down to 46 BPM and 4 beats down to 92 BPM
        let delay_cap = (sr * 2.6).ceil() as usize;
        Self {
            sample_rate: sr,
            state: TailBankState::Idle,
            kind: StopFxKind::None,
            slot_idx: None,
            beats: 0.75,
            decay: 0.62,
            dirty: false,
            delay: StereoDelayLine::new(delay_cap),
            delay_smooth_samples: (sr * 0.36).min((delay_cap - 16) as f32),
            fb_hp: StereoOnePole::new(sr, 280.0),
            fb_lp: StereoOnePole::new(sr, 4800.0),
            delay_tail_env: 0.0,
            delay_tail_hold: 0,
            reverb: StereoReverb::new(sr),
            wet_env: 0.0,
            wet_step: 1.0 / (0.020 * sr).max(32.0),
            kill_env: 1.0,
            kill_step: 1.0 / (0.006 * sr).max(32.0),
            accepting_fade_feed: false,
        }
    }

    fn reset_buffers(&mut self) {
        if self.dirty {
            self.delay.reset();
            self.reverb.reset();
            self.fb_hp.reset();
            self.fb_lp.reset();
            self.dirty = false;
        }
        self.delay_tail_env = 0.0;
        self.delay_tail_hold = 0;
        self.wet_env = 0.0;
        self.kill_env = 1.0;
        self.accepting_fade_feed = false;
    }

    fn arm(&mut self, slot_idx: usize, kind: StopFxKind, beats: f32, decay: f32, bpm: f64) {
        if !kind.is_tail_fx() {
            self.state = TailBankState::Idle;
            self.kind = StopFxKind::None;
            self.slot_idx = None;
            return;
        }
        let same_slot_armed = self.state == TailBankState::Armed && self.slot_idx == Some(slot_idx);
        if !same_slot_armed {
            self.reset_buffers();
        } else if self.kind != kind {
            // Switching between Echo / Reverb / DubWash on the live slot clears stale tank state cleanly
            self.reset_buffers();
        }
        self.state = TailBankState::Armed;
        self.kind = kind;
        self.slot_idx = Some(slot_idx);
        self.beats = beats.clamp(0.25, 8.0);
        self.decay = decay.clamp(0.0, 1.0);
        let safe_bpm = bpm.clamp(40.0, 240.0) as f32;
        let max_d = (self.delay.capacity().saturating_sub(16)) as f32;
        self.delay_smooth_samples = ((60.0 / safe_bpm) * self.beats * self.sample_rate).clamp(64.0, max_d);
    }

    #[inline]
    fn capture_block(&mut self, buf: &[f32], frames: usize) {
        if self.state != TailBankState::Armed || frames == 0 {
            return;
        }
        let n = frames.min(buf.len() / 2);
        match self.kind {
            StopFxKind::EchoOut => {
                for i in 0..n {
                    let l = buf[i * 2];
                    let r = buf[i * 2 + 1];
                    if l.abs().max(r.abs()) > 1e-6 {
                        self.dirty = true;
                    }
                    self.delay.write(l, r);
                }
            }
            StopFxKind::ReverbOut => {
                let room = 0.74 + self.decay * 0.21;
                let damp = 0.48 - self.decay * 0.30;
                let hp_hz = 260.0 + (1.0 - self.decay) * 180.0;
                for i in 0..n {
                    let l = buf[i * 2];
                    let r = buf[i * 2 + 1];
                    if l.abs().max(r.abs()) > 1e-6 {
                        self.dirty = true;
                    }
                    let _ = self.reverb.process_wet(l, r, room, damp, hp_hz);
                }
            }
            StopFxKind::DubWash => {
                let room = 0.74 + self.decay * 0.20;
                let damp = 0.45 - self.decay * 0.28;
                let hp_hz = 280.0;
                for i in 0..n {
                    let l = buf[i * 2];
                    let r = buf[i * 2 + 1];
                    if l.abs().max(r.abs()) > 1e-6 {
                        self.dirty = true;
                    }
                    self.delay.write(l, r);
                    let _ = self.reverb.process_wet(l * 0.55, r * 0.55, room, damp, hp_hz);
                }
            }
            _ => {}
        }
    }

    fn trigger_tail(&mut self, bpm: f64, accepting_fade_feed: bool) -> bool {
        if self.state != TailBankState::Armed || !self.kind.is_tail_fx() || !self.dirty {
            self.state = TailBankState::Idle;
            self.slot_idx = None;
            return false;
        }
        let safe_bpm = bpm.clamp(40.0, 240.0) as f32;
        let max_d = (self.delay.capacity().saturating_sub(16)) as f32;
        let target_d = ((60.0 / safe_bpm) * self.beats * self.sample_rate).clamp(64.0, max_d);
        self.delay_smooth_samples = target_d;
        self.state = TailBankState::Tailing;
        self.wet_env = 0.0;
        self.kill_env = 1.0;
        self.accepting_fade_feed = accepting_fade_feed;
        if matches!(self.kind, StopFxKind::EchoOut | StopFxKind::DubWash) {
            // Hold at least one full delay cycle + safety margin so echoes at the end of the ring buffer
            // are guaranteed to emerge even if the last ~0.5 beats had silence before a vocal stab.
            self.delay_tail_hold = (target_d.ceil() as usize).saturating_add(2048);
            self.delay_tail_env = self.delay_tail_env.max(0.05);
        }
        true
    }

    fn finish_fade_feed(&mut self) {
        self.accepting_fade_feed = false;
    }

    fn kill(&mut self) {
        match self.state {
            TailBankState::Tailing => {
                self.state = TailBankState::Killing;
                self.accepting_fade_feed = false;
            }
            TailBankState::Armed => {
                self.state = TailBankState::Idle;
                self.slot_idx = None;
                self.reset_buffers();
            }
            TailBankState::Idle | TailBankState::Killing => {}
        }
    }

    #[inline]
    fn is_tailing(&self) -> bool {
        matches!(self.state, TailBankState::Tailing | TailBankState::Killing)
    }

    /// Process `frames` stereo samples of this tailing bank, optionally feeding `fade_feed`
    /// (the fading dry signal during the 20 ms dry-to-tail crossfade), and adding wet tail into `out`.
    fn mix_tail_into(
        &mut self,
        fade_feed: Option<&[f32]>,
        out: &mut [f32],
        frames: usize,
        bpm: f64,
    ) {
        if !self.is_tailing() || frames == 0 {
            return;
        }
        let n = frames.min(out.len() / 2);
        let safe_bpm = bpm.clamp(40.0, 240.0) as f32;
        let max_d = (self.delay.capacity().saturating_sub(16)) as f32;
        let target_d = ((60.0 / safe_bpm) * self.beats * self.sample_rate).clamp(64.0, max_d);
        let feed_slice = if self.accepting_fade_feed {
            fade_feed
        } else {
            None
        };

        let is_killing = self.state == TailBankState::Killing;
        match self.kind {
            StopFxKind::EchoOut => {
                let fb = (0.28 + self.decay * 0.56).clamp(0.25, 0.85);
                let hp_hz = 260.0 + (1.0 - self.decay) * 180.0;
                let lp_hz = 3200.0 + self.decay * 2600.0;
                self.fb_hp.set_cutoff(self.sample_rate, hp_hz);
                self.fb_lp.set_cutoff(self.sample_rate, lp_hz);

                for i in 0..n {
                    self.wet_env = (self.wet_env + self.wet_step).min(1.0);
                    let env = if is_killing {
                        self.kill_env = (self.kill_env - self.kill_step).max(0.0);
                        self.wet_env * self.kill_env
                    } else {
                        self.wet_env
                    };

                    self.delay_smooth_samples += (target_d - self.delay_smooth_samples) * 0.002;
                    let (tap_l, _) = self.delay.read_lerp(self.delay_smooth_samples);
                    let r_d = (self.delay_smooth_samples * 1.016).min(max_d);
                    let (_, tap_r) = self.delay.read_lerp(r_d);

                    let (f_l, f_r) = self.fb_hp.process_hp(tap_l, tap_r);
                    let (f_l, f_r) = self.fb_lp.process_lp(f_l, f_r);

                    let (in_l, in_r) = match feed_slice {
                        Some(s) => (s[i * 2], s[i * 2 + 1]),
                        None => (0.0, 0.0),
                    };
                    // Ping-pong cross-coupled dub feedback with gentle tape saturation
                    let write_l = fast_tanh(in_l + f_r * fb);
                    let write_r = fast_tanh(in_r + f_l * fb);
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

                    // Filtered first-tap tone sits slightly behind dry for musical vocal separation
                    let wet_gain = env * 0.80;
                    out[i * 2] += f_l * wet_gain;
                    out[i * 2 + 1] += f_r * wet_gain;
                }

                if (is_killing && self.kill_env <= 1e-5)
                    || (!self.accepting_fade_feed
                        && self.delay_tail_env <= 1e-4
                        && self.delay_tail_hold == 0)
                {
                    self.state = TailBankState::Idle;
                    self.slot_idx = None;
                    self.accepting_fade_feed = false;
                }
            }

            StopFxKind::ReverbOut => {
                let room = 0.74 + self.decay * 0.21;
                let damp = 0.48 - self.decay * 0.30;
                let hp_hz = 260.0 + (1.0 - self.decay) * 180.0;

                for i in 0..n {
                    self.wet_env = (self.wet_env + self.wet_step).min(1.0);
                    let env = if is_killing {
                        self.kill_env = (self.kill_env - self.kill_step).max(0.0);
                        self.wet_env * self.kill_env
                    } else {
                        self.wet_env
                    };

                    let (in_l, in_r) = match feed_slice {
                        Some(s) => (s[i * 2], s[i * 2 + 1]),
                        None => (0.0, 0.0),
                    };
                    let (rv_l, rv_r) = self.reverb.process_wet(in_l, in_r, room, damp, hp_hz);
                    let wet_gain = env * 0.95;
                    out[i * 2] += rv_l * wet_gain;
                    out[i * 2 + 1] += rv_r * wet_gain;
                }

                if (is_killing && self.kill_env <= 1e-5)
                    || (!self.accepting_fade_feed && !self.reverb.has_tail())
                {
                    self.state = TailBankState::Idle;
                    self.slot_idx = None;
                    self.accepting_fade_feed = false;
                }
            }

            StopFxKind::DubWash => {
                let fb = (0.26 + self.decay * 0.54).clamp(0.24, 0.82);
                let hp_hz = 280.0 + (1.0 - self.decay) * 160.0;
                let lp_hz = 3200.0 + self.decay * 2600.0;
                let room = 0.74 + self.decay * 0.20;
                let damp = 0.45 - self.decay * 0.28;
                self.fb_hp.set_cutoff(self.sample_rate, hp_hz);
                self.fb_lp.set_cutoff(self.sample_rate, lp_hz);

                for i in 0..n {
                    self.wet_env = (self.wet_env + self.wet_step).min(1.0);
                    let env = if is_killing {
                        self.kill_env = (self.kill_env - self.kill_step).max(0.0);
                        self.wet_env * self.kill_env
                    } else {
                        self.wet_env
                    };

                    self.delay_smooth_samples += (target_d - self.delay_smooth_samples) * 0.002;
                    let (tap_l, _) = self.delay.read_lerp(self.delay_smooth_samples);
                    let r_d = (self.delay_smooth_samples * 1.016).min(max_d);
                    let (_, tap_r) = self.delay.read_lerp(r_d);

                    let (f_l, f_r) = self.fb_hp.process_hp(tap_l, tap_r);
                    let (f_l, f_r) = self.fb_lp.process_lp(f_l, f_r);

                    let (in_l, in_r) = match feed_slice {
                        Some(s) => (s[i * 2], s[i * 2 + 1]),
                        None => (0.0, 0.0),
                    };
                    let write_l = fast_tanh(in_l + f_r * fb);
                    let write_r = fast_tanh(in_r + f_l * fb);
                    self.delay.write(write_l, write_r);

                    // Feed both fading dry and each decaying echo tap into the hall reverb tank
                    let (rv_l, rv_r) = self.reverb.process_wet(
                        in_l * 0.55 + f_l * 0.55,
                        in_r * 0.55 + f_r * 0.55,
                        room,
                        damp,
                        280.0,
                    );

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

                    out[i * 2] += (f_l * 0.62 + rv_l * 0.72) * env;
                    out[i * 2 + 1] += (f_r * 0.62 + rv_r * 0.72) * env;
                }

                if (is_killing && self.kill_env <= 1e-5)
                    || (!self.accepting_fade_feed
                        && self.delay_tail_env <= 1e-4
                        && self.delay_tail_hold == 0
                        && !self.reverb.has_tail())
                {
                    self.state = TailBankState::Idle;
                    self.slot_idx = None;
                    self.accepting_fade_feed = false;
                }
            }

            _ => {
                self.state = TailBankState::Idle;
                self.slot_idx = None;
            }
        }
    }
}

/// Zero-allocation per-voice Stop Transition FX processor.
///
/// - Uses 2 ping-pong tail banks so a stopped vocal's Echo Out / Reverb Out / Dub Wash tail
///   keeps ringing out seamlessly even if another sample starts playing on the same lane.
/// - Also owns a lightweight vinyl/tape brake (`TapeStop`) that decelerates continuing audio to 0.
#[derive(Debug, Clone)]
pub struct StopTailFx {
    sample_rate: f32,
    banks: [StopTailBank; 2],
    capture_idx: usize,
    most_recent_tail_idx: Option<usize>,

    // Vinyl/Tape Stop brake state (uses its own compact 1.8s ring buffer for crisp pitch-down)
    tape_ring: StereoDelayLine,
    tape_active: bool,
    tape_read_pos: f64,
    tape_speed: f64,
    tape_elapsed: f64,
    tape_duration: f64,
    tape_curve: f32,
}

impl StopTailFx {
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(8000.0);
        // Average speed during deceleration is ~0.35..0.5, so 2.5s easily holds a 4-beat brake at 60 BPM
        let tape_cap = (sr * 2.5).ceil() as usize;
        Self {
            sample_rate: sr,
            banks: [StopTailBank::new(sr), StopTailBank::new(sr)],
            capture_idx: 0,
            most_recent_tail_idx: None,
            tape_ring: StereoDelayLine::new(tape_cap),
            tape_active: false,
            tape_read_pos: 0.0,
            tape_speed: 1.0,
            tape_elapsed: 0.0,
            tape_duration: (sr * 0.5) as f64,
            tape_curve: 2.0,
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        *self = Self::new(sample_rate);
    }

    /// Arm the capture bank for the currently playing slot (zero work if `kind` is not a tail FX).
    pub fn arm(&mut self, slot_idx: usize, kind: StopFxKind, beats: f32, decay: f32, bpm: f64) {
        if !kind.is_tail_fx() {
            if self.banks[self.capture_idx].state == TailBankState::Armed {
                self.banks[self.capture_idx].state = TailBankState::Idle;
                self.banks[self.capture_idx].slot_idx = None;
            }
            return;
        }
        // If current capture bank is busy tailing, switch to the other bank
        if self.banks[self.capture_idx].is_tailing() {
            self.capture_idx = 1 - self.capture_idx;
        }
        self.banks[self.capture_idx].arm(slot_idx, kind, beats, decay, bpm);
    }

    /// Live-update parameters of the currently armed bank without dropping captured audio when kind matches.
    pub fn update_armed(&mut self, slot_idx: usize, kind: StopFxKind, beats: f32, decay: f32, bpm: f64) {
        self.arm(slot_idx, kind, beats, decay, bpm);
    }

    /// Silently capture dry post-fader audio from the active playing slot into the armed bank.
    #[inline]
    pub fn capture_block(&mut self, buf: &[f32], frames: usize) {
        self.banks[self.capture_idx].capture_block(buf, frames);
    }

    /// Trigger the armed bank to begin ringing out its stop tail, and rotate `capture_idx` to the
    /// alternate bank so a newly launched sample on this lane can arm without disturbing this tail!
    pub fn trigger_tail(&mut self, bpm: f64, accepting_fade_feed: bool) -> bool {
        let idx = self.capture_idx;
        let started = self.banks[idx].trigger_tail(bpm, accepting_fade_feed);
        if started {
            self.most_recent_tail_idx = Some(idx);
            self.capture_idx = 1 - idx;
        }
        started
    }

    /// End the initial ~20 ms dry fade feed into the tailing bank(s).
    pub fn finish_fade_feed(&mut self) {
        for bank in &mut self.banks {
            bank.finish_fade_feed();
        }
    }

    /// Engage a beat-synced Vinyl / Tape Stop brake in-place.
    pub fn start_tape_stop(&mut self, beats: f32, decay: f32, bpm: f64) {
        let safe_bpm = bpm.clamp(40.0, 240.0);
        let dur_samples = ((60.0 / safe_bpm) * beats.clamp(0.25, 8.0) as f64 * self.sample_rate as f64)
            .clamp((self.sample_rate * 0.08) as f64, (self.sample_rate * 6.0) as f64);
        self.tape_ring.reset();
        self.tape_active = true;
        self.tape_read_pos = self.tape_ring.write_pos as f64;
        self.tape_speed = 1.0;
        self.tape_elapsed = 0.0;
        self.tape_duration = dur_samples;
        // `decay` shapes deceleration curve: 0.0 = smooth linear drag, 1.0 = snappy exponential brake
        self.tape_curve = 1.0 + decay.clamp(0.0, 1.0) * 2.2;
    }

    pub fn cancel_tape_stop(&mut self) {
        self.tape_active = false;
    }

    #[inline]
    pub fn is_tape_stopping(&self) -> bool {
        self.tape_active
    }

    /// Process `buf` in-place through the active TapeStop brake. Returns `true` when brake finished.
    pub fn process_tape_stop_block(&mut self, buf: &mut [f32], frames: usize) -> bool {
        if !self.tape_active || frames == 0 {
            return true;
        }
        let n = frames.min(buf.len() / 2);
        for i in 0..n {
            let in_l = buf[i * 2];
            let in_r = buf[i * 2 + 1];
            self.tape_ring.write(in_l, in_r);

            let progress = (self.tape_elapsed / self.tape_duration.max(1.0)).clamp(0.0, 1.0);
            self.tape_speed = (1.0_f32 - progress as f32).powf(self.tape_curve) as f64;
            self.tape_elapsed += 1.0;

            if progress < 1.0 && self.tape_speed > 1e-4 {
                let (s_l, s_r) = self.tape_ring.read_abs_lerp(self.tape_read_pos);
                self.tape_read_pos += self.tape_speed;
                // Gentle fade-out over the final 8% of spin-down so stop ends dead silent
                let stop_env = ((1.0 - progress) / 0.08).clamp(0.0, 1.0) as f32;
                buf[i * 2] = s_l * stop_env;
                buf[i * 2 + 1] = s_r * stop_env;
            } else {
                buf[i * 2] = 0.0;
                buf[i * 2 + 1] = 0.0;
                self.tape_active = false;
            }
        }
        !self.tape_active
    }

    /// Rapidly silence all ringing tails (6 ms click-free kill) and cancel any tape brake.
    pub fn kill_tails(&mut self) {
        self.tape_active = false;
        for bank in &mut self.banks {
            bank.kill();
        }
    }

    /// True when any EchoOut / ReverbOut / DubWash tail is currently ringing out.
    #[inline]
    pub fn has_tail(&self) -> bool {
        self.banks[0].is_tailing() || self.banks[1].is_tailing()
    }

    /// Returns the most recently triggered tailing slot index (if any bank is currently tailing).
    #[inline]
    pub fn tailing_slot(&self) -> Option<usize> {
        if let Some(idx) = self.most_recent_tail_idx {
            if self.banks[idx].is_tailing() {
                return self.banks[idx].slot_idx;
            }
        }
        for bank in &self.banks {
            if bank.is_tailing() {
                return bank.slot_idx;
            }
        }
        None
    }

    /// Mix all active ringing tail banks into `out`, optionally passing `fade_feed` for the
    /// initial 20 ms dry-to-tail crossfade.
    pub fn mix_tails_into(
        &mut self,
        fade_feed: Option<&[f32]>,
        out: &mut [f32],
        frames: usize,
        bpm: f64,
    ) {
        if !self.has_tail() || frames == 0 {
            return;
        }
        for bank in &mut self.banks {
            if bank.is_tailing() {
                bank.mix_tail_into(fade_feed, out, frames, bpm);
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

    #[test]
    fn soft_clip_is_c1_continuous_and_bounded() {
        // Exact identity below knee (0.95)
        for &v in &[0.0_f32, 0.25, -0.5, 0.85, -0.94, 0.95, -0.95] {
            assert!((soft_clip(v) - v).abs() < 1e-6, "Expected identity at {v}");
        }
        // Strictly monotonic & C1 continuous across knee (no step discontinuity!)
        let mut prev = soft_clip(-5.0);
        for i in -4999..=5000 {
            let x = i as f32 * 0.001;
            let y = soft_clip(x);
            assert!(y.is_finite() && y.abs() < 1.0, "soft_clip({x})={y} out of bounds");
            assert!(y >= prev - 1e-6, "soft_clip not monotonic at {x}: {prev} -> {y}");
            assert!(
                (y - prev).abs() < 0.0015,
                "Step discontinuity in soft_clip around {x}: {prev} -> {y}"
            );
            prev = y;
        }
        assert_eq!(soft_clip(f32::NAN), 0.0);
        assert_eq!(soft_clip(f32::INFINITY), 0.0);
    }

    #[test]
    fn subsonic_filter_blocks_dc_and_preserves_kick_fundamental() {
        let sr = 44100.0;
        let mut hpf = SubsonicFilter::new(sr);

        // Constant DC offset should be completely stripped after settling
        let mut dc_out = 0.0_f32;
        for i in 0..8000 {
            let (l, _) = hpf.process_stereo(0.5, 0.5);
            if i > 6000 {
                dc_out = dc_out.max(l.abs());
            }
        }
        assert!(dc_out < 0.002, "SubsonicFilter failed to block DC: {dc_out}");

        // 60 Hz kick fundamental should pass nearly untouched (> -1 dB)
        hpf.reset();
        let mut kick_peak = 0.0_f32;
        for i in 0..8000 {
            let x = (2.0 * PI * 60.0 * i as f32 / sr).sin();
            let (l, _) = hpf.process_stereo(x, x);
            if i > 4000 {
                kick_peak = kick_peak.max(l.abs());
            }
        }
        assert!(
            kick_peak > 0.95,
            "SubsonicFilter attenuated 60 Hz kick too much: {kick_peak}"
        );
    }

    #[test]
    fn lookahead_limiter_guarantees_zero_overshoot_on_stacked_beats() {
        let sr = 44100.0;
        let mut lim = LookaheadLimiter::new(sr, -0.5);
        let ceiling = lim.ceiling();
        let lat = lim.latency_frames();

        // 1. Clean unity passthrough below ceiling (with exact `latency_frames()` delay)
        let mut max_err = 0.0_f32;
        let mut history = Vec::new();
        for i in 0..2000 {
            let x = (2.0 * PI * 220.0 * i as f32 / sr).sin() * 0.5;
            history.push(x);
            let (yl, yr) = lim.process_stereo(x, -x);
            if i >= lat {
                let expected = history[i - lat];
                max_err = max_err.max((yl - expected).abs()).max((yr + expected).abs());
            }
        }
        assert!(max_err < 1e-5, "Limiter altered sub-ceiling audio: max_err={max_err}");
        assert!(lim.gr_db() < 1e-3, "Limiter reported GR on quiet signal: {}", lim.gr_db());

        // 2. Sudden extreme +12 dB (4.0x full scale!) transient impulse -> ZERO overshoot!
        let mut peak_out = 0.0_f32;
        for i in 0..4000 {
            let x = if i == 500 {
                4.0
            } else if i == 503 {
                -3.5
            } else if i >= 1200 && i < 2400 {
                // Sustained 4x stacked 80 Hz kick wave
                (2.0 * PI * 80.0 * i as f32 / sr).sin() * 3.2
            } else {
                0.0
            };
            let (yl, yr) = lim.process_stereo(x, x * 0.5);
            assert!(yl.is_finite() && yr.is_finite());
            peak_out = peak_out.max(yl.abs()).max(yr.abs());
            assert!(
                yl.abs() <= ceiling + 1e-4 && yr.abs() <= ceiling + 1e-4,
                "Limiter overshoot at sample {i}: yl={yl}, yr={yr}, ceiling={ceiling}"
            );
        }
        assert!(peak_out > ceiling * 0.9, "Limiter over-attenuated signal: {peak_out}");
        assert!(lim.gr_db() > 6.0, "Expected substantial GR dB after +10 dB overload, got {}", lim.gr_db());

        // 3. Silence releases GR smoothly back to 0.0
        for _ in 0..88200 {
            let _ = lim.process_stereo(0.0, 0.0);
        }
        assert_eq!(lim.gr_db(), 0.0, "GR meter should decay cleanly to 0.0 on silence");
    }

    #[test]
    fn stop_tail_fx_is_dry_while_armed_and_rings_out_after_stop() {
        let sr = 44100.0;
        let bpm = 120.0;
        let frames = 512;
        let mut dry = vec![0.0_f32; frames * 2];
        let mut out = vec![0.0_f32; frames * 2];

        for kind in [StopFxKind::EchoOut, StopFxKind::ReverbOut, StopFxKind::DubWash] {
            let mut fx = StopTailFx::new(sr);
            fx.arm(2, kind, 0.5, 0.65, bpm);
            assert!(!fx.has_tail());
            assert_eq!(fx.tailing_slot(), None);

            // Feed 0.6s of dry vocal-range sine wave while armed -> zero wet output!
            let mut sample_i = 0usize;
            for _ in 0..52 {
                for i in 0..frames {
                    let x = (2.0 * PI * 520.0 * sample_i as f32 / sr).sin() * 0.6;
                    dry[i * 2] = x;
                    dry[i * 2 + 1] = x * 0.85;
                    sample_i += 1;
                }
                fx.capture_block(&dry, frames);
                out.fill(0.0);
                fx.mix_tails_into(None, &mut out, frames, bpm);
                assert!(
                    out.iter().all(|&v| v == 0.0),
                    "{kind:?} leaked wet audio while still playing!"
                );
            }

            // Trigger stop tail
            assert!(fx.trigger_tail(bpm, false), "{kind:?} failed to trigger tail");
            assert!(fx.has_tail());
            assert_eq!(fx.tailing_slot(), Some(2));

            // Render 1.2s of tail and verify audible, finite, bounded ring-out
            let mut peak = 0.0_f32;
            for _ in 0..104 {
                out.fill(0.0);
                fx.mix_tails_into(None, &mut out, frames, bpm);
                for &s in &out {
                    assert!(s.is_finite() && s.abs() < 3.0, "{kind:?} unstable tail: {s}");
                    peak = peak.max(s.abs());
                }
            }
            assert!(peak > 0.05, "{kind:?} stop tail was too quiet: peak={peak}");

            // Panic kill should rapidly silence the tail within a few blocks (~20ms)
            fx.kill_tails();
            for _ in 0..4 {
                out.fill(0.0);
                fx.mix_tails_into(None, &mut out, frames, bpm);
            }
            assert!(!fx.has_tail(), "{kind:?} did not silence after kill_tails()");
        }
    }

    #[test]
    fn stop_tail_fx_overlapping_banks_and_tape_stop() {
        let sr = 44100.0;
        let bpm = 120.0;
        let frames = 512;
        let mut buf = vec![0.0_f32; frames * 2];

        // 1. Overlapping same-lane tails (Slot 0 EchoOut keeps ringing while Slot 1 arms & stops)
        let mut fx = StopTailFx::new(sr);
        fx.arm(0, StopFxKind::EchoOut, 0.5, 0.7, bpm);
        for i in 0..frames {
            let x = (2.0 * PI * 440.0 * i as f32 / sr).sin() * 0.6;
            buf[i * 2] = x;
            buf[i * 2 + 1] = x;
        }
        for _ in 0..30 {
            fx.capture_block(&buf, frames);
        }
        assert!(fx.trigger_tail(bpm, false));
        assert_eq!(fx.tailing_slot(), Some(0));

        // Slot 1 arms into alternate bank while Slot 0 is still tailing
        fx.arm(1, StopFxKind::ReverbOut, 0.5, 0.7, bpm);
        for _ in 0..15 {
            fx.capture_block(&buf, frames);
        }
        assert!(fx.has_tail());
        assert!(fx.trigger_tail(bpm, false));
        assert_eq!(fx.tailing_slot(), Some(1));

        // 2. TapeStop decelerates smoothly to silence
        let mut tape = StopTailFx::new(sr);
        tape.start_tape_stop(0.5, 0.6, bpm);
        assert!(tape.is_tape_stopping());
        let mut finished = false;
        let mut non_zero = false;
        for _ in 0..40 {
            for i in 0..frames {
                let x = (2.0 * PI * 440.0 * i as f32 / sr).sin() * 0.5;
                buf[i * 2] = x;
                buf[i * 2 + 1] = x;
            }
            finished = tape.process_tape_stop_block(&mut buf, frames);
            if buf.iter().any(|&v| v.abs() > 0.05) {
                non_zero = true;
            }
            if finished {
                break;
            }
        }
        assert!(non_zero, "TapeStop produced no audio");
        assert!(finished && !tape.is_tape_stopping(), "TapeStop did not finish within expected duration");
    }
}
