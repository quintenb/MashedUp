//! Real-time Stem Column Voice (one of 16 Remix Deck voices or the Headphone Cue Preview voice).
//!
//! Supports both classic single-stem loops and **multi-stem loops** (1..4 active stems playing
//! sample-accurately in sync), with per-stem harmonic rules (Drums unpitched, Bass/Melody pitched,
//! Vocals pitched + formant-preserved) and zero allocations on the CoreAudio callback thread.

use std::sync::Arc;

use crate::camelot::compute_key_sync_mode;
use crate::decoder::StereoBuffer;
use crate::dsp::{ColorFxProcessor, GainSmoother, PeakMeter};
use crate::rt_pool::{mix_add_in_place, mix_add_scaled};
use crate::types::{BeatGridData, ColorFxKind, QuantizeMode, SamplePlayMode, StemType, WarpMode};
use crate::warp::{resolve_octave_tempo_scale, LoopWarper};

/// Up to 4 `Arc<StereoBuffer>`s and 1 `Arc<BeatGridData>` returned for off-thread drop.
pub type DroppedVoiceResources = ([Option<Arc<StereoBuffer>>; 4], Option<Arc<BeatGridData>>);

/// Pre-loaded slot audio + warp parameters stored on the audio thread (up to 8 slots per column).
/// Cloning is zero-allocation (`Arc::clone` + stack `Copy` fields) so triggering never allocates on CoreAudio!
#[derive(Clone)]
pub struct LoadedSlotAudio {
    /// Per-stem stereo buffers (`[drums, bass, melody, vocals]`).
    pub stem_buffers: [Option<Arc<StereoBuffer>>; 4],
    /// Bitmask of active stems (`1 << stem.index()`).
    pub active_stem_mask: u8,
    pub beatgrid: Arc<BeatGridData>,
    pub start_beat: usize,
    pub end_beat: usize,
    pub pickup_ms: f64,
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
        let mut stem_buffers: [Option<Arc<StereoBuffer>>; 4] = [None, None, None, None];
        stem_buffers[stem.index()] = Some(buffer);
        Self {
            stem_buffers,
            active_stem_mask: stem.bit(),
            beatgrid,
            start_beat,
            end_beat,
            pickup_ms,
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

/// Real-time audio voice owning one Stem Column (e.g. Deck A -> Drums) or the Cue Preview voice.
pub struct StemVoice {
    pub stem_type: StemType,
    pub slots: [Option<LoadedSlotAudio>; 8],
    pub active_slot: Option<usize>,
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
    stem_gains: [GainSmoother; 4],

    vol_smoother: GainSmoother,
    color_fx: ColorFxProcessor,
    peak: PeakMeter,
    warpers: [LoopWarper; 4],
    scratch: Vec<f32>,
    stem_scratch: Vec<f32>,
    /// Click-free start/stop envelope (`0.0..=1.0`, ~6ms ramp).
    env_gain: f32,
    env_step: f32,
    stopping: bool,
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
        let sr = sample_rate as f32;
        Self {
            stem_type,
            slots: std::array::from_fn(|_| None),
            active_slot: None,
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
            peak: PeakMeter::new(sr),
            warpers: std::array::from_fn(|si| LoopWarper::new_for_stem(StemType::ALL[si], sample_rate)),
            scratch: vec![0.0; 4096 * 2],
            stem_scratch: vec![0.0; 4096 * 2],
            env_gain: 0.0,
            env_step: 1.0 / (0.006 * sr).max(32.0),
            stopping: false,
            pending_handoff: None,
            pending_drop: ([None, None, None, None], None),
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        let sr = sample_rate as f32;
        self.vol_smoother = GainSmoother::new(self.effective_target_gain(), sr, 6.0);
        self.color_fx.set_sample_rate(sr);
        self.peak = PeakMeter::new(sr);
        for (si, w) in self.warpers.iter_mut().enumerate() {
            w.set_output_sample_rate(sample_rate);
            let target = if (self.audible_stem_mask & (1 << si)) != 0 {
                1.0
            } else {
                0.0
            };
            self.stem_gains[si] = GainSmoother::new(target, sr, 6.0);
        }
        self.env_step = 1.0 / (0.006 * sr).max(32.0);
        if self.active_slot.is_some() && !self.stopping {
            self.env_gain = 0.0;
        }
    }

    /// Load a decoded loop into `slot_idx` (`0..8`), returning any replaced buffers/grid for off-thread drop.
    pub fn load_slot(&mut self, slot_idx: usize, audio: LoadedSlotAudio) -> DroppedVoiceResources {
        if slot_idx >= 8 {
            return (audio.stem_buffers, Some(audio.beatgrid));
        }
        match self.slots[slot_idx].replace(audio) {
            Some(old) => (old.stem_buffers, Some(old.beatgrid)),
            None => ([None, None, None, None], None),
        }
    }

    pub fn clear_slot(&mut self, slot_idx: usize) -> DroppedVoiceResources {
        if slot_idx >= 8 {
            return ([None, None, None, None], None);
        }
        if self
            .pending_handoff
            .map(|h| h.slot == slot_idx)
            .unwrap_or(false)
        {
            self.pending_handoff = None;
        }
        if self.active_slot == Some(slot_idx) {
            self.stop();
        }
        match self.slots[slot_idx].take() {
            Some(old) => (old.stem_buffers, Some(old.beatgrid)),
            None => ([None, None, None, None], None),
        }
    }

    /// Swap two slots within this same column without interrupting playback or pending handoffs.
    pub fn swap_slots_within(&mut self, slot_a: usize, slot_b: usize) {
        if slot_a >= 8 || slot_b >= 8 || slot_a == slot_b {
            return;
        }
        self.slots.swap(slot_a, slot_b);
        if self.active_slot == Some(slot_a) {
            self.active_slot = Some(slot_b);
        } else if self.active_slot == Some(slot_b) {
            self.active_slot = Some(slot_a);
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
    pub fn take_slot_for_move(&mut self, slot_idx: usize) -> Option<LoadedSlotAudio> {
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
            self.stop();
        }
        self.slots[slot_idx].take()
    }

    /// Install an optional slot coming from another lane or deck, returning any replaced resources for off-thread drop.
    pub fn put_slot_from_move(
        &mut self,
        slot_idx: usize,
        audio: Option<LoadedSlotAudio>,
    ) -> DroppedVoiceResources {
        if slot_idx >= 8 {
            return match audio {
                Some(a) => (a.stem_buffers, Some(a.beatgrid)),
                None => ([None, None, None, None], None),
            };
        }
        match std::mem::replace(&mut self.slots[slot_idx], audio) {
            Some(old) => (old.stem_buffers, Some(old.beatgrid)),
            None => ([None, None, None, None], None),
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
        let mut dropped_bufs: [Option<Arc<StereoBuffer>>; 4] = [None, None, None, None];
        let mut dropped_grid: Option<Arc<BeatGridData>> = None;

        if slot_idx >= 8 {
            return (dropped_bufs, dropped_grid);
        }
        let Some(slot) = self.slots[slot_idx].clone() else {
            return (dropped_bufs, dropped_grid);
        };

        if self.active_slot.is_none() && !self.color_fx.has_tail() {
            self.color_fx.reset();
        }
        self.pending_handoff = None;
        self.active_slot = Some(slot_idx);
        self.stopping = false;
        self.env_gain = 0.0;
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
                        self.warpers[si].trigger_loop_native_with_options(
                            buf,
                            Arc::clone(&slot.beatgrid),
                            slot.start_beat,
                            slot.end_beat,
                            slot.pickup_ms,
                            one_shot,
                            slot.start_sec,
                            slot.end_sec,
                        )
                    } else {
                        let decision = compute_key_sync_mode(
                            stem,
                            slot.camelot_str(),
                            master_camelot,
                            auto_key_sync && slot.key_sync,
                            slot.semitone_override,
                            allow_adjacent_bypass,
                        );
                        self.warpers[si].trigger_sample(
                            buf,
                            Arc::clone(&slot.beatgrid),
                            slot.start_beat,
                            slot.end_beat,
                            slot.warp_mode,
                            slot.pickup_ms,
                            decision.total_semitones,
                            decision.preserve_formants,
                            one_shot,
                            slot.warp_enabled,
                            slot.start_sec,
                            slot.end_sec,
                        )
                    };
                    dropped_bufs[si] = old_b;
                    if dropped_grid.is_none() {
                        dropped_grid = old_g;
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

        (dropped_bufs, dropped_grid)
    }

    /// Smoothly update which stems are audible on the currently playing slot (click-free 6ms ramp).
    /// Returns `true` if all requested stems were already running and synced; `false` if a re-trigger is needed.
    pub fn set_live_stem_mask(&mut self, mask: u8) -> bool {
        if self.active_slot.is_none() {
            return false;
        }
        let valid_mask = mask & 0b1111;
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
        self.pending_handoff = None;
        if self.active_slot.is_some() {
            self.stopping = true;
        }
    }

    #[inline]
    pub fn is_stopping(&self) -> bool {
        self.stopping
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

    pub fn set_color_fx(&mut self, kind: ColorFxKind) {
        self.color_fx.set_kind(kind);
    }

    pub fn color_fx(&self) -> ColorFxKind {
        self.color_fx.kind()
    }

    pub fn warper_pitch_semitones(&self, stem: StemType) -> i32 {
        self.warpers[stem.index()].pitch_semitones()
    }

    #[inline]
    pub fn has_fx_tail(&self) -> bool {
        self.color_fx.has_tail()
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

    /// Apply a sub-block sample-accurate launch delay to all running stem warpers in this voice.
    pub fn set_start_delay_frames(&mut self, delay_frames: usize) {
        if self.active_slot.is_none() || delay_frames == 0 {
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
        if self.active_slot.is_none() {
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
        for (si, w) in self.warpers.iter_mut().enumerate() {
            if (self.running_stem_mask & (1 << si)) != 0 {
                w.align_start_to_master_beat(master_beat_pos, master_bpm);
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
        if !slot.warp_enabled || (slot.start_sec.is_some() && slot.end_sec.is_some()) {
            return 1.0;
        }
        let end_clamped = slot.end_beat.max(slot.start_beat + 1);
        let nominal = slot.beatgrid.nominal_loop_bpm(slot.start_beat, end_clamped);
        resolve_octave_tempo_scale(master_bpm, nominal, 0.0)
    }

    /// Compute the vocal `pickup_ms` lead-in duration in **Master Clock beats** for `slot_idx`
    /// so the quantizer can fire early by this amount and land Beat 1 sample-accurately on the beat!
    pub fn slot_pickup_master_beats(&self, slot_idx: usize, master_bpm: f64) -> f64 {
        let Some(slot) = self.slots.get(slot_idx).and_then(|s| s.as_ref()) else {
            return 0.0;
        };
        if !slot.warp_enabled || (slot.start_sec.is_some() && slot.end_sec.is_some()) {
            return 0.0;
        }
        let pickup_sec = (slot.pickup_ms / 1000.0).clamp(0.0, 0.75);
        if pickup_sec <= 0.001 {
            return 0.0;
        }
        let start_sec = slot.beatgrid.beat_time(slot.start_beat);
        let actual_pickup_sec = (start_sec - (start_sec - pickup_sec).max(0.0)).max(0.0);
        if actual_pickup_sec <= 0.001 {
            return 0.0;
        }
        let lead_step = if slot.start_beat > 0 {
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
    /// end lands cleanly on a Master Clock beat/bar boundary (safe for `OnLoopEnd` handoff).
    /// Returns `false` for one-shots, unwarped samples, off-phase loops, or odd-length loops whose
    /// end wouldn't align with the active quantize grid.
    pub fn can_handoff_on_loop_end(
        &self,
        master_beat: f64,
        master_bpm: f64,
        quantize: QuantizeMode,
    ) -> bool {
        let Some(active_idx) = self.active_slot else {
            return false;
        };
        if self.stopping || self.slot_is_oneshot(active_idx) {
            return false;
        }
        let Some(warper) = self.primary_running_warper() else {
            return false;
        };
        if !warper.is_aligned_to_master_beat(master_beat, master_bpm) {
            return false;
        }
        let master_beats = warper.master_beats_per_loop(master_bpm);
        let align_grid = match quantize {
            QuantizeMode::Off | QuantizeMode::Beat1 => 1.0,
            QuantizeMode::Bar1 | QuantizeMode::Bar4 | QuantizeMode::Phrase => 4.0,
        };
        let rem = master_beats.rem_euclid(align_grid);
        rem < 1e-3 || (align_grid - rem) < 1e-3
    }

    /// Smoothly phase-align all running stem warpers in this voice to `master_beat_pos` (mod 1 beat).
    pub fn sync_phase_to_master_beat(&mut self, master_beat_pos: f64, master_bpm: f64) {
        if self.active_slot.is_none() || self.stopping {
            return;
        }
        for (si, w) in self.warpers.iter_mut().enumerate() {
            if (self.running_stem_mask & (1 << si)) != 0 {
                w.sync_phase_to_master_beat(master_beat_pos, master_bpm);
            }
        }
    }

    pub fn slot_is_oneshot(&self, slot_idx: usize) -> bool {
        self.slots
            .get(slot_idx)
            .and_then(|s| s.as_ref())
            .map(|s| matches!(s.play_mode, SamplePlayMode::OneShot))
            .unwrap_or(false)
    }

    pub fn slot_is_unquantized_oneshot(&self, slot_idx: usize) -> bool {
        self.slots
            .get(slot_idx)
            .and_then(|s| s.as_ref())
            .map(|s| matches!(s.play_mode, SamplePlayMode::OneShot) && !s.quantize_oneshot)
            .unwrap_or(false)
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
            if self.active_slot == Some(slot_idx) {
                let cam = slot.camelot_str();
                let ov = slot.semitone_override;
                for stem in StemType::ALL {
                    let si = stem.index();
                    if (self.running_stem_mask & stem.bit()) != 0 {
                        let d = compute_key_sync_mode(
                            stem,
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
        }
    }

    pub fn set_slot_play_mode(&mut self, slot_idx: usize, play_mode: SamplePlayMode) {
        if let Some(slot) = self.slots.get_mut(slot_idx).and_then(|s| s.as_mut()) {
            slot.play_mode = play_mode;
        }
    }

    pub fn set_slot_quantize_oneshot(&mut self, slot_idx: usize, quantize_oneshot: bool) {
        if let Some(slot) = self.slots.get_mut(slot_idx).and_then(|s| s.as_mut()) {
            slot.quantize_oneshot = quantize_oneshot;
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
            if self.active_slot == Some(slot_idx) {
                let cam = slot.camelot_str();
                let ov = slot.semitone_override;
                let ks = slot.key_sync;
                for stem in StemType::ALL {
                    let si = stem.index();
                    if (self.running_stem_mask & stem.bit()) != 0 {
                        let d = compute_key_sync_mode(
                            stem,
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

    pub fn refresh_key_sync(
        &mut self,
        master_camelot: &str,
        auto_key_sync: bool,
        allow_adjacent_bypass: bool,
    ) {
        if let Some(active) = self.active_slot {
            if let Some(slot) = &self.slots[active] {
                let cam = slot.camelot_str();
                let ov = slot.semitone_override;
                let ks = slot.key_sync;
                for stem in StemType::ALL {
                    let si = stem.index();
                    if (self.running_stem_mask & stem.bit()) != 0 {
                        let d = compute_key_sync_mode(
                            stem,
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
            self.primary_running_warper().map(|w| w.progress()).unwrap_or(0.0)
        } else {
            0.0
        }
    }

    /// Exact number of output frames until the currently playing slot finishes its loop cycle.
    pub fn frames_until_loop_end(&self, master_bpm: f64) -> Option<usize> {
        if self.active_slot.is_none() || self.stopping {
            return None;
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

    /// Drain any old `Arc` buffers/beatgrids swapped out during a mid-block split handoff for off-thread drop.
    pub fn take_pending_drop(&mut self) -> DroppedVoiceResources {
        std::mem::replace(&mut self.pending_drop, ([None, None, None, None], None))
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

    fn render_segment(
        &mut self,
        master_bpm: f64,
        frames: usize,
        deck_out: &mut [f32],
        col_cue_out: &mut [f32],
    ) {
        let is_active = self.active_slot.is_some() && self.running_stem_mask != 0;
        if !is_active {
            if !self.color_fx.has_tail() {
                self.peak.decay_frames(frames);
                return;
            }
            // Ring out Space / DubEcho tails cleanly after a stem stops
            let n = frames.min(self.scratch.len() / 2);
            for i in 0..n {
                let (l, r) = self.color_fx.process_stereo(0.0, 0.0, master_bpm);
                self.peak.observe(l.abs().max(r.abs()));
                deck_out[i * 2] += l;
                deck_out[i * 2 + 1] += r;
                if self.cue {
                    col_cue_out[i * 2] += l;
                    col_cue_out[i * 2 + 1] += r;
                }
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
        let post_fader_fx = matches!(self.color_fx.kind(), ColorFxKind::Space | ColorFxKind::DubEcho);
        let fast_gain = !self.stopping && self.env_gain >= 1.0 && self.vol_smoother.is_settled();

        if self.color_fx.is_fast_bypass() && fast_gain {
            // Ultra-fast vectorized path: settled gain + bypassed Color FX
            let gain = self.vol_smoother.current();
            if gain > 1e-6 {
                let slice = &mut self.scratch[..n * 2];
                for i in 0..n {
                    let l = slice[i * 2] * gain;
                    let r = slice[i * 2 + 1] * gain;
                    slice[i * 2] = l;
                    slice[i * 2 + 1] = r;
                    self.peak.observe(l.abs().max(r.abs()));
                }
                mix_add_in_place(&mut deck_out[..n * 2], slice);
                if self.cue {
                    mix_add_in_place(&mut col_cue_out[..n * 2], slice);
                }
            } else {
                self.peak.decay_frames(n);
            }
        } else if post_fader_fx {
            // Apply fader/envelope gain first, then block-process Color FX
            for i in 0..n {
                if self.stopping {
                    self.env_gain = (self.env_gain - self.env_step).max(0.0);
                } else if self.env_gain < 1.0 {
                    self.env_gain = (self.env_gain + self.env_step).min(1.0);
                }
                let gain = self.vol_smoother.next() * self.env_gain;
                self.scratch[i * 2] *= gain;
                self.scratch[i * 2 + 1] *= gain;
            }
            self.color_fx.process_block(&mut self.scratch[..n * 2], n, master_bpm);
            for i in 0..n {
                self.peak
                    .observe(self.scratch[i * 2].abs().max(self.scratch[i * 2 + 1].abs()));
            }
            mix_add_in_place(&mut deck_out[..n * 2], &self.scratch[..n * 2]);
            if self.cue {
                mix_add_in_place(&mut col_cue_out[..n * 2], &self.scratch[..n * 2]);
            }
        } else {
            // Pre-fader tonal/nonlinear Color FX: block-process FX, then apply fader/envelope gain
            self.color_fx.process_block(&mut self.scratch[..n * 2], n, master_bpm);
            for i in 0..n {
                if self.stopping {
                    self.env_gain = (self.env_gain - self.env_step).max(0.0);
                } else if self.env_gain < 1.0 {
                    self.env_gain = (self.env_gain + self.env_step).min(1.0);
                }
                let gain = self.vol_smoother.next() * self.env_gain;
                let l = self.scratch[i * 2] * gain;
                let r = self.scratch[i * 2 + 1] * gain;
                self.scratch[i * 2] = l;
                self.scratch[i * 2 + 1] = r;
                self.peak.observe(l.abs().max(r.abs()));
            }
            mix_add_in_place(&mut deck_out[..n * 2], &self.scratch[..n * 2]);
            if self.cue {
                mix_add_in_place(&mut col_cue_out[..n * 2], &self.scratch[..n * 2]);
            }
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

        if (self.stopping && self.env_gain <= 1e-5) || all_warpers_finished {
            self.active_slot = None;
            self.stopping = false;
            self.env_gain = 0.0;
            self.running_stem_mask = 0;
            self.audible_stem_mask = 0;
            for w in &mut self.warpers {
                w.stop();
            }
        }
    }
}
