//! Complete Tauri v2 IPC command surface connecting React UI <-> Rust Audio Engine, SQLite, Ingest & Hardware.
//!
//! Performance invariant:
//! - Every command that performs disk I/O, SQLite access, audio decoding, CoreAudio/CoreMIDI/USB
//!   enumeration, or CPU work is `async` and runs off the macOS main thread via
//!   `tauri::async_runtime::spawn_blocking` so the UI NEVER blocks or beachballs!

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use chrono::Utc;
use mashedup_audio_engine::camelot::default_root_note_for_camelot;
use mashedup_audio_engine::decoder::StereoBuffer;
use mashedup_audio_engine::engine::{
    compute_slot_waveform_peaks_with_wings, effective_beatgrid_for_loop, AudioEngine,
    SlotWaveformData, SLOT_WAVEFORM_BINS,
};
use mashedup_audio_engine::midi::{MidiBinding, MidiTarget};
use mashedup_audio_engine::midi_sampler::{SamplerConfig, SamplerPitchMode};
use mashedup_audio_engine::midi_synth::BuiltInInstrumentInfo;
use mashedup_audio_engine::plugin::{
    PluginDescriptor, PluginMidiEvent, PluginParamInfo, PluginSlotSnapshot,
};
use mashedup_audio_engine::superknob::{builtin_superknobs, SuperknobPreset};
use mashedup_audio_engine::types::{
    canonicalize_active_stems, has_pitched_stem, stems_to_mask, AudioDeviceInfo,
    AudioRoutingConfig, BeatDivision, BeatFxKind, BeatGridData, ColorFxKind, EngineTelemetry,
    LaneMode, MidiSlotMeta, QuantizeMode, RecorderFormat, SamplePlayMode, SlotKind,
    SlotStemWaveforms, StemType, StopFxKind, WarpMode, NUM_LANES, SLOTS_PER_LANE,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::db::{
    resolve_stem_file, AddLoopsToSamplePackResult, CreateMidiClipInput, CreateSamplePackInput,
    LibraryStore, LoopDto, LoopFilterQuery, LoopUpdateInput, MashupSceneDto, MashupSetDto,
    MashupSetSampleDto, MidiClipDto, NewLoopInput, PrepSlotAssignment, SamplePackDto, SectionDto,
    TrackDetailDto, TrackDto, UpdateMidiClipInput, UpdateSamplePackInput,
};
use crate::hardware::HardwareStatusDto;
use crate::ingest::{
    seed_demo_tracks, AiSelectorSettingsDto, AiSelectorSettingsInput, AiSelectorSettingsStored,
    DjayImportSummaryDto, IngestJobDto, LalalAiTestResultDto, MusicAiTestResultDto,
    OpenRouterTestResultDto, ReselectTrackResultDto, StemSeparatorSettingsDto,
    StemSeparatorSettingsInput, StemSeparatorSettingsStored, AI_SELECTOR_SETTINGS_KEY,
    DEFAULT_LALALAI_EXTRACTION_LEVEL, DEFAULT_LALALAI_SPLITTER, DEFAULT_OPENROUTER_MODEL,
    DEFAULT_STEM_BACKEND, STEM_SEPARATOR_SETTINGS_KEY,
};
use crate::library_files::{self, FolderNodeDto, LibraryRowDto, RecordingDto};
use crate::sample_clips::{self, PruneCacheReport};
use crate::sample_daw::{
    self, DawBakeResult, DawClipSourceKind, DawPreviewResult, DawSourceWaveformResult,
    SampleArrangement,
};
use crate::sample_packs::{
    self, HubPackDetailDto, HubPackSummary, PackManifest, PublishPackResultDto,
};
use crate::sample_sets::{
    self, HubSetDetailDto, HubSetSummary, PublishSampleSetOptions, PublishSetResultDto,
};
use crate::AppState;

fn err_str(e: impl std::fmt::Display) -> String {
    e.to_string()
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| format!("Background task error: {e}"))?
}

// ============================================================================
// Real-Time Engine, Transport & Sample Bank Lane Controls (lock-free / O(1) push)
// ============================================================================

#[tauri::command]
pub async fn get_telemetry(state: State<'_, AppState>) -> Result<EngineTelemetry, String> {
    let engine = Arc::clone(&state.engine);
    blocking(move || Ok(engine.telemetry())).await
}

#[tauri::command]
pub fn set_playing(state: State<'_, AppState>, playing: bool) {
    state.engine.set_playing(playing);
}

#[tauri::command]
pub fn set_master_bpm(state: State<'_, AppState>, bpm: f64) {
    state.engine.set_master_bpm(bpm);
}

#[tauri::command]
pub fn set_master_camelot(state: State<'_, AppState>, camelot: String) {
    state.engine.set_master_camelot(&camelot);
}

#[tauri::command]
pub fn set_quantize(state: State<'_, AppState>, mode: QuantizeMode) {
    state.engine.set_quantize(mode);
}

#[tauri::command]
pub fn stop_all(state: State<'_, AppState>) {
    state.engine.stop_all();
}

#[tauri::command]
pub async fn load_sample_to_slot(
    state: State<'_, AppState>,
    lane: usize,
    slot: usize,
    loop_id: String,
) -> Result<(), String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    blocking(move || {
        let meta = store.get_loop_slot_meta(&loop_id).map_err(err_str)?;
        let track_id = meta.track_id.clone();
        engine
            .load_sample_into_slot(lane, slot, meta)
            .map_err(err_str)?;
        let _ = store.touch_track(&track_id);
        Ok(())
    })
    .await
}

/// Load a track's 4 stem columns (up to 8 slots each) into 4 contiguous lanes starting at `start_lane`
/// (e.g. `0` -> Lanes 1–4, `4` -> Lanes 5–8, `8` -> Lanes 9–12, `12` -> Lanes 13–16).
#[tauri::command]
pub async fn load_track_to_lanes(
    state: State<'_, AppState>,
    start_lane: usize,
    track_id: String,
) -> Result<usize, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    blocking(move || {
        let metas = store.get_track_loop_metas(&track_id).map_err(err_str)?;
        let loaded = engine
            .load_loops_to_lanes(start_lane, true, metas)
            .map_err(err_str)?;
        let _ = store.touch_track(&track_id);
        Ok(loaded)
    })
    .await
}

#[tauri::command]
pub fn clear_slot(state: State<'_, AppState>, lane: usize, slot: usize) {
    state.engine.clear_slot(lane, slot);
}

#[tauri::command]
pub fn clear_lane(state: State<'_, AppState>, lane: usize, page: Option<usize>) -> usize {
    state.engine.clear_lane(lane, page)
}

#[tauri::command]
pub fn clear_all_lanes(state: State<'_, AppState>) -> usize {
    state.engine.clear_all_lanes()
}

#[tauri::command]
pub fn move_or_swap_slot(
    state: State<'_, AppState>,
    src_lane: usize,
    src_slot: usize,
    dst_lane: usize,
    dst_slot: usize,
) -> Result<bool, String> {
    state
        .engine
        .move_or_swap_slot(src_lane, src_slot, dst_lane, dst_slot)
        .map_err(err_str)
}

#[tauri::command]
pub fn trigger_slot(state: State<'_, AppState>, lane: usize, slot: usize) {
    state.engine.trigger_slot(lane, slot);
}

#[tauri::command]
pub fn toggle_slot(
    state: State<'_, AppState>,
    lane: usize,
    slot: usize,
    immediate: Option<bool>,
) {
    state
        .engine
        .toggle_slot(lane, slot, immediate.unwrap_or(false));
}

#[tauri::command]
pub fn stop_lane(state: State<'_, AppState>, lane: usize, immediate: Option<bool>) {
    state.engine.stop_lane(lane, immediate.unwrap_or(false));
}

#[tauri::command]
pub fn set_lane_volume(state: State<'_, AppState>, lane: usize, volume: f32) {
    state.engine.set_lane_volume(lane, volume);
}

#[tauri::command]
pub fn set_lane_filter(state: State<'_, AppState>, lane: usize, filter: f32) {
    state.engine.set_lane_filter(lane, filter);
}

#[tauri::command]
pub fn set_lane_color_fx(state: State<'_, AppState>, lane: usize, kind: ColorFxKind) {
    state.engine.set_lane_color_fx(lane, kind);
}

const SUPERKNOBS_SETTINGS_KEY: &str = "superknobs_v1";

fn load_saved_superknobs(store: &LibraryStore) -> Vec<SuperknobPreset> {
    store
        .get_setting(SUPERKNOBS_SETTINGS_KEY)
        .and_then(|json| serde_json::from_str::<Vec<SuperknobPreset>>(&json).ok())
        .unwrap_or_default()
}

fn merge_superknobs_catalog(saved: Vec<SuperknobPreset>) -> Vec<SuperknobPreset> {
    let builtins = builtin_superknobs();
    let mut saved_by_id: HashMap<String, SuperknobPreset> = saved
        .into_iter()
        .map(|p| {
            let clean = p.sanitized();
            (clean.id.clone(), clean)
        })
        .collect();

    let mut catalog: Vec<SuperknobPreset> = Vec::with_capacity(builtins.len() + saved_by_id.len());
    for factory in builtins {
        if let Some(mut override_p) = saved_by_id.remove(&factory.id) {
            override_p.builtin = true;
            catalog.push(override_p);
        } else {
            catalog.push(factory);
        }
    }
    let mut custom: Vec<SuperknobPreset> = saved_by_id
        .into_values()
        .map(|mut p| {
            p.builtin = false;
            p
        })
        .collect();
    custom.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    catalog.extend(custom);
    catalog
}

#[tauri::command]
pub async fn list_superknobs(state: State<'_, AppState>) -> Result<Vec<SuperknobPreset>, String> {
    let store = Arc::clone(&state.store);
    tauri::async_runtime::spawn_blocking(move || {
        let saved = load_saved_superknobs(&store);
        merge_superknobs_catalog(saved)
    })
    .await
    .map_err(|e| format!("Failed to list superknobs: {e}"))
}

#[tauri::command]
pub async fn set_lane_superknob(
    state: State<'_, AppState>,
    lane: usize,
    superknob_id: String,
) -> Result<(), String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    tauri::async_runtime::spawn_blocking(move || {
        let saved = load_saved_superknobs(&store);
        let catalog = merge_superknobs_catalog(saved);
        let preset = catalog
            .into_iter()
            .find(|p| p.id == superknob_id)
            .ok_or_else(|| format!("Superknob '{superknob_id}' not found"))?;
        engine.set_lane_superknob(lane, &preset);
        Ok(())
    })
    .await
    .map_err(|e| format!("Failed to set lane superknob: {e}"))?
}

#[tauri::command]
pub fn preview_superknob_live(state: State<'_, AppState>, preset: SuperknobPreset) {
    state.engine.update_superknob_live(&preset);
}

#[tauri::command]
pub async fn save_superknob(
    state: State<'_, AppState>,
    preset: SuperknobPreset,
) -> Result<Vec<SuperknobPreset>, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    tauri::async_runtime::spawn_blocking(move || {
        let mut clean = preset.sanitized();
        let is_factory = builtin_superknobs().iter().any(|b| b.id == clean.id);
        clean.builtin = is_factory;

        let mut saved = load_saved_superknobs(&store);
        if let Some(existing) = saved.iter_mut().find(|p| p.id == clean.id) {
            *existing = clean.clone();
        } else {
            saved.push(clean.clone());
        }
        let json = serde_json::to_string(&saved)
            .map_err(|e| format!("Failed to serialize superknobs: {e}"))?;
        store
            .set_setting(SUPERKNOBS_SETTINGS_KEY, &json)
            .map_err(|e| format!("Failed to save superknobs: {e}"))?;
        engine.update_superknob_live(&clean);
        Ok(merge_superknobs_catalog(saved))
    })
    .await
    .map_err(|e| format!("Failed to save superknob: {e}"))?
}

#[tauri::command]
pub async fn delete_superknob(
    state: State<'_, AppState>,
    id: String,
) -> Result<Vec<SuperknobPreset>, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    tauri::async_runtime::spawn_blocking(move || {
        let mut saved = load_saved_superknobs(&store);
        saved.retain(|p| p.id != id);
        let json = serde_json::to_string(&saved)
            .map_err(|e| format!("Failed to serialize superknobs: {e}"))?;
        store
            .set_setting(SUPERKNOBS_SETTINGS_KEY, &json)
            .map_err(|e| format!("Failed to save superknobs: {e}"))?;

        if let Some(factory) = builtin_superknobs().into_iter().find(|b| b.id == id) {
            // Resetting a customized factory Superknob back to factory defaults
            engine.update_superknob_live(&factory);
        } else {
            // Deleting a custom Superknob reverts any lanes using it back to classic Color FX
            engine.clear_superknob_id(&id);
        }
        Ok(merge_superknobs_catalog(saved))
    })
    .await
    .map_err(|e| format!("Failed to delete superknob: {e}"))?
}

#[tauri::command]
pub fn set_lane_mute(state: State<'_, AppState>, lane: usize, muted: bool) {
    state.engine.set_lane_mute(lane, muted);
}

#[tauri::command]
pub fn set_lane_cue(state: State<'_, AppState>, lane: usize, cue: bool) {
    state.engine.set_lane_cue(lane, cue);
}

#[tauri::command]
pub fn set_lane_label(state: State<'_, AppState>, lane: usize, label: Option<String>) {
    state.engine.set_lane_label(lane, label);
}

#[tauri::command]
pub fn set_slot_warp_mode(state: State<'_, AppState>, lane: usize, slot: usize, mode: WarpMode) {
    state.engine.set_slot_warp_mode(lane, slot, mode);
}

#[tauri::command]
pub fn set_slot_semitone_override(
    state: State<'_, AppState>,
    lane: usize,
    slot: usize,
    semitones: i32,
) {
    state
        .engine
        .set_slot_semitone_override(lane, slot, semitones);
}

#[tauri::command]
pub fn set_slot_key_sync(state: State<'_, AppState>, lane: usize, slot: usize, key_sync: bool) {
    state.engine.set_slot_key_sync(lane, slot, key_sync);
}

#[tauri::command]
pub fn set_slot_play_mode(
    state: State<'_, AppState>,
    lane: usize,
    slot: usize,
    play_mode: SamplePlayMode,
) {
    state.engine.set_slot_play_mode(lane, slot, play_mode);
}

#[tauri::command]
pub fn set_slot_quantize_oneshot(
    state: State<'_, AppState>,
    lane: usize,
    slot: usize,
    quantize_oneshot: bool,
) {
    state
        .engine
        .set_slot_quantize_oneshot(lane, slot, quantize_oneshot);
}

#[tauri::command]
pub fn set_slot_warp_enabled(
    state: State<'_, AppState>,
    lane: usize,
    slot: usize,
    warp_enabled: bool,
) {
    state.engine.set_slot_warp_enabled(lane, slot, warp_enabled);
}

#[tauri::command]
pub fn set_slot_stop_fx(
    state: State<'_, AppState>,
    lane: usize,
    slot: usize,
    stop_fx: StopFxKind,
    stop_fx_beats: f32,
    stop_fx_decay: f32,
) {
    state
        .engine
        .set_slot_stop_fx(lane, slot, stop_fx, stop_fx_beats, stop_fx_decay);
}

#[tauri::command]
pub async fn set_slot_active_stems(
    state: State<'_, AppState>,
    lane: usize,
    slot: usize,
    active_stems: Vec<StemType>,
) -> Result<Vec<StemType>, String> {
    let engine = Arc::clone(&state.engine);
    blocking(move || {
        engine
            .set_slot_active_stems(lane, slot, active_stems)
            .map_err(err_str)
    })
    .await
}

#[tauri::command]
pub fn set_fx_unit_enabled(state: State<'_, AppState>, unit: usize, enabled: bool) {
    state.engine.set_fx_unit_enabled(unit, enabled);
}

#[tauri::command]
pub fn set_fx_unit_kind(state: State<'_, AppState>, unit: usize, kind: BeatFxKind) {
    state.engine.set_fx_unit_kind(unit, kind);
}

#[tauri::command]
pub fn set_fx_unit_wet(state: State<'_, AppState>, unit: usize, wet: f32) {
    state.engine.set_fx_unit_wet(unit, wet);
}

#[tauri::command]
pub fn set_fx_unit_param(state: State<'_, AppState>, unit: usize, param: f32) {
    state.engine.set_fx_unit_param(unit, param);
}

#[tauri::command]
pub fn set_fx_unit_beat_div(state: State<'_, AppState>, unit: usize, beat_div: BeatDivision) {
    state.engine.set_fx_unit_beat_div(unit, beat_div);
}

#[tauri::command]
pub fn set_fx_unit_routing(state: State<'_, AppState>, unit: usize, lane_mask: u16, master: bool) {
    state.engine.set_fx_unit_routing(unit, lane_mask, master);
}

#[tauri::command]
pub async fn start_cue_preview(
    state: State<'_, AppState>,
    loop_id: String,
    preload_all_stems: Option<bool>,
    sync_to_master: Option<bool>,
) -> Result<(), String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let preload = preload_all_stems.unwrap_or(false);
    let sync = sync_to_master.unwrap_or(true);
    blocking(move || {
        let meta = store.get_loop_slot_meta(&loop_id).map_err(err_str)?;
        let track_id = meta.track_id.clone();
        engine.start_cue_preview(meta, preload, sync).map_err(err_str)?;
        let _ = store.touch_track(&track_id);
        Ok(())
    })
    .await
}

#[tauri::command]
pub fn set_cue_preview_stems(state: State<'_, AppState>, active_stems: Vec<StemType>) -> bool {
    state.engine.set_cue_preview_stems(&active_stems)
}

#[tauri::command]
pub fn stop_cue_preview(state: State<'_, AppState>, allow_outro: Option<bool>) {
    if allow_outro.unwrap_or(false) {
        state.engine.stop_cue_preview_with_outro();
    } else {
        state.engine.stop_cue_preview();
    }
}

/// Decode all available separated stem buffers for a track in parallel via `AudioBufferCache`
/// so Prep whole-track playback supports live 6ms per-stem checkbox mute/unmute!
fn decode_track_stem_buffers(
    store: &crate::db::LibraryStore,
    engine: &AudioEngine,
    track_id: &str,
) -> Result<Option<[Option<Arc<StereoBuffer>>; 3]>, String> {
    let (stems_dir_opt, _) = store.get_track_stems_info(track_id).map_err(err_str)?;
    let Some(stems_dir) = stems_dir_opt else {
        return Ok(None);
    };
    let dir_path = Path::new(&stems_dir);
    let mut paths: [Option<PathBuf>; 3] = [None, None, None];
    for st in StemType::ALL {
        if let Ok(p) = resolve_stem_file(dir_path, st) {
            paths[st.index()] = Some(p);
        }
    }
    if paths.iter().all(|p| p.is_none()) {
        return Ok(None);
    }
    let cache = engine.buffer_cache();
    let decoded: [Option<Arc<StereoBuffer>>; 3] = std::thread::scope(|s| {
        let handles: Vec<_> = paths
            .iter()
            .map(|p_opt| {
                let c = &cache;
                s.spawn(move || p_opt.as_ref().and_then(|p| c.get_or_decode(p).ok()))
            })
            .collect();
        let mut it = handles.into_iter().map(|h| h.join().ok().flatten());
        [
            it.next().unwrap_or(None),
            it.next().unwrap_or(None),
            it.next().unwrap_or(None),
        ]
    });
    if decoded.iter().any(|b| b.is_some()) {
        Ok(Some(decoded))
    } else {
        Ok(None)
    }
}

/// Decode the full-track audio buffer for Prep whole-track preview:
/// - Prefers the cached original audio file when present and outside `stems_dir`.
/// - Falls back to summing the 3 cached stems in parallel (e.g. demo tracks or moved source files).
fn decode_full_track_buffer(
    store: &crate::db::LibraryStore,
    engine: &AudioEngine,
    track_id: &str,
) -> Result<Arc<StereoBuffer>, String> {
    let detail = store.get_track_detail(track_id).map_err(err_str)?;
    let cache = engine.buffer_cache();
    let file_path = PathBuf::from(&detail.track.file_path);

    let is_inside_stems = detail
        .track
        .stems_dir
        .as_deref()
        .map(|sd| file_path.starts_with(Path::new(sd)))
        .unwrap_or(false);

    if file_path.is_file() && !is_inside_stems {
        if let Ok(buf) = cache.get_or_decode(&file_path) {
            return Ok(buf);
        }
    }

    // Sum available stems (reusing AudioBufferCache so already-warmed stems cost ~0ms decode!)
    if let Some(stems_dir) = detail.track.stems_dir.as_deref() {
        let dir_path = Path::new(stems_dir);
        let stem_paths: Vec<PathBuf> = StemType::ALL
            .into_iter()
            .filter_map(|st| resolve_stem_file(dir_path, st).ok())
            .collect();
        let buffers: Vec<Arc<StereoBuffer>> = std::thread::scope(|s| {
            let handles: Vec<_> = stem_paths
                .iter()
                .map(|p| {
                    let c = &cache;
                    s.spawn(move || c.get_or_decode(p).ok())
                })
                .collect();
            handles
                .into_iter()
                .filter_map(|h| h.join().ok().flatten())
                .collect()
        });
        if !buffers.is_empty() {
            if buffers.len() == 1 {
                return Ok(Arc::clone(&buffers[0]));
            }
            let sr = buffers[0].sample_rate;
            let max_len = buffers.iter().map(|b| b.samples.len()).max().unwrap_or(0);
            let mut mixed = vec![0.0_f32; max_len];
            for buf in &buffers {
                for (dst, &src) in mixed.iter_mut().zip(buf.samples.iter()) {
                    *dst += src;
                }
            }
            // Gentle normalize only if peaks exceed 0.98
            let peak = mixed.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
            if peak > 0.98 {
                let scale = 0.96 / peak;
                for s in &mut mixed {
                    *s *= scale;
                }
            }
            return Ok(Arc::new(StereoBuffer::new(mixed, sr)));
        }
    }

    if file_path.is_file() {
        return cache.get_or_decode(&file_path).map_err(err_str);
    }

    Err(format!(
        "No playable audio file or stems found for track {}",
        detail.track.title
    ))
}

#[tauri::command]
pub async fn play_track_preview(
    state: State<'_, AppState>,
    track_id: String,
    start_sec: Option<f64>,
    active_stems: Option<Vec<StemType>>,
) -> Result<(), String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    blocking(move || {
        let _ = store.touch_track(&track_id);
        if engine.is_track_preview_loaded(&track_id) {
            if let Some(stems) = active_stems.as_deref() {
                engine.set_track_preview_stems(stems);
            }
            if let Some(pos) = start_sec {
                engine.seek_track_preview(pos);
            }
            engine.set_track_preview_playing(true);
            return Ok(());
        }
        let req_gen = engine.begin_track_preview_request();
        if let Some(stems) = decode_track_stem_buffers(&store, &engine, &track_id)? {
            let mask_stems = active_stems.unwrap_or_else(|| StemType::ALL.to_vec());
            engine.load_track_preview_stems_if_current(
                req_gen,
                track_id,
                stems,
                &mask_stems,
                start_sec.unwrap_or(0.0),
                true,
            );
            return Ok(());
        }
        let buf = decode_full_track_buffer(&store, &engine, &track_id)?;
        engine.load_track_preview_if_current(req_gen, track_id, buf, start_sec.unwrap_or(0.0), true);
        Ok(())
    })
    .await
}

#[tauri::command]
pub fn set_track_preview_stems(state: State<'_, AppState>, active_stems: Vec<StemType>) {
    state.engine.set_track_preview_stems(&active_stems);
}

#[tauri::command]
pub fn pause_track_preview(state: State<'_, AppState>) {
    state.engine.set_track_preview_playing(false);
}

#[tauri::command]
pub async fn seek_track_preview(
    state: State<'_, AppState>,
    track_id: String,
    position_sec: f64,
    active_stems: Option<Vec<StemType>>,
) -> Result<(), String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    blocking(move || {
        if engine.is_track_preview_loaded(&track_id) {
            if let Some(stems) = active_stems.as_deref() {
                engine.set_track_preview_stems(stems);
            }
            engine.seek_track_preview(position_sec);
            return Ok(());
        }
        let req_gen = engine.begin_track_preview_request();
        if let Some(stems) = decode_track_stem_buffers(&store, &engine, &track_id)? {
            let mask_stems = active_stems.unwrap_or_else(|| StemType::ALL.to_vec());
            engine.load_track_preview_stems_if_current(
                req_gen,
                track_id,
                stems,
                &mask_stems,
                position_sec,
                false,
            );
            return Ok(());
        }
        let buf = decode_full_track_buffer(&store, &engine, &track_id)?;
        engine.load_track_preview_if_current(req_gen, track_id, buf, position_sec, false);
        Ok(())
    })
    .await
}

#[tauri::command]
pub fn stop_track_preview(state: State<'_, AppState>) {
    state.engine.stop_track_preview();
}

/// Audition any local audio file directly from "My Files" (even before AI stem separation).
#[tauri::command]
pub async fn play_file_preview(
    state: State<'_, AppState>,
    file_path: String,
    start_sec: Option<f64>,
) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    blocking(move || {
        if engine.is_track_preview_loaded(&file_path) {
            if let Some(pos) = start_sec {
                engine.seek_track_preview(pos);
            }
            engine.set_track_preview_playing(true);
            return Ok(());
        }
        let req_gen = engine.begin_track_preview_request();
        let path = PathBuf::from(&file_path);
        if !path.is_file() {
            return Err(format!("Audio file not found: {file_path}"));
        }
        let buf = engine
            .buffer_cache()
            .get_or_decode(&path)
            .map_err(err_str)?;
        engine.load_track_preview_if_current(
            req_gen,
            file_path,
            buf,
            start_sec.unwrap_or(0.0),
            true,
        );
        Ok(())
    })
    .await
}

// ============================================================================
// Live Set Master WAV / FLAC Recorder & CoreAudio Multi-Channel Routing
// ============================================================================

pub const RECORDER_FORMAT_SETTINGS_KEY: &str = "recorder_format_v1";

pub fn load_recorder_format(store: &LibraryStore) -> RecorderFormat {
    store
        .get_setting(RECORDER_FORMAT_SETTINGS_KEY)
        .and_then(|raw| serde_json::from_str::<RecorderFormat>(&raw).ok())
        .unwrap_or_default()
}

#[tauri::command]
pub async fn get_recording_format(state: State<'_, AppState>) -> Result<RecorderFormat, String> {
    let store = Arc::clone(&state.store);
    blocking(move || Ok(load_recorder_format(&store))).await
}

#[tauri::command]
pub async fn set_recording_format(
    state: State<'_, AppState>,
    format: RecorderFormat,
) -> Result<RecorderFormat, String> {
    let store = Arc::clone(&state.store);
    blocking(move || {
        let json = serde_json::to_string(&format).map_err(err_str)?;
        store
            .set_setting(RECORDER_FORMAT_SETTINGS_KEY, &json)
            .map_err(err_str)?;
        Ok(format)
    })
    .await
}

#[tauri::command]
pub async fn start_recording(
    state: State<'_, AppState>,
    app: AppHandle,
    format: Option<RecorderFormat>,
) -> Result<String, String> {
    let engine = Arc::clone(&state.engine);
    let store = Arc::clone(&state.store);
    let recordings_dir = state.recordings_dir.clone();
    blocking(move || {
        let resolved_format = format.unwrap_or_else(|| load_recorder_format(&store));
        let ext = match resolved_format {
            RecorderFormat::Wav => "wav",
            RecorderFormat::Flac => "flac",
        };
        let stamp = Utc::now().format("%Y%m%d_%H%M%S");
        let out_path = recordings_dir.join(format!("mashedup_set_{stamp}.{ext}"));
        let res = engine
            .start_recording(out_path, resolved_format)
            .map_err(err_str)?;
        let _ = app.emit("mashedup://recordings-updated", true);
        Ok(res)
    })
    .await
}

#[tauri::command]
pub async fn stop_recording(
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<Option<String>, String> {
    let engine = Arc::clone(&state.engine);
    blocking(move || {
        let saved = engine.stop_recording().map_err(err_str)?;
        let _ = app.emit("mashedup://recordings-updated", true);
        Ok(saved)
    })
    .await
}

#[tauri::command]
pub async fn list_recordings(state: State<'_, AppState>) -> Result<Vec<RecordingDto>, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let art_dir = state.artwork_cache_dir.clone();
    let rec_dir = state.recordings_dir.clone();
    blocking(move || {
        let tel = engine.telemetry();
        let active = if tel.recording {
            tel.recording_path
                .as_deref()
                .map(|p| (p, tel.recording_sec))
        } else {
            None
        };
        library_files::list_recordings(&store, &art_dir, &rec_dir, active).map_err(err_str)
    })
    .await
}

#[tauri::command]
pub async fn rename_recording(
    state: State<'_, AppState>,
    app: AppHandle,
    file_path: String,
    new_name: String,
) -> Result<RecordingDto, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let art_dir = state.artwork_cache_dir.clone();
    let rec_dir = state.recordings_dir.clone();
    blocking(move || {
        let tel = engine.telemetry();
        let active = if tel.recording {
            tel.recording_path.as_deref()
        } else {
            None
        };
        if engine.is_track_preview_loaded(&file_path) {
            engine.stop_track_preview();
        }
        let updated = library_files::rename_recording(
            &store,
            &art_dir,
            &rec_dir,
            &file_path,
            &new_name,
            active,
        )
        .map_err(err_str)?;
        let _ = app.emit("mashedup://recordings-updated", true);
        let _ = app.emit("mashedup://library-updated", true);
        Ok(updated)
    })
    .await
}

#[tauri::command]
pub async fn delete_recording(
    state: State<'_, AppState>,
    app: AppHandle,
    file_path: String,
) -> Result<(), String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let rec_dir = state.recordings_dir.clone();
    blocking(move || {
        let tel = engine.telemetry();
        let active = if tel.recording {
            tel.recording_path.as_deref()
        } else {
            None
        };
        if engine.is_track_preview_loaded(&file_path) {
            engine.stop_track_preview();
        }
        library_files::delete_recording(&store, &rec_dir, &file_path, active).map_err(err_str)?;
        let _ = app.emit("mashedup://recordings-updated", true);
        let _ = app.emit("mashedup://library-updated", true);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn reveal_in_finder(
    state: State<'_, AppState>,
    path: Option<String>,
) -> Result<(), String> {
    let rec_dir = state.recordings_dir.clone();
    blocking(move || {
        let target = match path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(p) => {
                let pb = PathBuf::from(p);
                if !pb.exists() {
                    return Err(format!("Path does not exist: {p}"));
                }
                (pb, true)
            }
            None => {
                let _ = std::fs::create_dir_all(&rec_dir);
                (rec_dir, false)
            }
        };

        #[cfg(target_os = "macos")]
        {
            let mut cmd = std::process::Command::new("open");
            if target.1 && target.0.is_file() {
                cmd.arg("-R");
            }
            cmd.arg(&target.0);
            let status = cmd.status().map_err(err_str)?;
            if !status.success() {
                return Err("Failed to open Finder".to_string());
            }
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = target;
            Err("Reveal in Finder is only supported on macOS".to_string())
        }
    })
    .await
}

#[tauri::command]
pub async fn list_audio_devices() -> Result<Vec<AudioDeviceInfo>, String> {
    blocking(|| Ok(AudioEngine::list_output_devices())).await
}

#[tauri::command]
pub async fn get_audio_routing(state: State<'_, AppState>) -> Result<AudioRoutingConfig, String> {
    let engine = Arc::clone(&state.engine);
    blocking(move || Ok(engine.routing_config())).await
}

#[tauri::command]
pub async fn set_audio_routing(
    state: State<'_, AppState>,
    routing: AudioRoutingConfig,
) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    let store = Arc::clone(&state.store);
    blocking(move || {
        engine.set_routing(routing).map_err(err_str)?;
        let effective = engine.routing_config();
        if let Ok(json) = serde_json::to_string(&effective) {
            let _ = store.set_setting("audio_routing_v1", &json);
        }
        Ok(())
    })
    .await
}

// ============================================================================
// Global Mashup Scenes & Mashup Sets Persistence
// ============================================================================

#[tauri::command]
pub fn get_scenes(state: State<'_, AppState>) -> Vec<MashupSceneDto> {
    state.scenes.lock().unwrap().clone()
}

#[tauri::command]
pub fn capture_scene(
    state: State<'_, AppState>,
    app: AppHandle,
    index: usize,
    name: Option<String>,
) -> Result<Vec<MashupSceneDto>, String> {
    let active = state.engine.capture_active_scene();
    let mut guard = state.scenes.lock().unwrap();
    let sc = guard
        .get_mut(index)
        .ok_or_else(|| format!("Invalid scene index {index}"))?;
    sc.active_slots = active;
    if let Some(n) = name.filter(|s| !s.trim().is_empty()) {
        sc.name = n;
    }
    let out = guard.clone();
    let _ = app.emit("mashedup://scenes-updated", &out);
    Ok(out)
}

#[tauri::command]
pub fn trigger_scene(state: State<'_, AppState>, index: usize) -> Result<(), String> {
    let guard = state.scenes.lock().unwrap();
    let sc = guard
        .get(index)
        .ok_or_else(|| format!("Invalid scene index {index}"))?;
    state.engine.trigger_scene(&sc.active_slots);
    Ok(())
}

#[tauri::command]
pub fn rename_scene(
    state: State<'_, AppState>,
    index: usize,
    name: String,
) -> Result<Vec<MashupSceneDto>, String> {
    let mut guard = state.scenes.lock().unwrap();
    let sc = guard
        .get_mut(index)
        .ok_or_else(|| format!("Invalid scene index {index}"))?;
    sc.name = name;
    Ok(guard.clone())
}

#[tauri::command]
pub async fn list_mashup_sets(state: State<'_, AppState>) -> Result<Vec<MashupSetDto>, String> {
    let store = Arc::clone(&state.store);
    blocking(move || store.list_mashup_sets().map_err(err_str)).await
}

#[tauri::command]
pub async fn get_mashup_set_samples(
    state: State<'_, AppState>,
    set_id: String,
    master_camelot: Option<String>,
) -> Result<Vec<MashupSetSampleDto>, String> {
    let store = Arc::clone(&state.store);
    blocking(move || {
        store
            .get_mashup_set_samples(&set_id, master_camelot.as_deref())
            .map_err(err_str)
    })
    .await
}

#[tauri::command]
pub async fn save_mashup_set(
    state: State<'_, AppState>,
    name: String,
    set_id: Option<String>,
) -> Result<MashupSetDto, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let scenes = Arc::clone(&state.scenes);
    blocking(move || {
        let tel = engine.telemetry();
        let lanes_state: Vec<Vec<Option<String>>> = tel
            .lanes
            .iter()
            .map(|l| {
                l.slots
                    .iter()
                    .map(|s| {
                        if s.slot_kind == SlotKind::Midi {
                            s.midi_clip_id.as_ref().map(|cid| format!("midi:{cid}"))
                        } else {
                            s.loop_id.clone()
                        }
                    })
                    .collect()
            })
            .collect();

        let resolved_id = set_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("set_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));

        let set = MashupSetDto {
            id: resolved_id.clone(),
            name: if name.trim().is_empty() {
                "Untitled Sample Set".into()
            } else {
                name.trim().to_string()
            },
            master_bpm: tel.master_bpm,
            master_camelot: tel.master_camelot,
            lanes_state: serde_json::to_value(lanes_state).map_err(err_str)?,
            scenes: scenes.lock().unwrap().clone(),
            updated_at: Utc::now().to_rfc3339(),
            author: String::new(),
            description: String::new(),
            tags: Vec::new(),
            accent_color: None,
            source_kind: "local".into(),
            source_url: None,
            published_set_id: None,
            published_url: None,
            published_at: None,
            has_publish_token: false,
        };
        store.save_mashup_set(&set).map_err(err_str)?;
        let reloaded = store
            .get_mashup_set(&resolved_id)
            .map_err(err_str)?
            .unwrap_or(set);
        Ok(reloaded)
    })
    .await
}

#[tauri::command]
pub async fn rename_mashup_set(
    state: State<'_, AppState>,
    set_id: String,
    name: String,
) -> Result<MashupSetDto, String> {
    let store = Arc::clone(&state.store);
    blocking(move || {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("Sample Set name cannot be empty".into());
        }
        store
            .rename_mashup_set(&set_id, trimmed)
            .map_err(err_str)?
            .ok_or_else(|| format!("Sample Set not found: {set_id}"))
    })
    .await
}

#[tauri::command]
pub async fn load_mashup_set(
    state: State<'_, AppState>,
    app: AppHandle,
    set_id: String,
) -> Result<MashupSetDto, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let scenes = Arc::clone(&state.scenes);
    blocking(move || {
        let sets = store.list_mashup_sets().map_err(err_str)?;
        let set = sets
            .into_iter()
            .find(|s| s.id == set_id)
            .ok_or_else(|| format!("Sample Set not found: {set_id}"))?;

        engine.stop_all();
        engine.clear_all_lanes();

        // Accept both flat 16×8 format and legacy 4×4×8 deck format!
        let flat_lanes: Option<Vec<Vec<Option<String>>>> =
            if let Ok(flat) = serde_json::from_value::<Vec<Vec<Option<String>>>>(set.lanes_state.clone()) {
                Some(flat)
            } else if let Ok(legacy_decks) =
                serde_json::from_value::<Vec<Vec<Vec<Option<String>>>>>(set.lanes_state.clone())
            {
                let mut flattened = Vec::with_capacity(NUM_LANES);
                for d in legacy_decks.into_iter().take(4) {
                    for c in d.into_iter().take(4) {
                        flattened.push(c);
                    }
                }
                Some(flattened)
            } else {
                None
            };

        if let Some(lanes_loops) = flat_lanes {
            let mut touched_tracks = std::collections::HashSet::new();
            for (lane, lane_slots) in lanes_loops.iter().take(NUM_LANES).enumerate() {
                for (slot, lid_opt) in lane_slots.iter().take(SLOTS_PER_LANE).enumerate() {
                    if let Some(lid) = lid_opt.as_ref() {
                        if let Some(clip_id) = lid.strip_prefix("midi:") {
                            if let Ok(Some(clip)) = store.get_midi_clip(clip_id) {
                                let meta = hydrate_midi_slot_meta(&store, &engine, &clip);
                                let _ = engine.load_midi_into_slot(lane, slot, meta);
                            }
                        } else if let Ok(meta) = store.get_loop_slot_meta(lid) {
                            let tid = meta.track_id.clone();
                            if engine.load_sample_into_slot(lane, slot, meta).is_ok()
                                && touched_tracks.insert(tid.clone())
                            {
                                let _ = store.touch_track(&tid);
                            }
                        }
                    }
                }
            }
        }

        engine.set_master_bpm(set.master_bpm);
        engine.set_master_camelot(&set.master_camelot);

        if !set.scenes.is_empty() {
            *scenes.lock().unwrap() = set.scenes.clone();
            let _ = app.emit("mashedup://scenes-updated", &set.scenes);
        }

        Ok(set)
    })
    .await
}

#[tauri::command]
pub async fn delete_mashup_set(state: State<'_, AppState>, set_id: String) -> Result<(), String> {
    let store = Arc::clone(&state.store);
    blocking(move || store.delete_mashup_set(&set_id).map_err(err_str)).await
}

// ============================================================================
// Library, FTS5 Search, Background Ingest & Prep/Loop Editor
// ============================================================================

#[tauri::command]
pub async fn list_tracks(state: State<'_, AppState>) -> Result<Vec<TrackDto>, String> {
    let store = Arc::clone(&state.store);
    let art_dir = state.artwork_cache_dir.clone();
    blocking(move || {
        let mut tracks = store.list_tracks().map_err(err_str)?;
        library_files::ensure_tracks_artwork_cached(&store, &art_dir, &mut tracks);
        Ok(tracks)
    })
    .await
}

// ============================================================================
// djay Pro-style "My Files" Folder Browser, Album Artwork & Color Tags
// ============================================================================

#[tauri::command]
pub async fn list_library_folders(state: State<'_, AppState>) -> Result<Vec<FolderNodeDto>, String> {
    let store = Arc::clone(&state.store);
    blocking(move || library_files::list_library_folders(&store).map_err(err_str)).await
}

#[tauri::command]
pub async fn add_library_folder(
    state: State<'_, AppState>,
    path: String,
) -> Result<Vec<FolderNodeDto>, String> {
    let store = Arc::clone(&state.store);
    blocking(move || library_files::add_library_folder(&store, &path).map_err(err_str)).await
}

#[tauri::command]
pub async fn remove_library_folder(
    state: State<'_, AppState>,
    path: String,
) -> Result<Vec<FolderNodeDto>, String> {
    let store = Arc::clone(&state.store);
    blocking(move || library_files::remove_library_folder(&store, &path).map_err(err_str)).await
}

#[tauri::command]
pub async fn list_subfolders(path: String) -> Result<Vec<FolderNodeDto>, String> {
    blocking(move || library_files::list_subfolders(&path).map_err(err_str)).await
}

#[tauri::command]
pub async fn scan_folder_tracks(
    state: State<'_, AppState>,
    folder_path: String,
    recursive: Option<bool>,
) -> Result<Vec<LibraryRowDto>, String> {
    let store = Arc::clone(&state.store);
    let art_dir = state.artwork_cache_dir.clone();
    let rec = recursive.unwrap_or(true);
    blocking(move || {
        library_files::scan_folder_tracks(&store, &art_dir, &folder_path, rec).map_err(err_str)
    })
    .await
}

#[tauri::command]
pub async fn list_library_rows(state: State<'_, AppState>) -> Result<Vec<LibraryRowDto>, String> {
    let store = Arc::clone(&state.store);
    let art_dir = state.artwork_cache_dir.clone();
    blocking(move || library_files::list_library_rows(&store, &art_dir).map_err(err_str)).await
}

#[tauri::command]
pub async fn list_recent_library_rows(
    state: State<'_, AppState>,
    limit: Option<usize>,
) -> Result<Vec<LibraryRowDto>, String> {
    let store = Arc::clone(&state.store);
    let art_dir = state.artwork_cache_dir.clone();
    let cap = limit.unwrap_or(30).clamp(1, 200);
    blocking(move || library_files::list_recent_library_rows(&store, &art_dir, cap).map_err(err_str))
        .await
}

#[tauri::command]
pub async fn list_pack_library_rows(
    state: State<'_, AppState>,
    pack_id: String,
) -> Result<Vec<LibraryRowDto>, String> {
    let store = Arc::clone(&state.store);
    let art_dir = state.artwork_cache_dir.clone();
    blocking(move || {
        library_files::list_pack_library_rows(&store, &art_dir, &pack_id).map_err(err_str)
    })
    .await
}

#[tauri::command]
pub async fn set_track_color(
    state: State<'_, AppState>,
    file_path: String,
    color: Option<String>,
) -> Result<(), String> {
    let store = Arc::clone(&state.store);
    blocking(move || store.set_track_color(&file_path, color.as_deref()).map_err(err_str)).await
}

#[tauri::command]
pub async fn get_track_detail(
    state: State<'_, AppState>,
    track_id: String,
) -> Result<TrackDetailDto, String> {
    let store = Arc::clone(&state.store);
    blocking(move || store.get_track_detail(&track_id).map_err(err_str)).await
}

#[tauri::command]
pub async fn query_loops(
    state: State<'_, AppState>,
    query: LoopFilterQuery,
) -> Result<Vec<LoopDto>, String> {
    let store = Arc::clone(&state.store);
    blocking(move || store.query_loops(&query).map_err(err_str)).await
}

#[tauri::command]
pub async fn delete_track(state: State<'_, AppState>, track_id: String) -> Result<(), String> {
    let store = Arc::clone(&state.store);
    let stems_root = state.stems_cache_dir.clone();
    let sample_clips_dir = state.sample_clips_dir.clone();
    blocking(move || {
        let stems_dir_opt = store.get_track_stems_dir(&track_id).ok().flatten();
        let loop_ids = store.get_track_loop_ids(&track_id).unwrap_or_default();
        store.delete_track(&track_id).map_err(err_str)?;
        sample_clips::delete_sample_clips(&sample_clips_dir, &loop_ids);
        let candidate = stems_dir_opt
            .map(PathBuf::from)
            .unwrap_or_else(|| stems_root.join(&track_id));
        if candidate.starts_with(&stems_root) && candidate.is_dir() {
            let _ = std::fs::remove_dir_all(&candidate);
        }
        Ok(())
    })
    .await
}

fn path_is_inside_dir(path: &Path, dir: &Path) -> bool {
    if path.starts_with(dir) {
        return true;
    }
    if let (Ok(c_path), Ok(c_dir)) = (std::fs::canonicalize(path), std::fs::canonicalize(dir)) {
        return c_path.starts_with(&c_dir);
    }
    false
}

fn is_imported_set_or_clip_path(
    store: &crate::db::LibraryStore,
    sample_clips_dir: &Path,
    file_path: &str,
) -> Result<bool, String> {
    let is_clip_path = file_path.starts_with("set://")
        || path_is_inside_dir(Path::new(file_path), sample_clips_dir);
    let existing = store.find_track_by_file_path(file_path).map_err(err_str)?;
    Ok(match existing {
        Some((id, stems_dir)) => id.starts_with("set_") || (is_clip_path && stems_dir.is_none()),
        None => is_clip_path,
    })
}

const IMPORTED_SET_PREPARE_ERR: &str = "Imported Sample Set tracks only contain compact sample clips rather than full-song audio. Edit individual samples in the Sample Editor instead of full-song Prepare Mode.";

#[tauri::command]
pub async fn enqueue_ingest(
    state: State<'_, AppState>,
    app: AppHandle,
    paths: Vec<String>,
    force_stems: Option<bool>,
    backend_override: Option<String>,
    quick_mode: Option<bool>,
) -> Result<Vec<IngestJobDto>, String> {
    let store = Arc::clone(&state.store);
    let ingest = Arc::clone(&state.ingest);
    let sample_clips_dir = state.sample_clips_dir.clone();
    let force = force_stems.unwrap_or(false);
    let quick = quick_mode.unwrap_or(false);
    let cleaned_override = backend_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalize_stem_backend);
    blocking(move || {
        let mut allowed_paths = Vec::with_capacity(paths.len());
        let mut skipped_set_clip = false;
        for p in paths {
            if is_imported_set_or_clip_path(&store, &sample_clips_dir, &p)? {
                skipped_set_clip = true;
            } else {
                allowed_paths.push(p);
            }
        }
        if allowed_paths.is_empty() && skipped_set_clip {
            return Err(IMPORTED_SET_PREPARE_ERR.to_string());
        }
        Ok(ingest.enqueue_with_options(allowed_paths, force, cleaned_override, quick, app))
    })
    .await
}

#[tauri::command]
pub fn get_ingest_jobs(state: State<'_, AppState>) -> Vec<IngestJobDto> {
    state.ingest.list_jobs()
}

#[tauri::command]
pub fn get_ingest_runtime_status(
    state: State<'_, AppState>,
) -> crate::runtime::IngestRuntimeStatusDto {
    state.runtime.status()
}

#[tauri::command]
pub fn install_ingest_runtime(
    state: State<'_, AppState>,
    app: AppHandle,
    force: Option<bool>,
) -> Result<crate::runtime::IngestRuntimeStatusDto, String> {
    state
        .runtime
        .start_install(app, Arc::clone(&state.ingest), force.unwrap_or(false))
        .map_err(err_str)
}

#[tauri::command]
pub fn cancel_ingest_runtime_install(
    state: State<'_, AppState>,
    app: AppHandle,
) -> crate::runtime::IngestRuntimeStatusDto {
    state.runtime.cancel_install(&app)
}

#[tauri::command]
pub async fn seed_demo_library(state: State<'_, AppState>) -> Result<usize, String> {
    let store = Arc::clone(&state.store);
    let stems_cache_dir = state.stems_cache_dir.clone();
    blocking(move || seed_demo_tracks(&store, &stems_cache_dir).map_err(err_str)).await
}

#[tauri::command]
pub async fn import_djay_beatgrids(
    state: State<'_, AppState>,
    app: AppHandle,
    track_id: Option<String>,
    import_key: Option<bool>,
) -> Result<DjayImportSummaryDto, String> {
    let ingest = Arc::clone(&state.ingest);
    let include_key = import_key.unwrap_or(true);
    let summary = blocking(move || {
        ingest
            .import_djay_beatgrids(track_id.as_deref(), include_key)
            .map_err(err_str)
    })
    .await?;
    if summary.updated > 0 || summary.djay_files_synced > 0 {
        let _ = app.emit("mashedup://library-updated", true);
    }
    Ok(summary)
}

// ============================================================================
// OpenRouter AI Sample Selection Settings & Fast Re-Selection
// ============================================================================

#[tauri::command]
pub async fn get_ai_selector_settings(
    state: State<'_, AppState>,
) -> Result<AiSelectorSettingsDto, String> {
    let store = Arc::clone(&state.store);
    blocking(move || {
        let stored: AiSelectorSettingsStored = store
            .get_setting(AI_SELECTOR_SETTINGS_KEY)
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let env_key_present = std::env::var("OPENROUTER_API_KEY")
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
        Ok(AiSelectorSettingsDto {
            enabled: stored.enabled,
            api_key: stored.api_key,
            model: if stored.model.trim().is_empty() {
                DEFAULT_OPENROUTER_MODEL.to_string()
            } else {
                stored.model
            },
            update_sections: stored.update_sections,
            env_key_present,
        })
    })
    .await
}

#[tauri::command]
pub async fn set_ai_selector_settings(
    state: State<'_, AppState>,
    settings: AiSelectorSettingsInput,
) -> Result<AiSelectorSettingsDto, String> {
    let store = Arc::clone(&state.store);
    blocking(move || {
        let cleaned_model = if settings.model.trim().is_empty() {
            DEFAULT_OPENROUTER_MODEL.to_string()
        } else {
            settings.model.trim().to_string()
        };
        let stored = AiSelectorSettingsStored {
            enabled: settings.enabled,
            api_key: settings.api_key.trim().to_string(),
            model: cleaned_model,
            update_sections: settings.update_sections,
        };
        let json = serde_json::to_string(&stored).map_err(err_str)?;
        store
            .set_setting(AI_SELECTOR_SETTINGS_KEY, &json)
            .map_err(err_str)?;
        let env_key_present = std::env::var("OPENROUTER_API_KEY")
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
        Ok(AiSelectorSettingsDto {
            enabled: stored.enabled,
            api_key: stored.api_key,
            model: stored.model,
            update_sections: stored.update_sections,
            env_key_present,
        })
    })
    .await
}

#[tauri::command]
pub async fn test_openrouter_connection(
    state: State<'_, AppState>,
    api_key: String,
    model: String,
) -> Result<OpenRouterTestResultDto, String> {
    let ingest = Arc::clone(&state.ingest);
    blocking(move || ingest.test_openrouter(&api_key, &model).map_err(err_str)).await
}

// ============================================================================
// Stem Separation Engine Settings (Local RoFormer vs. LALAL.AI / Music.ai Cloud)
// ============================================================================

fn normalize_stem_backend(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "local_mlx_fast" => "local_mlx_fast".to_string(),
        "local_mlx_ft" => "local_mlx_ft".to_string(),
        "lalalai" => "lalalai".to_string(),
        "musicai" => "musicai".to_string(),
        _ => DEFAULT_STEM_BACKEND.to_string(),
    }
}

fn normalize_lalalai_splitter(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "andromeda" => "andromeda".to_string(),
        "perseus" => "perseus".to_string(),
        "orion" => "orion".to_string(),
        "phoenix" => "phoenix".to_string(),
        "auto" => "auto".to_string(),
        _ => DEFAULT_LALALAI_SPLITTER.to_string(),
    }
}

fn normalize_lalalai_extraction(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "clear_cut" => "clear_cut".to_string(),
        _ => DEFAULT_LALALAI_EXTRACTION_LEVEL.to_string(),
    }
}

fn lalalai_env_key_present() -> bool {
    ["LALALAI_API_KEY", "LALALAI_LICENSE_KEY"].iter().any(|k| {
        std::env::var(k)
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false)
    })
}

fn musicai_env_key_present() -> bool {
    ["MUSICAI_API_KEY", "MUSIC_AI_API_KEY"].iter().any(|k| {
        std::env::var(k)
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false)
    })
}

#[tauri::command]
pub async fn get_stem_separator_settings(
    state: State<'_, AppState>,
) -> Result<StemSeparatorSettingsDto, String> {
    let store = Arc::clone(&state.store);
    blocking(move || {
        let stored: StemSeparatorSettingsStored = store
            .get_setting(STEM_SEPARATOR_SETTINGS_KEY)
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        Ok(StemSeparatorSettingsDto {
            backend: normalize_stem_backend(&stored.backend),
            local_apollo_restore: stored.local_apollo_restore,
            instant_deck_split: stored.instant_deck_split,
            instant_deck_fast_mlx: stored.instant_deck_fast_mlx,
            lalalai_api_key: stored.lalalai_api_key,
            lalalai_splitter: normalize_lalalai_splitter(&stored.lalalai_splitter),
            lalalai_extraction_level: normalize_lalalai_extraction(&stored.lalalai_extraction_level),
            lalalai_dereverb: stored.lalalai_dereverb,
            env_key_present: lalalai_env_key_present(),
            musicai_api_key: stored.musicai_api_key,
            musicai_workflow: stored.musicai_workflow,
            musicai_env_key_present: musicai_env_key_present(),
        })
    })
    .await
}

#[tauri::command]
pub async fn set_stem_separator_settings(
    state: State<'_, AppState>,
    settings: StemSeparatorSettingsInput,
) -> Result<StemSeparatorSettingsDto, String> {
    let store = Arc::clone(&state.store);
    blocking(move || {
        let stored = StemSeparatorSettingsStored {
            backend: normalize_stem_backend(&settings.backend),
            local_apollo_restore: settings.local_apollo_restore,
            instant_deck_split: settings.instant_deck_split,
            instant_deck_fast_mlx: settings.instant_deck_fast_mlx,
            lalalai_api_key: settings.lalalai_api_key.trim().to_string(),
            lalalai_splitter: normalize_lalalai_splitter(&settings.lalalai_splitter),
            lalalai_extraction_level: normalize_lalalai_extraction(
                &settings.lalalai_extraction_level,
            ),
            lalalai_dereverb: settings.lalalai_dereverb,
            musicai_api_key: settings.musicai_api_key.trim().to_string(),
            musicai_workflow: settings.musicai_workflow.trim().to_string(),
        };
        let json = serde_json::to_string(&stored).map_err(err_str)?;
        store
            .set_setting(STEM_SEPARATOR_SETTINGS_KEY, &json)
            .map_err(err_str)?;
        Ok(StemSeparatorSettingsDto {
            backend: stored.backend,
            local_apollo_restore: stored.local_apollo_restore,
            instant_deck_split: stored.instant_deck_split,
            instant_deck_fast_mlx: stored.instant_deck_fast_mlx,
            lalalai_api_key: stored.lalalai_api_key,
            lalalai_splitter: stored.lalalai_splitter,
            lalalai_extraction_level: stored.lalalai_extraction_level,
            lalalai_dereverb: stored.lalalai_dereverb,
            env_key_present: lalalai_env_key_present(),
            musicai_api_key: stored.musicai_api_key,
            musicai_workflow: stored.musicai_workflow,
            musicai_env_key_present: musicai_env_key_present(),
        })
    })
    .await
}

#[tauri::command]
pub async fn test_lalalai_connection(
    state: State<'_, AppState>,
    api_key: String,
) -> Result<LalalAiTestResultDto, String> {
    let ingest = Arc::clone(&state.ingest);
    blocking(move || ingest.test_lalalai(&api_key).map_err(err_str)).await
}

#[tauri::command]
pub async fn test_musicai_connection(
    state: State<'_, AppState>,
    api_key: String,
    workflow: String,
) -> Result<MusicAiTestResultDto, String> {
    let ingest = Arc::clone(&state.ingest);
    blocking(move || ingest.test_musicai(&api_key, &workflow).map_err(err_str)).await
}

#[tauri::command]
pub async fn reselect_track_loops(
    state: State<'_, AppState>,
    app: AppHandle,
    track_id: String,
    use_ai: Option<bool>,
    replace_pinned: Option<bool>,
    model: Option<String>,
) -> Result<ReselectTrackResultDto, String> {
    let ingest = Arc::clone(&state.ingest);
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let stems_cache_dir = state.stems_cache_dir.clone();
    let sample_clips_dir = state.sample_clips_dir.clone();
    let ai = use_ai.unwrap_or(true);
    let replace = replace_pinned.unwrap_or(false);
    let result = blocking(move || {
        let old_loop_ids: std::collections::HashSet<String> = store
            .get_track_loop_ids(&track_id)
            .unwrap_or_default()
            .into_iter()
            .collect();
        let res = ingest
            .reselect_track_loops(&track_id, ai, replace, model.as_deref())
            .map_err(err_str)?;
        let _ = store.touch_track(&track_id);
        let new_loop_ids: std::collections::HashSet<String> = store
            .get_track_loop_ids(&track_id)
            .unwrap_or_default()
            .into_iter()
            .collect();
        for removed_id in old_loop_ids.difference(&new_loop_ids) {
            sample_clips::delete_sample_clip(&sample_clips_dir, removed_id);
        }
        let cache = engine.buffer_cache();
        let _ = sample_clips::bake_track_clips(
            &store,
            &cache,
            &sample_clips_dir,
            &stems_cache_dir,
            &track_id,
            false,
        );
        Ok(res)
    })
    .await?;
    let _ = app.emit("mashedup://library-updated", true);
    Ok(result)
}

#[derive(Debug, Clone, Serialize)]
pub struct PrepareTrackResultDto {
    pub track_id: String,
    pub stems_ready: bool,
    pub has_beatgrid: bool,
    pub separation_started: bool,
}

/// Immediately open any audio file in Prepare Mode:
/// - Ensures a `tracks` row exists (reusing cached metadata + djay Pro BPM/Key/Beatgrid if present).
/// - If stems aren't ready (or `force_stems` is true), cancels any previous in-flight prepare job
///   and starts fast MLX 3-stem separation with live per-stem progress events (`mashedup://prepare-progress`).
#[tauri::command]
pub async fn open_track_for_prepare(
    state: State<'_, AppState>,
    app: AppHandle,
    file_path: String,
    force_stems: Option<bool>,
    backend_override: Option<String>,
) -> Result<PrepareTrackResultDto, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let ingest = Arc::clone(&state.ingest);
    let stems_cache_dir = state.stems_cache_dir.clone();
    let sample_clips_dir = state.sample_clips_dir.clone();
    let force = force_stems.unwrap_or(false);

    blocking(move || {
        if is_imported_set_or_clip_path(&store, &sample_clips_dir, &file_path)? {
            ingest.cancel_prepare();
            return Err(IMPORTED_SET_PREPARE_ERR.to_string());
        }
        let (track_id, stems_ready, has_beatgrid) = store
            .ensure_track_for_prepare(&file_path, &stems_cache_dir)
            .map_err(err_str)?;
        let needs_separation = force || !stems_ready || !has_beatgrid;
        if needs_separation {
            ingest.start_prepare(
                track_id.clone(),
                file_path,
                force,
                backend_override,
                app.clone(),
            );
        } else {
            // Cancel any leftover prepare separation from a previous song
            ingest.cancel_prepare();
            // Prune older ephemeral Prep stems in the background while keeping this track warm
            let store_p = Arc::clone(&store);
            let engine_p = Arc::clone(&engine);
            let stems_p = stems_cache_dir.clone();
            let clips_p = sample_clips_dir.clone();
            let keep_tid = track_id.clone();
            let app_p = app.clone();
            std::thread::Builder::new()
                .name("mashedup-prep-prune".into())
                .spawn(move || {
                    let mut keep = std::collections::HashSet::new();
                    keep.insert(keep_tid);
                    let cache = engine_p.buffer_cache();
                    if let Ok(rep) = sample_clips::prune_ephemeral_stems_cache(
                        &store_p,
                        &cache,
                        &stems_p,
                        &clips_p,
                        &keep,
                        sample_clips::EPHEMERAL_STEMS_MAX_TRACKS,
                    ) {
                        if rep.tracks_pruned > 0 {
                            let _ = app_p.emit("mashedup://library-updated", true);
                        }
                    }
                })
                .ok();
        }
        let _ = app.emit("mashedup://library-updated", true);
        Ok(PrepareTrackResultDto {
            track_id,
            stems_ready: stems_ready && !force,
            has_beatgrid,
            separation_started: needs_separation,
        })
    })
    .await
}

#[tauri::command]
pub fn cancel_prepare(state: State<'_, AppState>) {
    state.ingest.cancel_prepare();
}

/// Bake any unbaked saved samples and prune full-song ephemeral Prep stems down to the rolling cap.
#[tauri::command]
pub async fn prune_stems_cache(
    state: State<'_, AppState>,
    app: AppHandle,
    max_tracks: Option<usize>,
) -> Result<PruneCacheReport, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let stems_cache_dir = state.stems_cache_dir.clone();
    let sample_clips_dir = state.sample_clips_dir.clone();
    let cap = max_tracks.unwrap_or(sample_clips::EPHEMERAL_STEMS_MAX_TRACKS);
    let report = blocking(move || {
        let cache = engine.buffer_cache();
        sample_clips::prune_ephemeral_stems_cache(
            &store,
            &cache,
            &stems_cache_dir,
            &sample_clips_dir,
            &std::collections::HashSet::new(),
            cap,
        )
        .map_err(err_str)
    })
    .await?;
    if report.tracks_pruned > 0 || report.clips_baked > 0 {
        let _ = app.emit("mashedup://library-updated", true);
    }
    Ok(report)
}

#[derive(Debug, Clone, Serialize)]
pub struct StemWaveformsDto {
    pub drums: Vec<f32>,
    pub instrumental: Vec<f32>,
    pub vocals: Vec<f32>,
    pub duration_sec: f64,
    pub ready_stems: Vec<StemType>,
    pub mix: Vec<f32>,
}

/// Fast metadata fingerprint for a track's 3 stem files so SQLite waveform cache auto-invalidates on re-analysis.
fn stem_paths_and_fingerprint(dir_path: &Path) -> ([Option<PathBuf>; 3], String) {
    let mut paths: [Option<PathBuf>; 3] = [None, None, None];
    let mut fp = String::with_capacity(128);
    for st in StemType::ALL {
        if let Ok(p) = resolve_stem_file(dir_path, st) {
            if let Ok(meta) = std::fs::metadata(&p) {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                fp.push_str(&format!("{}:{}:{};", st.as_str(), meta.len(), mtime));
            }
            paths[st.index()] = Some(p);
        }
    }
    (paths, fp)
}

/// Fast non-blocking 3-stem waveform peak loader:
/// 1. Checks persistent SQLite `waveform_cache` (< 1ms!) and spawns background stem prefetch into RAM.
/// 2. On first load, decodes all 3 stems IN PARALLEL off the main thread via `AudioBufferCache`
///    (so both waveforms AND instant Prep auditioning become warm simultaneously!), persists to SQLite,
///    and returns.
#[tauri::command]
pub async fn get_track_waveforms(
    state: State<'_, AppState>,
    track_id: String,
    bins: Option<usize>,
) -> Result<StemWaveformsDto, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let state_stems_dir = state.stems_cache_dir.clone();
    let n_bins = bins.unwrap_or(600).clamp(64, 32768);

    blocking(move || {
        let (stems_dir_opt, db_duration) =
            store.get_track_stems_info(&track_id).map_err(err_str)?;
        let dir_path = stems_dir_opt
            .map(PathBuf::from)
            .unwrap_or_else(|| state_stems_dir.join(&track_id));
        let (stem_paths, fingerprint) = stem_paths_and_fingerprint(&dir_path);
        let ready_stems: Vec<StemType> = StemType::ALL
            .into_iter()
            .filter(|st| stem_paths[st.index()].is_some())
            .collect();
        let all_ready = ready_stems.len() == StemType::ALL.len();

        // 1. Instant SQLite waveform cache hit (< 1ms!) when all 3 stems exist
        if all_ready {
            if let Some((drums, instrumental, vocals, duration_sec)) =
                store.get_cached_waveforms(&track_id, n_bins, &fingerprint)
            {
                let cache = engine.buffer_cache();
                let to_warm: Vec<PathBuf> = stem_paths.into_iter().flatten().collect();
                if !to_warm.is_empty() {
                    std::thread::Builder::new()
                        .name("mashedup-stem-prefetch".into())
                        .spawn(move || cache.prefetch_parallel(&to_warm))
                        .ok();
                }
                return Ok(StemWaveformsDto {
                    drums,
                    instrumental,
                    vocals,
                    duration_sec,
                    ready_stems,
                    mix: Vec::new(),
                });
            }
        }

        // 2. Decode any currently available stems in PARALLEL via AudioBufferCache!
        let cache = engine.buffer_cache();
        let results: [(Vec<f32>, f64); 3] = std::thread::scope(|s| {
            let handles: Vec<_> = stem_paths
                .iter()
                .map(|p_opt| {
                    let cache_ref = &cache;
                    s.spawn(move || {
                        if let Some(p) = p_opt.as_ref() {
                            if let Ok(buf) = cache_ref.get_or_decode(p) {
                                let dur = buf.duration_sec();
                                let peaks = buf.waveform_peaks(n_bins);
                                return (peaks, dur);
                            }
                        }
                        (vec![0.0_f32; n_bins], 0.0_f64)
                    })
                })
                .collect();

            let mut it = handles
                .into_iter()
                .map(|h| h.join().unwrap_or_else(|_| (vec![0.0; n_bins], 0.0)));
            [
                it.next().unwrap(),
                it.next().unwrap(),
                it.next().unwrap(),
            ]
        });

        let [drums_r, instrumental_r, vocals_r] = results;

        // If stems are still loading, decode the original audio file for an instant full-mix waveform
        let (mix_peaks, mix_dur) = if !all_ready {
            if let Ok(file_path) = store.get_track_file_path(&track_id) {
                let p = Path::new(&file_path);
                if p.is_file() {
                    if let Ok(buf) = cache.get_or_decode(p) {
                        (buf.waveform_peaks(n_bins), buf.duration_sec())
                    } else {
                        (Vec::new(), 0.0)
                    }
                } else {
                    (Vec::new(), 0.0)
                }
            } else {
                (Vec::new(), 0.0)
            }
        } else {
            (Vec::new(), 0.0)
        };

        let decoded_dur = drums_r
            .1
            .max(instrumental_r.1)
            .max(vocals_r.1)
            .max(mix_dur);
        let duration_sec = if decoded_dur > 0.0 {
            decoded_dur
        } else {
            db_duration
        };

        // Only persist into SQLite waveform cache once all 3 stems exist
        if all_ready {
            let _ = store.put_cached_waveforms(
                &track_id,
                n_bins,
                &fingerprint,
                duration_sec,
                &drums_r.0,
                &instrumental_r.0,
                &vocals_r.0,
            );
        }

        Ok(StemWaveformsDto {
            drums: drums_r.0,
            instrumental: instrumental_r.0,
            vocals: vocals_r.0,
            duration_sec,
            ready_stems,
            mix: mix_peaks,
        })
    })
    .await
}

/// Compute exact beat-aligned PCM waveform peaks (`0..=255`, combined + per-stem) for every loop
/// of a track directly from its decoded stem buffers in `AudioBufferCache` — identical to the
/// Remix Deck slot waveforms so beat/bar markers align 1:1 with transients on Prep & Picker cards.
#[tauri::command]
pub async fn get_track_loop_waveforms(
    state: State<'_, AppState>,
    track_id: String,
    bins: Option<usize>,
    loop_id: Option<String>,
    include_all_stems: Option<bool>,
) -> Result<HashMap<String, SlotWaveformData>, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let state_stems_dir = state.stems_cache_dir.clone();
    let n_bins = bins.unwrap_or(SLOT_WAVEFORM_BINS).clamp(64, 1024);
    let all_stems_mode = include_all_stems.unwrap_or(false);

    blocking(move || {
        let detail = store.get_track_detail(&track_id).map_err(err_str)?;
        if detail.loops.is_empty() {
            return Ok(HashMap::new());
        }

        let dir_path = detail
            .track
            .stems_dir
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| state_stems_dir.join(&track_id));
        let (stem_paths, _) = stem_paths_and_fingerprint(&dir_path);

        let cache = engine.buffer_cache();
        let stem_buffers: [Option<Arc<StereoBuffer>>; 3] = std::thread::scope(|s| {
            let handles: Vec<_> = stem_paths
                .iter()
                .map(|p_opt| {
                    let c = &cache;
                    s.spawn(move || p_opt.as_ref().and_then(|p| c.get_or_decode(p).ok()))
                })
                .collect();
            let mut it = handles.into_iter().map(|h| h.join().ok().flatten());
            [
                it.next().unwrap_or(None),
                it.next().unwrap_or(None),
                it.next().unwrap_or(None),
            ]
        });

        let has_any_stem = stem_buffers.iter().any(|b| b.is_some());
        let has_any_baked_clip = detail
            .loops
            .iter()
            .any(|lp| sample_clips::has_valid_baked_clip(lp.clip_dir.as_deref()));
        let mix_fallback: Option<Arc<StereoBuffer>> = if !has_any_stem && !has_any_baked_clip {
            let p = Path::new(&detail.track.file_path);
            if p.is_file() {
                cache.get_or_decode(p).ok()
            } else {
                None
            }
        } else {
            None
        };

        if !has_any_stem && !has_any_baked_clip && mix_fallback.is_none() {
            return Ok(HashMap::new());
        }

        let base_grid = BeatGridData {
            beat_times: detail.beat_times,
            downbeat_indices: detail.downbeat_indices,
            avg_bpm: detail.track.avg_bpm.unwrap_or(120.0),
        };
        let mix_buffers: [Option<Arc<StereoBuffer>>; 3] = [mix_fallback, None, None];

        let mut out = HashMap::with_capacity(if loop_id.is_some() { 1 } else { detail.loops.len() });
        for lp in &detail.loops {
            if let Some(ref only_id) = loop_id {
                if &lp.id != only_id {
                    continue;
                }
            }
            let eff_grid = effective_beatgrid_for_loop(
                &base_grid,
                lp.start_beat,
                lp.end_beat,
                lp.bpm_override,
            );

            let primary = StemType::from_str_name(&lp.stem_type).unwrap_or(StemType::Drums);
            let parsed: Vec<StemType> = lp
                .active_stems
                .iter()
                .filter_map(|s| StemType::from_str_name(s))
                .collect();
            let active = canonicalize_active_stems(primary, &parsed);
            let mask = stems_to_mask(&active);
            let wf_mask = if all_stems_mode {
                stems_to_mask(&StemType::ALL)
            } else {
                mask
            };

            // If this loop was baked from a Mini DAW arrangement, ALWAYS read from its baked clip_dir
            // with its synthesized uniform beatgrid rather than the raw full-song stems!
            if let (Some(arr_json), Some(clip_dir_str)) = (
                lp.arrangement_json.as_deref(),
                lp.clip_dir.as_deref().filter(|s| !s.trim().is_empty()),
            ) {
                if let Some((arr_grid, len_beats, arr_ss, arr_es, _)) =
                    crate::db::synthesized_arrangement_grid(arr_json)
                {
                    let clip_dir = Path::new(clip_dir_str);
                    let mut clip_buffers: [Option<Arc<StereoBuffer>>; 3] = [None, None, None];
                    for st in StemType::ALL {
                        if (wf_mask & st.bit()) != 0 {
                            if let Ok(p) = resolve_stem_file(clip_dir, st) {
                                clip_buffers[st.index()] =
                                    cache.get_or_decode_with_offset(&p, 0.0).ok();
                            }
                        }
                    }
                    if clip_buffers.iter().any(|b| b.is_some()) {
                        let arr_end_beat = len_beats.round().max(1.0) as usize;
                        let eff_arr_grid = effective_beatgrid_for_loop(
                            &arr_grid,
                            0,
                            arr_end_beat,
                            lp.bpm_override,
                        );
                        let wf = compute_slot_waveform_peaks_with_wings(
                            &clip_buffers,
                            wf_mask,
                            &eff_arr_grid,
                            0,
                            arr_end_beat,
                            arr_ss,
                            arr_es,
                            lp.intro_beats,
                            lp.outro_beats,
                            n_bins,
                        );
                        if !wf.peaks.is_empty() {
                            out.insert(lp.id.clone(), wf);
                            continue;
                        }
                    }
                }
            }

            if has_any_stem {
                let wf = compute_slot_waveform_peaks_with_wings(
                    &stem_buffers,
                    wf_mask,
                    &eff_grid,
                    lp.start_beat,
                    lp.end_beat,
                    lp.start_sec,
                    lp.end_sec,
                    lp.intro_beats,
                    lp.outro_beats,
                    n_bins,
                );
                if !wf.peaks.is_empty() {
                    out.insert(lp.id.clone(), wf);
                }
            } else if let Some(clip_dir_str) = lp.clip_dir.as_deref().filter(|s| !s.trim().is_empty()) {
                let clip_dir = Path::new(clip_dir_str);
                let mut clip_buffers: [Option<Arc<StereoBuffer>>; 3] = [None, None, None];
                for st in StemType::ALL {
                    if (wf_mask & st.bit()) != 0 {
                        if let Ok(p) = resolve_stem_file(clip_dir, st) {
                            clip_buffers[st.index()] =
                                cache.get_or_decode_with_offset(&p, lp.clip_offset_sec).ok();
                        }
                    }
                }
                if clip_buffers.iter().any(|b| b.is_some()) {
                    let wf = compute_slot_waveform_peaks_with_wings(
                        &clip_buffers,
                        wf_mask,
                        &eff_grid,
                        lp.start_beat,
                        lp.end_beat,
                        lp.start_sec,
                        lp.end_sec,
                        lp.intro_beats,
                        lp.outro_beats,
                        n_bins,
                    );
                    if !wf.peaks.is_empty() {
                        out.insert(lp.id.clone(), wf);
                    }
                }
            } else if mix_buffers[0].is_some() {
                let wf = compute_slot_waveform_peaks_with_wings(
                    &mix_buffers,
                    StemType::Drums.bit(),
                    &eff_grid,
                    lp.start_beat,
                    lp.end_beat,
                    lp.start_sec,
                    lp.end_sec,
                    lp.intro_beats,
                    lp.outro_beats,
                    n_bins,
                );
                if !wf.peaks.is_empty() {
                    out.insert(
                        lp.id.clone(),
                        SlotWaveformData {
                            peaks: wf.peaks,
                            stems: SlotStemWaveforms::default(),
                        },
                    );
                }
            }
        }

        Ok(out)
    })
    .await
}

/// Non-blocking fire-and-forget pre-warmer for a track's 3 stem buffers in RAM.
#[tauri::command]
pub async fn prefetch_track_stems(
    state: State<'_, AppState>,
    track_id: String,
) -> Result<(), String> {
    let store = Arc::clone(&state.store);
    let cache = state.engine.buffer_cache();
    blocking(move || {
        if let Ok((Some(stems_dir), _)) = store.get_track_stems_info(&track_id) {
            let dir_path = Path::new(&stems_dir);
            let paths: Vec<PathBuf> = StemType::ALL
                .into_iter()
                .filter_map(|st| resolve_stem_file(dir_path, st).ok())
                .collect();
            cache.prefetch_parallel(&paths);
        }
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn update_beatgrid(
    state: State<'_, AppState>,
    app: AppHandle,
    track_id: String,
    beat_times: Vec<f64>,
    downbeat_indices: Vec<usize>,
    avg_bpm: Option<f64>,
    remap_loops: Option<bool>,
    sections: Option<Vec<SectionDto>>,
) -> Result<TrackDetailDto, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let stems_cache_dir = state.stems_cache_dir.clone();
    let sample_clips_dir = state.sample_clips_dir.clone();
    let bpm_changed = avg_bpm.filter(|b| b.is_finite() && *b > 0.0).is_some();
    let should_remap = remap_loops.unwrap_or(false);
    let detail = blocking(move || {
        store
            .update_beatgrid(
                &track_id,
                &beat_times,
                &downbeat_indices,
                avg_bpm,
                should_remap,
                sections.as_deref(),
            )
            .map_err(err_str)?;
        // Re-bake clips when full-track stems are currently cached so beatgrid shifts stay aligned
        let cache = engine.buffer_cache();
        let _ = sample_clips::bake_track_clips(
            &store,
            &cache,
            &sample_clips_dir,
            &stems_cache_dir,
            &track_id,
            true,
        );
        if let Ok(metas) = store.get_track_loop_metas(&track_id) {
            for meta in metas {
                let _ = engine.refresh_loop_if_loaded(meta);
            }
        }
        store.get_track_detail(&track_id).map_err(err_str)
    })
    .await?;
    if bpm_changed {
        let _ = app.emit("mashedup://library-updated", true);
    }
    Ok(detail)
}

#[tauri::command]
pub async fn update_sections(
    state: State<'_, AppState>,
    track_id: String,
    sections: Vec<SectionDto>,
) -> Result<TrackDetailDto, String> {
    let store = Arc::clone(&state.store);
    blocking(move || {
        store.update_sections(&track_id, &sections).map_err(err_str)?;
        store.get_track_detail(&track_id).map_err(err_str)
    })
    .await
}

#[tauri::command]
pub async fn update_loop(
    state: State<'_, AppState>,
    input: LoopUpdateInput,
) -> Result<(), String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let stems_cache_dir = state.stems_cache_dir.clone();
    let sample_clips_dir = state.sample_clips_dir.clone();
    blocking(move || {
        let loop_id = input.id.clone();
        let timing_changed = input.start_beat.is_some()
            || input.end_beat.is_some()
            || input.bar_count.is_some()
            || input.pickup_ms.is_some()
            || input.intro_beats.is_some()
            || input.outro_beats.is_some()
            || input.start_sec.is_some()
            || input.end_sec.is_some()
            || input.clear_free_bounds.unwrap_or(false)
            || input.bpm_override.is_some()
            || input.clear_bpm_override.unwrap_or(false);
        store.update_loop(&input).map_err(err_str)?;
        if timing_changed {
            let cache = engine.buffer_cache();
            let _ = sample_clips::bake_sample_clip(
                &store,
                &cache,
                &sample_clips_dir,
                &stems_cache_dir,
                &loop_id,
            );
        }
        if let Ok(meta) = store.get_loop_slot_meta(&loop_id) {
            let _ = engine.refresh_loop_if_loaded(meta);
        }
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn create_custom_loop(
    state: State<'_, AppState>,
    input: NewLoopInput,
) -> Result<String, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let stems_cache_dir = state.stems_cache_dir.clone();
    let sample_clips_dir = state.sample_clips_dir.clone();
    blocking(move || {
        let loop_id = store.create_custom_loop(&input).map_err(err_str)?;
        let cache = engine.buffer_cache();
        let _ = sample_clips::bake_sample_clip(
            &store,
            &cache,
            &sample_clips_dir,
            &stems_cache_dir,
            &loop_id,
        );
        Ok(loop_id)
    })
    .await
}

#[tauri::command]
pub async fn duplicate_loop(
    state: State<'_, AppState>,
    loop_id: String,
    prep_slot: Option<usize>,
) -> Result<String, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let stems_cache_dir = state.stems_cache_dir.clone();
    let sample_clips_dir = state.sample_clips_dir.clone();
    blocking(move || {
        let new_id = match prep_slot {
            Some(slot) => store.duplicate_loop_to_slot(&loop_id, slot).map_err(err_str)?,
            None => store.duplicate_loop(&loop_id).map_err(err_str)?,
        };
        let copied = sample_clips::copy_sample_clip(&store, &sample_clips_dir, &loop_id, &new_id)
            .unwrap_or(false);
        if !copied {
            let cache = engine.buffer_cache();
            let _ = sample_clips::bake_sample_clip(
                &store,
                &cache,
                &sample_clips_dir,
                &stems_cache_dir,
                &new_id,
            );
        }
        Ok(new_id)
    })
    .await
}

#[tauri::command]
pub async fn delete_loop(state: State<'_, AppState>, loop_id: String) -> Result<(), String> {
    let store = Arc::clone(&state.store);
    let sample_clips_dir = state.sample_clips_dir.clone();
    blocking(move || {
        store.delete_loop(&loop_id).map_err(err_str)?;
        sample_clips::delete_sample_clip(&sample_clips_dir, &loop_id);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn reorder_loops(
    state: State<'_, AppState>,
    track_id: String,
    stem_type: String,
    ordered_ids: Vec<String>,
) -> Result<(), String> {
    let store = Arc::clone(&state.store);
    blocking(move || {
        store
            .reorder_loops(&track_id, &stem_type, &ordered_ids)
            .map_err(err_str)
    })
    .await
}

#[tauri::command]
pub async fn set_prep_slots(
    state: State<'_, AppState>,
    track_id: String,
    assignments: Vec<PrepSlotAssignment>,
) -> Result<(), String> {
    let store = Arc::clone(&state.store);
    blocking(move || store.set_prep_slots(&track_id, &assignments).map_err(err_str)).await
}

// ============================================================================
// Hardware Integration: 2× Kontrol F1 Native HID + Pioneer DDJ-FLX10 MIDI-Learn
// ============================================================================

#[tauri::command]
pub async fn get_hardware_status(state: State<'_, AppState>) -> Result<HardwareStatusDto, String> {
    let hardware = Arc::clone(&state.hardware);
    blocking(move || Ok(hardware.status())).await
}

#[tauri::command]
pub async fn rescan_hardware(
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<HardwareStatusDto, String> {
    let hardware = Arc::clone(&state.hardware);
    blocking(move || {
        hardware.rescan_f1_units();
        hardware.auto_connect_midi(app);
        Ok(hardware.status())
    })
    .await
}

#[tauri::command]
pub async fn swap_f1_lane_pairs(state: State<'_, AppState>) -> Result<HardwareStatusDto, String> {
    let hardware = Arc::clone(&state.hardware);
    blocking(move || {
        hardware.swap_f1_lane_pairs();
        Ok(hardware.status())
    })
    .await
}

#[tauri::command]
pub async fn set_f1_bank(
    state: State<'_, AppState>,
    block: Option<usize>,
    bank: u8,
) -> Result<HardwareStatusDto, String> {
    let hardware = Arc::clone(&state.hardware);
    blocking(move || {
        hardware.set_f1_bank(block, bank);
        Ok(hardware.status())
    })
    .await
}

#[tauri::command]
pub async fn set_f1_browse_state(
    state: State<'_, AppState>,
    serial: Option<String>,
    browse_mode: Option<bool>,
    cursor_lane: Option<usize>,
    cursor_slot: Option<usize>,
    clear_cursor: Option<bool>,
) -> Result<HardwareStatusDto, String> {
    let hardware = Arc::clone(&state.hardware);
    let cursor = match (cursor_lane, cursor_slot) {
        (Some(lane), Some(slot)) if lane < NUM_LANES && slot < SLOTS_PER_LANE => Some((lane, slot)),
        _ => None,
    };
    let clear = clear_cursor.unwrap_or(false);
    blocking(move || {
        hardware.set_f1_browse_state(serial.as_deref(), browse_mode, cursor, clear);
        Ok(hardware.status())
    })
    .await
}

#[tauri::command]
pub async fn connect_midi_port(
    state: State<'_, AppState>,
    app: AppHandle,
    port_name: String,
) -> Result<HardwareStatusDto, String> {
    let hardware = Arc::clone(&state.hardware);
    blocking(move || {
        hardware.connect_midi_port(&port_name, app).map_err(err_str)?;
        Ok(hardware.status())
    })
    .await
}

#[tauri::command]
pub async fn disconnect_midi(state: State<'_, AppState>) -> Result<HardwareStatusDto, String> {
    let hardware = Arc::clone(&state.hardware);
    blocking(move || {
        hardware.disconnect_midi();
        Ok(hardware.status())
    })
    .await
}

#[tauri::command]
pub async fn arm_midi_learn(
    state: State<'_, AppState>,
    target: MidiTarget,
    label: String,
) -> Result<HardwareStatusDto, String> {
    let hardware = Arc::clone(&state.hardware);
    blocking(move || {
        hardware.arm_midi_learn(target, label);
        Ok(hardware.status())
    })
    .await
}

#[tauri::command]
pub async fn cancel_midi_learn(state: State<'_, AppState>) -> Result<HardwareStatusDto, String> {
    let hardware = Arc::clone(&state.hardware);
    blocking(move || {
        hardware.cancel_midi_learn();
        Ok(hardware.status())
    })
    .await
}

#[tauri::command]
pub async fn remove_midi_binding(
    state: State<'_, AppState>,
    id: String,
) -> Result<HardwareStatusDto, String> {
    let hardware = Arc::clone(&state.hardware);
    blocking(move || {
        hardware.remove_midi_binding(&id);
        Ok(hardware.status())
    })
    .await
}

#[tauri::command]
pub async fn reset_ddj_flx10_preset(
    state: State<'_, AppState>,
) -> Result<Vec<MidiBinding>, String> {
    let hardware = Arc::clone(&state.hardware);
    blocking(move || Ok(hardware.reset_ddj_flx10_preset())).await
}

#[tauri::command]
pub async fn test_midi_bytes(
    state: State<'_, AppState>,
    app: AppHandle,
    bytes: Vec<u8>,
) -> Result<String, String> {
    let hardware = Arc::clone(&state.hardware);
    blocking(move || Ok(hardware.inject_midi_bytes(&bytes, &app))).await
}

// ============================================================================
// Sample Packs: Local CRUD, `.mupack` Export/Install & Online Hub Sharing
// ============================================================================

#[tauri::command]
pub async fn list_sample_packs(state: State<'_, AppState>) -> Result<Vec<SamplePackDto>, String> {
    let store = Arc::clone(&state.store);
    blocking(move || store.list_sample_packs().map_err(err_str)).await
}

#[tauri::command]
pub async fn get_sample_pack(
    state: State<'_, AppState>,
    pack_id: String,
) -> Result<SamplePackDto, String> {
    let store = Arc::clone(&state.store);
    blocking(move || store.get_sample_pack(&pack_id).map_err(err_str)).await
}

#[tauri::command]
pub async fn create_sample_pack(
    state: State<'_, AppState>,
    app: AppHandle,
    input: CreateSamplePackInput,
) -> Result<SamplePackDto, String> {
    let store = Arc::clone(&state.store);
    let pack = blocking(move || store.create_sample_pack(&input).map_err(err_str)).await?;
    let _ = app.emit("mashedup://library-updated", true);
    Ok(pack)
}

#[tauri::command]
pub async fn update_sample_pack(
    state: State<'_, AppState>,
    app: AppHandle,
    input: UpdateSamplePackInput,
) -> Result<SamplePackDto, String> {
    let store = Arc::clone(&state.store);
    let pack = blocking(move || store.update_sample_pack(&input).map_err(err_str)).await?;
    let _ = app.emit("mashedup://library-updated", true);
    Ok(pack)
}

#[tauri::command]
pub async fn set_sample_pack_cover(
    state: State<'_, AppState>,
    app: AppHandle,
    pack_id: String,
    image_path: String,
) -> Result<SamplePackDto, String> {
    let store = Arc::clone(&state.store);
    let art_dir = state.artwork_cache_dir.clone();
    let pack = blocking(move || {
        sample_packs::set_sample_pack_cover_image(&store, &art_dir, &pack_id, &image_path)
            .map_err(err_str)
    })
    .await?;
    let _ = app.emit("mashedup://library-updated", true);
    Ok(pack)
}

#[tauri::command]
pub async fn add_tracks_to_sample_pack(
    state: State<'_, AppState>,
    app: AppHandle,
    pack_id: String,
    track_ids: Vec<String>,
) -> Result<SamplePackDto, String> {
    let store = Arc::clone(&state.store);
    let pack = blocking(move || {
        store
            .add_tracks_to_sample_pack(&pack_id, &track_ids)
            .map_err(err_str)
    })
    .await?;
    let _ = app.emit("mashedup://library-updated", true);
    Ok(pack)
}

#[tauri::command]
pub async fn remove_track_from_sample_pack(
    state: State<'_, AppState>,
    app: AppHandle,
    pack_id: String,
    track_id: String,
) -> Result<SamplePackDto, String> {
    let store = Arc::clone(&state.store);
    let pack = blocking(move || {
        store
            .remove_track_from_sample_pack(&pack_id, &track_id)
            .map_err(err_str)
    })
    .await?;
    let _ = app.emit("mashedup://library-updated", true);
    Ok(pack)
}

#[tauri::command]
pub async fn add_loops_to_sample_pack(
    state: State<'_, AppState>,
    app: AppHandle,
    pack_id: String,
    loop_ids: Vec<String>,
) -> Result<AddLoopsToSamplePackResult, String> {
    let store = Arc::clone(&state.store);
    let res = blocking(move || {
        store
            .add_loops_to_sample_pack(&pack_id, &loop_ids)
            .map_err(err_str)
    })
    .await?;
    let _ = app.emit("mashedup://library-updated", true);
    Ok(res)
}

#[tauri::command]
pub async fn remove_loop_from_sample_pack(
    state: State<'_, AppState>,
    app: AppHandle,
    pack_id: String,
    loop_id: String,
) -> Result<SamplePackDto, String> {
    let store = Arc::clone(&state.store);
    let pack = blocking(move || {
        store
            .remove_loop_from_sample_pack(&pack_id, &loop_id)
            .map_err(err_str)
    })
    .await?;
    let _ = app.emit("mashedup://library-updated", true);
    Ok(pack)
}

#[tauri::command]
pub async fn delete_sample_pack(
    state: State<'_, AppState>,
    app: AppHandle,
    pack_id: String,
    delete_exclusive_tracks: Option<bool>,
) -> Result<usize, String> {
    let store = Arc::clone(&state.store);
    let stems_root = state.stems_cache_dir.clone();
    let sample_clips_dir = state.sample_clips_dir.clone();
    let remove_tracks = delete_exclusive_tracks.unwrap_or(false);
    let removed = blocking(move || {
        let mut loops_by_track: HashMap<String, Vec<String>> = HashMap::new();
        if remove_tracks {
            if let Ok(tids) = store.get_pack_track_ids(&pack_id) {
                for tid in tids {
                    if let Ok(lids) = store.get_track_loop_ids(&tid) {
                        loops_by_track.insert(tid, lids);
                    }
                }
            }
        }
        let deleted = store
            .delete_sample_pack(&pack_id, remove_tracks)
            .map_err(err_str)?;
        for (tid, sd_opt) in &deleted {
            if let Some(lids) = loops_by_track.get(tid) {
                sample_clips::delete_sample_clips(&sample_clips_dir, lids);
            }
            if let Some(sd) = sd_opt {
                let p = PathBuf::from(sd);
                if p.starts_with(&stems_root) && p.is_dir() {
                    let _ = std::fs::remove_dir_all(&p);
                }
            }
        }
        Ok(deleted.len())
    })
    .await?;
    let _ = app.emit("mashedup://library-updated", true);
    Ok(removed)
}

#[tauri::command]
pub async fn export_sample_pack(
    state: State<'_, AppState>,
    app: AppHandle,
    pack_id: String,
    dest_path: String,
) -> Result<String, String> {
    let store = Arc::clone(&state.store);
    let art_dir = state.artwork_cache_dir.clone();
    let app_clone = app.clone();
    blocking(move || {
        sample_packs::export_sample_pack_to_file(
            &store,
            &art_dir,
            &pack_id,
            Path::new(&dest_path),
            Some(&app_clone),
        )
        .map_err(err_str)
    })
    .await
}

#[tauri::command]
pub async fn inspect_sample_pack_file(file_path: String) -> Result<PackManifest, String> {
    blocking(move || sample_packs::inspect_sample_pack_file(Path::new(&file_path)).map_err(err_str))
        .await
}

#[tauri::command]
pub async fn install_sample_pack_file(
    state: State<'_, AppState>,
    app: AppHandle,
    file_path: String,
) -> Result<SamplePackDto, String> {
    let store = Arc::clone(&state.store);
    let stems_dir = state.stems_cache_dir.clone();
    let art_dir = state.artwork_cache_dir.clone();
    let app_clone = app.clone();
    let pack = blocking(move || {
        sample_packs::install_sample_pack_from_file(
            &store,
            &stems_dir,
            &art_dir,
            Path::new(&file_path),
            Some(&app_clone),
        )
        .map_err(err_str)
    })
    .await?;
    let _ = app.emit("mashedup://library-updated", true);
    Ok(pack)
}

#[tauri::command]
pub async fn get_sample_pack_hub_url(state: State<'_, AppState>) -> Result<String, String> {
    let store = Arc::clone(&state.store);
    blocking(move || Ok(sample_packs::get_hub_url(&store))).await
}

#[tauri::command]
pub async fn set_sample_pack_hub_url(
    state: State<'_, AppState>,
    url: String,
) -> Result<String, String> {
    let store = Arc::clone(&state.store);
    blocking(move || sample_packs::set_hub_url(&store, &url).map_err(err_str)).await
}

#[tauri::command]
pub async fn get_cloud_storage_settings(
    state: State<'_, AppState>,
) -> Result<sample_packs::CloudStorageSettingsDto, String> {
    let store = Arc::clone(&state.store);
    blocking(move || Ok(sample_packs::get_cloud_storage_settings(&store))).await
}

#[tauri::command]
pub async fn set_cloud_storage_settings(
    state: State<'_, AppState>,
    vercel_blob_token: String,
    hub_url: String,
) -> Result<sample_packs::CloudStorageSettingsDto, String> {
    let store = Arc::clone(&state.store);
    blocking(move || {
        sample_packs::set_cloud_storage_settings(&store, &vercel_blob_token, &hub_url)
            .map_err(err_str)
    })
    .await
}

#[tauri::command]
pub async fn test_vercel_blob_connection(
    token: String,
) -> Result<sample_packs::CloudStorageTestResultDto, String> {
    blocking(move || Ok(sample_packs::test_vercel_blob_connection(&token))).await
}

#[tauri::command]
pub async fn publish_sample_pack(
    state: State<'_, AppState>,
    app: AppHandle,
    pack_id: String,
) -> Result<PublishPackResultDto, String> {
    let store = Arc::clone(&state.store);
    let art_dir = state.artwork_cache_dir.clone();
    let app_clone = app.clone();
    let res = blocking(move || {
        sample_packs::publish_sample_pack_to_hub(&store, &art_dir, &pack_id, Some(&app_clone))
            .map_err(err_str)
    })
    .await?;
    let _ = app.emit("mashedup://library-updated", true);
    Ok(res)
}

#[tauri::command]
pub async fn unpublish_sample_pack(
    state: State<'_, AppState>,
    app: AppHandle,
    pack_id: String,
) -> Result<SamplePackDto, String> {
    let store = Arc::clone(&state.store);
    let pack = blocking(move || {
        sample_packs::unpublish_sample_pack_from_hub(&store, &pack_id).map_err(err_str)
    })
    .await?;
    let _ = app.emit("mashedup://library-updated", true);
    Ok(pack)
}

#[tauri::command]
pub async fn list_hub_sample_packs(
    state: State<'_, AppState>,
    query: Option<String>,
) -> Result<Vec<HubPackSummary>, String> {
    let store = Arc::clone(&state.store);
    blocking(move || sample_packs::list_hub_sample_packs(&store, query.as_deref()).map_err(err_str))
        .await
}

#[tauri::command]
pub async fn fetch_hub_sample_pack(
    state: State<'_, AppState>,
    id_or_url: String,
) -> Result<HubPackDetailDto, String> {
    let store = Arc::clone(&state.store);
    blocking(move || sample_packs::fetch_hub_sample_pack(&store, &id_or_url).map_err(err_str)).await
}

#[tauri::command]
pub async fn install_hub_sample_pack(
    state: State<'_, AppState>,
    app: AppHandle,
    id_or_url: String,
) -> Result<SamplePackDto, String> {
    let store = Arc::clone(&state.store);
    let stems_dir = state.stems_cache_dir.clone();
    let art_dir = state.artwork_cache_dir.clone();
    let app_clone = app.clone();
    let pack = blocking(move || {
        sample_packs::install_sample_pack_from_hub(
            &store,
            &stems_dir,
            &art_dir,
            &id_or_url,
            Some(&app_clone),
        )
        .map_err(err_str)
    })
    .await?;
    let _ = app.emit("mashedup://library-updated", true);
    Ok(pack)
}

// ============================================================================
// Sample Sets: Online Hub Sharing & URL Import (Vercel Blob)
// ============================================================================

#[tauri::command]
pub async fn publish_sample_set(
    state: State<'_, AppState>,
    app: AppHandle,
    set_id: String,
    options: Option<PublishSampleSetOptions>,
) -> Result<PublishSetResultDto, String> {
    let store = Arc::clone(&state.store);
    let stems_dir = state.stems_cache_dir.clone();
    let clips_dir = state.sample_clips_dir.clone();
    let art_dir = state.artwork_cache_dir.clone();
    let app_clone = app.clone();
    let opts = options.unwrap_or_default();
    let res = blocking(move || {
        sample_sets::publish_sample_set_to_hub(
            &store,
            &stems_dir,
            &clips_dir,
            &art_dir,
            &set_id,
            &opts,
            Some(&app_clone),
        )
        .map_err(err_str)
    })
    .await?;
    let _ = app.emit("mashedup://library-updated", true);
    Ok(res)
}

#[tauri::command]
pub async fn unpublish_sample_set(
    state: State<'_, AppState>,
    app: AppHandle,
    set_id: String,
) -> Result<MashupSetDto, String> {
    let store = Arc::clone(&state.store);
    let set = blocking(move || {
        sample_sets::unpublish_sample_set_from_hub(&store, &set_id).map_err(err_str)
    })
    .await?;
    let _ = app.emit("mashedup://library-updated", true);
    Ok(set)
}

#[tauri::command]
pub async fn list_hub_sample_sets(
    state: State<'_, AppState>,
    query: Option<String>,
) -> Result<Vec<HubSetSummary>, String> {
    let store = Arc::clone(&state.store);
    blocking(move || sample_sets::list_hub_sample_sets(&store, query.as_deref()).map_err(err_str))
        .await
}

#[tauri::command]
pub async fn fetch_hub_sample_set(
    state: State<'_, AppState>,
    id_or_url: String,
) -> Result<HubSetDetailDto, String> {
    let store = Arc::clone(&state.store);
    blocking(move || sample_sets::fetch_hub_sample_set(&store, &id_or_url).map_err(err_str)).await
}

#[tauri::command]
pub async fn install_hub_sample_set(
    state: State<'_, AppState>,
    app: AppHandle,
    id_or_url: String,
) -> Result<MashupSetDto, String> {
    let store = Arc::clone(&state.store);
    let clips_dir = state.sample_clips_dir.clone();
    let art_dir = state.artwork_cache_dir.clone();
    let app_clone = app.clone();
    let set = blocking(move || {
        sample_sets::install_sample_set_from_hub(
            &store,
            &clips_dir,
            &art_dir,
            &id_or_url,
            Some(&app_clone),
        )
        .map_err(err_str)
    })
    .await?;
    let _ = app.emit("mashedup://library-updated", true);
    Ok(set)
}

// ============================================================================
// Sample Editor 4-Lane Mini DAW Commands
// ============================================================================

#[tauri::command]
pub async fn preview_sample_arrangement(
    state: State<'_, AppState>,
    loop_id: String,
    arrangement: SampleArrangement,
    start_beat: Option<f64>,
    autoplay: Option<bool>,
) -> Result<DawPreviewResult, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let clips_dir = state.sample_clips_dir.clone();
    let stems_dir = state.stems_cache_dir.clone();
    let should_play = autoplay.unwrap_or(true);
    blocking(move || {
        sample_daw::preview_arrangement(
            &store,
            &engine,
            &clips_dir,
            &stems_dir,
            &loop_id,
            &arrangement,
            start_beat,
            should_play,
        )
        .map_err(err_str)
    })
    .await
}

#[tauri::command]
pub fn seek_daw_preview(state: State<'_, AppState>, position_sec: f64) {
    state.engine.seek_track_preview(position_sec.max(0.0));
}

#[tauri::command]
pub async fn bake_sample_arrangement(
    state: State<'_, AppState>,
    app: AppHandle,
    loop_id: String,
    arrangement: SampleArrangement,
    save_as_new: Option<bool>,
    new_label: Option<String>,
) -> Result<DawBakeResult, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let clips_dir = state.sample_clips_dir.clone();
    let stems_dir = state.stems_cache_dir.clone();
    let as_new = save_as_new.unwrap_or(false);
    let res = blocking(move || {
        sample_daw::bake_arrangement(
            &store,
            &engine,
            &clips_dir,
            &stems_dir,
            &loop_id,
            &arrangement,
            as_new,
            new_label.as_deref(),
        )
        .map_err(err_str)
    })
    .await?;
    let _ = app.emit("mashedup://library-updated", true);
    Ok(res)
}

#[tauri::command]
pub async fn reset_sample_arrangement(
    state: State<'_, AppState>,
    app: AppHandle,
    loop_id: String,
) -> Result<(), String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let clips_dir = state.sample_clips_dir.clone();
    blocking(move || {
        sample_daw::reset_arrangement(&store, &engine, &clips_dir, &loop_id).map_err(err_str)
    })
    .await?;
    let _ = app.emit("mashedup://library-updated", true);
    Ok(())
}

#[tauri::command]
pub async fn get_daw_source_waveform(
    state: State<'_, AppState>,
    source_kind: DawClipSourceKind,
    target_loop_id: Option<String>,
    source_loop_id: Option<String>,
    source_track_id: Option<String>,
    bins: Option<usize>,
) -> Result<DawSourceWaveformResult, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let clips_dir = state.sample_clips_dir.clone();
    let stems_dir = state.stems_cache_dir.clone();
    let n_bins = bins.unwrap_or(512);
    blocking(move || {
        let cache = engine.buffer_cache();
        sample_daw::get_source_waveform(
            &store,
            &cache,
            &clips_dir,
            &stems_dir,
            source_kind,
            target_loop_id.as_deref(),
            source_loop_id.as_deref(),
            source_track_id.as_deref(),
            n_bins,
        )
        .map_err(err_str)
    })
    .await
}

// =============================================================================
// Live Real-Time AU & VST3 Plugin Hosting (FX Rack Units + Instrument Lanes)
// =============================================================================

#[tauri::command]
pub async fn list_audio_plugins(
    state: State<'_, AppState>,
    refresh: Option<bool>,
) -> Result<Vec<PluginDescriptor>, String> {
    let engine = Arc::clone(&state.engine);
    let do_refresh = refresh.unwrap_or(false);
    blocking(move || Ok(engine.list_plugins(do_refresh))).await
}

#[tauri::command]
pub async fn load_fx_plugin(
    state: State<'_, AppState>,
    unit: usize,
    plugin_id: String,
    open_editor: Option<bool>,
) -> Result<PluginSlotSnapshot, String> {
    let engine = Arc::clone(&state.engine);
    let auto_open = open_editor.unwrap_or(true);
    blocking(move || {
        let snap = engine.load_fx_plugin(unit, &plugin_id).map_err(err_str)?;
        if auto_open {
            let _ = engine.open_fx_plugin_editor(unit);
        }
        Ok(snap)
    })
    .await
}

#[tauri::command]
pub async fn unload_fx_plugin(state: State<'_, AppState>, unit: usize) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    blocking(move || {
        engine.unload_fx_plugin(unit);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn open_fx_plugin_editor(state: State<'_, AppState>, unit: usize) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    blocking(move || engine.open_fx_plugin_editor(unit).map_err(err_str)).await
}

#[tauri::command]
pub async fn close_fx_plugin_editor(state: State<'_, AppState>, unit: usize) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    blocking(move || {
        engine.close_fx_plugin_editor(unit);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn get_fx_plugin_params(
    state: State<'_, AppState>,
    unit: usize,
) -> Result<Vec<PluginParamInfo>, String> {
    let engine = Arc::clone(&state.engine);
    blocking(move || Ok(engine.get_fx_plugin_params(unit))).await
}

#[tauri::command]
pub async fn set_fx_plugin_param(
    state: State<'_, AppState>,
    unit: usize,
    param_id: u64,
    value: f32,
) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    blocking(move || engine.set_fx_plugin_param(unit, param_id, value).map_err(err_str)).await
}

#[tauri::command]
pub fn set_lane_mode(state: State<'_, AppState>, lane: usize, mode: LaneMode) {
    state.engine.set_lane_mode(lane, mode);
}

#[tauri::command]
pub async fn load_lane_instrument(
    state: State<'_, AppState>,
    lane: usize,
    plugin_id: String,
    open_editor: Option<bool>,
) -> Result<PluginSlotSnapshot, String> {
    let engine = Arc::clone(&state.engine);
    let auto_open = open_editor.unwrap_or(true);
    blocking(move || {
        let snap = engine.load_lane_instrument(lane, &plugin_id).map_err(err_str)?;
        if auto_open {
            let _ = engine.open_lane_instrument_editor(lane);
        }
        Ok(snap)
    })
    .await
}

#[tauri::command]
pub async fn unload_lane_instrument(state: State<'_, AppState>, lane: usize) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    blocking(move || {
        engine.unload_lane_instrument(lane);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn open_lane_instrument_editor(
    state: State<'_, AppState>,
    lane: usize,
) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    blocking(move || engine.open_lane_instrument_editor(lane).map_err(err_str)).await
}

#[tauri::command]
pub async fn close_lane_instrument_editor(
    state: State<'_, AppState>,
    lane: usize,
) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    blocking(move || {
        engine.close_lane_instrument_editor(lane);
        Ok(())
    })
    .await
}

#[tauri::command]
pub fn set_lane_instrument_enabled(state: State<'_, AppState>, lane: usize, enabled: bool) {
    state.engine.set_lane_instrument_enabled(lane, enabled);
}

#[tauri::command]
pub fn send_lane_midi_note(
    state: State<'_, AppState>,
    lane: usize,
    note: u8,
    velocity: u8,
    note_on: bool,
) {
    let ev = if note_on {
        PluginMidiEvent::note_on(0, note, velocity)
    } else {
        PluginMidiEvent::note_off(0, note)
    };
    state.engine.send_lane_midi(lane, ev);
}

#[tauri::command]
pub fn send_lane_midi_cc(state: State<'_, AppState>, lane: usize, cc: u8, value: u8) {
    state
        .engine
        .send_lane_midi(lane, PluginMidiEvent::cc(0, cc, value));
}

#[tauri::command]
pub async fn get_lane_instrument_params(
    state: State<'_, AppState>,
    lane: usize,
) -> Result<Vec<PluginParamInfo>, String> {
    let engine = Arc::clone(&state.engine);
    blocking(move || Ok(engine.get_lane_instrument_params(lane))).await
}

#[tauri::command]
pub async fn set_lane_instrument_param(
    state: State<'_, AppState>,
    lane: usize,
    param_id: u64,
    value: f32,
) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    blocking(move || {
        engine
            .set_lane_instrument_param(lane, param_id, value)
            .map_err(err_str)
    })
    .await
}

#[derive(Debug, Clone, Serialize)]
pub struct ExportedPluginSampleDto {
    pub path: String,
    pub filename: String,
    pub bpm: f64,
    pub duration_sec: f64,
}

/// Export a clean, exact-length 16-bit stereo WAV of a MashedUp sample (combining its active
/// stems without ±1s DSP padding wings) ready to drag directly into sampler/slicer instruments
/// like Virtual Riot Superslicer or AUSampler!
#[tauri::command]
pub async fn export_sample_for_plugin(
    state: State<'_, AppState>,
    loop_id: String,
    reveal: Option<bool>,
) -> Result<ExportedPluginSampleDto, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let clips_dir = state.sample_clips_dir.clone();
    let do_reveal = reveal.unwrap_or(true);

    blocking(move || {
        let meta = store.get_loop_slot_meta(&loop_id).map_err(err_str)?;
        let active_stems = canonicalize_active_stems(meta.stem_type, &meta.active_stems);
        let eff_grid = effective_beatgrid_for_loop(
            &meta.beatgrid,
            meta.start_beat,
            meta.end_beat,
            meta.bpm,
        );
        let start_sec = meta
            .start_sec
            .unwrap_or_else(|| eff_grid.beat_time(meta.start_beat));
        let end_sec = meta
            .end_sec
            .unwrap_or_else(|| eff_grid.beat_time(meta.end_beat));
        if !(end_sec > start_sec + 0.02) {
            return Err("Sample duration is too short to export".to_string());
        }

        let cache = engine.buffer_cache();
        let mut buffers: Vec<Arc<StereoBuffer>> = Vec::new();
        for stem in &active_stems {
            if let Some(ref p) = meta.stem_file_paths[stem.index()] {
                let buf = cache
                    .get_or_decode_with_offset(Path::new(p), meta.clip_offset_sec)
                    .map_err(err_str)?;
                buffers.push(buf);
            }
        }
        if buffers.is_empty() {
            let buf = cache
                .get_or_decode_with_offset(Path::new(&meta.stem_file_path), meta.clip_offset_sec)
                .map_err(err_str)?;
            buffers.push(buf);
        }

        let sr = buffers[0].sample_rate.max(44100);
        let start_frame = (start_sec.max(0.0) * sr as f64).round() as usize;
        let end_frame = ((end_sec * sr as f64).round() as usize).max(start_frame + 1);
        let total_frames = end_frame - start_frame;

        let mut mix_l = vec![0.0f32; total_frames];
        let mut mix_r = vec![0.0f32; total_frames];
        for buf in &buffers {
            let offset = buf.start_frame_offset;
            let len = buf.num_frames();
            for i in 0..total_frames {
                let global_idx = start_frame + i;
                if global_idx >= offset {
                    let local = global_idx - offset;
                    if local < len {
                        mix_l[i] += buf.samples[local * 2];
                        mix_r[i] += buf.samples[local * 2 + 1];
                    }
                }
            }
        }

        // Gentle peak normalization safeguard so summed stems never hard-clip
        let peak = mix_l
            .iter()
            .chain(mix_r.iter())
            .fold(0.0f32, |m, &x| m.max(x.abs()));
        let scale = if peak > 0.98 { 0.98 / peak } else { 1.0 };

        let exports_dir = clips_dir
            .parent()
            .unwrap_or(&clips_dir)
            .join("plugin_exports");
        std::fs::create_dir_all(&exports_dir).map_err(err_str)?;

        let bpm = meta.bpm.unwrap_or_else(|| eff_grid.avg_bpm).round();
        let clean_name: String = format!("{}_{}", meta.track_title, meta.label)
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let trimmed: String = clean_name
            .split('_')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("_")
            .chars()
            .take(56)
            .collect();
        let filename = format!(
            "{}_{}bpm.wav",
            if trimmed.is_empty() { "sample" } else { &trimmed },
            bpm as i64
        );
        let out_path = exports_dir.join(&filename);

        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: sr,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&out_path, spec).map_err(err_str)?;
        for i in 0..total_frames {
            let l = (mix_l[i] * scale).clamp(-1.0, 1.0);
            let r = (mix_r[i] * scale).clamp(-1.0, 1.0);
            writer
                .write_sample((l * i16::MAX as f32).round() as i16)
                .map_err(err_str)?;
            writer
                .write_sample((r * i16::MAX as f32).round() as i16)
                .map_err(err_str)?;
        }
        writer.finalize().map_err(err_str)?;

        #[cfg(target_os = "macos")]
        if do_reveal {
            let _ = std::process::Command::new("open")
                .arg("-R")
                .arg(&out_path)
                .spawn();
        }

        Ok(ExportedPluginSampleDto {
            path: out_path.to_string_lossy().to_string(),
            filename,
            bpm,
            duration_sec: total_frames as f64 / sr as f64,
        })
    })
    .await
}

// =============================================================================
// Loopable MIDI Cards CRUD, Live Slot Sync, Instrument & Audition Commands
// =============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SamplerBufferCacheKey {
    loop_id: String,
    active_stem_mask: u8,
    start_sec_bits: u64,
    end_sec_bits: u64,
    clip_offset_bits: u64,
}

static SAMPLER_BUFFER_CACHE: OnceLock<Mutex<HashMap<SamplerBufferCacheKey, Arc<StereoBuffer>>>> =
    OnceLock::new();

fn sampler_cache() -> &'static Mutex<HashMap<SamplerBufferCacheKey, Arc<StereoBuffer>>> {
    SAMPLER_BUFFER_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Decode, slice, and mix the active stems of a Sample Library loop into a clean zero-offset
/// `Arc<StereoBuffer>` suitable for polyphonic MIDI Sampler playback.
fn resolve_sampler_buffer(
    store: &LibraryStore,
    engine: &AudioEngine,
    loop_id: &str,
) -> Result<(Arc<StereoBuffer>, u8, bool), String> {
    let meta = store.get_loop_slot_meta(loop_id).map_err(err_str)?;
    let active_stems = canonicalize_active_stems(meta.stem_type, &meta.active_stems);
    let active_stem_mask = stems_to_mask(&active_stems);
    let has_vocals = active_stems.contains(&StemType::Vocals);
    let default_root = if has_pitched_stem(&active_stems) {
        default_root_note_for_camelot(meta.camelot_key.as_deref())
    } else {
        60
    };

    let eff_grid = effective_beatgrid_for_loop(
        &meta.beatgrid,
        meta.start_beat,
        meta.end_beat,
        meta.bpm,
    );
    let start_sec = meta
        .start_sec
        .unwrap_or_else(|| eff_grid.beat_time(meta.start_beat))
        .max(0.0);
    let end_sec = meta
        .end_sec
        .unwrap_or_else(|| eff_grid.beat_time(meta.end_beat));
    if !(end_sec > start_sec + 0.015) {
        return Err("Sample duration is too short for MIDI sampler playback".to_string());
    }

    let cache_key = SamplerBufferCacheKey {
        loop_id: loop_id.to_string(),
        active_stem_mask,
        start_sec_bits: start_sec.to_bits(),
        end_sec_bits: end_sec.to_bits(),
        clip_offset_bits: meta.clip_offset_sec.to_bits(),
    };
    if let Some(hit) = sampler_cache().lock().unwrap().get(&cache_key).cloned() {
        return Ok((hit, default_root, has_vocals));
    }

    let cache = engine.buffer_cache();
    let mut buffers: Vec<Arc<StereoBuffer>> = Vec::new();
    for stem in &active_stems {
        if let Some(ref p) = meta.stem_file_paths[stem.index()] {
            let buf = cache
                .get_or_decode_with_offset(Path::new(p), meta.clip_offset_sec)
                .map_err(err_str)?;
            buffers.push(buf);
        }
    }
    if buffers.is_empty() {
        let buf = cache
            .get_or_decode_with_offset(Path::new(&meta.stem_file_path), meta.clip_offset_sec)
            .map_err(err_str)?;
        buffers.push(buf);
    }

    let sr = buffers[0].sample_rate.max(44100);
    let start_frame = (start_sec * sr as f64).round() as usize;
    let max_frames = (sr as usize).saturating_mul(60);
    let end_frame = ((end_sec * sr as f64).round() as usize)
        .max(start_frame + 1)
        .min(start_frame.saturating_add(max_frames));
    let total_frames = end_frame - start_frame;

    let mut interleaved = vec![0.0f32; total_frames * 2];
    for buf in &buffers {
        let offset = buf.start_frame_offset;
        let len = buf.num_frames();
        for i in 0..total_frames {
            let global_idx = start_frame + i;
            if global_idx >= offset {
                let local = global_idx - offset;
                if local < len {
                    interleaved[i * 2] += buf.samples[local * 2];
                    interleaved[i * 2 + 1] += buf.samples[local * 2 + 1];
                }
            }
        }
    }

    // Peak-safe safeguard so summed stems never hard-clip when played polyphonically
    let peak = interleaved
        .iter()
        .fold(0.0f32, |m, &x| m.max(x.abs()));
    if peak > 0.96 {
        let scale = 0.96 / peak;
        for s in &mut interleaved {
            *s *= scale;
        }
    }

    let arc = Arc::new(StereoBuffer {
        sample_rate: sr,
        samples: interleaved,
        start_frame_offset: 0,
    });
    {
        let mut map = sampler_cache().lock().unwrap();
        if map.len() >= 64 {
            map.clear();
        }
        map.insert(cache_key, Arc::clone(&arc));
    }
    Ok((arc, default_root, has_vocals))
}

/// Convert `MidiClipDto` into `MidiSlotMeta` and hydrate its decoded sample PCM buffer
/// whenever `instrument_format == "sampler"` (`instrument_id == "sample:<loop_id>"`).
fn hydrate_midi_slot_meta(
    store: &LibraryStore,
    engine: &AudioEngine,
    clip: &MidiClipDto,
) -> MidiSlotMeta {
    let mut meta = clip.to_slot_meta();
    if let Some(loop_id) = meta.instrument_id.strip_prefix("sample:") {
        if let Ok((buf, _, _)) = resolve_sampler_buffer(store, engine, loop_id) {
            meta.sampler_buffer = Some(buf);
        }
    }
    meta
}

#[tauri::command]
pub fn list_builtin_instruments(state: State<'_, AppState>) -> Vec<BuiltInInstrumentInfo> {
    state.engine.list_builtin_instruments()
}

#[tauri::command]
pub async fn list_midi_clips(state: State<'_, AppState>) -> Result<Vec<MidiClipDto>, String> {
    let store = Arc::clone(&state.store);
    blocking(move || store.list_midi_clips().map_err(err_str)).await
}

#[tauri::command]
pub async fn get_midi_clip(
    state: State<'_, AppState>,
    clip_id: String,
) -> Result<Option<MidiClipDto>, String> {
    let store = Arc::clone(&state.store);
    blocking(move || store.get_midi_clip(&clip_id).map_err(err_str)).await
}

#[tauri::command]
pub async fn create_midi_clip(
    state: State<'_, AppState>,
    app: AppHandle,
    input: CreateMidiClipInput,
    target_lane: Option<usize>,
    target_slot: Option<usize>,
) -> Result<MidiClipDto, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let clip = blocking(move || {
        let created = store.create_midi_clip(input).map_err(err_str)?;
        if let (Some(lane), Some(slot)) = (target_lane, target_slot) {
            let meta = hydrate_midi_slot_meta(&store, &engine, &created);
            engine
                .load_midi_into_slot(lane, slot, meta)
                .map_err(err_str)?;
        }
        Ok(created)
    })
    .await?;
    let _ = app.emit("mashedup://midi-clips-updated", true);
    Ok(clip)
}

#[tauri::command]
pub async fn update_midi_clip(
    state: State<'_, AppState>,
    app: AppHandle,
    input: UpdateMidiClipInput,
) -> Result<MidiClipDto, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let updated = blocking(move || {
        let clip = store.update_midi_clip(input).map_err(err_str)?;
        let meta = hydrate_midi_slot_meta(&store, &engine, &clip);
        let _ = engine.refresh_midi_clip_if_loaded(meta);
        Ok(clip)
    })
    .await?;
    let _ = app.emit("mashedup://midi-clips-updated", true);
    Ok(updated)
}

#[tauri::command]
pub async fn delete_midi_clip(
    state: State<'_, AppState>,
    app: AppHandle,
    clip_id: String,
) -> Result<(), String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    blocking(move || {
        // Clear any bank slots currently referencing this deleted MIDI clip
        let tel = engine.telemetry();
        for lane in &tel.lanes {
            for slot in &lane.slots {
                if slot.slot_kind == SlotKind::Midi
                    && slot.midi_clip_id.as_deref() == Some(clip_id.as_str())
                {
                    engine.clear_slot(lane.lane, slot.slot_order);
                }
            }
        }
        store.delete_midi_clip(&clip_id).map_err(err_str)
    })
    .await?;
    let _ = app.emit("mashedup://midi-clips-updated", true);
    Ok(())
}

#[tauri::command]
pub async fn load_midi_clip_to_slot(
    state: State<'_, AppState>,
    lane: usize,
    slot: usize,
    clip_id: String,
) -> Result<MidiClipDto, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    blocking(move || {
        let clip = store
            .get_midi_clip(&clip_id)
            .map_err(err_str)?
            .ok_or_else(|| format!("MIDI clip not found: {clip_id}"))?;
        let meta = hydrate_midi_slot_meta(&store, &engine, &clip);
        engine
            .load_midi_into_slot(lane, slot, meta)
            .map_err(err_str)?;
        Ok(clip)
    })
    .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn set_midi_clip_instrument(
    state: State<'_, AppState>,
    app: AppHandle,
    clip_id: String,
    instrument_id: String,
    instrument_name: String,
    instrument_format: String,
    is_drum_kit: bool,
    sampler_root_note: Option<i32>,
    sampler_pitch_mode: Option<String>,
    sampler_preserve_formants: Option<bool>,
    sampler_one_shot: Option<bool>,
    target_lane: Option<usize>,
    target_slot: Option<usize>,
    open_editor: Option<bool>,
) -> Result<MidiClipDto, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let auto_open = open_editor.unwrap_or(false);
    let updated = blocking(move || {
        // Pre-resolve library sample buffer & default Camelot root note when selecting a sample!
        let mut resolved_buf: Option<Arc<StereoBuffer>> = None;
        let mut auto_root_note = sampler_root_note;
        let mut auto_preserve_formants = sampler_preserve_formants;
        if instrument_format == "sampler" {
            if let Some(loop_id) = instrument_id.strip_prefix("sample:") {
                let (buf, default_root, has_vocals) =
                    resolve_sampler_buffer(&store, &engine, loop_id)?;
                resolved_buf = Some(buf);
                if auto_root_note.is_none() {
                    auto_root_note = Some(default_root as i32);
                }
                if auto_preserve_formants.is_none() {
                    auto_preserve_formants = Some(has_vocals);
                }
            }
        }

        let clip = store
            .update_midi_clip(UpdateMidiClipInput {
                id: clip_id,
                instrument_id: Some(instrument_id),
                instrument_name: Some(instrument_name),
                instrument_format: Some(instrument_format.clone()),
                clear_plugin_state: true,
                is_drum_kit: Some(is_drum_kit),
                sampler_root_note: auto_root_note,
                sampler_pitch_mode,
                sampler_preserve_formants: auto_preserve_formants,
                sampler_one_shot,
                ..Default::default()
            })
            .map_err(err_str)?;
        let mut meta = clip.to_slot_meta();
        if resolved_buf.is_some() {
            meta.sampler_buffer = resolved_buf;
        } else if meta.instrument_id.starts_with("sample:") {
            meta = hydrate_midi_slot_meta(&store, &engine, &clip);
        }
        engine
            .refresh_midi_clip_if_loaded(meta)
            .map_err(err_str)?;
        if auto_open && (instrument_format == "au" || instrument_format == "vst3") {
            if let (Some(lane), Some(slot)) = (target_lane, target_slot) {
                let _ = engine.open_slot_midi_plugin_editor(lane, slot);
            }
        }
        Ok(clip)
    })
    .await?;
    let _ = app.emit("mashedup://midi-clips-updated", true);
    Ok(updated)
}

#[tauri::command]
pub async fn open_slot_midi_plugin_editor(
    state: State<'_, AppState>,
    lane: usize,
    slot: usize,
) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    blocking(move || engine.open_slot_midi_plugin_editor(lane, slot).map_err(err_str)).await
}

#[tauri::command]
pub async fn close_slot_midi_plugin_editor(
    state: State<'_, AppState>,
    lane: usize,
    slot: usize,
) -> Result<(), String> {
    let engine = Arc::clone(&state.engine);
    blocking(move || {
        engine.close_slot_midi_plugin_editor(lane, slot);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn save_slot_midi_plugin_state(
    state: State<'_, AppState>,
    lane: usize,
    slot: usize,
    clip_id: String,
) -> Result<bool, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    blocking(move || {
        if let Some(b64) = engine.capture_slot_midi_plugin_state(lane, slot) {
            store
                .update_midi_clip(UpdateMidiClipInput {
                    id: clip_id,
                    plugin_state_b64: Some(b64),
                    ..Default::default()
                })
                .map_err(err_str)?;
            Ok(true)
        } else {
            Ok(false)
        }
    })
    .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn audition_midi_note(
    state: State<'_, AppState>,
    instrument_id: String,
    pitch: u8,
    velocity: u8,
    note_on: bool,
    lane: Option<usize>,
    slot: Option<usize>,
    sampler_root_note: Option<i32>,
    sampler_pitch_mode: Option<String>,
    sampler_preserve_formants: Option<bool>,
    sampler_one_shot: Option<bool>,
) -> Result<(), String> {
    let hint = match (lane, slot) {
        (Some(l), Some(s)) => Some((l, s)),
        _ => None,
    };
    if !instrument_id.starts_with("sample:") {
        state.engine.audition_midi_note(
            hint,
            &instrument_id,
            pitch,
            velocity,
            note_on,
            None,
            SamplerConfig::default(),
        );
        return Ok(());
    }

    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    blocking(move || {
        let loop_id = instrument_id
            .strip_prefix("sample:")
            .unwrap_or(&instrument_id);
        let (buf, default_root, has_vocals) =
            resolve_sampler_buffer(&store, &engine, loop_id)?;
        let cfg = SamplerConfig {
            root_note: sampler_root_note
                .map(|n| n.clamp(0, 127) as u8)
                .unwrap_or(default_root),
            pitch_mode: sampler_pitch_mode
                .as_deref()
                .map(SamplerPitchMode::from_str_name)
                .unwrap_or(SamplerPitchMode::Repitch),
            preserve_formants: sampler_preserve_formants.unwrap_or(has_vocals),
            one_shot: sampler_one_shot.unwrap_or(false),
        };
        engine.audition_midi_note(
            hint,
            &instrument_id,
            pitch,
            velocity,
            note_on,
            Some(buf),
            cfg,
        );
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn start_midi_preview(
    state: State<'_, AppState>,
    clip_id: String,
    lane: Option<usize>,
    slot: Option<usize>,
) -> Result<(), String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let hint = match (lane, slot) {
        (Some(l), Some(s)) => Some((l, s)),
        _ => None,
    };
    blocking(move || {
        let clip = store
            .get_midi_clip(&clip_id)
            .map_err(err_str)?
            .ok_or_else(|| format!("MIDI clip not found: {clip_id}"))?;
        let meta = hydrate_midi_slot_meta(&store, &engine, &clip);
        engine
            .start_midi_preview(meta, hint)
            .map_err(err_str)
    })
    .await
}

#[tauri::command]
pub fn stop_midi_preview(state: State<'_, AppState>) {
    state.engine.stop_midi_preview();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_guard_blocks_imported_sample_set_tracks_and_clip_paths() {
        let tmp = std::env::temp_dir().join(format!(
            "mashedup_cmd_prepare_guard_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let clips_dir = tmp.join("sample_clips");
        let clip_loop_dir = clips_dir.join("setloop_abcdef123456");
        std::fs::create_dir_all(&clip_loop_dir).unwrap();
        let clip_drums = clip_loop_dir.join("drums.flac");
        std::fs::write(&clip_drums, b"dummy").unwrap();

        let normal_audio = tmp.join("my_song.flac");
        std::fs::write(&normal_audio, b"dummy").unwrap();

        let store = crate::db::LibraryStore::open(tmp.join("library.db")).unwrap();
        store
            .upsert_set_imported_track(
                "set_1234567890ab",
                &clip_drums.to_string_lossy(),
                "Imported Set Track",
                "DJ",
                8.0,
                124.0,
                "A minor",
                "8A",
                false,
                None,
                &[0.0, 0.5],
                &[0],
                &[],
                &[],
            )
            .unwrap();

        // Imported set_ track pointing to drums.flac inside sample_clips_dir is blocked
        assert!(is_imported_set_or_clip_path(
            &store,
            &clips_dir,
            &clip_drums.to_string_lossy()
        )
        .unwrap());

        // Synthetic set:// path is blocked
        assert!(is_imported_set_or_clip_path(&store, &clips_dir, "set://abc/track1").unwrap());

        // Any raw file inside sample_clips_dir is blocked
        let raw_clip = clips_dir.join("some_clip.flac");
        std::fs::write(&raw_clip, b"dummy").unwrap();
        assert!(is_imported_set_or_clip_path(
            &store,
            &clips_dir,
            &raw_clip.to_string_lossy()
        )
        .unwrap());

        // Normal song outside sample_clips_dir is allowed
        assert!(!is_imported_set_or_clip_path(
            &store,
            &clips_dir,
            &normal_audio.to_string_lossy()
        )
        .unwrap());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
