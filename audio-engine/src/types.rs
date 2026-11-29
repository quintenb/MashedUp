//! Shared types, enums, configurations, and real-time telemetry snapshots for MashedUp.

use serde::{Deserialize, Serialize};

/// Four Remix Decks (A, B, C, D).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum DeckId {
    A = 0,
    B = 1,
    C = 2,
    D = 3,
}

impl DeckId {
    pub const ALL: [DeckId; 4] = [DeckId::A, DeckId::B, DeckId::C, DeckId::D];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(DeckId::A),
            1 => Some(DeckId::B),
            2 => Some(DeckId::C),
            3 => Some(DeckId::D),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            DeckId::A => "A",
            DeckId::B => "B",
            DeckId::C => "C",
            DeckId::D => "D",
        }
    }
}

/// Four stem columns per Remix Deck.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StemType {
    Drums = 0,
    Bass = 1,
    Melody = 2,
    Vocals = 3,
}

impl StemType {
    pub const ALL: [StemType; 4] = [
        StemType::Drums,
        StemType::Bass,
        StemType::Melody,
        StemType::Vocals,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(StemType::Drums),
            1 => Some(StemType::Bass),
            2 => Some(StemType::Melody),
            3 => Some(StemType::Vocals),
            _ => None,
        }
    }

    pub fn from_str_name(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "drums" => Some(StemType::Drums),
            "bass" => Some(StemType::Bass),
            "melody" | "other" => Some(StemType::Melody),
            "vocals" => Some(StemType::Vocals),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            StemType::Drums => "drums",
            StemType::Bass => "bass",
            StemType::Melody => "melody",
            StemType::Vocals => "vocals",
        }
    }

    /// Drums are time-stretched only (never pitch-shifted); Bass, Melody, Vocals follow Auto-Key-Sync.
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

/// Convert a slice of `StemType` into a 4-bit stem mask (`drums=1, bass=2, melody=4, vocals=8`).
pub fn stems_to_mask(stems: &[StemType]) -> u8 {
    let mut mask = 0u8;
    for &st in stems {
        mask |= st.bit();
    }
    mask
}

/// Returns `true` if any stem in `stems` is pitched (Bass, Melody, or Vocals).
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

/// Crossfader bus assignment per deck.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CrossfaderAssign {
    Left,
    #[default]
    Thru,
    Right,
}

/// 5 switchable 1-knob bipolar Color FX modes available on every Remix Deck and Stem Column.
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

/// Routing bitmask constants for Beat FX units.
pub const FX_DECK_A_BIT: u8 = 1 << 0;
pub const FX_DECK_B_BIT: u8 = 1 << 1;
pub const FX_DECK_C_BIT: u8 = 1 << 2;
pub const FX_DECK_D_BIT: u8 = 1 << 3;
pub const FX_MASTER_BIT: u8 = 1 << 4;
pub const FX_ALL_STEMS_MASK: u8 = 0b1111;

/// Snapshot of one assignable Beat-Synced FX Unit (`FX 1` or `FX 2`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FxUnitSnapshot {
    pub unit: usize,
    pub enabled: bool,
    pub kind: BeatFxKind,
    /// Wet/Dry mix (`0.0..=1.0`).
    pub wet: f32,
    /// Secondary intensity parameter (`0.0..=1.0`: feedback / decay / gate / brake curve).
    pub param: f32,
    pub beat_div: BeatDivision,
    /// Assigned sources: bits 0..3 = Decks A..D, bit 4 = Master bus.
    pub deck_mask: u8,
    /// Stem filter bitmask (`0b1111` = all stems; bits 0..3 = Drums, Bass, Melody, Vocals).
    pub stem_mask: u8,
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
                deck_mask: FX_DECK_A_BIT | FX_DECK_B_BIT,
                stem_mask: FX_ALL_STEMS_MASK,
            },
            1 => Self {
                unit: 1,
                enabled: false,
                kind: BeatFxKind::BeatRepeat,
                wet: 1.0,
                param: 0.75,
                beat_div: BeatDivision::Beat1_4,
                deck_mask: FX_DECK_A_BIT | FX_DECK_B_BIT,
                stem_mask: FX_ALL_STEMS_MASK,
            },
            2 => Self {
                unit: 2,
                enabled: false,
                kind: BeatFxKind::Reverb,
                wet: 0.55,
                param: 0.62,
                beat_div: BeatDivision::Beat1_2,
                deck_mask: FX_MASTER_BIT,
                stem_mask: FX_ALL_STEMS_MASK,
            },
            _ => Self {
                unit: 3,
                enabled: false,
                kind: BeatFxKind::Gater,
                wet: 0.85,
                param: 0.5,
                beat_div: BeatDivision::Beat1_8,
                deck_mask: FX_DECK_A_BIT | FX_DECK_B_BIT,
                stem_mask: FX_ALL_STEMS_MASK,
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
    /// Active stems played together by this sample (1..=4 stems, canonical order).
    pub active_stems: Vec<StemType>,
    pub slot_order: usize,
    pub label: String,
    pub lyrics_text: Option<String>,
    pub start_beat: usize,
    pub end_beat: usize,
    pub bar_count: usize,
    pub pickup_ms: f64,
    pub energy_score: f32,
    pub seam_score: f32,
    pub warp_mode: WarpMode,
    /// Sample's own native BPM (inherits track avg_bpm by default; can be overridden per sample).
    #[serde(default)]
    pub bpm: Option<f64>,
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
    /// Track integrated loudness (LUFS) for automatic DJ volume matching (`None` = unity gain).
    #[serde(default)]
    pub integrated_lufs: Option<f32>,
    pub stem_file_path: String,
    /// Per-stem resolved file paths (`[drums, bass, melody, vocals]`) for multi-stem playback & live Prep preview.
    pub stem_file_paths: [Option<String>; 4],
    pub beatgrid: BeatGridData,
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

/// Snapshot of a single sample slot for UI rendering & Kontrol F1 pad LEDs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlotSnapshot {
    pub slot_order: usize,
    pub state: SlotState,
    pub loop_id: Option<String>,
    pub track_id: Option<String>,
    pub track_title: Option<String>,
    pub label: Option<String>,
    pub lyrics_text: Option<String>,
    /// Primary stem classification of the loaded sample (drives card accent & F1 pad LED color).
    #[serde(default)]
    pub stem_type: Option<StemType>,
    pub active_stems: Vec<StemType>,
    pub bar_count: usize,
    pub beat_count: usize,
    pub pickup_ms: f64,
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
    /// Downsampled beat-aligned waveform peak envelope (`0..=255`) across the loop span for card display.
    /// Omitted from incremental knob/FX telemetry frames when unchanged so IPC payloads stay tiny.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waveform_peaks: Option<Vec<u8>>,
}

impl SlotSnapshot {
    pub fn empty(slot_order: usize) -> Self {
        Self {
            slot_order,
            state: SlotState::Empty,
            loop_id: None,
            track_id: None,
            track_title: None,
            label: None,
            lyrics_text: None,
            stem_type: None,
            active_stems: Vec::new(),
            bar_count: 0,
            beat_count: 0,
            pickup_ms: 0.0,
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
            waveform_peaks: None,
        }
    }
}

/// Snapshot of one Numbered Column (`1..4`, index `0..3`) in a deck.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnSnapshot {
    /// Legacy stem enum slot index (kept aligned with `column_index` `0..3` for wire compatibility).
    pub stem_type: StemType,
    /// 0-based numbered column index (`0..3`, displayed as `1..4`).
    #[serde(default)]
    pub column_index: usize,
    /// Optional user-assigned column label (e.g. `"Vox"`, `"Perc"`).
    #[serde(default)]
    pub label: Option<String>,
    pub volume: f32,
    pub filter: f32, // -1.0 .. 0.0 (bypass) .. +1.0 (active Color FX bipolar amount)
    #[serde(default)]
    pub color_fx: ColorFxKind,
    pub muted: bool,
    pub cue: bool,
    pub active_slot: Option<usize>,
    pub queued_slot: Option<usize>,
    /// Loop playback progress `0.0..1.0` for live Canvas progress ring.
    pub progress: f32,
    pub peak_level: f32,
    pub slots: [SlotSnapshot; 8],
}

/// Snapshot of one Remix Deck (A / B / C / D).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeckSnapshot {
    pub deck_id: DeckId,
    /// Optional custom deck name (defaults to `"Deck A"`..`"Deck D"` in UI when `None`).
    #[serde(default)]
    pub name: Option<String>,
    pub volume: f32,
    pub trim: f32,
    pub eq_low: f32,
    pub eq_mid: f32,
    pub eq_high: f32,
    pub filter: f32,
    #[serde(default)]
    pub color_fx: ColorFxKind,
    pub cue: bool,
    /// True when this deck is the active Master Deck driving synced BPM & Key.
    pub is_master: bool,
    /// This deck's own independent BPM (adopted from loaded track or set manually).
    pub bpm: f64,
    /// Live playback BPM (equals Master Deck's BPM when `sync` is enabled, otherwise `bpm`).
    pub effective_bpm: f64,
    /// BPM Sync to the Master Deck (ignored when `is_master` is true).
    pub sync: bool,
    /// This deck's own Camelot key (adopted from loaded track or set manually).
    pub camelot_key: String,
    /// Live target Camelot key (equals Master Deck's key when `key_sync` is enabled, otherwise `camelot_key`).
    pub effective_camelot: String,
    /// Key Sync to the Master Deck (ignored when `is_master` is true).
    pub key_sync: bool,
    pub crossfader_assign: CrossfaderAssign,
    pub peak_l: f32,
    pub peak_r: f32,
    pub columns: [ColumnSnapshot; 4],
}

/// Complete structural snapshot emitted to UI & hardware controllers on state changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineTelemetry {
    pub master_deck: DeckId,
    pub master_bpm: f64,
    pub master_camelot: String,
    pub quantize: QuantizeMode,
    pub playing: bool,
    pub beat_phase: f32,
    pub bar_phase: f32,
    pub beat_in_bar: u8,
    pub bar_count: u64,
    pub crossfader: f32,
    pub master_peak_l: f32,
    pub master_peak_r: f32,
    pub cue_peak_l: f32,
    pub cue_peak_r: f32,
    pub cue_mix: f32,
    pub split_cue: bool,
    pub recording: bool,
    pub recording_sec: f64,
    pub recording_path: Option<String>,
    pub cue_preview_loop_id: Option<String>,
    pub cue_preview_position_sec: f64,
    pub track_preview_track_id: Option<String>,
    pub track_preview_playing: bool,
    pub track_preview_position_sec: f64,
    pub track_preview_duration_sec: f64,
    pub audio_running: bool,
    pub active_device: Option<String>,
    pub decks: [DeckSnapshot; 4],
    pub fx_units: [FxUnitSnapshot; 4],
}

/// Lightweight (~240-byte) high-frequency meter, clock, playhead & loop-progress frame emitted at ~30 Hz
/// so the UI can paint meters/LEDs/playheads/progress rings directly without React re-renders or 30KB IPC payloads.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LiveMeterFrame {
    pub playing: bool,
    pub beat_in_bar: u8,
    pub bar_count: u64,
    pub recording: bool,
    pub recording_sec: f64,
    pub master_peak_l: f32,
    pub master_peak_r: f32,
    pub cue_peak_l: f32,
    pub cue_peak_r: f32,
    pub deck_peak_l: [f32; 4],
    pub deck_peak_r: [f32; 4],
    pub col_progress: [[f32; 4]; 4],
    pub col_peak: [[f32; 4]; 4],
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
}
