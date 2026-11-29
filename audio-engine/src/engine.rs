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

use crate::camelot::compute_key_sync_mode;
use crate::decoder::{AudioBufferCache, StereoBuffer};
use crate::dsp::{fast_tanh, BeatFxUnit, GainSmoother, PeakMeter};
use crate::quantizer::{MasterClock, QuantizedAction, QuantizerQueue};
use crate::recorder::{LiveSetRecorder, RecorderTap};
use crate::rt_pool::{mix_add_in_place, RtDeckPool};
use crate::types::{
    canonicalize_active_stems, has_pitched_stem, lufs_to_auto_gain_linear, stems_to_mask,
    AudioDeviceInfo, AudioRoutingConfig, BeatDivision, BeatFxKind, BeatGridData, ColorFxKind,
    EngineTelemetry, FxUnitSnapshot, LaneSnapshot, LiveMeterFrame, LoopSlotMeta, QuantizeMode,
    RecorderFormat, SamplePlayMode, SlotSnapshot, SlotState, StemType, WarpMode, NUM_LANES,
    SLOTS_PER_LANE, SLOTS_PER_PAGE,
};
use crate::voice::{DroppedVoiceResources, LoadedSlotAudio, StemVoice};

const MAX_CALLBACK_FRAMES: usize = 2048;

/// Heap-backed objects returned from the real-time CoreAudio callback to be dropped off-thread.
pub enum DeferredDrop {
    Buffer(Arc<StereoBuffer>),
    BeatGrid(Arc<BeatGridData>),
}

/// Commands sent from the UI / Hardware Controller to the CoreAudio callback via lock-free `rtrb`.
pub enum AudioCommand {
    LoadSlot {
        lane: usize,
        slot: usize,
        audio: LoadedSlotAudio,
    },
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
    StopCuePreview,
    /// Load a decoded full-track stereo buffer into the Prep Editor whole-track player.
    LoadTrackPreview {
        buffer: Arc<StereoBuffer>,
        start_sec: f64,
        autoplay: bool,
        seq: u32,
    },
    /// Load 4 separated stem buffers into the Prep Editor whole-track player with live stem checkboxes.
    LoadTrackPreviewStems {
        stems: [Option<Arc<StereoBuffer>>; 4],
        stem_mask: u8,
        start_sec: f64,
        autoplay: bool,
        seq: u32,
    },
    /// Smoothly toggle active stems on the Prep Editor whole-track preview player (6ms ramp).
    SetTrackPreviewStemMask(u8),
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
    pub cue_peak_l: f32,
    pub cue_peak_r: f32,
    pub active_slots: [Option<usize>; NUM_LANES],
    pub queued_slots: [Option<usize>; NUM_LANES],
    pub lane_progress: [f32; NUM_LANES],
    pub lane_peak: [f32; NUM_LANES],
    pub cue_preview_active: bool,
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
            cue_peak_l: 0.0,
            cue_peak_r: 0.0,
            active_slots: [None; NUM_LANES],
            queued_slots: [None; NUM_LANES],
            lane_progress: [0.0; NUM_LANES],
            lane_peak: [0.0; NUM_LANES],
            cue_preview_active: false,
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
                StemVoice::new(StemType::Bass, sample_rate),
                StemVoice::new(StemType::Melody, sample_rate),
                StemVoice::new(StemType::Vocals, sample_rate),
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

    groups: [RtLaneGroup; 4],
    cue_preview: StemVoice,
    cue_preview_sync_to_master: bool,
    cue_preview_seq: u32,
    cue_preview_buf: Vec<f32>,
    track_preview_buf: Option<Arc<StereoBuffer>>,
    track_preview_stems: [Option<Arc<StereoBuffer>>; 4],
    track_preview_stem_mask: u8,
    track_preview_stem_gains: [GainSmoother; 4],
    track_preview_pos_frames: f64,
    track_preview_playing: bool,
    track_preview_env: f32,
    track_preview_env_step: f32,
    track_preview_seq: u32,
    master_buf: Vec<f32>,
    cue_buf: Vec<f32>,
    fx_units: [BeatFxUnit; 4],
    fx_in_buf: Vec<f32>,
    fx_out_buf: Vec<f32>,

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
            groups: std::array::from_fn(|_| RtLaneGroup::new(sr)),
            cue_preview: StemVoice::new_cue_preview(StemType::Melody, sr),
            cue_preview_sync_to_master: true,
            cue_preview_seq: 0,
            cue_preview_buf: vec![0.0; MAX_CALLBACK_FRAMES * 2],
            track_preview_buf: None,
            track_preview_stems: [None, None, None, None],
            track_preview_stem_mask: 0b1111,
            track_preview_stem_gains: std::array::from_fn(|_| {
                GainSmoother::new(1.0, sr as f32, 6.0)
            }),
            track_preview_pos_frames: 0.0,
            track_preview_playing: false,
            track_preview_env: 0.0,
            track_preview_env_step: 1.0 / (0.006 * sr as f32).max(32.0),
            track_preview_seq: 0,
            master_buf: vec![0.0; MAX_CALLBACK_FRAMES * 2],
            cue_buf: vec![0.0; MAX_CALLBACK_FRAMES * 2],
            fx_units: std::array::from_fn(|i| BeatFxUnit::new(sr as f32, i)),
            fx_in_buf: vec![0.0; MAX_CALLBACK_FRAMES * 2],
            fx_out_buf: vec![0.0; MAX_CALLBACK_FRAMES * 2],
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
            self.track_preview_env_step = 1.0 / (0.006 * sr as f32).max(32.0);
            for si in 0..4 {
                let target = if (self.track_preview_stem_mask & (1 << si)) != 0 {
                    1.0
                } else {
                    0.0
                };
                self.track_preview_stem_gains[si] = GainSmoother::new(target, sr as f32, 6.0);
            }
            self.master_peak_l = PeakMeter::new(sr as f32);
            self.master_peak_r = PeakMeter::new(sr as f32);
            self.cue_peak_l = PeakMeter::new(sr as f32);
            self.cue_peak_r = PeakMeter::new(sr as f32);
            for unit in &mut self.fx_units {
                unit.set_sample_rate(sr as f32);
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
        for b in res.0.into_iter().flatten() {
            let _ = self.garbage_tx.push(DeferredDrop::Buffer(b));
        }
        if let Some(g) = res.1 {
            let _ = self.garbage_tx.push(DeferredDrop::BeatGrid(g));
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
        self.clock.playing = true;
        if !had_active && !self.quantizer.has_pending_beat_events() {
            // Align master clock downbeat to beat 0 so the first loop starts with zero delay
            // and all subsequent quantized loops lock cleanly to it.
            self.clock.beat_pos = 0.0;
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
        // Immediate launches start on-beat rather than late by `pickup_ms`; if other lanes are
        // already playing, lock warped loops directly onto the current Master Clock bar phase!
        self.voice_mut(lane).clear_pickup_offset();
        if had_active {
            self.voice_mut(lane)
                .align_start_to_master_beat(master_beat, master_bpm);
        }
        self.defer_drop(old);
    }

    fn schedule_slot_at_beat_rt(&mut self, lane: usize, slot: usize, target_beat: f64) {
        if lane >= NUM_LANES {
            return;
        }
        let pickup_master_beats = self
            .voice(lane)
            .slot_pickup_master_beats(slot, self.clock.bpm);
        let fire_beat = (target_beat - pickup_master_beats).max(self.clock.beat_pos);
        self.quantizer.schedule_with_pickup(
            fire_beat,
            target_beat,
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
            .any(|(lane, s)| s.map(|idx| self.voice(lane).slots.get(idx).and_then(|x| x.as_ref()).is_some()).unwrap_or(false));
        if any_target {
            self.clock.playing = true;
        }
        let had_active = self.any_lane_active();
        let immediate = self.quantize == QuantizeMode::Off
            || (!had_active && !self.quantizer.has_pending_beat_events());

        if immediate {
            if !had_active && !self.quantizer.has_pending_beat_events() {
                self.clock.beat_pos = 0.0;
            }
            let (cam, len) = self.master_camelot();
            let cam_str = std::str::from_utf8(&cam[..len as usize]).unwrap_or("8A");
            let allow_adjacent = self.allow_adjacent_key;
            let master_beat = self.clock.beat_pos;
            let master_bpm = self.clock.bpm;
            for lane in 0..NUM_LANES {
                self.quantizer.clear_lane(lane);
                match slots[lane] {
                    Some(slot) if slot < SLOTS_PER_LANE => {
                        let old = self
                            .voice_mut(lane)
                            .trigger_slot(slot, cam_str, true, allow_adjacent);
                        self.voice_mut(lane).clear_pickup_offset();
                        if had_active {
                            self.voice_mut(lane)
                                .align_start_to_master_beat(master_beat, master_bpm);
                        }
                        self.defer_drop(old);
                    }
                    _ => {
                        self.voice_mut(lane).stop();
                    }
                }
            }
        } else {
            let target = self.clock.next_quantized_beat(self.quantize);
            for lane in 0..NUM_LANES {
                match slots[lane] {
                    Some(slot) if slot < SLOTS_PER_LANE => {
                        self.schedule_slot_at_beat_rt(lane, slot, target);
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
                        continue;
                    }
                    let old = self.voice_mut(lane).load_slot(slot, audio);
                    self.defer_drop(old);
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
                        // One-shots retrigger from the start on plain press and stop on Shift-press.
                        if immediate {
                            if self.quantizer.queued_slot(lane) == Some(slot) {
                                self.quantizer.clear_lane(lane);
                            }
                            if self.voice(lane).active_slot == Some(slot) {
                                self.quantizer.clear_lane(lane);
                                self.voice_mut(lane).stop();
                            }
                        } else if self.voice(lane).slot_is_unquantized_oneshot(slot) {
                            self.launch_slot_now_rt(lane, slot);
                        } else {
                            self.trigger_slot_rt(lane, slot);
                        }
                    } else if immediate {
                        self.launch_slot_now_rt(lane, slot);
                    } else if self.quantizer.queued_slot(lane) == Some(slot) {
                        self.quantizer.clear_lane(lane);
                    } else if self.voice(lane).active_slot == Some(slot)
                        && !self.voice(lane).is_stopping()
                    {
                        self.quantizer.clear_lane(lane);
                        self.voice_mut(lane).stop();
                    } else if self.voice(lane).active_slot.is_some()
                        && !self.voice(lane).is_stopping()
                    {
                        if self.voice(lane).can_handoff_on_loop_end(
                            self.clock.beat_pos,
                            self.clock.bpm,
                            self.quantize,
                        ) {
                            self.quantizer
                                .schedule_on_loop_end(QuantizedAction::TriggerSlot { lane, slot });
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
                AudioCommand::StopLane { lane } => {
                    if lane < NUM_LANES {
                        self.quantizer.clear_lane(lane);
                        self.voice_mut(lane).stop();
                    }
                }
                AudioCommand::StopAll => {
                    for lane in 0..NUM_LANES {
                        self.quantizer.clear_lane(lane);
                        self.voice_mut(lane).stop();
                    }
                    self.cue_preview.stop();
                    self.track_preview_playing = false;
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
                        self.voice_mut(lane).set_color_fx(kind);
                    }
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
                        self.voice_mut(lane)
                            .set_slot_warp_enabled(slot, warp_enabled);
                    }
                }
                AudioCommand::SetFxUnitEnabled { unit, enabled } => {
                    if let Some(u) = self.fx_units.get_mut(unit) {
                        u.set_enabled(enabled);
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
                } => {
                    self.master_channels = master_channels;
                    self.cue_channels = cue_channels;
                    self.cue_mix = cue_mix.clamp(0.0, 1.0);
                    self.split_cue = split_cue;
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
                    self.defer_drop(old2);
                }
                AudioCommand::SetCuePreviewStemMask(mask) => {
                    self.cue_preview.set_live_stem_mask(mask);
                }
                AudioCommand::StopCuePreview => {
                    self.cue_preview.stop();
                }
                AudioCommand::LoadTrackPreview {
                    buffer,
                    start_sec,
                    autoplay,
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
                    let mask = if (stem_mask & 0b1111) == 0 {
                        0b1111
                    } else {
                        stem_mask & 0b1111
                    };
                    self.track_preview_stem_mask = mask;
                    for si in 0..4 {
                        let g = if (mask & (1 << si)) != 0 { 1.0 } else { 0.0 };
                        self.track_preview_stem_gains[si].set_immediate(g);
                    }
                    if let Some((src_sr, max_frame)) = self.track_preview_geometry() {
                        self.track_preview_pos_frames =
                            (start_sec.max(0.0) * src_sr).clamp(0.0, max_frame);
                        self.track_preview_env = 0.0;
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
                    let valid = mask & 0b1111;
                    if valid != 0 {
                        self.track_preview_stem_mask = valid;
                        for si in 0..4 {
                            let target = if (valid & (1 << si)) != 0 { 1.0 } else { 0.0 };
                            self.track_preview_stem_gains[si].set_target(target);
                        }
                    }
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
                        for b in old.0.into_iter().flatten() {
                            let _ = self.garbage_tx.push(DeferredDrop::Buffer(b));
                        }
                        if let Some(g) = old.1 {
                            let _ = self.garbage_tx.push(DeferredDrop::BeatGrid(g));
                        }
                    }
                    QuantizedAction::StopLane { lane } => {
                        if lane < NUM_LANES {
                            self.voice_mut(lane).stop();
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

        // Pre-check whether any Beat FX unit needs individual per-lane taps inside each 4-lane group
        let mut group_needs_lane_taps = [false; 4];
        for unit in &self.fx_units {
            let needs_tap = unit.is_active_or_tail()
                || matches!(unit.kind, BeatFxKind::BeatRepeat | BeatFxKind::TapeStop);
            if !unit.master && needs_tap && unit.lane_mask != 0 {
                for gi in 0..4 {
                    let group_bits = (unit.lane_mask >> (gi * 4)) & 0xF;
                    if group_bits != 0 && group_bits != 0xF {
                        group_needs_lane_taps[gi] = true;
                    }
                }
            }
        }

        let mut group_has_audio = [false; 4];

        // 3. Render all 4 Lane Groups (16 stereo sample voices) at Master BPM.
        //    When 2+ groups are active and the real-time Audio Workgroup pool is enabled,
        //    groups render in parallel across Apple Silicon Performance cores!
        let mut active_jobs: [(*mut std::ffi::c_void, f64, usize, f32, bool); 4] =
            [(std::ptr::null_mut(), 124.0, 0, 1.0, false); 4];
        let mut active_job_count = 0usize;

        for gi in 0..4 {
            let group = &mut self.groups[gi];
            let any_active = group
                .voices
                .iter()
                .any(|v| v.active_slot.is_some() || v.has_pending_handoff() || v.has_fx_tail());
            if !any_active {
                for k in 0..4 {
                    group.voices[k].render_into(
                        master_bpm,
                        frames,
                        &mut group.post_out,
                        &mut group.cue_out,
                    );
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

        // Drain any voice resources replaced during sample-accurate end-of-loop split handoffs
        for group in &mut self.groups {
            for voice in &mut group.voices {
                let old = voice.take_pending_drop();
                for b in old.0.into_iter().flatten() {
                    let _ = self.garbage_tx.push(DeferredDrop::Buffer(b));
                }
                if let Some(g) = old.1 {
                    let _ = self.garbage_tx.push(DeferredDrop::BeatGrid(g));
                }
            }
        }

        // Vector-sum all active lane groups' Master & Headphone Cue outputs via Apple vDSP / NEON
        let n_samples = frames * 2;
        for gi in 0..4 {
            if group_has_audio[gi] {
                let group = &self.groups[gi];
                mix_add_in_place(&mut self.master_buf[..n_samples], &group.post_out[..n_samples]);
                mix_add_in_place(&mut self.cue_buf[..n_samples], &group.cue_out[..n_samples]);
            }
        }

        // 3b. Process 4 Assignable Beat-Synced Performance FX Units (per-lane bitmask or Master)
        let unit_bps = if self.clock.playing {
            (master_bpm / 60.0) / (self.sample_rate.max(8000) as f64)
        } else {
            0.0
        };
        for u in 0..4 {
            let lane_mask = self.fx_units[u].lane_mask;
            let is_master = self.fx_units[u].master;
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
        if self.cue_preview.active_slot.is_some() {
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
                                self.track_preview_pos_frames = max_frame;
                                self.track_preview_playing = false;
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
                            for si in 0..4 {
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
                                self.track_preview_pos_frames = max_frame;
                                self.track_preview_playing = false;
                            }
                        } else if self.track_preview_env > 1e-5 {
                            self.track_preview_env =
                                (self.track_preview_env - self.track_preview_env_step).max(0.0);
                            let mut sum_l = 0.0_f32;
                            let mut sum_r = 0.0_f32;
                            for si in 0..4 {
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

        // 5. Soft-clip Master & Cue buses, tap Master Recorder, and route to CoreAudio channels!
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
            let m_l = soft_clip(self.master_buf[i * 2]);
            let m_r = soft_clip(self.master_buf[i * 2 + 1]);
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
                    if self.cue_preview.active_slot.is_some() || track_preview_audible {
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
                cue_peak_l: self.cue_peak_l.level(),
                cue_peak_r: self.cue_peak_r.level(),
                cue_preview_active: self.cue_preview.active_slot.is_some(),
                cue_preview_position_sec: self.cue_preview.position_sec(),
                cue_preview_seq: self.cue_preview_seq,
                track_preview_playing: self.track_preview_playing,
                track_preview_position_sec: track_preview_pos_sec,
                track_preview_seq: self.track_preview_seq,
                ..Default::default()
            };
            for lane in 0..NUM_LANES {
                let voice = self.voice(lane);
                frame.active_slots[lane] = voice.active_slot;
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
            let active =
                voice.active_slot.is_some() || voice.has_pending_handoff() || voice.has_fx_tail();
            voice.render_into(master_bpm, frames, &mut group.post_out, &mut group.cue_out);
            group.lane_has_audio[k] = active;
        }
    }
}

#[inline]
fn soft_clip(x: f32) -> f32 {
    if x.abs() <= 0.85 {
        x
    } else {
        fast_tanh(x)
    }
}

/// Non-RT mirror of lane state merged with real-time `AudioStateFrame` to build `EngineTelemetry`.
struct MirrorLane {
    label: Option<String>,
    volume: f32,
    filter: f32,
    color_fx: ColorFxKind,
    muted: bool,
    cue: bool,
    slots: [Option<LoopSlotMeta>; SLOTS_PER_LANE],
    slot_waveforms: [Vec<u8>; SLOTS_PER_LANE],
}

impl MirrorLane {
    fn new() -> Self {
        Self {
            label: None,
            volume: 0.9,
            filter: 0.0,
            color_fx: ColorFxKind::Filter,
            muted: false,
            cue: false,
            slots: std::array::from_fn(|_| None),
            slot_waveforms: std::array::from_fn(|_| Vec::new()),
        }
    }

    fn set_slot(&mut self, slot: usize, meta: LoopSlotMeta, waveform: Vec<u8>) {
        self.slots[slot] = Some(meta);
        self.slot_waveforms[slot] = waveform;
    }

    fn clear_slot(&mut self, slot: usize) {
        self.slots[slot] = None;
        self.slot_waveforms[slot].clear();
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
        bool,
        bool,
        bool,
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

        let host = cpal::default_host();
        let needs_reopen = match (configured_device.as_deref(), active_snapshot) {
            // Stream died or disconnected: reopen if any output device is available
            (_, Some((_, _, _, true))) | (_, None) => host.default_output_device().is_some(),

            // "System Default Output": follow macOS Sound Output device, sample rate, and channel changes
            (None, Some((active_name, active_sr, active_ch, false))) => {
                match host.default_output_device() {
                    Some(dev) => {
                        let def_name = dev.name().ok();
                        let def_cfg = dev.default_output_config().ok();
                        let name_changed = def_name.as_deref() != Some(active_name.as_str());
                        let fmt_changed = def_cfg
                            .map(|c| {
                                c.sample_rate().0 != active_sr || c.channels() as usize != active_ch
                            })
                            .unwrap_or(false);
                        name_changed || fmt_changed
                    }
                    None => false,
                }
            }

            // Explicit device selected:
            // - If we're currently on a fallback device, switch onto the preferred device as soon as it appears.
            // - If the active device disappeared from CoreAudio, fall back to System Default so audio continues!
            (Some(target_name), Some((active_name, active_sr, active_ch, false))) => {
                let mut target_present = false;
                let mut active_present = false;
                let mut active_fmt_changed = false;
                if let Ok(devs) = host.output_devices() {
                    for d in devs {
                        let Ok(name) = d.name() else { continue };
                        if name == target_name && d.default_output_config().is_ok() {
                            target_present = true;
                        }
                        if name == active_name {
                            if let Ok(cfg) = d.default_output_config() {
                                active_present = true;
                                if cfg.sample_rate().0 != active_sr
                                    || cfg.channels() as usize != active_ch
                                {
                                    active_fmt_changed = true;
                                }
                            }
                        }
                    }
                }
                if active_name != target_name {
                    // On fallback: switch if preferred device came back, or if fallback itself vanished/drifted
                    if target_present || !active_present || active_fmt_changed {
                        true
                    } else {
                        // Also follow System Default while on fallback so switching macOS output works
                        host.default_output_device()
                            .and_then(|d| d.name().ok())
                            .as_deref()
                            != Some(active_name.as_str())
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
        let waveform = compute_slot_waveform_peaks(
            &audio.stem_buffers,
            audio.active_stem_mask,
            &audio.beatgrid,
            audio.start_beat,
            audio.end_beat,
            audio.start_sec,
            audio.end_sec,
            SLOT_WAVEFORM_BINS,
        );
        let sample_bpm = meta
            .bpm
            .filter(|b| b.is_finite() && *b >= 40.0 && *b <= 240.0)
            .unwrap_or_else(|| {
                let nom = eff_grid.nominal_loop_bpm(meta.start_beat, meta.end_beat);
                if nom.is_finite() && nom >= 40.0 && nom <= 240.0 {
                    nom
                } else {
                    eff_grid.avg_bpm
                }
            });
        let sample_cam = if meta.key_sync && has_pitched_stem(&meta.active_stems) {
            meta.camelot_key.clone()
        } else {
            None
        };

        let mut inner = self.inner.lock().unwrap();
        drain_garbage(&mut inner);
        let bank_was_empty = inner
            .lanes
            .iter()
            .all(|l| l.slots.iter().all(|s| s.is_none()));
        inner.lanes[lane].set_slot(slot, meta, waveform);
        let _ = inner
            .cmd_tx
            .push(AudioCommand::LoadSlot { lane, slot, audio });
        // When dropping the very first sample into an empty Sample Bank, adopt its BPM & Key onto Master Clock!
        if bank_was_empty {
            adopt_master_tempo_key(&mut inner, Some(sample_bpm), sample_cam.as_deref());
        }
        self.bump_waveform_rev();
        self.bump_rev();
        Ok(())
    }

    /// Refresh any Sample Bank slot(s) currently holding `meta.loop_id` after edits in Prep Editor or Slot Inspector.
    pub fn refresh_loop_if_loaded(&self, mut meta: LoopSlotMeta) -> Result<bool> {
        meta.active_stems = canonicalize_active_stems(meta.stem_type, &meta.active_stems);
        let targets: Vec<(usize, usize, i32)> = {
            let inner = self.inner.lock().unwrap();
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
        let waveform = compute_slot_waveform_peaks(
            &stem_buffers,
            active_stem_mask,
            &grid,
            meta.start_beat,
            meta.end_beat,
            meta.start_sec,
            meta.end_sec,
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
                .push(AudioCommand::LoadSlot { lane, slot, audio });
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

        let unique_paths: Vec<PathBuf> = {
            let mut seen = std::collections::HashSet::new();
            let mut out = Vec::new();
            for m in &metas {
                for &st in &m.active_stems {
                    if let Some(p_str) = m.stem_file_paths[st.index()].as_deref() {
                        let p = PathBuf::from(p_str);
                        if seen.insert(p.clone()) {
                            out.push(p);
                        }
                    }
                }
                if !m.stem_file_path.is_empty() {
                    let p = PathBuf::from(&m.stem_file_path);
                    if seen.insert(p.clone()) {
                        out.push(p);
                    }
                }
            }
            out
        };

        let cache = &self.buffer_cache;
        let decoded_map: HashMap<PathBuf, Arc<StereoBuffer>> = std::thread::scope(|s| {
            let handles: Vec<_> = unique_paths
                .iter()
                .map(|p| {
                    let p_ref = p.as_path();
                    s.spawn(move || (p.clone(), cache.get_or_decode(p_ref)))
                })
                .collect();
            let mut map = HashMap::with_capacity(handles.len());
            for h in handles {
                if let Ok((p, Ok(buf))) = h.join() {
                    map.insert(p, buf);
                }
            }
            map
        });

        let mut grid_map: HashMap<String, Arc<BeatGridData>> = HashMap::new();

        let track_bpm = metas
            .first()
            .map(|m| m.beatgrid.avg_bpm)
            .filter(|b| b.is_finite() && *b >= 40.0 && *b <= 240.0);
        let track_cam = metas.first().and_then(|m| m.camelot_key.clone());

        let mut prepared: Vec<(usize, usize, LoopSlotMeta, LoadedSlotAudio, Vec<u8>)> =
            Vec::with_capacity(metas.len());
        for mut meta in metas {
            let slot = meta.slot_order;
            if slot >= SLOTS_PER_LANE {
                continue;
            }
            let mut stem_buffers: [Option<Arc<StereoBuffer>>; 4] = [None, None, None, None];
            for &st in &meta.active_stems {
                if let Some(p_str) = meta.stem_file_paths[st.index()].as_deref() {
                    if let Some(buf) = decoded_map.get(&PathBuf::from(p_str)) {
                        stem_buffers[st.index()] = Some(Arc::clone(buf));
                    }
                }
            }
            if stem_buffers.iter().all(|b| b.is_none()) {
                if let Some(buf) = decoded_map.get(&PathBuf::from(&meta.stem_file_path)) {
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
            let waveform = compute_slot_waveform_peaks(
                &audio.stem_buffers,
                audio.active_stem_mask,
                &audio.beatgrid,
                audio.start_beat,
                audio.end_beat,
                audio.start_sec,
                audio.end_sec,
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
            if inner.lanes[lane].slots[slot].is_some() {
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
                if inner.lanes[lane].slots[slot].is_some() {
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

    /// Move a loaded sample from `(src_lane, src_slot)` to `(dst_lane, dst_slot)`,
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

        if inner.lanes[src_lane].slots[src_slot].is_none() {
            return Ok(false);
        }

        let mut src_meta = inner.lanes[src_lane].slots[src_slot].take();
        let src_wf = std::mem::take(&mut inner.lanes[src_lane].slot_waveforms[src_slot]);

        let mut dst_meta = inner.lanes[dst_lane].slots[dst_slot].take();
        let dst_wf = std::mem::take(&mut inner.lanes[dst_lane].slot_waveforms[dst_slot]);

        let swapped = dst_meta.is_some();

        if let Some(m) = &mut src_meta {
            m.slot_order = dst_slot;
        }
        if let Some(m) = &mut dst_meta {
            m.slot_order = src_slot;
        }

        inner.lanes[dst_lane].slots[dst_slot] = src_meta;
        inner.lanes[dst_lane].slot_waveforms[dst_slot] = src_wf;

        inner.lanes[src_lane].slots[src_slot] = dst_meta;
        inner.lanes[src_lane].slot_waveforms[src_slot] = dst_wf;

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
        if inner.lanes[lane].slots[slot].is_some() {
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
        if inner.lanes[lane].slots[slot].is_some() {
            inner.playing = true;
            let _ = inner.cmd_tx.push(AudioCommand::ToggleSlot {
                lane,
                slot,
                immediate,
            });
            self.bump_rev();
        }
    }

    pub fn stop_lane(&self, lane: usize) {
        if lane >= NUM_LANES {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        let _ = inner.cmd_tx.push(AudioCommand::StopLane { lane });
        self.bump_rev();
    }

    /// Stop a 4-lane block (`start_lane..start_lane+4`, e.g. from Kontrol F1 Shift+Sync).
    pub fn stop_lane_group(&self, start_lane: usize) {
        let mut inner = self.inner.lock().unwrap();
        for offset in 0..4 {
            let lane = start_lane + offset;
            if lane < NUM_LANES {
                let _ = inner.cmd_tx.push(AudioCommand::StopLane { lane });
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
        let _ = inner
            .cmd_tx
            .push(AudioCommand::SetLaneColorFx { lane, kind });
        self.bump_rev();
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

    pub fn set_playing(&self, playing: bool) {
        let mut inner = self.inner.lock().unwrap();
        inner.playing = playing;
        let _ = inner.cmd_tx.push(AudioCommand::SetPlaying(playing));
        self.bump_rev();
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
            let pickup_sec = (meta.pickup_ms / 1000.0).clamp(0.0, 0.75);
            (start_sec - pickup_sec).max(0.0)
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

    pub fn stop_cue_preview(&self) {
        self.cue_preview_gen.fetch_add(1, Ordering::SeqCst);
        let mut inner = self.inner.lock().unwrap();
        inner.cue_preview_loop_id = None;
        inner.cue_preview_loaded_mask = 0;
        let _ = inner.cmd_tx.push(AudioCommand::StopCuePreview);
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

    /// Commit a decoded full-track stereo buffer only if `req_gen` is still the latest track-preview request.
    pub fn load_track_preview_if_current(
        &self,
        req_gen: u64,
        track_id: String,
        buffer: Arc<StereoBuffer>,
        start_sec: f64,
        autoplay: bool,
    ) -> bool {
        if self.track_preview_gen.load(Ordering::SeqCst) != req_gen {
            return false;
        }
        let duration_sec = buffer.duration_sec();
        let clamped_start = start_sec.clamp(0.0, duration_sec);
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
        let _ = inner.cmd_tx.push(AudioCommand::LoadTrackPreview {
            buffer,
            start_sec: clamped_start,
            autoplay,
            seq,
        });
        self.bump_rev();
        true
    }

    /// Load 4 separated stem buffers into the Prep Editor whole-track preview player with live stem checkboxes.
    pub fn load_track_preview_stems(
        &self,
        track_id: String,
        stems: [Option<Arc<StereoBuffer>>; 4],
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
        stems: [Option<Arc<StereoBuffer>>; 4],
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
        let stem_mask = if raw_mask == 0 { 0b1111 } else { raw_mask };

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
                if slot < SLOTS_PER_LANE && inner.lanes[lane].slots[slot].is_some() {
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

        let structural_key = (
            rev,
            f.active_slots,
            f.queued_slots,
            cue_active,
            tp_playing,
            is_rec,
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
fn quantize_progress(v: f32) -> f32 {
    (v.clamp(0.0, 1.0) * 8192.0).floor() / 8192.0
}

fn decode_meta_stem_buffers(
    cache: &AudioBufferCache,
    meta: &LoopSlotMeta,
    decode_all_available: bool,
) -> Result<[Option<Arc<StereoBuffer>>; 4]> {
    let active = canonicalize_active_stems(meta.stem_type, &meta.active_stems);
    let active_mask = stems_to_mask(&active);

    let mut targets: [Option<PathBuf>; 4] = [None, None, None, None];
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

    let decoded: [Option<Arc<StereoBuffer>>; 4] = std::thread::scope(|s| {
        let handles: Vec<_> = targets
            .iter()
            .map(|p_opt| {
                s.spawn(move || {
                    p_opt
                        .as_ref()
                        .and_then(|p| cache.get_or_decode(p).ok())
                })
            })
            .collect();
        let mut it = handles.into_iter().map(|h| h.join().ok().flatten());
        [
            it.next().unwrap_or(None),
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

const SLOT_WAVEFORM_BINS: usize = 96;

/// Linearly interpolate source timestamp (seconds) for a fractional absolute beat index.
#[inline]
fn beat_to_sec_lerp(beatgrid: &BeatGridData, beat_f: f64) -> f64 {
    let clamped = beat_f.max(0.0);
    let b0 = clamped.floor() as usize;
    let frac = clamped - b0 as f64;
    let t0 = beatgrid.beat_time(b0);
    if frac <= 1e-6 {
        t0
    } else {
        let t1 = beatgrid.beat_time(b0 + 1);
        t0 + (t1 - t0) * frac
    }
}

/// Build the effective beatgrid for a sample, honoring any per-sample BPM override cleanly.
fn effective_sample_beatgrid(meta: &LoopSlotMeta) -> BeatGridData {
    let base = &meta.beatgrid;
    let Some(override_bpm) = meta
        .bpm
        .filter(|b| b.is_finite() && *b >= 40.0 && *b <= 240.0)
    else {
        return base.clone();
    };
    let nominal = base.nominal_loop_bpm(meta.start_beat, meta.end_beat);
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
    let anchor_sec = base.beat_time(meta.start_beat);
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

/// Compute a beat-aligned (or free-time) `0..=255` peak envelope across the sample span from the slot's
/// active stem buffer(s) so the Remix Deck card waveform aligns 1:1 with the warped playhead.
#[allow(clippy::too_many_arguments)]
fn compute_slot_waveform_peaks(
    stem_buffers: &[Option<Arc<StereoBuffer>>; 4],
    active_stem_mask: u8,
    beatgrid: &BeatGridData,
    start_beat: usize,
    end_beat: usize,
    free_start_sec: Option<f64>,
    free_end_sec: Option<f64>,
    num_bins: usize,
) -> Vec<u8> {
    if num_bins == 0 {
        return Vec::new();
    }

    let mut active: [&StereoBuffer; 4] = [&EMPTY_STEREO_BUF; 4];
    let mut active_count = 0usize;
    for stem in StemType::ALL {
        if (active_stem_mask & stem.bit()) != 0 {
            if let Some(buf) = stem_buffers[stem.index()].as_deref() {
                if buf.num_frames() > 0 {
                    active[active_count] = buf;
                    active_count += 1;
                }
            }
        }
    }
    if active_count == 0 {
        // Fallback to any loaded stem buffer if mask was empty
        for buf in stem_buffers.iter().flatten() {
            if buf.num_frames() > 0 {
                active[active_count] = buf;
                active_count += 1;
            }
        }
    }
    if active_count == 0 {
        return Vec::new();
    }

    let len_beats = end_beat.saturating_sub(start_beat).max(1) as f64;
    let free_span = match (free_start_sec, free_end_sec) {
        (Some(s), Some(e)) if e > s + 0.01 => Some((s.max(0.0), e)),
        _ => None,
    };
    let bin_time_bounds = |bin: usize| -> (f64, f64) {
        if let Some((fs, fe)) = free_span {
            let span = fe - fs;
            let t0 = fs + (bin as f64 / num_bins as f64) * span;
            let t1 = fs + ((bin + 1) as f64 / num_bins as f64) * span;
            (t0.max(0.0), t1.max(t0))
        } else {
            let b0 = start_beat as f64 + (bin as f64 / num_bins as f64) * len_beats;
            let b1 = start_beat as f64 + ((bin + 1) as f64 / num_bins as f64) * len_beats;
            let t0 = beat_to_sec_lerp(beatgrid, b0).max(0.0);
            let t1 = beat_to_sec_lerp(beatgrid, b1).max(t0);
            (t0, t1)
        }
    };
    let mut raw_peaks = vec![0.0_f32; num_bins];
    let mut max_peak = 0.0_f32;

    if active_count == 1 {
        let buf = active[0];
        let sr = buf.sample_rate.max(1) as f64;
        let total_frames = buf.num_frames();
        for (bin, slot) in raw_peaks.iter_mut().enumerate() {
            let (t0, t1) = bin_time_bounds(bin);
            let f0 = ((t0 * sr).floor() as usize).min(total_frames.saturating_sub(1));
            let f1 = (((t1 * sr).ceil() as usize).max(f0 + 1)).min(total_frames);
            let span = f1.saturating_sub(f0);
            let step = (span / 1024).max(1);
            let mut mx = 0.0_f32;
            let mut f = f0;
            while f < f1 {
                let l = buf.samples[f * 2].abs();
                let r = buf.samples[f * 2 + 1].abs();
                mx = mx.max(l).max(r);
                f += step;
            }
            *slot = mx;
            if mx > max_peak {
                max_peak = mx;
            }
        }
    } else {
        let ref_buf = active[0];
        let ref_sr = ref_buf.sample_rate.max(1) as f64;
        let ref_frames = ref_buf.num_frames();
        let same_sr = active[..active_count]
            .iter()
            .all(|b| b.sample_rate == ref_buf.sample_rate);

        for (bin, slot) in raw_peaks.iter_mut().enumerate() {
            let (t0, t1) = bin_time_bounds(bin);
            let f0 = ((t0 * ref_sr).floor() as usize).min(ref_frames.saturating_sub(1));
            let f1 = (((t1 * ref_sr).ceil() as usize).max(f0 + 1)).min(ref_frames);
            let span = f1.saturating_sub(f0);
            let step = (span / 768).max(1);
            let mut mx = 0.0_f32;
            let mut f = f0;
            while f < f1 {
                let mut sum_l = 0.0_f32;
                let mut sum_r = 0.0_f32;
                if same_sr {
                    for b in &active[..active_count] {
                        if f < b.num_frames() {
                            sum_l += b.samples[f * 2];
                            sum_r += b.samples[f * 2 + 1];
                        }
                    }
                } else {
                    let t = f as f64 / ref_sr;
                    for b in &active[..active_count] {
                        let bf = (t * b.sample_rate.max(1) as f64).floor() as usize;
                        if bf < b.num_frames() {
                            sum_l += b.samples[bf * 2];
                            sum_r += b.samples[bf * 2 + 1];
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
        }
    }

    if max_peak <= 0.002 {
        return vec![0u8; num_bins];
    }

    // Gentle capped normalization: loud drops reach full height while quiet loops stay legible
    // and genuinely near-silent stems remain visibly low.
    let gain = (1.0 / max_peak.max(0.28)).min(3.5);
    raw_peaks
        .into_iter()
        .map(|p| ((p * gain).clamp(0.0, 1.0) * 255.0).round() as u8)
        .collect()
}

static EMPTY_STEREO_BUF: StereoBuffer = StereoBuffer {
    samples: Vec::new(),
    sample_rate: 44100,
};

fn build_loaded_slot_audio(
    stem_buffers: [Option<Arc<StereoBuffer>>; 4],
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
        auto_gain_linear: lufs_to_auto_gain_linear(meta.integrated_lufs),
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

    let lanes: [LaneSnapshot; NUM_LANES] = std::array::from_fn(|lane| {
        let ml = &inner.lanes[lane];
        let active_slot = f.active_slots[lane];
        let queued_slot = f.queued_slots[lane];

        let slots = std::array::from_fn(|slot_idx| {
            let Some(meta) = &ml.slots[slot_idx] else {
                return SlotSnapshot::empty(slot_idx);
            };
            let state = if active_slot == Some(slot_idx) {
                SlotState::Playing
            } else if queued_slot == Some(slot_idx) {
                SlotState::Queued
            } else {
                SlotState::Loaded
            };
            let active_stems = canonicalize_active_stems(meta.stem_type, &meta.active_stems);
            let key_sync_stem = active_stems
                .iter()
                .copied()
                .find(|st| st.is_pitched())
                .unwrap_or(StemType::Drums);
            let decision = compute_key_sync_mode(
                key_sync_stem,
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
            let sample_bpm = meta
                .bpm
                .filter(|b| b.is_finite() && *b >= 40.0 && *b <= 240.0)
                .or_else(|| {
                    let b = meta.beatgrid.nominal_loop_bpm(meta.start_beat, meta.end_beat);
                    if b.is_finite() && b >= 40.0 && b <= 240.0 {
                        Some(b)
                    } else {
                        None
                    }
                });
            SlotSnapshot {
                slot_order: slot_idx,
                state,
                loop_id: Some(meta.loop_id.clone()),
                track_id: Some(meta.track_id.clone()),
                track_title: Some(meta.track_title.clone()),
                label: Some(meta.label.clone()),
                lyrics_text: meta.lyrics_text.clone(),
                stem_type: Some(meta.stem_type),
                active_stems,
                bar_count: meta.bar_count,
                beat_count,
                pickup_ms: meta.pickup_ms,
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
                waveform_peaks: if include_waveforms {
                    Some(ml.slot_waveforms[slot_idx].clone())
                } else {
                    None
                },
            }
        });

        LaneSnapshot {
            lane,
            label: ml.label.clone(),
            volume: ml.volume,
            filter: ml.filter,
            color_fx: ml.color_fx,
            muted: ml.muted,
            cue: ml.cue,
            active_slot,
            queued_slot,
            progress: f.lane_progress[lane],
            peak_level: f.lane_peak[lane],
            slots,
        }
    });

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
        track_preview_track_id: inner.track_preview_track_id.clone(),
        track_preview_playing,
        track_preview_position_sec,
        track_preview_duration_sec: inner.track_preview_duration_sec,
        audio_running: inner.stream.is_some(),
        active_device: inner.active_device.clone(),
        lanes,
        fx_units: inner.fx_units,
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
        host.output_devices()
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

    let eff_buf_frames = match config.buffer_size {
        cpal::BufferSize::Fixed(b) => b,
        cpal::BufferSize::Default => routing.buffer_size.unwrap_or(512),
    };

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
                    StemType::Melody,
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
                    StemType::Melody,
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
        assert_eq!(kernel.voice(0).warper_pitch_semitones(StemType::Melody), 0);
        assert_eq!(kernel.voice(5).warper_pitch_semitones(StemType::Melody), -4);

        // Switching Master Key to 5A shifts Lane 0 (2A -> 5A = -3st) and relaxes Lane 5 (5A -> 5A = 0st)
        cmd_tx
            .push(AudioCommand::SetMasterKey {
                camelot_bytes: cam_5a,
                camelot_len: len_5a,
                allow_adjacent: true,
            })
            .unwrap();
        kernel.process_output(&mut out, 2);
        assert_eq!(kernel.voice(0).warper_pitch_semitones(StemType::Melody), -3);
        assert_eq!(kernel.voice(5).warper_pitch_semitones(StemType::Melody), 0);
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

        // 1. Multi-stem Cue Preview with Drums + Vocals active, then live toggle to silent Bass only!
        cmd_tx
            .push(AudioCommand::StartCuePreview {
                stem_type: StemType::Drums,
                audio: LoadedSlotAudio {
                    stem_buffers: [
                        Some(drums_buf.clone()),
                        Some(silent_buf.clone()),
                        Some(silent_buf.clone()),
                        Some(vocals_buf.clone()),
                    ],
                    active_stem_mask: StemType::Drums.bit() | StemType::Vocals.bit(),
                    beatgrid: grid,
                    start_beat: 0,
                    end_beat: 4,
                    pickup_ms: 0.0,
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

        // Live-switch Cue Preview to silent Bass only -> should smoothly decay to silence!
        cmd_tx
            .push(AudioCommand::SetCuePreviewStemMask(StemType::Bass.bit()))
            .unwrap();
        for _ in 0..4 {
            kernel.process_output(&mut out, 2);
        }
        let muted_energy: f32 = out.iter().map(|v| v.abs()).sum();
        assert!(
            muted_energy < 1e-2,
            "Cue preview should fade out unchecked stems: energy={muted_energy}"
        );

        // 2. Multi-stem whole-track preview: start with Drums active, then switch to silent Bass
        cmd_tx.push(AudioCommand::StopCuePreview).unwrap();
        cmd_tx
            .push(AudioCommand::LoadTrackPreviewStems {
                stems: [
                    Some(drums_buf),
                    Some(silent_buf.clone()),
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
            .push(AudioCommand::SetTrackPreviewStemMask(StemType::Bass.bit()))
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

        // 2nd ToggleSlot on playing slot 0 -> stops immediately (6ms click-free fade)!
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
        let mut buffers: [Option<Arc<StereoBuffer>>; 4] = [None, None, None, None];
        buffers[StemType::Drums.index()] = Some(Arc::clone(&drums_buf));
        let single_peaks = compute_slot_waveform_peaks(
            &buffers,
            StemType::Drums.bit(),
            &grid,
            0,
            4,
            None,
            None,
            32,
        );
        assert_eq!(single_peaks.len(), 32);
        assert!(single_peaks[..16].iter().all(|&p| p >= 240));
        assert!(single_peaks[16..].iter().all(|&p| p == 0));

        // 2. Multi-stem (drums + vocals): first half full (0.8), second half half-amplitude (~0.4 -> ~128)
        buffers[StemType::Vocals.index()] = Some(Arc::clone(&vocals_buf));
        let multi_peaks = compute_slot_waveform_peaks(
            &buffers,
            StemType::Drums.bit() | StemType::Vocals.bit(),
            &grid,
            0,
            4,
            None,
            None,
            32,
        );
        assert_eq!(multi_peaks.len(), 32);
        assert!(multi_peaks[..16].iter().all(|&p| p >= 240));
        assert!(
            multi_peaks[16..].iter().all(|&p| (115..=140).contains(&p)),
            "Expected multi-stem second half around ~128, got {:?}",
            &multi_peaks[16..]
        );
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
                let stem = StemType::ALL[lane % 4];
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
            StemType::Melody,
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

        // Load Melody sample into Lane 0, set Master Key to 10A (+2 semitones away)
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
            kernel.voice(0).warper_pitch_semitones(StemType::Melody),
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
            kernel.voice(0).warper_pitch_semitones(StemType::Melody),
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
                audio: make_slot(StemType::Bass, 0.25),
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

        // 3. Cross-bank swap: swap Lane 1 Slot 0 (Drums) with Lane 10 Slot 2 (Melody)
        cmd_tx
            .push(AudioCommand::LoadSlot {
                lane: 10,
                slot: 2,
                audio: make_slot(StemType::Melody, 0.35),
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
            StemType::Melody.bit()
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
            [Some(Arc::clone(&buf)), None, None, None],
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
        let slot_c = make_pulse_slot(StemType::Melody, 134.0, 0, 16, 0.0, sr, 0);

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
}
