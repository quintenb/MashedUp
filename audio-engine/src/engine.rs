//! 16-Lane Unified Sample Bank + Headphone Cue Preview CoreAudio (`cpal`) Real-Time Engine.
//!
//! Architecture invariants:
//! - Audio callback performs ZERO heap allocations and takes ZERO mutex locks.
//! - All controller commands cross into the audio thread via a lock-free `rtrb` SPSC ring buffer.
//! - Old `Arc<StereoBuffer>` handles are returned on a garbage `rtrb` ring buffer for off-thread drop.
//! - Single Master Clock (BPM & Camelot Key) drives all 16 Sample Lanes; per-slot `warp_enabled`,
//!   `key_sync`, `semitone_override`, and `play_mode` allow individual overrides.
//! - Multi-channel CoreAudio routing maps Master Bus -> `master_channels` (e.g. Ch 1–2) and
//!   Headphone Cue Bus -> `cue_channels` (e.g. Ch 3–4), with Cue/Master mix & Split Cue support!

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use anyhow::{anyhow, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat, Stream, StreamConfig, SupportedBufferSize};
use rtrb::{Consumer, Producer, RingBuffer};
use serde::{Deserialize, Serialize};

use crate::camelot::compute_key_sync_for_slot_stem;
use crate::decoder::{AudioBufferCache, StereoBuffer};
use crate::dsp::{
    soft_clip, BeatFxUnit, GainSmoother, LookaheadLimiter, PeakMeter, SubsonicFilter,
};
use crate::midi_sampler::{BuiltInSampler, SamplerConfig};
use crate::midi_synth::{
    list_builtin_instruments, BuiltInInstrumentInfo, BuiltInPreset, BuiltInSynth,
    MidiSlotSequencer,
};
use crate::plugin::{
    scan_all_plugins, PluginCategory, PluginDescriptor, PluginHandle, PluginMidiEvent,
    PluginParamInfo, PluginSlotSnapshot, PluginTransportInfo,
};
use crate::quantizer::{MasterClock, QuantizedAction, QuantizerQueue};
use crate::recorder::{LiveSetRecorder, RecorderTap};
#[cfg(target_os = "macos")]
use crate::rt_pool::{get_macos_device_buffer_frame_size, list_macos_output_devices};
use crate::rt_pool::{mix_add_in_place, RtDeckPool};
use crate::superknob::{
    hash_preset_id, CompiledSuperknob, SuperknobPreset, SuperknobProcessor,
};
use crate::types::{
    canonicalize_active_stems, default_stop_fx_beats, default_stop_fx_decay, has_pitched_stem,
    lufs_to_auto_gain_linear, stems_to_mask, AudioDeviceInfo, AudioRoutingConfig, BeatDivision,
    BeatFxKind, BeatGridData, ColorFxKind, EngineTelemetry, FxUnitSnapshot, LaneMode, LaneSnapshot,
    LiveMeterFrame, LoopSlotMeta, MidiClipPattern, MidiSlotMeta, QuantizeMode, RecorderFormat,
    SamplePlayMode, SlotKind, SlotSnapshot, SlotState, SlotStemWaveforms, StemType, StopFxKind,
    WarpMode, NUM_LANES, SLOTS_PER_LANE, SLOTS_PER_PAGE,
};
use crate::voice::{DroppedVoiceResources, LoadedSlotAudio, LoadedSlotMidi, StemVoice};

const MAX_CALLBACK_FRAMES: usize = 2048;

/// Heap-backed objects returned from the real-time CoreAudio callback to be dropped off-thread.
pub enum DeferredDrop {
    Buffer(Arc<StereoBuffer>),
    BeatGrid(Arc<BeatGridData>),
    MidiPattern(Arc<MidiClipPattern>),
    Plugin(Arc<PluginHandle>),
    Superknob(Box<SuperknobProcessor>),
    SuperknobConfig(Arc<CompiledSuperknob>),
}

/// Commands sent from the UI / Hardware Controller to the CoreAudio callback via lock-free `rtrb`.
pub enum AudioCommand {
    LoadSlot {
        lane: usize,
        slot: usize,
        audio: LoadedSlotAudio,
    },
    /// Load a loopable MIDI Card into `(lane, slot)`, replacing any Audio or MIDI slot there.
    LoadMidiSlot {
        lane: usize,
        slot: usize,
        midi: LoadedSlotMidi,
    },
    /// Atomically replace a loaded slot's audio/beatgrid/stems and cleanly transition any
    /// actively playing warpers onto the updated buffers at the preserved loop beat phase.
    RefreshSlot {
        lane: usize,
        slot: usize,
        audio: LoadedSlotAudio,
    },
    /// Atomically update a loaded MIDI Card's pattern/instrument/metadata while preserving beat phase!
    RefreshMidiSlot {
        lane: usize,
        slot: usize,
        midi: LoadedSlotMidi,
    },
    /// Deliver an audition MIDI note/CC to a MIDI Card slot (even while inactive, rendered into Cue!).
    AuditionSlotMidi {
        lane: usize,
        slot: usize,
        event: PluginMidiEvent,
    },
    /// Start looping MIDI clip preview in the Cue preview bus (for MIDI Editor & Picker auditioning).
    StartMidiPreview {
        pattern: Arc<MidiClipPattern>,
        builtin_preset: BuiltInPreset,
        plugin: Option<Arc<PluginHandle>>,
        sampler_buffer: Option<Arc<StereoBuffer>>,
        sampler_config: SamplerConfig,
        transpose: i32,
        one_shot: bool,
        seq: u32,
    },
    /// Live-update the currently playing MIDI preview pattern preserving beat phase.
    UpdateMidiPreviewPattern {
        pattern: Arc<MidiClipPattern>,
        sampler_buffer: Option<Arc<StereoBuffer>>,
        sampler_config: SamplerConfig,
        transpose: i32,
        one_shot: bool,
    },
    /// Audition a single MIDI note/CC on the standalone preview synth/plugin/sampler.
    AuditionPreviewMidi {
        builtin_preset: BuiltInPreset,
        plugin: Option<Arc<PluginHandle>>,
        sampler_buffer: Option<Arc<StereoBuffer>>,
        sampler_config: SamplerConfig,
        event: PluginMidiEvent,
    },
    StopMidiPreview,
    ClearSlot {
        lane: usize,
        slot: usize,
    },
    MoveOrSwapSlot {
        src_lane: usize,
        src_slot: usize,
        dst_lane: usize,
        dst_slot: usize,
    },
    TriggerSlot {
        lane: usize,
        slot: usize,
    },
    ToggleSlot {
        lane: usize,
        slot: usize,
        immediate: bool,
    },
    /// Atomically launch/stop all 16 lanes of a Mashup Scene on the exact same quantized beat!
    TriggerScene {
        slots: [Option<usize>; NUM_LANES],
    },
    StopLane {
        lane: usize,
        immediate: bool,
    },
    StopAll,
    SetLaneVolume {
        lane: usize,
        volume: f32,
    },
    SetLaneFilter {
        lane: usize,
        filter: f32,
    },
    SetLaneColorFx {
        lane: usize,
        kind: ColorFxKind,
    },
    SetLaneSuperknob {
        lane: usize,
        processor: Box<SuperknobProcessor>,
    },
    UpdateSuperknobConfig {
        preset_id_hash: u64,
        compiled: Arc<CompiledSuperknob>,
    },
    SetLaneMute {
        lane: usize,
        muted: bool,
    },
    SetLaneCue {
        lane: usize,
        cue: bool,
    },
    SetSlotWarpMode {
        lane: usize,
        slot: usize,
        mode: WarpMode,
    },
    SetSlotSemitoneOverride {
        lane: usize,
        slot: usize,
        semitones: i32,
    },
    SetSlotKeySync {
        lane: usize,
        slot: usize,
        key_sync: bool,
    },
    SetSlotPlayMode {
        lane: usize,
        slot: usize,
        play_mode: SamplePlayMode,
    },
    SetSlotQuantizeOneshot {
        lane: usize,
        slot: usize,
        quantize_oneshot: bool,
    },
    SetSlotWarpEnabled {
        lane: usize,
        slot: usize,
        warp_enabled: bool,
    },
    SetSlotStopFx {
        lane: usize,
        slot: usize,
        stop_fx: StopFxKind,
        stop_fx_beats: f32,
        stop_fx_decay: f32,
    },
    SetSlotActiveStems {
        lane: usize,
        slot: usize,
        active_stem_mask: u8,
        stem_buffers: [Option<Arc<StereoBuffer>>; 3],
    },
    SetFxUnitEnabled {
        unit: usize,
        enabled: bool,
    },
    SetFxUnitKind {
        unit: usize,
        kind: BeatFxKind,
    },
    SetFxUnitWet {
        unit: usize,
        wet: f32,
    },
    SetFxUnitParam {
        unit: usize,
        param: f32,
    },
    SetFxUnitBeatDiv {
        unit: usize,
        beat_div: BeatDivision,
    },
    SetFxUnitRouting {
        unit: usize,
        lane_mask: u16,
        master: bool,
    },
    /// Attach or detach a live AU / VST3 Effect plugin inside one of the 4 FX Rack units.
    SetFxPlugin {
        unit: usize,
        plugin: Option<Arc<PluginHandle>>,
    },
    /// Switch a lane between `Sample` (8 pad slots) and `Instrument` (live AU/VST3 instrument).
    SetLaneMode {
        lane: usize,
        mode: LaneMode,
    },
    /// Attach or detach a live AU / VST3 Instrument plugin on a lane.
    SetLaneInstrument {
        lane: usize,
        plugin: Option<Arc<PluginHandle>>,
    },
    /// Enable/disable (unmute/mute with smooth ramp + MIDI All Notes Off) a lane's Instrument plugin.
    SetLaneInstrumentEnabled {
        lane: usize,
        enabled: bool,
    },
    /// Deliver a real-time MIDI event (NoteOn, NoteOff, CC) to an Instrument lane.
    SendLaneMidi {
        lane: usize,
        event: PluginMidiEvent,
    },
    SetMasterBpm(f64),
    SetMasterKey {
        camelot_bytes: [u8; 4],
        camelot_len: u8,
        allow_adjacent: bool,
    },
    SetQuantize(QuantizeMode),
    SetPlaying(bool),
    SetCueRouting {
        master_channels: [usize; 2],
        cue_channels: [usize; 2],
        cue_mix: f32,
        split_cue: bool,
        master_headroom_db: f32,
        master_limiter_enabled: bool,
    },
    /// Audition any library loop in the Headphone Cue bus (optionally beat-synced & key-matched,
    /// or at native original speed & pitch when `sync_to_master` is `false` for Prep Editor).
    StartCuePreview {
        stem_type: StemType,
        audio: LoadedSlotAudio,
        sync_to_master: bool,
        seq: u32,
    },
    /// Smoothly toggle active stems on the currently auditioning Cue Preview loop (6ms ramp).
    SetCuePreviewStemMask(u8),
    /// Live-update the Stop FX on the currently auditioning Cue Preview loop.
    SetCuePreviewStopFx {
        stop_fx: StopFxKind,
        stop_fx_beats: f32,
        stop_fx_decay: f32,
    },
    StopCuePreview,
    /// Musical stop for Cue Preview: if auditioning a loop with an outro, finish loop and play outro;
    /// calling again while exiting hard-stops immediately.
    StopCuePreviewWithOutro,
    /// Load a decoded full-track stereo buffer into the Prep Editor whole-track player
    /// (or Mini DAW arrangement preview player when `looping` is `true`).
    LoadTrackPreview {
        buffer: Arc<StereoBuffer>,
        start_sec: f64,
        autoplay: bool,
        looping: bool,
        seq: u32,
    },
    /// Load 3 separated stem buffers into the Prep Editor whole-track player with live stem checkboxes.
    LoadTrackPreviewStems {
        stems: [Option<Arc<StereoBuffer>>; 3],
        stem_mask: u8,
        start_sec: f64,
        autoplay: bool,
        seq: u32,
    },
    /// Smoothly toggle active stems on the Prep Editor whole-track preview player (6ms ramp).
    SetTrackPreviewStemMask(u8),
    /// Enable or disable seamless looping on the preview player (used by Sample Editor Mini DAW).
    SetTrackPreviewLoop(bool),
    SetTrackPreviewPlaying {
        playing: bool,
        seq: u32,
    },
    SeekTrackPreview {
        position_sec: f64,
        seq: u32,
    },
    StopTrackPreview {
        seq: u32,
    },
    AttachRecorderTap(RecorderTap),
    DetachRecorderTap,
}

/// Pure `Copy` telemetry frame emitted lock-free from the audio callback (~30 Hz, zero allocations!).
#[derive(Debug, Clone, Copy)]
pub struct AudioStateFrame {
    pub master_bpm: f64,
    pub playing: bool,
    pub beat_phase: f32,
    pub bar_phase: f32,
    pub beat_in_bar: u8,
    pub bar_count: u64,
    pub master_peak_l: f32,
    pub master_peak_r: f32,
    pub master_limiter_gr_db: f32,
    pub cue_peak_l: f32,
    pub cue_peak_r: f32,
    pub active_slots: [Option<usize>; NUM_LANES],
    pub queued_slots: [Option<usize>; NUM_LANES],
    pub exiting_slots: [Option<usize>; NUM_LANES],
    pub tailing_slots: [Option<usize>; NUM_LANES],
    pub lane_progress: [f32; NUM_LANES],
    pub lane_peak: [f32; NUM_LANES],
    pub cue_preview_active: bool,
    pub cue_preview_exiting: bool,
    pub cue_preview_position_sec: f64,
    pub cue_preview_seq: u32,
    pub track_preview_playing: bool,
    pub track_preview_position_sec: f64,
    pub track_preview_seq: u32,
}

impl Default for AudioStateFrame {
    fn default() -> Self {
        Self {
            master_bpm: 124.0,
            playing: true,
            beat_phase: 0.0,
            bar_phase: 0.0,
            beat_in_bar: 0,
            bar_count: 0,
            master_peak_l: 0.0,
            master_peak_r: 0.0,
            master_limiter_gr_db: 0.0,
            cue_peak_l: 0.0,
            cue_peak_r: 0.0,
            active_slots: [None; NUM_LANES],
            queued_slots: [None; NUM_LANES],
            exiting_slots: [None; NUM_LANES],
            tailing_slots: [None; NUM_LANES],
            lane_progress: [0.0; NUM_LANES],
            lane_peak: [0.0; NUM_LANES],
            cue_preview_active: false,
            cue_preview_exiting: false,
            cue_preview_position_sec: 0.0,
            cue_preview_seq: 0,
            track_preview_playing: false,
            track_preview_position_sec: 0.0,
            track_preview_seq: 0,
        }
    }
}

/// Real-time 4-lane render group (4 groups × 4 lanes = 16 lanes, enabling 4-core parallel rendering).
struct RtLaneGroup {
    voices: [StemVoice; 4],
    lane_bufs: [Vec<f32>; 4],
    lane_has_audio: [bool; 4],
    post_out: Vec<f32>,
    cue_out: Vec<f32>,
}

impl RtLaneGroup {
    fn new(sample_rate: u32) -> Self {
        Self {
            voices: [
                StemVoice::new(StemType::Drums, sample_rate),
                StemVoice::new(StemType::Instrumental, sample_rate),
                StemVoice::new(StemType::Vocals, sample_rate),
                StemVoice::new(StemType::Drums, sample_rate),
            ],
            lane_bufs: std::array::from_fn(|_| vec![0.0; MAX_CALLBACK_FRAMES * 2]),
            lane_has_audio: [false; 4],
            post_out: vec![0.0; MAX_CALLBACK_FRAMES * 2],
            cue_out: vec![0.0; MAX_CALLBACK_FRAMES * 2],
        }
    }
}

/// Real-time DSP kernel running inside the CoreAudio callback (also callable directly in unit tests!).
pub struct AudioKernel {
    sample_rate: u32,
    clock: MasterClock,
    master_camelot_bytes: [u8; 4],
    master_camelot_len: u8,
    allow_adjacent_key: bool,
    quantize: QuantizeMode,
    quantizer: QuantizerQueue,
    due_actions: Vec<(f64, f64, QuantizedAction)>,

    master_channels: [usize; 2],
    cue_channels: [usize; 2],
    cue_mix: f32,
    split_cue: bool,
    master_headroom_smoother: GainSmoother,
    master_limiter_enabled: bool,
    master_subsonic_hpf: SubsonicFilter,
    master_limiter: LookaheadLimiter,
    cue_limiter: LookaheadLimiter,

    groups: [RtLaneGroup; 4],
    cue_preview: StemVoice,
    cue_preview_sync_to_master: bool,
    cue_preview_seq: u32,
    cue_preview_buf: Vec<f32>,
    midi_preview_seq: MidiSlotSequencer,
    midi_preview_synth: BuiltInSynth,
    midi_preview_sampler: BuiltInSampler,
    midi_preview_builtin_preset: BuiltInPreset,
    midi_preview_plugin: Option<Arc<PluginHandle>>,
    midi_preview_sampler_buf: Option<Arc<StereoBuffer>>,
    midi_preview_sampler_config: SamplerConfig,
    midi_preview_active: bool,
    midi_preview_audition_tail: usize,
    midi_preview_events: Vec<PluginMidiEvent>,
    midi_preview_pending_events: Vec<PluginMidiEvent>,
    track_preview_buf: Option<Arc<StereoBuffer>>,
    track_preview_stems: [Option<Arc<StereoBuffer>>; 3],
    track_preview_stem_mask: u8,
    track_preview_stem_gains: [GainSmoother; 3],
    track_preview_pos_frames: f64,
    track_preview_playing: bool,
    track_preview_env: f32,
    track_preview_env_step: f32,
    track_preview_loop: bool,
    track_preview_seq: u32,
    master_buf: Vec<f32>,
    cue_buf: Vec<f32>,
    fx_units: [BeatFxUnit; 4],
    fx_plugins: [Option<Arc<PluginHandle>>; 4],
    fx_plugin_wet_smoothers: [GainSmoother; 4],
    fx_in_buf: Vec<f32>,
    fx_out_buf: Vec<f32>,

    lane_modes: [LaneMode; NUM_LANES],
    lane_instruments: [Option<Arc<PluginHandle>>; NUM_LANES],
    lane_instrument_enabled: [bool; NUM_LANES],
    lane_instrument_env: [GainSmoother; NUM_LANES],
    lane_midi_queues: [Vec<PluginMidiEvent>; NUM_LANES],
    plugin_in_l: Vec<f32>,
    plugin_in_r: Vec<f32>,
    plugin_out_l: Vec<f32>,
    plugin_out_r: Vec<f32>,
    plugin_zero: Vec<f32>,
    total_samples_rendered: i64,

    master_peak_l: PeakMeter,
    master_peak_r: PeakMeter,
    cue_peak_l: PeakMeter,
    cue_peak_r: PeakMeter,

    cmd_rx: Consumer<AudioCommand>,
    telemetry_tx: Producer<AudioStateFrame>,
    garbage_tx: Producer<DeferredDrop>,
    recorder_tap: Option<RecorderTap>,
    frames_since_telemetry: usize,
    rt_pool: Option<RtDeckPool>,
}

impl AudioKernel {
    pub fn new(
        sample_rate: u32,
        routing: &AudioRoutingConfig,
        cmd_rx: Consumer<AudioCommand>,
        telemetry_tx: Producer<AudioStateFrame>,
        garbage_tx: Producer<DeferredDrop>,
    ) -> Self {
        let sr = sample_rate.max(8000);
        let mut cam = [0u8; 4];
        cam[..2].copy_from_slice(b"8A");
        Self {
            sample_rate: sr,
            clock: MasterClock::new(124.0, sr as f64),
            master_camelot_bytes: cam,
            master_camelot_len: 2,
            allow_adjacent_key: true,
            quantize: QuantizeMode::Bar1,
            quantizer: QuantizerQueue::with_capacity(32),
            due_actions: Vec::with_capacity(32),
            master_channels: routing.master_channels,
            cue_channels: routing.cue_channels,
            cue_mix: routing.cue_mix,
            split_cue: routing.split_cue,
            master_headroom_smoother: GainSmoother::new(
                headroom_db_to_linear(routing.master_headroom_db),
                sr as f32,
                10.0,
            ),
            master_limiter_enabled: routing.master_limiter_enabled,
            master_subsonic_hpf: SubsonicFilter::new(sr as f32),
            master_limiter: LookaheadLimiter::new(sr as f32, -0.5),
            cue_limiter: LookaheadLimiter::new(sr as f32, -0.5),
            groups: std::array::from_fn(|_| RtLaneGroup::new(sr)),
            cue_preview: StemVoice::new_cue_preview(StemType::Instrumental, sr),
            cue_preview_sync_to_master: true,
            cue_preview_seq: 0,
            cue_preview_buf: vec![0.0; MAX_CALLBACK_FRAMES * 2],
            midi_preview_seq: MidiSlotSequencer::new(),
            midi_preview_synth: BuiltInSynth::new(sr),
            midi_preview_sampler: BuiltInSampler::new(sr),
            midi_preview_builtin_preset: BuiltInPreset::PolySynth,
            midi_preview_plugin: None,
            midi_preview_sampler_buf: None,
            midi_preview_sampler_config: SamplerConfig::default(),
            midi_preview_active: false,
            midi_preview_audition_tail: 0,
            midi_preview_events: Vec::with_capacity(128),
            midi_preview_pending_events: Vec::with_capacity(64),
            track_preview_buf: None,
            track_preview_stems: [None, None, None],
            track_preview_stem_mask: 0b111,
            track_preview_stem_gains: std::array::from_fn(|_| {
                GainSmoother::new(1.0, sr as f32, 6.0)
            }),
            track_preview_pos_frames: 0.0,
            track_preview_playing: false,
            track_preview_env: 0.0,
            track_preview_env_step: 1.0 / (0.006 * sr as f32).max(32.0),
            track_preview_loop: false,
            track_preview_seq: 0,
            master_buf: vec![0.0; MAX_CALLBACK_FRAMES * 2],
            cue_buf: vec![0.0; MAX_CALLBACK_FRAMES * 2],
            fx_units: std::array::from_fn(|i| BeatFxUnit::new(sr as f32, i)),
            fx_plugins: std::array::from_fn(|_| None),
            fx_plugin_wet_smoothers: std::array::from_fn(|_| GainSmoother::new(0.0, sr as f32, 6.0)),
            fx_in_buf: vec![0.0; MAX_CALLBACK_FRAMES * 2],
            fx_out_buf: vec![0.0; MAX_CALLBACK_FRAMES * 2],
            lane_modes: [LaneMode::Sample; NUM_LANES],
            lane_instruments: std::array::from_fn(|_| None),
            lane_instrument_enabled: [true; NUM_LANES],
            lane_instrument_env: std::array::from_fn(|_| GainSmoother::new(1.0, sr as f32, 6.0)),
            lane_midi_queues: std::array::from_fn(|_| Vec::with_capacity(64)),
            plugin_in_l: vec![0.0; MAX_CALLBACK_FRAMES],
            plugin_in_r: vec![0.0; MAX_CALLBACK_FRAMES],
            plugin_out_l: vec![0.0; MAX_CALLBACK_FRAMES],
            plugin_out_r: vec![0.0; MAX_CALLBACK_FRAMES],
            plugin_zero: vec![0.0; MAX_CALLBACK_FRAMES],
            total_samples_rendered: 0,
            master_peak_l: PeakMeter::new(sr as f32),
            master_peak_r: PeakMeter::new(sr as f32),
            cue_peak_l: PeakMeter::new(sr as f32),
            cue_peak_r: PeakMeter::new(sr as f32),
            cmd_rx,
            telemetry_tx,
            garbage_tx,
            recorder_tap: None,
            frames_since_telemetry: 0,
            rt_pool: None,
        }
    }

    #[inline]
    fn voice(&self, lane: usize) -> &StemVoice {
        &self.groups[lane / 4].voices[lane % 4]
    }

    #[inline]
    fn voice_mut(&mut self, lane: usize) -> &mut StemVoice {
        &mut self.groups[lane / 4].voices[lane % 4]
    }

    /// Enable (or reconfigure) the real-time multi-core parallel render pool, joining CoreAudio's
    /// Audio Workgroup (`os_workgroup_t`) for `device_name` on macOS Apple Silicon!
    pub fn enable_parallel_pool(
        &mut self,
        sample_rate: u32,
        buffer_frames: u32,
        device_name: Option<&str>,
    ) {
        if let Some(pool) = &self.rt_pool {
            pool.reconfigure(sample_rate, buffer_frames, device_name);
        } else {
            self.rt_pool = Some(RtDeckPool::new(sample_rate, buffer_frames, device_name));
        }
    }

    /// Reconfigure this live kernel for a newly opened CoreAudio stream while preserving ALL
    /// loaded slots, active playing loops, lane controls, previews, and recorder tap!
    pub fn reconfigure(&mut self, sample_rate: u32, routing: &AudioRoutingConfig) {
        self.drain_commands();

        self.master_channels = routing.master_channels;
        self.cue_channels = routing.cue_channels;
        self.cue_mix = routing.cue_mix.clamp(0.0, 1.0);
        self.split_cue = routing.split_cue;
        let target_headroom = headroom_db_to_linear(routing.master_headroom_db);
        self.master_headroom_smoother.set_target(target_headroom);
        if self.master_limiter_enabled != routing.master_limiter_enabled {
            self.master_limiter_enabled = routing.master_limiter_enabled;
            self.master_limiter.reset();
            self.cue_limiter.reset();
        }

        let sr = sample_rate.max(8000);
        if sr != self.sample_rate {
            self.sample_rate = sr;
            self.clock.set_sample_rate(sr as f64);
            for group in &mut self.groups {
                for voice in &mut group.voices {
                    voice.set_sample_rate(sr);
                }
            }
            self.cue_preview.set_sample_rate(sr);
            self.midi_preview_synth.set_sample_rate(sr);
            self.midi_preview_sampler.set_sample_rate(sr);
            self.track_preview_env_step = 1.0 / (0.006 * sr as f32).max(32.0);
            for si in 0..3 {
                let target = if (self.track_preview_stem_mask & (1 << si)) != 0 {
                    1.0
                } else {
                    0.0
                };
                self.track_preview_stem_gains[si] = GainSmoother::new(target, sr as f32, 6.0);
            }
            self.master_headroom_smoother = GainSmoother::new(target_headroom, sr as f32, 10.0);
            self.master_subsonic_hpf.set_sample_rate(sr as f32);
            self.master_limiter.set_sample_rate(sr as f32);
            self.cue_limiter.set_sample_rate(sr as f32);
            self.master_peak_l = PeakMeter::new(sr as f32);
            self.master_peak_r = PeakMeter::new(sr as f32);
            self.cue_peak_l = PeakMeter::new(sr as f32);
            self.cue_peak_r = PeakMeter::new(sr as f32);
            for unit in &mut self.fx_units {
                unit.set_sample_rate(sr as f32);
            }
            for u in 0..4 {
                let target = if self.fx_units[u].enabled {
                    self.fx_units[u].wet
                } else {
                    0.0
                };
                self.fx_plugin_wet_smoothers[u] = GainSmoother::new(target, sr as f32, 6.0);
            }
            for lane in 0..NUM_LANES {
                let target = if self.lane_instrument_enabled[lane] {
                    1.0
                } else {
                    0.0
                };
                self.lane_instrument_env[lane] = GainSmoother::new(target, sr as f32, 6.0);
            }
        }

        if self.track_preview_playing {
            self.track_preview_env = 0.0;
        }
    }

    #[inline]
    fn master_camelot(&self) -> ([u8; 4], u8) {
        (self.master_camelot_bytes, self.master_camelot_len)
    }

    fn defer_drop(&mut self, res: DroppedVoiceResources) {
        for b in res.buffers.into_iter().flatten() {
            let _ = self.garbage_tx.push(DeferredDrop::Buffer(b));
        }
        if let Some(g) = res.beatgrid {
            let _ = self.garbage_tx.push(DeferredDrop::BeatGrid(g));
        }
        if let Some(p) = res.midi_pattern {
            let _ = self.garbage_tx.push(DeferredDrop::MidiPattern(p));
        }
        if let Some(pl) = res.plugin {
            let _ = self.garbage_tx.push(DeferredDrop::Plugin(pl));
        }
    }

    fn defer_drop_buf(&mut self, buf: Option<Arc<StereoBuffer>>) {
        if let Some(b) = buf {
            let _ = self.garbage_tx.push(DeferredDrop::Buffer(b));
        }
    }

    fn track_preview_geometry(&self) -> Option<(f64, f64)> {
        if let Some(buf) = &self.track_preview_buf {
            return Some((
                buf.sample_rate.max(1) as f64,
                buf.num_frames().saturating_sub(1) as f64,
            ));
        }
        let mut sr = 0u32;
        let mut max_frames = 0usize;
        for b in self.track_preview_stems.iter().flatten() {
            if sr == 0 {
                sr = b.sample_rate;
            }
            max_frames = max_frames.max(b.num_frames());
        }
        if sr > 0 && max_frames > 0 {
            Some((sr as f64, max_frames.saturating_sub(1) as f64))
        } else {
            None
        }
    }

    fn any_lane_active(&self) -> bool {
        self.groups.iter().any(|g| {
            g.voices
                .iter()
                .any(|v| v.active_slot.is_some() && !v.is_stopping())
        })
    }

    fn launch_slot_now_rt(&mut self, lane: usize, slot: usize) {
        if lane >= NUM_LANES {
            return;
        }
        let had_active = self.any_lane_active();
        let had_clock_reference = had_active || self.quantizer.has_pending_beat_events();
        let has_intro = self.voice(lane).slot_has_intro(slot);
        let intro_master = if has_intro {
            self.voice(lane)
                .slot_intro_master_beats(slot, self.clock.bpm)
        } else {
            0.0
        };
        self.clock.playing = true;
        if !had_clock_reference {
            if intro_master > 1e-6 {
                // Start the Master Clock early by `intro_master` before a quantize/bar downbeat so
                // Beat 1 of the loop lands dead-on an entry boundary (`beat_in_bar == 0`, and
                // aligned with 4-Bar / Phrase quantize when active) for all subsequent launches!
                let align_grid = self.quantize.beats().max(4.0);
                let target_bar = (intro_master / align_grid).ceil().max(1.0) * align_grid;
                self.clock.beat_pos = (target_bar - intro_master).max(0.0);
            } else {
                // Align master clock downbeat to beat 0 so the first loop starts with zero delay
                // and all subsequent quantized loops lock cleanly to it.
                self.clock.beat_pos = 0.0;
            }
        }
        self.quantizer.clear_lane(lane);
        let (cam, len) = self.master_camelot();
        let cam_str = std::str::from_utf8(&cam[..len as usize]).unwrap_or("8A");
        let allow_adjacent = self.allow_adjacent_key;
        let master_beat = self.clock.beat_pos;
        let master_bpm = self.clock.bpm;
        let old = self
            .voice_mut(lane)
            .trigger_slot(slot, cam_str, true, allow_adjacent);
        if !has_intro {
            // Immediate launches without an explicit intro start on-beat rather than late by `pickup_ms`;
            // if other lanes are already playing, lock warped loops directly onto the current Master Clock bar phase!
            self.voice_mut(lane).clear_pickup_offset();
            if had_clock_reference {
                self.voice_mut(lane)
                    .align_start_to_master_beat(master_beat, master_bpm);
            }
        } else if had_clock_reference {
            // Immediate / Quantize-Off launch of a loop with an intro while other lanes are active:
            // align the intro so Beat 1 of the loop lands dead-on a Master Clock bar/beat entry point!
            self.voice_mut(lane)
                .align_intro_start_to_master_beat(master_beat, master_bpm);
        }
        self.defer_drop(old);
    }

    fn schedule_slot_at_beat_rt(&mut self, lane: usize, slot: usize, target_beat: f64) {
        if lane >= NUM_LANES {
            return;
        }
        let has_intro = self.voice(lane).slot_has_intro(slot);
        let lead_in_master_beats = self
            .voice(lane)
            .slot_lead_in_master_beats(slot, self.clock.bpm);
        let mut downbeat = target_beat;
        let grid = self.quantize.beats();
        // For an explicit musical intro, if we already passed the point where the intro needs to
        // begin in order to land Beat 1 on `target_beat`, advance to the next quantize boundary
        // so the full intro plays cleanly without being truncated!
        if has_intro && lead_in_master_beats > 1e-6 && grid > 0.0 {
            while downbeat - lead_in_master_beats < self.clock.beat_pos - 1e-6 {
                downbeat += grid;
            }
        }
        let fire_beat = (downbeat - lead_in_master_beats).max(self.clock.beat_pos);
        self.quantizer.schedule_with_pickup(
            fire_beat,
            downbeat,
            QuantizedAction::TriggerSlot { lane, slot },
        );
    }

    fn trigger_slot_rt(&mut self, lane: usize, slot: usize) {
        if lane >= NUM_LANES {
            return;
        }
        self.clock.playing = true;
        let is_unquantized_oneshot = self.voice(lane).slot_is_unquantized_oneshot(slot);
        let has_active_or_queued =
            self.any_lane_active() || self.quantizer.has_pending_beat_events();
        let immediate =
            is_unquantized_oneshot || self.quantize == QuantizeMode::Off || !has_active_or_queued;
        if immediate {
            self.launch_slot_now_rt(lane, slot);
        } else {
            let target = self.clock.next_quantized_beat(self.quantize);
            self.schedule_slot_at_beat_rt(lane, slot, target);
        }
    }

    fn trigger_scene_rt(&mut self, slots: [Option<usize>; NUM_LANES]) {
        let any_target = slots
            .iter()
            .enumerate()
            .any(|(lane, s)| s.map(|idx| self.voice(lane).has_slot(idx)).unwrap_or(false));
        if any_target {
            self.clock.playing = true;
        }
        let had_active = self.any_lane_active();
        let from_silence = !had_active && !self.quantizer.has_pending_beat_events();
        let immediate = self.quantize == QuantizeMode::Off || from_silence;
        let master_bpm = self.clock.bpm;

        // Compute longest explicit intro among slots being launched so Beat 1 of all lanes in the
        // scene lands together on the exact same downbeat!
        let mut max_intro_master = 0.0_f64;
        for (lane, slot_opt) in slots.iter().enumerate() {
            if let Some(slot) = *slot_opt {
                if slot < SLOTS_PER_LANE && self.voice(lane).slot_has_intro(slot) {
                    max_intro_master = max_intro_master
                        .max(self.voice(lane).slot_intro_master_beats(slot, master_bpm));
                }
            }
        }

        if immediate {
            let (cam, len) = self.master_camelot();
            let cam_str = std::str::from_utf8(&cam[..len as usize]).unwrap_or("8A");
            let allow_adjacent = self.allow_adjacent_key;

            if from_silence && max_intro_master > 1e-6 {
                // Start the longest-intro lane immediately and schedule shorter/no-intro lanes
                // so every lane's Beat 1 lands simultaneously on `target_bar`!
                let align_grid = self.quantize.beats().max(4.0);
                let target_bar = (max_intro_master / align_grid).ceil().max(1.0) * align_grid;
                let start_clock_beat = (target_bar - max_intro_master).max(0.0);
                self.clock.beat_pos = start_clock_beat;
                for lane in 0..NUM_LANES {
                    self.quantizer.clear_lane(lane);
                    match slots[lane] {
                        Some(slot) if slot < SLOTS_PER_LANE => {
                            let lead_in = self
                                .voice(lane)
                                .slot_lead_in_master_beats(slot, master_bpm);
                            let fire_beat = (target_bar - lead_in).max(start_clock_beat);
                            if (fire_beat - start_clock_beat).abs() < 1e-6 {
                                let old = self
                                    .voice_mut(lane)
                                    .trigger_slot(slot, cam_str, true, allow_adjacent);
                                let scale = self.voice(lane).slot_octave_scale(slot, master_bpm);
                                if lead_in > 1e-6 {
                                    self.voice_mut(lane)
                                        .set_initial_loop_beat(-(lead_in * scale), master_bpm);
                                } else {
                                    self.voice_mut(lane).clear_pickup_offset();
                                }
                                self.defer_drop(old);
                            } else {
                                self.quantizer.schedule_with_pickup(
                                    fire_beat,
                                    target_bar,
                                    QuantizedAction::TriggerSlot { lane, slot },
                                );
                            }
                        }
                        _ => {
                            self.voice_mut(lane).request_stop_at_bpm(master_bpm);
                        }
                    }
                }
                return;
            }

            if from_silence {
                self.clock.beat_pos = 0.0;
            }
            let master_beat = self.clock.beat_pos;
            for lane in 0..NUM_LANES {
                self.quantizer.clear_lane(lane);
                match slots[lane] {
                    Some(slot) if slot < SLOTS_PER_LANE => {
                        let has_intro = self.voice(lane).slot_has_intro(slot);
                        let old = self
                            .voice_mut(lane)
                            .trigger_slot(slot, cam_str, true, allow_adjacent);
                        if !has_intro {
                            self.voice_mut(lane).clear_pickup_offset();
                            if had_active {
                                self.voice_mut(lane)
                                    .align_start_to_master_beat(master_beat, master_bpm);
                            }
                        } else if had_active {
                            self.voice_mut(lane)
                                .align_intro_start_to_master_beat(master_beat, master_bpm);
                        }
                        self.defer_drop(old);
                    }
                    _ => {
                        self.voice_mut(lane).request_stop_at_bpm(master_bpm);
                    }
                }
            }
        } else {
            let mut target = self.clock.next_quantized_beat(self.quantize);
            let grid = self.quantize.beats();
            if max_intro_master > 1e-6 && grid > 0.0 {
                while target - max_intro_master < self.clock.beat_pos - 1e-6 {
                    target += grid;
                }
            }
            for lane in 0..NUM_LANES {
                match slots[lane] {
                    Some(slot) if slot < SLOTS_PER_LANE => {
                        let lead_in = self
                            .voice(lane)
                            .slot_lead_in_master_beats(slot, master_bpm);
                        let fire_beat = (target - lead_in).max(self.clock.beat_pos);
                        self.quantizer.schedule_with_pickup(
                            fire_beat,
                            target,
                            QuantizedAction::TriggerSlot { lane, slot },
                        );
                    }
                    _ => {
                        if self.voice(lane).active_slot.is_some()
                            || self.quantizer.queued_slot(lane).is_some()
                        {
                            self.quantizer
                                .schedule(target, QuantizedAction::StopLane { lane });
                        }
                    }
                }
            }
        }
    }

    fn drain_commands(&mut self) {
        while let Ok(cmd) = self.cmd_rx.pop() {
            match cmd {
                AudioCommand::LoadSlot { lane, slot, audio } => {
                    if lane >= NUM_LANES {
                        self.defer_drop(DroppedVoiceResources::from_audio(
                            audio.stem_buffers,
                            Some(audio.beatgrid),
                        ));
                        continue;
                    }
                    let old = self.voice_mut(lane).load_slot(slot, audio);
                    self.defer_drop(old);
                }
                AudioCommand::LoadMidiSlot { lane, slot, midi } => {
                    if lane >= NUM_LANES {
                        self.defer_drop(DroppedVoiceResources::from_midi(
                            Some(midi.pattern),
                            midi.plugin,
                            midi.sampler_buffer,
                        ));
                        continue;
                    }
                    let old = self.voice_mut(lane).load_midi_slot(slot, midi);
                    self.defer_drop(old);
                }
                AudioCommand::RefreshSlot { lane, slot, audio } => {
                    if lane >= NUM_LANES {
                        self.defer_drop(DroppedVoiceResources::from_audio(
                            audio.stem_buffers,
                            Some(audio.beatgrid),
                        ));
                        continue;
                    }
                    let (cam, len) = self.master_camelot();
                    let cam_str = std::str::from_utf8(&cam[..len as usize]).unwrap_or("8A");
                    let allow_adjacent = self.allow_adjacent_key;
                    let master_bpm = self.clock.bpm;
                    let (old_slot, old_warper) = self.voice_mut(lane).refresh_slot(
                        slot,
                        audio,
                        cam_str,
                        true,
                        allow_adjacent,
                        master_bpm,
                    );
                    self.defer_drop(old_slot);
                    self.defer_drop(old_warper);
                }
                AudioCommand::RefreshMidiSlot { lane, slot, midi } => {
                    if lane >= NUM_LANES {
                        self.defer_drop(DroppedVoiceResources::from_midi(
                            Some(midi.pattern),
                            midi.plugin,
                            midi.sampler_buffer,
                        ));
                        continue;
                    }
                    let (cam, len) = self.master_camelot();
                    let cam_str = std::str::from_utf8(&cam[..len as usize]).unwrap_or("8A");
                    let allow_adjacent = self.allow_adjacent_key;
                    let old = self.voice_mut(lane).refresh_midi_slot(
                        slot,
                        midi,
                        cam_str,
                        true,
                        allow_adjacent,
                    );
                    self.defer_drop(old);
                }
                AudioCommand::AuditionSlotMidi { lane, slot, event } => {
                    if lane < NUM_LANES {
                        self.voice_mut(lane).queue_slot_midi_audition(slot, event);
                    }
                }
                AudioCommand::StartMidiPreview {
                    pattern,
                    builtin_preset,
                    plugin,
                    sampler_buffer,
                    sampler_config,
                    transpose,
                    one_shot,
                    seq,
                } => {
                    self.cue_preview_seq = seq;
                    self.cue_preview.stop();
                    self.track_preview_playing = false;
                    self.midi_preview_builtin_preset = builtin_preset;
                    if let Some(old_p) = std::mem::replace(&mut self.midi_preview_plugin, plugin) {
                        let _ = self.garbage_tx.push(DeferredDrop::Plugin(old_p));
                    }
                    if let Some(old_b) =
                        std::mem::replace(&mut self.midi_preview_sampler_buf, sampler_buffer)
                    {
                        let _ = self.garbage_tx.push(DeferredDrop::Buffer(old_b));
                    }
                    self.midi_preview_sampler_config = sampler_config;
                    self.midi_preview_sampler.all_notes_off();
                    self.midi_preview_pending_events.clear();
                    if let Some(old_pat) = self.midi_preview_seq.start(
                        pattern,
                        one_shot,
                        transpose,
                        &mut self.midi_preview_pending_events,
                    ) {
                        let _ = self.garbage_tx.push(DeferredDrop::MidiPattern(old_pat));
                    }
                    self.midi_preview_active = true;
                }
                AudioCommand::UpdateMidiPreviewPattern {
                    pattern,
                    sampler_buffer,
                    sampler_config,
                    transpose,
                    one_shot,
                } => {
                    if self.midi_preview_active {
                        if let Some(old_b) =
                            std::mem::replace(&mut self.midi_preview_sampler_buf, sampler_buffer)
                        {
                            let _ = self.garbage_tx.push(DeferredDrop::Buffer(old_b));
                        }
                        self.midi_preview_sampler_config = sampler_config;
                        if let Some(old_pat) = self.midi_preview_seq.swap_pattern_preserving_phase(
                            pattern,
                            one_shot,
                            transpose,
                            &mut self.midi_preview_pending_events,
                        ) {
                            let _ = self.garbage_tx.push(DeferredDrop::MidiPattern(old_pat));
                        }
                    } else {
                        let _ = self.garbage_tx.push(DeferredDrop::MidiPattern(pattern));
                        if let Some(b) = sampler_buffer {
                            let _ = self.garbage_tx.push(DeferredDrop::Buffer(b));
                        }
                    }
                }
                AudioCommand::AuditionPreviewMidi {
                    builtin_preset,
                    plugin,
                    sampler_buffer,
                    sampler_config,
                    event,
                } => {
                    self.midi_preview_builtin_preset = builtin_preset;
                    if plugin.is_some() || !self.midi_preview_active {
                        if let Some(old_p) =
                            std::mem::replace(&mut self.midi_preview_plugin, plugin)
                        {
                            let _ = self.garbage_tx.push(DeferredDrop::Plugin(old_p));
                        }
                    }
                    if let Some(old_b) =
                        std::mem::replace(&mut self.midi_preview_sampler_buf, sampler_buffer)
                    {
                        let _ = self.garbage_tx.push(DeferredDrop::Buffer(old_b));
                    }
                    self.midi_preview_sampler_config = sampler_config;
                    if self.midi_preview_pending_events.len()
                        < self.midi_preview_pending_events.capacity()
                    {
                        self.midi_preview_pending_events.push(event);
                    }
                    self.midi_preview_audition_tail = (self.sample_rate as usize) * 4;
                }
                AudioCommand::StopMidiPreview => {
                    if let Some(old_pat) =
                        self.midi_preview_seq.stop(&mut self.midi_preview_pending_events)
                    {
                        let _ = self.garbage_tx.push(DeferredDrop::MidiPattern(old_pat));
                    }
                    self.midi_preview_synth.all_notes_off();
                    self.midi_preview_sampler.all_notes_off();
                    self.midi_preview_active = false;
                }
                AudioCommand::ClearSlot { lane, slot } => {
                    if lane >= NUM_LANES {
                        continue;
                    }
                    if self.quantizer.queued_slot(lane) == Some(slot) {
                        self.quantizer.clear_lane(lane);
                    }
                    let old = self.voice_mut(lane).clear_slot(slot);
                    self.defer_drop(old);
                }
                AudioCommand::MoveOrSwapSlot {
                    src_lane,
                    src_slot,
                    dst_lane,
                    dst_slot,
                } => {
                    if src_lane >= NUM_LANES
                        || dst_lane >= NUM_LANES
                        || src_slot >= SLOTS_PER_LANE
                        || dst_slot >= SLOTS_PER_LANE
                    {
                        continue;
                    }
                    if src_lane == dst_lane && src_slot == dst_slot {
                        continue;
                    }

                    if src_lane == dst_lane {
                        self.voice_mut(src_lane)
                            .swap_slots_within(src_slot, dst_slot);
                        self.quantizer
                            .swap_queued_slots(src_lane, src_slot, dst_slot);
                    } else {
                        if self.quantizer.queued_slot(src_lane) == Some(src_slot) {
                            self.quantizer.clear_lane(src_lane);
                        }
                        if self.quantizer.queued_slot(dst_lane) == Some(dst_slot) {
                            self.quantizer.clear_lane(dst_lane);
                        }
                        let src_audio = self.voice_mut(src_lane).take_slot_for_move(src_slot);
                        let dst_audio = self.voice_mut(dst_lane).take_slot_for_move(dst_slot);
                        let old_dst = self
                            .voice_mut(dst_lane)
                            .put_slot_from_move(dst_slot, src_audio);
                        let old_src = self
                            .voice_mut(src_lane)
                            .put_slot_from_move(src_slot, dst_audio);
                        self.defer_drop(old_dst);
                        self.defer_drop(old_src);
                    }
                }
                AudioCommand::TriggerSlot { lane, slot } => {
                    self.trigger_slot_rt(lane, slot);
                }
                AudioCommand::ToggleSlot {
                    lane,
                    slot,
                    immediate,
                } => {
                    if lane >= NUM_LANES {
                        continue;
                    }
                    let is_oneshot = self.voice(lane).slot_is_oneshot(slot);
                    if is_oneshot {
                        // One-shots retrigger from the start on plain press and stop directly on Shift-press.
                        if immediate {
                            if self.quantizer.queued_slot(lane) == Some(slot) {
                                self.quantizer.clear_lane(lane);
                            }
                            if self.voice(lane).active_slot == Some(slot)
                                || self.voice(lane).tailing_slot() == Some(slot)
                            {
                                self.quantizer.clear_lane(lane);
                                let bpm = self.clock.bpm;
                                self.voice_mut(lane).stop_at_bpm(bpm);
                            }
                        } else if self.voice(lane).slot_is_unquantized_oneshot(slot) {
                            self.launch_slot_now_rt(lane, slot);
                        } else {
                            self.trigger_slot_rt(lane, slot);
                        }
                    } else if immediate {
                        // Shift+Click on a playing loop ends it directly; on any other loop it launches immediately.
                        if self.voice(lane).active_slot == Some(slot) {
                            self.quantizer.clear_lane(lane);
                            let bpm = self.clock.bpm;
                            self.voice_mut(lane).stop_at_bpm(bpm);
                        } else {
                            self.launch_slot_now_rt(lane, slot);
                        }
                    } else if self.quantizer.queued_slot(lane) == Some(slot) {
                        self.quantizer.clear_lane(lane);
                    } else if self.voice(lane).active_slot == Some(slot)
                        && !self.voice(lane).is_stopping()
                    {
                        self.quantizer.clear_lane(lane);
                        if self.voice(lane).is_exiting_outro() {
                            // Plain-clicking again while still inside the loop body cancels the pending stop;
                            // if already inside the outro, keep finishing (only Shift+Click cuts directly).
                            self.voice_mut(lane).cancel_finish_at_end();
                        } else {
                            self.voice_mut(lane).arm_finish_at_end();
                        }
                    } else if self.voice(lane).active_slot.is_some()
                        && !self.voice(lane).is_stopping()
                    {
                        if self.voice(lane).can_handoff_on_loop_end(
                            self.clock.beat_pos,
                            self.clock.bpm,
                            self.quantize,
                        ) {
                            self.voice_mut(lane).cancel_finish_at_end();
                            let lead_in = self
                                .voice(lane)
                                .slot_lead_in_master_beats(slot, self.clock.bpm);
                            if self.voice(lane).slot_has_intro(slot) && lead_in > 1e-6 {
                                if let (Some(rem), Some(loop_len)) = (
                                    self.voice(lane).master_beats_until_loop_end(self.clock.bpm),
                                    self.voice(lane).active_loop_master_beats(self.clock.bpm),
                                ) {
                                    let mut target = self.clock.beat_pos + rem;
                                    while target - lead_in < self.clock.beat_pos - 1e-6
                                        && loop_len > 0.05
                                    {
                                        target += loop_len;
                                    }
                                    let fire = (target - lead_in).max(self.clock.beat_pos);
                                    self.quantizer.schedule_with_pickup(
                                        fire,
                                        target,
                                        QuantizedAction::TriggerSlot { lane, slot },
                                    );
                                } else {
                                    self.trigger_slot_rt(lane, slot);
                                }
                            } else {
                                self.quantizer
                                    .schedule_on_loop_end(QuantizedAction::TriggerSlot {
                                        lane,
                                        slot,
                                    });
                            }
                        } else {
                            self.trigger_slot_rt(lane, slot);
                        }
                    } else {
                        self.trigger_slot_rt(lane, slot);
                    }
                }
                AudioCommand::TriggerScene { slots } => {
                    self.trigger_scene_rt(slots);
                }
                AudioCommand::StopLane { lane, immediate } => {
                    if lane < NUM_LANES {
                        self.quantizer.clear_lane(lane);
                        let bpm = self.clock.bpm;
                        if immediate {
                            self.voice_mut(lane).stop_at_bpm(bpm);
                        } else if self.voice(lane).active_slot.is_some()
                            && !self.voice(lane).is_stopping()
                        {
                            self.voice_mut(lane).arm_finish_at_end();
                        } else {
                            self.voice_mut(lane).stop_at_bpm(bpm);
                        }
                    }
                }
                AudioCommand::StopAll => {
                    let bpm = self.clock.bpm;
                    let any_active = self.any_lane_active();
                    for lane in 0..NUM_LANES {
                        self.quantizer.clear_lane(lane);
                        if any_active {
                            self.voice_mut(lane).stop_at_bpm(bpm);
                        } else {
                            // 2nd StopAll press when all lanes are already stopped = instant panic tail kill!
                            self.voice_mut(lane).hard_stop();
                        }
                    }
                    if any_active {
                        self.cue_preview.stop_at_bpm(bpm);
                    } else {
                        self.cue_preview.hard_stop();
                    }
                    self.track_preview_playing = false;
                    if self.midi_preview_active {
                        if let Some(old_pat) = self
                            .midi_preview_seq
                            .stop(&mut self.midi_preview_pending_events)
                        {
                            let _ = self.garbage_tx.push(DeferredDrop::MidiPattern(old_pat));
                        }
                        self.midi_preview_synth.all_notes_off();
                        self.midi_preview_sampler.all_notes_off();
                        self.midi_preview_active = false;
                    }
                }
                AudioCommand::SetLaneVolume { lane, volume } => {
                    if lane < NUM_LANES {
                        self.voice_mut(lane).set_volume(volume);
                    }
                }
                AudioCommand::SetLaneFilter { lane, filter } => {
                    if lane < NUM_LANES {
                        self.voice_mut(lane).set_filter(filter);
                    }
                }
                AudioCommand::SetLaneColorFx { lane, kind } => {
                    if lane < NUM_LANES {
                        if let Some(old_sk) = self.voice_mut(lane).set_color_fx(kind) {
                            let _ = self.garbage_tx.push(DeferredDrop::Superknob(old_sk));
                        }
                    }
                }
                AudioCommand::SetLaneSuperknob { lane, processor } => {
                    if lane < NUM_LANES {
                        if let Some(old_sk) = self.voice_mut(lane).set_superknob(processor) {
                            let _ = self.garbage_tx.push(DeferredDrop::Superknob(old_sk));
                        }
                    } else {
                        let _ = self.garbage_tx.push(DeferredDrop::Superknob(processor));
                    }
                }
                AudioCommand::UpdateSuperknobConfig {
                    preset_id_hash,
                    compiled,
                } => {
                    for l in 0..NUM_LANES {
                        if let Some(old_cfg) = self
                            .voice_mut(l)
                            .update_superknob_config(preset_id_hash, &compiled)
                        {
                            let _ = self.garbage_tx.push(DeferredDrop::SuperknobConfig(old_cfg));
                        }
                    }
                    let _ = self.garbage_tx.push(DeferredDrop::SuperknobConfig(compiled));
                }
                AudioCommand::SetLaneMute { lane, muted } => {
                    if lane < NUM_LANES {
                        self.voice_mut(lane).set_muted(muted);
                    }
                }
                AudioCommand::SetLaneCue { lane, cue } => {
                    if lane < NUM_LANES {
                        self.voice_mut(lane).cue = cue;
                    }
                }
                AudioCommand::SetSlotWarpMode { lane, slot, mode } => {
                    if lane < NUM_LANES {
                        self.voice_mut(lane).set_slot_warp_mode(slot, mode);
                    }
                }
                AudioCommand::SetSlotSemitoneOverride {
                    lane,
                    slot,
                    semitones,
                } => {
                    if lane < NUM_LANES {
                        let (cam, len) = self.master_camelot();
                        let cam_str = std::str::from_utf8(&cam[..len as usize]).unwrap_or("8A");
                        let allow_adjacent = self.allow_adjacent_key;
                        self.voice_mut(lane).set_slot_semitone_override(
                            slot,
                            semitones,
                            cam_str,
                            true,
                            allow_adjacent,
                        );
                    }
                }
                AudioCommand::SetSlotKeySync {
                    lane,
                    slot,
                    key_sync,
                } => {
                    if lane < NUM_LANES {
                        let (cam, len) = self.master_camelot();
                        let cam_str = std::str::from_utf8(&cam[..len as usize]).unwrap_or("8A");
                        let allow_adjacent = self.allow_adjacent_key;
                        self.voice_mut(lane).set_slot_key_sync(
                            slot,
                            key_sync,
                            cam_str,
                            true,
                            allow_adjacent,
                        );
                    }
                }
                AudioCommand::SetSlotPlayMode {
                    lane,
                    slot,
                    play_mode,
                } => {
                    if lane < NUM_LANES {
                        self.voice_mut(lane).set_slot_play_mode(slot, play_mode);
                    }
                }
                AudioCommand::SetSlotQuantizeOneshot {
                    lane,
                    slot,
                    quantize_oneshot,
                } => {
                    if lane < NUM_LANES {
                        self.voice_mut(lane)
                            .set_slot_quantize_oneshot(slot, quantize_oneshot);
                    }
                }
                AudioCommand::SetSlotWarpEnabled {
                    lane,
                    slot,
                    warp_enabled,
                } => {
                    if lane < NUM_LANES {
                        let master_beat = self.clock.beat_pos;
                        let master_bpm = self.clock.bpm;
                        let should_phase_sync = warp_enabled && self.clock.playing;
                        self.voice_mut(lane)
                            .set_slot_warp_enabled(slot, warp_enabled);
                        if should_phase_sync && self.voice(lane).active_slot == Some(slot) {
                            self.voice_mut(lane)
                                .sync_phase_to_master_beat(master_beat, master_bpm);
                        }
                    }
                }
                AudioCommand::SetSlotStopFx {
                    lane,
                    slot,
                    stop_fx,
                    stop_fx_beats,
                    stop_fx_decay,
                } => {
                    if lane < NUM_LANES {
                        self.voice_mut(lane)
                            .set_slot_stop_fx(slot, stop_fx, stop_fx_beats, stop_fx_decay);
                    }
                }
                AudioCommand::SetSlotActiveStems {
                    lane,
                    slot,
                    active_stem_mask,
                    stem_buffers,
                } => {
                    if lane < NUM_LANES {
                        let (cam, len) = self.master_camelot();
                        let cam_str = std::str::from_utf8(&cam[..len as usize]).unwrap_or("8A");
                        let allow_adjacent = self.allow_adjacent_key;
                        let (old_res, unused_bufs) = self.voice_mut(lane).set_slot_active_stems(
                            slot,
                            active_stem_mask,
                            stem_buffers,
                            cam_str,
                            true,
                            allow_adjacent,
                        );
                        self.defer_drop(old_res);
                        for b in unused_bufs {
                            self.defer_drop_buf(b);
                        }
                    } else {
                        for b in stem_buffers {
                            self.defer_drop_buf(b);
                        }
                    }
                }
                AudioCommand::SetFxUnitEnabled { unit, enabled } => {
                    if let Some(u) = self.fx_units.get_mut(unit) {
                        u.set_enabled(enabled);
                        let target = if enabled { u.wet } else { 0.0 };
                        self.fx_plugin_wet_smoothers[unit].set_target(target);
                    }
                }
                AudioCommand::SetFxUnitKind { unit, kind } => {
                    if let Some(u) = self.fx_units.get_mut(unit) {
                        u.set_kind(kind);
                    }
                }
                AudioCommand::SetFxUnitWet { unit, wet } => {
                    if let Some(u) = self.fx_units.get_mut(unit) {
                        u.set_wet(wet);
                        let target = if u.enabled { u.wet } else { 0.0 };
                        self.fx_plugin_wet_smoothers[unit].set_target(target);
                    }
                }
                AudioCommand::SetFxUnitParam { unit, param } => {
                    if let Some(u) = self.fx_units.get_mut(unit) {
                        u.set_param(param);
                    }
                }
                AudioCommand::SetFxUnitBeatDiv { unit, beat_div } => {
                    if let Some(u) = self.fx_units.get_mut(unit) {
                        u.set_beat_div(beat_div);
                    }
                }
                AudioCommand::SetFxUnitRouting {
                    unit,
                    lane_mask,
                    master,
                } => {
                    if let Some(u) = self.fx_units.get_mut(unit) {
                        u.set_routing(lane_mask, master);
                    }
                }
                AudioCommand::SetFxPlugin { unit, plugin } => {
                    if unit < 4 {
                        let old = std::mem::replace(&mut self.fx_plugins[unit], plugin);
                        if let Some(old_p) = old {
                            let _ = self.garbage_tx.push(DeferredDrop::Plugin(old_p));
                        }
                        let target = if self.fx_plugins[unit].is_some() && self.fx_units[unit].enabled {
                            self.fx_units[unit].wet
                        } else {
                            0.0
                        };
                        self.fx_plugin_wet_smoothers[unit].set_target(target);
                    } else if let Some(p) = plugin {
                        let _ = self.garbage_tx.push(DeferredDrop::Plugin(p));
                    }
                }
                AudioCommand::SetLaneMode { lane, mode } => {
                    if lane < NUM_LANES {
                        self.lane_modes[lane] = mode;
                        if mode == LaneMode::Instrument {
                            // Stop any active sample pad on this lane when switching into Instrument mode
                            self.voice_mut(lane).stop();
                            self.quantizer.clear_lane(lane);
                        } else {
                            // Send All Notes Off when switching back to Sample mode
                            if self.lane_midi_queues[lane].len() < self.lane_midi_queues[lane].capacity() {
                                self.lane_midi_queues[lane].push(PluginMidiEvent::all_notes_off(0));
                            }
                        }
                    }
                }
                AudioCommand::SetLaneInstrument { lane, plugin } => {
                    if lane < NUM_LANES {
                        let old = std::mem::replace(&mut self.lane_instruments[lane], plugin);
                        if let Some(old_p) = old {
                            let _ = self.garbage_tx.push(DeferredDrop::Plugin(old_p));
                        }
                        self.lane_midi_queues[lane].clear();
                    } else if let Some(p) = plugin {
                        let _ = self.garbage_tx.push(DeferredDrop::Plugin(p));
                    }
                }
                AudioCommand::SetLaneInstrumentEnabled { lane, enabled } => {
                    if lane < NUM_LANES {
                        self.lane_instrument_enabled[lane] = enabled;
                        self.lane_instrument_env[lane].set_target(if enabled { 1.0 } else { 0.0 });
                        if !enabled
                            && self.lane_midi_queues[lane].len()
                                < self.lane_midi_queues[lane].capacity()
                        {
                            self.lane_midi_queues[lane].push(PluginMidiEvent::all_notes_off(0));
                        }
                    }
                }
                AudioCommand::SendLaneMidi { lane, event } => {
                    if lane < NUM_LANES
                        && self.lane_midi_queues[lane].len() < self.lane_midi_queues[lane].capacity()
                    {
                        self.lane_midi_queues[lane].push(event);
                    }
                }
                AudioCommand::SetMasterBpm(bpm) => {
                    self.clock.set_bpm(bpm.clamp(40.0, 240.0));
                }
                AudioCommand::SetMasterKey {
                    camelot_bytes,
                    camelot_len,
                    allow_adjacent,
                } => {
                    self.master_camelot_bytes = camelot_bytes;
                    self.master_camelot_len = camelot_len;
                    self.allow_adjacent_key = allow_adjacent;
                    self.refresh_all_key_sync();
                }
                AudioCommand::SetQuantize(q) => self.quantize = q,
                AudioCommand::SetPlaying(p) => {
                    self.clock.playing = p;
                }
                AudioCommand::SetCueRouting {
                    master_channels,
                    cue_channels,
                    cue_mix,
                    split_cue,
                    master_headroom_db,
                    master_limiter_enabled,
                } => {
                    self.master_channels = master_channels;
                    self.cue_channels = cue_channels;
                    self.cue_mix = cue_mix.clamp(0.0, 1.0);
                    self.split_cue = split_cue;
                    self.master_headroom_smoother
                        .set_target(headroom_db_to_linear(master_headroom_db));
                    if self.master_limiter_enabled != master_limiter_enabled {
                        self.master_limiter_enabled = master_limiter_enabled;
                        self.master_limiter.reset();
                        self.cue_limiter.reset();
                    }
                }
                AudioCommand::StartCuePreview {
                    stem_type,
                    audio,
                    sync_to_master,
                    seq,
                } => {
                    self.cue_preview_seq = seq;
                    self.track_preview_playing = false;
                    self.cue_preview_sync_to_master = sync_to_master;
                    self.cue_preview.stem_type = stem_type;
                    self.cue_preview
                        .set_volume_immediate(if sync_to_master { 0.9 } else { 1.0 });
                    let old1 = self.cue_preview.load_slot(0, audio);
                    self.defer_drop(old1);
                    let (cam, len) = self.master_camelot();
                    let cam_str = std::str::from_utf8(&cam[..len as usize]).unwrap_or("8A");
                    let old2 = self.cue_preview.trigger_slot_with_mode(
                        0,
                        cam_str,
                        sync_to_master,
                        true,
                        !sync_to_master,
                    );
                    if sync_to_master && self.any_lane_active() {
                        if self.cue_preview.slot_has_intro(0) {
                            self.cue_preview.align_intro_start_to_master_beat(
                                self.clock.beat_pos,
                                self.clock.bpm,
                            );
                        } else {
                            self.cue_preview.clear_pickup_offset();
                            self.cue_preview
                                .align_start_to_master_beat(self.clock.beat_pos, self.clock.bpm);
                        }
                    }
                    self.defer_drop(old2);
                }
                AudioCommand::SetCuePreviewStemMask(mask) => {
                    self.cue_preview.set_live_stem_mask(mask);
                }
                AudioCommand::SetCuePreviewStopFx {
                    stop_fx,
                    stop_fx_beats,
                    stop_fx_decay,
                } => {
                    self.cue_preview
                        .set_slot_stop_fx(0, stop_fx, stop_fx_beats, stop_fx_decay);
                }
                AudioCommand::StopCuePreview => {
                    let bpm = self.clock.bpm;
                    self.cue_preview.stop_at_bpm(bpm);
                }
                AudioCommand::StopCuePreviewWithOutro => {
                    let bpm = self.clock.bpm;
                    self.cue_preview.request_stop_at_bpm(bpm);
                }
                AudioCommand::LoadTrackPreview {
                    buffer,
                    start_sec,
                    autoplay,
                    looping,
                    seq,
                } => {
                    self.track_preview_seq = seq;
                    let src_sr = buffer.sample_rate.max(1) as f64;
                    let max_frame = buffer.num_frames().saturating_sub(1) as f64;
                    let old = self.track_preview_buf.replace(buffer);
                    self.defer_drop_buf(old);
                    for slot in &mut self.track_preview_stems {
                        let old_s = slot.take();
                        if let Some(b) = old_s {
                            let _ = self.garbage_tx.push(DeferredDrop::Buffer(b));
                        }
                    }
                    self.track_preview_pos_frames =
                        (start_sec.max(0.0) * src_sr).clamp(0.0, max_frame);
                    self.track_preview_env = 0.0;
                    self.track_preview_loop = looping;
                    self.track_preview_playing = autoplay;
                    if autoplay {
                        self.cue_preview.stop();
                    }
                }
                AudioCommand::LoadTrackPreviewStems {
                    stems,
                    stem_mask,
                    start_sec,
                    autoplay,
                    seq,
                } => {
                    self.track_preview_seq = seq;
                    let old_single = self.track_preview_buf.take();
                    self.defer_drop_buf(old_single);
                    let old_stems = std::mem::replace(&mut self.track_preview_stems, stems);
                    for b in old_stems.into_iter().flatten() {
                        let _ = self.garbage_tx.push(DeferredDrop::Buffer(b));
                    }
                    let mask = if (stem_mask & 0b111) == 0 {
                        0b111
                    } else {
                        stem_mask & 0b111
                    };
                    self.track_preview_stem_mask = mask;
                    for si in 0..3 {
                        let g = if (mask & (1 << si)) != 0 { 1.0 } else { 0.0 };
                        self.track_preview_stem_gains[si].set_immediate(g);
                    }
                    if let Some((src_sr, max_frame)) = self.track_preview_geometry() {
                        self.track_preview_pos_frames =
                            (start_sec.max(0.0) * src_sr).clamp(0.0, max_frame);
                        self.track_preview_env = 0.0;
                        self.track_preview_loop = false;
                        self.track_preview_playing = autoplay;
                        if autoplay {
                            self.cue_preview.stop();
                        }
                    } else {
                        self.track_preview_pos_frames = 0.0;
                        self.track_preview_playing = false;
                    }
                }
                AudioCommand::SetTrackPreviewStemMask(mask) => {
                    let valid = mask & 0b111;
                    if valid != 0 {
                        self.track_preview_stem_mask = valid;
                        for si in 0..3 {
                            let target = if (valid & (1 << si)) != 0 { 1.0 } else { 0.0 };
                            self.track_preview_stem_gains[si].set_target(target);
                        }
                    }
                }
                AudioCommand::SetTrackPreviewLoop(looping) => {
                    self.track_preview_loop = looping;
                }
                AudioCommand::SetTrackPreviewPlaying { playing, seq } => {
                    self.track_preview_seq = seq;
                    if playing {
                        if let Some((src_sr, max_frame)) = self.track_preview_geometry() {
                            if self.track_preview_pos_frames >= (max_frame - src_sr * 0.05).max(0.0)
                            {
                                self.track_preview_pos_frames = 0.0;
                            }
                            self.track_preview_playing = true;
                            self.cue_preview.stop();
                        } else {
                            self.track_preview_playing = false;
                        }
                    } else {
                        self.track_preview_playing = false;
                    }
                }
                AudioCommand::SeekTrackPreview { position_sec, seq } => {
                    self.track_preview_seq = seq;
                    if let Some((src_sr, max_frame)) = self.track_preview_geometry() {
                        self.track_preview_pos_frames =
                            (position_sec.max(0.0) * src_sr).clamp(0.0, max_frame);
                        self.track_preview_env = 0.0;
                    }
                }
                AudioCommand::StopTrackPreview { seq } => {
                    self.track_preview_seq = seq;
                    self.track_preview_playing = false;
                    self.track_preview_pos_frames = 0.0;
                }
                AudioCommand::AttachRecorderTap(tap) => {
                    self.recorder_tap = Some(tap);
                }
                AudioCommand::DetachRecorderTap => {
                    self.recorder_tap = None;
                }
            }
        }
    }

    fn refresh_all_key_sync(&mut self) {
        let (cam, len) = self.master_camelot();
        let cam_str = std::str::from_utf8(&cam[..len as usize]).unwrap_or("8A");
        let allow_adjacent = self.allow_adjacent_key;
        for group in &mut self.groups {
            for voice in &mut group.voices {
                voice.refresh_key_sync(cam_str, true, allow_adjacent);
            }
        }
        if self.cue_preview_sync_to_master {
            self.cue_preview.refresh_key_sync(cam_str, true, true);
        }
    }

    /// Process one multi-channel CoreAudio output buffer (`output_channels >= 2`).
    pub fn process_output(&mut self, output: &mut [f32], output_channels: usize) {
        self.drain_commands();

        if output_channels == 0 || output.is_empty() {
            return;
        }
        let total_frames = output.len() / output_channels;
        let mut frame_offset = 0;

        while frame_offset < total_frames {
            let chunk = (total_frames - frame_offset).min(MAX_CALLBACK_FRAMES);
            self.process_chunk(
                &mut output
                    [frame_offset * output_channels..(frame_offset + chunk) * output_channels],
                chunk,
                output_channels,
            );
            frame_offset += chunk;
        }
    }

    fn process_chunk(&mut self, out: &mut [f32], frames: usize, out_ch: usize) {
        // 1. Advance Master Clock and execute due quantized triggers
        let (prev_master_beat, master_beat) = self.clock.advance(frames);
        let beat_span = (master_beat - prev_master_beat).max(0.0);
        let master_bpm = self.clock.bpm;
        let (cam, cam_len) = self.master_camelot();
        let allow_adjacent = self.allow_adjacent_key;

        self.quantizer
            .drain_due_with_downbeats(master_beat, &mut self.due_actions);
        if !self.due_actions.is_empty() {
            let cam_str = std::str::from_utf8(&cam[..cam_len as usize]).unwrap_or("8A");
            for i in 0..self.due_actions.len() {
                let (fire_beat, downbeat_beat, action) = self.due_actions[i];
                match action {
                    QuantizedAction::TriggerSlot { lane, slot } => {
                        if lane >= NUM_LANES {
                            continue;
                        }
                        let old = self
                            .voice_mut(lane)
                            .trigger_slot(slot, cam_str, true, allow_adjacent);
                        let effective_fire = fire_beat.max(prev_master_beat);
                        let lead_in_master = (downbeat_beat - effective_fire).max(0.0);
                        if lead_in_master > 1e-6 {
                            let scale = self.voice(lane).slot_octave_scale(slot, master_bpm);
                            self.voice_mut(lane)
                                .set_initial_loop_beat(-(lead_in_master * scale), master_bpm);
                        } else {
                            self.voice_mut(lane).clear_pickup_offset();
                        }
                        if beat_span > 1e-9 && fire_beat > prev_master_beat {
                            let frac = ((fire_beat - prev_master_beat) / beat_span).clamp(0.0, 1.0);
                            let delay = ((frac * frames as f64).round() as usize).min(frames);
                            self.voice_mut(lane).set_start_delay_frames(delay);
                        }
                        for b in old.buffers.into_iter().flatten() {
                            let _ = self.garbage_tx.push(DeferredDrop::Buffer(b));
                        }
                        if let Some(g) = old.beatgrid {
                            let _ = self.garbage_tx.push(DeferredDrop::BeatGrid(g));
                        }
                        if let Some(p) = old.midi_pattern {
                            let _ = self.garbage_tx.push(DeferredDrop::MidiPattern(p));
                        }
                        if let Some(pl) = old.plugin {
                            let _ = self.garbage_tx.push(DeferredDrop::Plugin(pl));
                        }
                    }
                    QuantizedAction::StopLane { lane } => {
                        if lane < NUM_LANES {
                            self.voice_mut(lane).request_stop_at_bpm(master_bpm);
                        }
                    }
                }
            }
        }

        // End-of-loop handoffs: start queued next sample directly when the playing sample finishes!
        for lane in 0..NUM_LANES {
            if let Some(queued_slot) = self.quantizer.queued_on_loop_end(lane) {
                let voice = self.voice(lane);
                if voice.active_slot.is_none() || voice.is_stopping() {
                    self.quantizer.take_on_loop_end(lane);
                    if self.any_lane_active() && self.quantize != QuantizeMode::Off {
                        let target = self.clock.next_quantized_beat(self.quantize);
                        self.schedule_slot_at_beat_rt(lane, queued_slot, target);
                    } else {
                        self.launch_slot_now_rt(lane, queued_slot);
                    }
                } else if let Some(split_frame) = voice
                    .frames_until_loop_end(master_bpm)
                    .filter(|&rem| rem <= frames)
                {
                    self.quantizer.take_on_loop_end(lane);
                    if split_frame == 0 {
                        let cam_str = std::str::from_utf8(&cam[..cam_len as usize]).unwrap_or("8A");
                        let old = self
                            .voice_mut(lane)
                            .trigger_slot(queued_slot, cam_str, true, allow_adjacent);
                        self.voice_mut(lane).clear_pickup_offset();
                        self.defer_drop(old);
                    } else {
                        self.voice_mut(lane).schedule_split_handoff(
                            split_frame,
                            queued_slot,
                            cam,
                            cam_len,
                            allow_adjacent,
                        );
                    }
                }
            }
        }

        // 2. Clear Master & Headphone Cue accumulation buses
        self.master_buf[..frames * 2].fill(0.0);
        self.cue_buf[..frames * 2].fill(0.0);

        // Pre-check whether any Beat FX unit (or hosted AU/VST3 FX plugin) needs individual per-lane taps
        let mut group_needs_lane_taps = [false; 4];
        for (u, unit) in self.fx_units.iter().enumerate() {
            let needs_tap = if self.fx_plugins[u].is_some() {
                unit.enabled || self.fx_plugin_wet_smoothers[u].current() > 1e-5
            } else {
                unit.is_active_or_tail()
                    || matches!(unit.kind, BeatFxKind::BeatRepeat | BeatFxKind::TapeStop)
            };
            if !unit.master && needs_tap && unit.lane_mask != 0 {
                for gi in 0..4 {
                    let group_bits = (unit.lane_mask >> (gi * 4)) & 0xF;
                    if group_bits != 0 && group_bits != 0xF {
                        group_needs_lane_taps[gi] = true;
                    }
                }
            }
        }

        // Build zero-alloc musical transport snapshot for all hosted AU/VST3 plugins this block
        let transport = PluginTransportInfo {
            sample_rate: self.sample_rate as f64,
            bpm: master_bpm,
            beat_position: prev_master_beat,
            bar_position: (prev_master_beat / 4.0).floor() * 4.0,
            sample_time: self.total_samples_rendered,
            playing: if self.clock.playing { 1 } else { 0 },
            _pad: [0; 7],
        };
        self.total_samples_rendered = self.total_samples_rendered.wrapping_add(frames as i64);

        let mut group_has_audio = [false; 4];

        // 3. Render all 4 Lane Groups (16 stereo sample voices) at Master BPM.
        //    When 2+ groups are active and the real-time Audio Workgroup pool is enabled,
        //    groups render in parallel across Apple Silicon Performance cores!
        let mut active_jobs: [(*mut std::ffi::c_void, f64, usize, f32, bool); 4] =
            [(std::ptr::null_mut(), 124.0, 0, 1.0, false); 4];
        let mut active_job_count = 0usize;

        for gi in 0..4 {
            let group = &mut self.groups[gi];
            let any_active = group.voices.iter().any(|v| {
                !v.has_midi_work()
                    && (v.active_slot.is_some() || v.has_pending_handoff() || v.has_fx_tail())
            });
            if !any_active {
                for k in 0..4 {
                    if !group.voices[k].has_midi_work() {
                        group.voices[k].render_into(
                            master_bpm,
                            frames,
                            &mut group.post_out,
                            &mut group.cue_out,
                        );
                    }
                    group.lane_has_audio[k] = false;
                }
                continue;
            }

            group_has_audio[gi] = true;
            active_jobs[active_job_count] = (
                (group as *mut RtLaneGroup) as *mut std::ffi::c_void,
                master_bpm,
                frames,
                1.0,
                group_needs_lane_taps[gi],
            );
            active_job_count += 1;
        }

        if active_job_count >= 2 {
            if let Some(pool) = &self.rt_pool {
                unsafe {
                    pool.run_batch(render_lane_group_job, &active_jobs[..active_job_count]);
                }
            } else {
                for &(ptr, bpm, f, xf, taps) in &active_jobs[..active_job_count] {
                    unsafe { render_lane_group_job(ptr, bpm, f, xf, taps) };
                }
            }
        } else if active_job_count == 1 {
            let (ptr, bpm, f, xf, taps) = active_jobs[0];
            unsafe { render_lane_group_job(ptr, bpm, f, xf, taps) };
        }

        // 3.5. Render any MIDI Card slots on the CoreAudio IO thread (guarantees AU/VST3 thread affinity
        //      and handles Audio<->MIDI split handoffs cleanly while feeding each lane's Color FX, Volume,
        //      Mute, Cue, Stop FX, and Beat FX A/B/C tap!).
        let n_samples = frames * 2;
        for lane in 0..NUM_LANES {
            let gi = lane / 4;
            let k = lane % 4;
            if !self.groups[gi].voices[k].has_midi_work() {
                continue;
            }
            let group = &mut self.groups[gi];
            if !group_has_audio[gi] {
                group.post_out[..n_samples].fill(0.0);
                group.cue_out[..n_samples].fill(0.0);
                group_has_audio[gi] = true;
            }
            if group_needs_lane_taps[gi] {
                group.lane_bufs[k][..n_samples].fill(0.0);
                group.voices[k].render_midi_into(
                    master_bpm,
                    &transport,
                    frames,
                    &mut group.lane_bufs[k],
                    &mut group.cue_out,
                );
                mix_add_in_place(
                    &mut group.post_out[..n_samples],
                    &group.lane_bufs[k][..n_samples],
                );
            } else {
                group.voices[k].render_midi_into(
                    master_bpm,
                    &transport,
                    frames,
                    &mut group.post_out,
                    &mut group.cue_out,
                );
            }
            group.lane_has_audio[k] = true;
        }

        // Drain any voice resources replaced during sample-accurate end-of-loop split handoffs
        for group in &mut self.groups {
            for voice in &mut group.voices {
                let old = voice.take_pending_drop();
                for b in old.buffers.into_iter().flatten() {
                    let _ = self.garbage_tx.push(DeferredDrop::Buffer(b));
                }
                if let Some(g) = old.beatgrid {
                    let _ = self.garbage_tx.push(DeferredDrop::BeatGrid(g));
                }
                if let Some(p) = old.midi_pattern {
                    let _ = self.garbage_tx.push(DeferredDrop::MidiPattern(p));
                }
                if let Some(pl) = old.plugin {
                    let _ = self.garbage_tx.push(DeferredDrop::Plugin(pl));
                }
            }
        }

        // 3a. Render any Live Instrument Lanes (AU / VST3 instruments) synced to MasterClock,
        //     routing each instrument through its lane's Color FX, Volume, Mute, Cue & FX A/B/C tap!
        for lane in 0..NUM_LANES {
            if self.lane_modes[lane] != LaneMode::Instrument {
                continue;
            }
            let gi = lane / 4;
            let k = lane % 4;
            let Some(ref plugin) = self.lane_instruments[lane] else {
                self.lane_midi_queues[lane].clear();
                continue;
            };
            let inst_audible = self.lane_instrument_enabled[lane]
                || self.lane_instrument_env[lane].current() > 1e-5
                || !self.lane_midi_queues[lane].is_empty();
            if !inst_audible {
                continue;
            }

            plugin.process_rt(
                &self.plugin_zero[..frames],
                &self.plugin_zero[..frames],
                &mut self.plugin_out_l[..frames],
                &mut self.plugin_out_r[..frames],
                frames,
                &transport,
                &self.lane_midi_queues[lane],
            );
            self.lane_midi_queues[lane].clear();

            // Apply smooth 6 ms Run/Stop envelope to prevent clicks when arming/disarming lane
            if !self.lane_instrument_env[lane].is_settled() {
                for i in 0..frames {
                    let g = self.lane_instrument_env[lane].next();
                    self.plugin_out_l[i] *= g;
                    self.plugin_out_r[i] *= g;
                }
            } else {
                let g = self.lane_instrument_env[lane].current();
                if g <= 1e-6 {
                    self.plugin_out_l[..frames].fill(0.0);
                    self.plugin_out_r[..frames].fill(0.0);
                }
            }

            let group = &mut self.groups[gi];
            if !group_has_audio[gi] {
                group.post_out[..n_samples].fill(0.0);
                group.cue_out[..n_samples].fill(0.0);
                group_has_audio[gi] = true;
            }
            if group_needs_lane_taps[gi] {
                group.lane_bufs[k][..n_samples].fill(0.0);
                group.voices[k].process_external_planar(
                    &self.plugin_out_l[..frames],
                    &self.plugin_out_r[..frames],
                    master_bpm,
                    frames,
                    &mut group.lane_bufs[k],
                    &mut group.cue_out,
                );
                mix_add_in_place(
                    &mut group.post_out[..n_samples],
                    &group.lane_bufs[k][..n_samples],
                );
            } else {
                group.voices[k].process_external_planar(
                    &self.plugin_out_l[..frames],
                    &self.plugin_out_r[..frames],
                    master_bpm,
                    frames,
                    &mut group.post_out,
                    &mut group.cue_out,
                );
            }
            group.lane_has_audio[k] = true;
        }

        // Vector-sum all active lane groups' Master & Headphone Cue outputs via Apple vDSP / NEON
        for gi in 0..4 {
            if group_has_audio[gi] {
                let group = &self.groups[gi];
                mix_add_in_place(&mut self.master_buf[..n_samples], &group.post_out[..n_samples]);
                mix_add_in_place(&mut self.cue_buf[..n_samples], &group.cue_out[..n_samples]);
            }
        }

        // 3b. Process 4 Assignable Beat-Synced Performance FX Units (built-in Beat FX OR hosted AU/VST3 FX)
        let unit_bps = if self.clock.playing {
            (master_bpm / 60.0) / (self.sample_rate.max(8000) as f64)
        } else {
            0.0
        };
        for u in 0..4 {
            let lane_mask = self.fx_units[u].lane_mask;
            let is_master = self.fx_units[u].master;

            if let Some(ref plugin) = self.fx_plugins[u] {
                let plugin_active =
                    self.fx_units[u].enabled || self.fx_plugin_wet_smoothers[u].current() > 1e-5;
                if !plugin_active || (!is_master && lane_mask == 0) {
                    continue;
                }

                if is_master {
                    self.fx_in_buf[..n_samples].copy_from_slice(&self.master_buf[..n_samples]);
                } else {
                    self.fx_in_buf[..n_samples].fill(0.0);
                    for gi in 0..4 {
                        if !group_has_audio[gi] {
                            continue;
                        }
                        let group_bits = (lane_mask >> (gi * 4)) & 0xF;
                        if group_bits == 0 {
                            continue;
                        }
                        let group = &self.groups[gi];
                        if group_bits == 0xF {
                            mix_add_in_place(
                                &mut self.fx_in_buf[..n_samples],
                                &group.post_out[..n_samples],
                            );
                        } else {
                            for k in 0..4 {
                                if (group_bits & (1 << k)) != 0 && group.lane_has_audio[k] {
                                    mix_add_in_place(
                                        &mut self.fx_in_buf[..n_samples],
                                        &group.lane_bufs[k][..n_samples],
                                    );
                                }
                            }
                        }
                    }
                }

                for i in 0..frames {
                    self.plugin_in_l[i] = self.fx_in_buf[i * 2];
                    self.plugin_in_r[i] = self.fx_in_buf[i * 2 + 1];
                }

                plugin.process_rt(
                    &self.plugin_in_l[..frames],
                    &self.plugin_in_r[..frames],
                    &mut self.plugin_out_l[..frames],
                    &mut self.plugin_out_r[..frames],
                    frames,
                    &transport,
                    &[],
                );

                // Smooth click-free Dry/Wet & ON/HOLD blend
                for i in 0..frames {
                    let wet = self.fx_plugin_wet_smoothers[u].next().clamp(0.0, 1.0);
                    let dry = 1.0 - wet;
                    let wl = if self.plugin_out_l[i].is_finite() {
                        self.plugin_out_l[i]
                    } else {
                        0.0
                    };
                    let wr = if self.plugin_out_r[i].is_finite() {
                        self.plugin_out_r[i]
                    } else {
                        0.0
                    };
                    self.fx_out_buf[i * 2] = self.fx_in_buf[i * 2] * dry + wl * wet;
                    self.fx_out_buf[i * 2 + 1] = self.fx_in_buf[i * 2 + 1] * dry + wr * wet;
                }

                if is_master {
                    self.master_buf[..n_samples].copy_from_slice(&self.fx_out_buf[..n_samples]);
                } else {
                    for k in 0..n_samples {
                        self.master_buf[k] += self.fx_out_buf[k] - self.fx_in_buf[k];
                    }
                }
                continue;
            }

            let active = self.fx_units[u].is_active_or_tail();
            let needs_passthrough = !active
                && matches!(
                    self.fx_units[u].kind,
                    BeatFxKind::BeatRepeat | BeatFxKind::TapeStop
                );

            if (!active && !needs_passthrough) || (!is_master && lane_mask == 0) {
                continue;
            }

            if is_master {
                self.fx_in_buf[..n_samples].copy_from_slice(&self.master_buf[..n_samples]);
            } else {
                self.fx_in_buf[..n_samples].fill(0.0);
                for gi in 0..4 {
                    if !group_has_audio[gi] {
                        continue;
                    }
                    let group_bits = (lane_mask >> (gi * 4)) & 0xF;
                    if group_bits == 0 {
                        continue;
                    }
                    let group = &self.groups[gi];
                    if group_bits == 0xF {
                        mix_add_in_place(&mut self.fx_in_buf[..n_samples], &group.post_out[..n_samples]);
                    } else {
                        for k in 0..4 {
                            if (group_bits & (1 << k)) != 0 && group.lane_has_audio[k] {
                                mix_add_in_place(
                                    &mut self.fx_in_buf[..n_samples],
                                    &group.lane_bufs[k][..n_samples],
                                );
                            }
                        }
                    }
                }
            }

            if needs_passthrough {
                self.fx_units[u].feed_passthrough(&self.fx_in_buf, frames);
                continue;
            }

            self.fx_units[u].process_block(
                &self.fx_in_buf,
                &mut self.fx_out_buf,
                frames,
                master_bpm,
                prev_master_beat,
                unit_bps,
            );

            if self.fx_units[u].is_send() {
                mix_add_in_place(&mut self.master_buf[..n_samples], &self.fx_out_buf[..n_samples]);
            } else if is_master {
                self.master_buf[..n_samples].copy_from_slice(&self.fx_out_buf[..n_samples]);
            } else {
                for k in 0..n_samples {
                    self.master_buf[k] += self.fx_out_buf[k] - self.fx_in_buf[k];
                }
            }
        }

        // 4. Render Library Headphone Cue Pre-Listen Voice (straight to Cue bus!)
        let cue_preview_audible =
            self.cue_preview.active_slot.is_some() || self.cue_preview.has_fx_tail();
        if cue_preview_audible && self.cue_preview_sync_to_master {
            self.cue_preview_buf[..n_samples].fill(0.0);
            self.cue_preview.render_into(
                master_bpm,
                frames,
                &mut self.cue_preview_buf,
                &mut self.cue_buf,
            );
            for i in 0..frames {
                self.cue_buf[i * 2] += self.cue_preview_buf[i * 2];
                self.cue_buf[i * 2 + 1] += self.cue_preview_buf[i * 2 + 1];
            }
        }

        // 4a. Apply Master Headroom trim smoothly to summed performance Master & synced Cue buses
        //     so layered beat-synced loops have clean headroom before hitting the master limiter.
        if self.master_headroom_smoother.is_settled() {
            let g = self.master_headroom_smoother.current();
            if (g - 1.0).abs() > 1e-6 {
                for k in 0..n_samples {
                    self.master_buf[k] *= g;
                    self.cue_buf[k] *= g;
                }
            }
        } else {
            for i in 0..frames {
                let g = self.master_headroom_smoother.next();
                self.master_buf[i * 2] *= g;
                self.master_buf[i * 2 + 1] *= g;
                self.cue_buf[i * 2] *= g;
                self.cue_buf[i * 2 + 1] *= g;
            }
        }

        // Process performance Cue bus through a matching 3 ms LookaheadLimiter so live Cue & Master
        // remain 100% sample-aligned in headphones (zero comb filtering!) and clip-protected.
        // Solo Prep Editor previews below are added afterward for 0-latency bit-exact auditioning.
        let use_limiter = self.master_limiter_enabled;
        if use_limiter {
            for i in 0..frames {
                let (lim_cl, lim_cr) = self
                    .cue_limiter
                    .process_stereo(self.cue_buf[i * 2], self.cue_buf[i * 2 + 1]);
                self.cue_buf[i * 2] = lim_cl;
                self.cue_buf[i * 2 + 1] = lim_cr;
            }
        }

        // Unsynced Prep Editor Cue Preview stays at native unity level & 0-sample latency
        if cue_preview_audible && !self.cue_preview_sync_to_master {
            self.cue_preview_buf[..n_samples].fill(0.0);
            self.cue_preview.render_into(
                master_bpm,
                frames,
                &mut self.cue_preview_buf,
                &mut self.cue_buf,
            );
            for i in 0..frames {
                self.cue_buf[i * 2] += self.cue_preview_buf[i * 2];
                self.cue_buf[i * 2 + 1] += self.cue_preview_buf[i * 2 + 1];
            }
        }

        // 4b. Render Prep Editor Whole-Track Preview Player (straight to Cue bus!)
        let track_preview_geom = self.track_preview_geometry();
        let track_preview_audible = track_preview_geom.is_some()
            && (self.track_preview_playing || self.track_preview_env > 1e-5);
        if track_preview_audible {
            if let Some((src_sr, max_frame)) = track_preview_geom {
                let step = src_sr / (self.sample_rate as f64);
                if let Some(buf) = &self.track_preview_buf {
                    for i in 0..frames {
                        if self.track_preview_playing {
                            self.track_preview_env =
                                (self.track_preview_env + self.track_preview_env_step).min(1.0);
                            let (l, r) = buf.sample_lerp(self.track_preview_pos_frames);
                            self.cue_buf[i * 2] += l * self.track_preview_env;
                            self.cue_buf[i * 2 + 1] += r * self.track_preview_env;
                            self.track_preview_pos_frames += step;
                            if self.track_preview_pos_frames >= max_frame {
                                if self.track_preview_loop && max_frame > 0.0 {
                                    self.track_preview_pos_frames %= max_frame + 1.0;
                                } else {
                                    self.track_preview_pos_frames = max_frame;
                                    self.track_preview_playing = false;
                                }
                            }
                        } else if self.track_preview_env > 1e-5 {
                            self.track_preview_env =
                                (self.track_preview_env - self.track_preview_env_step).max(0.0);
                            let (l, r) = buf.sample_lerp(self.track_preview_pos_frames);
                            self.cue_buf[i * 2] += l * self.track_preview_env;
                            self.cue_buf[i * 2 + 1] += r * self.track_preview_env;
                            self.track_preview_pos_frames =
                                (self.track_preview_pos_frames + step).min(max_frame);
                        } else {
                            break;
                        }
                    }
                } else {
                    for i in 0..frames {
                        if self.track_preview_playing {
                            self.track_preview_env =
                                (self.track_preview_env + self.track_preview_env_step).min(1.0);
                            let mut sum_l = 0.0_f32;
                            let mut sum_r = 0.0_f32;
                            for si in 0..3 {
                                let g = self.track_preview_stem_gains[si].next();
                                if g > 1e-6 {
                                    if let Some(sb) = &self.track_preview_stems[si] {
                                        let (l, r) = sb.sample_lerp(self.track_preview_pos_frames);
                                        sum_l += l * g;
                                        sum_r += r * g;
                                    }
                                }
                            }
                            self.cue_buf[i * 2] += sum_l * self.track_preview_env;
                            self.cue_buf[i * 2 + 1] += sum_r * self.track_preview_env;
                            self.track_preview_pos_frames += step;
                            if self.track_preview_pos_frames >= max_frame {
                                if self.track_preview_loop && max_frame > 0.0 {
                                    self.track_preview_pos_frames %= max_frame + 1.0;
                                } else {
                                    self.track_preview_pos_frames = max_frame;
                                    self.track_preview_playing = false;
                                }
                            }
                        } else if self.track_preview_env > 1e-5 {
                            self.track_preview_env =
                                (self.track_preview_env - self.track_preview_env_step).max(0.0);
                            let mut sum_l = 0.0_f32;
                            let mut sum_r = 0.0_f32;
                            for si in 0..3 {
                                let g = self.track_preview_stem_gains[si].next();
                                if g > 1e-6 {
                                    if let Some(sb) = &self.track_preview_stems[si] {
                                        let (l, r) = sb.sample_lerp(self.track_preview_pos_frames);
                                        sum_l += l * g;
                                        sum_r += r * g;
                                    }
                                }
                            }
                            self.cue_buf[i * 2] += sum_l * self.track_preview_env;
                            self.cue_buf[i * 2 + 1] += sum_r * self.track_preview_env;
                            self.track_preview_pos_frames =
                                (self.track_preview_pos_frames + step).min(max_frame);
                        } else {
                            break;
                        }
                    }
                }
            }
        }

        // 4c. Render MIDI Card Editor / Picker Preview & single-note piano audition into Cue bus!
        let mut midi_preview_audible = false;
        for lane in 0..NUM_LANES {
            let voice = &mut self.groups[lane / 4].voices[lane % 4];
            if voice.has_midi_audition() {
                midi_preview_audible = true;
                voice.render_midi_audition_into(&transport, frames, &mut self.cue_buf);
            }
        }
        let run_standalone_midi_preview = self.midi_preview_active
            || !self.midi_preview_pending_events.is_empty()
            || self.midi_preview_audition_tail > 0
            || self.midi_preview_synth.has_active_voices()
            || self.midi_preview_sampler.has_active_voices();
        if run_standalone_midi_preview {
            midi_preview_audible = true;
            self.midi_preview_events.clear();
            for ev in self.midi_preview_pending_events.drain(..) {
                if self.midi_preview_events.len() < self.midi_preview_events.capacity() {
                    self.midi_preview_events.push(ev);
                }
            }
            if self.midi_preview_active {
                self.midi_preview_seq.advance_block(
                    master_bpm,
                    self.sample_rate,
                    frames,
                    &mut self.midi_preview_events,
                );
                if self.midi_preview_seq.is_finished() {
                    self.midi_preview_active = false;
                }
            }
            if let Some(ref plugin) = self.midi_preview_plugin {
                plugin.process_rt(
                    &self.plugin_zero[..frames],
                    &self.plugin_zero[..frames],
                    &mut self.plugin_out_l[..frames],
                    &mut self.plugin_out_r[..frames],
                    frames,
                    &transport,
                    &self.midi_preview_events,
                );
            } else if let Some(ref sample_buf) = self.midi_preview_sampler_buf {
                self.midi_preview_sampler.process_rt(
                    sample_buf,
                    self.midi_preview_sampler_config,
                    &mut self.plugin_out_l[..frames],
                    &mut self.plugin_out_r[..frames],
                    frames,
                    &self.midi_preview_events,
                );
            } else {
                self.midi_preview_synth.process_rt(
                    self.midi_preview_builtin_preset,
                    &mut self.plugin_out_l[..frames],
                    &mut self.plugin_out_r[..frames],
                    frames,
                    &self.midi_preview_events,
                );
            }
            for i in 0..frames {
                let l = self.plugin_out_l[i];
                let r = self.plugin_out_r[i];
                if l.is_finite() {
                    self.cue_buf[i * 2] += l;
                }
                if r.is_finite() {
                    self.cue_buf[i * 2 + 1] += r;
                }
            }
            self.midi_preview_audition_tail = self.midi_preview_audition_tail.saturating_sub(frames);
        }

        // 5. Subsonic HPF (28 Hz) + Stereo-Linked 3 ms Lookahead Brickwall Limiter + C1 safety clip,
        //    tap Master Recorder, and route to CoreAudio channels!
        out.fill(0.0);
        let has_dedicated_cue_bus = out_ch >= 4
            && self.cue_channels[0] < out_ch
            && self.cue_channels[1] < out_ch
            && self.cue_channels != self.master_channels;

        let (ml_ch, mr_ch) = if self.master_channels[0] < out_ch && self.master_channels[1] < out_ch
        {
            (self.master_channels[0], self.master_channels[1])
        } else {
            (0, 1usize.min(out_ch - 1))
        };
        let cl_ch = self.cue_channels[0].min(out_ch - 1);
        let cr_ch = self.cue_channels[1].min(out_ch - 1);

        for i in 0..frames {
            let (hpf_l, hpf_r) = self
                .master_subsonic_hpf
                .process_stereo(self.master_buf[i * 2], self.master_buf[i * 2 + 1]);

            let (m_l, m_r) = if use_limiter {
                let (lim_ml, lim_mr) = self.master_limiter.process_stereo(hpf_l, hpf_r);
                (soft_clip(lim_ml), soft_clip(lim_mr))
            } else {
                (soft_clip(hpf_l), soft_clip(hpf_r))
            };
            let raw_c_l = soft_clip(self.cue_buf[i * 2]);
            let raw_c_r = soft_clip(self.cue_buf[i * 2 + 1]);

            self.master_peak_l.observe(m_l);
            self.master_peak_r.observe(m_r);
            self.cue_peak_l.observe(raw_c_l);
            self.cue_peak_r.observe(raw_c_r);

            if let Some(tap) = &mut self.recorder_tap {
                tap.push_frame(m_l, m_r);
            }

            let base = i * out_ch;
            if has_dedicated_cue_bus {
                out[base + ml_ch] = m_l;
                out[base + mr_ch] = m_r;

                let (hp_l, hp_r) = if self.split_cue {
                    ((raw_c_l + raw_c_r) * 0.5, (m_l + m_r) * 0.5)
                } else {
                    let mix = self.cue_mix;
                    (
                        raw_c_l * (1.0 - mix) + m_l * mix,
                        raw_c_r * (1.0 - mix) + m_r * mix,
                    )
                };
                out[base + cl_ch] = soft_clip(hp_l);
                out[base + cr_ch] = soft_clip(hp_r);
            } else {
                let (out_l, out_r) =
                    if cue_preview_audible || track_preview_audible || midi_preview_audible {
                        (
                            soft_clip(m_l * 0.35 + raw_c_l),
                            soft_clip(m_r * 0.35 + raw_c_r),
                        )
                    } else {
                        (m_l, m_r)
                    };
                if out_ch == 1 || ml_ch == mr_ch {
                    out[base + ml_ch] = (out_l + out_r) * 0.5;
                } else {
                    out[base + ml_ch] = out_l;
                    out[base + mr_ch] = out_r;
                }
            }
        }

        // 6. Emit ~30 Hz lock-free telemetry frame
        self.frames_since_telemetry += frames;
        let telemetry_interval = (self.sample_rate as usize / 30).max(256);
        if self.frames_since_telemetry >= telemetry_interval {
            self.frames_since_telemetry = 0;
            let track_preview_pos_sec = self
                .track_preview_geometry()
                .map(|(src_sr, _)| self.track_preview_pos_frames / src_sr.max(1.0))
                .unwrap_or(0.0);
            let mut frame = AudioStateFrame {
                master_bpm: self.clock.bpm,
                playing: self.clock.playing,
                beat_phase: self.clock.beat_phase(),
                bar_phase: self.clock.bar_phase(),
                beat_in_bar: self.clock.beat_in_bar(),
                bar_count: self.clock.bar_count(),
                master_peak_l: self.master_peak_l.level(),
                master_peak_r: self.master_peak_r.level(),
                master_limiter_gr_db: if self.master_limiter_enabled {
                    self.master_limiter.gr_db()
                } else {
                    0.0
                },
                cue_peak_l: self.cue_peak_l.level(),
                cue_peak_r: self.cue_peak_r.level(),
                cue_preview_active: (self.cue_preview.active_slot.is_some()
                    && !self.cue_preview.is_stopping())
                    || self.midi_preview_active,
                cue_preview_exiting: self.cue_preview.is_exiting_outro(),
                cue_preview_position_sec: if self.midi_preview_active {
                    // Expose MIDI preview beat progress as exact beat coordinate for Editor playhead
                    self.midi_preview_seq.progress() as f64 * self.midi_preview_seq.length_beats()
                } else {
                    self.cue_preview.position_sec()
                },
                cue_preview_seq: self.cue_preview_seq,
                track_preview_playing: self.track_preview_playing,
                track_preview_position_sec: track_preview_pos_sec,
                track_preview_seq: self.track_preview_seq,
                ..Default::default()
            };
            for lane in 0..NUM_LANES {
                let voice = self.voice(lane);
                frame.active_slots[lane] = if voice.is_stopping() {
                    None
                } else {
                    voice.active_slot
                };
                frame.exiting_slots[lane] = voice.exiting_slot();
                frame.tailing_slots[lane] = voice.tailing_slot();
                frame.queued_slots[lane] = self.quantizer.queued_slot(lane);
                frame.lane_progress[lane] = voice.progress();
                frame.lane_peak[lane] = voice.peak_level();
            }
            let _ = self.telemetry_tx.push(frame);
        }
    }
}

/// Render one active 4-lane `RtLaneGroup` completely independently (safe to run concurrently across
/// multiple Apple Silicon Performance cores for distinct groups!).
unsafe fn render_lane_group_job(
    group_ptr: *mut std::ffi::c_void,
    master_bpm: f64,
    frames: usize,
    _xf_gain: f32,
    needs_lane_taps: bool,
) {
    let group = &mut *(group_ptr as *mut RtLaneGroup);
    let n_samples = frames * 2;
    group.post_out[..n_samples].fill(0.0);
    group.cue_out[..n_samples].fill(0.0);

    if needs_lane_taps {
        for k in 0..4 {
            let voice = &mut group.voices[k];
            if voice.has_midi_work() {
                group.lane_has_audio[k] = false;
                continue;
            }
            let active =
                voice.active_slot.is_some() || voice.has_pending_handoff() || voice.has_fx_tail();
            if active {
                group.lane_bufs[k][..n_samples].fill(0.0);
                voice.render_into(
                    master_bpm,
                    frames,
                    &mut group.lane_bufs[k],
                    &mut group.cue_out,
                );
                mix_add_in_place(&mut group.post_out[..n_samples], &group.lane_bufs[k][..n_samples]);
                group.lane_has_audio[k] = true;
            } else {
                voice.render_into(
                    master_bpm,
                    frames,
                    &mut group.lane_bufs[k],
                    &mut group.cue_out,
                );
                group.lane_has_audio[k] = false;
            }
        }
    } else {
        for k in 0..4 {
            let voice = &mut group.voices[k];
            if voice.has_midi_work() {
                group.lane_has_audio[k] = false;
                continue;
            }
            let active =
                voice.active_slot.is_some() || voice.has_pending_handoff() || voice.has_fx_tail();
            voice.render_into(master_bpm, frames, &mut group.post_out, &mut group.cue_out);
            group.lane_has_audio[k] = active;
        }
    }
}

#[inline]
fn headroom_db_to_linear(db: f32) -> f32 {
    let clamped = if db.is_finite() {
        db.clamp(-12.0, 0.0)
    } else {
        -6.0
    };
    10.0_f32.powf(clamped / 20.0)
}

/// Combined + per-stem beat-aligned waveform envelopes cached per slot on the non-RT mirror.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SlotWaveformData {
    pub peaks: Vec<u8>,
    #[serde(default, skip_serializing_if = "SlotStemWaveforms::is_empty")]
    pub stems: SlotStemWaveforms,
}

impl SlotWaveformData {
    fn clear(&mut self) {
        self.peaks.clear();
        self.stems.clear();
    }
}

/// Non-RT mirror of lane state merged with real-time `AudioStateFrame` to build `EngineTelemetry`.
struct MirrorLane {
    label: Option<String>,
    mode: LaneMode,
    instrument_enabled: bool,
    instrument_handle: Option<Arc<PluginHandle>>,
    volume: f32,
    filter: f32,
    color_fx: ColorFxKind,
    superknob_id: Option<String>,
    superknob_stage_kinds: Vec<crate::superknob::SuperknobModuleKind>,
    muted: bool,
    cue: bool,
    slots: [Option<LoopSlotMeta>; SLOTS_PER_LANE],
    slot_waveforms: [SlotWaveformData; SLOTS_PER_LANE],
    midi_slots: [Option<MidiSlotMeta>; SLOTS_PER_LANE],
    midi_plugins: [Option<Arc<PluginHandle>>; SLOTS_PER_LANE],
}

impl MirrorLane {
    fn new() -> Self {
        Self {
            label: None,
            mode: LaneMode::Sample,
            instrument_enabled: true,
            instrument_handle: None,
            volume: 0.9,
            filter: 0.0,
            color_fx: ColorFxKind::Filter,
            superknob_id: None,
            superknob_stage_kinds: Vec::new(),
            muted: false,
            cue: false,
            slots: std::array::from_fn(|_| None),
            slot_waveforms: std::array::from_fn(|_| SlotWaveformData::default()),
            midi_slots: std::array::from_fn(|_| None),
            midi_plugins: std::array::from_fn(|_| None),
        }
    }

    fn has_slot(&self, slot: usize) -> bool {
        slot < SLOTS_PER_LANE && (self.slots[slot].is_some() || self.midi_slots[slot].is_some())
    }

    fn set_slot(&mut self, slot: usize, meta: LoopSlotMeta, waveform: SlotWaveformData) {
        self.slots[slot] = Some(meta);
        self.slot_waveforms[slot] = waveform;
        if let Some(old_p) = self.midi_plugins[slot].take() {
            old_p.close_editor();
        }
        self.midi_slots[slot] = None;
    }

    fn set_midi_slot(
        &mut self,
        slot: usize,
        meta: MidiSlotMeta,
        plugin: Option<Arc<PluginHandle>>,
    ) {
        self.slots[slot] = None;
        self.slot_waveforms[slot].clear();
        let replacing_different = match (&self.midi_plugins[slot], &plugin) {
            (Some(old), Some(new)) => !Arc::ptr_eq(old, new),
            (Some(_), None) => true,
            _ => false,
        };
        if replacing_different {
            if let Some(old_p) = &self.midi_plugins[slot] {
                old_p.close_editor();
            }
        }
        self.midi_slots[slot] = Some(meta);
        self.midi_plugins[slot] = plugin;
    }

    fn clear_slot(&mut self, slot: usize) {
        self.slots[slot] = None;
        self.slot_waveforms[slot].clear();
        self.midi_slots[slot] = None;
        if let Some(old_p) = self.midi_plugins[slot].take() {
            old_p.close_editor();
        }
    }
}

/// RAII wrapper around `cpal::Stream` that ALWAYS pauses CoreAudio before dropping.
///
/// Workaround for a known `cpal 0.15` macOS CoreAudio reference cycle where non-default streams'
/// `AudioObjectPropertyListener` clones `Stream` into itself: without calling `stream.pause()` first,
/// dropping `Stream` leaves the old CoreAudio `AudioUnit` running forever!
struct ActiveStream {
    stream: Stream,
    active: Arc<AtomicBool>,
    errored: Arc<AtomicBool>,
    device_name: String,
    sample_rate: u32,
    channels: usize,
}

impl Drop for ActiveStream {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        let _ = self.stream.pause();
    }
}

struct EngineInner {
    stream: Option<ActiveStream>,
    kernel: Arc<Mutex<AudioKernel>>,
    active_device: Option<String>,
    routing: AudioRoutingConfig,
    cmd_tx: Producer<AudioCommand>,
    telemetry_rx: Consumer<AudioStateFrame>,
    garbage_rx: Consumer<DeferredDrop>,
    last_frame: AudioStateFrame,
    master_bpm: f64,
    master_camelot: String,
    allow_adjacent_key: bool,
    quantize: QuantizeMode,
    playing: bool,
    lanes: [MirrorLane; NUM_LANES],
    fx_units: [FxUnitSnapshot; 4],
    fx_plugin_handles: [Option<Arc<PluginHandle>>; 4],
    plugin_catalog: Option<Vec<PluginDescriptor>>,
    cue_preview_loop_id: Option<String>,
    cue_preview_loaded_mask: u8,
    cue_preview_position_sec: f64,
    cue_preview_seq: u32,
    track_preview_track_id: Option<String>,
    track_preview_playing: bool,
    track_preview_position_sec: f64,
    track_preview_duration_sec: f64,
    track_preview_seq: u32,
    recorder: Option<LiveSetRecorder>,
    last_recording_path: Option<String>,
}

/// Tracks the last structural state & meter frame emitted to the UI so unchanged ticks emit ZERO IPC!
#[derive(Default)]
pub struct TelemetrySyncState {
    last_structural_key: Option<(
        u64,
        [Option<usize>; NUM_LANES],
        [Option<usize>; NUM_LANES],
        [Option<usize>; NUM_LANES],
        [Option<usize>; NUM_LANES],
        bool,
        bool,
        bool,
        bool,
        u32,
    )>,
    last_waveform_rev: Option<u64>,
    last_meter: Option<LiveMeterFrame>,
}

/// High-level thread-safe controller wrapping the CoreAudio `cpal` stream, shared `AudioBufferCache`,
/// and lock-free channels.
pub struct AudioEngine {
    inner: Mutex<EngineInner>,
    buffer_cache: Arc<AudioBufferCache>,
    structural_rev: AtomicU64,
    waveform_rev: AtomicU64,
    cue_preview_gen: AtomicU64,
    track_preview_gen: AtomicU64,
}

// `cpal::Stream` is !Send on some platforms, but on macOS CoreAudio it is safe to hold behind a Mutex
// on our application state when only reconstructed from controller commands.
unsafe impl Send for AudioEngine {}
unsafe impl Sync for AudioEngine {}

impl AudioEngine {
    /// Initialize the engine and attempt to open the configured/default CoreAudio output stream.
    /// If no audio output device exists (e.g. headless CI), runs cleanly in offline/standby mode.
    pub fn new(routing: AudioRoutingConfig) -> Self {
        let (cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(1024);
        let (telemetry_tx, telemetry_rx) = RingBuffer::<AudioStateFrame>::new(64);
        let (garbage_tx, garbage_rx) = RingBuffer::<DeferredDrop>::new(1024);

        let initial_sr = routing.sample_rate.max(44100);
        let kernel = Arc::new(Mutex::new(AudioKernel::new(
            initial_sr,
            &routing,
            cmd_rx,
            telemetry_tx,
            garbage_tx,
        )));

        let mut inner = EngineInner {
            stream: None,
            kernel: Arc::clone(&kernel),
            active_device: None,
            routing: routing.clone(),
            cmd_tx,
            telemetry_rx,
            garbage_rx,
            last_frame: AudioStateFrame::default(),
            master_bpm: 124.0,
            master_camelot: "8A".into(),
            allow_adjacent_key: true,
            quantize: QuantizeMode::Bar1,
            playing: true,
            lanes: std::array::from_fn(|_| MirrorLane::new()),
            fx_units: std::array::from_fn(FxUnitSnapshot::default_unit),
            fx_plugin_handles: std::array::from_fn(|_| None),
            plugin_catalog: None,
            cue_preview_loop_id: None,
            cue_preview_loaded_mask: 0,
            cue_preview_position_sec: 0.0,
            cue_preview_seq: 0,
            track_preview_track_id: None,
            track_preview_playing: false,
            track_preview_position_sec: 0.0,
            track_preview_duration_sec: 0.0,
            track_preview_seq: 0,
            recorder: None,
            last_recording_path: None,
        };

        if let Ok(active_stream) = open_cpal_stream(&routing, &kernel) {
            inner.active_device = Some(active_stream.device_name.clone());
            inner.routing.sample_rate = active_stream.sample_rate;
            inner.stream = Some(active_stream);
        }

        Self {
            inner: Mutex::new(inner),
            buffer_cache: Arc::new(AudioBufferCache::default()),
            structural_rev: AtomicU64::new(1),
            waveform_rev: AtomicU64::new(1),
            cue_preview_gen: AtomicU64::new(0),
            track_preview_gen: AtomicU64::new(0),
        }
    }

    pub fn buffer_cache(&self) -> Arc<AudioBufferCache> {
        Arc::clone(&self.buffer_cache)
    }

    #[inline]
    fn bump_rev(&self) {
        self.structural_rev.fetch_add(1, Ordering::Release);
    }

    #[inline]
    fn bump_waveform_rev(&self) {
        self.waveform_rev.fetch_add(1, Ordering::Release);
    }

    /// List all available CoreAudio output devices and their channel counts.
    pub fn list_output_devices() -> Vec<AudioDeviceInfo> {
        #[cfg(target_os = "macos")]
        {
            return list_macos_output_devices();
        }
        #[cfg(not(target_os = "macos"))]
        {
            let host = cpal::default_host();
            let default_name = host
                .default_output_device()
                .and_then(|d| d.name().ok());

            let Ok(devices) = host.output_devices() else {
                return Vec::new();
            };

            devices
                .filter_map(|dev| {
                    let name = dev.name().ok()?;
                    let cfg = dev.default_output_config().ok()?;
                    Some(AudioDeviceInfo {
                        is_default: default_name.as_deref() == Some(name.as_str()),
                        name,
                        channels: cfg.channels() as usize,
                        default_sample_rate: cfg.sample_rate().0,
                    })
                })
                .collect()
        }
    }

    /// Reconfigure CoreAudio device / Master & Headphone Cue channel routing live.
    ///
    /// Preserves the entire live `AudioKernel` (all loaded slots, active playback, mixer settings,
    /// track/cue previews, and active recorder tap) across device or buffer-size switches!
    pub fn set_routing(&self, routing: AudioRoutingConfig) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        let stream_errored = inner
            .stream
            .as_ref()
            .map(|s| s.errored.load(Ordering::Acquire))
            .unwrap_or(true);
        let default_drifted = routing.device_name.is_none()
            && cpal::default_host()
                .default_output_device()
                .and_then(|d| d.name().ok())
                .as_deref()
                != inner.active_device.as_deref();
        let needs_rebuild = inner.routing.device_name != routing.device_name
            || inner.routing.buffer_size != routing.buffer_size
            || inner.stream.is_none()
            || stream_errored
            || default_drifted;

        if !needs_rebuild {
            let actual_sr = inner
                .stream
                .as_ref()
                .map(|s| s.sample_rate)
                .unwrap_or(inner.routing.sample_rate);
            inner.routing = AudioRoutingConfig {
                sample_rate: actual_sr,
                ..routing.clone()
            };
            let _ = inner.cmd_tx.push(AudioCommand::SetCueRouting {
                master_channels: routing.master_channels,
                cue_channels: routing.cue_channels,
                cue_mix: routing.cue_mix,
                split_cue: routing.split_cue,
                master_headroom_db: routing.master_headroom_db,
                master_limiter_enabled: routing.master_limiter_enabled,
            });
            self.bump_rev();
            return Ok(());
        }

        let prev_routing = inner.routing.clone();
        // Pause & drop the previous CoreAudio stream cleanly before switching devices
        inner.stream.take();

        let kernel = Arc::clone(&inner.kernel);
        match open_cpal_stream(&routing, &kernel) {
            Ok(active_stream) => {
                inner.active_device = Some(active_stream.device_name.clone());
                inner.routing = AudioRoutingConfig {
                    sample_rate: active_stream.sample_rate,
                    ..routing
                };
                inner.stream = Some(active_stream);
                self.bump_rev();
                Ok(())
            }
            Err(err) => {
                // Roll back to the previous working device (or System Default) so audio doesn't die!
                if let Ok(restored) = open_cpal_stream(&prev_routing, &kernel) {
                    inner.active_device = Some(restored.device_name.clone());
                    inner.routing = AudioRoutingConfig {
                        sample_rate: restored.sample_rate,
                        ..prev_routing
                    };
                    inner.stream = Some(restored);
                } else {
                    inner.active_device = None;
                }
                self.bump_rev();
                Err(err)
            }
        }
    }

    /// Check for macOS System Default Output switches (e.g. MacBook Pro Speakers <-> External Headphones),
    /// device disconnects (`StreamError::DeviceNotAvailable`), or preferred-device reconnects, and
    /// seamlessly migrate the CoreAudio stream while keeping the live `AudioKernel` 100% intact!
    ///
    /// Returns `true` if the CoreAudio stream was reopened.
    pub fn sync_output_device(&self) -> bool {
        let (configured_device, active_snapshot) = {
            let inner = self.inner.lock().unwrap();
            let snap = inner.stream.as_ref().map(|s| {
                (
                    s.device_name.clone(),
                    s.sample_rate,
                    s.channels,
                    s.errored.load(Ordering::Acquire),
                )
            });
            (inner.routing.device_name.clone(), snap)
        };

        // On macOS, `Self::list_output_devices()` performs pure read-only CoreAudio HAL queries
        // with ZERO `AudioUnit` creation and ZERO `HALC_ProxyIOContext::_TellServerAboutStreamUsage`
        // churn (avoiding `coreaudiod`/`usbaudiod` contention & glitches on shared USB DJ interfaces).
        let devices = Self::list_output_devices();
        let default_dev = devices.iter().find(|d| d.is_default);

        let needs_reopen = match (configured_device.as_deref(), active_snapshot) {
            // Stream died or disconnected: reopen if any output device is available
            (_, Some((_, _, _, true))) | (_, None) => default_dev.is_some() || !devices.is_empty(),

            // "System Default Output": follow macOS Sound Output device, sample rate, and channel changes
            (None, Some((active_name, active_sr, active_ch, false))) => match default_dev {
                Some(def) => {
                    def.name != active_name
                        || def.default_sample_rate != active_sr
                        || def.channels != active_ch
                }
                None => false,
            },

            // Explicit device selected:
            // - If we're currently on a fallback device, switch onto the preferred device as soon as it appears.
            // - If the active device disappeared from CoreAudio, fall back to System Default so audio continues!
            (Some(target_name), Some((active_name, active_sr, active_ch, false))) => {
                let target_present = devices.iter().any(|d| d.name == target_name);
                let active_dev = devices.iter().find(|d| d.name == active_name);
                let active_present = active_dev.is_some();
                let active_fmt_changed = active_dev
                    .map(|d| d.default_sample_rate != active_sr || d.channels != active_ch)
                    .unwrap_or(false);

                if active_name != target_name {
                    // On fallback: switch if preferred device came back, or if fallback itself vanished/drifted
                    if target_present || !active_present || active_fmt_changed {
                        true
                    } else {
                        // Also follow System Default while on fallback so switching macOS output works
                        default_dev.map(|d| d.name.as_str()) != Some(active_name.as_str())
                    }
                } else {
                    // On preferred device: recover if it vanished or its hardware format changed
                    !active_present || active_fmt_changed
                }
            }
        };

        if !needs_reopen {
            return false;
        }

        let mut inner = self.inner.lock().unwrap();
        let routing = inner.routing.clone();
        inner.stream.take();
        let kernel = Arc::clone(&inner.kernel);
        match open_cpal_stream(&routing, &kernel) {
            Ok(active_stream) => {
                inner.active_device = Some(active_stream.device_name.clone());
                inner.routing.sample_rate = active_stream.sample_rate;
                inner.stream = Some(active_stream);
                self.bump_rev();
                true
            }
            Err(err) => {
                eprintln!("CoreAudio stream reopen failed: {err}");
                inner.active_device = None;
                self.bump_rev();
                false
            }
        }
    }

    pub fn routing_config(&self) -> AudioRoutingConfig {
        self.inner.lock().unwrap().routing.clone()
    }

    /// Update Headphone Cue / Master mix (`0.0..=1.0`) directly without querying CoreAudio HAL
    /// or rebuilding the output stream (safe for high-rate 14-bit MIDI knob turns).
    pub fn set_cue_mix(&self, cue_mix: f32) {
        let mut inner = self.inner.lock().unwrap();
        let mix = cue_mix.clamp(0.0, 1.0);
        inner.routing.cue_mix = mix;
        let r = inner.routing.clone();
        let _ = inner.cmd_tx.push(AudioCommand::SetCueRouting {
            master_channels: r.master_channels,
            cue_channels: r.cue_channels,
            cue_mix: mix,
            split_cue: r.split_cue,
            master_headroom_db: r.master_headroom_db,
            master_limiter_enabled: r.master_limiter_enabled,
        });
        self.bump_rev();
    }

    /// Decode (or fetch from shared `AudioBufferCache`) all active stem files for a sample into RAM
    /// (off the audio thread) and load it into ANY lane (`lane: 0..16`) and slot (`slot: 0..8`).
    pub fn load_sample_into_slot(
        &self,
        lane: usize,
        slot: usize,
        mut meta: LoopSlotMeta,
    ) -> Result<()> {
        if lane >= NUM_LANES {
            return Err(anyhow!("Invalid lane index {lane} (expected 0..{NUM_LANES})"));
        }
        if slot >= SLOTS_PER_LANE {
            return Err(anyhow!(
                "Invalid slot index {slot} (expected 0..{SLOTS_PER_LANE})"
            ));
        }
        meta.slot_order = slot;
        meta.active_stems = canonicalize_active_stems(meta.stem_type, &meta.active_stems);

        let stem_buffers = decode_meta_stem_buffers(&self.buffer_cache, &meta, false)?;
        let eff_grid = Arc::new(effective_sample_beatgrid(&meta));
        let audio = build_loaded_slot_audio(stem_buffers, Arc::clone(&eff_grid), &meta);
        let waveform = compute_slot_waveform_peaks_with_wings(
            &audio.stem_buffers,
            audio.active_stem_mask,
            &audio.beatgrid,
            audio.start_beat,
            audio.end_beat,
            audio.start_sec,
            audio.end_sec,
            audio.intro_beats,
            audio.outro_beats,
            SLOT_WAVEFORM_BINS,
        );
        let sample_bpm = resolve_slot_native_bpm(&meta, &eff_grid);
        let sample_cam = if meta.key_sync {
            meta.camelot_key.clone()
        } else {
            None
        };

        let mut inner = self.inner.lock().unwrap();
        drain_garbage(&mut inner);
        let bank_was_empty = inner
            .lanes
            .iter()
            .all(|l| (0..SLOTS_PER_LANE).all(|si| !l.has_slot(si)));
        inner.lanes[lane].set_slot(slot, meta, waveform);
        let _ = inner
            .cmd_tx
            .push(AudioCommand::LoadSlot { lane, slot, audio });
        // When dropping the very first sample into an empty Sample Bank, adopt its BPM & Key onto Master Clock!
        if bank_was_empty {
            adopt_master_tempo_key(&mut inner, sample_bpm, sample_cam.as_deref());
        }
        self.bump_waveform_rev();
        self.bump_rev();
        Ok(())
    }

    /// Refresh any Sample Bank slot(s) currently holding `meta.loop_id` after edits in Prep Editor or Slot Inspector.
    pub fn refresh_loop_if_loaded(&self, mut meta: LoopSlotMeta) -> Result<bool> {
        meta.active_stems = canonicalize_active_stems(meta.stem_type, &meta.active_stems);
        let targets: Vec<(usize, usize, i32)> = {
            let mut inner = self.inner.lock().unwrap();
            // If this loop is currently auditioning in Prep Cue Preview, live-update its Stop FX immediately!
            if inner.cue_preview_loop_id.as_deref() == Some(meta.loop_id.as_str()) {
                let _ = inner.cmd_tx.push(AudioCommand::SetCuePreviewStopFx {
                    stop_fx: meta.stop_fx,
                    stop_fx_beats: meta.stop_fx_beats,
                    stop_fx_decay: meta.stop_fx_decay,
                });
            }
            let mut found = Vec::new();
            for lane in 0..NUM_LANES {
                for slot in 0..SLOTS_PER_LANE {
                    if let Some(existing) = &inner.lanes[lane].slots[slot] {
                        if existing.loop_id == meta.loop_id {
                            found.push((lane, slot, existing.semitone_override));
                        }
                    }
                }
            }
            found
        };

        if targets.is_empty() {
            return Ok(false);
        }

        let stem_buffers = decode_meta_stem_buffers(&self.buffer_cache, &meta, false)?;
        let grid = Arc::new(effective_sample_beatgrid(&meta));
        let active_stem_mask = stems_to_mask(&meta.active_stems);
        let waveform = compute_slot_waveform_peaks_with_wings(
            &stem_buffers,
            active_stem_mask,
            &grid,
            meta.start_beat,
            meta.end_beat,
            meta.start_sec,
            meta.end_sec,
            meta.intro_beats,
            meta.outro_beats,
            SLOT_WAVEFORM_BINS,
        );

        let mut inner = self.inner.lock().unwrap();
        drain_garbage(&mut inner);
        for (lane, slot, semitone_override) in targets {
            let mut slot_meta = meta.clone();
            slot_meta.slot_order = slot;
            slot_meta.semitone_override = semitone_override;
            let audio = build_loaded_slot_audio(stem_buffers.clone(), Arc::clone(&grid), &slot_meta);
            inner.lanes[lane].set_slot(slot, slot_meta, waveform.clone());
            let _ = inner
                .cmd_tx
                .push(AudioCommand::RefreshSlot { lane, slot, audio });
        }
        self.bump_waveform_rev();
        self.bump_rev();
        Ok(true)
    }

    /// Load a track's 4 stem columns (up to 8 slots each) into 4 contiguous lanes starting at `start_lane`
    /// (e.g. `0` -> Lanes 1–4, `4` -> Lanes 5–8, `8` -> Lanes 9–12, `12` -> Lanes 13–16).
    /// Unique stem files are decoded AT MOST ONCE in parallel across threads via `AudioBufferCache`.
    pub fn load_loops_to_lanes(
        &self,
        start_lane: usize,
        clear_first: bool,
        mut metas: Vec<LoopSlotMeta>,
    ) -> Result<usize> {
        if start_lane + 4 > NUM_LANES {
            return Err(anyhow!(
                "Invalid start_lane {start_lane} (must allow 4 contiguous lanes within 0..{NUM_LANES})"
            ));
        }
        for m in &mut metas {
            m.active_stems = canonicalize_active_stems(m.stem_type, &m.active_stems);
        }

        let unique_paths: Vec<(PathBuf, u64, f64)> = {
            let mut seen = std::collections::HashSet::new();
            let mut out = Vec::new();
            for m in &metas {
                let offset = if m.clip_offset_sec.is_finite() && m.clip_offset_sec > 1e-9 {
                    m.clip_offset_sec
                } else {
                    0.0
                };
                let offset_bits = offset.to_bits();
                for &st in &m.active_stems {
                    if let Some(p_str) = m.stem_file_paths[st.index()].as_deref() {
                        let p = PathBuf::from(p_str);
                        if seen.insert((p.clone(), offset_bits)) {
                            out.push((p, offset_bits, offset));
                        }
                    }
                }
                if !m.stem_file_path.is_empty() {
                    let p = PathBuf::from(&m.stem_file_path);
                    if seen.insert((p.clone(), offset_bits)) {
                        out.push((p, offset_bits, offset));
                    }
                }
            }
            out
        };

        let cache = &self.buffer_cache;
        let decoded_map: HashMap<(PathBuf, u64), Arc<StereoBuffer>> = std::thread::scope(|s| {
            let handles: Vec<_> = unique_paths
                .iter()
                .map(|(p, offset_bits, offset)| {
                    let p_ref = p.as_path();
                    let ob = *offset_bits;
                    let off = *offset;
                    s.spawn(move || ((p.clone(), ob), cache.get_or_decode_with_offset(p_ref, off)))
                })
                .collect();
            let mut map = HashMap::with_capacity(handles.len());
            for h in handles {
                if let Ok((k, Ok(buf))) = h.join() {
                    map.insert(k, buf);
                }
            }
            map
        });

        let mut grid_map: HashMap<String, Arc<BeatGridData>> = HashMap::new();

        let track_bpm = metas
            .first()
            .and_then(|m| resolve_slot_native_bpm(m, &m.beatgrid));
        let track_cam = metas.first().and_then(|m| m.camelot_key.clone());

        let mut prepared: Vec<(usize, usize, LoopSlotMeta, LoadedSlotAudio, SlotWaveformData)> =
            Vec::with_capacity(metas.len());
        for mut meta in metas {
            let slot = meta.slot_order;
            if slot >= SLOTS_PER_LANE {
                continue;
            }
            let offset_bits = if meta.clip_offset_sec.is_finite() && meta.clip_offset_sec > 1e-9 {
                meta.clip_offset_sec.to_bits()
            } else {
                0.0_f64.to_bits()
            };
            let mut stem_buffers: [Option<Arc<StereoBuffer>>; 3] = [None, None, None];
            for &st in &meta.active_stems {
                if let Some(p_str) = meta.stem_file_paths[st.index()].as_deref() {
                    if let Some(buf) = decoded_map.get(&(PathBuf::from(p_str), offset_bits)) {
                        stem_buffers[st.index()] = Some(Arc::clone(buf));
                    }
                }
            }
            if stem_buffers.iter().all(|b| b.is_none()) {
                if let Some(buf) = decoded_map.get(&(PathBuf::from(&meta.stem_file_path), offset_bits)) {
                    stem_buffers[meta.stem_type.index()] = Some(Arc::clone(buf));
                }
            }
            if stem_buffers.iter().all(|b| b.is_none()) {
                continue;
            }
            let has_bpm_override = meta
                .bpm
                .filter(|b| b.is_finite() && *b >= 40.0 && *b <= 240.0)
                .map(|b| (b - meta.beatgrid.nominal_loop_bpm(meta.start_beat, meta.end_beat)).abs() >= 0.05)
                .unwrap_or(false);
            let grid = if has_bpm_override {
                Arc::new(effective_sample_beatgrid(&meta))
            } else {
                grid_map
                    .entry(meta.track_id.clone())
                    .or_insert_with(|| Arc::new(meta.beatgrid.clone()))
                    .clone()
            };
            let lane = start_lane + meta.stem_type.index();
            meta.slot_order = slot;
            let audio = build_loaded_slot_audio(stem_buffers, grid, &meta);
            let waveform = compute_slot_waveform_peaks_with_wings(
                &audio.stem_buffers,
                audio.active_stem_mask,
                &audio.beatgrid,
                audio.start_beat,
                audio.end_beat,
                audio.start_sec,
                audio.end_sec,
                audio.intro_beats,
                audio.outro_beats,
                SLOT_WAVEFORM_BINS,
            );
            prepared.push((lane, slot, meta, audio, waveform));
        }

        let mut inner = self.inner.lock().unwrap();
        drain_garbage(&mut inner);
        drain_telemetry(&mut inner);
        let bank_was_empty = inner
            .lanes
            .iter()
            .all(|l| l.slots.iter().all(|s| s.is_none()));
        if clear_first {
            for offset in 0..4 {
                let lane = start_lane + offset;
                for slot in 0..SLOTS_PER_LANE {
                    inner.lanes[lane].clear_slot(slot);
                    let _ = inner.cmd_tx.push(AudioCommand::ClearSlot { lane, slot });
                }
            }
        }

        let loaded = prepared.len();
        for (lane, slot, meta, audio, waveform) in prepared {
            inner.lanes[lane].set_slot(slot, meta, waveform);
            let _ = inner
                .cmd_tx
                .push(AudioCommand::LoadSlot { lane, slot, audio });
        }
        if loaded > 0 && bank_was_empty {
            adopt_master_tempo_key(&mut inner, track_bpm, track_cam.as_deref());
        }
        self.bump_waveform_rev();
        self.bump_rev();
        Ok(loaded)
    }

    pub fn clear_slot(&self, lane: usize, slot: usize) {
        if lane >= NUM_LANES || slot >= SLOTS_PER_LANE {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        drain_garbage(&mut inner);
        inner.lanes[lane].clear_slot(slot);
        let _ = inner.cmd_tx.push(AudioCommand::ClearSlot { lane, slot });
        self.bump_waveform_rev();
        self.bump_rev();
    }

    /// Clear all loaded slots in a lane (all 8 slots when `page` is `None`, or a single
    /// 4-slot page when `page` is `Some(0)` or `Some(1)`). Returns the number of slots cleared.
    pub fn clear_lane(&self, lane: usize, page: Option<usize>) -> usize {
        if lane >= NUM_LANES {
            return 0;
        }
        let range = match page {
            Some(p) => {
                let start = p.saturating_mul(SLOTS_PER_PAGE);
                if start >= SLOTS_PER_LANE {
                    return 0;
                }
                start..(start + SLOTS_PER_PAGE).min(SLOTS_PER_LANE)
            }
            None => 0..SLOTS_PER_LANE,
        };

        let mut inner = self.inner.lock().unwrap();
        drain_garbage(&mut inner);
        let mut cleared = 0usize;
        for slot in range {
            if inner.lanes[lane].has_slot(slot) {
                cleared += 1;
            }
            inner.lanes[lane].clear_slot(slot);
            let _ = inner.cmd_tx.push(AudioCommand::ClearSlot { lane, slot });
        }
        if cleared > 0 {
            self.bump_waveform_rev();
            self.bump_rev();
        }
        cleared
    }

    /// Clear all loaded slots across all 16 lanes. Returns the total number of slots cleared.
    pub fn clear_all_lanes(&self) -> usize {
        let mut inner = self.inner.lock().unwrap();
        drain_garbage(&mut inner);
        let mut cleared = 0usize;
        for lane in 0..NUM_LANES {
            for slot in 0..SLOTS_PER_LANE {
                if inner.lanes[lane].has_slot(slot) {
                    cleared += 1;
                    inner.lanes[lane].clear_slot(slot);
                    let _ = inner.cmd_tx.push(AudioCommand::ClearSlot { lane, slot });
                }
            }
        }
        if cleared > 0 {
            self.bump_waveform_rev();
            self.bump_rev();
        }
        cleared
    }

    /// Move a loaded sample or MIDI card from `(src_lane, src_slot)` to `(dst_lane, dst_slot)`,
    /// swapping if the destination slot is already occupied. Returns `Ok(true)` if swapped, `Ok(false)` if moved or no-op.
    pub fn move_or_swap_slot(
        &self,
        src_lane: usize,
        src_slot: usize,
        dst_lane: usize,
        dst_slot: usize,
    ) -> Result<bool> {
        if src_lane >= NUM_LANES || dst_lane >= NUM_LANES {
            return Err(anyhow!(
                "Invalid lane index (src={src_lane}, dst={dst_lane}, expected 0..{NUM_LANES})"
            ));
        }
        if src_slot >= SLOTS_PER_LANE || dst_slot >= SLOTS_PER_LANE {
            return Err(anyhow!(
                "Invalid slot index (src={src_slot}, dst={dst_slot}, expected 0..{SLOTS_PER_LANE})"
            ));
        }
        if src_lane == dst_lane && src_slot == dst_slot {
            return Ok(false);
        }

        let mut inner = self.inner.lock().unwrap();
        drain_garbage(&mut inner);

        if !inner.lanes[src_lane].has_slot(src_slot) {
            return Ok(false);
        }

        let mut src_meta = inner.lanes[src_lane].slots[src_slot].take();
        let src_wf = std::mem::take(&mut inner.lanes[src_lane].slot_waveforms[src_slot]);
        let src_midi = inner.lanes[src_lane].midi_slots[src_slot].take();
        let src_midi_plugin = inner.lanes[src_lane].midi_plugins[src_slot].take();

        let mut dst_meta = inner.lanes[dst_lane].slots[dst_slot].take();
        let dst_wf = std::mem::take(&mut inner.lanes[dst_lane].slot_waveforms[dst_slot]);
        let dst_midi = inner.lanes[dst_lane].midi_slots[dst_slot].take();
        let dst_midi_plugin = inner.lanes[dst_lane].midi_plugins[dst_slot].take();

        let swapped = dst_meta.is_some() || dst_midi.is_some();

        if let Some(m) = &mut src_meta {
            m.slot_order = dst_slot;
        }
        if let Some(m) = &mut dst_meta {
            m.slot_order = src_slot;
        }

        inner.lanes[dst_lane].slots[dst_slot] = src_meta;
        inner.lanes[dst_lane].slot_waveforms[dst_slot] = src_wf;
        inner.lanes[dst_lane].midi_slots[dst_slot] = src_midi;
        inner.lanes[dst_lane].midi_plugins[dst_slot] = src_midi_plugin;

        inner.lanes[src_lane].slots[src_slot] = dst_meta;
        inner.lanes[src_lane].slot_waveforms[src_slot] = dst_wf;
        inner.lanes[src_lane].midi_slots[src_slot] = dst_midi;
        inner.lanes[src_lane].midi_plugins[src_slot] = dst_midi_plugin;

        let _ = inner.cmd_tx.push(AudioCommand::MoveOrSwapSlot {
            src_lane,
            src_slot,
            dst_lane,
            dst_slot,
        });

        self.bump_waveform_rev();
        self.bump_rev();
        Ok(swapped)
    }

    pub fn trigger_slot(&self, lane: usize, slot: usize) {
        if lane >= NUM_LANES || slot >= SLOTS_PER_LANE {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        drain_garbage(&mut inner);
        if inner.lanes[lane].has_slot(slot) {
            inner.playing = true;
            let _ = inner.cmd_tx.push(AudioCommand::TriggerSlot { lane, slot });
            self.bump_rev();
        }
    }

    pub fn toggle_slot(&self, lane: usize, slot: usize, immediate: bool) {
        if lane >= NUM_LANES || slot >= SLOTS_PER_LANE {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        drain_garbage(&mut inner);
        if inner.lanes[lane].has_slot(slot) {
            inner.playing = true;
            let _ = inner.cmd_tx.push(AudioCommand::ToggleSlot {
                lane,
                slot,
                immediate,
            });
            self.bump_rev();
        }
    }

    pub fn stop_lane(&self, lane: usize, immediate: bool) {
        if lane >= NUM_LANES {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        let _ = inner
            .cmd_tx
            .push(AudioCommand::StopLane { lane, immediate });
        self.bump_rev();
    }

    /// Stop a 4-lane block (`start_lane..start_lane+4`, e.g. from Kontrol F1 Shift+Sync).
    pub fn stop_lane_group(&self, start_lane: usize) {
        let mut inner = self.inner.lock().unwrap();
        for offset in 0..4 {
            let lane = start_lane + offset;
            if lane < NUM_LANES {
                let _ = inner.cmd_tx.push(AudioCommand::StopLane {
                    lane,
                    immediate: true,
                });
            }
        }
        self.bump_rev();
    }

    pub fn stop_all(&self) {
        self.cue_preview_gen.fetch_add(1, Ordering::SeqCst);
        self.track_preview_gen.fetch_add(1, Ordering::SeqCst);
        let mut inner = self.inner.lock().unwrap();
        inner.cue_preview_loop_id = None;
        inner.track_preview_playing = false;
        inner.track_preview_seq = inner.track_preview_seq.wrapping_add(1);
        let seq = inner.track_preview_seq;
        let _ = inner.cmd_tx.push(AudioCommand::StopAll);
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetTrackPreviewPlaying { playing: false, seq });
        self.bump_rev();
    }

    pub fn set_lane_volume(&self, lane: usize, volume: f32) {
        if lane >= NUM_LANES {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        let v = volume.clamp(0.0, 1.0);
        inner.lanes[lane].volume = v;
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetLaneVolume { lane, volume: v });
        self.bump_rev();
    }

    pub fn set_lane_filter(&self, lane: usize, filter: f32) {
        if lane >= NUM_LANES {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        let f = filter.clamp(-1.0, 1.0);
        inner.lanes[lane].filter = f;
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetLaneFilter { lane, filter: f });
        self.bump_rev();
    }

    pub fn set_lane_color_fx(&self, lane: usize, kind: ColorFxKind) {
        if lane >= NUM_LANES {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        inner.lanes[lane].color_fx = kind;
        inner.lanes[lane].superknob_id = None;
        inner.lanes[lane].superknob_stage_kinds.clear();
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetLaneColorFx { lane, kind });
        self.bump_rev();
    }

    /// Assign a compiled Superknob multi-FX macro rack to a lane's 1-knob Color FX slot.
    pub fn set_lane_superknob(&self, lane: usize, preset: &SuperknobPreset) {
        if lane >= NUM_LANES {
            return;
        }
        let clean = preset.clone().sanitized();
        let mut inner = self.inner.lock().unwrap();
        let sr = inner
            .stream
            .as_ref()
            .map(|s| s.sample_rate)
            .unwrap_or(inner.routing.sample_rate)
            .max(8000) as f32;
        let initial_param = inner.lanes[lane].filter;
        let processor = Box::new(SuperknobProcessor::from_preset(&clean, sr, initial_param));
        inner.lanes[lane].superknob_id = Some(clean.id.clone());
        inner.lanes[lane].superknob_stage_kinds =
            clean.stages.iter().map(|s| s.kind).collect();
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetLaneSuperknob { lane, processor });
        self.bump_rev();
    }

    /// Hot-update every lane currently running `preset.id` (used when editing a Superknob live).
    /// Preserves delay/reverb tail buffers when the stage chain topology is unchanged; smoothly
    /// swaps a freshly compiled processor when stages were added, removed, or reordered.
    pub fn update_superknob_live(&self, preset: &SuperknobPreset) {
        let clean = preset.clone().sanitized();
        let mut inner = self.inner.lock().unwrap();
        let sr = inner
            .stream
            .as_ref()
            .map(|s| s.sample_rate)
            .unwrap_or(inner.routing.sample_rate)
            .max(8000) as f32;
        let new_kinds: Vec<crate::superknob::SuperknobModuleKind> =
            clean.stages.iter().map(|s| s.kind).collect();

        let mut needs_config_swap = false;
        for lane in 0..NUM_LANES {
            if inner.lanes[lane].superknob_id.as_deref() != Some(clean.id.as_str()) {
                continue;
            }
            if inner.lanes[lane].superknob_stage_kinds == new_kinds {
                needs_config_swap = true;
            } else {
                let initial_param = inner.lanes[lane].filter;
                let processor =
                    Box::new(SuperknobProcessor::from_preset(&clean, sr, initial_param));
                inner.lanes[lane].superknob_stage_kinds = new_kinds.clone();
                let _ = inner
                    .cmd_tx
                    .push(AudioCommand::SetLaneSuperknob { lane, processor });
            }
        }
        if needs_config_swap {
            let compiled = Arc::new(clean.compile());
            let _ = inner.cmd_tx.push(AudioCommand::UpdateSuperknobConfig {
                preset_id_hash: hash_preset_id(&clean.id),
                compiled,
            });
        }
        self.bump_rev();
    }

    /// Revert any lanes currently using a deleted Superknob back to standard `Filter`.
    pub fn clear_superknob_id(&self, preset_id: &str) {
        let mut inner = self.inner.lock().unwrap();
        let mut changed = false;
        for lane in 0..NUM_LANES {
            if inner.lanes[lane].superknob_id.as_deref() == Some(preset_id) {
                inner.lanes[lane].superknob_id = None;
                inner.lanes[lane].superknob_stage_kinds.clear();
                let kind = inner.lanes[lane].color_fx;
                let _ = inner
                    .cmd_tx
                    .push(AudioCommand::SetLaneColorFx { lane, kind });
                changed = true;
            }
        }
        if changed {
            self.bump_rev();
        }
    }

    pub fn cycle_lane_color_fx(&self, lane: usize) -> Option<ColorFxKind> {
        if lane >= NUM_LANES {
            return None;
        }
        let mut inner = self.inner.lock().unwrap();
        let next = if inner.lanes[lane].superknob_id.is_some() {
            inner.lanes[lane].superknob_id = None;
            inner.lanes[lane].superknob_stage_kinds.clear();
            ColorFxKind::Filter
        } else {
            inner.lanes[lane].color_fx.next()
        };
        inner.lanes[lane].color_fx = next;
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetLaneColorFx { lane, kind: next });
        self.bump_rev();
        Some(next)
    }

    pub fn cycle_lane_group_color_fx(&self, start_lane: usize) -> Option<ColorFxKind> {
        if start_lane >= NUM_LANES {
            return None;
        }
        let mut inner = self.inner.lock().unwrap();
        let next = if inner.lanes[start_lane].superknob_id.is_some() {
            ColorFxKind::Filter
        } else {
            inner.lanes[start_lane].color_fx.next()
        };
        for offset in 0..4usize {
            let Some(lane) = start_lane.checked_add(offset) else {
                break;
            };
            if lane < NUM_LANES {
                inner.lanes[lane].color_fx = next;
                inner.lanes[lane].superknob_id = None;
                inner.lanes[lane].superknob_stage_kinds.clear();
                let _ = inner
                    .cmd_tx
                    .push(AudioCommand::SetLaneColorFx { lane, kind: next });
            }
        }
        self.bump_rev();
        Some(next)
    }

    pub fn set_lane_mute(&self, lane: usize, muted: bool) {
        if lane >= NUM_LANES {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        inner.lanes[lane].muted = muted;
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetLaneMute { lane, muted });
        self.bump_rev();
    }

    pub fn toggle_lane_mute(&self, lane: usize) -> bool {
        if lane >= NUM_LANES {
            return false;
        }
        let mut inner = self.inner.lock().unwrap();
        let m = !inner.lanes[lane].muted;
        inner.lanes[lane].muted = m;
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetLaneMute { lane, muted: m });
        self.bump_rev();
        m
    }

    pub fn set_lane_cue(&self, lane: usize, cue: bool) {
        if lane >= NUM_LANES {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        inner.lanes[lane].cue = cue;
        let _ = inner.cmd_tx.push(AudioCommand::SetLaneCue { lane, cue });
        self.bump_rev();
    }

    pub fn toggle_lane_cue(&self, lane: usize) -> bool {
        if lane >= NUM_LANES {
            return false;
        }
        let mut inner = self.inner.lock().unwrap();
        let c = !inner.lanes[lane].cue;
        inner.lanes[lane].cue = c;
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetLaneCue { lane, cue: c });
        self.bump_rev();
        c
    }

    pub fn set_lane_label(&self, lane: usize, label: Option<String>) {
        if lane >= NUM_LANES {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        let cleaned = label
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        inner.lanes[lane].label = cleaned;
        self.bump_rev();
    }

    pub fn set_slot_warp_mode(&self, lane: usize, slot: usize, mode: WarpMode) {
        if lane >= NUM_LANES || slot >= SLOTS_PER_LANE {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        if let Some(meta) = inner.lanes[lane].slots[slot].as_mut() {
            meta.warp_mode = mode;
        }
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetSlotWarpMode { lane, slot, mode });
        self.bump_rev();
    }

    pub fn set_slot_semitone_override(&self, lane: usize, slot: usize, semitones: i32) {
        if lane >= NUM_LANES || slot >= SLOTS_PER_LANE {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        let st = semitones.clamp(-24, 24);
        if let Some(meta) = inner.lanes[lane].slots[slot].as_mut() {
            meta.semitone_override = st;
        } else if let Some(midi) = inner.lanes[lane].midi_slots[slot].as_mut() {
            midi.semitone_override = st;
        }
        let _ = inner.cmd_tx.push(AudioCommand::SetSlotSemitoneOverride {
            lane,
            slot,
            semitones: st,
        });
        self.bump_rev();
    }

    pub fn set_slot_key_sync(&self, lane: usize, slot: usize, key_sync: bool) {
        if lane >= NUM_LANES || slot >= SLOTS_PER_LANE {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        if let Some(meta) = inner.lanes[lane].slots[slot].as_mut() {
            meta.key_sync = key_sync;
        } else if let Some(midi) = inner.lanes[lane].midi_slots[slot].as_mut() {
            midi.key_sync = key_sync;
        }
        let _ = inner.cmd_tx.push(AudioCommand::SetSlotKeySync {
            lane,
            slot,
            key_sync,
        });
        self.bump_rev();
    }

    pub fn set_slot_play_mode(&self, lane: usize, slot: usize, play_mode: SamplePlayMode) {
        if lane >= NUM_LANES || slot >= SLOTS_PER_LANE {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        if let Some(meta) = inner.lanes[lane].slots[slot].as_mut() {
            meta.play_mode = play_mode;
        } else if let Some(midi) = inner.lanes[lane].midi_slots[slot].as_mut() {
            midi.play_mode = play_mode;
        }
        let _ = inner.cmd_tx.push(AudioCommand::SetSlotPlayMode {
            lane,
            slot,
            play_mode,
        });
        self.bump_rev();
    }

    pub fn set_slot_quantize_oneshot(&self, lane: usize, slot: usize, quantize_oneshot: bool) {
        if lane >= NUM_LANES || slot >= SLOTS_PER_LANE {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        if let Some(meta) = inner.lanes[lane].slots[slot].as_mut() {
            meta.quantize_oneshot = quantize_oneshot;
        } else if let Some(midi) = inner.lanes[lane].midi_slots[slot].as_mut() {
            midi.quantize_oneshot = quantize_oneshot;
        }
        let _ = inner.cmd_tx.push(AudioCommand::SetSlotQuantizeOneshot {
            lane,
            slot,
            quantize_oneshot,
        });
        self.bump_rev();
    }

    pub fn set_slot_warp_enabled(&self, lane: usize, slot: usize, warp_enabled: bool) {
        if lane >= NUM_LANES || slot >= SLOTS_PER_LANE {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        if let Some(meta) = inner.lanes[lane].slots[slot].as_mut() {
            meta.warp_enabled = warp_enabled;
        }
        let _ = inner.cmd_tx.push(AudioCommand::SetSlotWarpEnabled {
            lane,
            slot,
            warp_enabled,
        });
        self.bump_rev();
    }

    pub fn set_slot_stop_fx(
        &self,
        lane: usize,
        slot: usize,
        stop_fx: StopFxKind,
        stop_fx_beats: f32,
        stop_fx_decay: f32,
    ) {
        if lane >= NUM_LANES || slot >= SLOTS_PER_LANE {
            return;
        }
        let beats = if stop_fx_beats.is_finite() {
            stop_fx_beats.clamp(0.25, 8.0)
        } else {
            default_stop_fx_beats()
        };
        let decay = if stop_fx_decay.is_finite() {
            stop_fx_decay.clamp(0.0, 1.0)
        } else {
            default_stop_fx_decay()
        };
        let mut inner = self.inner.lock().unwrap();
        if let Some(meta) = inner.lanes[lane].slots[slot].as_mut() {
            meta.stop_fx = stop_fx;
            meta.stop_fx_beats = beats;
            meta.stop_fx_decay = decay;
        } else if let Some(midi) = inner.lanes[lane].midi_slots[slot].as_mut() {
            midi.stop_fx = stop_fx;
            midi.stop_fx_beats = beats;
            midi.stop_fx_decay = decay;
        }
        let _ = inner.cmd_tx.push(AudioCommand::SetSlotStopFx {
            lane,
            slot,
            stop_fx,
            stop_fx_beats: beats,
            stop_fx_decay: decay,
        });
        self.bump_rev();
    }

    /// Live-toggle which stems are active on a Sample Bank slot (click-free 6ms ramp for already-running
    /// stems, phase-locked entry for newly enabled stems, plus updated slot waveform).
    pub fn set_slot_active_stems(
        &self,
        lane: usize,
        slot: usize,
        active_stems: Vec<StemType>,
    ) -> Result<Vec<StemType>> {
        if lane >= NUM_LANES || slot >= SLOTS_PER_LANE {
            return Err(anyhow!("Invalid lane/slot ({lane}, {slot})"));
        }

        let mut meta_clone = {
            let inner = self.inner.lock().unwrap();
            inner.lanes[lane].slots[slot]
                .clone()
                .ok_or_else(|| anyhow!("Slot ({lane}, {slot}) is empty"))?
        };

        let has_any_stem_paths = meta_clone.stem_file_paths.iter().any(|p| p.is_some());
        let filtered_requested: Vec<StemType> = if has_any_stem_paths {
            active_stems
                .into_iter()
                .filter(|st| meta_clone.stem_file_paths[st.index()].is_some())
                .collect()
        } else {
            active_stems
        };
        let fallback_primary = if !has_any_stem_paths
            || meta_clone.stem_file_paths[meta_clone.stem_type.index()].is_some()
        {
            meta_clone.stem_type
        } else {
            StemType::ALL
                .into_iter()
                .find(|st| meta_clone.stem_file_paths[st.index()].is_some())
                .unwrap_or(meta_clone.stem_type)
        };
        let canonical = canonicalize_active_stems(fallback_primary, &filtered_requested);
        meta_clone.active_stems = canonical.clone();

        let stem_buffers = decode_meta_stem_buffers(&self.buffer_cache, &meta_clone, false)?;
        let active_stem_mask = stems_to_mask(&canonical);
        let eff_grid = effective_sample_beatgrid(&meta_clone);
        let waveform = compute_slot_waveform_peaks_with_wings(
            &stem_buffers,
            active_stem_mask,
            &eff_grid,
            meta_clone.start_beat,
            meta_clone.end_beat,
            meta_clone.start_sec,
            meta_clone.end_sec,
            meta_clone.intro_beats,
            meta_clone.outro_beats,
            SLOT_WAVEFORM_BINS,
        );

        let mut inner = self.inner.lock().unwrap();
        drain_garbage(&mut inner);
        if let Some(existing) = inner.lanes[lane].slots[slot].as_mut() {
            if existing.loop_id != meta_clone.loop_id {
                return Ok(existing.active_stems.clone());
            }
            existing.active_stems = canonical.clone();
        } else {
            return Ok(canonical);
        }
        inner.lanes[lane].slot_waveforms[slot] = waveform;
        let _ = inner.cmd_tx.push(AudioCommand::SetSlotActiveStems {
            lane,
            slot,
            active_stem_mask,
            stem_buffers,
        });
        self.bump_waveform_rev();
        self.bump_rev();
        Ok(canonical)
    }

    pub fn set_fx_unit_enabled(&self, unit: usize, enabled: bool) {
        if unit >= 4 {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        inner.fx_units[unit].enabled = enabled;
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetFxUnitEnabled { unit, enabled });
        self.bump_rev();
    }

    pub fn set_fx_unit_kind(&self, unit: usize, kind: BeatFxKind) {
        if unit >= 4 {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        if let Some(old_plugin) = inner.fx_plugin_handles[unit].take() {
            old_plugin.close_editor();
            inner.fx_units[unit].plugin = None;
            let _ = inner.cmd_tx.push(AudioCommand::SetFxPlugin {
                unit,
                plugin: None,
            });
        }
        inner.fx_units[unit].kind = kind;
        let _ = inner.cmd_tx.push(AudioCommand::SetFxUnitKind { unit, kind });
        self.bump_rev();
    }

    pub fn set_fx_unit_wet(&self, unit: usize, wet: f32) {
        if unit >= 4 {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        let w = wet.clamp(0.0, 1.0);
        inner.fx_units[unit].wet = w;
        let _ = inner.cmd_tx.push(AudioCommand::SetFxUnitWet { unit, wet: w });
        self.bump_rev();
    }

    pub fn set_fx_unit_param(&self, unit: usize, param: f32) {
        if unit >= 4 {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        let p = param.clamp(0.0, 1.0);
        inner.fx_units[unit].param = p;
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetFxUnitParam { unit, param: p });
        self.bump_rev();
    }

    pub fn set_fx_unit_beat_div(&self, unit: usize, beat_div: BeatDivision) {
        if unit >= 4 {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        inner.fx_units[unit].beat_div = beat_div;
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetFxUnitBeatDiv { unit, beat_div });
        self.bump_rev();
    }

    pub fn set_fx_unit_routing(&self, unit: usize, lane_mask: u16, master: bool) {
        if unit >= 4 {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        inner.fx_units[unit].lane_mask = lane_mask;
        inner.fx_units[unit].master = master;
        let _ = inner.cmd_tx.push(AudioCommand::SetFxUnitRouting {
            unit,
            lane_mask,
            master,
        });
        self.bump_rev();
    }

    pub fn toggle_fx_unit_enabled(&self, unit: usize) -> bool {
        if unit >= 4 {
            return false;
        }
        let mut inner = self.inner.lock().unwrap();
        let enabled = !inner.fx_units[unit].enabled;
        inner.fx_units[unit].enabled = enabled;
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetFxUnitEnabled { unit, enabled });
        self.bump_rev();
        enabled
    }

    pub fn cycle_fx_unit_kind(&self, unit: usize) -> Option<BeatFxKind> {
        if unit >= 4 {
            return None;
        }
        let mut inner = self.inner.lock().unwrap();
        let kind = inner.fx_units[unit].kind.next();
        inner.fx_units[unit].kind = kind;
        let _ = inner.cmd_tx.push(AudioCommand::SetFxUnitKind { unit, kind });
        self.bump_rev();
        Some(kind)
    }

    pub fn next_fx_unit_beat_div(&self, unit: usize) -> Option<BeatDivision> {
        if unit >= 4 {
            return None;
        }
        let mut inner = self.inner.lock().unwrap();
        let beat_div = inner.fx_units[unit].beat_div.next();
        inner.fx_units[unit].beat_div = beat_div;
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetFxUnitBeatDiv { unit, beat_div });
        self.bump_rev();
        Some(beat_div)
    }

    pub fn prev_fx_unit_beat_div(&self, unit: usize) -> Option<BeatDivision> {
        if unit >= 4 {
            return None;
        }
        let mut inner = self.inner.lock().unwrap();
        let beat_div = inner.fx_units[unit].beat_div.prev();
        inner.fx_units[unit].beat_div = beat_div;
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetFxUnitBeatDiv { unit, beat_div });
        self.bump_rev();
        Some(beat_div)
    }

    // -------------------------------------------------------------------------
    // Live AU & VST3 Plugin Hosting (FX Rack Units + Instrument Lanes)
    // -------------------------------------------------------------------------

    /// Discover installed AU (AUv2/AUv3) and VST3 plugins (cached until `refresh == true`).
    pub fn list_plugins(&self, refresh: bool) -> Vec<PluginDescriptor> {
        if !refresh {
            let inner = self.inner.lock().unwrap();
            if let Some(ref cached) = inner.plugin_catalog {
                return cached.clone();
            }
        }
        let scanned = scan_all_plugins();
        let mut inner = self.inner.lock().unwrap();
        inner.plugin_catalog = Some(scanned.clone());
        scanned
    }

    fn resolve_plugin_descriptor(&self, plugin_id: &str) -> Result<PluginDescriptor> {
        let catalog = self.list_plugins(false);
        if let Some(found) = catalog.into_iter().find(|p| p.id == plugin_id) {
            return Ok(found);
        }
        let fresh = self.list_plugins(true);
        fresh
            .into_iter()
            .find(|p| p.id == plugin_id)
            .ok_or_else(|| anyhow!("Plugin not found: {plugin_id}"))
    }

    /// Load an AU or VST3 Effect plugin into FX Rack unit `0..4`.
    pub fn load_fx_plugin(&self, unit: usize, plugin_id: &str) -> Result<PluginSlotSnapshot> {
        if unit >= 4 {
            return Err(anyhow!("FX unit index out of range: {unit}"));
        }
        let desc = self.resolve_plugin_descriptor(plugin_id)?;
        if desc.category != PluginCategory::Effect {
            return Err(anyhow!(
                "'{}' is an Instrument plugin — load it into an Instrument Lane instead",
                desc.name
            ));
        }
        let sr = {
            let inner = self.inner.lock().unwrap();
            inner.routing.sample_rate.max(44100)
        };
        let handle = PluginHandle::instantiate(desc, sr, MAX_CALLBACK_FRAMES as u32)?;
        let snap = handle.snapshot();

        let old = {
            let mut inner = self.inner.lock().unwrap();
            drain_garbage(&mut inner);
            let old = inner.fx_plugin_handles[unit].take();
            inner.fx_plugin_handles[unit] = Some(Arc::clone(&handle));
            inner.fx_units[unit].plugin = Some(snap.clone());
            inner.fx_units[unit].enabled = true;
            inner.fx_units[unit].wet = 1.0;
            let _ = inner.cmd_tx.push(AudioCommand::SetFxUnitWet { unit, wet: 1.0 });
            let _ = inner.cmd_tx.push(AudioCommand::SetFxUnitEnabled {
                unit,
                enabled: true,
            });
            let _ = inner.cmd_tx.push(AudioCommand::SetFxPlugin {
                unit,
                plugin: Some(handle),
            });
            old
        };
        if let Some(old) = old {
            old.close_editor();
        }
        self.bump_rev();
        Ok(snap)
    }

    pub fn unload_fx_plugin(&self, unit: usize) {
        if unit >= 4 {
            return;
        }
        let old = {
            let mut inner = self.inner.lock().unwrap();
            let old = inner.fx_plugin_handles[unit].take();
            inner.fx_units[unit].plugin = None;
            let _ = inner.cmd_tx.push(AudioCommand::SetFxPlugin {
                unit,
                plugin: None,
            });
            drain_garbage(&mut inner);
            old
        };
        if let Some(old) = old {
            old.close_editor();
        }
        self.bump_rev();
    }

    pub fn open_fx_plugin_editor(&self, unit: usize) -> Result<()> {
        if unit >= 4 {
            return Err(anyhow!("FX unit index out of range: {unit}"));
        }
        let handle = {
            let inner = self.inner.lock().unwrap();
            inner.fx_plugin_handles[unit]
                .as_ref()
                .cloned()
                .ok_or_else(|| anyhow!("No plugin loaded in FX unit {}", unit + 1))?
        };
        let label = ['A', 'B', 'C', 'D'].get(unit).copied().unwrap_or('?');
        let title = format!("FX {label} · {}", handle.descriptor.name);
        handle.open_editor(&title)?;
        self.bump_rev();
        Ok(())
    }

    pub fn close_fx_plugin_editor(&self, unit: usize) {
        if unit >= 4 {
            return;
        }
        let handle = {
            let inner = self.inner.lock().unwrap();
            inner.fx_plugin_handles[unit].as_ref().cloned()
        };
        if let Some(h) = handle {
            h.close_editor();
            self.bump_rev();
        }
    }

    pub fn get_fx_plugin_params(&self, unit: usize) -> Vec<PluginParamInfo> {
        if unit >= 4 {
            return Vec::new();
        }
        let handle = {
            let inner = self.inner.lock().unwrap();
            inner.fx_plugin_handles[unit].as_ref().cloned()
        };
        handle.map(|h| h.list_parameters()).unwrap_or_default()
    }

    pub fn set_fx_plugin_param(&self, unit: usize, param_id: u64, value: f32) -> Result<()> {
        if unit >= 4 {
            return Err(anyhow!("FX unit index out of range: {unit}"));
        }
        let handle = {
            let inner = self.inner.lock().unwrap();
            inner.fx_plugin_handles[unit]
                .as_ref()
                .cloned()
                .ok_or_else(|| anyhow!("No plugin loaded in FX unit {}", unit + 1))?
        };
        handle.set_parameter(param_id, value)
    }

    /// Switch a lane (`0..16`) between `Sample` pad mode and `Instrument` live plugin mode.
    pub fn set_lane_mode(&self, lane: usize, mode: LaneMode) {
        if lane >= NUM_LANES {
            return;
        }
        let editor_to_close = {
            let mut inner = self.inner.lock().unwrap();
            if inner.lanes[lane].mode == mode {
                return;
            }
            inner.lanes[lane].mode = mode;
            let _ = inner
                .cmd_tx
                .push(AudioCommand::SetLaneMode { lane, mode });
            if mode == LaneMode::Sample {
                inner.lanes[lane].instrument_handle.as_ref().cloned()
            } else {
                None
            }
        };
        if let Some(handle) = editor_to_close {
            handle.close_editor();
        }
        self.bump_rev();
    }

    /// Load an AU or VST3 Instrument plugin onto a lane (`0..16`) and switch it to `Instrument` mode.
    pub fn load_lane_instrument(
        &self,
        lane: usize,
        plugin_id: &str,
    ) -> Result<PluginSlotSnapshot> {
        if lane >= NUM_LANES {
            return Err(anyhow!("Lane index out of range: {lane}"));
        }
        let desc = self.resolve_plugin_descriptor(plugin_id)?;
        if desc.category != PluginCategory::Instrument {
            return Err(anyhow!(
                "'{}' is an Effect plugin — load it into FX A/B/C instead",
                desc.name
            ));
        }
        let sr = {
            let inner = self.inner.lock().unwrap();
            inner.routing.sample_rate.max(44100)
        };
        let handle = PluginHandle::instantiate(desc, sr, MAX_CALLBACK_FRAMES as u32)?;
        let snap = handle.snapshot();

        let old = {
            let mut inner = self.inner.lock().unwrap();
            drain_garbage(&mut inner);
            let old = inner.lanes[lane].instrument_handle.take();
            inner.lanes[lane].mode = LaneMode::Instrument;
            inner.lanes[lane].instrument_enabled = true;
            inner.lanes[lane].instrument_handle = Some(Arc::clone(&handle));
            let _ = inner.cmd_tx.push(AudioCommand::SetLaneMode {
                lane,
                mode: LaneMode::Instrument,
            });
            let _ = inner.cmd_tx.push(AudioCommand::SetLaneInstrumentEnabled {
                lane,
                enabled: true,
            });
            let _ = inner.cmd_tx.push(AudioCommand::SetLaneInstrument {
                lane,
                plugin: Some(handle),
            });
            old
        };
        if let Some(old) = old {
            old.close_editor();
        }
        self.bump_rev();
        Ok(snap)
    }

    pub fn unload_lane_instrument(&self, lane: usize) {
        if lane >= NUM_LANES {
            return;
        }
        let old = {
            let mut inner = self.inner.lock().unwrap();
            let old = inner.lanes[lane].instrument_handle.take();
            let _ = inner.cmd_tx.push(AudioCommand::SetLaneInstrument {
                lane,
                plugin: None,
            });
            drain_garbage(&mut inner);
            old
        };
        if let Some(old) = old {
            old.close_editor();
        }
        self.bump_rev();
    }

    pub fn open_lane_instrument_editor(&self, lane: usize) -> Result<()> {
        if lane >= NUM_LANES {
            return Err(anyhow!("Lane index out of range: {lane}"));
        }
        let handle = {
            let inner = self.inner.lock().unwrap();
            inner.lanes[lane]
                .instrument_handle
                .as_ref()
                .cloned()
                .ok_or_else(|| anyhow!("No instrument loaded on Lane {}", lane + 1))?
        };
        let title = format!("Lane {} · {}", lane + 1, handle.descriptor.name);
        handle.open_editor(&title)?;
        self.bump_rev();
        Ok(())
    }

    pub fn close_lane_instrument_editor(&self, lane: usize) {
        if lane >= NUM_LANES {
            return;
        }
        let handle = {
            let inner = self.inner.lock().unwrap();
            inner.lanes[lane].instrument_handle.as_ref().cloned()
        };
        if let Some(h) = handle {
            h.close_editor();
            self.bump_rev();
        }
    }

    pub fn set_lane_instrument_enabled(&self, lane: usize, enabled: bool) {
        if lane >= NUM_LANES {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        inner.lanes[lane].instrument_enabled = enabled;
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetLaneInstrumentEnabled { lane, enabled });
        self.bump_rev();
    }

    pub fn send_lane_midi(&self, lane: usize, event: PluginMidiEvent) {
        if lane >= NUM_LANES {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SendLaneMidi { lane, event });
    }

    /// Forward an incoming hardware MIDI event (NoteOn/NoteOff/CC) to all enabled Instrument Lanes.
    pub fn broadcast_midi_to_instrument_lanes(&self, status: u8, data1: u8, data2: u8) {
        let mut inner = self.inner.lock().unwrap();
        let event = PluginMidiEvent::new(0, status, data1, data2);
        for lane in 0..NUM_LANES {
            if inner.lanes[lane].mode == LaneMode::Instrument
                && inner.lanes[lane].instrument_enabled
                && inner.lanes[lane].instrument_handle.is_some()
            {
                let _ = inner
                    .cmd_tx
                    .push(AudioCommand::SendLaneMidi { lane, event });
            }
        }
    }

    pub fn get_lane_instrument_params(&self, lane: usize) -> Vec<PluginParamInfo> {
        if lane >= NUM_LANES {
            return Vec::new();
        }
        let handle = {
            let inner = self.inner.lock().unwrap();
            inner.lanes[lane].instrument_handle.as_ref().cloned()
        };
        handle.map(|h| h.list_parameters()).unwrap_or_default()
    }

    pub fn set_lane_instrument_param(
        &self,
        lane: usize,
        param_id: u64,
        value: f32,
    ) -> Result<()> {
        if lane >= NUM_LANES {
            return Err(anyhow!("Lane index out of range: {lane}"));
        }
        let handle = {
            let inner = self.inner.lock().unwrap();
            inner.lanes[lane]
                .instrument_handle
                .as_ref()
                .cloned()
                .ok_or_else(|| anyhow!("No instrument loaded on Lane {}", lane + 1))?
        };
        handle.set_parameter(param_id, value)
    }

    // =========================================================================
    // Loopable MIDI Cards (Sample Bank slots alongside Audio Samples)
    // =========================================================================

    pub fn list_builtin_instruments(&self) -> Vec<BuiltInInstrumentInfo> {
        list_builtin_instruments()
    }

    fn instantiate_midi_instrument_plugin(
        &self,
        instrument_id: &str,
        instrument_format: &str,
        plugin_state_b64: Option<&str>,
    ) -> Result<(BuiltInPreset, Option<Arc<PluginHandle>>)> {
        if instrument_format == "sampler" || instrument_id.starts_with("sample:") {
            return Ok((BuiltInPreset::PolySynth, None));
        }
        if let Some(preset) = BuiltInPreset::from_instrument_id(instrument_id) {
            return Ok((preset, None));
        }
        let plugins = self.list_plugins(false);
        let desc = plugins
            .into_iter()
            .find(|p| p.id == instrument_id)
            .or_else(|| {
                self.list_plugins(true)
                    .into_iter()
                    .find(|p| p.id == instrument_id)
            });
        let Some(desc) = desc else {
            return Err(anyhow!("Instrument plugin not found: {instrument_id}"));
        };
        if desc.category != PluginCategory::Instrument {
            return Err(anyhow!("Plugin '{}' is not an Instrument plugin", desc.name));
        }
        let sample_rate = self.inner.lock().unwrap().routing.sample_rate.max(44100);
        let handle = PluginHandle::instantiate(desc, sample_rate, MAX_CALLBACK_FRAMES as u32)?;
        if let Some(b64) = plugin_state_b64 {
            if !b64.trim().is_empty() {
                let _ = handle.set_state_base64(b64);
            }
        }
        Ok((BuiltInPreset::PolySynth, Some(handle)))
    }

    fn build_loaded_slot_midi(
        meta: &MidiSlotMeta,
        builtin_preset: BuiltInPreset,
        plugin: Option<Arc<PluginHandle>>,
    ) -> LoadedSlotMidi {
        let (camelot_bytes, camelot_len) =
            LoadedSlotAudio::encode_camelot(meta.camelot_key.as_deref());
        let is_sampler =
            meta.instrument_format == "sampler" || meta.instrument_id.starts_with("sample:");
        LoadedSlotMidi {
            pattern: Arc::new(meta.pattern.clone().normalized()),
            builtin_preset,
            plugin,
            sampler_buffer: if is_sampler {
                meta.sampler_buffer.clone()
            } else {
                None
            },
            sampler_config: meta.sampler_config(),
            is_drum_kit: meta.is_drum_kit || (!is_sampler && builtin_preset.is_drum_kit()),
            camelot_bytes,
            camelot_len,
            key_sync: meta.key_sync,
            semitone_override: meta.semitone_override.clamp(-24, 24),
            play_mode: meta.play_mode,
            quantize_oneshot: meta.quantize_oneshot,
            stop_fx: meta.stop_fx,
            stop_fx_beats: meta.stop_fx_beats.clamp(0.25, 8.0),
            stop_fx_decay: meta.stop_fx_decay.clamp(0.0, 1.0),
        }
    }

    /// Load a loopable MIDI Card into `(lane, slot)`, instantiating its AU/VST3 instrument (if any)
    /// off the audio thread and swapping it cleanly into CoreAudio.
    pub fn load_midi_into_slot(
        &self,
        lane: usize,
        slot: usize,
        mut meta: MidiSlotMeta,
    ) -> Result<()> {
        if lane >= NUM_LANES {
            return Err(anyhow!("Invalid lane index {lane} (expected 0..{NUM_LANES})"));
        }
        if slot >= SLOTS_PER_LANE {
            return Err(anyhow!(
                "Invalid slot index {slot} (expected 0..{SLOTS_PER_LANE})"
            ));
        }
        meta.pattern = meta.pattern.normalized();

        let (builtin_preset, plugin) = match self.instantiate_midi_instrument_plugin(
            &meta.instrument_id,
            &meta.instrument_format,
            meta.plugin_state_b64.as_deref(),
        ) {
            Ok(pair) => pair,
            Err(err) => {
                // Graceful fallback to Warm Poly Synth if a saved AU/VST3 plugin is unavailable
                if !meta.instrument_id.starts_with("builtin:") {
                    eprintln!(
                        "MIDI Card '{}' plugin '{}' unavailable ({err}); falling back to Warm Poly Synth",
                        meta.label, meta.instrument_id
                    );
                    (BuiltInPreset::PolySynth, None)
                } else {
                    return Err(err);
                }
            }
        };

        let rt_midi = Self::build_loaded_slot_midi(&meta, builtin_preset, plugin.clone());

        let mut inner = self.inner.lock().unwrap();
        drain_garbage(&mut inner);
        inner.lanes[lane].set_midi_slot(slot, meta, plugin);
        let _ = inner.cmd_tx.push(AudioCommand::LoadMidiSlot {
            lane,
            slot,
            midi: rt_midi,
        });
        self.bump_waveform_rev();
        self.bump_rev();
        Ok(())
    }

    /// Live-refresh every loaded Sample Bank slot holding `meta.clip_id` (plus active MIDI preview!).
    /// Reuses existing live AU/VST3 `PluginHandle` instances when `instrument_id` hasn't changed so
    /// editing MIDI notes NEVER reloads plugins or closes floating plugin windows!
    pub fn refresh_midi_clip_if_loaded(&self, mut meta: MidiSlotMeta) -> Result<bool> {
        meta.pattern = meta.pattern.normalized();
        let targets: Vec<(usize, usize, Option<Arc<PluginHandle>>)> = {
            let inner = self.inner.lock().unwrap();
            let mut found = Vec::new();
            for lane in 0..NUM_LANES {
                for slot in 0..SLOTS_PER_LANE {
                    if let Some(existing) = &inner.lanes[lane].midi_slots[slot] {
                        if existing.clip_id == meta.clip_id {
                            let reused = if existing.instrument_id == meta.instrument_id {
                                inner.lanes[lane].midi_plugins[slot].clone()
                            } else {
                                None
                            };
                            found.push((lane, slot, reused));
                        }
                    }
                }
            }
            found
        };

        // Also live-update active MIDI preview if auditioning this clip!
        {
            let mut inner = self.inner.lock().unwrap();
            if inner.cue_preview_loop_id.as_deref() == Some(meta.clip_id.as_str()) {
                let transpose = if meta.is_drum_kit {
                    0
                } else {
                    compute_key_sync_for_slot_stem(
                        StemType::Instrumental,
                        false,
                        meta.camelot_key.as_deref(),
                        &inner.master_camelot,
                        meta.key_sync,
                        meta.semitone_override,
                        inner.allow_adjacent_key,
                    )
                    .total_semitones
                };
                let is_sampler = meta.instrument_format == "sampler"
                    || meta.instrument_id.starts_with("sample:");
                let _ = inner.cmd_tx.push(AudioCommand::UpdateMidiPreviewPattern {
                    pattern: Arc::new(meta.pattern.clone()),
                    sampler_buffer: if is_sampler {
                        meta.sampler_buffer.clone()
                    } else {
                        None
                    },
                    sampler_config: meta.sampler_config(),
                    transpose,
                    one_shot: matches!(meta.play_mode, SamplePlayMode::OneShot),
                });
            }
        }

        if targets.is_empty() {
            return Ok(false);
        }

        let mut prepared = Vec::with_capacity(targets.len());
        for (lane, slot, reused_plugin) in targets {
            let (builtin_preset, plugin) = if let Some(handle) = reused_plugin {
                (BuiltInPreset::PolySynth, Some(handle))
            } else {
                self.instantiate_midi_instrument_plugin(
                    &meta.instrument_id,
                    &meta.instrument_format,
                    meta.plugin_state_b64.as_deref(),
                )?
            };
            let rt_midi = Self::build_loaded_slot_midi(&meta, builtin_preset, plugin.clone());
            prepared.push((lane, slot, plugin, rt_midi));
        }

        let mut inner = self.inner.lock().unwrap();
        drain_garbage(&mut inner);
        for (lane, slot, plugin, rt_midi) in prepared {
            inner.lanes[lane].set_midi_slot(slot, meta.clone(), plugin);
            let _ = inner.cmd_tx.push(AudioCommand::RefreshMidiSlot {
                lane,
                slot,
                midi: rt_midi,
            });
        }
        self.bump_waveform_rev();
        self.bump_rev();
        Ok(true)
    }

    pub fn open_slot_midi_plugin_editor(&self, lane: usize, slot: usize) -> Result<()> {
        if lane >= NUM_LANES || slot >= SLOTS_PER_LANE {
            return Err(anyhow!("Slot out of range"));
        }
        let (handle, title) = {
            let inner = self.inner.lock().unwrap();
            let h = inner.lanes[lane].midi_plugins[slot]
                .as_ref()
                .cloned()
                .ok_or_else(|| anyhow!("No AU/VST3 instrument loaded on this MIDI card"))?;
            let card_label = inner.lanes[lane].midi_slots[slot]
                .as_ref()
                .map(|m| m.label.as_str())
                .unwrap_or("MIDI Card");
            let title = format!("{} — {} (L{})", h.descriptor.name, card_label, lane + 1);
            (h, title)
        };
        handle.open_editor(&title)?;
        self.bump_rev();
        Ok(())
    }

    pub fn close_slot_midi_plugin_editor(&self, lane: usize, slot: usize) {
        if lane >= NUM_LANES || slot >= SLOTS_PER_LANE {
            return;
        }
        let handle = {
            let inner = self.inner.lock().unwrap();
            inner.lanes[lane].midi_plugins[slot].as_ref().cloned()
        };
        if let Some(h) = handle {
            h.close_editor();
            self.bump_rev();
        }
    }

    pub fn capture_slot_midi_plugin_state(&self, lane: usize, slot: usize) -> Option<String> {
        if lane >= NUM_LANES || slot >= SLOTS_PER_LANE {
            return None;
        }
        let handle = {
            let inner = self.inner.lock().unwrap();
            inner.lanes[lane].midi_plugins[slot].as_ref().cloned()
        }?;
        handle.get_state_base64().ok()
    }

    /// Audition a single MIDI note (NoteOn / NoteOff) from the MIDI Editor piano keyboard or note click.
    pub fn audition_midi_note(
        &self,
        lane_slot_hint: Option<(usize, usize)>,
        instrument_id: &str,
        pitch: u8,
        velocity: u8,
        note_on: bool,
        sampler_buffer: Option<Arc<StereoBuffer>>,
        sampler_config: SamplerConfig,
    ) {
        let ev = if note_on {
            PluginMidiEvent::note_on(0, pitch, velocity.clamp(1, 127))
        } else {
            PluginMidiEvent::note_off(0, pitch)
        };

        // If the MIDI card is loaded in a Sample Bank slot and matches `instrument_id`, audition
        // directly through that slot's live instrument (critical for AU/VST3 & loaded samplers!).
        if let Some((lane, slot)) = lane_slot_hint {
            if lane < NUM_LANES && slot < SLOTS_PER_LANE {
                let mut inner = self.inner.lock().unwrap();
                if let Some(existing) = &inner.lanes[lane].midi_slots[slot] {
                    if existing.instrument_id == instrument_id {
                        let _ = inner.cmd_tx.push(AudioCommand::AuditionSlotMidi {
                            lane,
                            slot,
                            event: ev,
                        });
                        return;
                    }
                }
            }
        }

        let preset = BuiltInPreset::from_instrument_id(instrument_id)
            .unwrap_or(BuiltInPreset::PolySynth);
        let mut inner = self.inner.lock().unwrap();
        let _ = inner.cmd_tx.push(AudioCommand::AuditionPreviewMidi {
            builtin_preset: preset,
            plugin: None,
            sampler_buffer,
            sampler_config,
            event: ev,
        });
    }

    /// Start looping MIDI preview in the Cue preview bus (for MIDI Editor or Slot Picker audition).
    pub fn start_midi_preview(
        &self,
        mut meta: MidiSlotMeta,
        lane_slot_hint: Option<(usize, usize)>,
    ) -> Result<()> {
        meta.pattern = meta.pattern.normalized();

        let is_sampler =
            meta.instrument_format == "sampler" || meta.instrument_id.starts_with("sample:");
        let (builtin_preset, plugin) = if is_sampler {
            (BuiltInPreset::PolySynth, None)
        } else if let Some(p) = BuiltInPreset::from_instrument_id(&meta.instrument_id) {
            (p, None)
        } else {
            let _ = lane_slot_hint;
            match self.instantiate_midi_instrument_plugin(
                &meta.instrument_id,
                &meta.instrument_format,
                meta.plugin_state_b64.as_deref(),
            ) {
                Ok(pair) => pair,
                Err(_) => (BuiltInPreset::PolySynth, None),
            }
        };

        let mut inner = self.inner.lock().unwrap();
        drain_garbage(&mut inner);
        self.cue_preview_gen.fetch_add(1, Ordering::SeqCst);
        self.track_preview_gen.fetch_add(1, Ordering::SeqCst);
        inner.cue_preview_seq = inner.cue_preview_seq.wrapping_add(1);
        let seq = inner.cue_preview_seq;
        inner.cue_preview_loop_id = Some(meta.clip_id.clone());
        inner.cue_preview_loaded_mask = 0;
        inner.cue_preview_position_sec = 0.0;
        inner.track_preview_playing = false;

        let transpose = if meta.is_drum_kit || (!is_sampler && builtin_preset.is_drum_kit()) {
            0
        } else {
            compute_key_sync_for_slot_stem(
                StemType::Instrumental,
                false,
                meta.camelot_key.as_deref(),
                &inner.master_camelot,
                meta.key_sync,
                meta.semitone_override,
                inner.allow_adjacent_key,
            )
            .total_semitones
        };

        let sampler_config = meta.sampler_config();
        let sampler_buffer = if is_sampler {
            meta.sampler_buffer.clone()
        } else {
            None
        };

        let _ = inner.cmd_tx.push(AudioCommand::StartMidiPreview {
            pattern: Arc::new(meta.pattern),
            builtin_preset,
            plugin,
            sampler_buffer,
            sampler_config,
            transpose,
            one_shot: matches!(meta.play_mode, SamplePlayMode::OneShot),
            seq,
        });
        self.bump_rev();
        Ok(())
    }

    pub fn stop_midi_preview(&self) {
        self.stop_cue_preview();
    }

    /// Set the global Master Clock BPM (all warped lanes lock directly to this tempo).
    pub fn set_master_bpm(&self, bpm: f64) {
        let mut inner = self.inner.lock().unwrap();
        let b = bpm.clamp(40.0, 240.0);
        inner.master_bpm = b;
        let _ = inner.cmd_tx.push(AudioCommand::SetMasterBpm(b));
        self.bump_rev();
    }

    /// Set the global Master Camelot Key (all key-synced pitched samples follow this key).
    pub fn set_master_camelot(&self, camelot: &str) {
        let mut inner = self.inner.lock().unwrap();
        let clean = camelot.trim().to_ascii_uppercase();
        if clean.is_empty() {
            return;
        }
        let (bytes, len) = encode_camelot_bytes(&clean);
        inner.master_camelot = clean;
        let allow_adjacent = inner.allow_adjacent_key;
        let _ = inner.cmd_tx.push(AudioCommand::SetMasterKey {
            camelot_bytes: bytes,
            camelot_len: len,
            allow_adjacent,
        });
        self.bump_rev();
    }

    pub fn set_quantize(&self, mode: QuantizeMode) {
        let mut inner = self.inner.lock().unwrap();
        inner.quantize = mode;
        let _ = inner.cmd_tx.push(AudioCommand::SetQuantize(mode));
        self.bump_rev();
    }

    pub fn cycle_quantize(&self) -> QuantizeMode {
        let mut inner = self.inner.lock().unwrap();
        let next = inner.quantize.next();
        inner.quantize = next;
        let _ = inner.cmd_tx.push(AudioCommand::SetQuantize(next));
        self.bump_rev();
        next
    }

    pub fn set_playing(&self, playing: bool) {
        let mut inner = self.inner.lock().unwrap();
        inner.playing = playing;
        let _ = inner.cmd_tx.push(AudioCommand::SetPlaying(playing));
        self.bump_rev();
    }

    pub fn toggle_playing(&self) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let playing = !inner.playing;
        inner.playing = playing;
        let _ = inner.cmd_tx.push(AudioCommand::SetPlaying(playing));
        self.bump_rev();
        playing
    }

    /// Pre-listen any library loop in the Headphone Cue bus, optionally beat-synced & key-matched
    /// (`sync_to_master = true` for Performance/Library) or at original pitch & tempo (`false` for Prep).
    /// Uses `AudioBufferCache` (0ms on cache hit!) and generation cancellation so rapid clicks
    /// never stomp each other or restart after `stop_cue_preview`.
    /// When `preload_all_stems` is true (Prep Editor), all available track stems are loaded into
    /// lockstep warpers so `set_cue_preview_stems` toggles stems live with a 6ms ramp & zero restart!
    pub fn start_cue_preview(
        &self,
        mut meta: LoopSlotMeta,
        preload_all_stems: bool,
        sync_to_master: bool,
    ) -> Result<()> {
        let gen = self.cue_preview_gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.track_preview_gen.fetch_add(1, Ordering::SeqCst);
        meta.active_stems = canonicalize_active_stems(meta.stem_type, &meta.active_stems);
        let stem_buffers = decode_meta_stem_buffers(&self.buffer_cache, &meta, preload_all_stems)?;

        if self.cue_preview_gen.load(Ordering::SeqCst) != gen {
            return Ok(());
        }

        let mut loaded_mask = 0u8;
        for stem in StemType::ALL {
            if stem_buffers[stem.index()].is_some() {
                loaded_mask |= stem.bit();
            }
        }
        let eff_grid = Arc::new(effective_sample_beatgrid(&meta));
        let initial_pos_sec = {
            let start_sec = match (meta.start_sec, meta.end_sec) {
                (Some(s), Some(_)) => s.max(0.0),
                _ => eff_grid.beat_time(meta.start_beat),
            };
            if meta.intro_beats.is_finite() && meta.intro_beats > 1e-4 {
                let start_coord = match (meta.start_sec, meta.end_sec) {
                    (Some(s), Some(e)) if s.is_finite() && e.is_finite() && e > s + 0.01 => {
                        eff_grid.beat_at_time(s.max(0.0))
                    }
                    _ => meta.start_beat as f64,
                };
                eff_grid
                    .time_at_beat(start_coord - meta.intro_beats.clamp(0.0, 64.0))
                    .max(0.0)
            } else {
                let pickup_sec = (meta.pickup_ms / 1000.0).clamp(0.0, 0.75);
                (start_sec - pickup_sec).max(0.0)
            }
        };
        let audio = build_loaded_slot_audio(stem_buffers, eff_grid, &meta);
        let mut inner = self.inner.lock().unwrap();
        if self.cue_preview_gen.load(Ordering::SeqCst) != gen {
            return Ok(());
        }
        drain_garbage(&mut inner);
        inner.cue_preview_seq = inner.cue_preview_seq.wrapping_add(1);
        let cue_seq = inner.cue_preview_seq;
        inner.cue_preview_loop_id = Some(meta.loop_id);
        inner.cue_preview_loaded_mask = loaded_mask;
        inner.cue_preview_position_sec = initial_pos_sec;
        self.track_preview_gen.fetch_add(1, Ordering::SeqCst);
        inner.track_preview_playing = false;
        inner.track_preview_seq = inner.track_preview_seq.wrapping_add(1);
        let seq = inner.track_preview_seq;
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetTrackPreviewPlaying { playing: false, seq });
        let _ = inner.cmd_tx.push(AudioCommand::StartCuePreview {
            stem_type: meta.stem_type,
            audio,
            sync_to_master,
            seq: cue_seq,
        });
        self.bump_rev();
        Ok(())
    }

    /// Smoothly toggle active stems on the currently auditioning Cue Preview loop without restarting.
    /// Returns `true` if updated live, or `false` if the requested stems aren't loaded (caller may re-trigger).
    pub fn set_cue_preview_stems(&self, active_stems: &[StemType]) -> bool {
        let mask = stems_to_mask(active_stems);
        if mask == 0 {
            return false;
        }
        let mut inner = self.inner.lock().unwrap();
        if inner.cue_preview_loop_id.is_none() || (mask & !inner.cue_preview_loaded_mask) != 0 {
            return false;
        }
        let _ = inner.cmd_tx.push(AudioCommand::SetCuePreviewStemMask(mask));
        true
    }

    pub fn set_cue_preview_stop_fx(
        &self,
        stop_fx: StopFxKind,
        stop_fx_beats: f32,
        stop_fx_decay: f32,
    ) {
        let beats = if stop_fx_beats.is_finite() {
            stop_fx_beats.clamp(0.25, 8.0)
        } else {
            default_stop_fx_beats()
        };
        let decay = if stop_fx_decay.is_finite() {
            stop_fx_decay.clamp(0.0, 1.0)
        } else {
            default_stop_fx_decay()
        };
        let mut inner = self.inner.lock().unwrap();
        if inner.cue_preview_loop_id.is_some() {
            let _ = inner.cmd_tx.push(AudioCommand::SetCuePreviewStopFx {
                stop_fx,
                stop_fx_beats: beats,
                stop_fx_decay: decay,
            });
        }
    }

    pub fn stop_cue_preview(&self) {
        self.cue_preview_gen.fetch_add(1, Ordering::SeqCst);
        let mut inner = self.inner.lock().unwrap();
        inner.cue_preview_loop_id = None;
        inner.cue_preview_loaded_mask = 0;
        let _ = inner.cmd_tx.push(AudioCommand::StopCuePreview);
        let _ = inner.cmd_tx.push(AudioCommand::StopMidiPreview);
        self.bump_rev();
    }

    /// Musical stop for Cue Preview: arms outro exit if the auditioning loop has an outro
    /// (calling a second time while exiting hard-stops immediately).
    pub fn stop_cue_preview_with_outro(&self) {
        let mut inner = self.inner.lock().unwrap();
        let _ = inner.cmd_tx.push(AudioCommand::StopCuePreviewWithOutro);
        self.bump_rev();
    }

    /// Check whether the given track is already decoded and loaded in the whole-track preview player.
    pub fn is_track_preview_loaded(&self, track_id: &str) -> bool {
        let inner = self.inner.lock().unwrap();
        inner.track_preview_track_id.as_deref() == Some(track_id)
    }

    /// Claim a generation token before decoding track preview audio off-thread so that any
    /// concurrent `stop_track_preview`, `set_track_preview_playing`, `start_cue_preview`, or
    /// newer load request atomically cancels this stale decode before it can start playback.
    pub fn begin_track_preview_request(&self) -> u64 {
        self.track_preview_gen.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Returns `true` if `req_gen` has not been superseded or cancelled yet.
    pub fn is_track_preview_request_current(&self, req_gen: u64) -> bool {
        self.track_preview_gen.load(Ordering::SeqCst) == req_gen
    }

    /// Load a decoded full-track stereo buffer into the Prep Editor whole-track preview player.
    pub fn load_track_preview(
        &self,
        track_id: String,
        buffer: Arc<StereoBuffer>,
        start_sec: f64,
        autoplay: bool,
    ) {
        let req_gen = self.begin_track_preview_request();
        self.load_track_preview_if_current(req_gen, track_id, buffer, start_sec, autoplay);
    }

    /// Load a rendered stereo buffer into the preview player with optional seamless looping
    /// (used by the Sample Editor 4-lane Mini DAW for live timeline auditioning).
    pub fn load_track_preview_looping(
        &self,
        preview_id: String,
        buffer: Arc<StereoBuffer>,
        start_sec: Option<f64>,
        autoplay: bool,
        looping: bool,
    ) {
        let req_gen = self.begin_track_preview_request();
        self.load_track_preview_looping_if_current(
            req_gen, preview_id, buffer, start_sec, autoplay, looping,
        );
    }

    /// Commit a rendered stereo buffer with optional seamless looping only if `req_gen` is still
    /// the latest track-preview request. Sets `looping` atomically inside `LoadTrackPreview` so
    /// there is no two-command race between loading the buffer and enabling looping.
    pub fn load_track_preview_looping_if_current(
        &self,
        req_gen: u64,
        preview_id: String,
        buffer: Arc<StereoBuffer>,
        start_sec: Option<f64>,
        autoplay: bool,
        looping: bool,
    ) -> bool {
        if self.track_preview_gen.load(Ordering::SeqCst) != req_gen {
            return false;
        }
        let duration_sec = buffer.duration_sec();
        let wrap_dur = duration_sec.max(1e-3);
        let mut inner = self.inner.lock().unwrap();
        if self.track_preview_gen.load(Ordering::SeqCst) != req_gen {
            return false;
        }
        let resolved_start = match start_sec {
            Some(s) if s.is_finite() => s.clamp(0.0, duration_sec),
            _ => {
                if inner.track_preview_track_id.as_deref() == Some(preview_id.as_str()) {
                    inner.track_preview_position_sec.rem_euclid(wrap_dur)
                } else {
                    0.0
                }
            }
        };
        drain_garbage(&mut inner);
        inner.track_preview_seq = inner.track_preview_seq.wrapping_add(1);
        let seq = inner.track_preview_seq;
        inner.track_preview_track_id = Some(preview_id);
        inner.track_preview_duration_sec = duration_sec;
        inner.track_preview_position_sec = resolved_start;
        inner.track_preview_playing = autoplay;
        if autoplay {
            self.cue_preview_gen.fetch_add(1, Ordering::SeqCst);
            inner.cue_preview_loop_id = None;
            inner.cue_preview_loaded_mask = 0;
        }
        let _ = inner.cmd_tx.push(AudioCommand::LoadTrackPreview {
            buffer,
            start_sec: resolved_start,
            autoplay,
            looping,
            seq,
        });
        self.bump_rev();
        true
    }

    /// Current playback position (seconds) of the preview player.
    pub fn track_preview_position_sec(&self) -> f64 {
        self.inner.lock().unwrap().track_preview_position_sec
    }

    /// Commit a decoded full-track stereo buffer only if `req_gen` is still the latest track-preview request.
    pub fn load_track_preview_if_current(
        &self,
        req_gen: u64,
        track_id: String,
        buffer: Arc<StereoBuffer>,
        start_sec: f64,
        autoplay: bool,
    ) -> bool {
        let safe_start = if start_sec.is_finite() { start_sec } else { 0.0 };
        self.load_track_preview_looping_if_current(
            req_gen,
            track_id,
            buffer,
            Some(safe_start),
            autoplay,
            false,
        )
    }

    /// Load 3 separated stem buffers into the Prep Editor whole-track preview player with live stem checkboxes.
    pub fn load_track_preview_stems(
        &self,
        track_id: String,
        stems: [Option<Arc<StereoBuffer>>; 3],
        active_stems: &[StemType],
        start_sec: f64,
        autoplay: bool,
    ) {
        let req_gen = self.begin_track_preview_request();
        self.load_track_preview_stems_if_current(
            req_gen,
            track_id,
            stems,
            active_stems,
            start_sec,
            autoplay,
        );
    }

    /// Commit decoded stem buffers only if `req_gen` is still the latest track-preview request.
    pub fn load_track_preview_stems_if_current(
        &self,
        req_gen: u64,
        track_id: String,
        stems: [Option<Arc<StereoBuffer>>; 3],
        active_stems: &[StemType],
        start_sec: f64,
        autoplay: bool,
    ) -> bool {
        if self.track_preview_gen.load(Ordering::SeqCst) != req_gen {
            return false;
        }
        let duration_sec = stems
            .iter()
            .flatten()
            .map(|b| b.duration_sec())
            .fold(0.0_f64, f64::max);
        let clamped_start = start_sec.clamp(0.0, duration_sec);
        let raw_mask = stems_to_mask(active_stems);
        let stem_mask = if raw_mask == 0 { 0b111 } else { raw_mask };

        let mut inner = self.inner.lock().unwrap();
        if self.track_preview_gen.load(Ordering::SeqCst) != req_gen {
            return false;
        }
        drain_garbage(&mut inner);
        inner.track_preview_seq = inner.track_preview_seq.wrapping_add(1);
        let seq = inner.track_preview_seq;
        inner.track_preview_track_id = Some(track_id);
        inner.track_preview_duration_sec = duration_sec;
        inner.track_preview_position_sec = clamped_start;
        inner.track_preview_playing = autoplay;
        if autoplay {
            self.cue_preview_gen.fetch_add(1, Ordering::SeqCst);
            inner.cue_preview_loop_id = None;
            inner.cue_preview_loaded_mask = 0;
        }
        let _ = inner.cmd_tx.push(AudioCommand::LoadTrackPreviewStems {
            stems,
            stem_mask,
            start_sec: clamped_start,
            autoplay,
            seq,
        });
        self.bump_rev();
        true
    }

    /// Smoothly mute/unmute stems on the Prep Editor whole-track preview player in real time (6ms ramp).
    pub fn set_track_preview_stems(&self, active_stems: &[StemType]) {
        let mask = stems_to_mask(active_stems);
        if mask == 0 {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetTrackPreviewStemMask(mask));
    }

    /// Play or pause the currently loaded whole-track preview. Returns `false` if no track is loaded.
    pub fn set_track_preview_playing(&self, playing: bool) -> bool {
        self.track_preview_gen.fetch_add(1, Ordering::SeqCst);
        let mut inner = self.inner.lock().unwrap();
        if inner.track_preview_track_id.is_none() {
            return false;
        }
        drain_telemetry(&mut inner);
        inner.track_preview_seq = inner.track_preview_seq.wrapping_add(1);
        let seq = inner.track_preview_seq;
        if playing {
            let cur_pos = if inner.last_frame.track_preview_seq == seq.wrapping_sub(1) {
                inner.last_frame.track_preview_position_sec
            } else {
                inner.track_preview_position_sec
            };
            if cur_pos >= (inner.track_preview_duration_sec - 0.05).max(0.0) {
                inner.track_preview_position_sec = 0.0;
            } else {
                inner.track_preview_position_sec = cur_pos;
            }
            self.cue_preview_gen.fetch_add(1, Ordering::SeqCst);
            inner.cue_preview_loop_id = None;
        } else if inner.last_frame.track_preview_seq == seq.wrapping_sub(1) {
            inner.track_preview_position_sec = inner.last_frame.track_preview_position_sec;
        }
        inner.track_preview_playing = playing;
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetTrackPreviewPlaying { playing, seq });
        self.bump_rev();
        true
    }

    /// Seek the currently loaded whole-track preview playhead to `position_sec`.
    pub fn seek_track_preview(&self, position_sec: f64) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if inner.track_preview_track_id.is_none() {
            return false;
        }
        let clamped = position_sec.clamp(0.0, inner.track_preview_duration_sec.max(0.0));
        inner.track_preview_seq = inner.track_preview_seq.wrapping_add(1);
        let seq = inner.track_preview_seq;
        inner.track_preview_position_sec = clamped;
        let _ = inner.cmd_tx.push(AudioCommand::SeekTrackPreview {
            position_sec: clamped,
            seq,
        });
        self.bump_rev();
        true
    }

    /// Pause and rewind the whole-track preview playhead back to `0.0`.
    pub fn stop_track_preview(&self) {
        self.track_preview_gen.fetch_add(1, Ordering::SeqCst);
        let mut inner = self.inner.lock().unwrap();
        inner.track_preview_seq = inner.track_preview_seq.wrapping_add(1);
        let seq = inner.track_preview_seq;
        inner.track_preview_playing = false;
        inner.track_preview_position_sec = 0.0;
        let _ = inner.cmd_tx.push(AudioCommand::StopTrackPreview { seq });
        self.bump_rev();
    }

    /// Returns `true` if a live set recording is currently active.
    pub fn is_recording(&self) -> bool {
        self.inner.lock().unwrap().recorder.is_some()
    }

    /// Start lock-free Master WAV or FLAC live set recording.
    pub fn start_recording(&self, output_path: PathBuf, format: RecorderFormat) -> Result<String> {
        let mut inner = self.inner.lock().unwrap();
        if inner.recorder.is_some() {
            return Err(anyhow!("Recording is already active"));
        }
        let sr = inner.routing.sample_rate;
        let (rec, tap) = LiveSetRecorder::start(output_path.clone(), sr, format)?;
        let path_str = output_path.to_string_lossy().to_string();
        inner.recorder = Some(rec);
        inner.last_recording_path = Some(path_str.clone());
        let _ = inner.cmd_tx.push(AudioCommand::AttachRecorderTap(tap));
        self.bump_rev();
        Ok(path_str)
    }

    /// Stop live set recording, finalize file, and return output path.
    pub fn stop_recording(&self) -> Result<Option<String>> {
        let mut inner = self.inner.lock().unwrap();
        let _ = inner.cmd_tx.push(AudioCommand::DetachRecorderTap);
        if let Some(rec) = inner.recorder.take() {
            let p = rec.stop()?;
            let s = p.to_string_lossy().to_string();
            inner.last_recording_path = Some(s.clone());
            self.bump_rev();
            return Ok(Some(s));
        }
        Ok(None)
    }

    /// Capture the active slot indices across all 16 lanes (for Global Mashup Scenes).
    pub fn capture_active_scene(&self) -> [Option<usize>; NUM_LANES] {
        let mut inner = self.inner.lock().unwrap();
        drain_telemetry(&mut inner);
        inner.last_frame.active_slots
    }

    /// Trigger a Global Mashup Scene quantized across all 16 lanes simultaneously!
    pub fn trigger_scene(&self, active_slots: &[Option<usize>; NUM_LANES]) {
        let mut inner = self.inner.lock().unwrap();
        let mut validated = [None; NUM_LANES];
        let mut any_slot = false;
        for lane in 0..NUM_LANES {
            if let Some(slot) = active_slots[lane] {
                if inner.lanes[lane].has_slot(slot) {
                    validated[lane] = Some(slot);
                    any_slot = true;
                }
            }
        }
        if any_slot {
            inner.playing = true;
        }
        let _ = inner
            .cmd_tx
            .push(AudioCommand::TriggerScene { slots: validated });
        self.bump_rev();
    }

    /// Poll structural state & live meters incrementally:
    /// - Returns `Some(EngineTelemetry)` ONLY when structural/control state changed (0 Hz at idle!).
    /// - Returns `Some(LiveMeterFrame)` ONLY when live meter/clock/playhead values changed.
    pub fn poll_updates(
        &self,
        sync: &mut TelemetrySyncState,
        emit_meters: bool,
    ) -> (Option<EngineTelemetry>, Option<LiveMeterFrame>) {
        let mut inner = self.inner.lock().unwrap();
        drain_garbage(&mut inner);
        drain_telemetry(&mut inner);

        let rev = self.structural_rev.load(Ordering::Acquire);
        let wf_rev = self.waveform_rev.load(Ordering::Acquire);
        let f = inner.last_frame;
        let is_rec = inner.recorder.is_some();
        let (tp_playing, tp_pos_sec) = if f.track_preview_seq == inner.track_preview_seq {
            inner.track_preview_playing = f.track_preview_playing;
            inner.track_preview_position_sec = f.track_preview_position_sec;
            (f.track_preview_playing, f.track_preview_position_sec)
        } else {
            (inner.track_preview_playing, inner.track_preview_position_sec)
        };
        let (cue_active, cue_pos_sec) = if inner.cue_preview_loop_id.is_none() {
            (false, 0.0)
        } else if f.cue_preview_seq == inner.cue_preview_seq {
            inner.cue_preview_position_sec = f.cue_preview_position_sec;
            if !f.cue_preview_active {
                inner.cue_preview_loop_id = None;
                inner.cue_preview_loaded_mask = 0;
            }
            (f.cue_preview_active, f.cue_preview_position_sec)
        } else {
            (true, inner.cue_preview_position_sec)
        };

        let cue_exiting = cue_active && f.cue_preview_seq == inner.cue_preview_seq && f.cue_preview_exiting;

        let mut plugin_editor_mask: u32 = 0;
        for u in 0..4 {
            if inner.fx_plugin_handles[u]
                .as_ref()
                .map(|h| h.is_editor_open())
                .unwrap_or(false)
            {
                plugin_editor_mask |= 1u32 << u;
            }
        }
        for lane in 0..NUM_LANES {
            if inner.lanes[lane]
                .instrument_handle
                .as_ref()
                .map(|h| h.is_editor_open())
                .unwrap_or(false)
            {
                plugin_editor_mask |= 1u32 << (4 + lane);
            }
        }

        let structural_key = (
            rev,
            f.active_slots,
            f.queued_slots,
            f.exiting_slots,
            f.tailing_slots,
            cue_active,
            cue_exiting,
            tp_playing,
            is_rec,
            plugin_editor_mask,
        );

        let full_telemetry = if sync.last_structural_key.as_ref() != Some(&structural_key) {
            sync.last_structural_key = Some(structural_key);
            let include_waveforms = sync.last_waveform_rev != Some(wf_rev);
            sync.last_waveform_rev = Some(wf_rev);
            Some(build_telemetry_locked(&mut inner, include_waveforms))
        } else {
            None
        };

        let live_meter = if emit_meters {
            let rec_sec = inner
                .recorder
                .as_ref()
                .map(|r| (r.elapsed_sec() * 2.0).floor() / 2.0)
                .unwrap_or(0.0);
            let cue_pos = if cue_active {
                (cue_pos_sec * 60.0).round() / 60.0
            } else {
                0.0
            };
            let tp_pos = (tp_pos_sec * 60.0).round() / 60.0;
            let frame = LiveMeterFrame {
                playing: inner.playing,
                beat_in_bar: f.beat_in_bar,
                bar_count: f.bar_count,
                recording: is_rec,
                recording_sec: rec_sec,
                master_peak_l: quantize_meter(f.master_peak_l),
                master_peak_r: quantize_meter(f.master_peak_r),
                master_limiter_gr_db: quantize_gr_db(f.master_limiter_gr_db),
                cue_peak_l: quantize_meter(f.cue_peak_l),
                cue_peak_r: quantize_meter(f.cue_peak_r),
                lane_progress: f.lane_progress.map(quantize_progress),
                lane_peak: f.lane_peak.map(quantize_meter),
                cue_preview_position_sec: cue_pos,
                track_preview_playing: tp_playing,
                track_preview_position_sec: tp_pos,
            };
            if sync.last_meter.as_ref() != Some(&frame) {
                sync.last_meter = Some(frame);
                Some(frame)
            } else {
                None
            }
        } else {
            None
        };

        (full_telemetry, live_meter)
    }

    /// Build a complete `EngineTelemetry` snapshot (including slot waveforms) for initial UI sync.
    pub fn telemetry(&self) -> EngineTelemetry {
        let mut inner = self.inner.lock().unwrap();
        drain_garbage(&mut inner);
        drain_telemetry(&mut inner);
        build_telemetry_locked(&mut inner, true)
    }

    /// Build a lightweight `EngineTelemetry` snapshot WITHOUT slot waveform peak arrays
    /// (~10× smaller JSON & zero 128-slot waveform clones; ideal for Kontrol F1 / MIDI LED sync!).
    pub fn telemetry_light(&self) -> EngineTelemetry {
        let mut inner = self.inner.lock().unwrap();
        drain_garbage(&mut inner);
        drain_telemetry(&mut inner);
        build_telemetry_locked(&mut inner, false)
    }
}

#[inline]
fn quantize_meter(v: f32) -> f32 {
    if v < 0.001 {
        0.0
    } else {
        (v * 200.0).round() / 200.0
    }
}

#[inline]
fn quantize_gr_db(v: f32) -> f32 {
    if !v.is_finite() || v < 0.05 {
        0.0
    } else {
        (v.clamp(0.0, 24.0) * 10.0).round() / 10.0
    }
}

#[inline]
fn quantize_progress(v: f32) -> f32 {
    (v.clamp(0.0, 1.0) * 8192.0).floor() / 8192.0
}

fn decode_meta_stem_buffers(
    cache: &AudioBufferCache,
    meta: &LoopSlotMeta,
    decode_all_available: bool,
) -> Result<[Option<Arc<StereoBuffer>>; 3]> {
    let active = canonicalize_active_stems(meta.stem_type, &meta.active_stems);
    let active_mask = stems_to_mask(&active);

    let mut targets: [Option<PathBuf>; 3] = [None, None, None];
    for stem in StemType::ALL {
        let si = stem.index();
        if decode_all_available || (active_mask & stem.bit()) != 0 {
            if let Some(p_str) = meta.stem_file_paths[si].as_deref() {
                targets[si] = Some(PathBuf::from(p_str));
            }
        }
    }
    if targets.iter().all(|t| t.is_none()) && !meta.stem_file_path.is_empty() {
        targets[meta.stem_type.index()] = Some(PathBuf::from(&meta.stem_file_path));
    }

    let clip_offset = meta.clip_offset_sec;
    let decoded: [Option<Arc<StereoBuffer>>; 3] = std::thread::scope(|s| {
        let handles: Vec<_> = targets
            .iter()
            .map(|p_opt| {
                s.spawn(move || {
                    p_opt
                        .as_ref()
                        .and_then(|p| cache.get_or_decode_with_offset(p, clip_offset).ok())
                })
            })
            .collect();
        let mut it = handles.into_iter().map(|h| h.join().ok().flatten());
        [
            it.next().unwrap_or(None),
            it.next().unwrap_or(None),
            it.next().unwrap_or(None),
        ]
    });

    if decoded.iter().all(|b| b.is_none()) {
        return Err(anyhow!(
            "Failed to decode any stem audio for loop {}",
            meta.loop_id
        ));
    }
    Ok(decoded)
}

pub const SLOT_WAVEFORM_BINS: usize = 384;

/// Build the effective beatgrid for a loop, honoring any per-sample BPM override cleanly.
pub fn effective_beatgrid_for_loop(
    base: &BeatGridData,
    start_beat: usize,
    end_beat: usize,
    bpm_override: Option<f64>,
) -> BeatGridData {
    let Some(override_bpm) = bpm_override.filter(|b| b.is_finite() && *b >= 40.0 && *b <= 240.0)
    else {
        return base.clone();
    };
    let nominal = base.nominal_loop_bpm(start_beat, end_beat);
    if (override_bpm - nominal).abs() < 0.05 && !base.beat_times.is_empty() {
        return base.clone();
    }
    if base.beat_times.is_empty() {
        return BeatGridData {
            beat_times: Vec::new(),
            downbeat_indices: Vec::new(),
            avg_bpm: override_bpm,
        };
    }
    // Scale beat intervals around `start_beat` so nominal loop BPM matches `override_bpm`
    // while keeping `start_beat` anchored at its exact audio timestamp!
    let anchor_sec = base.beat_time(start_beat);
    let scale = (nominal / override_bpm).clamp(0.25, 4.0);
    let scaled_times: Vec<f64> = base
        .beat_times
        .iter()
        .map(|&t| (anchor_sec + (t - anchor_sec) * scale).max(0.0))
        .collect();
    BeatGridData {
        beat_times: scaled_times,
        downbeat_indices: base.downbeat_indices.clone(),
        avg_bpm: override_bpm,
    }
}

/// Build the effective beatgrid for a sample, honoring any per-sample BPM override cleanly.
fn effective_sample_beatgrid(meta: &LoopSlotMeta) -> BeatGridData {
    effective_beatgrid_for_loop(&meta.beatgrid, meta.start_beat, meta.end_beat, meta.bpm)
}

/// Compute a beat-aligned (or free-time) `0..=255` combined + per-stem peak envelope across the
/// sample span from the slot's active stem buffer(s) so the Remix Deck card waveform aligns 1:1
/// with the warped playhead and renders djay-style stem-colored waves.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn compute_slot_waveform_peaks(
    stem_buffers: &[Option<Arc<StereoBuffer>>; 3],
    active_stem_mask: u8,
    beatgrid: &BeatGridData,
    start_beat: usize,
    end_beat: usize,
    free_start_sec: Option<f64>,
    free_end_sec: Option<f64>,
    num_bins: usize,
) -> SlotWaveformData {
    compute_slot_waveform_peaks_with_wings(
        stem_buffers,
        active_stem_mask,
        beatgrid,
        start_beat,
        end_beat,
        free_start_sec,
        free_end_sec,
        0.0,
        0.0,
        num_bins,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn compute_slot_waveform_peaks_with_wings(
    stem_buffers: &[Option<Arc<StereoBuffer>>; 3],
    active_stem_mask: u8,
    beatgrid: &BeatGridData,
    start_beat: usize,
    end_beat: usize,
    free_start_sec: Option<f64>,
    free_end_sec: Option<f64>,
    intro_beats: f64,
    outro_beats: f64,
    num_bins: usize,
) -> SlotWaveformData {
    if num_bins == 0 {
        return SlotWaveformData::default();
    }

    let mut active: [(StemType, &StereoBuffer); 3] = [(StemType::Drums, &EMPTY_STEREO_BUF); 3];
    let mut active_count = 0usize;
    for stem in StemType::ALL {
        if (active_stem_mask & stem.bit()) != 0 {
            if let Some(buf) = stem_buffers[stem.index()].as_deref() {
                if buf.num_frames() > 0 {
                    active[active_count] = (stem, buf);
                    active_count += 1;
                }
            }
        }
    }
    if active_count == 0 {
        // Fallback to any loaded stem buffer if mask was empty
        for stem in StemType::ALL {
            if let Some(buf) = stem_buffers[stem.index()].as_deref() {
                if buf.num_frames() > 0 {
                    active[active_count] = (stem, buf);
                    active_count += 1;
                }
            }
        }
    }
    if active_count == 0 {
        return SlotWaveformData::default();
    }

    let len_beats = end_beat.saturating_sub(start_beat).max(1) as f64;
    let safe_intro = if intro_beats.is_finite() && intro_beats > 1e-4 {
        intro_beats.clamp(0.0, 64.0)
    } else {
        0.0
    };
    let safe_outro = if outro_beats.is_finite() && outro_beats > 1e-4 {
        outro_beats.clamp(0.0, 64.0)
    } else {
        0.0
    };
    let free_span = match (free_start_sec, free_end_sec) {
        (Some(s), Some(e)) if e > s + 0.01 => {
            let s0 = if safe_intro > 0.0 {
                let sb = beatgrid.beat_at_time(s.max(0.0));
                beatgrid.time_at_beat(sb - safe_intro).max(0.0)
            } else {
                s.max(0.0)
            };
            let e0 = if safe_outro > 0.0 {
                let eb = beatgrid.beat_at_time(e);
                beatgrid.time_at_beat(eb + safe_outro).max(e)
            } else {
                e
            };
            Some((s0, e0))
        }
        _ => None,
    };
    let bin_time_bounds = |bin: usize| -> (f64, f64) {
        if let Some((fs, fe)) = free_span {
            let span = fe - fs;
            let t0 = fs + (bin as f64 / num_bins as f64) * span;
            let t1 = fs + ((bin + 1) as f64 / num_bins as f64) * span;
            (t0.max(0.0), t1.max(t0))
        } else {
            let total_beats = safe_intro + len_beats + safe_outro;
            let b_start = start_beat as f64 - safe_intro;
            let b0 = b_start + (bin as f64 / num_bins as f64) * total_beats;
            let b1 = b_start + ((bin + 1) as f64 / num_bins as f64) * total_beats;
            let t0 = beatgrid.time_at_beat(b0).max(0.0);
            let t1 = beatgrid.time_at_beat(b1).max(t0);
            (t0, t1)
        }
    };
    let mut raw_peaks = vec![0.0_f32; num_bins];
    let mut max_peak = 0.0_f32;

    if active_count == 1 {
        let (stem, buf) = active[0];
        let sr = buf.sample_rate.max(1) as f64;
        let min_frame = buf.start_frame_offset;
        let end_frame = buf.end_frame();
        for (bin, slot) in raw_peaks.iter_mut().enumerate() {
            let (t0, t1) = bin_time_bounds(bin);
            let f0 = ((t0 * sr).round() as usize)
                .clamp(min_frame, end_frame.saturating_sub(1).max(min_frame));
            let f1 = (((t1 * sr).round() as usize).max(f0 + 1)).min(end_frame);
            let span = f1.saturating_sub(f0);
            let step = (span / 1024).max(1);
            let mut mx = 0.0_f32;
            let mut f = f0;
            while f < f1 {
                if let Some((sl, sr_val)) = buf.frame_at_global(f) {
                    mx = mx.max(sl.abs()).max(sr_val.abs());
                }
                f += step;
            }
            *slot = mx;
            if mx > max_peak {
                max_peak = mx;
            }
        }

        let peaks = if max_peak <= 0.002 {
            vec![0u8; num_bins]
        } else {
            let gain = (1.0 / max_peak.max(0.28)).min(3.5);
            raw_peaks
                .into_iter()
                .map(|p| ((p * gain).clamp(0.0, 1.0) * 255.0).round() as u8)
                .collect()
        };
        let mut stems = SlotStemWaveforms::default();
        stems.set(stem, peaks.clone());
        return SlotWaveformData { peaks, stems };
    }

    let (_, ref_buf) = active[0];
    let ref_sr = ref_buf.sample_rate.max(1) as f64;
    let ref_min_frame = ref_buf.start_frame_offset;
    let ref_end_frame = ref_buf.end_frame();
    let same_sr = active[..active_count]
        .iter()
        .all(|(_, b)| b.sample_rate == ref_buf.sample_rate);
    let mut raw_stems: [Vec<f32>; 3] = std::array::from_fn(|idx| {
        if idx < active_count {
            vec![0.0_f32; num_bins]
        } else {
            Vec::new()
        }
    });

    for (bin, slot) in raw_peaks.iter_mut().enumerate() {
        let (t0, t1) = bin_time_bounds(bin);
        let f0 = ((t0 * ref_sr).round() as usize)
            .clamp(ref_min_frame, ref_end_frame.saturating_sub(1).max(ref_min_frame));
        let f1 = (((t1 * ref_sr).round() as usize).max(f0 + 1)).min(ref_end_frame);
        let span = f1.saturating_sub(f0);
        let step = (span / 768).max(1);
        let mut mx = 0.0_f32;
        let mut stem_mx = [0.0_f32; 3];
        let mut f = f0;
        while f < f1 {
            let mut sum_l = 0.0_f32;
            let mut sum_r = 0.0_f32;
            if same_sr {
                for k in 0..active_count {
                    let b = active[k].1;
                    if let Some((sl, sr_val)) = b.frame_at_global(f) {
                        stem_mx[k] = stem_mx[k].max(sl.abs()).max(sr_val.abs());
                        sum_l += sl;
                        sum_r += sr_val;
                    }
                }
            } else {
                let t = f as f64 / ref_sr;
                for k in 0..active_count {
                    let b = active[k].1;
                    let bf = (t * b.sample_rate.max(1) as f64).floor() as usize;
                    if let Some((sl, sr_val)) = b.frame_at_global(bf) {
                        stem_mx[k] = stem_mx[k].max(sl.abs()).max(sr_val.abs());
                        sum_l += sl;
                        sum_r += sr_val;
                    }
                }
            }
            mx = mx.max(sum_l.abs()).max(sum_r.abs());
            f += step;
        }
        *slot = mx;
        if mx > max_peak {
            max_peak = mx;
        }
        for k in 0..active_count {
            raw_stems[k][bin] = stem_mx[k];
            if stem_mx[k] > max_peak {
                max_peak = stem_mx[k];
            }
        }
    }

    if max_peak <= 0.002 {
        let zeros = vec![0u8; num_bins];
        let mut stems = SlotStemWaveforms::default();
        for &(stem, _) in &active[..active_count] {
            stems.set(stem, zeros.clone());
        }
        return SlotWaveformData {
            peaks: zeros,
            stems,
        };
    }

    // Gentle capped normalization shared across combined & per-stem envelopes so relative
    // loudness between active stems is preserved accurately at every bin.
    let gain = (1.0 / max_peak.max(0.28)).min(3.5);
    let peaks: Vec<u8> = raw_peaks
        .into_iter()
        .map(|p| ((p * gain).clamp(0.0, 1.0) * 255.0).round() as u8)
        .collect();
    let mut stems = SlotStemWaveforms::default();
    for k in 0..active_count {
        let stem = active[k].0;
        let q: Vec<u8> = std::mem::take(&mut raw_stems[k])
            .into_iter()
            .map(|p| ((p * gain).clamp(0.0, 1.0) * 255.0).round() as u8)
            .collect();
        stems.set(stem, q);
    }
    SlotWaveformData { peaks, stems }
}

static EMPTY_STEREO_BUF: StereoBuffer = StereoBuffer {
    samples: Vec::new(),
    sample_rate: 44100,
    start_frame_offset: 0,
};

fn build_loaded_slot_audio(
    stem_buffers: [Option<Arc<StereoBuffer>>; 3],
    beatgrid: Arc<BeatGridData>,
    meta: &LoopSlotMeta,
) -> LoadedSlotAudio {
    let active = canonicalize_active_stems(meta.stem_type, &meta.active_stems);
    let active_stem_mask = stems_to_mask(&active);
    let (camelot_bytes, camelot_len) = LoadedSlotAudio::encode_camelot(meta.camelot_key.as_deref());
    LoadedSlotAudio {
        stem_buffers,
        active_stem_mask,
        beatgrid,
        start_beat: meta.start_beat,
        end_beat: meta.end_beat,
        pickup_ms: meta.pickup_ms,
        intro_beats: meta.intro_beats,
        outro_beats: meta.outro_beats,
        warp_mode: meta.warp_mode,
        camelot_bytes,
        camelot_len,
        semitone_override: meta.semitone_override,
        key_sync: meta.key_sync,
        play_mode: meta.play_mode,
        quantize_oneshot: meta.quantize_oneshot,
        warp_enabled: meta.warp_enabled,
        start_sec: meta.start_sec,
        end_sec: meta.end_sec,
        stop_fx: meta.stop_fx,
        stop_fx_beats: meta.stop_fx_beats,
        stop_fx_decay: meta.stop_fx_decay,
        auto_gain_linear: lufs_to_auto_gain_linear(meta.integrated_lufs),
    }
}

/// Resolve a slot's native BPM for display and Master Clock adoption:
/// 1. Explicit per-sample BPM override (`meta.bpm`), when set and valid.
/// 2. For genuinely variable-BPM tracks (`meta.is_variable_bpm`), the local loop span's
///    `nominal_loop_bpm(start_beat, end_beat)` so sections at different tempos report accurately.
/// 3. For constant-tempo tracks (`!meta.is_variable_bpm`), `grid.avg_bpm` so tiny
///    beat-tracker / Fluid-Beatgrid micro-jitter (±2–10 ms) over a short loop doesn't cause
///    samples from the same song to disagree (e.g. 134.8 vs 135.0 / -0.1%).
fn resolve_slot_native_bpm(meta: &LoopSlotMeta, grid: &BeatGridData) -> Option<f64> {
    if let Some(override_bpm) = meta
        .bpm
        .filter(|b| b.is_finite() && *b >= 40.0 && *b <= 240.0)
    {
        return Some(override_bpm);
    }
    if meta.is_variable_bpm {
        let nom = grid.nominal_loop_bpm(meta.start_beat, meta.end_beat);
        if nom.is_finite() && (40.0..=240.0).contains(&nom) {
            return Some(nom);
        }
    }
    if grid.avg_bpm.is_finite() && (40.0..=240.0).contains(&grid.avg_bpm) {
        return Some(grid.avg_bpm);
    }
    let nom = grid.nominal_loop_bpm(meta.start_beat, meta.end_beat);
    if nom.is_finite() && (40.0..=240.0).contains(&nom) {
        Some(nom)
    } else {
        None
    }
}

fn adopt_master_tempo_key(
    inner: &mut EngineInner,
    bpm: Option<f64>,
    camelot: Option<&str>,
) {
    if let Some(raw_bpm) = bpm.filter(|b| b.is_finite() && *b >= 40.0 && *b <= 240.0) {
        let b = (raw_bpm * 10.0).round() / 10.0;
        inner.master_bpm = b;
        let _ = inner.cmd_tx.push(AudioCommand::SetMasterBpm(b));
    }
    if let Some(raw_cam) = camelot {
        let clean = raw_cam.trim().to_ascii_uppercase();
        if !clean.is_empty() {
            let (bytes, len) = encode_camelot_bytes(&clean);
            inner.master_camelot = clean;
            let _ = inner.cmd_tx.push(AudioCommand::SetMasterKey {
                camelot_bytes: bytes,
                camelot_len: len,
                allow_adjacent: inner.allow_adjacent_key,
            });
        }
    }
}

fn build_telemetry_locked(inner: &mut EngineInner, include_waveforms: bool) -> EngineTelemetry {
    let f = inner.last_frame;
    let master_bpm = inner.master_bpm;
    let master_cam = inner.master_camelot.clone();
    let allow_adjacent = inner.allow_adjacent_key;

    let lanes: Vec<LaneSnapshot> = (0..NUM_LANES)
        .map(|lane| {
            let ml = &inner.lanes[lane];
            let active_slot = f.active_slots[lane];
            let queued_slot = f.queued_slots[lane];

            let slots: Vec<SlotSnapshot> = (0..SLOTS_PER_LANE)
                .map(|slot_idx| {
            let state = if active_slot == Some(slot_idx) {
                SlotState::Playing
            } else if queued_slot == Some(slot_idx) {
                SlotState::Queued
            } else {
                SlotState::Loaded
            };

            if let Some(midi) = &ml.midi_slots[slot_idx] {
                let decision = if midi.is_drum_kit {
                    compute_key_sync_for_slot_stem(
                        StemType::Drums,
                        true,
                        None,
                        &master_cam,
                        false,
                        0,
                        allow_adjacent,
                    )
                } else {
                    compute_key_sync_for_slot_stem(
                        StemType::Instrumental,
                        false,
                        midi.camelot_key.as_deref(),
                        &master_cam,
                        midi.key_sync,
                        midi.semitone_override,
                        allow_adjacent,
                    )
                };
                let beat_count = midi.pattern.length_beats.round().max(1.0) as usize;
                let bar_count = ((midi.pattern.length_beats / 4.0).round() as usize).max(1);
                let plugin_editor_open = ml.midi_plugins[slot_idx]
                    .as_ref()
                    .map(|p| p.is_editor_open())
                    .unwrap_or(false);
                return SlotSnapshot {
                    slot_order: slot_idx,
                    state,
                    slot_kind: SlotKind::Midi,
                    loop_id: None,
                    midi_clip_id: Some(midi.clip_id.clone()),
                    midi_instrument_id: Some(midi.instrument_id.clone()),
                    midi_instrument_name: Some(midi.instrument_name.clone()),
                    midi_instrument_format: Some(midi.instrument_format.clone()),
                    midi_sampler_root_note: if midi.instrument_format == "sampler" {
                        Some(midi.sampler_root_note)
                    } else {
                        None
                    },
                    midi_sampler_pitch_mode: if midi.instrument_format == "sampler" {
                        Some(midi.sampler_pitch_mode)
                    } else {
                        None
                    },
                    midi_plugin_editor_open: plugin_editor_open,
                    midi_is_drum_kit: midi.is_drum_kit,
                    midi_notes: if include_waveforms {
                        Some(midi.pattern.notes.clone())
                    } else {
                        None
                    },
                    track_id: None,
                    track_title: Some(midi.instrument_name.clone()),
                    label: Some(midi.label.clone()),
                    lyrics_text: None,
                    stem_type: Some(if midi.is_drum_kit {
                        StemType::Drums
                    } else {
                        StemType::Instrumental
                    }),
                    active_stems: vec![if midi.is_drum_kit {
                        StemType::Drums
                    } else {
                        StemType::Instrumental
                    }],
                    available_stems: Vec::new(),
                    bar_count,
                    beat_count,
                    pickup_ms: 0.0,
                    intro_beats: 0.0,
                    outro_beats: 0.0,
                    energy_score: 0.75,
                    seam_score: 1.0,
                    warp_mode: WarpMode::BeatLock,
                    bpm: Some(master_bpm),
                    camelot_key: midi.camelot_key.clone(),
                    semitone_override: midi.semitone_override,
                    auto_semitones: decision.auto_semitones,
                    applied_semitones: decision.total_semitones,
                    key_distance_warning: decision.amber_warning,
                    key_sync: midi.key_sync,
                    play_mode: midi.play_mode,
                    quantize_oneshot: midi.quantize_oneshot,
                    warp_enabled: true,
                    start_sec: None,
                    end_sec: None,
                    color: midi.color.clone(),
                    stop_fx: midi.stop_fx,
                    stop_fx_beats: midi.stop_fx_beats,
                    stop_fx_decay: midi.stop_fx_decay,
                    waveform_peaks: None,
                    stem_waveform_peaks: None,
                };
            }

            let Some(meta) = &ml.slots[slot_idx] else {
                return SlotSnapshot::empty(slot_idx);
            };
            let active_stems = canonicalize_active_stems(meta.stem_type, &meta.active_stems);
            let available_stems: Vec<StemType> = {
                let mut avail: Vec<StemType> = StemType::ALL
                    .into_iter()
                    .filter(|st| meta.stem_file_paths[st.index()].is_some())
                    .collect();
                if avail.is_empty() {
                    avail = active_stems.clone();
                }
                avail
            };
            let is_drums_only = !has_pitched_stem(&active_stems);
            let key_sync_stem = active_stems
                .iter()
                .copied()
                .find(|st| st.is_pitched())
                .unwrap_or(StemType::Drums);
            let decision = compute_key_sync_for_slot_stem(
                key_sync_stem,
                is_drums_only,
                meta.camelot_key.as_deref(),
                &master_cam,
                meta.key_sync,
                meta.semitone_override,
                allow_adjacent,
            );
            let beat_count = {
                let span = meta.end_beat.saturating_sub(meta.start_beat);
                if span > 0 {
                    span
                } else {
                    meta.bar_count.saturating_mul(4)
                }
            };
            let sample_bpm = resolve_slot_native_bpm(meta, &meta.beatgrid);
            SlotSnapshot {
                slot_order: slot_idx,
                state,
                slot_kind: SlotKind::Audio,
                loop_id: Some(meta.loop_id.clone()),
                midi_clip_id: None,
                midi_instrument_id: None,
                midi_instrument_name: None,
                midi_instrument_format: None,
                midi_sampler_root_note: None,
                midi_sampler_pitch_mode: None,
                midi_plugin_editor_open: false,
                midi_is_drum_kit: false,
                midi_notes: None,
                track_id: Some(meta.track_id.clone()),
                track_title: Some(meta.track_title.clone()),
                label: Some(meta.label.clone()),
                lyrics_text: meta.lyrics_text.clone(),
                stem_type: Some(meta.stem_type),
                active_stems,
                available_stems,
                bar_count: meta.bar_count,
                beat_count,
                pickup_ms: meta.pickup_ms,
                intro_beats: meta.intro_beats,
                outro_beats: meta.outro_beats,
                energy_score: meta.energy_score,
                seam_score: meta.seam_score,
                warp_mode: meta.warp_mode,
                bpm: sample_bpm,
                camelot_key: meta.camelot_key.clone(),
                semitone_override: meta.semitone_override,
                auto_semitones: decision.auto_semitones,
                applied_semitones: decision.total_semitones,
                key_distance_warning: decision.amber_warning,
                key_sync: meta.key_sync,
                play_mode: meta.play_mode,
                quantize_oneshot: meta.quantize_oneshot,
                warp_enabled: meta.warp_enabled,
                start_sec: meta.start_sec,
                end_sec: meta.end_sec,
                color: meta.color.clone(),
                stop_fx: meta.stop_fx,
                stop_fx_beats: meta.stop_fx_beats,
                stop_fx_decay: meta.stop_fx_decay,
                waveform_peaks: if include_waveforms {
                    Some(ml.slot_waveforms[slot_idx].peaks.clone())
                } else {
                    None
                },
                stem_waveform_peaks: if include_waveforms {
                    Some(ml.slot_waveforms[slot_idx].stems.clone())
                } else {
                    None
                },
            }
            })
            .collect();

        LaneSnapshot {
            lane,
            label: ml.label.clone(),
            mode: ml.mode,
            instrument_enabled: ml.instrument_enabled,
            instrument: ml.instrument_handle.as_ref().map(|h| h.snapshot()),
            volume: ml.volume,
            filter: ml.filter,
            color_fx: ml.color_fx,
            superknob_id: ml.superknob_id.clone(),
            muted: ml.muted,
            cue: ml.cue,
            active_slot,
            queued_slot,
            exiting_slot: f.exiting_slots[lane],
            tailing_slot: f.tailing_slots[lane],
            progress: f.lane_progress[lane],
            peak_level: f.lane_peak[lane],
            slots,
        }
    })
    .collect();

    let (track_preview_playing, track_preview_position_sec) =
        if f.track_preview_seq == inner.track_preview_seq {
            inner.track_preview_playing = f.track_preview_playing;
            inner.track_preview_position_sec = f.track_preview_position_sec;
            (f.track_preview_playing, f.track_preview_position_sec)
        } else {
            (
                inner.track_preview_playing,
                inner.track_preview_position_sec,
            )
        };

    let (cue_preview_active, cue_preview_position_sec) = if inner.cue_preview_loop_id.is_none() {
        (false, 0.0)
    } else if f.cue_preview_seq == inner.cue_preview_seq {
        inner.cue_preview_position_sec = f.cue_preview_position_sec;
        if !f.cue_preview_active {
            inner.cue_preview_loop_id = None;
            inner.cue_preview_loaded_mask = 0;
        }
        (f.cue_preview_active, f.cue_preview_position_sec)
    } else {
        (true, inner.cue_preview_position_sec)
    };

    EngineTelemetry {
        master_bpm,
        master_camelot: master_cam,
        quantize: inner.quantize,
        playing: inner.playing,
        beat_phase: f.beat_phase,
        bar_phase: f.bar_phase,
        beat_in_bar: f.beat_in_bar,
        bar_count: f.bar_count,
        master_peak_l: f.master_peak_l,
        master_peak_r: f.master_peak_r,
        master_limiter_gr_db: f.master_limiter_gr_db,
        cue_peak_l: f.cue_peak_l,
        cue_peak_r: f.cue_peak_r,
        cue_mix: inner.routing.cue_mix,
        split_cue: inner.routing.split_cue,
        recording: inner.recorder.is_some(),
        recording_sec: inner.recorder.as_ref().map(|r| r.elapsed_sec()).unwrap_or(0.0),
        recording_path: inner.last_recording_path.clone(),
        cue_preview_loop_id: if cue_preview_active {
            inner.cue_preview_loop_id.clone()
        } else {
            None
        },
        cue_preview_position_sec: if cue_preview_active {
            cue_preview_position_sec
        } else {
            0.0
        },
        cue_preview_exiting: cue_preview_active
            && f.cue_preview_seq == inner.cue_preview_seq
            && f.cue_preview_exiting,
        track_preview_track_id: inner.track_preview_track_id.clone(),
        track_preview_playing,
        track_preview_position_sec,
        track_preview_duration_sec: inner.track_preview_duration_sec,
        audio_running: inner.stream.is_some(),
        active_device: inner.active_device.clone(),
        lanes,
        fx_units: std::array::from_fn(|u| {
            let mut snap = inner.fx_units[u].clone();
            snap.plugin = inner.fx_plugin_handles[u].as_ref().map(|h| h.snapshot());
            snap
        }),
    }
}

fn drain_telemetry(inner: &mut EngineInner) {
    while let Ok(frame) = inner.telemetry_rx.pop() {
        inner.last_frame = frame;
    }
}

fn drain_garbage(inner: &mut EngineInner) {
    while let Ok(buf) = inner.garbage_rx.pop() {
        drop(buf);
    }
}

fn encode_camelot_bytes(s: &str) -> ([u8; 4], u8) {
    let mut bytes = [0u8; 4];
    let b = s.as_bytes();
    let len = b.len().min(4);
    bytes[..len].copy_from_slice(&b[..len]);
    (bytes, len as u8)
}

fn build_stream_for_config(
    device: &Device,
    config: &StreamConfig,
    sample_format: SampleFormat,
    channels: usize,
    kernel_weak: Weak<Mutex<AudioKernel>>,
    stream_active: Arc<AtomicBool>,
    stream_errored: Arc<AtomicBool>,
) -> Result<Stream> {
    let err_flag = Arc::clone(&stream_errored);
    let err_fn = move |err| {
        eprintln!("CoreAudio stream error: {err}");
        err_flag.store(true, Ordering::Release);
    };

    let stream = match sample_format {
        SampleFormat::F32 => device.build_output_stream(
            config,
            move |data: &mut [f32], _| {
                if stream_active.load(Ordering::Acquire) {
                    if let Some(kernel_arc) = kernel_weak.upgrade() {
                        if let Ok(mut kernel) = kernel_arc.try_lock() {
                            kernel.process_output(data, channels);
                            return;
                        }
                    }
                }
                data.fill(0.0);
            },
            err_fn,
            None,
        )?,
        SampleFormat::I16 => {
            let chunk_samples = MAX_CALLBACK_FRAMES * channels.max(1);
            let mut tmp = vec![0.0_f32; chunk_samples];
            device.build_output_stream(
                config,
                move |data: &mut [i16], _| {
                    if stream_active.load(Ordering::Acquire) {
                        if let Some(kernel_arc) = kernel_weak.upgrade() {
                            if let Ok(mut kernel) = kernel_arc.try_lock() {
                                for slice in data.chunks_mut(chunk_samples) {
                                    let n = slice.len();
                                    kernel.process_output(&mut tmp[..n], channels);
                                    for (dst, &src) in slice.iter_mut().zip(tmp[..n].iter()) {
                                        *dst = (src.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                                    }
                                }
                                return;
                            }
                        }
                    }
                    data.fill(0);
                },
                err_fn,
                None,
            )?
        }
        SampleFormat::I32 => {
            let chunk_samples = MAX_CALLBACK_FRAMES * channels.max(1);
            let mut tmp = vec![0.0_f32; chunk_samples];
            device.build_output_stream(
                config,
                move |data: &mut [i32], _| {
                    if stream_active.load(Ordering::Acquire) {
                        if let Some(kernel_arc) = kernel_weak.upgrade() {
                            if let Ok(mut kernel) = kernel_arc.try_lock() {
                                for slice in data.chunks_mut(chunk_samples) {
                                    let n = slice.len();
                                    kernel.process_output(&mut tmp[..n], channels);
                                    for (dst, &src) in slice.iter_mut().zip(tmp[..n].iter()) {
                                        *dst = (src.clamp(-1.0, 1.0) * i32::MAX as f32) as i32;
                                    }
                                }
                                return;
                            }
                        }
                    }
                    data.fill(0);
                },
                err_fn,
                None,
            )?
        }
        SampleFormat::U16 => {
            let chunk_samples = MAX_CALLBACK_FRAMES * channels.max(1);
            let mut tmp = vec![0.0_f32; chunk_samples];
            device.build_output_stream(
                config,
                move |data: &mut [u16], _| {
                    if stream_active.load(Ordering::Acquire) {
                        if let Some(kernel_arc) = kernel_weak.upgrade() {
                            if let Ok(mut kernel) = kernel_arc.try_lock() {
                                for slice in data.chunks_mut(chunk_samples) {
                                    let n = slice.len();
                                    kernel.process_output(&mut tmp[..n], channels);
                                    for (dst, &src) in slice.iter_mut().zip(tmp[..n].iter()) {
                                        let norm = (src.clamp(-1.0, 1.0) * 0.5 + 0.5) * u16::MAX as f32;
                                        *dst = norm.round() as u16;
                                    }
                                }
                                return;
                            }
                        }
                    }
                    data.fill(u16::MAX / 2);
                },
                err_fn,
                None,
            )?
        }
        other => return Err(anyhow!("Unsupported CoreAudio sample format: {:?}", other)),
    };

    Ok(stream)
}

fn open_cpal_stream(
    routing: &AudioRoutingConfig,
    kernel: &Arc<Mutex<AudioKernel>>,
) -> Result<ActiveStream> {
    let host = cpal::default_host();
    let device = if let Some(target_name) = &routing.device_name {
        // Use `host.devices()` and filter by name FIRST so we don't instantiate AUHAL AudioUnits
        // on every unrelated CoreAudio device just to look up `target_name`.
        host.devices()
            .ok()
            .and_then(|mut devs| {
                devs.find(|d| {
                    d.name().ok().as_deref() == Some(target_name.as_str())
                        && d.default_output_config().is_ok()
                })
            })
            .or_else(|| host.default_output_device())
    } else {
        host.default_output_device()
    }
    .ok_or_else(|| anyhow!("No CoreAudio output device available"))?;

    let device_name = device.name().unwrap_or_else(|_| "CoreAudio Output".into());
    let supported = device
        .default_output_config()
        .context("Failed to query default CoreAudio output config")?;
    let channels = supported.channels() as usize;
    let sample_rate = supported.sample_rate().0;
    let sample_format = supported.sample_format();
    let supported_buf_range = *supported.buffer_size();
    let mut config: StreamConfig = supported.into();

    if let Some(req_buf) = routing.buffer_size {
        let buf = match supported_buf_range {
            SupportedBufferSize::Range { min, max } => req_buf.clamp(min, max),
            SupportedBufferSize::Unknown => req_buf,
        };
        config.buffer_size = cpal::BufferSize::Fixed(buf);
    }

    let mut eff_buf_frames = match config.buffer_size {
        cpal::BufferSize::Fixed(b) => b,
        cpal::BufferSize::Default => routing.buffer_size.unwrap_or(512),
    };
    #[cfg(target_os = "macos")]
    if let Some(hw_buf) = get_macos_device_buffer_frame_size(Some(&device_name)) {
        eff_buf_frames = eff_buf_frames.min(hw_buf);
    }

    // Reconfigure the preserved AudioKernel for the new device AND bind the multi-core
    // real-time worker pool to CoreAudio's Audio Workgroup (`os_workgroup_t`) BEFORE starting!
    {
        let mut guard = kernel.lock().unwrap();
        guard.reconfigure(sample_rate, routing);
        guard.enable_parallel_pool(sample_rate, eff_buf_frames, Some(&device_name));
    }

    let stream_active = Arc::new(AtomicBool::new(true));
    let stream_errored = Arc::new(AtomicBool::new(false));

    let stream = match build_stream_for_config(
        &device,
        &config,
        sample_format,
        channels,
        Arc::downgrade(kernel),
        Arc::clone(&stream_active),
        Arc::clone(&stream_errored),
    ) {
        Ok(s) => s,
        Err(_) if !matches!(config.buffer_size, cpal::BufferSize::Default) => {
            // Some headphones / Bluetooth / virtual devices reject Fixed buffer sizes: fall back cleanly!
            config.buffer_size = cpal::BufferSize::Default;
            build_stream_for_config(
                &device,
                &config,
                sample_format,
                channels,
                Arc::downgrade(kernel),
                Arc::clone(&stream_active),
                Arc::clone(&stream_errored),
            )?
        }
        Err(e) => return Err(e),
    };

    stream
        .play()
        .context("Failed to start CoreAudio output stream")?;
    Ok(ActiveStream {
        stream,
        active: stream_active,
        errored: stream_errored,
        device_name,
        sample_rate,
        channels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::BeatGridData;

    #[test]
    fn kernel_routes_separate_master_and_headphone_cue_buses_on_4ch_interface() {
        let routing = AudioRoutingConfig {
            master_channels: [0, 1],
            cue_channels: [2, 3],
            cue_mix: 0.0, // 100% Cue in headphones
            split_cue: false,
            ..Default::default()
        };
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(64);
        let (tel_tx, mut tel_rx) = RingBuffer::<AudioStateFrame>::new(16);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(16);

        let mut kernel = AudioKernel::new(44100, &routing, cmd_rx, tel_tx, g_tx);

        // Synthetic 440 Hz stereo tone buffer
        let mut samples = Vec::with_capacity(44100 * 4 * 2);
        for i in 0..44100 * 4 {
            let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 44100.0).sin() * 0.5;
            samples.push(s);
            samples.push(s);
        }
        let buf = Arc::new(StereoBuffer::new(samples, 44100));
        let grid = Arc::new(BeatGridData {
            beat_times: (0..16).map(|i| i as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4, 8, 12],
            avg_bpm: 120.0,
        });

        let (cam_a, cam_a_len) = LoadedSlotAudio::encode_camelot(Some("8A"));
        let (cam_b, cam_b_len) = LoadedSlotAudio::encode_camelot(Some("10A"));

        // Load into Lane 0 (Master output) + start a separate Library Cue Preview!
        cmd_tx.push(AudioCommand::SetQuantize(QuantizeMode::Off)).unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: LoadedSlotAudio::single_stem(
                    StemType::Drums,
                    buf.clone(),
                    grid.clone(),
                    0,
                    4,
                    0.0,
                    WarpMode::BeatLock,
                    cam_a,
                    cam_a_len,
                    0,
                ),
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::TriggerSlot { lane: 0, slot: 0 })
            .unwrap();
        cmd_tx
            .push(AudioCommand::StartCuePreview {
                stem_type: StemType::Vocals,
                audio: LoadedSlotAudio::single_stem(
                    StemType::Vocals,
                    buf,
                    grid,
                    0,
                    4,
                    0.0,
                    WarpMode::BeatLock,
                    cam_b,
                    cam_b_len,
                    0,
                ),
                sync_to_master: true,
                seq: 1,
            })
            .unwrap();

        // Process 2048 frames of 4-channel output (Ch 1-2 Master, Ch 3-4 Headphone Cue)
        let mut out = vec![0.0_f32; 2048 * 4];
        kernel.process_output(&mut out, 4);

        let master_energy: f32 = out.chunks_exact(4).map(|f| f[0].abs() + f[1].abs()).sum();
        let cue_energy: f32 = out.chunks_exact(4).map(|f| f[2].abs() + f[3].abs()).sum();
        assert!(master_energy > 5.0, "Master bus Ch 1-2 should have signal");
        assert!(cue_energy > 5.0, "Headphone Cue bus Ch 3-4 should have signal");

        // Telemetry frame emitted lock-free!
        let frame = tel_rx.pop().expect("Expected telemetry frame");
        assert_eq!(frame.active_slots[0], Some(0));
        assert!(frame.cue_preview_active);
        assert!(frame.cue_preview_position_sec > 0.0);
    }

    #[test]
    fn kernel_whole_track_preview_play_pause_seek_and_end_of_track() {
        let routing = AudioRoutingConfig::default();
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(64);
        let (tel_tx, mut tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(16);

        let mut kernel = AudioKernel::new(44100, &routing, cmd_rx, tel_tx, g_tx);

        // 1.0 second stereo sine tone at 44.1 kHz
        let mut samples = Vec::with_capacity(44100 * 2);
        for i in 0..44100 {
            let s = (2.0 * std::f32::consts::PI * 220.0 * i as f32 / 44100.0).sin() * 0.6;
            samples.push(s);
            samples.push(s);
        }
        let buf = Arc::new(StereoBuffer::new(samples, 44100));

        cmd_tx
            .push(AudioCommand::LoadTrackPreview {
                buffer: buf,
                start_sec: 0.25,
                autoplay: true,
                looping: false,
                seq: 1,
            })
            .unwrap();

        let mut out = vec![0.0_f32; 2048 * 2];
        kernel.process_output(&mut out, 2);

        let energy: f32 = out.iter().map(|s| s.abs()).sum();
        assert!(energy > 10.0, "2ch output should render whole-track preview audio");

        let mut last_frame = None;
        while let Ok(f) = tel_rx.pop() {
            last_frame = Some(f);
        }
        let f1 = last_frame.expect("Expected telemetry frame");
        assert!(f1.track_preview_playing);
        assert_eq!(f1.track_preview_seq, 1);
        assert!(
            f1.track_preview_position_sec > 0.28 && f1.track_preview_position_sec < 0.35,
            "Unexpected playhead position: {}",
            f1.track_preview_position_sec
        );

        // Pause and seek to 0.50s
        cmd_tx
            .push(AudioCommand::SetTrackPreviewPlaying {
                playing: false,
                seq: 2,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::SeekTrackPreview {
                position_sec: 0.50,
                seq: 3,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        while let Ok(f) = tel_rx.pop() {
            last_frame = Some(f);
        }
        let f2 = last_frame.unwrap();
        assert!(!f2.track_preview_playing);
        assert_eq!(f2.track_preview_seq, 3);
        assert!((f2.track_preview_position_sec - 0.50).abs() < 0.01);

        // Resume and play past end of 1.0s buffer -> auto-stops at end
        cmd_tx
            .push(AudioCommand::SetTrackPreviewPlaying {
                playing: true,
                seq: 4,
            })
            .unwrap();
        for _ in 0..15 {
            kernel.process_output(&mut out, 2);
        }
        while let Ok(f) = tel_rx.pop() {
            last_frame = Some(f);
        }
        let f3 = last_frame.unwrap();
        assert!(!f3.track_preview_playing, "Should stop cleanly at end of track");
        assert!(f3.track_preview_position_sec >= 0.99);
    }

    #[test]
    fn lane_and_master_meters_reset_to_zero_when_stopped() {
        let routing = AudioRoutingConfig::default();
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(64);
        let (tel_tx, mut tel_rx) = RingBuffer::<AudioStateFrame>::new(64);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(16);

        let mut kernel = AudioKernel::new(44100, &routing, cmd_rx, tel_tx, g_tx);

        // Loud 440 Hz stereo sine tone
        let mut samples = Vec::with_capacity(44100 * 4 * 2);
        for i in 0..44100 * 4 {
            let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 44100.0).sin() * 0.8;
            samples.push(s);
            samples.push(s);
        }
        let buf = Arc::new(StereoBuffer::new(samples, 44100));
        let grid = Arc::new(BeatGridData {
            beat_times: (0..16).map(|i| i as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4, 8, 12],
            avg_bpm: 120.0,
        });
        let (cam, cam_len) = LoadedSlotAudio::encode_camelot(Some("8A"));

        cmd_tx.push(AudioCommand::SetQuantize(QuantizeMode::Off)).unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: LoadedSlotAudio::single_stem(
                    StemType::Drums,
                    buf,
                    grid,
                    0,
                    4,
                    0.0,
                    WarpMode::BeatLock,
                    cam,
                    cam_len,
                    0,
                ),
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::TriggerSlot { lane: 0, slot: 0 })
            .unwrap();

        let mut out = vec![0.0_f32; 512 * 2];
        for _ in 0..8 {
            kernel.process_output(&mut out, 2);
        }

        let mut playing_frame = None;
        while let Ok(f) = tel_rx.pop() {
            playing_frame = Some(f);
        }
        let playing_frame = playing_frame.expect("Expected telemetry while playing");
        assert!(playing_frame.lane_peak[0] > 0.2, "Lane meter should register level");
        assert!(playing_frame.master_peak_l > 0.2, "Master meter should register level");

        // Stop playback and advance ~1.5 seconds of silence (512-frame callbacks)
        cmd_tx.push(AudioCommand::StopAll).unwrap();
        for _ in 0..130 {
            kernel.process_output(&mut out, 2);
            while tel_rx.pop().is_ok() {}
        }
        for _ in 0..5 {
            kernel.process_output(&mut out, 2);
        }

        let mut idle_frame = None;
        while let Ok(f) = tel_rx.pop() {
            idle_frame = Some(f);
        }
        let idle_frame = idle_frame.expect("Expected telemetry after stop");
        assert_eq!(idle_frame.active_slots[0], None);
        assert_eq!(
            quantize_meter(idle_frame.lane_peak[0]),
            0.0,
            "Lane peak did not reset: {}",
            idle_frame.lane_peak[0]
        );
        assert_eq!(
            quantize_meter(idle_frame.master_peak_l),
            0.0,
            "Master peak did not reset: {}",
            idle_frame.master_peak_l
        );
    }

    #[test]
    fn master_clock_bpm_and_adjacent_camelot_key_sync_behavior() {
        let routing = AudioRoutingConfig::default();
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(64);
        let (tel_tx, mut tel_rx) = RingBuffer::<AudioStateFrame>::new(64);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(16);

        let mut kernel = AudioKernel::new(44100, &routing, cmd_rx, tel_tx, g_tx);

        let mut samples = Vec::with_capacity(44100 * 4 * 2);
        for i in 0..44100 * 4 {
            let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 44100.0).sin() * 0.5;
            samples.push(s);
            samples.push(s);
        }
        let buf = Arc::new(StereoBuffer::new(samples, 44100));
        let grid = Arc::new(BeatGridData {
            beat_times: (0..16).map(|i| i as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4, 8, 12],
            avg_bpm: 120.0,
        });
        let (cam_1a, len_1a) = LoadedSlotAudio::encode_camelot(Some("1A"));
        let (cam_2a, len_2a) = LoadedSlotAudio::encode_camelot(Some("2A"));
        let (cam_5a, len_5a) = LoadedSlotAudio::encode_camelot(Some("5A"));

        cmd_tx.push(AudioCommand::SetQuantize(QuantizeMode::Off)).unwrap();
        cmd_tx.push(AudioCommand::SetMasterBpm(140.0)).unwrap();
        cmd_tx
            .push(AudioCommand::SetMasterKey {
                camelot_bytes: cam_1a,
                camelot_len: len_1a,
                allow_adjacent: true,
            })
            .unwrap();

        // Lane 0: 2A sample (adjacent to Master 1A -> 0st shift!)
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: LoadedSlotAudio::single_stem(
                    StemType::Instrumental,
                    buf.clone(),
                    grid.clone(),
                    0,
                    8,
                    0.0,
                    WarpMode::BeatLock,
                    cam_2a,
                    len_2a,
                    0,
                ),
            })
            .unwrap();
        // Lane 5: 5A sample (not adjacent to 1A -> shifts to match Master 1A!)
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 5,
                slot: 0,
                audio: LoadedSlotAudio::single_stem(
                    StemType::Instrumental,
                    buf,
                    grid,
                    0,
                    8,
                    0.0,
                    WarpMode::BeatLock,
                    cam_5a,
                    len_5a,
                    0,
                ),
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::TriggerSlot { lane: 0, slot: 0 })
            .unwrap();
        cmd_tx
            .push(AudioCommand::TriggerSlot { lane: 5, slot: 0 })
            .unwrap();

        let mut out = vec![0.0_f32; 2048 * 2];
        for _ in 0..4 {
            kernel.process_output(&mut out, 2);
        }
        let mut last = None;
        while let Ok(f) = tel_rx.pop() {
            last = Some(f);
        }
        let f = last.expect("Expected telemetry frame");
        assert!((f.master_bpm - 140.0).abs() < 1e-6);
        assert!(
            (f.lane_progress[0] - f.lane_progress[5]).abs() < 0.002,
            "All lanes must stay locked to Master BPM"
        );
        // 2A vs Master 1A is adjacent -> 0st pitch shift; 5A vs Master 1A -> -4st pitch shift!
        assert_eq!(kernel.voice(0).warper_pitch_semitones(StemType::Instrumental), 0);
        assert_eq!(kernel.voice(5).warper_pitch_semitones(StemType::Instrumental), -4);

        // Switching Master Key to 5A shifts Lane 0 (2A -> 5A = -3st) and relaxes Lane 5 (5A -> 5A = 0st)
        cmd_tx
            .push(AudioCommand::SetMasterKey {
                camelot_bytes: cam_5a,
                camelot_len: len_5a,
                allow_adjacent: true,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert_eq!(kernel.voice(0).warper_pitch_semitones(StemType::Instrumental), -3);
        assert_eq!(kernel.voice(5).warper_pitch_semitones(StemType::Instrumental), 0);
    }

    #[test]
    fn multi_stem_loop_and_live_stem_mask_track_and_cue_preview() {
        let routing = AudioRoutingConfig::default();
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(64);
        let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);

        let mut kernel = AudioKernel::new(44100, &routing, cmd_rx, tel_tx, g_tx);

        // Distinct non-zero sine for Drums and silent buffer for Bass, distinct sine for Vocals
        let make_tone = |freq: f32, amp: f32| {
            let mut s = Vec::with_capacity(44100 * 4 * 2);
            for i in 0..44100 * 4 {
                let v = (2.0 * std::f32::consts::PI * freq * i as f32 / 44100.0).sin() * amp;
                s.push(v);
                s.push(v);
            }
            Arc::new(StereoBuffer::new(s, 44100))
        };
        let drums_buf = make_tone(120.0, 0.45);
        let silent_buf = Arc::new(StereoBuffer::new(vec![0.0; 44100 * 4 * 2], 44100));
        let vocals_buf = make_tone(440.0, 0.45);
        let grid = Arc::new(BeatGridData {
            beat_times: (0..16).map(|i| i as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4, 8, 12],
            avg_bpm: 120.0,
        });
        let (cam, cam_len) = LoadedSlotAudio::encode_camelot(Some("8A"));

        // 1. Multi-stem Cue Preview with Drums + Vocals active, then live toggle to silent Instrumental only!
        cmd_tx
            .push(AudioCommand::StartCuePreview {
                stem_type: StemType::Drums,
                audio: LoadedSlotAudio {
                    stem_buffers: [
                        Some(drums_buf.clone()),
                        Some(silent_buf.clone()),
                        Some(vocals_buf.clone()),
                    ],
                    active_stem_mask: StemType::Drums.bit() | StemType::Vocals.bit(),
                    beatgrid: grid,
                    start_beat: 0,
                    end_beat: 4,
                    pickup_ms: 0.0,
                    intro_beats: 0.0,
                    outro_beats: 0.0,
                    warp_mode: WarpMode::BeatLock,
                    camelot_bytes: cam,
                    camelot_len: cam_len,
                    semitone_override: 0,
                    key_sync: true,
                    play_mode: SamplePlayMode::Loop,
                    quantize_oneshot: false,
                    warp_enabled: true,
                    start_sec: None,
                    end_sec: None,
                    stop_fx: StopFxKind::None,
                    stop_fx_beats: default_stop_fx_beats(),
                    stop_fx_decay: default_stop_fx_decay(),
                    auto_gain_linear: 1.0,
                },
                sync_to_master: true,
                seq: 1,
            })
            .unwrap();

        let mut out = vec![0.0_f32; 2048 * 2];
        kernel.process_output(&mut out, 2);
        let active_energy: f32 = out.iter().map(|v| v.abs()).sum();
        assert!(
            active_energy > 20.0,
            "Multi-stem cue preview should render Drums+Vocals: energy={active_energy}"
        );

        // Live-switch Cue Preview to silent Instrumental only -> should smoothly decay to silence!
        cmd_tx
            .push(AudioCommand::SetCuePreviewStemMask(StemType::Instrumental.bit()))
            .unwrap();
        for _ in 0..4 {
            kernel.process_output(&mut out, 2);
        }
        let muted_energy: f32 = out.iter().map(|v| v.abs()).sum();
        assert!(
            muted_energy < 1e-2,
            "Cue preview should fade out unchecked stems: energy={muted_energy}"
        );

        // 2. Multi-stem whole-track preview: start with Drums active, then switch to silent Instrumental
        cmd_tx.push(AudioCommand::StopCuePreview).unwrap();
        cmd_tx
            .push(AudioCommand::LoadTrackPreviewStems {
                stems: [
                    Some(drums_buf),
                    Some(silent_buf),
                    Some(vocals_buf),
                ],
                stem_mask: StemType::Drums.bit(),
                start_sec: 0.0,
                autoplay: true,
                seq: 1,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        let tp_energy: f32 = out.iter().map(|v| v.abs()).sum();
        assert!(tp_energy > 20.0, "Track preview Drums stem should be audible");

        cmd_tx
            .push(AudioCommand::SetTrackPreviewStemMask(StemType::Instrumental.bit()))
            .unwrap();
        for _ in 0..4 {
            kernel.process_output(&mut out, 2);
        }
        let tp_muted: f32 = out.iter().map(|v| v.abs()).sum();
        assert!(tp_muted < 1e-2, "Track preview should mute unchecked stems smoothly");
    }

    #[test]
    fn toggle_slot_starts_from_silence_immediately_and_stops_on_second_press() {
        let routing = AudioRoutingConfig::default();
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(64);
        let (tel_tx, mut tel_rx) = RingBuffer::<AudioStateFrame>::new(64);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(16);

        let mut kernel = AudioKernel::new(44100, &routing, cmd_rx, tel_tx, g_tx);

        // Keep default QuantizeMode::Bar1 active — first toggle from silence must still start immediately!
        let mut samples = Vec::with_capacity(44100 * 4 * 2);
        for i in 0..44100 * 4 {
            let s = (2.0 * std::f32::consts::PI * 330.0 * i as f32 / 44100.0).sin() * 0.6;
            samples.push(s);
            samples.push(s);
        }
        let buf = Arc::new(StereoBuffer::new(samples, 44100));
        let grid = Arc::new(BeatGridData {
            beat_times: (0..16).map(|i| i as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4, 8, 12],
            avg_bpm: 120.0,
        });
        let (cam, cam_len) = LoadedSlotAudio::encode_camelot(Some("8A"));

        for slot in 0..2 {
            cmd_tx
                .push(AudioCommand::LoadSlot {
                    lane: 0,
                    slot,
                    audio: LoadedSlotAudio::single_stem(
                        StemType::Drums,
                        buf.clone(),
                        grid.clone(),
                        0,
                        4,
                        0.0,
                        WarpMode::BeatLock,
                        cam,
                        cam_len,
                        0,
                    ),
                })
                .unwrap();
        }

        // Advance the idle clock slightly so we are NOT on a bar boundary
        let mut out = vec![0.0_f32; 2048 * 2];
        kernel.process_output(&mut out, 2);

        // 1st ToggleSlot on slot 0 from complete silence -> starts IMMEDIATELY!
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        let mut last = None;
        while let Ok(f) = tel_rx.pop() {
            last = Some(f);
        }
        assert_eq!(last.unwrap().active_slots[0], Some(0));

        // While slot 0 is playing, toggling slot 1 queues it to start when slot 0 finishes;
        // pressing slot 1 again cancels the queued launch!
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 1,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        while let Ok(f) = tel_rx.pop() {
            last = Some(f);
        }
        assert_eq!(last.unwrap().queued_slots[0], Some(1));

        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 1,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        while let Ok(f) = tel_rx.pop() {
            last = Some(f);
        }
        assert_eq!(last.unwrap().queued_slots[0], None);

        // 2nd plain ToggleSlot on playing slot 0 -> arms play-to-end (exiting_slots[0] == Some(0)),
        // staying active until the end of the loop instead of cutting immediately!
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        for _ in 0..4 {
            kernel.process_output(&mut out, 2);
        }
        while let Ok(f) = tel_rx.pop() {
            last = Some(f);
        }
        assert_eq!(last.unwrap().active_slots[0], Some(0));
        assert_eq!(last.unwrap().exiting_slots[0], Some(0));

        // Plain-clicking again while still inside the loop body cancels the pending stop (keeps looping)
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        for _ in 0..4 {
            kernel.process_output(&mut out, 2);
        }
        while let Ok(f) = tel_rx.pop() {
            last = Some(f);
        }
        assert_eq!(last.unwrap().active_slots[0], Some(0));
        assert_eq!(last.unwrap().exiting_slots[0], None);

        // Re-arm play-to-end and let the 4-beat loop finish naturally -> stops at loop end!
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        for _ in 0..60 {
            kernel.process_output(&mut out, 2);
        }
        while let Ok(f) = tel_rx.pop() {
            last = Some(f);
        }
        assert_eq!(last.unwrap().active_slots[0], None);
        assert_eq!(last.unwrap().exiting_slots[0], None);

        // Re-start slot 0, then Shift+Click (immediate: true) on playing slot 0 -> stops IMMEDIATELY!
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        while let Ok(f) = tel_rx.pop() {
            last = Some(f);
        }
        assert_eq!(last.unwrap().active_slots[0], Some(0));

        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: true,
            })
            .unwrap();
        for _ in 0..4 {
            kernel.process_output(&mut out, 2);
        }
        while let Ok(f) = tel_rx.pop() {
            last = Some(f);
        }
        assert_eq!(last.unwrap().active_slots[0], None);
    }

    #[test]
    fn selecting_new_sample_waits_for_active_loop_end_and_shift_starts_immediately() {
        let routing = AudioRoutingConfig::default();
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(64);
        let (tel_tx, mut tel_rx) = RingBuffer::<AudioStateFrame>::new(256);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(32);

        let mut kernel = AudioKernel::new(44100, &routing, cmd_rx, tel_tx, g_tx);

        // 120 BPM = 22,050 frames/beat -> 8-beat (2-bar) loop = 176,400 frames!
        cmd_tx.push(AudioCommand::SetMasterBpm(120.0)).unwrap();
        let mut samples = Vec::with_capacity(44100 * 6 * 2);
        for i in 0..44100 * 6 {
            let s = (2.0 * std::f32::consts::PI * 220.0 * i as f32 / 44100.0).sin() * 0.6;
            samples.push(s);
            samples.push(s);
        }
        let buf = Arc::new(StereoBuffer::new(samples, 44100));
        let grid = Arc::new(BeatGridData {
            beat_times: (0..24).map(|i| i as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4, 8, 12, 16, 20],
            avg_bpm: 120.0,
        });
        let (cam, cam_len) = LoadedSlotAudio::encode_camelot(Some("8A"));

        for slot in 0..3 {
            cmd_tx
                .push(AudioCommand::LoadSlot {
                    lane: 3,
                    slot,
                    audio: LoadedSlotAudio::single_stem(
                        StemType::Vocals,
                        buf.clone(),
                        grid.clone(),
                        0,
                        8,
                        0.0,
                        WarpMode::BeatLock,
                        cam,
                        cam_len,
                        0,
                    ),
                })
                .unwrap();
        }

        let block_frames = 512usize;
        let mut out = vec![0.0_f32; block_frames * 2];

        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 3,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);

        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 3,
                slot: 1,
                immediate: false,
            })
            .unwrap();

        let mut total_frames = block_frames;
        let mut last = AudioStateFrame::default();
        let mut switched_at_frames = None;

        while total_frames < 220_500 {
            kernel.process_output(&mut out, 2);
            total_frames += block_frames;
            while let Ok(f) = tel_rx.pop() {
                last = f;
            }
            if switched_at_frames.is_none() && last.active_slots[3] == Some(1) {
                switched_at_frames = Some(total_frames);
            }
            if total_frames >= 100_000 && total_frames <= 170_000 {
                assert_eq!(
                    last.active_slots[3],
                    Some(0),
                    "Slot 0 must keep playing past Bar 1 until its 8-beat loop finishes (at {total_frames} frames)"
                );
                assert_eq!(
                    last.queued_slots[3],
                    Some(1),
                    "Slot 1 must stay queued/pulsing until slot 0 finishes"
                );
            }
        }

        let sw = switched_at_frames.expect("Slot 1 should have started right when slot 0 finished");
        assert!(
            sw >= 176_400 && sw <= 176_400 + 3000,
            "Expected switch right at 8-beat loop end (176,400 frames), observed at {sw}"
        );
        assert_eq!(last.active_slots[3], Some(1));
        assert_eq!(last.queued_slots[3], None);

        cmd_tx
            .push(AudioCommand::SetQuantize(QuantizeMode::Off))
            .unwrap();
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 3,
                slot: 2,
                immediate: false,
            })
            .unwrap();
        for _ in 0..4 {
            kernel.process_output(&mut out, 2);
        }
        while let Ok(f) = tel_rx.pop() {
            last = f;
        }
        assert_eq!(last.active_slots[3], Some(1));
        assert_eq!(last.queued_slots[3], Some(2));

        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 3,
                slot: 2,
                immediate: true,
            })
            .unwrap();
        for _ in 0..4 {
            kernel.process_output(&mut out, 2);
        }
        while let Ok(f) = tel_rx.pop() {
            last = f;
        }
        assert_eq!(last.active_slots[3], Some(2));
        assert_eq!(last.queued_slots[3], None);

        cmd_tx
            .push(AudioCommand::SetQuantize(QuantizeMode::Bar1))
            .unwrap();
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 3,
                slot: 0,
                immediate: true,
            })
            .unwrap();
        for _ in 0..4 {
            kernel.process_output(&mut out, 2);
        }
        while let Ok(f) = tel_rx.pop() {
            last = f;
        }
        assert_eq!(last.active_slots[3], Some(0));
        assert_eq!(last.queued_slots[3], None);
    }

    #[test]
    fn kernel_reconfigure_preserves_loaded_slots_active_playback_and_track_preview() {
        let routing_4ch = AudioRoutingConfig {
            master_channels: [2, 3],
            cue_channels: [0, 1],
            cue_mix: 0.25,
            split_cue: false,
            sample_rate: 44100,
            ..Default::default()
        };
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(64);
        let (tel_tx, mut tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(32);

        let mut kernel = AudioKernel::new(44100, &routing_4ch, cmd_rx, tel_tx, g_tx);

        let mut samples = Vec::with_capacity(44100 * 4 * 2);
        for i in 0..44100 * 4 {
            let s = (2.0 * std::f32::consts::PI * 330.0 * i as f32 / 44100.0).sin() * 0.6;
            samples.push(s);
            samples.push(s);
        }
        let buf = Arc::new(StereoBuffer::new(samples, 44100));
        let grid = Arc::new(BeatGridData {
            beat_times: (0..16).map(|i| i as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4, 8, 12],
            avg_bpm: 120.0,
        });
        let (cam, cam_len) = LoadedSlotAudio::encode_camelot(Some("8A"));

        cmd_tx.push(AudioCommand::SetQuantize(QuantizeMode::Off)).unwrap();
        for slot in 0..2 {
            cmd_tx
                .push(AudioCommand::LoadSlot {
                    lane: 0,
                    slot,
                    audio: LoadedSlotAudio::single_stem(
                        StemType::Drums,
                        buf.clone(),
                        grid.clone(),
                        0,
                        4,
                        0.0,
                        WarpMode::BeatLock,
                        cam,
                        cam_len,
                        0,
                    ),
                })
                .unwrap();
        }
        cmd_tx
            .push(AudioCommand::TriggerSlot { lane: 0, slot: 0 })
            .unwrap();

        let mut out_4ch = vec![0.0_f32; 2048 * 4];
        kernel.process_output(&mut out_4ch, 4);

        let routing_2ch = AudioRoutingConfig {
            device_name: Some("External Headphones".into()),
            master_channels: [2, 3],
            cue_channels: [0, 1],
            sample_rate: 48000,
            ..Default::default()
        };
        kernel.reconfigure(48000, &routing_2ch);

        let mut out_2ch = vec![0.0_f32; 2048 * 2];
        kernel.process_output(&mut out_2ch, 2);
        let energy_l: f32 = out_2ch.chunks_exact(2).map(|f| f[0].abs()).sum();
        let energy_r: f32 = out_2ch.chunks_exact(2).map(|f| f[1].abs()).sum();
        assert!(energy_l > 15.0, "Left channel should keep playing after device switch: {energy_l}");
        assert!(energy_r > 15.0, "Right channel should keep playing after device switch: {energy_r}");

        cmd_tx
            .push(AudioCommand::TriggerSlot { lane: 0, slot: 1 })
            .unwrap();
        kernel.process_output(&mut out_2ch, 2);
        let mut last = None;
        while let Ok(f) = tel_rx.pop() {
            last = Some(f);
        }
        assert_eq!(last.unwrap().active_slots[0], Some(1));
        let slot1_energy: f32 = out_2ch.iter().map(|v| v.abs()).sum();
        assert!(slot1_energy > 20.0, "Pre-loaded slot 1 should remain playable after device switch");

        cmd_tx.push(AudioCommand::StopAll).unwrap();
        cmd_tx
            .push(AudioCommand::LoadTrackPreview {
                buffer: buf,
                start_sec: 0.1,
                autoplay: true,
                looping: false,
                seq: 7,
            })
            .unwrap();
        kernel.process_output(&mut out_2ch, 2);
        kernel.reconfigure(44100, &AudioRoutingConfig::default());
        kernel.process_output(&mut out_2ch, 2);
        let tp_energy: f32 = out_2ch.iter().map(|v| v.abs()).sum();
        assert!(tp_energy > 20.0, "Whole-track preview should keep playing after device switch");
    }

    #[test]
    fn unsynced_prep_cue_preview_matches_whole_track_preview_speed_and_pitch() {
        let routing = AudioRoutingConfig::default();
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(64);
        let (tel_tx, mut tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(16);

        let mut kernel = AudioKernel::new(44100, &routing, cmd_rx, tel_tx, g_tx);

        // Source track is 96 BPM in 11A, while Master Clock is 140 BPM in 8A!
        let sr = 44100;
        let mut samples = Vec::with_capacity(sr * 6 * 2);
        for i in 0..sr * 6 {
            let s = (2.0 * std::f32::consts::PI * 330.0 * i as f32 / sr as f32).sin() * 0.5;
            samples.push(s);
            samples.push(s);
        }
        let buf = Arc::new(StereoBuffer::new(samples.clone(), sr as u32));
        let grid = Arc::new(BeatGridData {
            beat_times: (0..10).map(|i| i as f64 * (60.0 / 96.0)).collect(),
            downbeat_indices: vec![0, 4, 8],
            avg_bpm: 96.0,
        });
        let (cam, cam_len) = LoadedSlotAudio::encode_camelot(Some("11A"));

        cmd_tx.push(AudioCommand::SetMasterBpm(140.0)).unwrap();
        cmd_tx
            .push(AudioCommand::StartCuePreview {
                stem_type: StemType::Vocals,
                audio: LoadedSlotAudio::single_stem(
                    StemType::Vocals,
                    buf,
                    grid,
                    0,
                    4,
                    0.0,
                    WarpMode::BeatLock,
                    cam,
                    cam_len,
                    0,
                ),
                sync_to_master: false,
                seq: 1,
            })
            .unwrap();

        let mut out = vec![0.0_f32; 2048 * 2];
        kernel.process_output(&mut out, 2);

        let mut last = None;
        while let Ok(f) = tel_rx.pop() {
            last = Some(f);
        }
        let frame = last.expect("Expected telemetry frame");
        assert!(frame.cue_preview_active);
        let expected_sec = 2048.0 / sr as f64;
        assert!(
            (frame.cue_preview_position_sec - expected_sec).abs() < 1e-4,
            "Unsynced Prep audition should advance at 1.0x native speed: got {}, expected {expected_sec}",
            frame.cue_preview_position_sec
        );

        for i in 600..2048 {
            let expected = samples[i * 2];
            assert!(
                (out[i * 2] - expected).abs() < 1e-3,
                "Unsynced Prep audition deviated from raw source at frame {i}: got {}, expected {expected}",
                out[i * 2]
            );
        }
    }

    #[test]
    fn slot_waveform_peaks_track_beat_aligned_dynamics_and_multistem() {
        let sr = 44100u32;
        // 4 beats at 120 BPM = 2.0 seconds total
        let total_frames = sr as usize * 2;
        let mut drums_samples = vec![0.0_f32; total_frames * 2];
        let mut vocals_samples = vec![0.0_f32; total_frames * 2];

        // Drums loud on beats 0..2 (0.0..1.0s), silent on beats 2..4 (1.0..2.0s)
        for i in 0..(sr as usize) {
            drums_samples[i * 2] = 0.8;
            drums_samples[i * 2 + 1] = 0.8;
        }
        // Vocals loud on beats 2..4 (1.0..2.0s), silent on beats 0..2
        for i in (sr as usize)..total_frames {
            vocals_samples[i * 2] = 0.4;
            vocals_samples[i * 2 + 1] = 0.4;
        }

        let drums_buf = Arc::new(StereoBuffer::new(drums_samples, sr));
        let vocals_buf = Arc::new(StereoBuffer::new(vocals_samples, sr));
        let grid = BeatGridData {
            beat_times: (0..=4).map(|b| b as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4],
            avg_bpm: 120.0,
        };

        // 1. Single-stem drums: first half loud, second half silent
        let mut buffers: [Option<Arc<StereoBuffer>>; 3] = [None, None, None];
        buffers[StemType::Drums.index()] = Some(Arc::clone(&drums_buf));
        let single_wf = compute_slot_waveform_peaks(
            &buffers,
            StemType::Drums.bit(),
            &grid,
            0,
            4,
            None,
            None,
            32,
        );
        assert_eq!(single_wf.peaks.len(), 32);
        assert!(single_wf.peaks[..16].iter().all(|&p| p >= 240));
        assert!(single_wf.peaks[16..].iter().all(|&p| p == 0));
        assert_eq!(single_wf.stems.drums, single_wf.peaks);
        assert!(single_wf.stems.vocals.is_empty());

        // 2. Multi-stem (drums + vocals): first half full (0.8), second half half-amplitude (~0.4 -> ~128)
        buffers[StemType::Vocals.index()] = Some(Arc::clone(&vocals_buf));
        let multi_wf = compute_slot_waveform_peaks(
            &buffers,
            StemType::Drums.bit() | StemType::Vocals.bit(),
            &grid,
            0,
            4,
            None,
            None,
            32,
        );
        assert_eq!(multi_wf.peaks.len(), 32);
        assert!(multi_wf.peaks[..16].iter().all(|&p| p >= 240));
        assert!(
            multi_wf.peaks[16..].iter().all(|&p| (115..=140).contains(&p)),
            "Expected multi-stem second half around ~128, got {:?}",
            &multi_wf.peaks[16..]
        );
        // Per-stem envelopes preserve exact temporal dominance for djay-style stem coloring
        assert_eq!(multi_wf.stems.drums.len(), 32);
        assert_eq!(multi_wf.stems.vocals.len(), 32);
        assert!(multi_wf.stems.instrumental.is_empty());
        assert!(multi_wf.stems.drums[..16].iter().all(|&p| p >= 240));
        assert!(multi_wf.stems.drums[16..].iter().all(|&p| p == 0));
        assert!(multi_wf.stems.vocals[..16].iter().all(|&p| p == 0));
        assert!(multi_wf.stems.vocals[16..].iter().all(|&p| (115..=140).contains(&p)));
    }

    #[test]
    fn slot_waveform_peaks_align_transients_on_exact_beat_boundaries_without_early_bleed() {
        let sr = 44100u32;
        // 8 beats at ~128 BPM with a slightly irregular beatgrid
        let beat_times = vec![
            0.22857, 0.69524, 1.16190, 1.62857, 2.10476, 2.57143, 3.03809, 3.50476, 3.98095,
        ];
        let total_frames = ((beat_times.last().unwrap() + 0.5) * sr as f64) as usize;
        let mut drums_samples = vec![0.0_f32; total_frames * 2];

        // Place a crisp 60ms kick burst starting right ON each beat 0..8
        let kick_frames = (0.060 * sr as f64) as usize;
        for &bt in &beat_times[..8] {
            let start = (bt * sr as f64).round() as usize;
            for f in start..(start + kick_frames).min(total_frames) {
                drums_samples[f * 2] = 0.9;
                drums_samples[f * 2 + 1] = 0.9;
            }
        }

        let drums_buf = Arc::new(StereoBuffer::new(drums_samples, sr));
        let grid = BeatGridData {
            beat_times,
            downbeat_indices: vec![0, 4, 8],
            avg_bpm: 128.0,
        };
        let buffers: [Option<Arc<StereoBuffer>>; 3] = [Some(drums_buf), None, None];
        let wf = compute_slot_waveform_peaks_with_wings(
            &buffers,
            StemType::Drums.bit(),
            &grid,
            0,
            8,
            None,
            None,
            0.0,
            0.0,
            SLOT_WAVEFORM_BINS,
        );
        assert_eq!(wf.peaks.len(), SLOT_WAVEFORM_BINS);
        let bins_per_beat = SLOT_WAVEFORM_BINS / 8;
        for beat in 1..8 {
            let beat_bin = beat * bins_per_beat;
            // Bin immediately BEFORE the beat marker must remain silent (no early bleed!)
            assert_eq!(
                wf.peaks[beat_bin - 1],
                0,
                "Expected silence immediately before beat {beat} (bin {}), got {}",
                beat_bin - 1,
                wf.peaks[beat_bin - 1]
            );
            // Bin AT the beat marker must capture the full kick transient
            assert!(
                wf.peaks[beat_bin] >= 240,
                "Expected full kick peak at beat {beat} (bin {}), got {}",
                beat_bin,
                wf.peaks[beat_bin]
            );
        }
    }

    #[test]
    fn parallel_sixteen_lane_render_matches_serial_with_fx_active() {
        let routing = AudioRoutingConfig::default();
        let sr = 48000u32;

        let mut samples = Vec::with_capacity(sr as usize * 2 * 2);
        for i in 0..(sr as usize * 2) {
            let s = (2.0 * std::f32::consts::PI * 220.0 * i as f32 / sr as f32).sin() * 0.25;
            samples.push(s);
            samples.push(s * 0.8);
        }
        let buf = Arc::new(StereoBuffer::new(samples, sr));
        let grid = Arc::new(BeatGridData {
            beat_times: (0..8).map(|i| i as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4],
            avg_bpm: 120.0,
        });
        let (cam, cam_len) = LoadedSlotAudio::encode_camelot(Some("8A"));

        let build_kernel = |parallel: bool| {
            let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(256);
            let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
            let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);
            let mut k = AudioKernel::new(sr, &routing, cmd_rx, tel_tx, g_tx);
            if parallel {
                k.enable_parallel_pool(sr, 512, None);
            }
            cmd_tx.push(AudioCommand::SetQuantize(QuantizeMode::Off)).unwrap();
            let fx_kinds = [
                ColorFxKind::Space,
                ColorFxKind::DubEcho,
                ColorFxKind::Crush,
                ColorFxKind::Jet,
            ];
            for lane in 0..NUM_LANES {
                let stem = StemType::ALL[lane % StemType::ALL.len()];
                cmd_tx
                    .push(AudioCommand::SetLaneColorFx {
                        lane,
                        kind: fx_kinds[lane / 4],
                    })
                    .unwrap();
                cmd_tx
                    .push(AudioCommand::SetLaneFilter { lane, filter: 0.55 })
                    .unwrap();
                cmd_tx
                    .push(AudioCommand::LoadSlot {
                        lane,
                        slot: 0,
                        audio: LoadedSlotAudio::single_stem(
                            stem,
                            Arc::clone(&buf),
                            Arc::clone(&grid),
                            0,
                            4,
                            0.0,
                            WarpMode::BeatLock,
                            cam,
                            cam_len,
                            if lane / 4 == 1 && stem.is_pitched() { 2 } else { 0 },
                        ),
                    })
                    .unwrap();
                cmd_tx
                    .push(AudioCommand::TriggerSlot { lane, slot: 0 })
                    .unwrap();
            }
            // Test partial lane_mask FX (lanes 0, 2, 5) + Master FX (unit 2)
            cmd_tx
                .push(AudioCommand::SetFxUnitRouting {
                    unit: 0,
                    lane_mask: (1 << 0) | (1 << 2) | (1 << 5),
                    master: false,
                })
                .unwrap();
            cmd_tx
                .push(AudioCommand::SetFxUnitEnabled {
                    unit: 0,
                    enabled: true,
                })
                .unwrap();
            cmd_tx
                .push(AudioCommand::SetFxUnitRouting {
                    unit: 2,
                    lane_mask: 0,
                    master: true,
                })
                .unwrap();
            cmd_tx
                .push(AudioCommand::SetFxUnitEnabled {
                    unit: 2,
                    enabled: true,
                })
                .unwrap();
            k
        };

        let mut serial = build_kernel(false);
        let mut parallel = build_kernel(true);

        let mut out_s = vec![0.0_f32; 512 * 2];
        let mut out_p = vec![0.0_f32; 512 * 2];

        for _ in 0..8 {
            serial.process_output(&mut out_s, 2);
            parallel.process_output(&mut out_p, 2);
            let mut max_diff = 0.0_f32;
            for (&a, &b) in out_s.iter().zip(out_p.iter()) {
                assert!(a.is_finite() && b.is_finite());
                max_diff = max_diff.max((a - b).abs());
            }
            assert!(
                max_diff < 1e-5,
                "Parallel 16-lane output diverged from serial reference: max_diff={max_diff}"
            );
        }

        let energy: f32 = out_p.iter().map(|v| v.abs()).sum();
        assert!(
            energy > 10.0,
            "Expected audible 16-lane parallel output, got energy={energy}"
        );
    }

    #[test]
    fn quantized_launch_is_sub_block_sample_accurate_across_lanes() {
        let routing = AudioRoutingConfig::default();
        let sr = 44100u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(128);
        let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);
        let mut kernel = AudioKernel::new(sr, &routing, cmd_rx, tel_tx, g_tx);

        let buf = Arc::new(StereoBuffer::new(vec![0.3; sr as usize * 4 * 2], sr));
        let grid = Arc::new(BeatGridData {
            beat_times: (0..9).map(|i| i as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4, 8],
            avg_bpm: 120.0,
        });
        let (cam, cam_len) = LoadedSlotAudio::encode_camelot(Some("8A"));
        let slot_audio = LoadedSlotAudio::single_stem(
            StemType::Drums,
            buf,
            grid,
            0,
            8,
            0.0,
            WarpMode::BeatLock,
            cam,
            cam_len,
            0,
        );

        cmd_tx.push(AudioCommand::SetMasterBpm(120.0)).unwrap();
        cmd_tx
            .push(AudioCommand::SetQuantize(QuantizeMode::Beat1))
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: slot_audio.clone(),
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 7,
                slot: 0,
                audio: slot_audio,
            })
            .unwrap();
        // Start Lane 0 immediately at beat 0
        cmd_tx
            .push(AudioCommand::TriggerSlot { lane: 0, slot: 0 })
            .unwrap();

        let mut out = vec![0.0_f32; 512 * 2];
        for _ in 0..10 {
            kernel.process_output(&mut out, 2);
        }

        // Schedule Lane 7 quantized on Beat 1
        cmd_tx
            .push(AudioCommand::TriggerSlot { lane: 7, slot: 0 })
            .unwrap();
        for _ in 0..45 {
            kernel.process_output(&mut out, 2);
        }

        let phase_0 = kernel.voice(0).progress() * 8.0;
        let phase_7 = kernel.voice(7).progress() * 8.0;
        let phase_diff = ((phase_0 as f64 - phase_7 as f64) + 0.5).rem_euclid(1.0) - 0.5;
        assert!(
            phase_diff.abs() < 0.003,
            "Sub-block quantized launch out of phase! phase_0={phase_0:.4}, phase_7={phase_7:.4}, diff={phase_diff:.5}"
        );
    }

    #[test]
    fn oneshot_sample_fires_immediately_and_auto_stops_on_completion() {
        let routing = AudioRoutingConfig::default();
        let sr = 44100u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(128);
        let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);
        let mut kernel = AudioKernel::new(sr, &routing, cmd_rx, tel_tx, g_tx);

        let buf = Arc::new(StereoBuffer::new(vec![0.4; sr as usize * 2], sr));
        let grid = Arc::new(BeatGridData {
            beat_times: (0..5).map(|i| i as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4],
            avg_bpm: 120.0,
        });
        let (cam, cam_len) = LoadedSlotAudio::encode_camelot(Some("8A"));
        let mut slot_audio = LoadedSlotAudio::single_stem(
            StemType::Vocals,
            buf,
            grid,
            0,
            2,
            0.0,
            WarpMode::BeatLock,
            cam,
            cam_len,
            0,
        );
        slot_audio.play_mode = SamplePlayMode::OneShot;
        slot_audio.quantize_oneshot = false;
        slot_audio.warp_enabled = false;
        slot_audio.start_sec = Some(0.0);
        slot_audio.end_sec = Some(0.20);

        cmd_tx
            .push(AudioCommand::SetQuantize(QuantizeMode::Bar1))
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: slot_audio,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();

        let mut out = vec![0.0_f32; 512 * 2];
        kernel.process_output(&mut out, 2);
        assert_eq!(
            kernel.voice(0).active_slot,
            Some(0),
            "Unquantized one-shot should fire immediately on first block"
        );
        let initial_energy: f32 = out.iter().map(|v| v.abs()).sum();
        assert!(
            initial_energy > 1.0,
            "One-shot should output audible signal immediately"
        );

        for _ in 0..25 {
            kernel.process_output(&mut out, 2);
        }
        assert_eq!(
            kernel.voice(0).active_slot,
            None,
            "One-shot sample should auto-stop after finishing instead of looping"
        );
    }

    #[test]
    fn one_shot_repress_restarts_and_shift_press_stops() {
        let routing = AudioRoutingConfig::default();
        let sr = 44100u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(128);
        let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);
        let mut kernel = AudioKernel::new(sr, &routing, cmd_rx, tel_tx, g_tx);

        let buf = Arc::new(StereoBuffer::new(vec![0.4; sr as usize * 2 * 2], sr));
        let grid = Arc::new(BeatGridData {
            beat_times: (0..9).map(|i| i as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4, 8],
            avg_bpm: 120.0,
        });
        let (cam, cam_len) = LoadedSlotAudio::encode_camelot(Some("8A"));
        let mut oneshot = LoadedSlotAudio::single_stem(
            StemType::Vocals,
            buf.clone(),
            grid.clone(),
            0,
            4,
            0.0,
            WarpMode::BeatLock,
            cam,
            cam_len,
            0,
        );
        oneshot.play_mode = SamplePlayMode::OneShot;
        oneshot.quantize_oneshot = false;
        oneshot.warp_enabled = false;
        oneshot.start_sec = Some(0.0);
        oneshot.end_sec = Some(1.0);

        let loop_slot = LoadedSlotAudio::single_stem(
            StemType::Drums,
            buf,
            grid,
            0,
            4,
            0.0,
            WarpMode::BeatLock,
            cam,
            cam_len,
            0,
        );

        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: oneshot,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 1,
                audio: loop_slot,
            })
            .unwrap();

        let mut out = vec![0.0_f32; 512 * 2];

        // Shift-press on an idle one-shot must NOT start it
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: true,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert_eq!(kernel.voice(0).active_slot, None);

        // Plain press starts the one-shot immediately
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        for _ in 0..40 {
            kernel.process_output(&mut out, 2);
        }
        assert_eq!(kernel.voice(0).active_slot, Some(0));
        let mid_progress = kernel.voice(0).progress();
        assert!(
            mid_progress > 0.35,
            "One-shot should have progressed past 35% after ~0.46s, got {mid_progress}"
        );

        // Pressing the button again while active restarts from the beginning instead of stopping
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert_eq!(
            kernel.voice(0).active_slot,
            Some(0),
            "Pressing an active one-shot again must keep playing (not stop)"
        );
        assert!(!kernel.voice(0).is_stopping());
        let restarted_progress = kernel.voice(0).progress();
        assert!(
            restarted_progress < 0.1,
            "Repressed one-shot should restart near 0.0, got {restarted_progress}"
        );

        // Shift-press stops the active one-shot
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: true,
            })
            .unwrap();
        for _ in 0..4 {
            kernel.process_output(&mut out, 2);
        }
        assert_eq!(
            kernel.voice(0).active_slot,
            None,
            "Shift-press on an active one-shot should stop it"
        );

        // Shift-pressing an idle one-shot must not stop a different playing slot on the same lane
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 1,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert_eq!(kernel.voice(0).active_slot, Some(1));

        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: true,
            })
            .unwrap();
        for _ in 0..4 {
            kernel.process_output(&mut out, 2);
        }
        assert_eq!(
            kernel.voice(0).active_slot,
            Some(1),
            "Shift-press on idle one-shot slot 0 must not stop active loop slot 1"
        );
    }

    #[test]
    fn quantized_one_shot_repress_retriggers_and_shift_press_cancels_and_stops() {
        let routing = AudioRoutingConfig::default();
        let sr = 44100u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(128);
        let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);
        let mut kernel = AudioKernel::new(sr, &routing, cmd_rx, tel_tx, g_tx);

        let buf = Arc::new(StereoBuffer::new(vec![0.4; sr as usize * 4 * 2], sr));
        let grid = Arc::new(BeatGridData {
            beat_times: (0..17).map(|i| i as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4, 8, 12, 16],
            avg_bpm: 120.0,
        });
        let (cam, cam_len) = LoadedSlotAudio::encode_camelot(Some("8A"));

        let mut q_oneshot = LoadedSlotAudio::single_stem(
            StemType::Vocals,
            buf.clone(),
            grid.clone(),
            0,
            8,
            0.0,
            WarpMode::BeatLock,
            cam,
            cam_len,
            0,
        );
        q_oneshot.play_mode = SamplePlayMode::OneShot;
        q_oneshot.quantize_oneshot = true;
        q_oneshot.warp_enabled = false;
        q_oneshot.start_sec = Some(0.0);
        q_oneshot.end_sec = Some(1.5);

        let bg_loop = LoadedSlotAudio::single_stem(
            StemType::Drums,
            buf,
            grid,
            0,
            8,
            0.0,
            WarpMode::BeatLock,
            cam,
            cam_len,
            0,
        );

        cmd_tx.push(AudioCommand::SetMasterBpm(120.0)).unwrap();
        cmd_tx
            .push(AudioCommand::SetQuantize(QuantizeMode::Beat1))
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: q_oneshot,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 1,
                slot: 0,
                audio: bg_loop,
            })
            .unwrap();
        // Start background loop on Lane 1 so another lane is active and quantize applies
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 1,
                slot: 0,
                immediate: false,
            })
            .unwrap();

        let mut out = vec![0.0_f32; 512 * 2];
        kernel.process_output(&mut out, 2);

        // Plain press queues the quantized one-shot; Shift-press cancels it
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert_eq!(kernel.quantizer.queued_slot(0), Some(0));
        assert_eq!(kernel.voice(0).active_slot, None);

        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: true,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert_eq!(kernel.quantizer.queued_slot(0), None);
        assert_eq!(kernel.voice(0).active_slot, None);

        // Queue again and let it fire on the next beat (0.5s = ~44 blocks at 512 frames)
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        for _ in 0..50 {
            kernel.process_output(&mut out, 2);
        }
        assert_eq!(kernel.voice(0).active_slot, Some(0));
        assert_eq!(kernel.quantizer.queued_slot(0), None);

        // Pressing again while playing schedules a quantized retrigger instead of stopping
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert_eq!(kernel.voice(0).active_slot, Some(0));
        assert!(!kernel.voice(0).is_stopping());
        assert_eq!(kernel.quantizer.queued_slot(0), Some(0));

        // Shift-press clears the queued retrigger AND stops the playing one-shot
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: true,
            })
            .unwrap();
        for _ in 0..4 {
            kernel.process_output(&mut out, 2);
        }
        assert_eq!(kernel.quantizer.queued_slot(0), None);
        assert_eq!(kernel.voice(0).active_slot, None);
    }

    #[test]
    fn lanes_support_per_sample_key_sync_toggle() {
        let routing = AudioRoutingConfig::default();
        let sr = 44100u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(128);
        let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);
        let mut kernel = AudioKernel::new(sr, &routing, cmd_rx, tel_tx, g_tx);

        let buf = Arc::new(StereoBuffer::new(vec![0.3; sr as usize * 4 * 2], sr));
        let grid = Arc::new(BeatGridData {
            beat_times: (0..9).map(|i| i as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4, 8],
            avg_bpm: 120.0,
        });
        let (cam, cam_len) = LoadedSlotAudio::encode_camelot(Some("8A"));
        let mut slot_audio = LoadedSlotAudio::single_stem(
            StemType::Instrumental,
            buf,
            grid,
            0,
            8,
            0.0,
            WarpMode::BeatLock,
            cam,
            cam_len,
            0,
        );
        slot_audio.key_sync = false;

        // Load Instrumental sample into Lane 0, set Master Key to 10A (+2 semitones away)
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 2,
                audio: slot_audio,
            })
            .unwrap();
        let (k_bytes, k_len) = encode_camelot_bytes("10A");
        cmd_tx
            .push(AudioCommand::SetMasterKey {
                camelot_bytes: k_bytes,
                camelot_len: k_len,
                allow_adjacent: true,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::TriggerSlot { lane: 0, slot: 2 })
            .unwrap();

        let mut out = vec![0.0_f32; 512 * 2];
        kernel.process_output(&mut out, 2);
        assert_eq!(kernel.voice(0).active_slot, Some(2));
        assert_eq!(
            kernel.voice(0).warper_pitch_semitones(StemType::Instrumental),
            0,
            "Sample with key_sync=false should not be pitched to Master Key"
        );

        cmd_tx
            .push(AudioCommand::SetSlotKeySync {
                lane: 0,
                slot: 2,
                key_sync: true,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert_eq!(
            kernel.voice(0).warper_pitch_semitones(StemType::Instrumental),
            2,
            "Sample with key_sync=true should pitch-shift +2st from 8A to 10A"
        );
    }

    #[test]
    fn move_or_swap_slot_across_lanes_and_within_lane() {
        let routing = AudioRoutingConfig::default();
        let sr = 44100u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(128);
        let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);
        let mut kernel = AudioKernel::new(sr, &routing, cmd_rx, tel_tx, g_tx);

        let grid = Arc::new(BeatGridData {
            beat_times: (0..17).map(|i| i as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4, 8, 12, 16],
            avg_bpm: 120.0,
        });
        let make_slot = |stem: StemType, amp: f32| {
            let buf = Arc::new(StereoBuffer::new(vec![amp; sr as usize * 4 * 2], sr));
            let (cam, cam_len) = LoadedSlotAudio::encode_camelot(Some("8A"));
            LoadedSlotAudio::single_stem(
                stem,
                buf,
                Arc::clone(&grid),
                0,
                8,
                0.0,
                WarpMode::BeatLock,
                cam,
                cam_len,
                0,
            )
        };

        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: make_slot(StemType::Instrumental, 0.25),
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 1,
                audio: make_slot(StemType::Drums, 0.45),
            })
            .unwrap();

        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: true,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 1,
                immediate: false,
            })
            .unwrap();

        let mut out = vec![0.0_f32; 512 * 2];
        kernel.process_output(&mut out, 2);
        assert_eq!(kernel.voice(0).active_slot, Some(0));
        assert_eq!(kernel.quantizer.queued_slot(0), Some(1));

        // 1. Move queued Slot 1 from Lane 0 to empty Lane 1 Slot 0
        cmd_tx
            .push(AudioCommand::MoveOrSwapSlot {
                src_lane: 0,
                src_slot: 1,
                dst_lane: 1,
                dst_slot: 0,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);

        assert_eq!(kernel.voice(0).active_slot, Some(0));
        assert!(!kernel.voice(0).is_stopping());
        assert_eq!(kernel.quantizer.queued_slot(0), None);
        assert!(kernel.voice(0).slots[1].is_none());
        assert!(kernel.voice(1).slots[0].is_some());
        assert_eq!(
            kernel.voice(1).slots[0].as_ref().unwrap().active_stem_mask,
            StemType::Drums.bit()
        );

        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 1,
                slot: 0,
                immediate: true,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert_eq!(kernel.voice(0).active_slot, Some(0));
        assert_eq!(kernel.voice(1).active_slot, Some(0));

        // 2. Reorder within Lane 0: move playing Slot 0 to Slot 3
        cmd_tx
            .push(AudioCommand::MoveOrSwapSlot {
                src_lane: 0,
                src_slot: 0,
                dst_lane: 0,
                dst_slot: 3,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert_eq!(kernel.voice(0).active_slot, Some(3));
        assert!(!kernel.voice(0).is_stopping());
        assert!(kernel.voice(0).slots[0].is_none());
        assert!(kernel.voice(0).slots[3].is_some());

        // 3. Cross-bank swap: swap Lane 1 Slot 0 (Drums) with Lane 10 Slot 2 (Instrumental)
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 10,
                slot: 2,
                audio: make_slot(StemType::Instrumental, 0.35),
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::MoveOrSwapSlot {
                src_lane: 1,
                src_slot: 0,
                dst_lane: 10,
                dst_slot: 2,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert_eq!(
            kernel.voice(1).slots[0].as_ref().unwrap().active_stem_mask,
            StemType::Instrumental.bit()
        );
        assert_eq!(
            kernel.voice(10).slots[2].as_ref().unwrap().active_stem_mask,
            StemType::Drums.bit()
        );
    }

    #[test]
    fn stop_and_pause_cancel_in_flight_track_preview_decode_requests() {
        let routing = AudioRoutingConfig::default();
        let (cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(64);
        let (tel_tx, tel_rx) = RingBuffer::<AudioStateFrame>::new(16);
        let (g_tx, g_rx) = RingBuffer::<DeferredDrop>::new(64);
        let kernel = Arc::new(Mutex::new(AudioKernel::new(
            44100, &routing, cmd_rx, tel_tx, g_tx,
        )));

        let engine = AudioEngine {
            inner: Mutex::new(EngineInner {
                stream: None,
                kernel: Arc::clone(&kernel),
                active_device: None,
                routing,
                cmd_tx,
                telemetry_rx: tel_rx,
                garbage_rx: g_rx,
                last_frame: AudioStateFrame::default(),
                master_bpm: 124.0,
                master_camelot: "8A".into(),
                allow_adjacent_key: true,
                quantize: QuantizeMode::Bar1,
                playing: true,
                lanes: std::array::from_fn(|_| MirrorLane::new()),
                fx_units: std::array::from_fn(FxUnitSnapshot::default_unit),
                fx_plugin_handles: std::array::from_fn(|_| None),
                plugin_catalog: None,
                cue_preview_loop_id: None,
                cue_preview_loaded_mask: 0,
                cue_preview_position_sec: 0.0,
                cue_preview_seq: 0,
                track_preview_track_id: None,
                track_preview_playing: false,
                track_preview_position_sec: 0.0,
                track_preview_duration_sec: 0.0,
                track_preview_seq: 0,
                recorder: None,
                last_recording_path: None,
            }),
            buffer_cache: Arc::new(AudioBufferCache::default()),
            structural_rev: AtomicU64::new(1),
            waveform_rev: AtomicU64::new(1),
            cue_preview_gen: AtomicU64::new(0),
            track_preview_gen: AtomicU64::new(0),
        };

        let buf = Arc::new(StereoBuffer::new(vec![0.25_f32; 44100 * 2], 44100));

        // 1. Navigating away (stop_track_preview) cancels an in-flight full-track decode
        let req1 = engine.begin_track_preview_request();
        engine.stop_track_preview();
        assert!(!engine.load_track_preview_if_current(
            req1,
            "track-1".into(),
            Arc::clone(&buf),
            0.0,
            true,
        ));
        assert!(!engine.is_track_preview_loaded("track-1"));
        assert!(!engine.telemetry().track_preview_playing);

        // 2. Pausing before the first decode completes also cancels an in-flight stem decode
        let req2 = engine.begin_track_preview_request();
        assert!(!engine.set_track_preview_playing(false));
        assert!(!engine.load_track_preview_stems_if_current(
            req2,
            "track-2".into(),
            [Some(Arc::clone(&buf)), None, None],
            &[StemType::Drums],
            0.0,
            true,
        ));
        assert!(!engine.is_track_preview_loaded("track-2"));
        assert!(!engine.telemetry().track_preview_playing);

        // 3. A current (uncancelled) request succeeds and starts playback
        let req3 = engine.begin_track_preview_request();
        assert!(engine.load_track_preview_if_current(
            req3,
            "track-3".into(),
            Arc::clone(&buf),
            0.0,
            true,
        ));
        assert!(engine.is_track_preview_loaded("track-3"));
        assert!(engine.telemetry().track_preview_playing);

        // 4. Subsequent stop_track_preview stops playback cleanly
        engine.stop_track_preview();
        assert!(!engine.telemetry().track_preview_playing);
    }

    /// Build a synthetic beat-pulse stem with sharp 4ms tone bursts centered on each beat.
    fn make_pulse_slot(
        stem: StemType,
        bpm: f64,
        start_beat: usize,
        end_beat: usize,
        pickup_ms: f64,
        sr: u32,
        semitone_override: i32,
    ) -> LoadedSlotAudio {
        let total_beats = end_beat + 4;
        let beat_sec = 60.0 / bpm;
        let total_frames = ((total_beats as f64 + 2.0) * beat_sec * sr as f64).ceil() as usize;
        let mut samples = vec![0.0_f32; total_frames * 2];
        for f in 0..total_frames {
            let bed =
                (2.0 * std::f64::consts::PI * 110.0 * f as f64 / sr as f64).sin() as f32 * 0.015;
            samples[f * 2] = bed;
            samples[f * 2 + 1] = bed;
        }
        let pulse_half = (sr as f64 * 0.002).round() as isize;
        let mut beat_times = Vec::with_capacity(total_beats + 1);
        for b in 0..=total_beats {
            let t = b as f64 * beat_sec;
            beat_times.push(t);
            let center = (t * sr as f64).round() as isize;
            for d in -pulse_half..=pulse_half {
                let idx = center + d;
                if idx >= 0 && (idx as usize) < total_frames {
                    let u = d as f32 / (pulse_half.max(1) as f32);
                    let env = 0.5 * (1.0 + (std::f32::consts::PI * u).cos());
                    let burst = env
                        * 0.85
                        * (2.0 * std::f32::consts::PI * 1000.0 * (d as f32) / sr as f32).cos();
                    samples[idx as usize * 2] += burst;
                    samples[idx as usize * 2 + 1] += burst;
                }
            }
        }
        let downbeats = (0..=total_beats).step_by(4).collect();
        let buf = Arc::new(StereoBuffer::new(samples, sr));
        let grid = Arc::new(BeatGridData {
            beat_times,
            downbeat_indices: downbeats,
            avg_bpm: bpm,
        });
        let (cam, cam_len) = LoadedSlotAudio::encode_camelot(Some("8A"));
        LoadedSlotAudio::single_stem(
            stem,
            buf,
            grid,
            start_beat,
            end_beat,
            pickup_ms,
            WarpMode::BeatLock,
            cam,
            cam_len,
            semitone_override,
        )
    }

    fn find_transient_offset_ms(
        mono: &[f32],
        expected_frame: usize,
        window_frames: usize,
        sr: u32,
    ) -> f64 {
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
        assert!(
            best_val > 0.10,
            "Missing beat transient near frame {expected_frame} (peak={best_val:.3})"
        );
        (best_idx as f64 - expected_frame as f64) * 1000.0 / sr as f64
    }

    #[test]
    fn quantized_launch_with_pickup_ms_lands_downbeat_on_exact_master_beat() {
        let routing = AudioRoutingConfig::default();
        let sr = 44100u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(128);
        let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);
        let mut kernel = AudioKernel::new(sr, &routing, cmd_rx, tel_tx, g_tx);

        // Lane 0: 125 BPM drums (no pickup); Lane 1: 104 BPM vocals with 240ms pickup starting at beat 4
        let drums = make_pulse_slot(StemType::Drums, 125.0, 0, 16, 0.0, sr, 0);
        let vocals = make_pulse_slot(StemType::Vocals, 104.0, 4, 20, 240.0, sr, 0);

        cmd_tx.push(AudioCommand::SetMasterBpm(125.0)).unwrap();
        cmd_tx
            .push(AudioCommand::SetQuantize(QuantizeMode::Bar1))
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: drums,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 1,
                slot: 0,
                audio: vocals,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();

        let block = 512usize;
        let mut out = vec![0.0_f32; block * 2];
        // Advance ~1.5 beats into Bar 1
        for _ in 0..60 {
            kernel.process_output(&mut out, 2);
        }
        // Queue Lane 1 (with 240ms pickup) for Bar 2 (beat 4.0)
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 1,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        // Mute Lane 0 right after bar 2 starts so we can measure Lane 1's exact transients on beats 5..8!
        for _ in 0..120 {
            kernel.process_output(&mut out, 2);
        }

        // Verify Lane 0 and Lane 1 loop beat phases are dead-locked (< 0.005 beats error, NOT 0.42 beats late!)
        let phase_0 = kernel.voice(0).progress() * 16.0;
        let phase_1 = kernel.voice(1).progress() * 16.0;
        let beat_diff = ((phase_0 as f64 - phase_1 as f64) + 0.5).rem_euclid(1.0) - 0.5;
        assert!(
            beat_diff.abs() < 0.005,
            "Vocal with 240ms pickup misaligned after quantized Bar1 launch! phase_0={phase_0:.4}, phase_1={phase_1:.4}, diff={beat_diff:.5}"
        );
    }

    #[test]
    fn immediate_shift_or_quantize_off_launch_aligns_beats_to_active_lanes() {
        let routing = AudioRoutingConfig::default();
        let sr = 44100u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(128);
        let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);
        let mut kernel = AudioKernel::new(sr, &routing, cmd_rx, tel_tx, g_tx);

        let drums = make_pulse_slot(StemType::Drums, 124.0, 0, 16, 0.0, sr, 0);
        let vox = make_pulse_slot(StemType::Vocals, 104.0, 4, 20, 0.0, sr, 0);

        cmd_tx.push(AudioCommand::SetMasterBpm(125.0)).unwrap();
        cmd_tx
            .push(AudioCommand::SetQuantize(QuantizeMode::Bar1))
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: drums,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 1,
                slot: 0,
                audio: vox,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();

        let mut out = vec![0.0_f32; 512 * 2];
        // Advance to mid-bar (around beat 2.63)
        for _ in 0..109 {
            kernel.process_output(&mut out, 2);
        }

        // Shift+Click (immediate) Lane 1 mid-bar: MUST start immediately AND beat-align to Lane 0!
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 1,
                slot: 0,
                immediate: true,
            })
            .unwrap();
        for _ in 0..20 {
            kernel.process_output(&mut out, 2);
        }

        let phase_0 = kernel.voice(0).progress() * 16.0;
        let phase_1 = kernel.voice(1).progress() * 16.0;
        let bar_diff = ((phase_0 as f64 - phase_1 as f64) + 2.0).rem_euclid(4.0) - 2.0;
        assert!(
            bar_diff.abs() < 0.005,
            "Immediate mid-bar launch out of beat/bar sync! phase_0={phase_0:.4}, phase_1={phase_1:.4}, bar_diff={bar_diff:.5}"
        );
    }

    #[test]
    fn switching_from_unquantized_oneshot_to_loop_quantizes_to_master_grid() {
        let routing = AudioRoutingConfig::default();
        let sr = 44100u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(128);
        let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);
        let mut kernel = AudioKernel::new(sr, &routing, cmd_rx, tel_tx, g_tx);

        let drums = make_pulse_slot(StemType::Drums, 125.0, 0, 16, 0.0, sr, 0);
        let mut oneshot = make_pulse_slot(StemType::Vocals, 104.0, 0, 8, 0.0, sr, 0);
        oneshot.play_mode = SamplePlayMode::OneShot;
        oneshot.quantize_oneshot = false;
        let vox_loop = make_pulse_slot(StemType::Vocals, 104.0, 0, 16, 0.0, sr, 0);

        cmd_tx.push(AudioCommand::SetMasterBpm(125.0)).unwrap();
        cmd_tx
            .push(AudioCommand::SetQuantize(QuantizeMode::Bar1))
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 1,
                slot: 0,
                audio: drums,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: oneshot,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 1,
                audio: vox_loop,
            })
            .unwrap();

        // Start Drums on Lane 1
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 1,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        let mut out = vec![0.0_f32; 512 * 2];
        // Advance ~1.4 beats (off-beat)
        for _ in 0..58 {
            kernel.process_output(&mut out, 2);
        }

        // Fire unquantized One-Shot on Lane 0 (starts off-beat!)
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert_eq!(kernel.voice(0).active_slot, Some(0));

        // Now click VOX loop (Slot 1) in Lane 0 while One-Shot is playing:
        // Must quantize to Master Clock Bar 2 (beat 4.0) instead of chaining off the off-beat One-Shot end!
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 1,
                immediate: false,
            })
            .unwrap();
        for _ in 0..140 {
            kernel.process_output(&mut out, 2);
        }

        assert_eq!(kernel.voice(0).active_slot, Some(1));
        let phase_drums = kernel.voice(1).progress() * 16.0;
        let phase_vox = kernel.voice(0).progress() * 16.0;
        let bar_diff = ((phase_drums as f64 - phase_vox as f64) + 2.0).rem_euclid(4.0) - 2.0;
        assert!(
            bar_diff.abs() < 0.005,
            "VOX loop chained off unquantized one-shot out of sync! drums={phase_drums:.4}, vox={phase_vox:.4}, diff={bar_diff:.5}"
        );
    }

    #[test]
    fn trigger_scene_starts_and_stops_all_lanes_on_exact_same_beat() {
        let routing = AudioRoutingConfig::default();
        let sr = 44100u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(128);
        let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);
        let mut kernel = AudioKernel::new(sr, &routing, cmd_rx, tel_tx, g_tx);

        let slot_a = make_pulse_slot(StemType::Drums, 124.0, 0, 16, 0.0, sr, 0);
        let slot_b = make_pulse_slot(StemType::Vocals, 104.0, 0, 16, 0.0, sr, 0);
        let slot_c = make_pulse_slot(StemType::Instrumental, 134.0, 0, 16, 0.0, sr, 0);

        cmd_tx.push(AudioCommand::SetMasterBpm(125.0)).unwrap();
        cmd_tx
            .push(AudioCommand::SetQuantize(QuantizeMode::Bar1))
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: slot_a,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 1,
                slot: 0,
                audio: slot_b,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 2,
                slot: 0,
                audio: slot_c,
            })
            .unwrap();

        // 1. Trigger Scene [lane 0, lane 1] from silence: BOTH must launch immediately at beat 0!
        let mut scene1 = [None; NUM_LANES];
        scene1[0] = Some(0);
        scene1[1] = Some(0);
        cmd_tx
            .push(AudioCommand::TriggerScene { slots: scene1 })
            .unwrap();

        let mut out = vec![0.0_f32; 512 * 2];
        kernel.process_output(&mut out, 2);
        assert_eq!(kernel.voice(0).active_slot, Some(0));
        assert_eq!(
            kernel.voice(1).active_slot,
            Some(0),
            "All lanes in a scene triggered from silence must start together on beat 0!"
        );
        assert!(
            (kernel.voice(0).progress() - kernel.voice(1).progress()).abs() < 1e-4,
            "Scene lanes must have identical phase"
        );

        // 2. While playing mid-bar (~beat 1.5), trigger Scene 2 [lane 2 only]:
        //    Lane 0 & 1 must NOT stop early, and Lane 2 must launch quantized on Bar 2 together with their stop!
        for _ in 0..60 {
            kernel.process_output(&mut out, 2);
        }
        let mut scene2 = [None; NUM_LANES];
        scene2[2] = Some(0);
        cmd_tx
            .push(AudioCommand::TriggerScene { slots: scene2 })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert_eq!(kernel.voice(0).active_slot, Some(0));
        assert!(!kernel.voice(0).is_stopping());
        assert_eq!(kernel.voice(2).active_slot, None);
        assert_eq!(kernel.quantizer.queued_slot(2), Some(0));

        // Advance past Bar 2 (beat 4.0)
        for _ in 0..130 {
            kernel.process_output(&mut out, 2);
        }
        assert_eq!(kernel.voice(0).active_slot, None);
        assert_eq!(kernel.voice(1).active_slot, None);
        assert_eq!(kernel.voice(2).active_slot, Some(0));
    }

    #[test]
    fn quantized_multi_bpm_launches_align_actual_audio_transients_tightly() {
        // Reproduces the exact screenshot scenario at 125 BPM Master:
        // - 104 BPM Vocals (+20.2%, preset_default)
        // - 124 BPM Drums (+0.8%, preset_cheaper)
        // - 134 BPM Drums (-6.7%, preset_cheaper)
        let out_sr = 48000u32;
        let src_sr = 44100u32;
        let master_bpm = 125.0_f64;
        let block = 512usize;

        let render_isolated_quantized = |stem: StemType, bpm: f64, semitones: i32| -> Vec<f32> {
            let routing = AudioRoutingConfig::default();
            let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(128);
            let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
            let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);
            let mut kernel = AudioKernel::new(out_sr, &routing, cmd_rx, tel_tx, g_tx);

            // Muted reference lane running from beat 0 so Lane 1 launches quantized on Bar 2 (beat 4.0)
            let ref_slot = make_pulse_slot(StemType::Drums, master_bpm, 0, 16, 0.0, src_sr, 0);
            let target_slot = make_pulse_slot(stem, bpm, 4, 20, 0.0, src_sr, semitones);

            cmd_tx.push(AudioCommand::SetMasterBpm(master_bpm)).unwrap();
            cmd_tx
                .push(AudioCommand::SetQuantize(QuantizeMode::Bar1))
                .unwrap();
            cmd_tx
                .push(AudioCommand::SetLaneMute {
                    lane: 0,
                    muted: true,
                })
                .unwrap();
            cmd_tx
                .push(AudioCommand::LoadSlot {
                    lane: 0,
                    slot: 0,
                    audio: ref_slot,
                })
                .unwrap();
            cmd_tx
                .push(AudioCommand::LoadSlot {
                    lane: 1,
                    slot: 0,
                    audio: target_slot,
                })
                .unwrap();
            cmd_tx
                .push(AudioCommand::ToggleSlot {
                    lane: 0,
                    slot: 0,
                    immediate: false,
                })
                .unwrap();

            let mut out = vec![0.0_f32; block * 2];
            let mut mono = Vec::with_capacity(block * 520);
            for blk in 0..520 {
                if blk == 37 {
                    // Queue Lane 1 mid-bar (~beat 0.8) so it launches sub-block sample-accurately on Beat 4.0!
                    cmd_tx
                        .push(AudioCommand::ToggleSlot {
                            lane: 1,
                            slot: 0,
                            immediate: false,
                        })
                        .unwrap();
                }
                kernel.process_output(&mut out, 2);
                for i in 0..block {
                    mono.push(out[i * 2]);
                }
            }
            mono
        };

        let vox_104 = render_isolated_quantized(StemType::Vocals, 104.0, 2);
        let drm_124 = render_isolated_quantized(StemType::Drums, 124.0, 0);
        let drm_134 = render_isolated_quantized(StemType::Drums, 134.0, 0);

        let beat_frames = (60.0 / master_bpm) * out_sr as f64;
        let search_win = (out_sr as f64 * 0.12) as usize;
        // Check beats 5..=10 (after quantized launch on beat 4.0!)
        for beat in 5..=10 {
            let expected = (beat as f64 * beat_frames).round() as usize;
            let err_104 = find_transient_offset_ms(&vox_104, expected, search_win, out_sr);
            let err_124 = find_transient_offset_ms(&drm_124, expected, search_win, out_sr);
            let err_134 = find_transient_offset_ms(&drm_134, expected, search_win, out_sr);
            assert!(
                err_104.abs() < 8.0,
                "Beat {beat}: 104 BPM (+20.2%, +2st) Vocals misaligned by {err_104:+.2} ms"
            );
            assert!(
                err_124.abs() < 8.0,
                "Beat {beat}: 124 BPM (+0.8%) Drums misaligned by {err_124:+.2} ms"
            );
            assert!(
                err_134.abs() < 8.0,
                "Beat {beat}: 134 BPM (-6.7%) Drums misaligned by {err_134:+.2} ms"
            );
        }
    }

    #[test]
    fn default_fx_units_start_off_and_unassigned() {
        let routing = AudioRoutingConfig::default();
        let (_cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(16);
        let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(8);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(8);
        let kernel = AudioKernel::new(44100, &routing, cmd_rx, tel_tx, g_tx);

        for unit_idx in 0..4 {
            let snap = FxUnitSnapshot::default_unit(unit_idx);
            assert!(!snap.enabled, "FX unit {unit_idx} snapshot should start off");
            assert_eq!(snap.lane_mask, 0, "FX unit {unit_idx} snapshot should have no lanes assigned");
            assert!(!snap.master, "FX unit {unit_idx} snapshot should not be routed to master");

            let dsp_unit = &kernel.fx_units[unit_idx];
            assert!(!dsp_unit.enabled, "FX unit {unit_idx} DSP should start off");
            assert_eq!(dsp_unit.lane_mask, 0, "FX unit {unit_idx} DSP should have no lanes assigned");
            assert!(!dsp_unit.master, "FX unit {unit_idx} DSP should not be routed to master");
        }
    }

    #[test]
    fn set_slot_active_stems_mutes_and_restores_stem_lanes_live() {
        let routing = AudioRoutingConfig::default();
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(32);
        let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(8);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(32);
        let mut kernel = AudioKernel::new(44100, &routing, cmd_rx, tel_tx, g_tx);

        let sr = 44100u32;
        let frames = sr as usize * 4;
        // Distinct tones per stem so we can verify stem muting/unmuting cleanly
        let make_tone = |amp: f32, freq: f32| {
            let mut samples = Vec::with_capacity(frames * 2);
            for i in 0..frames {
                let s = amp * (2.0 * std::f32::consts::PI * freq * i as f32 / sr as f32).sin();
                samples.push(s);
                samples.push(s);
            }
            Arc::new(StereoBuffer::new(samples, sr))
        };
        let buf_drums = make_tone(0.3, 120.0);
        let buf_inst = make_tone(0.0, 440.0); // silent instrumental to prove muting drums+vocals drops output to silence!
        let buf_vocals = make_tone(0.3, 880.0);
        let grid = Arc::new(BeatGridData {
            beat_times: (0..=8).map(|i| i as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4, 8],
            avg_bpm: 120.0,
        });
        let (cam, cam_len) = LoadedSlotAudio::encode_camelot(Some("8A"));

        let audio = LoadedSlotAudio {
            stem_buffers: [
                Some(Arc::clone(&buf_drums)),
                Some(Arc::clone(&buf_inst)),
                Some(Arc::clone(&buf_vocals)),
            ],
            active_stem_mask: 0b111,
            beatgrid: grid,
            start_beat: 0,
            end_beat: 8,
            pickup_ms: 0.0,
            intro_beats: 0.0,
            outro_beats: 0.0,
            warp_mode: WarpMode::BeatLock,
            camelot_bytes: cam,
            camelot_len: cam_len,
            semitone_override: 0,
            key_sync: false,
            play_mode: SamplePlayMode::Loop,
            quantize_oneshot: false,
            warp_enabled: true,
            start_sec: None,
            end_sec: None,
            stop_fx: StopFxKind::None,
            stop_fx_beats: default_stop_fx_beats(),
            stop_fx_decay: default_stop_fx_decay(),
            auto_gain_linear: 1.0,
        };

        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: true,
            })
            .unwrap();

        let mut out = vec![0.0_f32; 512 * 2];
        for _ in 0..8 {
            kernel.process_output(&mut out, 2);
        }
        let rms_all = (out.iter().map(|s| s * s).sum::<f32>() / out.len() as f32).sqrt();
        assert!(rms_all > 0.05, "Expected audible audio with all 3 stems active, got {rms_all}");

        // Mute drums & vocals (leaving only silent instrumental) -> output must drop to ~0
        cmd_tx
            .push(AudioCommand::SetSlotActiveStems {
                lane: 0,
                slot: 0,
                active_stem_mask: StemType::Instrumental.bit(),
                stem_buffers: [None, None, None],
            })
            .unwrap();
        for _ in 0..8 {
            kernel.process_output(&mut out, 2);
        }
        let rms_muted = (out.iter().map(|s| s * s).sum::<f32>() / out.len() as f32).sqrt();
        assert!(
            rms_muted < 0.005,
            "Expected near-silence after muting drums & vocals, got {rms_muted}"
        );
        assert_eq!(
            kernel.voice(0).slots[0].as_ref().unwrap().active_stem_mask,
            StemType::Instrumental.bit()
        );

        // Re-enable vocals live -> output must come back seamlessly
        cmd_tx
            .push(AudioCommand::SetSlotActiveStems {
                lane: 0,
                slot: 0,
                active_stem_mask: StemType::Vocals.bit(),
                stem_buffers: [None, None, None],
            })
            .unwrap();
        for _ in 0..8 {
            kernel.process_output(&mut out, 2);
        }
        let rms_restored = (out.iter().map(|s| s * s).sum::<f32>() / out.len() as f32).sqrt();
        assert!(
            rms_restored > 0.04,
            "Expected vocals to return after re-enabling, got {rms_restored}"
        );
    }

    #[test]
    fn four_stacked_full_scale_beats_stay_unclipped_and_report_limiter_gr() {
        let routing = AudioRoutingConfig::default(); // -6 dB headroom + 3 ms lookahead limiter
        let sr = 44100u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(128);
        let (tel_tx, mut tel_rx) = RingBuffer::<AudioStateFrame>::new(64);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);
        let mut kernel = AudioKernel::new(sr, &routing, cmd_rx, tel_tx, g_tx);

        // Full-scale 90 Hz + 220 Hz beat tone (peak ~0.95) across 4 simultaneous beat-locked lanes
        let mut samples = Vec::with_capacity(sr as usize * 4 * 2);
        for i in 0..(sr as usize * 4) {
            let t = i as f32 / sr as f32;
            let s = ((2.0 * std::f32::consts::PI * 90.0 * t).sin() * 0.65
                + (2.0 * std::f32::consts::PI * 220.0 * t).sin() * 0.30)
                .clamp(-0.95, 0.95);
            samples.push(s);
            samples.push(s);
        }
        let buf = Arc::new(StereoBuffer::new(samples, sr));
        let grid = Arc::new(BeatGridData {
            beat_times: (0..9).map(|i| i as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4, 8],
            avg_bpm: 120.0,
        });
        let (cam, cam_len) = LoadedSlotAudio::encode_camelot(Some("8A"));

        cmd_tx.push(AudioCommand::SetMasterBpm(120.0)).unwrap();
        cmd_tx.push(AudioCommand::SetQuantize(QuantizeMode::Off)).unwrap();
        for lane in 0..4 {
            cmd_tx
                .push(AudioCommand::LoadSlot {
                    lane,
                    slot: 0,
                    audio: LoadedSlotAudio::single_stem(
                        StemType::Drums,
                        Arc::clone(&buf),
                        Arc::clone(&grid),
                        0,
                        8,
                        0.0,
                        WarpMode::BeatLock,
                        cam,
                        cam_len,
                        0,
                    ),
                })
                .unwrap();
            cmd_tx.push(AudioCommand::TriggerSlot { lane, slot: 0 }).unwrap();
        }

        // Render 4 stacked full-scale beats (~3.4x raw full scale, ~1.7x post -6dB headroom)
        let mut out = vec![0.0_f32; 512 * 2];
        let mut max_abs = 0.0_f32;
        for _ in 0..32 {
            kernel.process_output(&mut out, 2);
            for &s in &out {
                assert!(s.is_finite());
                max_abs = max_abs.max(s.abs());
            }
        }

        // Strictly brickwall-protected below -0.45 dBFS (zero clipping!)
        assert!(
            max_abs <= 0.95,
            "4 stacked full-scale beats clipped master output: max_abs={max_abs}"
        );
        assert!(
            max_abs > 0.85,
            "Master output should stay loud and healthy near ceiling: max_abs={max_abs}"
        );

        let mut last_frame = None;
        while let Ok(f) = tel_rx.pop() {
            last_frame = Some(f);
        }
        let playing = last_frame.expect("Expected telemetry frame");
        assert!(
            playing.master_limiter_gr_db > 1.5,
            "Expected active limiter GR > 1.5 dB for 4 stacked beats, got {}",
            playing.master_limiter_gr_db
        );

        // Stop all lanes and verify limiter GR decays back to 0.0
        cmd_tx.push(AudioCommand::StopAll).unwrap();
        for _ in 0..160 {
            kernel.process_output(&mut out, 2);
            while tel_rx.pop().is_ok() {}
        }
        for _ in 0..5 {
            kernel.process_output(&mut out, 2);
        }
        let mut idle_frame = None;
        while let Ok(f) = tel_rx.pop() {
            idle_frame = Some(f);
        }
        assert_eq!(
            quantize_gr_db(idle_frame.expect("Expected idle frame").master_limiter_gr_db),
            0.0,
            "Limiter GR should reset to 0.0 when stopped"
        );
    }

    #[test]
    fn per_sample_stop_fx_echo_out_oneshot_end_and_double_stop_kill() {
        let sr = 44100u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::new(64);
        let (tel_tx, mut tel_rx) = RingBuffer::new(64);
        let (garb_tx, _garb_rx) = RingBuffer::new(64);

        let routing = AudioRoutingConfig {
            master_channels: [0, 1],
            cue_channels: [0, 1],
            master_headroom_db: 0.0,
            ..Default::default()
        };
        let mut kernel = AudioKernel::new(sr, &routing, cmd_rx, tel_tx, garb_tx);
        cmd_tx.push(AudioCommand::SetMasterBpm(120.0)).unwrap();
        cmd_tx.push(AudioCommand::SetQuantize(QuantizeMode::Off)).unwrap();

        let num_frames = sr as usize * 3;
        let mut samples = Vec::with_capacity(num_frames * 2);
        for i in 0..num_frames {
            let s = (2.0 * std::f32::consts::PI * 520.0 * i as f32 / sr as f32).sin() * 0.55;
            samples.push(s);
            samples.push(s);
        }
        let buf = Arc::new(StereoBuffer {
            sample_rate: sr,
            samples,
            start_frame_offset: 0,
        });
        let grid = Arc::new(BeatGridData {
            beat_times: (0..=8).map(|b| b as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4, 8],
            avg_bpm: 120.0,
        });
        let (cam, cam_len) = LoadedSlotAudio::encode_camelot(Some("8A"));

        // 1. Vocal loop with EchoOut Stop FX
        let mut vocal = LoadedSlotAudio::single_stem(
            StemType::Vocals,
            Arc::clone(&buf),
            Arc::clone(&grid),
            0,
            4,
            0.0,
            WarpMode::BeatLock,
            cam,
            cam_len,
            0,
        );
        vocal.stop_fx = StopFxKind::EchoOut;
        vocal.stop_fx_beats = 0.5;
        vocal.stop_fx_decay = 0.68;

        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: vocal,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::TriggerSlot { lane: 0, slot: 0 })
            .unwrap();

        // Play for ~0.5s to fill dry rolling capture buffer
        let mut out = vec![0.0_f32; 512 * 2];
        for _ in 0..44 {
            kernel.process_output(&mut out, 2);
            while tel_rx.pop().is_ok() {}
        }

        // Immediate stop (Shift+Click) on lane 0 -> should immediately transition active_slots[0] -> None,
        // tailing_slots[0] -> Some(0), and keep emitting decaying echo audio after dry stops!
        cmd_tx
            .push(AudioCommand::StopLane {
                lane: 0,
                immediate: true,
            })
            .unwrap();
        let mut tail_peak = 0.0_f32;
        let mut saw_tail_telemetry = false;
        for block in 0..50 {
            kernel.process_output(&mut out, 2);
            if block >= 4 {
                for &s in &out {
                    tail_peak = tail_peak.max(s.abs());
                }
            }
            while let Ok(f) = tel_rx.pop() {
                if f.active_slots[0].is_none() && f.tailing_slots[0] == Some(0) {
                    saw_tail_telemetry = true;
                }
            }
        }
        assert!(saw_tail_telemetry, "Expected tailing_slots[0] == Some(0) after StopLane");
        assert!(tail_peak > 0.05, "Expected audible EchoOut tail after stop, got {tail_peak}");

        // Second StopLane press acts as instant panic kill -> silence within a few blocks!
        cmd_tx
            .push(AudioCommand::StopLane {
                lane: 0,
                immediate: true,
            })
            .unwrap();
        for _ in 0..8 {
            kernel.process_output(&mut out, 2);
            while tel_rx.pop().is_ok() {}
        }
        kernel.process_output(&mut out, 2);
        let post_kill_peak = out.iter().fold(0.0_f32, |a, &b| a.max(b.abs()));
        assert!(
            post_kill_peak < 1e-3,
            "Double-stop panic kill did not silence tail: post_kill_peak={post_kill_peak}"
        );

        // 2. Short One-Shot with ReverbOut automatically rings out at its natural end
        let mut oneshot = LoadedSlotAudio::single_stem(
            StemType::Vocals,
            Arc::clone(&buf),
            Arc::clone(&grid),
            0,
            1,
            0.0,
            WarpMode::BeatLock,
            cam,
            cam_len,
            0,
        );
        oneshot.play_mode = SamplePlayMode::OneShot;
        oneshot.stop_fx = StopFxKind::ReverbOut;
        oneshot.stop_fx_beats = 1.0;
        oneshot.stop_fx_decay = 0.72;
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 1,
                slot: 0,
                audio: oneshot,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::TriggerSlot { lane: 1, slot: 0 })
            .unwrap();

        // Let the 1-beat (0.5s) one-shot finish naturally (45 blocks = ~0.52s)
        for _ in 0..48 {
            kernel.process_output(&mut out, 2);
            while tel_rx.pop().is_ok() {}
        }
        // Now verify ReverbOut tail is ringing out automatically!
        let mut oneshot_tail_peak = 0.0_f32;
        let mut saw_oneshot_tail = false;
        for _ in 0..25 {
            kernel.process_output(&mut out, 2);
            for &s in &out {
                oneshot_tail_peak = oneshot_tail_peak.max(s.abs());
            }
            while let Ok(f) = tel_rx.pop() {
                if f.active_slots[1].is_none() && f.tailing_slots[1] == Some(0) {
                    saw_oneshot_tail = true;
                }
            }
        }
        assert!(saw_oneshot_tail, "One-shot natural end did not trigger ReverbOut tailing state");
        assert!(
            oneshot_tail_peak > 0.03,
            "One-shot natural end ReverbOut tail was too quiet: {oneshot_tail_peak}"
        );
    }

    #[test]
    fn sample_intro_loops_middle_and_plays_outro_on_stop_with_double_stop_kill() {
        let routing = AudioRoutingConfig::default();
        let sr = 44100u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(128);
        let (tel_tx, mut tel_rx) = RingBuffer::<AudioStateFrame>::new(64);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);
        let mut kernel = AudioKernel::new(sr, &routing, cmd_rx, tel_tx, g_tx);

        // 120 BPM (0.5s/beat): 12 beats total (6.0s).
        // Distinct amplitudes per region so we can verify EXACTLY which region plays:
        //   Intro  (beats 3..4, 1.5..2.0s): amp 0.25
        //   Loop   (beats 4..8, 2.0..4.0s): amp 0.65
        //   Outro  (beats 8..10, 4.0..5.0s): amp 0.90
        let total_frames = sr as usize * 6;
        let mut samples = vec![0.0_f32; total_frames * 2];
        for f in 0..total_frames {
            let t = f as f64 / sr as f64;
            let amp = if t >= 1.5 && t < 2.0 {
                0.25_f32
            } else if t >= 2.0 && t < 4.0 {
                0.65_f32
            } else if t >= 4.0 && t < 5.0 {
                0.90_f32
            } else {
                0.0_f32
            };
            let s = (2.0 * std::f64::consts::PI * 220.0 * t).sin() as f32 * amp;
            samples[f * 2] = s;
            samples[f * 2 + 1] = s;
        }
        let buf = Arc::new(StereoBuffer::new(samples, sr));
        let grid = Arc::new(BeatGridData {
            beat_times: (0..=12).map(|i| i as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4, 8, 12],
            avg_bpm: 120.0,
        });
        let (cam, cam_len) = LoadedSlotAudio::encode_camelot(Some("8A"));
        let mut slot = LoadedSlotAudio::single_stem(
            StemType::Vocals,
            buf,
            grid,
            4,
            8,
            0.0,
            WarpMode::BeatLock,
            cam,
            cam_len,
            0,
        );
        slot.intro_beats = 1.0; // beats 3..4
        slot.outro_beats = 2.0; // beats 8..10

        cmd_tx.push(AudioCommand::SetMasterBpm(120.0)).unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: slot,
            })
            .unwrap();
        // Start from silence -> Master Clock starts at beat 3.0 so Beat 1 lands on bar boundary 4.0!
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();

        let block = 512usize;
        let mut out = vec![0.0_f32; block * 2];
        kernel.process_output(&mut out, 2);

        // Should start inside the 1-beat intro (source position ~1.5s, master clock ~3.0)
        assert!(
            kernel.voice(0).position_sec() < 1.7,
            "Expected playback to start in intro (~1.5s), got {}",
            kernel.voice(0).position_sec()
        );
        assert!(
            kernel.clock.beat_pos > 3.0 && kernel.clock.beat_pos < 3.1,
            "Expected master clock aligned for 1-beat intro before bar 4.0, got {}",
            kernel.clock.beat_pos
        );

        // Render 1.5 beats (~65 blocks): should now be inside loop body (2.0..4.0s)
        for _ in 0..65 {
            kernel.process_output(&mut out, 2);
        }
        let pos_loop1 = kernel.voice(0).position_sec();
        assert!(
            (2.0..4.0).contains(&pos_loop1),
            "Expected playback inside loop body (2.0..4.0s), got {pos_loop1}"
        );

        // Render 5 more beats (~216 blocks): must wrap inside loop body, NEVER re-entering intro (< 2.0) or outro (>= 4.0)
        for _ in 0..216 {
            kernel.process_output(&mut out, 2);
            let pos = kernel.voice(0).position_sec();
            assert!(
                (1.99..=4.01).contains(&pos),
                "Looping body escaped into intro or outro! pos={pos}"
            );
        }

        // First stop press -> arms outro exit (voice stays active, exiting_slot == Some(0))
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert!(
            kernel.voice(0).is_exiting_outro(),
            "First stop should arm outro exit instead of hard-cutting"
        );
        assert_eq!(kernel.voice(0).exiting_slot(), Some(0));

        // Render until voice finishes the loop and enters the outro (pos > 4.05s)
        let mut entered_outro = false;
        let mut saw_exiting_telemetry = false;
        for _ in 0..400 {
            kernel.process_output(&mut out, 2);
            while let Ok(f) = tel_rx.pop() {
                if f.exiting_slots[0] == Some(0) {
                    saw_exiting_telemetry = true;
                }
            }
            if kernel.voice(0).active_slot.is_some() && kernel.voice(0).position_sec() > 4.2 {
                entered_outro = true;
            }
            if kernel.voice(0).active_slot.is_none() {
                break;
            }
        }
        assert!(saw_exiting_telemetry, "Telemetry never reported exiting_slots[0] == Some(0)");
        assert!(entered_outro, "Sample never played through its outro (> 4.2s) before stopping");
        assert!(
            kernel.voice(0).active_slot.is_none(),
            "Sample did not auto-stop after finishing its outro"
        );

        // Re-trigger, enter loop, arm outro with plain StopLane, verify second plain StopLane does
        // NOT cut early, and Shift+Stop (immediate: true) cuts immediately!
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        for _ in 0..70 {
            kernel.process_output(&mut out, 2);
        }
        cmd_tx
            .push(AudioCommand::StopLane {
                lane: 0,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert!(kernel.voice(0).is_exiting_outro());
        cmd_tx
            .push(AudioCommand::StopLane {
                lane: 0,
                immediate: false,
            })
            .unwrap();
        for _ in 0..5 {
            kernel.process_output(&mut out, 2);
        }
        assert_eq!(
            kernel.voice(0).active_slot,
            Some(0),
            "Plain StopLane must keep playing to end (only Shift/immediate cuts directly)"
        );
        cmd_tx
            .push(AudioCommand::StopLane {
                lane: 0,
                immediate: true,
            })
            .unwrap();
        for _ in 0..5 {
            kernel.process_output(&mut out, 2);
        }
        assert!(
            kernel.voice(0).active_slot.is_none(),
            "Immediate stop while exiting outro should hard-stop immediately"
        );
    }

    #[test]
    fn plain_stop_plays_loop_to_end_with_stop_fx_and_only_shift_cuts_directly() {
        let routing = AudioRoutingConfig {
            master_channels: [0, 1],
            cue_channels: [0, 1],
            master_headroom_db: 0.0,
            ..Default::default()
        };
        let sr = 44100u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(128);
        let (tel_tx, mut tel_rx) = RingBuffer::<AudioStateFrame>::new(256);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);
        let mut kernel = AudioKernel::new(sr, &routing, cmd_rx, tel_tx, g_tx);

        // 120 BPM = 22,050 frames/beat -> 4-beat loop = 88,200 frames (2.0 s)
        let num_frames = sr as usize * 3;
        let mut samples = Vec::with_capacity(num_frames * 2);
        for i in 0..num_frames {
            let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / sr as f32).sin() * 0.55;
            samples.push(s);
            samples.push(s);
        }
        let buf = Arc::new(StereoBuffer::new(samples, sr));
        let grid = Arc::new(BeatGridData {
            beat_times: (0..=8).map(|i| i as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4, 8],
            avg_bpm: 120.0,
        });
        let (cam, cam_len) = LoadedSlotAudio::encode_camelot(Some("8A"));
        let mut slot = LoadedSlotAudio::single_stem(
            StemType::Instrumental,
            buf,
            grid,
            0,
            4,
            0.0,
            WarpMode::BeatLock,
            cam,
            cam_len,
            0,
        );
        slot.stop_fx = StopFxKind::EchoOut;
        slot.stop_fx_beats = 0.5;
        slot.stop_fx_decay = 0.65;

        cmd_tx.push(AudioCommand::SetMasterBpm(120.0)).unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: slot,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();

        let block = 512usize;
        let mut out = vec![0.0_f32; block * 2];
        // Advance ~0.5 s (1 beat into the 4-beat loop)
        for _ in 0..43 {
            kernel.process_output(&mut out, 2);
            while tel_rx.pop().is_ok() {}
        }
        assert_eq!(kernel.voice(0).active_slot, Some(0));

        // Plain click on playing loop -> arms play-to-end (still playing until 2.0 s)
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert_eq!(kernel.voice(0).active_slot, Some(0));
        assert_eq!(kernel.voice(0).exiting_slot(), Some(0));

        // Advance another 1.0 s (~86 blocks -> ~1.5 s total): must STILL be playing cleanly!
        for _ in 0..86 {
            kernel.process_output(&mut out, 2);
            while tel_rx.pop().is_ok() {}
        }
        assert_eq!(
            kernel.voice(0).active_slot,
            Some(0),
            "Sample must continue playing until the end of the 4-beat loop"
        );
        assert_eq!(kernel.voice(0).exiting_slot(), Some(0));

        // Advance past 2.0 s (~60 more blocks): loop finishes naturally and automatically fires EchoOut tail!
        let mut saw_tail = false;
        let mut tail_peak = 0.0_f32;
        for _ in 0..60 {
            kernel.process_output(&mut out, 2);
            if kernel.voice(0).active_slot.is_none() {
                for &s in &out {
                    tail_peak = tail_peak.max(s.abs());
                }
            }
            while let Ok(f) = tel_rx.pop() {
                if f.active_slots[0].is_none() && f.tailing_slots[0] == Some(0) {
                    saw_tail = true;
                }
            }
        }
        assert_eq!(kernel.voice(0).active_slot, None);
        assert!(
            saw_tail && tail_peak > 0.03,
            "Expected EchoOut tail after natural play-to-end stop (saw_tail={saw_tail}, peak={tail_peak})"
        );

        // Now start again, arm play-to-end, then Shift+Click (immediate: true) -> cuts dry immediately!
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: true,
            })
            .unwrap();
        for _ in 0..10 {
            kernel.process_output(&mut out, 2);
        }
        assert_eq!(kernel.voice(0).active_slot, Some(0));

        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert_eq!(kernel.voice(0).exiting_slot(), Some(0));

        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: true,
            })
            .unwrap();
        for _ in 0..8 {
            kernel.process_output(&mut out, 2);
        }
        assert_eq!(
            kernel.voice(0).active_slot,
            None,
            "Shift+Click on a playing/exiting loop must end it directly"
        );
    }

    #[test]
    fn quantized_auto_start_accounts_for_intro_and_bumps_when_late() {
        let routing = AudioRoutingConfig::default();
        let sr = 44100u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(128);
        let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);
        let mut kernel = AudioKernel::new(sr, &routing, cmd_rx, tel_tx, g_tx);

        // Lane 0: 120 BPM drums (no intro, beats 0..16)
        // Lane 1: 120 BPM vocals (1-beat intro before beat 4, loop beats 4..12)
        let drums = make_pulse_slot(StemType::Drums, 120.0, 0, 16, 0.0, sr, 0);
        let mut vocals = make_pulse_slot(StemType::Vocals, 120.0, 4, 12, 0.0, sr, 0);
        vocals.intro_beats = 1.0;

        cmd_tx.push(AudioCommand::SetMasterBpm(120.0)).unwrap();
        cmd_tx
            .push(AudioCommand::SetQuantize(QuantizeMode::Bar1))
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: drums,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 1,
                slot: 0,
                audio: vocals,
            })
            .unwrap();

        // Start drums at beat 0.0
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();

        let block = 512usize;
        let mut out = vec![0.0_f32; block * 2];

        // Case A: Press vocal pad at beat ~3.4 (TOO LATE to fit a full 1-beat intro before Bar 2 = beat 4.0!)
        // Should bump downbeat to Bar 3 (beat 8.0) and start intro at beat 7.0!
        while kernel.clock.beat_pos < 3.4 {
            kernel.process_output(&mut out, 2);
        }
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 1,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);

        // At beat 4.5 (past Bar 2), Lane 1 must STILL be queued (not prematurely fired with truncated intro!)
        while kernel.clock.beat_pos < 4.5 {
            kernel.process_output(&mut out, 2);
        }
        assert!(
            kernel.voice(1).active_slot.is_none(),
            "Late trigger with 1-beat intro should wait for Bar 3 (fire at beat 7.0), not truncate!"
        );

        // At beat 7.2 (inside intro for Bar 3), Lane 1 MUST be playing its intro!
        while kernel.clock.beat_pos < 7.2 {
            kernel.process_output(&mut out, 2);
        }
        assert_eq!(
            kernel.voice(1).active_slot,
            Some(0),
            "Vocal intro should have fired at beat 7.0!"
        );
        assert!(
            kernel.voice(1).position_sec() < 2.0,
            "Vocal should still be in its intro before beat 8.0, got pos={}",
            kernel.voice(1).position_sec()
        );

        // At beat 9.5 (inside loop body after Bar 3 downbeat at 8.0), Beat 1 of vocals MUST be
        // dead-locked in phase with drums!
        while kernel.clock.beat_pos < 9.5 {
            kernel.process_output(&mut out, 2);
        }
        // Drums at beat 9.5 -> beat 9.5 mod 16 = 9.5; Vocals started Beat 1 at 8.0 -> loop beat 1.5!
        let drums_beat = kernel.voice(0).progress() as f64 * 16.0;
        let vocals_total = 1.0 + 8.0; // intro_beats + loop_beats
        let vocals_beat = kernel.voice(1).progress() as f64 * vocals_total - 1.0;
        let phase_diff = ((drums_beat - vocals_beat) + 0.5).rem_euclid(1.0) - 0.5;
        assert!(
            phase_diff.abs() < 0.01,
            "Vocal loop misaligned after quantized intro launch! drums_beat={drums_beat:.4}, vocals_beat={vocals_beat:.4}, diff={phase_diff:.5}"
        );
    }

    #[test]
    fn scene_launch_from_silence_syncs_intro_lane_with_no_intro_lane() {
        let routing = AudioRoutingConfig::default();
        let sr = 44100u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(128);
        let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);
        let mut kernel = AudioKernel::new(sr, &routing, cmd_rx, tel_tx, g_tx);

        // Lane 0: drums (no intro); Lane 1: vocals (0.5-beat intro)
        let drums = make_pulse_slot(StemType::Drums, 120.0, 0, 16, 0.0, sr, 0);
        let mut vocals = make_pulse_slot(StemType::Vocals, 120.0, 4, 12, 0.0, sr, 0);
        vocals.intro_beats = 0.5;

        cmd_tx.push(AudioCommand::SetMasterBpm(120.0)).unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: drums,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 1,
                slot: 0,
                audio: vocals,
            })
            .unwrap();

        let mut scene = [None; NUM_LANES];
        scene[0] = Some(0);
        scene[1] = Some(0);
        cmd_tx
            .push(AudioCommand::TriggerScene { slots: scene })
            .unwrap();

        let block = 512usize;
        let mut out = vec![0.0_f32; block * 2];
        kernel.process_output(&mut out, 2);

        // Vocals starts immediately at beat 3.5 playing its 0.5-beat intro; Drums waits for beat 4.0!
        assert_eq!(kernel.voice(1).active_slot, Some(0));
        assert_eq!(kernel.voice(0).active_slot, None);

        // Advance past beat 4.5 -> both lanes must be active and dead-locked in beat phase!
        while kernel.clock.beat_pos < 4.5 {
            kernel.process_output(&mut out, 2);
        }
        assert_eq!(kernel.voice(0).active_slot, Some(0));
        assert_eq!(kernel.voice(1).active_slot, Some(0));

        let drums_beat = kernel.voice(0).progress() as f64 * 16.0;
        let vocals_beat = kernel.voice(1).progress() as f64 * (0.5 + 8.0) - 0.5;
        assert!(
            (drums_beat - vocals_beat).abs() < 0.015,
            "Scene Beat 1 alignment off! drums_beat={drums_beat:.4}, vocals_beat={vocals_beat:.4}"
        );
    }

    #[test]
    fn immediate_and_quantize_off_intro_launch_aligns_beat_one_to_bar_entry() {
        let routing = AudioRoutingConfig::default();
        let sr = 44100u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(128);
        let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);
        let mut kernel = AudioKernel::new(sr, &routing, cmd_rx, tel_tx, g_tx);

        // Lane 0: 125 BPM 8-beat drum loop (beats 0..8)
        // Lane 1: 128 BPM 8-beat sample with a 4-beat intro (beats 8..16, intro = beats 4..8)
        let drums = make_pulse_slot(StemType::Drums, 125.0, 0, 8, 0.0, sr, 0);
        let mut lead = make_pulse_slot(StemType::Vocals, 128.0, 8, 16, 0.0, sr, 0);
        lead.intro_beats = 4.0;

        cmd_tx.push(AudioCommand::SetMasterBpm(125.0)).unwrap();
        cmd_tx
            .push(AudioCommand::SetQuantize(QuantizeMode::Off))
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: drums,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 1,
                slot: 0,
                audio: lead.clone(),
            })
            .unwrap();

        // Start drums at beat 0.0 and advance to beat ~3.5 (just before bar 2 entry at beat 4.0)
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        let block = 512usize;
        let mut out = vec![0.0_f32; block * 2];
        while kernel.clock.beat_pos < 3.5 {
            kernel.process_output(&mut out, 2);
        }

        // Launch intro sample immediately (Quantize::Off): must enter the intro at -0.5 beats so
        // Beat 1 of the loop lands dead-on beat 4.0 (Bar 2 downbeat)!
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 1,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert_eq!(kernel.voice(1).active_slot, Some(0));

        // Still inside intro before beat 4.0 (progress < 4/12 = 0.3333)
        let intro_prog = kernel.voice(1).progress();
        assert!(
            intro_prog > 0.25 && intro_prog < 4.0 / 12.0,
            "Expected immediate intro launch at beat ~3.5 to enter near end of intro, got progress={intro_prog:.4}"
        );

        // Advance to beat 5.5 -> drums at 5.5 (1.5 beats into Bar 2), lead Beat 1 landed at 4.0 -> loop beat 1.5!
        while kernel.clock.beat_pos < 5.5 {
            kernel.process_output(&mut out, 2);
        }
        let drums_beat = kernel.voice(0).progress() as f64 * 8.0;
        let lead_beat = kernel.voice(1).progress() as f64 * (4.0 + 8.0) - 4.0;
        let bar_diff = ((drums_beat - lead_beat + 2.0).rem_euclid(4.0)) - 2.0;
        assert!(
            bar_diff.abs() < 0.02,
            "Quantize::Off intro launch misaligned Beat 1 from bar grid! drums_beat={drums_beat:.4}, lead_beat={lead_beat:.4}, diff={bar_diff:.5}"
        );

        // Also test Shift+Click (immediate = true) under Quantize::Bar1 at beat ~0.5 (mod 8 = ~8.5)
        cmd_tx
            .push(AudioCommand::SetQuantize(QuantizeMode::Bar1))
            .unwrap();
        cmd_tx
            .push(AudioCommand::StopLane {
                lane: 1,
                immediate: true,
            })
            .unwrap();
        while kernel.clock.beat_pos < 8.5 {
            kernel.process_output(&mut out, 2);
        }
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 1,
                slot: 0,
                immediate: true,
            })
            .unwrap();
        while kernel.clock.beat_pos < 13.5 {
            kernel.process_output(&mut out, 2);
        }
        let drums_beat2 = kernel.voice(0).progress() as f64 * 8.0;
        let lead_beat2 = kernel.voice(1).progress() as f64 * (4.0 + 8.0) - 4.0;
        let bar_diff2 = ((drums_beat2 - lead_beat2 + 2.0).rem_euclid(4.0)) - 2.0;
        assert!(
            bar_diff2.abs() < 0.02,
            "Shift+Click intro launch misaligned Beat 1 from bar grid! drums_beat={drums_beat2:.4}, lead_beat={lead_beat2:.4}, diff={bar_diff2:.5}"
        );

        // Also test synced Cue Preview of the same intro sample while drums are playing
        cmd_tx
            .push(AudioCommand::StartCuePreview {
                stem_type: StemType::Vocals,
                audio: lead,
                sync_to_master: true,
                seq: 1,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        while kernel.clock.beat_pos < 17.5 {
            kernel.process_output(&mut out, 2);
        }
        let drums_beat3 = kernel.voice(0).progress() as f64 * 8.0;
        let cue_beat = kernel.cue_preview.progress() as f64 * (4.0 + 8.0) - 4.0;
        let cue_diff = ((drums_beat3 - cue_beat + 2.0).rem_euclid(4.0)) - 2.0;
        assert!(
            cue_diff.abs() < 0.02,
            "Synced Cue Preview intro launch misaligned Beat 1! drums_beat={drums_beat3:.4}, cue_beat={cue_beat:.4}, diff={cue_diff:.5}"
        );
    }

    #[test]
    fn from_silence_intro_launch_aligns_beat_one_with_bar4_quantize() {
        let routing = AudioRoutingConfig::default();
        let sr = 44100u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(128);
        let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);
        let mut kernel = AudioKernel::new(sr, &routing, cmd_rx, tel_tx, g_tx);

        let drums = make_pulse_slot(StemType::Drums, 125.0, 0, 8, 0.0, sr, 0);
        let mut lead = make_pulse_slot(StemType::Vocals, 128.0, 8, 16, 0.0, sr, 0);
        lead.intro_beats = 4.0;

        cmd_tx.push(AudioCommand::SetMasterBpm(125.0)).unwrap();
        cmd_tx
            .push(AudioCommand::SetQuantize(QuantizeMode::Bar4))
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: drums,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 1,
                slot: 0,
                audio: lead,
            })
            .unwrap();

        // Start 4-beat intro sample from silence under Bar4 quantize -> clock starts at beat 12.0 so Beat 1 hits beat 16.0!
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 1,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        let block = 512usize;
        let mut out = vec![0.0_f32; block * 2];
        kernel.process_output(&mut out, 2);
        assert!(
            (kernel.clock.beat_pos - 12.0).abs() < 0.1,
            "Expected clock to start at beat 12.0 for 4-beat intro under Bar4 quantize, got {}",
            kernel.clock.beat_pos
        );

        // Queue drums during the intro -> drums MUST enter right on Beat 1 (beat 16.0), not 12 beats later!
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        while kernel.clock.beat_pos < 16.5 {
            kernel.process_output(&mut out, 2);
        }
        assert_eq!(
            kernel.voice(0).active_slot,
            Some(0),
            "Drums queued during intro under Bar4 should enter on Beat 1 (beat 16.0)!"
        );
        let drums_beat = kernel.voice(0).progress() as f64 * 8.0;
        let lead_beat = kernel.voice(1).progress() as f64 * (4.0 + 8.0) - 4.0;
        assert!(
            (drums_beat - lead_beat).abs() < 0.02,
            "Drums and intro Beat 1 misaligned under Bar4! drums_beat={drums_beat:.4}, lead_beat={lead_beat:.4}"
        );
    }

    #[test]
    fn resolve_slot_native_bpm_keeps_same_song_loops_consistent_on_steady_tracks() {
        let make_meta = |start_beat: usize,
                         end_beat: usize,
                         beatgrid: BeatGridData,
                         is_variable_bpm: bool,
                         bpm_override: Option<f64>| LoopSlotMeta {
            loop_id: "l1".into(),
            track_id: "t1".into(),
            track_title: "Best in The Class".into(),
            stem_type: StemType::Drums,
            active_stems: vec![StemType::Drums, StemType::Instrumental],
            slot_order: 0,
            label: "DRM + INS".into(),
            lyrics_text: None,
            start_beat,
            end_beat,
            bar_count: (end_beat - start_beat) / 4,
            pickup_ms: 0.0,
            intro_beats: 0.0,
            outro_beats: 0.0,
            energy_score: 0.8,
            seam_score: 0.9,
            warp_mode: WarpMode::BeatLock,
            bpm: bpm_override,
            is_variable_bpm,
            camelot_key: Some("7A".into()),
            musical_key: None,
            semitone_override: 0,
            key_sync: true,
            play_mode: SamplePlayMode::Loop,
            quantize_oneshot: false,
            warp_enabled: true,
            start_sec: None,
            end_sec: None,
            color: None,
            stop_fx: StopFxKind::None,
            stop_fx_beats: 1.0,
            stop_fx_decay: 0.5,
            integrated_lufs: None,
            clip_offset_sec: 0.0,
            stem_file_path: String::new(),
            stem_file_paths: [None, None, None],
            beatgrid,
        };

        // Steady 135.0 BPM track whose beatgrid has 4.6 ms micro-jitter across beats 0..8
        // (nominal_loop_bpm ≈ 134.82) while beats 8..16 sit at 135.00 BPM.
        let mut steady_times = Vec::with_capacity(17);
        let mut t = 0.0_f64;
        steady_times.push(t);
        for i in 0..16 {
            let dt = if i == 0 {
                60.0 / 135.0 + 0.004634
            } else {
                60.0 / 135.0
            };
            t += dt;
            steady_times.push(t);
        }
        let steady_grid = BeatGridData {
            beat_times: steady_times,
            downbeat_indices: vec![0, 4, 8, 12, 16],
            avg_bpm: 135.0,
        };
        assert!((steady_grid.nominal_loop_bpm(0, 8) - 134.824).abs() < 0.01);

        let loop_a = make_meta(0, 8, steady_grid.clone(), false, None);
        let loop_b = make_meta(8, 16, steady_grid.clone(), false, None);
        assert_eq!(resolve_slot_native_bpm(&loop_a, &steady_grid), Some(135.0));
        assert_eq!(resolve_slot_native_bpm(&loop_b, &steady_grid), Some(135.0));

        // Explicit per-sample BPM override always wins.
        let loop_ov = make_meta(0, 8, steady_grid.clone(), false, Some(140.0));
        assert_eq!(resolve_slot_native_bpm(&loop_ov, &steady_grid), Some(140.0));

        // Genuinely variable-BPM track uses each loop's local nominal BPM.
        let mut var_times = vec![0.0_f64];
        for _ in 0..8 {
            var_times.push(var_times.last().unwrap() + 60.0 / 124.0);
        }
        for _ in 0..8 {
            var_times.push(var_times.last().unwrap() + 60.0 / 130.0);
        }
        let var_grid = BeatGridData {
            beat_times: var_times,
            downbeat_indices: vec![0, 4, 8, 12, 16],
            avg_bpm: 127.0,
        };
        let slow_loop = make_meta(0, 8, var_grid.clone(), true, None);
        let fast_loop = make_meta(8, 16, var_grid.clone(), true, None);
        assert!((resolve_slot_native_bpm(&slow_loop, &var_grid).unwrap() - 124.0).abs() < 1e-6);
        assert!((resolve_slot_native_bpm(&fast_loop, &var_grid).unwrap() - 130.0).abs() < 1e-6);
    }

    #[test]
    fn hardware_atomic_controls_and_telemetry_work_on_small_stack_thread() {
        let routing = AudioRoutingConfig::default();
        let (cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(1024);
        let (telemetry_tx, telemetry_rx) = RingBuffer::<AudioStateFrame>::new(64);
        let (garbage_tx, garbage_rx) = RingBuffer::<DeferredDrop>::new(1024);
        let kernel = Arc::new(Mutex::new(AudioKernel::new(
            48000,
            &routing,
            cmd_rx,
            telemetry_tx,
            garbage_tx,
        )));
        let engine = Arc::new(AudioEngine {
            inner: Mutex::new(EngineInner {
                stream: None,
                kernel,
                active_device: None,
                routing,
                cmd_tx,
                telemetry_rx,
                garbage_rx,
                last_frame: AudioStateFrame::default(),
                master_bpm: 124.0,
                master_camelot: "8A".into(),
                allow_adjacent_key: true,
                quantize: QuantizeMode::Bar1,
                playing: true,
                lanes: std::array::from_fn(|_| MirrorLane::new()),
                fx_units: std::array::from_fn(FxUnitSnapshot::default_unit),
                fx_plugin_handles: std::array::from_fn(|_| None),
                plugin_catalog: None,
                cue_preview_loop_id: None,
                cue_preview_loaded_mask: 0,
                cue_preview_position_sec: 0.0,
                cue_preview_seq: 0,
                track_preview_track_id: None,
                track_preview_playing: false,
                track_preview_position_sec: 0.0,
                track_preview_duration_sec: 0.0,
                track_preview_seq: 0,
                recorder: None,
                last_recording_path: None,
            }),
            buffer_cache: Arc::new(AudioBufferCache::default()),
            structural_rev: AtomicU64::new(1),
            waveform_rev: AtomicU64::new(1),
            cue_preview_gen: AtomicU64::new(0),
            track_preview_gen: AtomicU64::new(0),
        });

        let eng = Arc::clone(&engine);
        std::thread::Builder::new()
            .name("small-stack-midi-sim".into())
            .stack_size(128 * 1024)
            .spawn(move || {
                // Beat FX toggles & stepping (including Release FX / Beat FX On/Off)
                assert!(eng.toggle_fx_unit_enabled(0));
                assert!(!eng.toggle_fx_unit_enabled(0));
                assert!(!eng.toggle_fx_unit_enabled(99));

                assert!(eng.cycle_fx_unit_kind(0).is_some());
                assert!(eng.cycle_fx_unit_kind(99).is_none());

                let next_div = eng.next_fx_unit_beat_div(0).unwrap();
                let prev_div = eng.prev_fx_unit_beat_div(0).unwrap();
                assert_ne!(next_div, prev_div);
                assert!(eng.next_fx_unit_beat_div(99).is_none());
                assert!(eng.prev_fx_unit_beat_div(99).is_none());

                // Transport, Quantize, Color FX, Cue Mix, Recording check
                assert!(!eng.toggle_playing());
                assert!(eng.toggle_playing());

                let q1 = eng.cycle_quantize();
                assert_ne!(q1, QuantizeMode::Bar1);

                assert_eq!(eng.cycle_lane_color_fx(0), Some(ColorFxKind::Space));
                assert_eq!(eng.cycle_lane_color_fx(99), None);
                assert_eq!(eng.cycle_lane_group_color_fx(0), Some(ColorFxKind::DubEcho));
                assert_eq!(eng.cycle_lane_group_color_fx(99), None);

                eng.set_cue_mix(0.35);
                assert!((eng.routing_config().cue_mix - 0.35).abs() < 1e-6);
                assert!(!eng.is_recording());

                // Even full telemetry_light() runs safely on a 128 KB stack!
                let snap = eng.telemetry_light();
                assert_eq!(snap.lanes.len(), NUM_LANES);
                assert_eq!(snap.lanes[0].slots.len(), SLOTS_PER_LANE);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn non_bar_multiple_and_intro_loops_wait_for_loop_end_before_handoff() {
        let routing = AudioRoutingConfig::default();
        let sr = 44100u32;
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(128);
        let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(256);
        let (g_tx, _g_rx) = RingBuffer::<DeferredDrop>::new(64);

        let mut kernel = AudioKernel::new(sr, &routing, cmd_rx, tel_tx, g_tx);

        // 120 BPM = 22,050 frames/beat.
        // Slot 0: odd 7-beat loop (1.75 bars, not a multiple of 4 beats!) -> 154,350 frames.
        // Slot 1: 4-beat loop queued underneath.
        // Slot 2: 8-beat loop with a 2-beat intro.
        let odd_slot = make_pulse_slot(StemType::Drums, 120.0, 1, 8, 0.0, sr, 0);
        let next_slot = make_pulse_slot(StemType::Drums, 120.0, 8, 12, 0.0, sr, 0);
        let mut intro_slot = make_pulse_slot(StemType::Drums, 120.0, 4, 12, 0.0, sr, 0);
        intro_slot.intro_beats = 2.0;

        cmd_tx.push(AudioCommand::SetMasterBpm(120.0)).unwrap();
        cmd_tx
            .push(AudioCommand::SetQuantize(QuantizeMode::Bar1))
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: odd_slot,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 1,
                audio: next_slot,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 2,
                audio: intro_slot,
            })
            .unwrap();

        let block = 512usize;
        let mut out = vec![0.0_f32; block * 2];

        // Start the 7-beat loop from silence
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 0,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert_eq!(kernel.voice(0).active_slot, Some(0));

        // Queue slot 1 at beat ~1.0 — must wait for all 7 beats instead of cutting off at Bar 1 (beat 4.0)!
        while kernel.clock.beat_pos < 1.0 {
            kernel.process_output(&mut out, 2);
        }
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 1,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);

        // Past Bar 1 (beat 5.5): slot 0 MUST still be playing and slot 1 MUST still be queued!
        while kernel.clock.beat_pos < 5.5 {
            kernel.process_output(&mut out, 2);
        }
        assert_eq!(
            kernel.voice(0).active_slot,
            Some(0),
            "7-beat loop should NOT be interrupted at Bar 1 (beat 4.0)"
        );
        assert_eq!(kernel.quantizer.queued_slot(0), Some(1));

        // Right after beat 7.0: slot 1 MUST have taken over cleanly on the exact beat boundary!
        while kernel.clock.beat_pos < 7.2 {
            kernel.process_output(&mut out, 2);
        }
        assert_eq!(kernel.voice(0).active_slot, Some(1));
        assert_eq!(kernel.quantizer.queued_slot(0), None);
        let slot1_beat = kernel.voice(0).progress() as f64 * 4.0;
        let phase_err =
            ((kernel.clock.beat_pos - 7.0 - slot1_beat) + 0.5).rem_euclid(1.0) - 0.5;
        assert!(
            phase_err.abs() < 0.01,
            "Handed-off slot 1 should remain beat-locked to Master Clock (err={phase_err:.5})"
        );

        // Also verify queuing a next slot while the active loop is still inside its intro waits
        // until the intro + loop body completes instead of cutting off the intro at the next bar!
        cmd_tx.push(AudioCommand::StopAll).unwrap();
        for _ in 0..8 {
            kernel.process_output(&mut out, 2);
        }
        assert_eq!(kernel.voice(0).active_slot, None);

        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 2,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert_eq!(kernel.voice(0).active_slot, Some(2));
        let start_clock_beat = kernel.clock.beat_pos; // ~2.0 (2-beat intro landing Beat 1 at 4.0)

        // Queue slot 1 immediately while slot 2 is still in its 2-beat intro
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 0,
                slot: 1,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert_eq!(kernel.quantizer.queued_slot(0), Some(1));

        // At Beat 1 + 4 beats (halfway through slot 2's 8-beat loop), slot 2 must still be active!
        while kernel.clock.beat_pos < start_clock_beat + 6.0 {
            kernel.process_output(&mut out, 2);
        }
        assert_eq!(
            kernel.voice(0).active_slot,
            Some(2),
            "Loop queued during intro should wait until intro + loop body completes"
        );
        assert_eq!(kernel.quantizer.queued_slot(0), Some(1));

        // After intro (2 beats) + loop (8 beats) = 10 beats total -> slot 1 starts!
        while kernel.clock.beat_pos < start_clock_beat + 10.3 {
            kernel.process_output(&mut out, 2);
        }
        assert_eq!(kernel.voice(0).active_slot, Some(1));
        assert_eq!(kernel.quantizer.queued_slot(0), None);
    }

    #[test]
    fn load_track_preview_looping_if_current_is_atomic_and_cancellable() {
        let routing = AudioRoutingConfig::default();
        let (cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(64);
        let (tel_tx, tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, g_rx) = RingBuffer::<DeferredDrop>::new(32);
        let kernel = Arc::new(Mutex::new(AudioKernel::new(
            44100, &routing, cmd_rx, tel_tx, g_tx,
        )));

        let engine = AudioEngine {
            inner: Mutex::new(EngineInner {
                stream: None,
                kernel: Arc::clone(&kernel),
                active_device: None,
                routing,
                cmd_tx,
                telemetry_rx: tel_rx,
                garbage_rx: g_rx,
                last_frame: AudioStateFrame::default(),
                master_bpm: 124.0,
                master_camelot: "8A".into(),
                allow_adjacent_key: true,
                quantize: QuantizeMode::Bar1,
                playing: true,
                lanes: std::array::from_fn(|_| MirrorLane::new()),
                fx_units: std::array::from_fn(FxUnitSnapshot::default_unit),
                fx_plugin_handles: std::array::from_fn(|_| None),
                plugin_catalog: None,
                cue_preview_loop_id: None,
                cue_preview_loaded_mask: 0,
                cue_preview_position_sec: 0.0,
                cue_preview_seq: 0,
                track_preview_track_id: None,
                track_preview_playing: false,
                track_preview_position_sec: 0.0,
                track_preview_duration_sec: 0.0,
                track_preview_seq: 0,
                recorder: None,
                last_recording_path: None,
            }),
            buffer_cache: Arc::new(AudioBufferCache::default()),
            structural_rev: AtomicU64::new(1),
            waveform_rev: AtomicU64::new(1),
            cue_preview_gen: AtomicU64::new(0),
            track_preview_gen: AtomicU64::new(0),
        };

        // 0.1s constant tone buffer
        let buf = Arc::new(StereoBuffer::new(vec![0.3_f32; 4410 * 2], 44100));

        // 1. Stale DAW preview request cancelled by stop_track_preview must NOT commit or play
        let stale_req = engine.begin_track_preview_request();
        assert!(engine.is_track_preview_request_current(stale_req));
        engine.stop_track_preview();
        assert!(!engine.is_track_preview_request_current(stale_req));
        assert!(!engine.load_track_preview_looping_if_current(
            stale_req,
            "daw:lp1".into(),
            Arc::clone(&buf),
            Some(0.0),
            true,
            true,
        ));
        assert!(!engine.is_track_preview_loaded("daw:lp1"));
        assert!(!engine.telemetry().track_preview_playing);

        // 2. Current DAW preview request atomically enables looping inside LoadTrackPreview
        let cur_req = engine.begin_track_preview_request();
        assert!(engine.load_track_preview_looping_if_current(
            cur_req,
            "daw:lp1".into(),
            Arc::clone(&buf),
            Some(0.08),
            true,
            true,
        ));

        // Process 0.15s (> remaining 0.02s of 0.1s buffer) -> must wrap and KEEP playing!
        let mut out = vec![0.0_f32; 2048 * 2];
        {
            let mut k = kernel.lock().unwrap();
            for _ in 0..4 {
                k.process_output(&mut out, 2);
            }
            assert!(
                k.track_preview_loop,
                "LoadTrackPreview must set track_preview_loop atomically"
            );
            assert!(
                k.track_preview_playing,
                "Looping preview must keep playing across buffer end"
            );
        }
        let energy: f32 = out.iter().map(|v| v.abs()).sum();
        assert!(energy > 10.0, "Looped DAW preview should keep outputting audio");
    }

    #[test]
    fn refresh_slot_transitions_all_running_stems_atomically_without_hybrid_audio() {
        let routing = AudioRoutingConfig::default();
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(64);
        let (tel_tx, _tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, mut g_rx) = RingBuffer::<DeferredDrop>::new(64);
        let mut kernel = AudioKernel::new(44100, &routing, cmd_rx, tel_tx, g_tx);

        // 120 BPM, 8-beat track (4.0s)
        let grid = Arc::new(BeatGridData {
            beat_times: (0..=8).map(|b| b as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4, 8],
            avg_bpm: 120.0,
        });

        let sr = 44100u32;
        let make_sine_buf = |freq_hz: f32, amp: f32| -> Arc<StereoBuffer> {
            let frames = sr as usize * 4;
            let mut samples = Vec::with_capacity(frames * 2);
            for i in 0..frames {
                let s = (2.0 * std::f32::consts::PI * freq_hz * i as f32 / sr as f32).sin() * amp;
                samples.push(s);
                samples.push(s);
            }
            Arc::new(StereoBuffer::new(samples, sr))
        };
        let dft_mag = |interleaved: &[f32], freq_hz: f32| -> f32 {
            let n = interleaved.len() / 2;
            let mut re = 0.0_f32;
            let mut im = 0.0_f32;
            for i in 0..n {
                let s = interleaved[i * 2];
                let ang = 2.0 * std::f32::consts::PI * freq_hz * i as f32 / sr as f32;
                re += s * ang.cos();
                im -= s * ang.sin();
            }
            (re * re + im * im).sqrt() / n.max(1) as f32
        };

        // Match master BPM = 120.0 so tones play at exact unstretched frequencies (220 Hz vs 1100 Hz)
        cmd_tx.push(AudioCommand::SetMasterBpm(120.0)).unwrap();

        // Old slot: drums = 220 Hz, instrumental = 330 Hz (vocals absent)
        let old_drums = make_sine_buf(220.0, 0.35);
        let old_inst = make_sine_buf(330.0, 0.35);
        let (cam, cam_len) = LoadedSlotAudio::encode_camelot(None);
        let old_audio = LoadedSlotAudio {
            stem_buffers: [Some(Arc::clone(&old_drums)), Some(Arc::clone(&old_inst)), None],
            active_stem_mask: StemType::Drums.bit() | StemType::Instrumental.bit(),
            beatgrid: Arc::clone(&grid),
            start_beat: 0,
            end_beat: 4,
            start_sec: None,
            end_sec: None,
            intro_beats: 0.0,
            outro_beats: 0.0,
            pickup_ms: 0.0,
            warp_mode: WarpMode::BeatLock,
            camelot_bytes: cam,
            camelot_len: cam_len,
            key_sync: false,
            semitone_override: 0,
            auto_gain_linear: 1.0,
            play_mode: SamplePlayMode::Loop,
            quantize_oneshot: false,
            warp_enabled: true,
            stop_fx: StopFxKind::None,
            stop_fx_beats: 1.0,
            stop_fx_decay: 0.5,
        };

        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 0,
                slot: 0,
                audio: old_audio,
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::TriggerSlot { lane: 0, slot: 0 })
            .unwrap();

        let mut out = vec![0.0_f32; 2048 * 2];
        for _ in 0..4 {
            kernel.process_output(&mut out, 2);
        }
        assert_eq!(kernel.voice(0).active_slot, Some(0));
        let pre_progress = kernel.voice(0).progress();
        assert!(pre_progress > 0.02, "Voice should have advanced mid-loop");
        let pre_old_mag = dft_mag(&out, 220.0);
        let pre_new_mag = dft_mag(&out, 1100.0);
        assert!(
            pre_old_mag > 0.05 && pre_new_mag < 0.01,
            "Pre-refresh output should contain old 220Hz drums ({pre_old_mag}) and no 1100Hz ({pre_new_mag})"
        );

        // New slot after edit/DAW bake: drums = 1100 Hz, vocals = 1760 Hz (instrumental removed!)
        let new_drums = make_sine_buf(1100.0, 0.35);
        let new_vocals = make_sine_buf(1760.0, 0.35);
        let new_grid = Arc::new(BeatGridData {
            beat_times: (0..=8).map(|b| b as f64 * 0.5).collect(),
            downbeat_indices: vec![0, 4, 8],
            avg_bpm: 120.0,
        });
        let new_audio = LoadedSlotAudio {
            stem_buffers: [Some(Arc::clone(&new_drums)), None, Some(Arc::clone(&new_vocals))],
            active_stem_mask: StemType::Drums.bit() | StemType::Vocals.bit(),
            beatgrid: Arc::clone(&new_grid),
            start_beat: 0,
            end_beat: 4,
            start_sec: None,
            end_sec: None,
            intro_beats: 0.0,
            outro_beats: 0.0,
            pickup_ms: 0.0,
            warp_mode: WarpMode::BeatLock,
            camelot_bytes: cam,
            camelot_len: cam_len,
            key_sync: false,
            semitone_override: 0,
            auto_gain_linear: 1.0,
            play_mode: SamplePlayMode::Loop,
            quantize_oneshot: false,
            warp_enabled: true,
            stop_fx: StopFxKind::None,
            stop_fx_beats: 1.0,
            stop_fx_decay: 0.5,
        };

        cmd_tx
            .push(AudioCommand::RefreshSlot {
                lane: 0,
                slot: 0,
                audio: new_audio,
            })
            .unwrap();

        // Render several blocks to finish the 6ms click-free fade-in
        for _ in 0..4 {
            kernel.process_output(&mut out, 2);
        }

        assert_eq!(kernel.voice(0).active_slot, Some(0));
        let post_progress = kernel.voice(0).progress();
        assert!(
            post_progress > pre_progress,
            "Refreshed slot should continue from preserved phase ({pre_progress}) -> ({post_progress})"
        );

        let post_old_drums_mag = dft_mag(&out, 220.0);
        let post_old_inst_mag = dft_mag(&out, 330.0);
        let post_new_drums_mag = dft_mag(&out, 1100.0);
        let post_new_vocals_mag = dft_mag(&out, 1760.0);
        assert!(
            post_old_drums_mag < 0.01 && post_old_inst_mag < 0.01,
            "Old 220Hz ({post_old_drums_mag}) and 330Hz ({post_old_inst_mag}) stems must be completely replaced"
        );
        assert!(
            post_new_drums_mag > 0.05 && post_new_vocals_mag > 0.05,
            "New 1100Hz drums ({post_new_drums_mag}) and 1760Hz vocals ({post_new_vocals_mag}) must both play"
        );

        // Old buffers & beatgrid must have been deferred to garbage_tx (RT-safe)
        let mut dropped_count = 0usize;
        while g_rx.pop().is_ok() {
            dropped_count += 1;
        }
        assert!(dropped_count >= 2, "Replaced slot/warper resources must be deferred off-thread");
    }

    #[test]
    fn midi_card_slot_loops_syncs_refreshes_and_stops_cleanly_on_audio_kernel() {
        use crate::types::MidiNoteEvent;

        let (mut cmd_tx, cmd_rx) = RingBuffer::new(64);
        let (tel_tx, mut tel_rx) = RingBuffer::new(32);
        let (g_tx, mut g_rx) = RingBuffer::new(64);
        let routing = AudioRoutingConfig {
            master_channels: [0, 1],
            cue_channels: [2, 3],
            ..Default::default()
        };
        let mut kernel = AudioKernel::new(48000, &routing, cmd_rx, tel_tx, g_tx);

        let pat1 = Arc::new(MidiClipPattern {
            length_beats: 4.0,
            notes: vec![
                MidiNoteEvent {
                    pitch: 60,
                    start_beat: 0.0,
                    duration_beats: 1.0,
                    velocity: 110,
                },
                MidiNoteEvent {
                    pitch: 67,
                    start_beat: 2.0,
                    duration_beats: 1.0,
                    velocity: 110,
                },
            ],
        });
        let midi_slot = LoadedSlotMidi {
            pattern: pat1,
            builtin_preset: BuiltInPreset::PolySynth,
            plugin: None,
            sampler_buffer: None,
            sampler_config: SamplerConfig::default(),
            is_drum_kit: false,
            camelot_bytes: *b"8A\0\0",
            camelot_len: 2,
            key_sync: true,
            semitone_override: 0,
            play_mode: SamplePlayMode::Loop,
            quantize_oneshot: false,
            stop_fx: StopFxKind::None,
            stop_fx_beats: 0.75,
            stop_fx_decay: 0.62,
        };

        cmd_tx
            .push(AudioCommand::LoadMidiSlot {
                lane: 2,
                slot: 1,
                midi: midi_slot.clone(),
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 2,
                slot: 1,
                immediate: false,
            })
            .unwrap();

        let mut out = vec![0.0_f32; 256 * 4];
        let mut peak = 0.0_f32;
        for _ in 0..30 {
            out.fill(0.0);
            kernel.process_output(&mut out, 4);
            for frame in out.chunks_exact(4) {
                assert!(frame[0].is_finite() && frame[1].is_finite());
                peak = peak.max(frame[0].abs()).max(frame[1].abs());
            }
        }
        assert!(
            peak > 0.02,
            "Expected audible MIDI Card output on Master bus, got peak={peak}"
        );
        assert_eq!(kernel.voice(2).active_slot, Some(1));
        let prog_before = kernel.voice(2).progress();
        assert!(prog_before > 0.01 && prog_before < 0.99);

        // Live-refresh MIDI pattern preserving beat phase
        let mut updated = midi_slot.clone();
        updated.pattern = Arc::new(MidiClipPattern {
            length_beats: 4.0,
            notes: vec![MidiNoteEvent {
                pitch: 64,
                start_beat: 0.0,
                duration_beats: 2.0,
                velocity: 115,
            }],
        });
        cmd_tx
            .push(AudioCommand::RefreshMidiSlot {
                lane: 2,
                slot: 1,
                midi: updated,
            })
            .unwrap();
        kernel.process_output(&mut out, 4);
        let prog_after = kernel.voice(2).progress();
        assert!(prog_after > prog_before);

        // Toggle playing MIDI slot once -> arms play-to-end (exiting_slot == Some(1))
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 2,
                slot: 1,
                immediate: false,
            })
            .unwrap();
        kernel.process_output(&mut out, 4);
        assert_eq!(kernel.voice(2).exiting_slot(), Some(1));

        // Render through loop end (~4 beats at 124 BPM) -> stops cleanly
        for _ in 0..500 {
            kernel.process_output(&mut out, 4);
            if kernel.voice(2).active_slot.is_none() {
                break;
            }
        }
        assert_eq!(kernel.voice(2).active_slot, None);

        // Move MIDI card to Lane 5 Slot 3 and verify telemetry + garbage defer-drop
        cmd_tx
            .push(AudioCommand::MoveOrSwapSlot {
                src_lane: 2,
                src_slot: 1,
                dst_lane: 5,
                dst_slot: 3,
            })
            .unwrap();
        kernel.process_output(&mut out, 4);
        assert!(!kernel.voice(2).has_slot(1));
        assert!(kernel.voice(5).has_slot(3));

        while tel_rx.pop().is_ok() {}
        let mut dropped_patterns = 0usize;
        while let Ok(item) = g_rx.pop() {
            if matches!(item, DeferredDrop::MidiPattern(_)) {
                dropped_patterns += 1;
            }
        }
        assert!(
            dropped_patterns >= 1,
            "Expected replaced MIDI pattern to be deferred off-thread"
        );
    }

    #[test]
    fn sampler_midi_card_plays_toggles_repitch_warp_and_defers_buffer_drop() {
        let routing = AudioRoutingConfig {
            master_channels: [0, 1],
            cue_channels: [2, 3],
            ..AudioRoutingConfig::default()
        };
        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(64);
        let (tel_tx, mut tel_rx) = RingBuffer::<AudioStateFrame>::new(32);
        let (g_tx, mut g_rx) = RingBuffer::<DeferredDrop>::new(64);
        let mut kernel = AudioKernel::new(44100, &routing, cmd_rx, tel_tx, g_tx);

        // Synthetic 440 Hz stereo sample (0.6 s)
        let frames = (44100.0 * 0.6) as usize;
        let mut pcm = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let s = (std::f32::consts::TAU * 440.0 * i as f32 / 44100.0).sin() * 0.65;
            pcm.push(s);
            pcm.push(s);
        }
        let sample_buf = Arc::new(StereoBuffer {
            sample_rate: 44100,
            samples: pcm,
            start_frame_offset: 0,
        });

        let pat = Arc::new(MidiClipPattern {
            length_beats: 4.0,
            notes: vec![crate::types::MidiNoteEvent {
                pitch: 64, // E4
                start_beat: 0.0,
                duration_beats: 2.0,
                velocity: 115,
            }],
        });

        let repitch_slot = LoadedSlotMidi {
            pattern: Arc::clone(&pat),
            builtin_preset: BuiltInPreset::PolySynth,
            plugin: None,
            sampler_buffer: Some(Arc::clone(&sample_buf)),
            sampler_config: SamplerConfig {
                root_note: 57, // A3 (8A)
                pitch_mode: crate::midi_sampler::SamplerPitchMode::Repitch,
                preserve_formants: true,
                one_shot: false,
            },
            is_drum_kit: false,
            camelot_bytes: *b"8A\0\0",
            camelot_len: 2,
            key_sync: true,
            semitone_override: 0,
            play_mode: SamplePlayMode::Loop,
            quantize_oneshot: false,
            stop_fx: StopFxKind::None,
            stop_fx_beats: 0.75,
            stop_fx_decay: 0.62,
        };

        cmd_tx
            .push(AudioCommand::LoadMidiSlot {
                lane: 1,
                slot: 0,
                midi: repitch_slot.clone(),
            })
            .unwrap();
        cmd_tx
            .push(AudioCommand::ToggleSlot {
                lane: 1,
                slot: 0,
                immediate: true,
            })
            .unwrap();

        let mut out = vec![0.0_f32; 256 * 4];
        let mut repitch_peak = 0.0_f32;
        for _ in 0..16 {
            out.fill(0.0);
            kernel.process_output(&mut out, 4);
            for frame in out.chunks_exact(4) {
                assert!(frame[0].is_finite() && frame[1].is_finite());
                repitch_peak = repitch_peak.max(frame[0].abs()).max(frame[1].abs());
            }
        }
        assert!(
            repitch_peak > 0.02,
            "Expected audible Sampler MIDI output in Repitch mode, got {repitch_peak}"
        );

        // Live-toggle to Warp mode while playing, preserving phase
        let prog_before = kernel.voice(1).progress();
        let mut warp_slot = repitch_slot;
        warp_slot.sampler_config.pitch_mode = crate::midi_sampler::SamplerPitchMode::Warp;
        cmd_tx
            .push(AudioCommand::RefreshMidiSlot {
                lane: 1,
                slot: 0,
                midi: warp_slot,
            })
            .unwrap();

        let mut warp_peak = 0.0_f32;
        for _ in 0..40 {
            out.fill(0.0);
            kernel.process_output(&mut out, 4);
            for frame in out.chunks_exact(4) {
                assert!(frame[0].is_finite() && frame[1].is_finite());
                warp_peak = warp_peak.max(frame[0].abs()).max(frame[1].abs());
            }
        }
        assert!(
            kernel.voice(1).progress() > prog_before,
            "Expected phase to advance continuously across Repitch -> Warp toggle"
        );
        assert!(
            warp_peak > 0.02,
            "Expected audible Sampler MIDI output in Warp mode, got {warp_peak}"
        );

        // Clear slot and confirm sampler Arc<StereoBuffer> is deferred off-thread
        cmd_tx
            .push(AudioCommand::ClearSlot { lane: 1, slot: 0 })
            .unwrap();
        kernel.process_output(&mut out, 4);
        while tel_rx.pop().is_ok() {}
        let mut dropped_bufs = 0usize;
        while let Ok(item) = g_rx.pop() {
            if matches!(item, DeferredDrop::Buffer(_)) {
                dropped_bufs += 1;
            }
        }
        assert!(
            dropped_bufs >= 1,
            "Expected replaced/cleared sampler StereoBuffer to be deferred off-thread"
        );
    }
}
