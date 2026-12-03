//! Shared types, enums, configurations, and real-time telemetry snapshots for MashedUp.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::decoder::StereoBuffer;
use crate::midi_sampler::{SamplerConfig, SamplerPitchMode};
use crate::plugin::PluginSlotSnapshot;

/// Operating mode of one of the 16 performance lanes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum LaneMode {
    /// Standard 8-slot sample pad bank lane.
    #[default]
    Sample,
    /// Live real-time hosted AU / VST3 instrument lane (tempo-synced + MIDI playable).
    Instrument,
}

/// Total sample lanes in the unified Sample Bank (`16` lanes × `8` slots = 128 pads).
pub const NUM_LANES: usize = 16;
/// Sample pad slots per lane (Page 1 = slots 0..4, Page 2 = slots 4..8).
pub const SLOTS_PER_LANE: usize = 8;
/// Sample pad slots per visible page (4 slots per page, 2 pages per lane).
pub const SLOTS_PER_PAGE: usize = 4;

/// Three musical stem categories (used for sample metadata, pitch-sync rules, and default pad colors).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StemType {
    Drums = 0,
    #[serde(alias = "melody", alias = "bass", alias = "other")]
    Instrumental = 1,
    Vocals = 2,
}

impl StemType {
    pub const ALL: [StemType; 3] = [
        StemType::Drums,
        StemType::Instrumental,
        StemType::Vocals,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(StemType::Drums),
            1 => Some(StemType::Instrumental),
            2 => Some(StemType::Vocals),
            _ => None,
        }
    }

    pub fn from_str_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "drums" | "drum" => Some(StemType::Drums),
            "instrumental" | "inst" | "melody" | "bass" | "other" | "synth" | "accompaniment" => {
                Some(StemType::Instrumental)
            }
            "vocals" | "vocal" => Some(StemType::Vocals),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            StemType::Drums => "drums",
            StemType::Instrumental => "instrumental",
            StemType::Vocals => "vocals",
        }
    }

    /// Drums are time-stretched only (never pitch-shifted); Instrumental and Vocals follow Auto-Key-Sync.
    pub const fn is_pitched(self) -> bool {
        !matches!(self, StemType::Drums)
    }

    /// Automatic vocal formant preservation prevents chipmunk/monster artifacts during pitch shifting.
    pub const fn preserve_formants(self) -> bool {
        matches!(self, StemType::Vocals)
    }

    /// Bit flag (`1 << index`) used for zero-allocation multi-stem bitmasks on the real-time thread.
    pub const fn bit(self) -> u8 {
        1u8 << (self as usize)
    }
}

/// Canonicalize a list of active stems into `StemType::ALL` order without duplicates.
/// Falls back to `[primary]` if the input is empty.
pub fn canonicalize_active_stems(primary: StemType, stems: &[StemType]) -> Vec<StemType> {
    let mut mask = 0u8;
    for &st in stems {
        mask |= st.bit();
    }
    if mask == 0 {
        mask = primary.bit();
    }
    StemType::ALL
        .into_iter()
        .filter(|st| (mask & st.bit()) != 0)
        .collect()
}

/// Convert a slice of `StemType` into a 3-bit stem mask (`drums=1, instrumental=2, vocals=4`).
pub fn stems_to_mask(stems: &[StemType]) -> u8 {
    let mut mask = 0u8;
    for &st in stems {
        mask |= st.bit();
    }
    mask
}

/// Returns `true` if any stem in `stems` is pitched (Instrumental or Vocals).
pub fn has_pitched_stem(stems: &[StemType]) -> bool {
    stems.iter().any(|st| st.is_pitched())
}

/// Dynamic beatgrid warping mode per loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WarpMode {
    /// Lock every individual beat directly to Master Clock (even on drifting live drums).
    #[default]
    BeatLock,
    /// Constant stretch ratio per 4-beat bar (locks Bar 1 while preserving internal drummer swing).
    BarLock,
}

/// Playback mode of a sample: repeating beat-synced loop or single-pass one-shot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SamplePlayMode {
    #[default]
    Loop,
    OneShot,
}

impl SamplePlayMode {
    pub fn from_str_name(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "one_shot" | "oneshot" | "one-shot" => SamplePlayMode::OneShot,
            _ => SamplePlayMode::Loop,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            SamplePlayMode::Loop => "loop",
            SamplePlayMode::OneShot => "one_shot",
        }
    }
}

/// Per-sample effect triggered when a sample stops (manual stop, scene switch, or one-shot end).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StopFxKind {
    /// Standard 6 ms click-free hard cut (default).
    #[default]
    None,
    /// Beat-synced stereo ping-pong dub echo out (100% dry while playing, echoes out on stop).
    EchoOut,
    /// Lush high-passed hall reverb wash out (100% dry while playing, blooms on stop).
    ReverbOut,
    /// Beat-synced dub echo feeding a lush high-passed hall reverb tail.
    DubWash,
    /// Musical beat-synced smooth volume fade out.
    FadeOut,
    /// Vinyl / tape slowdown brake synced to the configured beat length.
    TapeStop,
}

impl StopFxKind {
    pub const ALL: [StopFxKind; 6] = [
        StopFxKind::None,
        StopFxKind::EchoOut,
        StopFxKind::ReverbOut,
        StopFxKind::DubWash,
        StopFxKind::FadeOut,
        StopFxKind::TapeStop,
    ];

    pub fn from_str_name(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "echo_out" | "echo" | "echoout" => StopFxKind::EchoOut,
            "reverb_out" | "reverb" | "reverbout" => StopFxKind::ReverbOut,
            "dub_wash" | "dubwash" | "echo_reverb" => StopFxKind::DubWash,
            "fade_out" | "fade" | "fadeout" => StopFxKind::FadeOut,
            "tape_stop" | "tapestop" | "brake" => StopFxKind::TapeStop,
            _ => StopFxKind::None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            StopFxKind::None => "none",
            StopFxKind::EchoOut => "echo_out",
            StopFxKind::ReverbOut => "reverb_out",
            StopFxKind::DubWash => "dub_wash",
            StopFxKind::FadeOut => "fade_out",
            StopFxKind::TapeStop => "tape_stop",
        }
    }

    /// True for post-stop send/tail effects that can ring out independently after the dry voice stops
    /// (including on one-shot natural endings and same-lane slot switches).
    pub const fn is_tail_fx(self) -> bool {
        matches!(
            self,
            StopFxKind::EchoOut | StopFxKind::ReverbOut | StopFxKind::DubWash
        )
    }
}

pub fn default_stop_fx_beats() -> f32 {
    0.75
}

pub fn default_stop_fx_decay() -> f32 {
    0.62
}

impl WarpMode {
    pub fn from_str_name(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "bar_lock" | "barlock" => WarpMode::BarLock,
            _ => WarpMode::BeatLock,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            WarpMode::BeatLock => "beat_lock",
            WarpMode::BarLock => "bar_lock",
        }
    }
}

/// Global quantization grid for clip and scene launching.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum QuantizeMode {
    Off,
    Beat1,
    #[default]
    Bar1,
    Bar4,
    Phrase,
}

impl QuantizeMode {
    pub const ALL: [QuantizeMode; 5] = [
        QuantizeMode::Off,
        QuantizeMode::Beat1,
        QuantizeMode::Bar1,
        QuantizeMode::Bar4,
        QuantizeMode::Phrase,
    ];

    pub const fn beats(self) -> f64 {
        match self {
            QuantizeMode::Off => 0.0,
            QuantizeMode::Beat1 => 1.0,
            QuantizeMode::Bar1 => 4.0,
            QuantizeMode::Bar4 => 16.0,
            QuantizeMode::Phrase => 32.0,
        }
    }

    /// Cycle through all quantizer modes in order: Off -> 1 Beat -> 1 Bar -> 4 Bars -> Phrase -> Off.
    pub const fn next(self) -> Self {
        match self {
            QuantizeMode::Off => QuantizeMode::Beat1,
            QuantizeMode::Beat1 => QuantizeMode::Bar1,
            QuantizeMode::Bar1 => QuantizeMode::Bar4,
            QuantizeMode::Bar4 => QuantizeMode::Phrase,
            QuantizeMode::Phrase => QuantizeMode::Off,
        }
    }
}

/// 5 switchable 1-knob bipolar Color FX modes available on every Sample Lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ColorFxKind {
    /// Resonant HP/LP State-Variable Filter (left = LP, right = HP).
    #[default]
    Filter,
    /// Bipolar Space Reverb (left = warm dark room, right = airy high-passed hall wash).
    Space,
    /// Tempo-synced Dub Echo (left = warm 1/2-beat tape dub, right = 3/4-beat HP wash-out echo).
    DubEcho,
    /// Analog Tape Drive / Lo-Fi Bitcrusher (left = warm saturation, right = bit/sample-rate crush).
    Crush,
    /// Stereo Jet Flanger (left = deep hollow sweep, right = bright resonant jet sweep).
    Jet,
}

impl ColorFxKind {
    pub const ALL: [ColorFxKind; 5] = [
        ColorFxKind::Filter,
        ColorFxKind::Space,
        ColorFxKind::DubEcho,
        ColorFxKind::Crush,
        ColorFxKind::Jet,
    ];

    pub const fn next(self) -> Self {
        match self {
            ColorFxKind::Filter => ColorFxKind::Space,
            ColorFxKind::Space => ColorFxKind::DubEcho,
            ColorFxKind::DubEcho => ColorFxKind::Crush,
            ColorFxKind::Crush => ColorFxKind::Jet,
            ColorFxKind::Jet => ColorFxKind::Filter,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            ColorFxKind::Filter => "filter",
            ColorFxKind::Space => "space",
            ColorFxKind::DubEcho => "dub_echo",
            ColorFxKind::Crush => "crush",
            ColorFxKind::Jet => "jet",
        }
    }
}

/// 5 beat-synced Performance FX available in the 2 assignable FX Units (FX 1 & FX 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BeatFxKind {
    /// Tempo-synced stereo ping-pong Dub Delay with filtered feedback & post-fader ring-out tails.
    #[default]
    DubDelay,
    /// High-passed algorithmic Wash Reverb with tempo-scaled pre-delay & post-fader ring-out tails.
    Reverb,
    /// Tempo-synced Beat Repeat / Slip Roll stutter buffer locked to Master Clock.
    BeatRepeat,
    /// Tempo-synced rhythmic Trance Gater / Slicer locked to Master Clock beat phase.
    Gater,
    /// Vinyl / Tape Stop slowdown brake with tempo-synced deceleration time.
    TapeStop,
}

impl BeatFxKind {
    pub const ALL: [BeatFxKind; 5] = [
        BeatFxKind::DubDelay,
        BeatFxKind::Reverb,
        BeatFxKind::BeatRepeat,
        BeatFxKind::Gater,
        BeatFxKind::TapeStop,
    ];

    pub const fn next(self) -> Self {
        match self {
            BeatFxKind::DubDelay => BeatFxKind::Reverb,
            BeatFxKind::Reverb => BeatFxKind::BeatRepeat,
            BeatFxKind::BeatRepeat => BeatFxKind::Gater,
            BeatFxKind::Gater => BeatFxKind::TapeStop,
            BeatFxKind::TapeStop => BeatFxKind::DubDelay,
        }
    }

    /// True for send/return effects whose tails should ring out naturally after muting/stopping stems.
    pub const fn is_send(self) -> bool {
        matches!(self, BeatFxKind::DubDelay | BeatFxKind::Reverb)
    }
}

/// Musical beat division for Beat-Synced FX Units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BeatDivision {
    Beat1_16,
    Beat1_8,
    Beat1_4,
    Beat1_2,
    #[default]
    Beat3_4,
    Beat1,
    Beat2,
    Beat4,
}

impl BeatDivision {
    pub const ALL: [BeatDivision; 8] = [
        BeatDivision::Beat1_16,
        BeatDivision::Beat1_8,
        BeatDivision::Beat1_4,
        BeatDivision::Beat1_2,
        BeatDivision::Beat3_4,
        BeatDivision::Beat1,
        BeatDivision::Beat2,
        BeatDivision::Beat4,
    ];

    /// Duration in beats (4/4 DJ convention: `1` = 1 beat, `3/4` = dotted 8th, `1/4` = 16th note).
    pub const fn beats(self) -> f64 {
        match self {
            BeatDivision::Beat1_16 => 0.0625,
            BeatDivision::Beat1_8 => 0.125,
            BeatDivision::Beat1_4 => 0.25,
            BeatDivision::Beat1_2 => 0.5,
            BeatDivision::Beat3_4 => 0.75,
            BeatDivision::Beat1 => 1.0,
            BeatDivision::Beat2 => 2.0,
            BeatDivision::Beat4 => 4.0,
        }
    }

    pub const fn next(self) -> Self {
        match self {
            BeatDivision::Beat1_16 => BeatDivision::Beat1_8,
            BeatDivision::Beat1_8 => BeatDivision::Beat1_4,
            BeatDivision::Beat1_4 => BeatDivision::Beat1_2,
            BeatDivision::Beat1_2 => BeatDivision::Beat3_4,
            BeatDivision::Beat3_4 => BeatDivision::Beat1,
            BeatDivision::Beat1 => BeatDivision::Beat2,
            BeatDivision::Beat2 => BeatDivision::Beat4,
            BeatDivision::Beat4 => BeatDivision::Beat1_16,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            BeatDivision::Beat1_16 => BeatDivision::Beat4,
            BeatDivision::Beat1_8 => BeatDivision::Beat1_16,
            BeatDivision::Beat1_4 => BeatDivision::Beat1_8,
            BeatDivision::Beat1_2 => BeatDivision::Beat1_4,
            BeatDivision::Beat3_4 => BeatDivision::Beat1_2,
            BeatDivision::Beat1 => BeatDivision::Beat3_4,
            BeatDivision::Beat2 => BeatDivision::Beat1,
            BeatDivision::Beat4 => BeatDivision::Beat2,
        }
    }
}

/// Routing bitmask constants for Beat FX units (`16` lanes: bit `i` = Lane `i + 1`).
pub const FX_ALL_LANES_MASK: u16 = 0xFFFF;
pub const FX_FIRST_8_LANES_MASK: u16 = 0x00FF;

/// Snapshot of one assignable Beat-Synced FX Unit (`FX 1`..`FX 4`), which can run either
/// a built-in Beat FX or a live hosted AU / VST3 Effect plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FxUnitSnapshot {
    pub unit: usize,
    pub enabled: bool,
    pub kind: BeatFxKind,
    /// Wet/Dry mix (`0.0..=1.0`).
    pub wet: f32,
    /// Secondary intensity parameter (`0.0..=1.0`: feedback / decay / gate / brake curve).
    pub param: f32,
    pub beat_div: BeatDivision,
    /// Assigned lane bitmask (`bit i` = Lane `i + 1`, `0..16`). Ignored when `master` is true.
    pub lane_mask: u16,
    /// When true, applies directly to the Master bus (all lanes combined).
    pub master: bool,
    /// When `Some`, this FX unit hosts a live real-time AU / VST3 effect plugin instead of built-in DSP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginSlotSnapshot>,
}

impl FxUnitSnapshot {
    pub fn default_unit(unit: usize) -> Self {
        match unit {
            0 => Self {
                unit: 0,
                enabled: false,
                kind: BeatFxKind::DubDelay,
                wet: 0.55,
                param: 0.58,
                beat_div: BeatDivision::Beat3_4,
                lane_mask: 0,
                master: false,
                plugin: None,
            },
            1 => Self {
                unit: 1,
                enabled: false,
                kind: BeatFxKind::BeatRepeat,
                wet: 1.0,
                param: 0.75,
                beat_div: BeatDivision::Beat1_4,
                lane_mask: 0,
                master: false,
                plugin: None,
            },
            2 => Self {
                unit: 2,
                enabled: false,
                kind: BeatFxKind::Reverb,
                wet: 0.55,
                param: 0.62,
                beat_div: BeatDivision::Beat1_2,
                lane_mask: 0,
                master: false,
                plugin: None,
            },
            _ => Self {
                unit: 3,
                enabled: false,
                kind: BeatFxKind::Gater,
                wet: 0.85,
                param: 0.5,
                beat_div: BeatDivision::Beat1_8,
                lane_mask: 0,
                master: false,
                plugin: None,
            },
        }
    }
}

/// Recording output format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RecorderFormat {
    #[default]
    Wav,
    Flac,
}

/// CoreAudio output device description.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub name: String,
    pub channels: usize,
    pub default_sample_rate: u32,
    pub is_default: bool,
}

fn default_master_headroom_db() -> f32 {
    -6.0
}

/// Multi-channel Master + Headphone Cue CoreAudio routing configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioRoutingConfig {
    /// Target CoreAudio output device name (`None` = system default).
    pub device_name: Option<String>,
    /// 0-based channel pair for Master Bus (e.g. `[0, 1]` = Ch 1–2 on DDJ-FLX10).
    pub master_channels: [usize; 2],
    /// 0-based channel pair for Headphone Cue Bus (e.g. `[2, 3]` = Ch 3–4 on DDJ-FLX10).
    pub cue_channels: [usize; 2],
    /// Headphone Cue/Master mix: `0.0` = 100% Cue, `0.5` = 50/50, `1.0` = 100% Master.
    pub cue_mix: f32,
    /// Split Cue puts Cue mono on Left ear and Master mono on Right ear.
    pub split_cue: bool,
    pub sample_rate: u32,
    pub buffer_size: Option<u32>,
    /// Master bus headroom trim in dB (`0.0`, `-3.0`, `-6.0`, `-9.0`; default `-6.0 dB`).
    /// Gives layered beat-synced loops clean summing headroom before the master limiter.
    #[serde(default = "default_master_headroom_db")]
    pub master_headroom_db: f32,
    /// Enable the stereo-linked 3 ms lookahead brickwall limiter on Master & Cue buses.
    #[serde(default = "default_true_bool")]
    pub master_limiter_enabled: bool,
}

impl Default for AudioRoutingConfig {
    fn default() -> Self {
        Self {
            device_name: None,
            master_channels: [0, 1],
            cue_channels: [2, 3],
            cue_mix: 0.25,
            split_cue: false,
            sample_rate: 44100,
            buffer_size: Some(512),
            master_headroom_db: default_master_headroom_db(),
            master_limiter_enabled: true,
        }
    }
}

/// Dynamic beatgrid data passed to voices for beat-lock / bar-lock warping.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BeatGridData {
    pub beat_times: Vec<f64>,
    pub downbeat_indices: Vec<usize>,
    pub avg_bpm: f64,
}

impl BeatGridData {
    pub fn beat_time(&self, beat_idx: usize) -> f64 {
        if self.beat_times.is_empty() {
            return beat_idx as f64 * (60.0 / self.avg_bpm.max(1.0));
        }
        if beat_idx < self.beat_times.len() {
            return self.beat_times[beat_idx];
        }
        let step = self.median_beat_duration();
        let extra = (beat_idx - (self.beat_times.len() - 1)) as f64;
        self.beat_times[self.beat_times.len() - 1] + extra * step
    }

    /// Zero-allocation beat duration estimate safe for the real-time audio thread.
    /// Uses a fixed stack sample of up to 32 beat intervals (median via insertion sort on stack).
    pub fn median_beat_duration(&self) -> f64 {
        let n = self.beat_times.len();
        if n < 2 {
            return 60.0 / self.avg_bpm.max(1.0);
        }
        let intervals = n - 1;
        let mut sample = [0.0_f64; 32];
        let mut count = 0usize;
        let stride = (intervals / 32).max(1);
        let mut idx = 0usize;
        while idx < intervals && count < 32 {
            let d = self.beat_times[idx + 1] - self.beat_times[idx];
            if d > 0.1 && d.is_finite() {
                sample[count] = d;
                count += 1;
            }
            idx += stride;
        }
        if count == 0 {
            return 60.0 / self.avg_bpm.max(1.0);
        }
        // Stack insertion sort (zero heap allocation)
        for i in 1..count {
            let key = sample[i];
            let mut j = i;
            while j > 0 && sample[j - 1] > key {
                sample[j] = sample[j - 1];
                j -= 1;
            }
            sample[j] = key;
        }
        sample[count / 2]
    }

    /// Continuous piecewise-linear source timestamp (seconds) at any fractional beat coordinate.
    /// Zero-allocation and strictly monotonic across beat boundaries for closed-loop elastic warping.
    pub fn time_at_beat(&self, beat: f64) -> f64 {
        let n = self.beat_times.len();
        if n == 0 {
            return (beat * (60.0 / self.avg_bpm.max(1.0))).max(0.0);
        }
        if n == 1 {
            return (self.beat_times[0] + beat * (60.0 / self.avg_bpm.max(1.0))).max(0.0);
        }
        if beat <= 0.0 {
            let step = (self.beat_times[1] - self.beat_times[0]).clamp(0.18, 2.0);
            return (self.beat_times[0] + beat * step).max(0.0);
        }
        let max_idx = (n - 1) as f64;
        if beat >= max_idx {
            let step = (self.beat_times[n - 1] - self.beat_times[n - 2]).clamp(0.18, 2.0);
            return self.beat_times[n - 1] + (beat - max_idx) * step;
        }
        let k = beat.floor() as usize;
        let frac = beat - k as f64;
        let t0 = self.beat_times[k];
        let t1 = self.beat_times[k + 1];
        t0 + (t1 - t0) * frac
    }

    /// Continuous inverse of `time_at_beat`: maps any source timestamp (seconds) to a fractional
    /// beat coordinate on this beatgrid. Zero-allocation, O(log N).
    pub fn beat_at_time(&self, sec: f64) -> f64 {
        let n = self.beat_times.len();
        let fallback_step = (60.0 / self.avg_bpm.max(1.0)).clamp(0.18, 2.0);
        if n == 0 {
            return sec / fallback_step;
        }
        if n == 1 {
            return (sec - self.beat_times[0]) / fallback_step;
        }
        if sec <= self.beat_times[0] {
            let step = (self.beat_times[1] - self.beat_times[0]).clamp(0.18, 2.0);
            return (sec - self.beat_times[0]) / step;
        }
        if sec >= self.beat_times[n - 1] {
            let step = (self.beat_times[n - 1] - self.beat_times[n - 2]).clamp(0.18, 2.0);
            return (n - 1) as f64 + (sec - self.beat_times[n - 1]) / step;
        }
        // `partition_point` finds the first index with `t > sec`, so `k = idx - 1` has `beat_times[k] <= sec < beat_times[k + 1]`.
        let idx = self.beat_times.partition_point(|&t| t <= sec);
        let k = idx.saturating_sub(1).min(n - 2);
        let t0 = self.beat_times[k];
        let t1 = self.beat_times[k + 1];
        let dt = (t1 - t0).max(1e-6);
        k as f64 + ((sec - t0) / dt).clamp(0.0, 1.0)
    }

    /// Local beat duration (seconds per beat) at any continuous fractional beat coordinate.
    pub fn beat_duration_at(&self, beat: f64) -> f64 {
        let n = self.beat_times.len();
        let fallback = (60.0 / self.avg_bpm.max(1.0)).clamp(0.18, 2.0);
        if n < 2 {
            return fallback;
        }
        if beat <= 0.0 {
            return (self.beat_times[1] - self.beat_times[0]).clamp(0.18, 2.0);
        }
        let max_k = n - 2;
        let k = (beat.floor() as usize).min(max_k);
        (self.beat_times[k + 1] - self.beat_times[k]).clamp(0.18, 2.0)
    }

    /// Snap a free-bounds loop's raw beat span to a clean musical loop cycle length so repeating
    /// loops stay beat-locked to the Master Clock without drifting across loop wraps:
    /// - Sub-beat stutter loops (`< 0.75` beats) snap to clean binary beat divisions (`1/16`, `1/8`, `1/4`, `1/2`).
    /// - Exact half-beat spans (within `±0.02` beats of `N + 0.5`, e.g. from Prep Editor `1/2`-beat snap) are preserved.
    /// - All other loops `>= 0.75` beats snap to the nearest integer beat count (`1, 2, 3, 4, 8, ...`).
    pub fn snap_free_loop_beats(raw_span_beats: f64) -> f64 {
        if !raw_span_beats.is_finite() || raw_span_beats <= 0.0 {
            return 1.0;
        }
        if raw_span_beats < 0.75 {
            const SUB_DIVS: [f64; 4] = [0.0625, 0.125, 0.25, 0.5];
            let mut best = 0.5;
            let mut best_dist = f64::INFINITY;
            for &d in &SUB_DIVS {
                let dist = (raw_span_beats - d).abs();
                if dist < best_dist {
                    best_dist = dist;
                    best = d;
                }
            }
            return best;
        }
        let half_rounded = (raw_span_beats * 2.0).round() / 2.0;
        if (half_rounded - half_rounded.round()).abs() > 0.25
            && (raw_span_beats - half_rounded).abs() <= 0.02
        {
            return half_rounded.max(0.5);
        }
        raw_span_beats.round().max(1.0)
    }

    /// Exact source timestamp (seconds) for a loop-relative fractional beat position under `warp_mode`.
    /// - `BeatLock`: locks every individual beat `k` to its exact beatgrid timestamp.
    /// - `BarLock`: locks every 4-beat bar boundary while keeping constant playback speed inside each bar.
    pub fn time_at_loop_beat(
        &self,
        start_beat: usize,
        end_beat: usize,
        loop_beat: f64,
        warp_mode: WarpMode,
    ) -> f64 {
        let end = end_beat.max(start_beat + 1);
        let loop_beats = (end - start_beat) as f64;

        if loop_beat < 0.0 {
            let start_sec = self.beat_time(start_beat);
            let step = if start_beat > 0 {
                (start_sec - self.beat_time(start_beat - 1)).clamp(0.18, 2.0)
            } else {
                (self.beat_time(1) - self.beat_time(0)).clamp(0.18, 2.0)
            };
            return (start_sec + loop_beat * step).max(0.0);
        }

        let wrapped = loop_beat.rem_euclid(loop_beats);
        match warp_mode {
            WarpMode::BeatLock => self.time_at_beat(start_beat as f64 + wrapped),
            WarpMode::BarLock => {
                let bar_offset = (wrapped / 4.0).floor() as usize;
                let bar_start = start_beat + bar_offset * 4;
                let bar_end = (bar_start + 4).min(end);
                let beats_in_bar = (bar_end.saturating_sub(bar_start)).max(1) as f64;
                let in_bar = (wrapped - (bar_offset * 4) as f64).clamp(0.0, beats_in_bar);
                let t0 = self.beat_time(bar_start);
                let t1 = self.beat_time(bar_end);
                t0 + (t1 - t0) * (in_bar / beats_in_bar)
            }
        }
    }

    /// Average nominal BPM across `[start_beat, end_beat]`, used for half-time / double-time octave matching.
    pub fn nominal_loop_bpm(&self, start_beat: usize, end_beat: usize) -> f64 {
        let end = end_beat.max(start_beat + 1);
        let beats = (end - start_beat) as f64;
        let span_sec = self.beat_time(end) - self.beat_time(start_beat);
        if span_sec > 0.05 && span_sec.is_finite() {
            (60.0 * beats / span_sec).clamp(40.0, 240.0)
        } else {
            self.avg_bpm.clamp(40.0, 240.0)
        }
    }

    /// Returns `true` if beat-to-beat durations inside `[start_beat, end_beat]` vary by > 0.5%
    /// (indicating a dynamic/variable-BPM beatgrid segment). Zero-allocation.
    pub fn is_variable_in_range(&self, start_beat: usize, end_beat: usize) -> bool {
        let n = self.beat_times.len();
        if n < 3 || end_beat <= start_beat + 1 {
            return false;
        }
        let hi = end_beat.min(n - 1);
        if hi <= start_beat + 1 {
            return false;
        }
        let mut min_dt = f64::INFINITY;
        let mut max_dt = 0.0_f64;
        for i in start_beat..hi {
            let dt = self.beat_times[i + 1] - self.beat_times[i];
            if dt > 0.1 && dt.is_finite() {
                min_dt = min_dt.min(dt);
                max_dt = max_dt.max(dt);
            }
        }
        min_dt.is_finite() && min_dt > 0.05 && ((max_dt - min_dt) / min_dt) > 0.005
    }
}

/// Target integrated loudness (ITU-R BS.1770 LUFS) for automatic DJ Remix Deck gain matching.
pub const TARGET_INTEGRATED_LUFS: f32 = -10.0;

/// Convert a track's measured integrated LUFS into a safe linear auto-gain multiplier
/// (`-12 dB .. +12 dB` clamp; returns `1.0` when unmeasured or out of plausible range).
pub fn lufs_to_auto_gain_linear(integrated_lufs: Option<f32>) -> f32 {
    let Some(lufs) = integrated_lufs else {
        return 1.0;
    };
    if !lufs.is_finite() || lufs <= -60.0 || lufs > 6.0 {
        return 1.0;
    }
    let delta_db = (TARGET_INTEGRATED_LUFS - lufs).clamp(-12.0, 12.0);
    10.0_f32.powf(delta_db / 20.0)
}

fn default_true_bool() -> bool {
    true
}

/// Metadata + non-destructive beat pointers for one sample loaded into a Remix Deck slot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoopSlotMeta {
    pub loop_id: String,
    pub track_id: String,
    pub track_title: String,
    pub stem_type: StemType,
    /// Active stems played together by this sample (1..=3 stems, canonical order).
    pub active_stems: Vec<StemType>,
    pub slot_order: usize,
    pub label: String,
    pub lyrics_text: Option<String>,
    pub start_beat: usize,
    pub end_beat: usize,
    pub bar_count: usize,
    pub pickup_ms: f64,
    /// Optional musical intro duration (in sample beats) played once before Beat 1 on start.
    #[serde(default)]
    pub intro_beats: f64,
    /// Optional musical outro duration (in sample beats) played once after loop end on stop.
    #[serde(default)]
    pub outro_beats: f64,
    pub energy_score: f32,
    pub seam_score: f32,
    pub warp_mode: WarpMode,
    /// Sample's own native BPM (inherits track avg_bpm by default; can be overridden per sample).
    #[serde(default)]
    pub bpm: Option<f64>,
    /// True when the source track has a genuinely dynamic/variable tempo (so per-loop BPM
    /// should follow the local beatgrid span instead of the track's constant `avg_bpm`).
    #[serde(default)]
    pub is_variable_bpm: bool,
    pub camelot_key: Option<String>,
    pub musical_key: Option<String>,
    pub semitone_override: i32,
    /// Per-sample Auto-Key-Sync toggle (default true; false disables automatic pitch shift).
    #[serde(default = "default_true_bool")]
    pub key_sync: bool,
    /// Playback mode: repeating beat-synced loop or single-pass one-shot.
    #[serde(default)]
    pub play_mode: SamplePlayMode,
    /// When `play_mode == OneShot`, whether to wait for the global Quantize grid (default false = immediate).
    #[serde(default)]
    pub quantize_oneshot: bool,
    /// Whether time-stretching/beat-warping is enabled (default true; one-shots may opt out).
    #[serde(default = "default_true_bool")]
    pub warp_enabled: bool,
    /// Optional explicit start timestamp (seconds) for free-time samples / one-shots.
    #[serde(default)]
    pub start_sec: Option<f64>,
    /// Optional explicit end timestamp (seconds) for free-time samples / one-shots.
    #[serde(default)]
    pub end_sec: Option<f64>,
    /// Optional custom color override (hex or palette id) for UI card & Kontrol F1 pad LED.
    #[serde(default)]
    pub color: Option<String>,
    /// Per-sample stop transition effect (Echo Out, Reverb Out, Dub Wash, Fade Out, Tape Stop).
    #[serde(default)]
    pub stop_fx: StopFxKind,
    /// Musical beat duration for Stop FX (`0.25..=8.0`; delay time for Echo/DubWash, length for Fade/TapeStop).
    #[serde(default = "default_stop_fx_beats")]
    pub stop_fx_beats: f32,
    /// Stop FX tail intensity / decay (`0.0..=1.0`; feedback for Echo/DubWash, room decay for Reverb, curve for TapeStop).
    #[serde(default = "default_stop_fx_decay")]
    pub stop_fx_decay: f32,
    /// Track integrated loudness (LUFS) for automatic DJ volume matching (`None` = unity gain).
    #[serde(default)]
    pub integrated_lufs: Option<f32>,
    /// Start timestamp offset (seconds) of the decoded stem files relative to the full track
    /// (`0.0` for full-track stems; `> 0.0` for baked sample-slice clips).
    #[serde(default)]
    pub clip_offset_sec: f64,
    pub stem_file_path: String,
    /// Per-stem resolved file paths (`[drums, instrumental, vocals]`) for multi-stem playback & live Prep preview.
    pub stem_file_paths: [Option<String>; 3],
    pub beatgrid: BeatGridData,
}

/// Kind of content loaded into a Sample Bank slot (`audio` stem sample vs `midi` pattern card).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SlotKind {
    #[default]
    Audio,
    Midi,
}

/// Single MIDI note event inside a loopable MIDI Card pattern (beat-relative coordinates).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MidiNoteEvent {
    /// MIDI pitch (`0..=127`, where `60` = C4 / Middle C, `36` = C1 / 808 Kick).
    pub pitch: u8,
    /// Start position in beats relative to Beat 0 of the MIDI loop (`>= 0.0`).
    pub start_beat: f64,
    /// Note duration in beats (`> 0.0`).
    pub duration_beats: f64,
    /// MIDI note-on velocity (`1..=127`).
    pub velocity: u8,
}

/// Immutable loopable MIDI sequence owned behind `Arc` on the real-time audio thread.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MidiClipPattern {
    /// Total loop length in beats (e.g. `4.0` = 1 bar, `8.0` = 2 bars, `16.0` = 4 bars).
    pub length_beats: f64,
    /// MIDI notes sorted by `start_beat`.
    pub notes: Vec<MidiNoteEvent>,
}

impl Default for MidiClipPattern {
    fn default() -> Self {
        Self {
            length_beats: 16.0,
            notes: Vec::new(),
        }
    }
}

impl MidiClipPattern {
    /// Sanitize & sort notes by `(start_beat, pitch)` off-thread before handing to CoreAudio.
    pub fn normalized(mut self) -> Self {
        self.length_beats = if self.length_beats.is_finite() {
            self.length_beats.clamp(0.25, 256.0)
        } else {
            16.0
        };
        self.notes.retain(|n| {
            n.start_beat.is_finite()
                && n.duration_beats.is_finite()
                && n.start_beat >= 0.0
                && n.start_beat < self.length_beats
                && n.duration_beats > 0.0
        });
        for n in &mut self.notes {
            n.pitch = n.pitch.min(127);
            n.velocity = n.velocity.clamp(1, 127);
            n.duration_beats = n.duration_beats.clamp(0.03125, self.length_beats * 2.0);
        }
        self.notes.sort_by(|a, b| {
            a.start_beat
                .partial_cmp(&b.start_beat)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.pitch.cmp(&b.pitch))
        });
        self
    }
}

fn default_sampler_root_note() -> u8 {
    60
}

/// Metadata & MIDI pattern for one loopable MIDI Card loaded into any Sample Bank slot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MidiSlotMeta {
    pub clip_id: String,
    pub label: String,
    /// `"builtin:poly_synth"`, `"builtin:drums_808"`, `"sample:<loop_id>"`, `"au:..."`, or `"vst3:..."`.
    pub instrument_id: String,
    pub instrument_name: String,
    /// `"builtin"`, `"sampler"`, `"au"`, or `"vst3"`.
    pub instrument_format: String,
    #[serde(default)]
    pub plugin_state_b64: Option<String>,
    #[serde(default)]
    pub is_drum_kit: bool,
    #[serde(default = "default_sampler_root_note")]
    pub sampler_root_note: u8,
    #[serde(default)]
    pub sampler_pitch_mode: SamplerPitchMode,
    #[serde(default = "default_true_bool")]
    pub sampler_preserve_formants: bool,
    #[serde(default)]
    pub sampler_one_shot: bool,
    /// Decoded stereo PCM for `instrument_format == "sampler"` (hydrated off the audio thread).
    #[serde(skip)]
    pub sampler_buffer: Option<Arc<StereoBuffer>>,
    pub pattern: MidiClipPattern,
    #[serde(default)]
    pub camelot_key: Option<String>,
    #[serde(default = "default_true_bool")]
    pub key_sync: bool,
    #[serde(default)]
    pub semitone_override: i32,
    #[serde(default)]
    pub play_mode: SamplePlayMode,
    #[serde(default)]
    pub quantize_oneshot: bool,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub stop_fx: StopFxKind,
    #[serde(default = "default_stop_fx_beats")]
    pub stop_fx_beats: f32,
    #[serde(default = "default_stop_fx_decay")]
    pub stop_fx_decay: f32,
}

impl MidiSlotMeta {
    pub fn sampler_config(&self) -> SamplerConfig {
        SamplerConfig {
            root_note: self.sampler_root_note.min(127),
            pitch_mode: self.sampler_pitch_mode,
            preserve_formants: self.sampler_preserve_formants,
            one_shot: self.sampler_one_shot,
        }
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Playback status of a single slot in a column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SlotState {
    Empty,
    Loaded,
    Queued,
    Playing,
}

/// Per-stem beat-aligned waveform envelopes (`0..=255`, normalized on the same scale as
/// `SlotSnapshot::waveform_peaks`) for each currently active stem so card waveforms can render
/// djay-style multi-stem color coding in real time.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotStemWaveforms {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drums: Vec<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instrumental: Vec<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vocals: Vec<u8>,
}

impl SlotStemWaveforms {
    pub fn is_empty(&self) -> bool {
        self.drums.is_empty() && self.instrumental.is_empty() && self.vocals.is_empty()
    }

    pub fn clear(&mut self) {
        self.drums.clear();
        self.instrumental.clear();
        self.vocals.clear();
    }

    pub fn set(&mut self, stem: StemType, peaks: Vec<u8>) {
        match stem {
            StemType::Drums => self.drums = peaks,
            StemType::Instrumental => self.instrumental = peaks,
            StemType::Vocals => self.vocals = peaks,
        }
    }

    pub fn get(&self, stem: StemType) -> &[u8] {
        match stem {
            StemType::Drums => &self.drums,
            StemType::Instrumental => &self.instrumental,
            StemType::Vocals => &self.vocals,
        }
    }
}

/// Snapshot of a single sample slot for UI rendering & Kontrol F1 pad LEDs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlotSnapshot {
    pub slot_order: usize,
    pub state: SlotState,
    /// `"audio"` for stem sample cards, `"midi"` for loopable MIDI cards.
    #[serde(default)]
    pub slot_kind: SlotKind,
    pub loop_id: Option<String>,
    /// Unique ID of the MIDI clip when `slot_kind == SlotKind::Midi`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_clip_id: Option<String>,
    /// Selected instrument identifier (`"builtin:..."`, `"au:..."`, or `"vst3:..."`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_instrument_id: Option<String>,
    /// Human-readable selected instrument name (e.g. `"Warm Poly Synth"`, `"Vital"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_instrument_name: Option<String>,
    /// Instrument format (`"builtin"`, `"sampler"`, `"au"`, or `"vst3"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_instrument_format: Option<String>,
    /// Sampler root MIDI note when `midi_instrument_format == Some("sampler")`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_sampler_root_note: Option<u8>,
    /// Sampler pitch engine mode (`"repitch"` or `"warp"`) when using a sample instrument.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_sampler_pitch_mode: Option<SamplerPitchMode>,
    /// True when this MIDI card's AU/VST3 native floating plugin window is currently open.
    #[serde(default, skip_serializing_if = "is_false")]
    pub midi_plugin_editor_open: bool,
    /// True for unpitched drum-kit MIDI cards (exempt from Master Key pitch transposition).
    #[serde(default, skip_serializing_if = "is_false")]
    pub midi_is_drum_kit: bool,
    /// MIDI notes for mini piano-roll rendering on Sample Bank cards (omitted when unchanged).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_notes: Option<Vec<MidiNoteEvent>>,
    pub track_id: Option<String>,
    pub track_title: Option<String>,
    pub label: Option<String>,
    pub lyrics_text: Option<String>,
    /// Primary stem classification of the loaded sample (drives card accent & F1 pad LED color).
    #[serde(default)]
    pub stem_type: Option<StemType>,
    pub active_stems: Vec<StemType>,
    /// All separated stems available on disk for this slot's track (e.g. `[Drums, Instrumental, Vocals]`).
    #[serde(default)]
    pub available_stems: Vec<StemType>,
    pub bar_count: usize,
    pub beat_count: usize,
    pub pickup_ms: f64,
    #[serde(default)]
    pub intro_beats: f64,
    #[serde(default)]
    pub outro_beats: f64,
    pub energy_score: f32,
    pub seam_score: f32,
    pub warp_mode: WarpMode,
    /// Sample's own native BPM (inherited from song or overridden per sample).
    #[serde(default)]
    pub bpm: Option<f64>,
    pub camelot_key: Option<String>,
    pub semitone_override: i32,
    pub auto_semitones: i32,
    pub applied_semitones: i32,
    pub key_distance_warning: bool,
    /// Per-sample Key-Sync toggle.
    #[serde(default = "default_true_bool")]
    pub key_sync: bool,
    /// Loop vs One-Shot playback mode.
    #[serde(default)]
    pub play_mode: SamplePlayMode,
    /// Whether one-shot triggers wait for Quantize grid.
    #[serde(default)]
    pub quantize_oneshot: bool,
    /// Whether tempo warping is enabled.
    #[serde(default = "default_true_bool")]
    pub warp_enabled: bool,
    #[serde(default)]
    pub start_sec: Option<f64>,
    #[serde(default)]
    pub end_sec: Option<f64>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub stop_fx: StopFxKind,
    #[serde(default = "default_stop_fx_beats")]
    pub stop_fx_beats: f32,
    #[serde(default = "default_stop_fx_decay")]
    pub stop_fx_decay: f32,
    /// Downsampled beat-aligned waveform peak envelope (`0..=255`) across the loop span for card display.
    /// Omitted from incremental knob/FX telemetry frames when unchanged so IPC payloads stay tiny.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waveform_peaks: Option<Vec<u8>>,
    /// Per-stem beat-aligned waveform peak envelopes (`0..=255`) for active stems, enabling
    /// djay-style stem-colored waveform rendering on Sample Bank cards.
    /// Omitted from incremental knob/FX telemetry frames when unchanged so IPC payloads stay tiny.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stem_waveform_peaks: Option<SlotStemWaveforms>,
}

impl SlotSnapshot {
    pub fn empty(slot_order: usize) -> Self {
        Self {
            slot_order,
            state: SlotState::Empty,
            slot_kind: SlotKind::Audio,
            loop_id: None,
            midi_clip_id: None,
            midi_instrument_id: None,
            midi_instrument_name: None,
            midi_instrument_format: None,
            midi_sampler_root_note: None,
            midi_sampler_pitch_mode: None,
            midi_plugin_editor_open: false,
            midi_is_drum_kit: false,
            midi_notes: None,
            track_id: None,
            track_title: None,
            label: None,
            lyrics_text: None,
            stem_type: None,
            active_stems: Vec::new(),
            available_stems: Vec::new(),
            bar_count: 0,
            beat_count: 0,
            pickup_ms: 0.0,
            intro_beats: 0.0,
            outro_beats: 0.0,
            energy_score: 0.0,
            seam_score: 0.0,
            warp_mode: WarpMode::BeatLock,
            bpm: None,
            camelot_key: None,
            semitone_override: 0,
            auto_semitones: 0,
            applied_semitones: 0,
            key_distance_warning: false,
            key_sync: true,
            play_mode: SamplePlayMode::Loop,
            quantize_oneshot: false,
            warp_enabled: true,
            start_sec: None,
            end_sec: None,
            color: None,
            stop_fx: StopFxKind::None,
            stop_fx_beats: default_stop_fx_beats(),
            stop_fx_decay: default_stop_fx_decay(),
            waveform_peaks: None,
            stem_waveform_peaks: None,
        }
    }
}

/// Snapshot of one Sample Lane (`0..15`, displayed as Lanes `1..16`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaneSnapshot {
    /// 0-based lane index (`0..15`, displayed as `1..16`).
    pub lane: usize,
    /// Optional user-assigned lane label (e.g. `"Drums"`, `"Vox"`, `"Perc"`).
    #[serde(default)]
    pub label: Option<String>,
    /// Operating mode (`sample` pad bank vs live hosted `instrument` plugin).
    #[serde(default)]
    pub mode: LaneMode,
    /// Whether this lane's live Instrument plugin is currently armed/running (unmuted into the lane).
    #[serde(default)]
    pub instrument_enabled: bool,
    /// Live hosted AU / VST3 instrument snapshot when `mode == LaneMode::Instrument`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument: Option<PluginSlotSnapshot>,
    pub volume: f32,
    pub filter: f32, // -1.0 .. 0.0 (bypass) .. +1.0 (active Color FX bipolar amount)
    #[serde(default)]
    pub color_fx: ColorFxKind,
    /// When `Some`, this lane's 1-knob Color FX runs the specified Superknob preset ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superknob_id: Option<String>,
    pub muted: bool,
    pub cue: bool,
    pub active_slot: Option<usize>,
    pub queued_slot: Option<usize>,
    /// Slot currently finishing its loop / playing its musical outro before stopping.
    #[serde(default)]
    pub exiting_slot: Option<usize>,
    /// Slot currently ringing out a Stop FX tail (Echo Out / Reverb Out / Dub Wash / Fade Out / Tape Stop).
    #[serde(default)]
    pub tailing_slot: Option<usize>,
    /// Loop playback progress `0.0..1.0` for live Canvas progress playhead.
    pub progress: f32,
    pub peak_level: f32,
    pub slots: Vec<SlotSnapshot>,
}

/// Complete structural snapshot emitted to UI & hardware controllers on state changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineTelemetry {
    pub master_bpm: f64,
    pub master_camelot: String,
    pub quantize: QuantizeMode,
    pub playing: bool,
    pub beat_phase: f32,
    pub bar_phase: f32,
    pub beat_in_bar: u8,
    pub bar_count: u64,
    pub master_peak_l: f32,
    pub master_peak_r: f32,
    /// Active Master Lookahead Limiter gain reduction in dB (`0.0` = idle, `> 0.0` = limiting).
    #[serde(default)]
    pub master_limiter_gr_db: f32,
    pub cue_peak_l: f32,
    pub cue_peak_r: f32,
    pub cue_mix: f32,
    pub split_cue: bool,
    pub recording: bool,
    pub recording_sec: f64,
    pub recording_path: Option<String>,
    pub cue_preview_loop_id: Option<String>,
    pub cue_preview_position_sec: f64,
    #[serde(default)]
    pub cue_preview_exiting: bool,
    pub track_preview_track_id: Option<String>,
    pub track_preview_playing: bool,
    pub track_preview_position_sec: f64,
    pub track_preview_duration_sec: f64,
    pub audio_running: bool,
    pub active_device: Option<String>,
    pub lanes: Vec<LaneSnapshot>,
    pub fx_units: [FxUnitSnapshot; 4],
}

/// Lightweight high-frequency meter, clock, playhead & loop-progress frame emitted at ~30 Hz
/// so the UI can paint meters/LEDs/playheads/progress directly without React re-renders.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LiveMeterFrame {
    pub playing: bool,
    pub beat_in_bar: u8,
    pub bar_count: u64,
    pub recording: bool,
    pub recording_sec: f64,
    pub master_peak_l: f32,
    pub master_peak_r: f32,
    /// Active Master Lookahead Limiter gain reduction in dB (`0.0` = idle, `> 0.0` = limiting).
    #[serde(default)]
    pub master_limiter_gr_db: f32,
    pub cue_peak_l: f32,
    pub cue_peak_r: f32,
    pub lane_progress: [f32; NUM_LANES],
    pub lane_peak: [f32; NUM_LANES],
    pub cue_preview_position_sec: f64,
    pub track_preview_playing: bool,
    pub track_preview_position_sec: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lufs_auto_gain_normalizes_and_clamps_safely() {
        assert!((lufs_to_auto_gain_linear(None) - 1.0).abs() < 1e-6);
        assert!((lufs_to_auto_gain_linear(Some(-10.0)) - 1.0).abs() < 1e-5);
        // -16 LUFS is 6 dB quieter than -10 LUFS -> ~2.0x linear gain
        let boost_6db = lufs_to_auto_gain_linear(Some(-16.0));
        assert!((boost_6db - 1.995_262).abs() < 0.01, "boost_6db={boost_6db}");
        // -4 LUFS is 6 dB louder -> ~0.5x linear gain
        let cut_6db = lufs_to_auto_gain_linear(Some(-4.0));
        assert!((cut_6db - 0.501_187).abs() < 0.01, "cut_6db={cut_6db}");
        // Extreme quiet track clamps at +12 dB (~3.98x)
        let clamped_hi = lufs_to_auto_gain_linear(Some(-35.0));
        assert!((clamped_hi - 3.981_07).abs() < 0.02, "clamped_hi={clamped_hi}");
        // Silence / implausible values fall back to unity
        assert!((lufs_to_auto_gain_linear(Some(-80.0)) - 1.0).abs() < 1e-6);
        assert!((lufs_to_auto_gain_linear(Some(f32::NAN)) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn fx_enums_cycle_through_all_variants() {
        let mut c = ColorFxKind::Filter;
        for expected in ColorFxKind::ALL {
            assert_eq!(c, expected);
            c = c.next();
        }
        assert_eq!(c, ColorFxKind::Filter);

        let mut b = BeatFxKind::DubDelay;
        for expected in BeatFxKind::ALL {
            assert_eq!(b, expected);
            b = b.next();
        }
        assert_eq!(b, BeatFxKind::DubDelay);

        let mut d = BeatDivision::Beat1_16;
        for expected in BeatDivision::ALL {
            assert_eq!(d, expected);
            d = d.next();
        }
        assert_eq!(d, BeatDivision::Beat1_16);
    }

    #[test]
    fn telemetry_structs_stay_small_on_stack() {
        // Guard against stack overflow on small-stack OS threads (e.g. CoreMIDI's 512 KB thread):
        // EngineTelemetry and LaneSnapshot must store lanes/slots on the heap, not inline arrays.
        assert!(
            std::mem::size_of::<EngineTelemetry>() < 2048,
            "EngineTelemetry stack size grew too large: {} bytes",
            std::mem::size_of::<EngineTelemetry>()
        );
        assert!(
            std::mem::size_of::<LaneSnapshot>() < 1024,
            "LaneSnapshot stack size grew too large: {} bytes",
            std::mem::size_of::<LaneSnapshot>()
        );
    }

    #[test]
    fn stem_type_three_stem_contract_and_legacy_aliases() {
        assert_eq!(StemType::ALL, [StemType::Drums, StemType::Instrumental, StemType::Vocals]);
        assert_eq!(StemType::Drums.bit(), 1 << 0);
        assert_eq!(StemType::Instrumental.bit(), 1 << 1);
        assert_eq!(StemType::Vocals.bit(), 1 << 2);
        assert!(!StemType::Drums.is_pitched());
        assert!(StemType::Instrumental.is_pitched());
        assert!(StemType::Vocals.is_pitched());
        assert!(!StemType::Instrumental.preserve_formants());
        assert!(StemType::Vocals.preserve_formants());

        for name in ["instrumental", "inst", "melody", "bass", "other", "synth", "accompaniment"] {
            assert_eq!(StemType::from_str_name(name), Some(StemType::Instrumental), "failed for {name}");
        }
        assert_eq!(StemType::from_str_name("drum"), Some(StemType::Drums));
        assert_eq!(StemType::from_str_name("vocal"), Some(StemType::Vocals));
        assert_eq!(StemType::from_index(0), Some(StemType::Drums));
        assert_eq!(StemType::from_index(1), Some(StemType::Instrumental));
        assert_eq!(StemType::from_index(2), Some(StemType::Vocals));
        assert_eq!(StemType::from_index(3), None);
        assert_eq!(
            canonicalize_active_stems(StemType::Drums, &[StemType::Vocals, StemType::Instrumental, StemType::Vocals]),
            vec![StemType::Instrumental, StemType::Vocals]
        );
    }
}
