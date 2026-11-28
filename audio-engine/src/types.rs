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
}

/// Metadata + non-destructive beat pointers for one loop loaded into a Remix Deck slot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoopSlotMeta {
    pub loop_id: String,
    pub track_id: String,
    pub track_title: String,
    pub stem_type: StemType,
    /// Active stems played together by this loop (1..=4 stems, canonical order).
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
    pub camelot_key: Option<String>,
    pub musical_key: Option<String>,
    pub semitone_override: i32,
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

/// Snapshot of a single loop slot for UI rendering & Kontrol F1 pad LEDs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlotSnapshot {
    pub slot_order: usize,
    pub state: SlotState,
    pub loop_id: Option<String>,
    pub track_id: Option<String>,
    pub track_title: Option<String>,
    pub label: Option<String>,
    pub lyrics_text: Option<String>,
    pub active_stems: Vec<StemType>,
    pub bar_count: usize,
    pub beat_count: usize,
    pub pickup_ms: f64,
    pub energy_score: f32,
    pub seam_score: f32,
    pub warp_mode: WarpMode,
    pub camelot_key: Option<String>,
    pub semitone_override: i32,
    pub auto_semitones: i32,
    pub applied_semitones: i32,
    pub key_distance_warning: bool,
    /// Downsampled beat-aligned waveform peak envelope (`0..=255`) across the loop span for card display.
    #[serde(default)]
    pub waveform_peaks: Vec<u8>,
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
            active_stems: Vec::new(),
            bar_count: 0,
            beat_count: 0,
            pickup_ms: 0.0,
            energy_score: 0.0,
            seam_score: 0.0,
            warp_mode: WarpMode::BeatLock,
            camelot_key: None,
            semitone_override: 0,
            auto_semitones: 0,
            applied_semitones: 0,
            key_distance_warning: false,
            waveform_peaks: Vec::new(),
        }
    }
}

/// Snapshot of one Stem Column (Drums / Bass / Melody / Vocals) in a deck.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnSnapshot {
    pub stem_type: StemType,
    pub volume: f32,
    pub filter: f32, // -1.0 (LP) .. 0.0 (bypass) .. +1.0 (HP)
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
    pub volume: f32,
    pub trim: f32,
    pub eq_low: f32,
    pub eq_mid: f32,
    pub eq_high: f32,
    pub filter: f32,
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
