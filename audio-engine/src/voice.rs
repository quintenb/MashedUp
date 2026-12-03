//! Real-time Stem Column Voice (one of 16 Remix Deck voices or the Headphone Cue Preview voice).
//!
//! Supports both classic single-stem loops and **multi-stem loops** (1..3 active stems playing
//! sample-accurately in sync), with per-stem harmonic rules (Drums unpitched, Instrumental pitched,
//! Vocals pitched + formant-preserved) and zero allocations on the CoreAudio callback thread.

use std::sync::Arc;

use crate::camelot::compute_key_sync_for_slot_stem;
use crate::decoder::StereoBuffer;
use crate::dsp::{ColorFxProcessor, GainSmoother, PeakMeter, StopTailFx};
use crate::midi_sampler::{BuiltInSampler, SamplerConfig};
use crate::midi_synth::{BuiltInPreset, BuiltInSynth, MidiSlotSequencer};
use crate::plugin::{PluginHandle, PluginMidiEvent, PluginTransportInfo};
use crate::rt_pool::{mix_add_in_place, mix_add_scaled};
use crate::superknob::{CompiledSuperknob, SuperknobProcessor};
use crate::types::{
    default_stop_fx_beats, default_stop_fx_decay, BeatGridData, ColorFxKind, MidiClipPattern,
    QuantizeMode, SamplePlayMode, StemType, StopFxKind, WarpMode,
};
use crate::warp::{resolve_octave_tempo_scale, LoopWarper};

/// Heap-backed resources returned by `StemVoice` for off-thread drop (never dropped on CoreAudio).
#[derive(Default)]
pub struct DroppedVoiceResources {
    pub buffers: [Option<Arc<StereoBuffer>>; 3],
    pub beatgrid: Option<Arc<BeatGridData>>,
    pub midi_pattern: Option<Arc<MidiClipPattern>>,
    pub plugin: Option<Arc<PluginHandle>>,
}

impl DroppedVoiceResources {
    pub fn from_audio(buffers: [Option<Arc<StereoBuffer>>; 3], beatgrid: Option<Arc<BeatGridData>>) -> Self {
        Self {
            buffers,
            beatgrid,
            midi_pattern: None,
            plugin: None,
        }
    }

    pub fn from_midi(
        pattern: Option<Arc<MidiClipPattern>>,
        plugin: Option<Arc<PluginHandle>>,
        sampler_buffer: Option<Arc<StereoBuffer>>,
    ) -> Self {
        Self {
            buffers: [sampler_buffer, None, None],
            beatgrid: None,
            midi_pattern: pattern,
            plugin,
        }
    }

    pub fn merge(&mut self, other: Self) {
        for i in 0..3 {
            if self.buffers[i].is_none() {
                self.buffers[i] = other.buffers[i].clone();
            }
        }
        if self.beatgrid.is_none() {
            self.beatgrid = other.beatgrid;
        }
        if self.midi_pattern.is_none() {
            self.midi_pattern = other.midi_pattern;
        }
        if self.plugin.is_none() {
            self.plugin = other.plugin;
        }
    }
}

/// Pre-loaded MIDI Card slot stored on the audio thread (up to 8 slots per lane alongside audio samples).
/// Cloning is zero-allocation (`Arc::clone` + `Copy` fields).
#[derive(Clone)]
pub struct LoadedSlotMidi {
    pub pattern: Arc<MidiClipPattern>,
    pub builtin_preset: BuiltInPreset,
    pub plugin: Option<Arc<PluginHandle>>,
    pub sampler_buffer: Option<Arc<StereoBuffer>>,
    pub sampler_config: SamplerConfig,
    pub is_drum_kit: bool,
    pub camelot_bytes: [u8; 4],
    pub camelot_len: u8,
    pub key_sync: bool,
    pub semitone_override: i32,
    pub play_mode: SamplePlayMode,
    pub quantize_oneshot: bool,
    pub stop_fx: StopFxKind,
    pub stop_fx_beats: f32,
    pub stop_fx_decay: f32,
}

impl LoadedSlotMidi {
    pub fn camelot_str(&self) -> Option<&str> {
        if self.camelot_len == 0 {
            None
        } else {
            std::str::from_utf8(&self.camelot_bytes[..self.camelot_len as usize]).ok()
        }
    }
}

/// Detached slot content returned by `take_slot_for_move` / accepted by `put_slot_from_move`.
pub enum MovedSlot {
    Audio(LoadedSlotAudio),
    Midi(LoadedSlotMidi),
}

/// Pre-loaded slot audio + warp parameters stored on the audio thread (up to 8 slots per column).
/// Cloning is zero-allocation (`Arc::clone` + stack `Copy` fields) so triggering never allocates on CoreAudio!
#[derive(Clone)]
pub struct LoadedSlotAudio {
    /// Per-stem stereo buffers (`[drums, instrumental, vocals]`).
    pub stem_buffers: [Option<Arc<StereoBuffer>>; 3],
    /// Bitmask of active stems (`1 << stem.index()`).
    pub active_stem_mask: u8,
    pub beatgrid: Arc<BeatGridData>,
    pub start_beat: usize,
    pub end_beat: usize,
    pub pickup_ms: f64,
    /// Optional musical intro duration (in sample beats) played once before Beat 1 on start.
    pub intro_beats: f64,
    /// Optional musical outro duration (in sample beats) played once after loop end on stop.
    pub outro_beats: f64,
    pub warp_mode: WarpMode,
    pub camelot_bytes: [u8; 4],
    pub camelot_len: u8,
    pub semitone_override: i32,
    /// Per-sample Auto-Key-Sync enable (when `false`, only `semitone_override` applies).
    pub key_sync: bool,
    /// Loop vs One-Shot playback mode.
    pub play_mode: SamplePlayMode,
    /// For one-shots, whether to wait for global Quantize grid (`false` = immediate).
    pub quantize_oneshot: bool,
    /// Whether time-stretching/beat-warping is enabled (`false` = native speed).
    pub warp_enabled: bool,
    /// Optional explicit free-time start/end timestamps (seconds).
    pub start_sec: Option<f64>,
    pub end_sec: Option<f64>,
    /// Per-sample stop transition effect (Echo Out, Reverb Out, Dub Wash, Fade Out, Tape Stop).
    pub stop_fx: StopFxKind,
    /// Musical beat duration for Stop FX (`0.25..=8.0`).
    pub stop_fx_beats: f32,
    /// Stop FX tail decay / intensity (`0.0..=1.0`).
    pub stop_fx_decay: f32,
    /// Linear LUFS auto-gain multiplier for this slot (`1.0` = unity gain).
    pub auto_gain_linear: f32,
}

impl LoadedSlotAudio {
    /// Convenience constructor for a single-stem slot (used by tests & legacy callers).
    #[allow(clippy::too_many_arguments)]
    pub fn single_stem(
        stem: StemType,
        buffer: Arc<StereoBuffer>,
        beatgrid: Arc<BeatGridData>,
        start_beat: usize,
        end_beat: usize,
        pickup_ms: f64,
        warp_mode: WarpMode,
        camelot_bytes: [u8; 4],
        camelot_len: u8,
        semitone_override: i32,
    ) -> Self {
        let mut stem_buffers: [Option<Arc<StereoBuffer>>; 3] = [None, None, None];
        stem_buffers[stem.index()] = Some(buffer);
        Self {
            stem_buffers,
            active_stem_mask: stem.bit(),
            beatgrid,
            start_beat,
            end_beat,
            pickup_ms,
            intro_beats: 0.0,
            outro_beats: 0.0,
            warp_mode,
            camelot_bytes,
            camelot_len,
            semitone_override,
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
        }
    }

    pub fn camelot_str(&self) -> Option<&str> {
        if self.camelot_len == 0 {
            None
        } else {
            std::str::from_utf8(&self.camelot_bytes[..self.camelot_len as usize]).ok()
        }
    }

    pub fn encode_camelot(s: Option<&str>) -> ([u8; 4], u8) {
        let mut bytes = [0u8; 4];
        if let Some(text) = s {
            let b = text.trim().as_bytes();
            let len = b.len().min(4);
            bytes[..len].copy_from_slice(&b[..len]);
            (bytes, len as u8)
        } else {
            (bytes, 0)
        }
    }
}

/// Pending mid-block slot transition at the exact sample where the active loop finishes.
#[derive(Clone, Copy)]
struct PendingSlotHandoff {
    split_frame: usize,
    slot: usize,
    camelot_bytes: [u8; 4],
    camelot_len: u8,
    allow_adjacent: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveStopMode {
    /// Standard 6 ms click-free hard cut.
    Cut,
    /// 20 ms dry fade feeding into an active EchoOut / ReverbOut / DubWash stop tail.
    TailCrossfade,
    /// Beat-synced smooth volume fade out.
    FadeOut,
    /// Beat-synced vinyl / tape brake.
    TapeStop,
}

/// Real-time audio voice owning one Stem Column (e.g. Deck A -> Drums) or the Cue Preview voice.
pub struct StemVoice {
    sample_rate: u32,
    pub stem_type: StemType,
    pub slots: [Option<LoadedSlotAudio>; 8],
    pub midi_slots: [Option<LoadedSlotMidi>; 8],
    pub active_slot: Option<usize>,
    active_is_midi: bool,
    pub volume: f32,
    pub muted: bool,
    pub cue: bool,
    pub filter_val: f32,
    active_auto_gain: f32,

    /// When `true` (used by Prep Cue Preview), warpers run for all loaded stem buffers in lockstep
    /// so `set_live_stem_mask` can smoothly fade individual stems in/out in 6ms without restarting!
    /// When `false` (all 16 Remix Deck voices), ONLY warpers in `active_stem_mask` run.
    keep_inactive_synced: bool,
    /// Bitmask of stems currently running their warper for the active slot.
    running_stem_mask: u8,
    /// Bitmask of stems currently audible (ramped via `stem_gains`).
    audible_stem_mask: u8,
    stem_gains: [GainSmoother; 3],

    vol_smoother: GainSmoother,
    color_fx: ColorFxProcessor,
    stop_tail: StopTailFx,
    peak: PeakMeter,
    warpers: [LoopWarper; 3],
    midi_seq: MidiSlotSequencer,
    midi_synth: BuiltInSynth,
    midi_sampler: BuiltInSampler,
    midi_events: Vec<PluginMidiEvent>,
    pending_midi_events: Vec<PluginMidiEvent>,
    midi_out_l: Vec<f32>,
    midi_out_r: Vec<f32>,
    midi_zero: Vec<f32>,
    midi_stop_flushed: bool,
    /// Optional inactive MIDI slot currently auditioning single notes from the MIDI Editor.
    audition_slot: Option<usize>,
    audition_events: Vec<PluginMidiEvent>,
    audition_tail_frames: usize,
    scratch: Vec<f32>,
    stem_scratch: Vec<f32>,
    /// Click-free start/stop envelope (`0.0..=1.0`, ~6ms ramp).
    env_gain: f32,
    env_step: f32,
    tail_fade_step: f32,
    stopping: bool,
    stop_fade_mode: ActiveStopMode,
    fade_elapsed_frames: f64,
    fade_total_frames: f64,
    fade_start_gain: f32,
    last_bpm: f64,
    pending_handoff: Option<PendingSlotHandoff>,
    pending_drop: DroppedVoiceResources,
}

impl StemVoice {
    pub fn new(stem_type: StemType, sample_rate: u32) -> Self {
        Self::new_with_sync(stem_type, sample_rate, false)
    }

    pub fn new_cue_preview(stem_type: StemType, sample_rate: u32) -> Self {
        Self::new_with_sync(stem_type, sample_rate, true)
    }

    fn new_with_sync(stem_type: StemType, sample_rate: u32, keep_inactive_synced: bool) -> Self {
        let sr = sample_rate.max(8000) as f32;
        Self {
            sample_rate: sample_rate.max(8000),
            stem_type,
            slots: std::array::from_fn(|_| None),
            midi_slots: std::array::from_fn(|_| None),
            active_slot: None,
            active_is_midi: false,
            volume: 0.9,
            muted: false,
            cue: false,
            filter_val: 0.0,
            active_auto_gain: 1.0,
            keep_inactive_synced,
            running_stem_mask: 0,
            audible_stem_mask: 0,
            stem_gains: std::array::from_fn(|_| GainSmoother::new(1.0, sr, 6.0)),
            vol_smoother: GainSmoother::new(0.9, sr, 6.0),
            color_fx: ColorFxProcessor::new(sr),
            stop_tail: StopTailFx::new(sr),
            peak: PeakMeter::new(sr),
            warpers: std::array::from_fn(|si| LoopWarper::new_for_stem(StemType::ALL[si], sample_rate)),
            midi_seq: MidiSlotSequencer::new(),
            midi_synth: BuiltInSynth::new(sample_rate),
            midi_sampler: BuiltInSampler::new(sample_rate),
            midi_events: Vec::with_capacity(128),
            pending_midi_events: Vec::with_capacity(64),
            midi_out_l: vec![0.0; 4096],
            midi_out_r: vec![0.0; 4096],
            midi_zero: vec![0.0; 4096],
            midi_stop_flushed: false,
            audition_slot: None,
            audition_events: Vec::with_capacity(32),
            audition_tail_frames: 0,
            scratch: vec![0.0; 4096 * 2],
            stem_scratch: vec![0.0; 4096 * 2],
            env_gain: 0.0,
            env_step: 1.0 / (0.006 * sr).max(32.0),
            tail_fade_step: 1.0 / (0.020 * sr).max(32.0),
            stopping: false,
            stop_fade_mode: ActiveStopMode::Cut,
            fade_elapsed_frames: 0.0,
            fade_total_frames: (0.5 * sr) as f64,
            fade_start_gain: 1.0,
            last_bpm: 124.0,
            pending_handoff: None,
            pending_drop: DroppedVoiceResources::default(),
        }
    }

    #[inline]
    pub fn has_slot(&self, slot_idx: usize) -> bool {
        slot_idx < 8 && (self.slots[slot_idx].is_some() || self.midi_slots[slot_idx].is_some())
    }

    #[inline]
    pub fn active_slot_is_midi(&self) -> bool {
        self.active_slot.is_some() && self.active_is_midi
    }

    #[inline]
    pub fn has_midi_work(&self) -> bool {
        if self.active_slot.is_some() && self.active_is_midi {
            return true;
        }
        if let Some(h) = self.pending_handoff {
            if self.active_is_midi || (h.slot < 8 && self.midi_slots[h.slot].is_some()) {
                return true;
            }
        }
        false
    }

    #[inline]
    pub fn has_midi_audition(&self) -> bool {
        self.audition_slot.is_some()
            && (!self.audition_events.is_empty() || self.audition_tail_frames > 0)
    }

    /// Queue a real-time audition MIDI event for `slot_idx` (e.g. clicking piano keys in MIDI Editor).
    pub fn queue_slot_midi_audition(&mut self, slot_idx: usize, event: PluginMidiEvent) {
        if slot_idx >= 8 || self.midi_slots[slot_idx].is_none() {
            return;
        }
        if self.active_slot == Some(slot_idx) && self.active_is_midi && !self.stopping {
            if self.pending_midi_events.len() < self.pending_midi_events.capacity() {
                self.pending_midi_events.push(event);
            }
            return;
        }
        if self.audition_slot != Some(slot_idx) {
            self.audition_events.clear();
            self.audition_slot = Some(slot_idx);
        }
        if self.audition_events.len() < self.audition_events.capacity() {
            self.audition_events.push(event);
        }
        // Keep plugin/synth rendering release tail cleanly for 4 seconds after last note
        self.audition_tail_frames = (self.sample_rate as usize) * 4;
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        let sr_u32 = sample_rate.max(8000);
        self.sample_rate = sr_u32;
        let sr = sr_u32 as f32;
        self.vol_smoother = GainSmoother::new(self.effective_target_gain(), sr, 6.0);
        self.color_fx.set_sample_rate(sr);
        self.stop_tail.set_sample_rate(sr);
        self.peak = PeakMeter::new(sr);
        self.midi_synth.set_sample_rate(sr_u32);
        self.midi_sampler.set_sample_rate(sr_u32);
        for (si, w) in self.warpers.iter_mut().enumerate() {
            w.set_output_sample_rate(sr_u32);
            let target = if (self.audible_stem_mask & (1 << si)) != 0 {
                1.0
            } else {
                0.0
            };
            self.stem_gains[si] = GainSmoother::new(target, sr, 6.0);
        }
        self.env_step = 1.0 / (0.006 * sr).max(32.0);
        self.tail_fade_step = 1.0 / (0.020 * sr).max(32.0);
        if self.active_slot.is_some() && !self.stopping {
            self.env_gain = 0.0;
            if let Some(slot_idx) = self.active_slot {
                if let Some((fx, beats, decay)) = self.slot_stop_fx_tuple(slot_idx) {
                    self.stop_tail.arm(slot_idx, fx, beats, decay, self.last_bpm);
                }
            }
        }
    }

    fn slot_stop_fx_tuple(&self, slot_idx: usize) -> Option<(StopFxKind, f32, f32)> {
        if slot_idx >= 8 {
            return None;
        }
        if let Some(s) = self.slots[slot_idx].as_ref() {
            return Some((s.stop_fx, s.stop_fx_beats, s.stop_fx_decay));
        }
        if let Some(m) = self.midi_slots[slot_idx].as_ref() {
            return Some((m.stop_fx, m.stop_fx_beats, m.stop_fx_decay));
        }
        None
    }

    fn compute_midi_transpose(
        midi: &LoadedSlotMidi,
        master_camelot: &str,
        auto_key_sync: bool,
        allow_adjacent_bypass: bool,
    ) -> i32 {
        if midi.is_drum_kit {
            return 0;
        }
        compute_key_sync_for_slot_stem(
            StemType::Instrumental,
            false,
            midi.camelot_str(),
            master_camelot,
            auto_key_sync && midi.key_sync,
            midi.semitone_override,
            allow_adjacent_bypass,
        )
        .total_semitones
    }

    /// Load a decoded loop into `slot_idx` (`0..8`), returning any replaced buffers/grid/MIDI for off-thread drop.
    pub fn load_slot(&mut self, slot_idx: usize, audio: LoadedSlotAudio) -> DroppedVoiceResources {
        if slot_idx >= 8 {
            return DroppedVoiceResources::from_audio(audio.stem_buffers, Some(audio.beatgrid));
        }
        let (stop_fx, stop_fx_beats, stop_fx_decay) =
            (audio.stop_fx, audio.stop_fx_beats, audio.stop_fx_decay);
        let mut dropped = match self.slots[slot_idx].replace(audio) {
            Some(old) => DroppedVoiceResources::from_audio(old.stem_buffers, Some(old.beatgrid)),
            None => DroppedVoiceResources::default(),
        };
        if let Some(old_midi) = self.midi_slots[slot_idx].take() {
            if self.active_slot == Some(slot_idx) && self.active_is_midi {
                self.hard_stop();
            }
            if self.audition_slot == Some(slot_idx) {
                self.audition_slot = None;
                self.audition_events.clear();
                self.audition_tail_frames = 0;
            }
            dropped.merge(DroppedVoiceResources::from_midi(
                Some(old_midi.pattern),
                old_midi.plugin,
                old_midi.sampler_buffer,
            ));
        }
        if self.active_slot == Some(slot_idx) && !self.stopping {
            self.stop_tail
                .update_armed(slot_idx, stop_fx, stop_fx_beats, stop_fx_decay, self.last_bpm);
        }
        dropped
    }

    /// Load a loopable MIDI Card into `slot_idx` (`0..8`), replacing any existing Audio or MIDI slot.
    pub fn load_midi_slot(
        &mut self,
        slot_idx: usize,
        midi: LoadedSlotMidi,
    ) -> DroppedVoiceResources {
        if slot_idx >= 8 {
            return DroppedVoiceResources::from_midi(
                Some(midi.pattern),
                midi.plugin,
                midi.sampler_buffer,
            );
        }
        let (stop_fx, stop_fx_beats, stop_fx_decay) =
            (midi.stop_fx, midi.stop_fx_beats, midi.stop_fx_decay);
        let mut dropped = match self.midi_slots[slot_idx].replace(midi) {
            Some(old) => {
                DroppedVoiceResources::from_midi(Some(old.pattern), old.plugin, old.sampler_buffer)
            }
            None => DroppedVoiceResources::default(),
        };
        if let Some(old_audio) = self.slots[slot_idx].take() {
            if self.active_slot == Some(slot_idx) && !self.active_is_midi {
                self.hard_stop();
            }
            dropped.merge(DroppedVoiceResources::from_audio(
                old_audio.stem_buffers,
                Some(old_audio.beatgrid),
            ));
        }
        if self.active_slot == Some(slot_idx) && !self.stopping {
            self.stop_tail
                .update_armed(slot_idx, stop_fx, stop_fx_beats, stop_fx_decay, self.last_bpm);
        }
        dropped
    }

    /// Atomically update a loaded MIDI Card's pattern, instrument, or metadata while preserving
    /// its current beat phase if actively playing!
    pub fn refresh_midi_slot(
        &mut self,
        slot_idx: usize,
        midi: LoadedSlotMidi,
        master_camelot: &str,
        auto_key_sync: bool,
        allow_adjacent_bypass: bool,
    ) -> DroppedVoiceResources {
        if slot_idx >= 8 {
            return DroppedVoiceResources::from_midi(
                Some(midi.pattern),
                midi.plugin,
                midi.sampler_buffer,
            );
        }
        let mut dropped = match self.midi_slots[slot_idx].replace(midi) {
            Some(old) => {
                DroppedVoiceResources::from_midi(Some(old.pattern), old.plugin, old.sampler_buffer)
            }
            None => DroppedVoiceResources::default(),
        };
        if self.active_slot == Some(slot_idx) && self.active_is_midi && !self.stopping {
            if let Some(slot) = self.midi_slots[slot_idx].clone() {
                self.stop_tail.update_armed(
                    slot_idx,
                    slot.stop_fx,
                    slot.stop_fx_beats,
                    slot.stop_fx_decay,
                    self.last_bpm,
                );
                let transpose = Self::compute_midi_transpose(
                    &slot,
                    master_camelot,
                    auto_key_sync,
                    allow_adjacent_bypass,
                );
                let one_shot = matches!(slot.play_mode, SamplePlayMode::OneShot);
                let old_pat = self.midi_seq.swap_pattern_preserving_phase(
                    Arc::clone(&slot.pattern),
                    one_shot,
                    transpose,
                    &mut self.pending_midi_events,
                );
                if old_pat.is_some() && dropped.midi_pattern.is_none() {
                    dropped.midi_pattern = old_pat;
                }
            }
        }
        dropped
    }

    /// Atomically replace a loaded slot's audio/metadata and, if `slot_idx` is currently playing,
    /// cleanly transition ALL running stems onto the updated buffers & beatgrid at the preserved
    /// loop beat phase (preventing hybrid old+new audio across stems).
    ///
    /// Returns both the replaced slot resources and any replaced warper buffer/grid handles for
    /// off-thread drop so the audio callback never deallocates.
    #[allow(clippy::too_many_arguments)]
    pub fn refresh_slot(
        &mut self,
        slot_idx: usize,
        audio: LoadedSlotAudio,
        master_camelot: &str,
        auto_key_sync: bool,
        allow_adjacent_bypass: bool,
        master_bpm: f64,
    ) -> (DroppedVoiceResources, DroppedVoiceResources) {
        let mut warper_dropped_bufs: [Option<Arc<StereoBuffer>>; 3] = [None, None, None];
        let mut warper_dropped_grid: Option<Arc<BeatGridData>> = None;

        if slot_idx >= 8 {
            return (
                DroppedVoiceResources::from_audio(audio.stem_buffers, Some(audio.beatgrid)),
                DroppedVoiceResources::from_audio(warper_dropped_bufs, warper_dropped_grid),
            );
        }

        let old_slot_res = match self.slots[slot_idx].replace(audio) {
            Some(old) => DroppedVoiceResources::from_audio(old.stem_buffers, Some(old.beatgrid)),
            None => DroppedVoiceResources::default(),
        };

        if self.active_slot != Some(slot_idx) || self.stopping || self.active_is_midi {
            return (
                old_slot_res,
                DroppedVoiceResources::from_audio(warper_dropped_bufs, warper_dropped_grid),
            );
        }

        let Some(slot) = self.slots[slot_idx].clone() else {
            return (
                old_slot_res,
                DroppedVoiceResources::from_audio(warper_dropped_bufs, warper_dropped_grid),
            );
        };

        self.stop_tail.update_armed(
            slot_idx,
            slot.stop_fx,
            slot.stop_fx_beats,
            slot.stop_fx_decay,
            self.last_bpm,
        );
        self.active_auto_gain = if slot.auto_gain_linear.is_finite() && slot.auto_gain_linear > 0.0
        {
            slot.auto_gain_linear.clamp(0.25, 4.0)
        } else {
            1.0
        };
        self.vol_smoother.set_target(self.effective_target_gain());

        // Capture current beat phase from an active running warper before swapping buffers/beatgrid
        let prev_beat_pos = StemType::ALL
            .into_iter()
            .map(|s| s.index())
            .find(|&si| {
                (self.audible_stem_mask & (1 << si)) != 0
                    && (self.running_stem_mask & (1 << si)) != 0
            })
            .or_else(|| {
                StemType::ALL
                    .into_iter()
                    .map(|s| s.index())
                    .find(|&si| (self.running_stem_mask & (1 << si)) != 0)
            })
            .map(|si| self.warpers[si].loop_beat_pos());

        let is_drums_only_slot = (slot.active_stem_mask & !StemType::Drums.bit()) == 0;
        let one_shot = matches!(slot.play_mode, SamplePlayMode::OneShot);
        let mut running_mask = 0u8;
        let mut audible_mask = 0u8;

        for stem in StemType::ALL {
            let si = stem.index();
            let bit = stem.bit();
            let is_active = (slot.active_stem_mask & bit) != 0;
            let should_run =
                slot.stem_buffers[si].is_some() && (is_active || self.keep_inactive_synced);

            if should_run {
                if let Some(buf) = slot.stem_buffers[si].clone() {
                    let decision = compute_key_sync_for_slot_stem(
                        stem,
                        is_drums_only_slot,
                        slot.camelot_str(),
                        master_camelot,
                        auto_key_sync && slot.key_sync,
                        slot.semitone_override,
                        allow_adjacent_bypass,
                    );
                    let (old_b, old_g) = self.warpers[si].trigger_sample_with_wings(
                        buf,
                        Arc::clone(&slot.beatgrid),
                        slot.start_beat,
                        slot.end_beat,
                        slot.warp_mode,
                        slot.pickup_ms,
                        slot.intro_beats,
                        slot.outro_beats,
                        decision.total_semitones,
                        decision.preserve_formants,
                        one_shot,
                        slot.warp_enabled,
                        slot.start_sec,
                        slot.end_sec,
                    );
                    warper_dropped_bufs[si] = old_b;
                    if warper_dropped_grid.is_none() {
                        warper_dropped_grid = old_g;
                    }
                    if let Some(beat_pos) = prev_beat_pos {
                        if beat_pos >= 0.0 && slot.warp_enabled {
                            self.warpers[si].set_initial_loop_beat(beat_pos, master_bpm);
                        }
                    }
                    running_mask |= bit;
                    if is_active {
                        audible_mask |= bit;
                    }
                    let target = if is_active { 1.0 } else { 0.0 };
                    self.stem_gains[si].set_immediate(target);
                }
            } else {
                self.warpers[si].stop();
                self.stem_gains[si].set_immediate(0.0);
            }
        }

        if running_mask == 0 {
            self.hard_stop();
            return (
                old_slot_res,
                DroppedVoiceResources::from_audio(warper_dropped_bufs, warper_dropped_grid),
            );
        }

        // Safety fallback: if audible_mask is 0 (e.g. a stem file was missing), enable the first running stem
        if audible_mask == 0 {
            for stem in StemType::ALL {
                if (running_mask & stem.bit()) != 0 {
                    audible_mask = stem.bit();
                    self.stem_gains[stem.index()].set_immediate(1.0);
                    break;
                }
            }
        }

        self.running_stem_mask = running_mask;
        self.audible_stem_mask = audible_mask;
        // 6ms click-free fade-in across the live buffer swap
        self.env_gain = 0.0;

        (
            old_slot_res,
            DroppedVoiceResources::from_audio(warper_dropped_bufs, warper_dropped_grid),
        )
    }

    pub fn clear_slot(&mut self, slot_idx: usize) -> DroppedVoiceResources {
        if slot_idx >= 8 {
            return DroppedVoiceResources::default();
        }
        if self
            .pending_handoff
            .map(|h| h.slot == slot_idx)
            .unwrap_or(false)
        {
            self.pending_handoff = None;
        }
        if self.active_slot == Some(slot_idx) {
            self.hard_stop();
        }
        if self.audition_slot == Some(slot_idx) {
            self.audition_slot = None;
            self.audition_events.clear();
            self.audition_tail_frames = 0;
        }
        let mut dropped = match self.slots[slot_idx].take() {
            Some(old) => DroppedVoiceResources::from_audio(old.stem_buffers, Some(old.beatgrid)),
            None => DroppedVoiceResources::default(),
        };
        if let Some(old_midi) = self.midi_slots[slot_idx].take() {
            let old_pat = if self.active_slot == Some(slot_idx) && self.active_is_midi {
                self.midi_seq.stop(&mut self.pending_midi_events)
            } else {
                None
            };
            dropped.merge(DroppedVoiceResources::from_midi(
                Some(old_midi.pattern),
                old_midi.plugin,
                old_midi.sampler_buffer,
            ));
            if dropped.midi_pattern.is_none() {
                dropped.midi_pattern = old_pat;
            }
        }
        dropped
    }

    /// Swap two slots within this same column without interrupting playback or pending handoffs.
    pub fn swap_slots_within(&mut self, slot_a: usize, slot_b: usize) {
        if slot_a >= 8 || slot_b >= 8 || slot_a == slot_b {
            return;
        }
        self.slots.swap(slot_a, slot_b);
        self.midi_slots.swap(slot_a, slot_b);
        if self.active_slot == Some(slot_a) {
            self.active_slot = Some(slot_b);
        } else if self.active_slot == Some(slot_b) {
            self.active_slot = Some(slot_a);
        }
        if self.audition_slot == Some(slot_a) {
            self.audition_slot = Some(slot_b);
        } else if self.audition_slot == Some(slot_b) {
            self.audition_slot = Some(slot_a);
        }
        if let Some(h) = &mut self.pending_handoff {
            if h.slot == slot_a {
                h.slot = slot_b;
            } else if h.slot == slot_b {
                h.slot = slot_a;
            }
        }
    }

    /// Detach a slot for moving/swapping into another lane or deck, fading out playback if it was active.
    pub fn take_slot_for_move(&mut self, slot_idx: usize) -> Option<MovedSlot> {
        if slot_idx >= 8 {
            return None;
        }
        if self
            .pending_handoff
            .map(|h| h.slot == slot_idx)
            .unwrap_or(false)
        {
            self.pending_handoff = None;
        }
        if self.active_slot == Some(slot_idx) {
            self.hard_stop();
        }
        if self.audition_slot == Some(slot_idx) {
            self.audition_slot = None;
            self.audition_events.clear();
            self.audition_tail_frames = 0;
        }
        if let Some(audio) = self.slots[slot_idx].take() {
            return Some(MovedSlot::Audio(audio));
        }
        if let Some(midi) = self.midi_slots[slot_idx].take() {
            return Some(MovedSlot::Midi(midi));
        }
        None
    }

    /// Install an optional slot coming from another lane or deck, returning any replaced resources for off-thread drop.
    pub fn put_slot_from_move(
        &mut self,
        slot_idx: usize,
        moved: Option<MovedSlot>,
    ) -> DroppedVoiceResources {
        if slot_idx >= 8 {
            return match moved {
                Some(MovedSlot::Audio(a)) => {
                    DroppedVoiceResources::from_audio(a.stem_buffers, Some(a.beatgrid))
                }
                Some(MovedSlot::Midi(m)) => {
                    DroppedVoiceResources::from_midi(Some(m.pattern), m.plugin, m.sampler_buffer)
                }
                None => DroppedVoiceResources::default(),
            };
        }
        match moved {
            Some(MovedSlot::Audio(audio)) => self.load_slot(slot_idx, audio),
            Some(MovedSlot::Midi(midi)) => self.load_midi_slot(slot_idx, midi),
            None => self.clear_slot(slot_idx),
        }
    }

    /// Trigger `slot_idx` immediately on this voice, applying per-stem Auto-Key-Sync + vocal formant preservation.
    pub fn trigger_slot(
        &mut self,
        slot_idx: usize,
        master_camelot: &str,
        auto_key_sync: bool,
        allow_adjacent_bypass: bool,
    ) -> DroppedVoiceResources {
        self.trigger_slot_with_mode(
            slot_idx,
            master_camelot,
            auto_key_sync,
            allow_adjacent_bypass,
            false,
        )
    }

    /// Trigger `slot_idx` immediately, optionally bypassing time-stretch & pitch-shift (`native_playback`)
    /// so Prep Editor auditioning plays at original speed & pitch.
    pub fn trigger_slot_with_mode(
        &mut self,
        slot_idx: usize,
        master_camelot: &str,
        auto_key_sync: bool,
        allow_adjacent_bypass: bool,
        native_playback: bool,
    ) -> DroppedVoiceResources {
        let mut dropped = DroppedVoiceResources::default();

        if slot_idx >= 8 {
            return dropped;
        }

        // Branch A: MIDI Card slot!
        if let Some(midi_slot) = self.midi_slots[slot_idx].clone() {
            // If outgoing slot had tail Stop FX, fire its tail seamlessly underneath!
            if let Some(prev_idx) = self.active_slot {
                if !self.stopping {
                    if let Some((prev_fx, _, _)) = self.slot_stop_fx_tuple(prev_idx) {
                        if prev_fx.is_tail_fx() {
                            self.stop_tail.trigger_tail(self.last_bpm, false);
                        }
                    }
                }
            }
            self.stop_tail.cancel_tape_stop();
            self.stop_tail.finish_fade_feed();

            if self.active_slot.is_none() && !self.color_fx.has_tail() {
                self.color_fx.reset();
            }
            // Stop any running audio warpers cleanly
            for w in &mut self.warpers {
                w.stop();
            }
            self.running_stem_mask = 0;
            self.audible_stem_mask = 0;

            self.pending_handoff = None;
            self.active_slot = Some(slot_idx);
            self.active_is_midi = true;
            self.stopping = false;
            self.midi_stop_flushed = false;
            self.stop_fade_mode = ActiveStopMode::Cut;
            self.env_gain = 0.0;
            if self.audition_slot == Some(slot_idx) {
                self.audition_slot = None;
                self.audition_events.clear();
                self.audition_tail_frames = 0;
            }
            self.stop_tail.arm(
                slot_idx,
                midi_slot.stop_fx,
                midi_slot.stop_fx_beats,
                midi_slot.stop_fx_decay,
                self.last_bpm,
            );
            self.active_auto_gain = 1.0;
            self.vol_smoother.set_immediate(self.effective_target_gain());

            let transpose = if native_playback {
                midi_slot.semitone_override
            } else {
                Self::compute_midi_transpose(
                    &midi_slot,
                    master_camelot,
                    auto_key_sync,
                    allow_adjacent_bypass,
                )
            };
            let one_shot = matches!(midi_slot.play_mode, SamplePlayMode::OneShot);
            dropped.midi_pattern = self.midi_seq.start(
                Arc::clone(&midi_slot.pattern),
                one_shot,
                transpose,
                &mut self.pending_midi_events,
            );
            return dropped;
        }

        // Branch B: Audio Sample slot!
        let Some(slot) = self.slots[slot_idx].clone() else {
            return dropped;
        };

        // If an outgoing slot was actively playing with a tail Stop FX (EchoOut / ReverbOut / DubWash),
        // launch its tail seamlessly on the outgoing bank so it rings out underneath the newly triggered slot!
        if let Some(prev_idx) = self.active_slot {
            if !self.stopping {
                if let Some((prev_fx, _, _)) = self.slot_stop_fx_tuple(prev_idx) {
                    if prev_fx.is_tail_fx() {
                        self.stop_tail.trigger_tail(self.last_bpm, false);
                    }
                }
            }
        }
        // If outgoing slot was MIDI, stop its sequencer cleanly
        if self.active_is_midi {
            dropped.midi_pattern = self.midi_seq.stop(&mut self.pending_midi_events);
            self.midi_synth.all_notes_off();
            self.midi_sampler.all_notes_off();
            self.active_is_midi = false;
        }

        self.stop_tail.cancel_tape_stop();
        self.stop_tail.finish_fade_feed();

        if self.active_slot.is_none() && !self.color_fx.has_tail() {
            self.color_fx.reset();
        }
        self.pending_handoff = None;
        self.active_slot = Some(slot_idx);
        self.active_is_midi = false;
        self.stopping = false;
        self.stop_fade_mode = ActiveStopMode::Cut;
        self.env_gain = 0.0;
        self.stop_tail.arm(
            slot_idx,
            slot.stop_fx,
            slot.stop_fx_beats,
            slot.stop_fx_decay,
            self.last_bpm,
        );
        self.active_auto_gain = if slot.auto_gain_linear.is_finite() && slot.auto_gain_linear > 0.0 {
            slot.auto_gain_linear.clamp(0.25, 4.0)
        } else {
            1.0
        };
        self.vol_smoother.set_immediate(self.effective_target_gain());

        let mut running_mask = 0u8;
        let mut audible_mask = 0u8;

        for stem in StemType::ALL {
            let si = stem.index();
            let bit = stem.bit();
            let is_active = (slot.active_stem_mask & bit) != 0;
            let should_run = slot.stem_buffers[si].is_some()
                && (is_active || self.keep_inactive_synced);

            if should_run {
                if let Some(buf) = slot.stem_buffers[si].clone() {
                    let one_shot = matches!(slot.play_mode, SamplePlayMode::OneShot);
                    let (old_b, old_g) = if native_playback {
                        self.warpers[si].trigger_loop_native_with_wings(
                            buf,
                            Arc::clone(&slot.beatgrid),
                            slot.start_beat,
                            slot.end_beat,
                            slot.pickup_ms,
                            slot.intro_beats,
                            slot.outro_beats,
                            one_shot,
                            slot.start_sec,
                            slot.end_sec,
                        )
                    } else {
                        let is_drums_only_slot =
                            (slot.active_stem_mask & !StemType::Drums.bit()) == 0;
                        let decision = compute_key_sync_for_slot_stem(
                            stem,
                            is_drums_only_slot,
                            slot.camelot_str(),
                            master_camelot,
                            auto_key_sync && slot.key_sync,
                            slot.semitone_override,
                            allow_adjacent_bypass,
                        );
                        self.warpers[si].trigger_sample_with_wings(
                            buf,
                            Arc::clone(&slot.beatgrid),
                            slot.start_beat,
                            slot.end_beat,
                            slot.warp_mode,
                            slot.pickup_ms,
                            slot.intro_beats,
                            slot.outro_beats,
                            decision.total_semitones,
                            decision.preserve_formants,
                            one_shot,
                            slot.warp_enabled,
                            slot.start_sec,
                            slot.end_sec,
                        )
                    };
                    dropped.buffers[si] = old_b;
                    if dropped.beatgrid.is_none() {
                        dropped.beatgrid = old_g;
                    }
                    running_mask |= bit;
                    if is_active {
                        audible_mask |= bit;
                    }
                    let target = if is_active { 1.0 } else { 0.0 };
                    self.stem_gains[si].set_immediate(target);
                }
            } else {
                self.warpers[si].stop();
                self.stem_gains[si].set_immediate(0.0);
            }
        }

        // Safety fallback: if audible_mask is 0 (e.g. a stem file was missing), enable the first running stem
        if audible_mask == 0 && running_mask != 0 {
            for stem in StemType::ALL {
                if (running_mask & stem.bit()) != 0 {
                    audible_mask = stem.bit();
                    self.stem_gains[stem.index()].set_immediate(1.0);
                    break;
                }
            }
        }

        self.running_stem_mask = running_mask;
        self.audible_stem_mask = audible_mask;

        dropped
    }

    /// Smoothly update which stems are audible on the currently playing slot (click-free 6ms ramp).
    /// Returns `true` if all requested stems were already running and synced; `false` if a re-trigger is needed.
    pub fn set_live_stem_mask(&mut self, mask: u8) -> bool {
        if self.active_slot.is_none() {
            return false;
        }
        let valid_mask = mask & 0b111;
        if valid_mask == 0 {
            return false;
        }
        // Only succeeds seamlessly if every requested stem is already running in lockstep!
        if (valid_mask & !self.running_stem_mask) != 0 {
            return false;
        }
        self.audible_stem_mask = valid_mask;
        for stem in StemType::ALL {
            let si = stem.index();
            let target = if (valid_mask & stem.bit()) != 0 {
                1.0
            } else {
                0.0
            };
            self.stem_gains[si].set_target(target);
        }
        if let Some(active_idx) = self.active_slot {
            if let Some(slot) = self.slots[active_idx].as_mut() {
                slot.active_stem_mask = valid_mask;
            }
        }
        true
    }

    pub fn stop(&mut self) {
        self.stop_at_bpm(self.last_bpm);
    }

    /// Arm seamless play-to-end exit on the active sample: looping samples finish their current
    /// loop iteration (plus any configured outro) and then stop cleanly; one-shots already play to end.
    pub fn arm_finish_at_end(&mut self) -> bool {
        self.pending_handoff = None;
        let Some(slot_idx) = self.active_slot else {
            return false;
        };
        if self.stopping {
            return false;
        }
        if self.slot_is_oneshot(slot_idx) {
            return true;
        }
        if self.active_is_midi {
            self.midi_seq.arm_finish_at_end();
            return true;
        }
        let mut armed_any = false;
        for (si, w) in self.warpers.iter_mut().enumerate() {
            if (self.running_stem_mask & (1 << si)) != 0 && w.arm_finish_at_end() {
                armed_any = true;
            }
        }
        armed_any
    }

    /// Cancel an armed play-to-end exit if all running stems are still inside the loop body,
    /// seamlessly resuming looping in lockstep.
    pub fn cancel_finish_at_end(&mut self) -> bool {
        if self.active_slot.is_none() || self.stopping || !self.is_exiting_outro() {
            return false;
        }
        if self.active_is_midi {
            self.midi_seq.cancel_finish_at_end();
            return true;
        }
        let can_cancel_all = StemType::ALL.into_iter().all(|st| {
            let si = st.index();
            if (self.running_stem_mask & st.bit()) == 0 {
                true
            } else {
                self.warpers[si].can_cancel_finish_at_end()
            }
        });
        if !can_cancel_all {
            return false;
        }
        let mut cancelled_any = false;
        for (si, w) in self.warpers.iter_mut().enumerate() {
            if (self.running_stem_mask & (1 << si)) != 0 && w.cancel_finish_at_end() {
                cancelled_any = true;
            }
        }
        cancelled_any
    }

    /// Musical stop: if the active looping sample has an outro and isn't already exiting, arm
    /// seamless exit into the outro after the current loop completes. Calling again while exiting
    /// (or when there is no outro / still in intro) stops immediately via `stop_at_bpm`.
    pub fn request_stop_at_bpm(&mut self, bpm: f64) {
        self.pending_handoff = None;
        if let Some(slot_idx) = self.active_slot {
            if !self.stopping
                && !self.is_exiting_outro()
                && !self.slot_is_oneshot(slot_idx)
                && !self.active_is_midi
                && self.slots[slot_idx]
                    .as_ref()
                    .map(|s| s.outro_beats > 1e-4)
                    .unwrap_or(false)
            {
                let mut armed_any = false;
                for (si, w) in self.warpers.iter_mut().enumerate() {
                    if (self.running_stem_mask & (1 << si)) != 0 && w.arm_outro_exit() {
                        armed_any = true;
                    }
                }
                if armed_any {
                    return;
                }
            }
        }
        self.stop_at_bpm(bpm);
    }

    #[inline]
    pub fn is_exiting_outro(&self) -> bool {
        if self.active_slot.is_none() || self.stopping {
            return false;
        }
        if self.active_is_midi {
            return self.midi_seq.is_exiting();
        }
        self.primary_running_warper()
            .map(|w| w.is_exiting_outro())
            .unwrap_or(false)
    }

    /// Returns the slot currently finishing its loop / playing its musical outro before stopping.
    #[inline]
    pub fn exiting_slot(&self) -> Option<usize> {
        if self.is_exiting_outro() {
            self.active_slot
        } else {
            None
        }
    }

    /// Stop this voice using the active slot's configured `StopFxKind` (synced to `bpm`).
    /// Calling `stop_at_bpm` a second time while already stopping or tailing acts as an immediate
    /// panic kill (6 ms click-free mute of both dry voice and ringing tails).
    pub fn stop_at_bpm(&mut self, bpm: f64) {
        self.pending_handoff = None;
        let safe_bpm = bpm.clamp(40.0, 240.0);
        self.last_bpm = safe_bpm;

        let Some(slot_idx) = self.active_slot else {
            // Already stopped -> second stop kills any ringing tail immediately
            if self.stop_tail.has_tail() {
                self.stop_tail.kill_tails();
            }
            return;
        };

        if self.stopping {
            // Already stopping (e.g., mid FadeOut / TapeStop / TailCrossfade) -> force hard cut + tail kill
            self.stop_fade_mode = ActiveStopMode::Cut;
            self.stop_tail.kill_tails();
            return;
        }

        let (kind, beats, decay) = self
            .slot_stop_fx_tuple(slot_idx)
            .unwrap_or((StopFxKind::None, default_stop_fx_beats(), default_stop_fx_decay()));

        self.stopping = true;
        self.midi_stop_flushed = false;
        match kind {
            StopFxKind::None => {
                self.stop_fade_mode = ActiveStopMode::Cut;
            }
            StopFxKind::EchoOut | StopFxKind::ReverbOut | StopFxKind::DubWash => {
                if self.stop_tail.trigger_tail(safe_bpm, true) {
                    self.stop_fade_mode = ActiveStopMode::TailCrossfade;
                } else {
                    self.stop_fade_mode = ActiveStopMode::Cut;
                }
            }
            StopFxKind::FadeOut => {
                self.stop_fade_mode = ActiveStopMode::FadeOut;
                let dur = ((60.0 / safe_bpm)
                    * beats.clamp(0.25, 8.0) as f64
                    * self.sample_rate as f64)
                    .max((0.020 * self.sample_rate as f32) as f64);
                self.fade_total_frames = dur;
                self.fade_elapsed_frames = 0.0;
                self.fade_start_gain = self.env_gain.clamp(0.0, 1.0);
            }
            StopFxKind::TapeStop => {
                self.stop_fade_mode = ActiveStopMode::TapeStop;
                self.stop_tail.start_tape_stop(beats, decay, safe_bpm);
            }
        }
    }

    /// Immediate 6 ms hard cut + panic kill of any ringing Stop FX tail (used when clearing/moving slots).
    pub fn hard_stop(&mut self) {
        self.pending_handoff = None;
        self.stop_fade_mode = ActiveStopMode::Cut;
        self.stop_tail.kill_tails();
        if self.active_slot.is_some() {
            self.stopping = true;
        }
    }

    /// Kill only ringing stop tails (6 ms click-free fade) without affecting an actively playing slot.
    pub fn kill_stop_tails(&mut self) {
        self.stop_tail.kill_tails();
    }

    #[inline]
    pub fn is_stopping(&self) -> bool {
        self.stopping
    }

    #[inline]
    pub fn has_stop_tail(&self) -> bool {
        self.stop_tail.has_tail()
            || (self.stopping
                && self.active_slot.is_some()
                && !matches!(self.stop_fade_mode, ActiveStopMode::Cut))
    }

    /// Returns the slot currently ringing out a Stop FX tail (FadeOut, TapeStop, EchoOut, ReverbOut, DubWash).
    #[inline]
    pub fn tailing_slot(&self) -> Option<usize> {
        if self.stopping
            && self.active_slot.is_some()
            && !matches!(self.stop_fade_mode, ActiveStopMode::Cut)
        {
            return self.active_slot;
        }
        self.stop_tail.tailing_slot()
    }

    pub fn set_slot_stop_fx(
        &mut self,
        slot_idx: usize,
        kind: StopFxKind,
        beats: f32,
        decay: f32,
    ) {
        let clamped_beats = if beats.is_finite() {
            beats.clamp(0.25, 8.0)
        } else {
            default_stop_fx_beats()
        };
        let clamped_decay = if decay.is_finite() {
            decay.clamp(0.0, 1.0)
        } else {
            default_stop_fx_decay()
        };
        if let Some(slot) = self.slots.get_mut(slot_idx).and_then(|s| s.as_mut()) {
            slot.stop_fx = kind;
            slot.stop_fx_beats = clamped_beats;
            slot.stop_fx_decay = clamped_decay;
            if self.active_slot == Some(slot_idx) && !self.stopping {
                self.stop_tail
                    .update_armed(slot_idx, kind, clamped_beats, clamped_decay, self.last_bpm);
            }
        } else if let Some(midi) = self.midi_slots.get_mut(slot_idx).and_then(|s| s.as_mut()) {
            midi.stop_fx = kind;
            midi.stop_fx_beats = clamped_beats;
            midi.stop_fx_decay = clamped_decay;
            if self.active_slot == Some(slot_idx) && !self.stopping {
                self.stop_tail
                    .update_armed(slot_idx, kind, clamped_beats, clamped_decay, self.last_bpm);
            }
        }
    }

    pub fn set_volume(&mut self, vol: f32) {
        self.volume = vol.clamp(0.0, 1.0);
        self.vol_smoother.set_target(self.effective_target_gain());
    }

    pub fn set_volume_immediate(&mut self, vol: f32) {
        self.volume = vol.clamp(0.0, 1.0);
        self.vol_smoother.set_immediate(self.effective_target_gain());
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        self.vol_smoother.set_target(self.effective_target_gain());
    }

    pub fn set_filter(&mut self, val: f32) {
        self.filter_val = val.clamp(-1.0, 1.0);
        self.color_fx.set_param(self.filter_val);
    }

    pub fn set_color_fx(&mut self, kind: ColorFxKind) -> Option<Box<SuperknobProcessor>> {
        self.color_fx.set_kind(kind)
    }

    pub fn set_superknob(
        &mut self,
        processor: Box<SuperknobProcessor>,
    ) -> Option<Box<SuperknobProcessor>> {
        self.color_fx.set_superknob(processor)
    }

    pub fn update_superknob_config(
        &mut self,
        preset_id_hash: u64,
        compiled: &Arc<CompiledSuperknob>,
    ) -> Option<Arc<CompiledSuperknob>> {
        self.color_fx.update_superknob_config(preset_id_hash, compiled)
    }

    pub fn color_fx(&self) -> ColorFxKind {
        self.color_fx.kind()
    }

    pub fn warper_pitch_semitones(&self, stem: StemType) -> i32 {
        self.warpers[stem.index()].pitch_semitones()
    }

    #[inline]
    pub fn has_fx_tail(&self) -> bool {
        self.color_fx.has_tail() || self.stop_tail.has_tail()
    }

    pub fn set_slot_warp_mode(&mut self, slot_idx: usize, mode: WarpMode) {
        if let Some(slot) = self.slots.get_mut(slot_idx).and_then(|s| s.as_mut()) {
            slot.warp_mode = mode;
            if self.active_slot == Some(slot_idx) {
                for (si, w) in self.warpers.iter_mut().enumerate() {
                    if (self.running_stem_mask & (1 << si)) != 0 {
                        w.set_warp_mode(mode);
                    }
                }
            }
        }
    }

    /// Apply a sub-block sample-accurate launch delay to all running stem warpers (or MIDI sequencer) in this voice.
    pub fn set_start_delay_frames(&mut self, delay_frames: usize) {
        if self.active_slot.is_none() || delay_frames == 0 {
            return;
        }
        if self.active_is_midi {
            self.midi_seq.set_start_delay_frames(delay_frames);
            return;
        }
        for (si, w) in self.warpers.iter_mut().enumerate() {
            if (self.running_stem_mask & (1 << si)) != 0 {
                w.set_start_delay_frames(delay_frames);
            }
        }
    }

    /// Position all running stem warpers at an explicit initial `loop_beat` before rendering
    /// (used for quantized vocal `pickup_ms` lead-in and beat-synced immediate launches).
    pub fn set_initial_loop_beat(&mut self, loop_beat: f64, master_bpm: f64) {
        if self.active_slot.is_none() || self.active_is_midi {
            return;
        }
        for (si, w) in self.warpers.iter_mut().enumerate() {
            if (self.running_stem_mask & (1 << si)) != 0 {
                w.set_initial_loop_beat(loop_beat, master_bpm);
            }
        }
    }

    /// Snap a newly triggered warped loop's starting position to match `master_beat_pos`'s bar phase
    /// so immediate / unquantized launches lock dead-tight to the Master Clock beat & bar grid.
    pub fn align_start_to_master_beat(&mut self, master_beat_pos: f64, master_bpm: f64) {
        if self.active_slot.is_none() {
            return;
        }
        if self.active_is_midi {
            self.midi_seq.align_to_master_beat(master_beat_pos);
            return;
        }
        for (si, w) in self.warpers.iter_mut().enumerate() {
            if (self.running_stem_mask & (1 << si)) != 0 {
                w.align_start_to_master_beat(master_beat_pos, master_bpm);
            }
        }
    }

    /// Align an immediate / unquantized launch of a warped loop with an explicit intro so Beat 1
    /// of the loop lands dead-on a Master Clock bar (or beat) entry point.
    pub fn align_intro_start_to_master_beat(&mut self, master_beat_pos: f64, master_bpm: f64) {
        if self.active_slot.is_none() {
            return;
        }
        for (si, w) in self.warpers.iter_mut().enumerate() {
            if (self.running_stem_mask & (1 << si)) != 0 {
                w.align_intro_start_to_master_beat(master_beat_pos, master_bpm);
            }
        }
    }

    /// Clear any negative `pickup_ms` pre-roll offset so Beat 1 begins directly at `loop_beat_pos = 0.0`.
    pub fn clear_pickup_offset(&mut self) {
        if self.active_slot.is_none() {
            return;
        }
        for (si, w) in self.warpers.iter_mut().enumerate() {
            if (self.running_stem_mask & (1 << si)) != 0 {
                w.clear_pickup_offset();
            }
        }
    }

    /// Resolve the octave tempo multiplier (`0.5`, `1.0`, or `2.0`) for `slot_idx` at `master_bpm`.
    pub fn slot_octave_scale(&self, slot_idx: usize, master_bpm: f64) -> f64 {
        let Some(slot) = self.slots.get(slot_idx).and_then(|s| s.as_ref()) else {
            return 1.0;
        };
        if !slot.warp_enabled {
            return 1.0;
        }
        let nominal = match (slot.start_sec, slot.end_sec) {
            (Some(s), Some(e)) if s.is_finite() && e.is_finite() && e > s + 0.01 => {
                let s_clamped = s.max(0.0);
                let e_clamped = e.max(s_clamped + 0.05);
                let raw_span = (slot.beatgrid.beat_at_time(e_clamped)
                    - slot.beatgrid.beat_at_time(s_clamped))
                .max(0.05);
                let target_beats = if matches!(slot.play_mode, SamplePlayMode::OneShot) {
                    raw_span
                } else {
                    BeatGridData::snap_free_loop_beats(raw_span)
                };
                (60.0 * target_beats / (e_clamped - s_clamped)).clamp(40.0, 240.0)
            }
            _ => {
                let end_clamped = slot.end_beat.max(slot.start_beat + 1);
                slot.beatgrid.nominal_loop_bpm(slot.start_beat, end_clamped)
            }
        };
        resolve_octave_tempo_scale(master_bpm, nominal, 0.0)
    }

    /// True when `slot_idx` has an explicit musical intro (`intro_beats > 0`).
    pub fn slot_has_intro(&self, slot_idx: usize) -> bool {
        self.slots
            .get(slot_idx)
            .and_then(|s| s.as_ref())
            .map(|s| s.intro_beats.is_finite() && s.intro_beats > 1e-4)
            .unwrap_or(false)
    }

    /// Compute the explicit musical `intro_beats` duration in **Master Clock beats** for `slot_idx`
    /// (clamped to available audio before Beat 1, accounting for half/double-time octave scaling).
    pub fn slot_intro_master_beats(&self, slot_idx: usize, master_bpm: f64) -> f64 {
        let Some(slot) = self.slots.get(slot_idx).and_then(|s| s.as_ref()) else {
            return 0.0;
        };
        if !slot.intro_beats.is_finite() || slot.intro_beats <= 1e-4 {
            return 0.0;
        }
        let has_free_bounds = match (slot.start_sec, slot.end_sec) {
            (Some(s), Some(e)) => s.is_finite() && e.is_finite() && e > s + 0.01,
            _ => false,
        };
        let start_coord = if has_free_bounds {
            slot.beatgrid.beat_at_time(slot.start_sec.unwrap().max(0.0))
        } else {
            slot.start_beat as f64
        };
        let max_intro = (start_coord - slot.beatgrid.beat_at_time(0.0)).max(0.0);
        let actual_intro = slot.intro_beats.clamp(0.0, 64.0).min(max_intro);
        if actual_intro <= 1e-4 {
            return 0.0;
        }
        if !slot.warp_enabled {
            let start_sec = if has_free_bounds {
                slot.start_sec.unwrap().max(0.0)
            } else {
                slot.beatgrid.beat_time(slot.start_beat)
            };
            let intro_start_sec = slot.beatgrid.time_at_beat(start_coord - actual_intro).max(0.0);
            let intro_sec = (start_sec - intro_start_sec).max(0.0);
            return (intro_sec * (master_bpm / 60.0)).max(0.0);
        }
        let octave_scale = self.slot_octave_scale(slot_idx, master_bpm);
        (actual_intro / octave_scale.max(0.25)).max(0.0)
    }

    /// Total pre-downbeat lead-in duration in **Master Clock beats** (explicit `intro_beats` if set,
    /// otherwise legacy vocal `pickup_ms`).
    pub fn slot_lead_in_master_beats(&self, slot_idx: usize, master_bpm: f64) -> f64 {
        if self.slot_has_intro(slot_idx) {
            self.slot_intro_master_beats(slot_idx, master_bpm)
        } else {
            self.slot_pickup_master_beats(slot_idx, master_bpm)
        }
    }

    /// Master-clock beat duration of the currently playing loop cycle (if active and warped).
    pub fn active_loop_master_beats(&self, master_bpm: f64) -> Option<f64> {
        if self.active_slot.is_none() || self.stopping {
            return None;
        }
        if self.active_is_midi {
            return Some(self.midi_seq.length_beats());
        }
        let w = self.primary_running_warper()?;
        Some(w.master_beats_per_loop(master_bpm))
    }

    /// Remaining Master-clock beats until the currently playing loop finishes its current iteration.
    pub fn master_beats_until_loop_end(&self, _master_bpm: f64) -> Option<f64> {
        if self.active_slot.is_none() || self.stopping {
            return None;
        }
        if self.active_is_midi {
            let len = self.midi_seq.length_beats();
            let pos = self.midi_seq.progress() as f64 * len;
            return Some((len - pos).max(0.0));
        }
        let w = self.primary_running_warper()?;
        let loop_beats = w.loop_len_beats();
        let rem_loop_beats = (loop_beats - w.loop_beat_pos()).max(0.0);
        let scale = w.active_octave_scale().max(0.25);
        Some(rem_loop_beats / scale)
    }

    /// Compute the vocal `pickup_ms` lead-in duration in **Master Clock beats** for `slot_idx`
    /// so the quantizer can fire early by this amount and land Beat 1 sample-accurately on the beat!
    pub fn slot_pickup_master_beats(&self, slot_idx: usize, master_bpm: f64) -> f64 {
        let Some(slot) = self.slots.get(slot_idx).and_then(|s| s.as_ref()) else {
            return 0.0;
        };
        if !slot.warp_enabled {
            return 0.0;
        }
        let pickup_sec = (slot.pickup_ms / 1000.0).clamp(0.0, 0.75);
        if pickup_sec <= 0.001 {
            return 0.0;
        }
        let has_free_bounds = match (slot.start_sec, slot.end_sec) {
            (Some(s), Some(e)) => s.is_finite() && e.is_finite() && e > s + 0.01,
            _ => false,
        };
        let start_sec = if has_free_bounds {
            slot.start_sec.unwrap().max(0.0)
        } else {
            slot.beatgrid.beat_time(slot.start_beat)
        };
        let actual_pickup_sec = (start_sec - (start_sec - pickup_sec).max(0.0)).max(0.0);
        if actual_pickup_sec <= 0.001 {
            return 0.0;
        }
        let lead_step = if has_free_bounds {
            let start_beat_pos = slot.beatgrid.beat_at_time(start_sec);
            slot.beatgrid.beat_duration_at(start_beat_pos)
        } else if slot.start_beat > 0 {
            (slot.beatgrid.beat_time(slot.start_beat)
                - slot.beatgrid.beat_time(slot.start_beat - 1))
            .clamp(0.18, 2.0)
        } else {
            (slot.beatgrid.beat_time(1) - slot.beatgrid.beat_time(0)).clamp(0.18, 2.0)
        };
        let pickup_loop_beats = actual_pickup_sec / lead_step;
        let octave_scale = self.slot_octave_scale(slot_idx, master_bpm);
        (pickup_loop_beats / octave_scale.max(0.25)).max(0.0)
    }

    /// Returns `true` iff this voice is currently playing a warped, beat-synced loop whose cycle
    /// end lands cleanly on a Master Clock beat boundary (safe for `OnLoopEnd` handoff).
    /// Returns `false` for one-shots, unwarped samples, off-phase loops, or sub-beat/fractional
    /// loops whose end wouldn't land on a beat boundary.
    pub fn can_handoff_on_loop_end(
        &self,
        master_beat: f64,
        master_bpm: f64,
        _quantize: QuantizeMode,
    ) -> bool {
        let Some(active_idx) = self.active_slot else {
            return false;
        };
        if self.stopping || self.slot_is_oneshot(active_idx) {
            return false;
        }
        if self.active_is_midi {
            let len = self.midi_seq.length_beats();
            if len < 1.0 - 1e-3 {
                return false;
            }
            let rem = len.rem_euclid(1.0);
            return rem < 1e-3 || (1.0 - rem) < 1e-3;
        }
        let Some(warper) = self.primary_running_warper() else {
            return false;
        };
        if !warper.is_aligned_to_master_beat(master_beat, master_bpm) {
            return false;
        }
        let master_beats = warper.master_beats_per_loop(master_bpm);
        if master_beats < 1.0 - 1e-3 {
            return false;
        }
        let rem = master_beats.rem_euclid(1.0);
        rem < 1e-3 || (1.0 - rem) < 1e-3
    }

    /// Smoothly phase-align all running stem warpers in this voice to `master_beat_pos` (mod 1 beat).
    pub fn sync_phase_to_master_beat(&mut self, master_beat_pos: f64, master_bpm: f64) {
        if self.active_slot.is_none() || self.stopping || self.active_is_midi {
            return;
        }
        for (si, w) in self.warpers.iter_mut().enumerate() {
            if (self.running_stem_mask & (1 << si)) != 0 {
                w.sync_phase_to_master_beat(master_beat_pos, master_bpm);
            }
        }
    }

    pub fn slot_is_oneshot(&self, slot_idx: usize) -> bool {
        if slot_idx >= 8 {
            return false;
        }
        if let Some(s) = self.slots[slot_idx].as_ref() {
            return matches!(s.play_mode, SamplePlayMode::OneShot);
        }
        if let Some(m) = self.midi_slots[slot_idx].as_ref() {
            return matches!(m.play_mode, SamplePlayMode::OneShot);
        }
        false
    }

    pub fn slot_is_unquantized_oneshot(&self, slot_idx: usize) -> bool {
        if slot_idx >= 8 {
            return false;
        }
        if let Some(s) = self.slots[slot_idx].as_ref() {
            return matches!(s.play_mode, SamplePlayMode::OneShot) && !s.quantize_oneshot;
        }
        if let Some(m) = self.midi_slots[slot_idx].as_ref() {
            return matches!(m.play_mode, SamplePlayMode::OneShot) && !m.quantize_oneshot;
        }
        false
    }

    pub fn set_slot_key_sync(
        &mut self,
        slot_idx: usize,
        key_sync: bool,
        master_camelot: &str,
        auto_key_sync: bool,
        allow_adjacent_bypass: bool,
    ) {
        if let Some(slot) = self.slots.get_mut(slot_idx).and_then(|s| s.as_mut()) {
            slot.key_sync = key_sync;
            if self.active_slot == Some(slot_idx) && !self.active_is_midi {
                let cam = slot.camelot_str();
                let ov = slot.semitone_override;
                let is_drums_only_slot = (slot.active_stem_mask & !StemType::Drums.bit()) == 0;
                for stem in StemType::ALL {
                    let si = stem.index();
                    if (self.running_stem_mask & stem.bit()) != 0 {
                        let d = compute_key_sync_for_slot_stem(
                            stem,
                            is_drums_only_slot,
                            cam,
                            master_camelot,
                            auto_key_sync && key_sync,
                            ov,
                            allow_adjacent_bypass,
                        );
                        self.warpers[si].set_pitch(d.total_semitones, d.preserve_formants);
                    }
                }
            }
        } else if let Some(midi) = self.midi_slots.get_mut(slot_idx).and_then(|s| s.as_mut()) {
            midi.key_sync = key_sync;
            if self.active_slot == Some(slot_idx) && self.active_is_midi {
                let st = Self::compute_midi_transpose(
                    midi,
                    master_camelot,
                    auto_key_sync,
                    allow_adjacent_bypass,
                );
                self.midi_seq.set_transpose(st, &mut self.pending_midi_events);
            }
        }
    }

    pub fn set_slot_play_mode(&mut self, slot_idx: usize, play_mode: SamplePlayMode) {
        if let Some(slot) = self.slots.get_mut(slot_idx).and_then(|s| s.as_mut()) {
            slot.play_mode = play_mode;
        } else if let Some(midi) = self.midi_slots.get_mut(slot_idx).and_then(|s| s.as_mut()) {
            midi.play_mode = play_mode;
            if self.active_slot == Some(slot_idx) && self.active_is_midi {
                self.midi_seq
                    .set_one_shot(matches!(play_mode, SamplePlayMode::OneShot));
            }
        }
    }

    pub fn set_slot_quantize_oneshot(&mut self, slot_idx: usize, quantize_oneshot: bool) {
        if let Some(slot) = self.slots.get_mut(slot_idx).and_then(|s| s.as_mut()) {
            slot.quantize_oneshot = quantize_oneshot;
        } else if let Some(midi) = self.midi_slots.get_mut(slot_idx).and_then(|s| s.as_mut()) {
            midi.quantize_oneshot = quantize_oneshot;
        }
    }

    pub fn set_slot_warp_enabled(&mut self, slot_idx: usize, warp_enabled: bool) {
        if let Some(slot) = self.slots.get_mut(slot_idx).and_then(|s| s.as_mut()) {
            slot.warp_enabled = warp_enabled;
            if self.active_slot == Some(slot_idx) {
                for (si, w) in self.warpers.iter_mut().enumerate() {
                    if (self.running_stem_mask & (1 << si)) != 0 {
                        w.set_warp_enabled(warp_enabled);
                    }
                }
            }
        }
    }

    /// Live-update which stems are active on a slot (click-free 6ms ramp if already running,
    /// or phase-synced start if enabling a stem that wasn't running yet).
    /// Returns any replaced `Arc<StereoBuffer>` / `Arc<BeatGridData>` for off-thread drop.
    #[allow(clippy::too_many_arguments)]
    pub fn set_slot_active_stems(
        &mut self,
        slot_idx: usize,
        mask: u8,
        mut new_buffers: [Option<Arc<StereoBuffer>>; 3],
        master_camelot: &str,
        auto_key_sync: bool,
        allow_adjacent_bypass: bool,
    ) -> (DroppedVoiceResources, [Option<Arc<StereoBuffer>>; 3]) {
        let mut dropped_bufs: [Option<Arc<StereoBuffer>>; 3] = [None, None, None];
        let mut dropped_grid: Option<Arc<BeatGridData>> = None;

        let Some(slot) = self.slots.get_mut(slot_idx).and_then(|s| s.as_mut()) else {
            return (
                DroppedVoiceResources::from_audio(dropped_bufs, dropped_grid),
                new_buffers,
            );
        };

        for si in 0..3 {
            if slot.stem_buffers[si].is_none() {
                slot.stem_buffers[si] = new_buffers[si].take();
            }
        }

        let mut avail_mask = 0u8;
        for stem in StemType::ALL {
            if slot.stem_buffers[stem.index()].is_some() {
                avail_mask |= stem.bit();
            }
        }
        let valid_mask = (mask & 0b111) & avail_mask;
        if valid_mask == 0 {
            return (
                DroppedVoiceResources::from_audio(dropped_bufs, dropped_grid),
                new_buffers,
            );
        }

        slot.active_stem_mask = valid_mask;

        if self.active_slot != Some(slot_idx) || self.active_is_midi {
            return (
                DroppedVoiceResources::from_audio(dropped_bufs, dropped_grid),
                new_buffers,
            );
        }

        // Clones only Arc handles (strong count stays >= 2 via `self.slots[slot_idx]`, zero RT dealloc).
        let slot_copy = slot.clone();
        let is_drums_only_slot = (valid_mask & !StemType::Drums.bit()) == 0;
        let cam = slot_copy.camelot_str();
        let one_shot = matches!(slot_copy.play_mode, SamplePlayMode::OneShot);

        let ref_warper_idx = StemType::ALL
            .into_iter()
            .map(|s| s.index())
            .find(|&si| {
                (self.audible_stem_mask & (1 << si)) != 0
                    && (self.running_stem_mask & (1 << si)) != 0
            })
            .or_else(|| {
                StemType::ALL
                    .into_iter()
                    .map(|s| s.index())
                    .find(|&si| (self.running_stem_mask & (1 << si)) != 0)
            });

        for stem in StemType::ALL {
            let si = stem.index();
            let bit = stem.bit();
            let want_audible = (valid_mask & bit) != 0;
            let is_running = (self.running_stem_mask & bit) != 0;

            if want_audible && !is_running {
                if let Some(buf) = slot_copy.stem_buffers[si].clone() {
                    let decision = compute_key_sync_for_slot_stem(
                        stem,
                        is_drums_only_slot,
                        cam,
                        master_camelot,
                        auto_key_sync && slot_copy.key_sync,
                        slot_copy.semitone_override,
                        allow_adjacent_bypass,
                    );
                    let (old_b, old_g) = self.warpers[si].trigger_sample_with_wings(
                        buf,
                        Arc::clone(&slot_copy.beatgrid),
                        slot_copy.start_beat,
                        slot_copy.end_beat,
                        slot_copy.warp_mode,
                        slot_copy.pickup_ms,
                        slot_copy.intro_beats,
                        slot_copy.outro_beats,
                        decision.total_semitones,
                        decision.preserve_formants,
                        one_shot,
                        slot_copy.warp_enabled,
                        slot_copy.start_sec,
                        slot_copy.end_sec,
                    );
                    dropped_bufs[si] = old_b;
                    if dropped_grid.is_none() {
                        dropped_grid = old_g;
                    }
                    if let Some(ref_idx) = ref_warper_idx {
                        if ref_idx != si {
                            let (left, right) = if si < ref_idx {
                                let (a, b) = self.warpers.split_at_mut(ref_idx);
                                (&mut a[si], &b[0])
                            } else {
                                let (a, b) = self.warpers.split_at_mut(si);
                                (&mut b[0], &a[ref_idx])
                            };
                            left.sync_phase_from(right);
                        }
                    }
                    self.running_stem_mask |= bit;
                    self.stem_gains[si].set_immediate(0.0);
                    self.stem_gains[si].set_target(1.0);
                }
            } else if is_running {
                let target = if want_audible { 1.0 } else { 0.0 };
                self.stem_gains[si].set_target(target);
                let decision = compute_key_sync_for_slot_stem(
                    stem,
                    is_drums_only_slot,
                    cam,
                    master_camelot,
                    auto_key_sync && slot_copy.key_sync,
                    slot_copy.semitone_override,
                    allow_adjacent_bypass,
                );
                self.warpers[si].set_pitch(decision.total_semitones, decision.preserve_formants);
            }
        }

        self.audible_stem_mask = valid_mask & self.running_stem_mask;
        (
            DroppedVoiceResources::from_audio(dropped_bufs, dropped_grid),
            new_buffers,
        )
    }

    pub fn set_slot_semitone_override(
        &mut self,
        slot_idx: usize,
        semitones: i32,
        master_camelot: &str,
        auto_key_sync: bool,
        allow_adjacent_bypass: bool,
    ) {
        if let Some(slot) = self.slots.get_mut(slot_idx).and_then(|s| s.as_mut()) {
            slot.semitone_override = semitones.clamp(-24, 24);
            if self.active_slot == Some(slot_idx) && !self.active_is_midi {
                let cam = slot.camelot_str();
                let ov = slot.semitone_override;
                let ks = slot.key_sync;
                let is_drums_only_slot = (slot.active_stem_mask & !StemType::Drums.bit()) == 0;
                for stem in StemType::ALL {
                    let si = stem.index();
                    if (self.running_stem_mask & stem.bit()) != 0 {
                        let d = compute_key_sync_for_slot_stem(
                            stem,
                            is_drums_only_slot,
                            cam,
                            master_camelot,
                            auto_key_sync && ks,
                            ov,
                            allow_adjacent_bypass,
                        );
                        self.warpers[si].set_pitch(d.total_semitones, d.preserve_formants);
                    }
                }
            }
        } else if let Some(midi) = self.midi_slots.get_mut(slot_idx).and_then(|s| s.as_mut()) {
            midi.semitone_override = semitones.clamp(-24, 24);
            if self.active_slot == Some(slot_idx) && self.active_is_midi {
                let st = Self::compute_midi_transpose(
                    midi,
                    master_camelot,
                    auto_key_sync,
                    allow_adjacent_bypass,
                );
                self.midi_seq.set_transpose(st, &mut self.pending_midi_events);
            }
        }
    }

    pub fn refresh_key_sync(
        &mut self,
        master_camelot: &str,
        auto_key_sync: bool,
        allow_adjacent_bypass: bool,
    ) {
        if let Some(active) = self.active_slot {
            if self.active_is_midi {
                if let Some(midi) = &self.midi_slots[active] {
                    let st = Self::compute_midi_transpose(
                        midi,
                        master_camelot,
                        auto_key_sync,
                        allow_adjacent_bypass,
                    );
                    self.midi_seq.set_transpose(st, &mut self.pending_midi_events);
                }
            } else if let Some(slot) = &self.slots[active] {
                let cam = slot.camelot_str();
                let ov = slot.semitone_override;
                let ks = slot.key_sync;
                let is_drums_only_slot = (slot.active_stem_mask & !StemType::Drums.bit()) == 0;
                for stem in StemType::ALL {
                    let si = stem.index();
                    if (self.running_stem_mask & stem.bit()) != 0 {
                        let d = compute_key_sync_for_slot_stem(
                            stem,
                            is_drums_only_slot,
                            cam,
                            master_camelot,
                            auto_key_sync && ks,
                            ov,
                            allow_adjacent_bypass,
                        );
                        self.warpers[si].set_pitch(d.total_semitones, d.preserve_formants);
                    }
                }
            }
        }
    }

    fn primary_running_warper(&self) -> Option<&LoopWarper> {
        let mask = if self.audible_stem_mask != 0 {
            self.audible_stem_mask
        } else {
            self.running_stem_mask
        };
        for stem in StemType::ALL {
            if (mask & stem.bit()) != 0 {
                return Some(&self.warpers[stem.index()]);
            }
        }
        None
    }

    pub fn progress(&self) -> f32 {
        if self.active_slot.is_some() {
            if self.active_is_midi {
                self.midi_seq.progress()
            } else {
                self.primary_running_warper().map(|w| w.progress()).unwrap_or(0.0)
            }
        } else {
            0.0
        }
    }

    /// Exact number of output frames until the currently playing slot finishes its loop cycle.
    pub fn frames_until_loop_end(&self, master_bpm: f64) -> Option<usize> {
        if self.active_slot.is_none() || self.stopping {
            return None;
        }
        if self.active_is_midi {
            return self
                .midi_seq
                .frames_until_loop_end(master_bpm, self.sample_rate);
        }
        self.primary_running_warper()?.frames_until_loop_end(master_bpm)
    }

    /// Schedule a zero-gap mid-block slot transition at `split_frame` inside the next `render_into`.
    pub fn schedule_split_handoff(
        &mut self,
        split_frame: usize,
        slot: usize,
        camelot_bytes: [u8; 4],
        camelot_len: u8,
        allow_adjacent: bool,
    ) {
        self.pending_handoff = Some(PendingSlotHandoff {
            split_frame,
            slot,
            camelot_bytes,
            camelot_len,
            allow_adjacent,
        });
    }

    #[inline]
    pub fn has_pending_handoff(&self) -> bool {
        self.pending_handoff.is_some()
    }

    /// Drain any old `Arc` buffers/beatgrids/patterns/plugins swapped out during a mid-block split handoff for off-thread drop.
    pub fn take_pending_drop(&mut self) -> DroppedVoiceResources {
        std::mem::take(&mut self.pending_drop)
    }

    pub fn position_sec(&self) -> f64 {
        if self.active_slot.is_some() {
            self.primary_running_warper()
                .map(|w| w.position_sec())
                .unwrap_or(0.0)
        } else {
            0.0
        }
    }

    pub fn peak_level(&self) -> f32 {
        self.peak.level()
    }

    fn effective_target_gain(&self) -> f32 {
        if self.muted {
            0.0
        } else {
            self.volume * self.active_auto_gain
        }
    }

    /// Render this stem column (summing all active stems in lockstep) and accumulate into deck mix buffers
    /// (plus cue buffer if column cue is on).
    pub fn render_into(
        &mut self,
        master_bpm: f64,
        frames: usize,
        deck_out: &mut [f32],
        col_cue_out: &mut [f32],
    ) {
        if let Some(handoff) = self.pending_handoff.take() {
            let split = handoff.split_frame.min(frames);
            if split > 0 {
                self.render_segment(
                    master_bpm,
                    split,
                    &mut deck_out[..split * 2],
                    &mut col_cue_out[..split * 2],
                );
            }
            let cam_str =
                std::str::from_utf8(&handoff.camelot_bytes[..handoff.camelot_len as usize])
                    .unwrap_or("8A");
            let old = self.trigger_slot(handoff.slot, cam_str, true, handoff.allow_adjacent);
            self.clear_pickup_offset();
            self.pending_drop = old;
            let rem = frames.saturating_sub(split);
            if rem > 0 {
                self.render_segment(
                    master_bpm,
                    rem,
                    &mut deck_out[split * 2..frames * 2],
                    &mut col_cue_out[split * 2..frames * 2],
                );
            }
            return;
        }
        self.render_segment(master_bpm, frames, deck_out, col_cue_out);
    }

    /// Process a live external stereo planar source (e.g. a hosted AU/VST3 Instrument plugin
    /// running on this lane in `LaneMode::Instrument`) through the lane's full mixer strip:
    /// Bipolar Color FX, smooth volume/mute gain, peak meter, and Master + Headphone Cue buses.
    pub fn process_external_planar(
        &mut self,
        in_l: &[f32],
        in_r: &[f32],
        master_bpm: f64,
        frames: usize,
        deck_out: &mut [f32],
        col_cue_out: &mut [f32],
    ) {
        self.last_bpm = master_bpm;
        let n = frames
            .min(self.scratch.len() / 2)
            .min(in_l.len())
            .min(in_r.len());
        if n == 0 {
            return;
        }
        // Reset active_auto_gain to unity for live instruments so lane volume fader is 1:1
        if (self.active_auto_gain - 1.0).abs() > 1e-4 {
            self.active_auto_gain = 1.0;
            self.vol_smoother.set_target(self.effective_target_gain());
        }

        for i in 0..n {
            let l = in_l[i];
            let r = in_r[i];
            self.scratch[i * 2] = if l.is_finite() { l } else { 0.0 };
            self.scratch[i * 2 + 1] = if r.is_finite() { r } else { 0.0 };
        }

        let post_fader_fx = self.color_fx.is_post_fader();

        if self.color_fx.is_fast_bypass() && self.vol_smoother.is_settled() {
            let gain = self.vol_smoother.current();
            if gain > 1e-6 {
                for i in 0..n {
                    self.scratch[i * 2] *= gain;
                    self.scratch[i * 2 + 1] *= gain;
                }
            } else {
                self.scratch[..n * 2].fill(0.0);
            }
        } else if post_fader_fx {
            for i in 0..n {
                let gain = self.vol_smoother.next();
                self.scratch[i * 2] *= gain;
                self.scratch[i * 2 + 1] *= gain;
            }
            self.color_fx
                .process_block(&mut self.scratch[..n * 2], n, master_bpm);
        } else {
            self.color_fx
                .process_block(&mut self.scratch[..n * 2], n, master_bpm);
            for i in 0..n {
                let gain = self.vol_smoother.next();
                self.scratch[i * 2] *= gain;
                self.scratch[i * 2 + 1] *= gain;
            }
        }

        for i in 0..n {
            self.peak
                .observe(self.scratch[i * 2].abs().max(self.scratch[i * 2 + 1].abs()));
        }
        mix_add_in_place(&mut deck_out[..n * 2], &self.scratch[..n * 2]);
        if self.cue {
            mix_add_in_place(&mut col_cue_out[..n * 2], &self.scratch[..n * 2]);
        }
    }

    #[inline]
    fn step_env_gain(&mut self) -> f32 {
        if self.stopping {
            match self.stop_fade_mode {
                ActiveStopMode::Cut => {
                    self.env_gain = (self.env_gain - self.env_step).max(0.0);
                }
                ActiveStopMode::TailCrossfade => {
                    self.env_gain = (self.env_gain - self.tail_fade_step).max(0.0);
                }
                ActiveStopMode::FadeOut => {
                    self.fade_elapsed_frames += 1.0;
                    let p = (self.fade_elapsed_frames / self.fade_total_frames.max(1.0))
                        .clamp(0.0, 1.0) as f32;
                    let u = 1.0 - p;
                    // Smooth Hermite S-curve from fade_start_gain -> 0.0
                    self.env_gain = self.fade_start_gain * (u * u * (3.0 - 2.0 * u));
                }
                ActiveStopMode::TapeStop => {
                    if self.env_gain < 1.0 {
                        self.env_gain = (self.env_gain + self.env_step).min(1.0);
                    }
                }
            }
        } else if self.env_gain < 1.0 {
            self.env_gain = (self.env_gain + self.env_step).min(1.0);
        }
        self.env_gain
    }

    fn render_segment(
        &mut self,
        master_bpm: f64,
        frames: usize,
        deck_out: &mut [f32],
        col_cue_out: &mut [f32],
    ) {
        self.last_bpm = master_bpm;
        let is_active = self.active_slot.is_some() && self.running_stem_mask != 0;
        if !is_active {
            let color_tail = self.color_fx.has_tail();
            let stop_tail = self.stop_tail.has_tail();
            if !color_tail && !stop_tail {
                self.peak.decay_frames(frames);
                return;
            }
            // Ring out Color FX (Space / DubEcho) and/or per-sample Stop FX tails cleanly after stop
            let n = frames.min(self.scratch.len() / 2);
            if color_tail {
                for i in 0..n {
                    let (l, r) = self.color_fx.process_stereo(0.0, 0.0, master_bpm);
                    self.scratch[i * 2] = l;
                    self.scratch[i * 2 + 1] = r;
                }
            } else {
                self.scratch[..n * 2].fill(0.0);
            }
            if stop_tail {
                self.stop_tail
                    .mix_tails_into(None, &mut self.scratch[..n * 2], n, master_bpm);
            }
            for i in 0..n {
                let l = self.scratch[i * 2];
                let r = self.scratch[i * 2 + 1];
                self.peak.observe(l.abs().max(r.abs()));
            }
            mix_add_in_place(&mut deck_out[..n * 2], &self.scratch[..n * 2]);
            if self.cue {
                mix_add_in_place(&mut col_cue_out[..n * 2], &self.scratch[..n * 2]);
            }
            return;
        }
        let n = frames.min(self.scratch.len() / 2);
        self.scratch[..n * 2].fill(0.0);

        for stem in StemType::ALL {
            let si = stem.index();
            if (self.running_stem_mask & stem.bit()) == 0 {
                continue;
            }
            self.warpers[si].render(master_bpm, &mut self.stem_scratch[..n * 2]);
            let sg = &mut self.stem_gains[si];
            if sg.is_settled() {
                let g = sg.current();
                if g > 1e-6 {
                    mix_add_scaled(&mut self.scratch[..n * 2], &self.stem_scratch[..n * 2], g);
                }
            } else {
                for i in 0..n {
                    let g = sg.next();
                    if g > 1e-6 {
                        self.scratch[i * 2] += self.stem_scratch[i * 2] * g;
                        self.scratch[i * 2 + 1] += self.stem_scratch[i * 2 + 1] * g;
                    }
                }
            }
        }

        // Time-based Color FX (Space, DubEcho) run post-fader/post-mute so tails ring out on mute/stop;
        // tonal/nonlinear Color FX (Filter, Crush, Jet) run pre-fader so saturation stays level-independent.
        let post_fader_fx = self.color_fx.is_post_fader();
        let fast_gain = !self.stopping && self.env_gain >= 1.0 && self.vol_smoother.is_settled();

        if self.color_fx.is_fast_bypass() && fast_gain {
            // Fast path: settled gain + bypassed Color FX
            let gain = self.vol_smoother.current();
            if gain > 1e-6 {
                let slice = &mut self.scratch[..n * 2];
                for i in 0..n {
                    slice[i * 2] *= gain;
                    slice[i * 2 + 1] *= gain;
                }
            } else {
                self.scratch[..n * 2].fill(0.0);
            }
        } else if post_fader_fx {
            // Apply fader/envelope gain first, then block-process Color FX
            for i in 0..n {
                let env = self.step_env_gain();
                let gain = self.vol_smoother.next() * env;
                self.scratch[i * 2] *= gain;
                self.scratch[i * 2 + 1] *= gain;
            }
            self.color_fx.process_block(&mut self.scratch[..n * 2], n, master_bpm);
        } else {
            // Pre-fader tonal/nonlinear Color FX: block-process FX, then apply fader/envelope gain
            self.color_fx.process_block(&mut self.scratch[..n * 2], n, master_bpm);
            for i in 0..n {
                let env = self.step_env_gain();
                let gain = self.vol_smoother.next() * env;
                self.scratch[i * 2] *= gain;
                self.scratch[i * 2 + 1] *= gain;
            }
        }

        // Per-sample Stop FX stage (post-fader & post-ColorFX so tails match lane volume and tone)
        if !self.stopping {
            // Silently pre-capture dry audio when the active slot has a tail Stop FX armed (0% wet while playing)
            self.stop_tail.capture_block(&self.scratch[..n * 2], n);
            // If an earlier slot on this lane still has a ringing tail in the alternate bank, sum it cleanly
            if self.stop_tail.has_tail() {
                self.stop_tail
                    .mix_tails_into(None, &mut self.scratch[..n * 2], n, master_bpm);
            }
        } else {
            match self.stop_fade_mode {
                ActiveStopMode::TailCrossfade => {
                    // Feed the ~20 ms fading dry audio into the newly engaged stop tail bank while mixing wet return
                    self.stem_scratch[..n * 2].copy_from_slice(&self.scratch[..n * 2]);
                    self.stop_tail.mix_tails_into(
                        Some(&self.stem_scratch[..n * 2]),
                        &mut self.scratch[..n * 2],
                        n,
                        master_bpm,
                    );
                }
                ActiveStopMode::TapeStop => {
                    self.stop_tail
                        .process_tape_stop_block(&mut self.scratch[..n * 2], n);
                    if self.stop_tail.has_tail() {
                        self.stop_tail
                            .mix_tails_into(None, &mut self.scratch[..n * 2], n, master_bpm);
                    }
                }
                ActiveStopMode::Cut | ActiveStopMode::FadeOut => {
                    if self.stop_tail.has_tail() {
                        self.stop_tail
                            .mix_tails_into(None, &mut self.scratch[..n * 2], n, master_bpm);
                    }
                }
            }
        }

        // Observe peak meter & mix into Master / Cue buses
        for i in 0..n {
            self.peak
                .observe(self.scratch[i * 2].abs().max(self.scratch[i * 2 + 1].abs()));
        }
        mix_add_in_place(&mut deck_out[..n * 2], &self.scratch[..n * 2]);
        if self.cue {
            mix_add_in_place(&mut col_cue_out[..n * 2], &self.scratch[..n * 2]);
        }

        let all_warpers_finished = {
            let mut any_running = false;
            let mut all_done = true;
            for stem in StemType::ALL {
                if (self.running_stem_mask & stem.bit()) != 0 {
                    any_running = true;
                    if !self.warpers[stem.index()].is_finished() {
                        all_done = false;
                        break;
                    }
                }
            }
            any_running && all_done
        };

        // When a One-Shot naturally reaches its end, automatically fire its tail Stop FX
        // (Echo Out / Reverb Out / Dub Wash) so vocal shouts & chops dissolve smoothly instead of cutting dry!
        if all_warpers_finished && !self.stopping {
            if let Some(slot_idx) = self.active_slot {
                if let Some(slot) = self.slots[slot_idx].as_ref() {
                    if slot.stop_fx.is_tail_fx() {
                        self.stop_tail.trigger_tail(master_bpm, false);
                    }
                }
            }
        }

        let stop_finished = if self.stopping {
            match self.stop_fade_mode {
                ActiveStopMode::TapeStop => !self.stop_tail.is_tape_stopping(),
                _ => self.env_gain <= 1e-5,
            }
        } else {
            false
        };

        if stop_finished || all_warpers_finished {
            if self.stop_fade_mode == ActiveStopMode::TailCrossfade {
                self.stop_tail.finish_fade_feed();
            }
            self.stop_tail.cancel_tape_stop();
            self.active_slot = None;
            self.stopping = false;
            self.stop_fade_mode = ActiveStopMode::Cut;
            self.env_gain = 0.0;
            self.running_stem_mask = 0;
            self.audible_stem_mask = 0;
            for w in &mut self.warpers {
                w.stop();
            }
        }
    }

    /// Render this lane when its active slot (or pending split handoff) involves a MIDI Card.
    /// Runs on the CoreAudio IO thread so hosted AU/VST3 instruments execute with guaranteed thread affinity.
    pub fn render_midi_into(
        &mut self,
        master_bpm: f64,
        transport: &PluginTransportInfo,
        frames: usize,
        deck_out: &mut [f32],
        col_cue_out: &mut [f32],
    ) {
        if let Some(handoff) = self.pending_handoff.take() {
            let split = handoff.split_frame.min(frames);
            if split > 0 {
                if self.active_is_midi {
                    self.render_midi_segment(
                        master_bpm,
                        transport,
                        split,
                        &mut deck_out[..split * 2],
                        &mut col_cue_out[..split * 2],
                    );
                } else {
                    self.render_segment(
                        master_bpm,
                        split,
                        &mut deck_out[..split * 2],
                        &mut col_cue_out[..split * 2],
                    );
                }
            }
            let cam_str =
                std::str::from_utf8(&handoff.camelot_bytes[..handoff.camelot_len as usize])
                    .unwrap_or("8A");
            let old = self.trigger_slot(handoff.slot, cam_str, true, handoff.allow_adjacent);
            self.clear_pickup_offset();
            self.pending_drop.merge(old);
            let rem = frames.saturating_sub(split);
            if rem > 0 {
                if self.active_is_midi {
                    self.render_midi_segment(
                        master_bpm,
                        transport,
                        rem,
                        &mut deck_out[split * 2..frames * 2],
                        &mut col_cue_out[split * 2..frames * 2],
                    );
                } else {
                    self.render_segment(
                        master_bpm,
                        rem,
                        &mut deck_out[split * 2..frames * 2],
                        &mut col_cue_out[split * 2..frames * 2],
                    );
                }
            }
            return;
        }
        self.render_midi_segment(master_bpm, transport, frames, deck_out, col_cue_out);
    }

    fn render_midi_segment(
        &mut self,
        master_bpm: f64,
        transport: &PluginTransportInfo,
        frames: usize,
        deck_out: &mut [f32],
        col_cue_out: &mut [f32],
    ) {
        self.last_bpm = master_bpm;
        let n = frames
            .min(self.scratch.len() / 2)
            .min(self.midi_out_l.len())
            .min(self.midi_out_r.len());
        if n == 0 {
            return;
        }

        let Some(slot_idx) = self.active_slot else {
            return;
        };
        if !self.active_is_midi {
            return;
        }
        let Some(midi_slot) = self.midi_slots[slot_idx].as_ref() else {
            self.active_slot = None;
            self.active_is_midi = false;
            self.stopping = false;
            return;
        };

        self.midi_events.clear();
        for ev in self.pending_midi_events.drain(..) {
            if self.midi_events.len() < self.midi_events.capacity() {
                self.midi_events.push(ev);
            }
        }

        let keep_sequencing_while_stopping = matches!(
            self.stop_fade_mode,
            ActiveStopMode::FadeOut | ActiveStopMode::TapeStop
        );
        if !self.stopping || keep_sequencing_while_stopping {
            self.midi_seq
                .advance_block(master_bpm, self.sample_rate, n, &mut self.midi_events);
        } else if !self.midi_stop_flushed {
            self.midi_stop_flushed = true;
            let dropped_pat = self.midi_seq.stop(&mut self.midi_events);
            if dropped_pat.is_some() && self.pending_drop.midi_pattern.is_none() {
                self.pending_drop.midi_pattern = dropped_pat;
            }
        }

        // Render instrument (hosted AU/VST3 plugin, built-in sample library Sampler, or built-in synth/808 kit)
        if let Some(ref plugin) = midi_slot.plugin {
            plugin.process_rt(
                &self.midi_zero[..n],
                &self.midi_zero[..n],
                &mut self.midi_out_l[..n],
                &mut self.midi_out_r[..n],
                n,
                transport,
                &self.midi_events,
            );
        } else if let Some(ref sample_buf) = midi_slot.sampler_buffer {
            self.midi_sampler.process_rt(
                sample_buf,
                midi_slot.sampler_config,
                &mut self.midi_out_l[..n],
                &mut self.midi_out_r[..n],
                n,
                &self.midi_events,
            );
        } else {
            self.midi_synth.process_rt(
                midi_slot.builtin_preset,
                &mut self.midi_out_l[..n],
                &mut self.midi_out_r[..n],
                n,
                &self.midi_events,
            );
        }

        for i in 0..n {
            let l = self.midi_out_l[i];
            let r = self.midi_out_r[i];
            self.scratch[i * 2] = if l.is_finite() { l } else { 0.0 };
            self.scratch[i * 2 + 1] = if r.is_finite() { r } else { 0.0 };
        }

        // Identical lane mixer strip: Color FX, Volume/Mute smoother, Start/Stop envelope, Stop FX tails!
        let post_fader_fx = self.color_fx.is_post_fader();
        let fast_gain = !self.stopping && self.env_gain >= 1.0 && self.vol_smoother.is_settled();

        if self.color_fx.is_fast_bypass() && fast_gain {
            let gain = self.vol_smoother.current();
            if gain > 1e-6 {
                let slice = &mut self.scratch[..n * 2];
                for i in 0..n {
                    slice[i * 2] *= gain;
                    slice[i * 2 + 1] *= gain;
                }
            } else {
                self.scratch[..n * 2].fill(0.0);
            }
        } else if post_fader_fx {
            for i in 0..n {
                let env = self.step_env_gain();
                let gain = self.vol_smoother.next() * env;
                self.scratch[i * 2] *= gain;
                self.scratch[i * 2 + 1] *= gain;
            }
            self.color_fx
                .process_block(&mut self.scratch[..n * 2], n, master_bpm);
        } else {
            self.color_fx
                .process_block(&mut self.scratch[..n * 2], n, master_bpm);
            for i in 0..n {
                let env = self.step_env_gain();
                let gain = self.vol_smoother.next() * env;
                self.scratch[i * 2] *= gain;
                self.scratch[i * 2 + 1] *= gain;
            }
        }

        if !self.stopping {
            self.stop_tail.capture_block(&self.scratch[..n * 2], n);
            if self.stop_tail.has_tail() {
                self.stop_tail
                    .mix_tails_into(None, &mut self.scratch[..n * 2], n, master_bpm);
            }
        } else {
            match self.stop_fade_mode {
                ActiveStopMode::TailCrossfade => {
                    self.stem_scratch[..n * 2].copy_from_slice(&self.scratch[..n * 2]);
                    self.stop_tail.mix_tails_into(
                        Some(&self.stem_scratch[..n * 2]),
                        &mut self.scratch[..n * 2],
                        n,
                        master_bpm,
                    );
                }
                ActiveStopMode::TapeStop => {
                    self.stop_tail
                        .process_tape_stop_block(&mut self.scratch[..n * 2], n);
                    if self.stop_tail.has_tail() {
                        self.stop_tail
                            .mix_tails_into(None, &mut self.scratch[..n * 2], n, master_bpm);
                    }
                }
                ActiveStopMode::Cut | ActiveStopMode::FadeOut => {
                    if self.stop_tail.has_tail() {
                        self.stop_tail
                            .mix_tails_into(None, &mut self.scratch[..n * 2], n, master_bpm);
                    }
                }
            }
        }

        for i in 0..n {
            self.peak
                .observe(self.scratch[i * 2].abs().max(self.scratch[i * 2 + 1].abs()));
        }
        mix_add_in_place(&mut deck_out[..n * 2], &self.scratch[..n * 2]);
        if self.cue {
            mix_add_in_place(&mut col_cue_out[..n * 2], &self.scratch[..n * 2]);
        }

        let seq_finished = !self.stopping && self.midi_seq.is_finished();
        if seq_finished {
            if let Some(m) = self.midi_slots[slot_idx].as_ref() {
                if m.stop_fx.is_tail_fx() {
                    self.stop_tail.trigger_tail(master_bpm, false);
                }
            }
        }

        let stop_finished = if self.stopping {
            match self.stop_fade_mode {
                ActiveStopMode::TapeStop => !self.stop_tail.is_tape_stopping(),
                _ => self.env_gain <= 1e-5,
            }
        } else {
            false
        };

        if stop_finished || seq_finished {
            if self.stop_fade_mode == ActiveStopMode::TailCrossfade {
                self.stop_tail.finish_fade_feed();
            }
            self.stop_tail.cancel_tape_stop();
            let mut flush_evs = [PluginMidiEvent::all_notes_off(0); 1];
            let dropped_pat = self.midi_seq.stop(&mut self.pending_midi_events);
            if dropped_pat.is_some() && self.pending_drop.midi_pattern.is_none() {
                self.pending_drop.midi_pattern = dropped_pat;
            }
            if let Some(m) = self.midi_slots[slot_idx].as_ref() {
                if let Some(ref plugin) = m.plugin {
                    // Deliver final All Notes Off directly so plugin stops cleanly
                    plugin.process_rt(
                        &self.midi_zero[..1],
                        &self.midi_zero[..1],
                        &mut self.midi_out_l[..1],
                        &mut self.midi_out_r[..1],
                        1,
                        transport,
                        &flush_evs,
                    );
                } else {
                    self.midi_synth.all_notes_off();
                    self.midi_sampler.all_notes_off();
                }
            }
            let _ = &mut flush_evs;
            self.pending_midi_events.clear();
            self.active_slot = None;
            self.active_is_midi = false;
            self.stopping = false;
            self.midi_stop_flushed = false;
            self.stop_fade_mode = ActiveStopMode::Cut;
            self.env_gain = 0.0;
        }
    }

    /// Render single-note MIDI Editor auditioning for an inactive MIDI slot directly into the Cue preview bus
    /// without interrupting any active audio sample or MIDI card on this lane!
    pub fn render_midi_audition_into(
        &mut self,
        transport: &PluginTransportInfo,
        frames: usize,
        cue_out: &mut [f32],
    ) {
        let Some(slot_idx) = self.audition_slot else {
            return;
        };
        if self.active_slot == Some(slot_idx) && self.active_is_midi {
            self.audition_slot = None;
            self.audition_events.clear();
            self.audition_tail_frames = 0;
            return;
        }
        let n = frames
            .min(self.midi_out_l.len())
            .min(self.midi_out_r.len())
            .min(cue_out.len() / 2);
        if n == 0 {
            return;
        }
        let Some(midi_slot) = self.midi_slots[slot_idx].as_ref() else {
            self.audition_slot = None;
            self.audition_events.clear();
            self.audition_tail_frames = 0;
            return;
        };
        if let Some(ref plugin) = midi_slot.plugin {
            plugin.process_rt(
                &self.midi_zero[..n],
                &self.midi_zero[..n],
                &mut self.midi_out_l[..n],
                &mut self.midi_out_r[..n],
                n,
                transport,
                &self.audition_events,
            );
        } else if let Some(ref sample_buf) = midi_slot.sampler_buffer {
            self.midi_sampler.process_rt(
                sample_buf,
                midi_slot.sampler_config,
                &mut self.midi_out_l[..n],
                &mut self.midi_out_r[..n],
                n,
                &self.audition_events,
            );
        } else {
            self.midi_synth.process_rt(
                midi_slot.builtin_preset,
                &mut self.midi_out_l[..n],
                &mut self.midi_out_r[..n],
                n,
                &self.audition_events,
            );
        }
        self.audition_events.clear();
        for i in 0..n {
            let l = self.midi_out_l[i];
            let r = self.midi_out_r[i];
            if l.is_finite() {
                cue_out[i * 2] += l;
            }
            if r.is_finite() {
                cue_out[i * 2 + 1] += r;
            }
        }
        self.audition_tail_frames = self.audition_tail_frames.saturating_sub(n);
        if self.audition_tail_frames == 0 {
            self.audition_slot = None;
        }
    }
}
