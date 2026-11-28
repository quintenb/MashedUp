//! Zero-allocation real-time audio DSP blocks safe for the CoreAudio callback thread.
//!
//! Includes:
//! - Stereo Bipolar HP/LP resonant State-Variable Filter (per stem column + deck)
//! - Stereo 3-Band DJ Isolator/Shelving EQ (Low / Mid / High per deck)
//! - Click-free exponential gain smoother
//! - Equal-power crossfader law & Peak Meter

use std::f32::consts::{FRAC_PI_2, PI};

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
    pub fn process_stereo(&mut self, in_l: f32, in_r: f32) -> (f32, f32) {
        if (self.low_val - 0.5).abs() < 0.005
            && (self.mid_val - 0.5).abs() < 0.005
            && (self.high_val - 0.5).abs() < 0.005
        {
            return (in_l, in_r);
        }
        let (l1, r1) = self.low.process_stereo(in_l, in_r);
        let (l2, r2) = self.mid.process_stereo(l1, r1);
        self.high.process_stereo(l2, r2)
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
}
