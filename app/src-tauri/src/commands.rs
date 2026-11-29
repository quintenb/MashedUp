//! Complete Tauri v2 IPC command surface connecting React UI <-> Rust Audio Engine, SQLite, Ingest & Hardware.
//!
//! Performance invariant:
//! - Every command that performs disk I/O, SQLite access, audio decoding, CoreAudio/CoreMIDI/USB
//!   enumeration, or CPU work is `async` and runs off the macOS main thread via
//!   `tauri::async_runtime::spawn_blocking` so the UI NEVER blocks or beachballs!

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use chrono::Utc;
use mashedup_audio_engine::decoder::StereoBuffer;
use mashedup_audio_engine::engine::AudioEngine;
use mashedup_audio_engine::midi::{MidiBinding, MidiTarget};
use mashedup_audio_engine::types::{
    AudioDeviceInfo, AudioRoutingConfig, BeatDivision, BeatFxKind, ColorFxKind, CrossfaderAssign,
    DeckId, EngineTelemetry, QuantizeMode, RecorderFormat, StemType, WarpMode,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::db::{
    resolve_stem_file, CreateSamplePackInput, LoopDto, LoopFilterQuery, LoopUpdateInput,
    MashupSceneDto, MashupSetDto, NewLoopInput, SamplePackDto, SectionDto, SectionStemStats,
    TrackDetailDto, TrackDto, UpdateSamplePackInput,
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
use crate::library_files::{self, FolderNodeDto, LibraryRowDto};
use crate::sample_packs::{
    self, HubPackDetailDto, HubPackSummary, PackManifest, PublishPackResultDto,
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
// Real-Time Engine, Transport & Deck Controls (lock-free / O(1) push)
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
pub fn set_master_deck(state: State<'_, AppState>, deck: DeckId) {
    state.engine.set_master_deck(deck);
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
pub fn set_crossfader(state: State<'_, AppState>, pos: f32) {
    state.engine.set_crossfader(pos);
}

#[tauri::command]
pub fn stop_all(state: State<'_, AppState>) {
    state.engine.stop_all();
}

#[tauri::command]
pub async fn load_loop_to_slot(
    state: State<'_, AppState>,
    deck: DeckId,
    slot: usize,
    loop_id: String,
) -> Result<(), String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    blocking(move || {
        let meta = store.get_loop_slot_meta(&loop_id).map_err(err_str)?;
        engine.load_loop_into_slot(deck, slot, meta).map_err(err_str)
    })
    .await
}

/// Load all 4 stem columns (up to 8 energy-ordered loops each) of a track onto a Remix Deck!
/// Uses single-query metadata lookup + parallel cached decoding (4 stems max, not 19 serial decodes).
#[tauri::command]
pub async fn load_track_to_deck(
    state: State<'_, AppState>,
    deck: DeckId,
    track_id: String,
) -> Result<usize, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    blocking(move || {
        let metas = store.get_track_loop_metas(&track_id).map_err(err_str)?;
        engine.load_loops_batch(deck, true, metas).map_err(err_str)
    })
    .await
}

#[tauri::command]
pub fn clear_slot(state: State<'_, AppState>, deck: DeckId, stem: StemType, slot: usize) {
    state.engine.clear_slot(deck, stem, slot);
}

#[tauri::command]
pub fn trigger_slot(state: State<'_, AppState>, deck: DeckId, stem: StemType, slot: usize) {
    state.engine.trigger_slot(deck, stem, slot);
}

#[tauri::command]
pub fn toggle_slot(state: State<'_, AppState>, deck: DeckId, stem: StemType, slot: usize) {
    state.engine.toggle_slot(deck, stem, slot);
}

#[tauri::command]
pub fn stop_column(state: State<'_, AppState>, deck: DeckId, stem: StemType) {
    state.engine.stop_column(deck, stem);
}

#[tauri::command]
pub fn stop_deck(state: State<'_, AppState>, deck: DeckId) {
    state.engine.stop_deck(deck);
}

#[tauri::command]
pub fn set_column_volume(state: State<'_, AppState>, deck: DeckId, stem: StemType, volume: f32) {
    state.engine.set_column_volume(deck, stem, volume);
}

#[tauri::command]
pub fn set_column_filter(state: State<'_, AppState>, deck: DeckId, stem: StemType, filter: f32) {
    state.engine.set_column_filter(deck, stem, filter);
}

#[tauri::command]
pub fn set_column_color_fx(
    state: State<'_, AppState>,
    deck: DeckId,
    stem: StemType,
    kind: ColorFxKind,
) {
    state.engine.set_column_color_fx(deck, stem, kind);
}

#[tauri::command]
pub fn set_column_mute(state: State<'_, AppState>, deck: DeckId, stem: StemType, muted: bool) {
    state.engine.set_column_mute(deck, stem, muted);
}

#[tauri::command]
pub fn set_column_cue(state: State<'_, AppState>, deck: DeckId, stem: StemType, cue: bool) {
    state.engine.set_column_cue(deck, stem, cue);
}

#[tauri::command]
pub fn set_slot_warp_mode(
    state: State<'_, AppState>,
    deck: DeckId,
    stem: StemType,
    slot: usize,
    mode: WarpMode,
) {
    state.engine.set_slot_warp_mode(deck, stem, slot, mode);
}

#[tauri::command]
pub fn set_slot_semitone_override(
    state: State<'_, AppState>,
    deck: DeckId,
    stem: StemType,
    slot: usize,
    semitones: i32,
) {
    state
        .engine
        .set_slot_semitone_override(deck, stem, slot, semitones);
}

#[tauri::command]
pub fn set_deck_volume(state: State<'_, AppState>, deck: DeckId, volume: f32) {
    state.engine.set_deck_volume(deck, volume);
}

#[tauri::command]
pub fn set_deck_trim(state: State<'_, AppState>, deck: DeckId, trim: f32) {
    state.engine.set_deck_trim(deck, trim);
}

#[tauri::command]
pub fn set_deck_eq(state: State<'_, AppState>, deck: DeckId, low: f32, mid: f32, high: f32) {
    state.engine.set_deck_eq(deck, low, mid, high);
}

#[tauri::command]
pub fn set_deck_filter(state: State<'_, AppState>, deck: DeckId, filter: f32) {
    state.engine.set_deck_filter(deck, filter);
}

#[tauri::command]
pub fn set_deck_color_fx(state: State<'_, AppState>, deck: DeckId, kind: ColorFxKind) {
    state.engine.set_deck_color_fx(deck, kind);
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
pub fn set_fx_unit_routing(
    state: State<'_, AppState>,
    unit: usize,
    deck_mask: u8,
    stem_mask: u8,
) {
    state.engine.set_fx_unit_routing(unit, deck_mask, stem_mask);
}

#[tauri::command]
pub fn set_deck_cue(state: State<'_, AppState>, deck: DeckId, cue: bool) {
    state.engine.set_deck_cue(deck, cue);
}

#[tauri::command]
pub fn set_deck_bpm(state: State<'_, AppState>, deck: DeckId, bpm: f64) {
    state.engine.set_deck_bpm(deck, bpm);
}

#[tauri::command]
pub fn set_deck_sync(state: State<'_, AppState>, deck: DeckId, sync: bool) {
    state.engine.set_deck_sync(deck, sync);
}

#[tauri::command]
pub fn set_deck_camelot(state: State<'_, AppState>, deck: DeckId, camelot: String) {
    state.engine.set_deck_camelot(deck, &camelot);
}

#[tauri::command]
pub fn set_deck_key_sync(state: State<'_, AppState>, deck: DeckId, key_sync: bool) {
    state.engine.set_deck_key_sync(deck, key_sync);
}

#[tauri::command]
pub fn set_deck_crossfader_assign(
    state: State<'_, AppState>,
    deck: DeckId,
    assign: CrossfaderAssign,
) {
    state.engine.set_deck_crossfader_assign(deck, assign);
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
        engine.start_cue_preview(meta, preload, sync).map_err(err_str)
    })
    .await
}

#[tauri::command]
pub fn set_cue_preview_stems(state: State<'_, AppState>, active_stems: Vec<StemType>) -> bool {
    state.engine.set_cue_preview_stems(&active_stems)
}

#[tauri::command]
pub fn stop_cue_preview(state: State<'_, AppState>) {
    state.engine.stop_cue_preview();
}

/// Decode all available separated stem buffers for a track in parallel via `AudioBufferCache`
/// so Prep whole-track playback supports live 6ms per-stem checkbox mute/unmute!
fn decode_track_stem_buffers(
    store: &crate::db::LibraryStore,
    engine: &AudioEngine,
    track_id: &str,
) -> Result<Option<[Option<Arc<StereoBuffer>>; 4]>, String> {
    let (stems_dir_opt, _) = store.get_track_stems_info(track_id).map_err(err_str)?;
    let Some(stems_dir) = stems_dir_opt else {
        return Ok(None);
    };
    let dir_path = Path::new(&stems_dir);
    let mut paths: [Option<PathBuf>; 4] = [None, None, None, None];
    for st in StemType::ALL {
        if let Ok(p) = resolve_stem_file(dir_path, st) {
            paths[st.index()] = Some(p);
        }
    }
    if paths.iter().all(|p| p.is_none()) {
        return Ok(None);
    }
    let cache = engine.buffer_cache();
    let decoded: [Option<Arc<StereoBuffer>>; 4] = std::thread::scope(|s| {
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
/// - Falls back to summing the 4 cached stems in parallel (e.g. demo tracks or moved source files).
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
        if let Some(stems) = decode_track_stem_buffers(&store, &engine, &track_id)? {
            let mask_stems = active_stems.unwrap_or_else(|| StemType::ALL.to_vec());
            engine.load_track_preview_stems(
                track_id,
                stems,
                &mask_stems,
                start_sec.unwrap_or(0.0),
                true,
            );
            return Ok(());
        }
        let buf = decode_full_track_buffer(&store, &engine, &track_id)?;
        engine.load_track_preview(track_id, buf, start_sec.unwrap_or(0.0), true);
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
        if let Some(stems) = decode_track_stem_buffers(&store, &engine, &track_id)? {
            let mask_stems = active_stems.unwrap_or_else(|| StemType::ALL.to_vec());
            engine.load_track_preview_stems(track_id, stems, &mask_stems, position_sec, false);
            return Ok(());
        }
        let buf = decode_full_track_buffer(&store, &engine, &track_id)?;
        engine.load_track_preview(track_id, buf, position_sec, false);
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
        let path = PathBuf::from(&file_path);
        if !path.is_file() {
            return Err(format!("Audio file not found: {file_path}"));
        }
        let buf = engine
            .buffer_cache()
            .get_or_decode(&path)
            .map_err(err_str)?;
        engine.load_track_preview(file_path, buf, start_sec.unwrap_or(0.0), true);
        Ok(())
    })
    .await
}

// ============================================================================
// Live Set Master WAV / FLAC Recorder & CoreAudio Multi-Channel Routing
// ============================================================================

#[tauri::command]
pub async fn start_recording(
    state: State<'_, AppState>,
    format: RecorderFormat,
) -> Result<String, String> {
    let engine = Arc::clone(&state.engine);
    let recordings_dir = state.recordings_dir.clone();
    blocking(move || {
        let ext = match format {
            RecorderFormat::Wav => "wav",
            RecorderFormat::Flac => "flac",
        };
        let stamp = Utc::now().format("%Y%m%d_%H%M%S");
        let out_path = recordings_dir.join(format!("mashedup_set_{stamp}.{ext}"));
        engine.start_recording(out_path, format).map_err(err_str)
    })
    .await
}

#[tauri::command]
pub async fn stop_recording(state: State<'_, AppState>) -> Result<Option<String>, String> {
    let engine = Arc::clone(&state.engine);
    blocking(move || engine.stop_recording().map_err(err_str)).await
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
pub async fn save_mashup_set(
    state: State<'_, AppState>,
    name: String,
) -> Result<MashupSetDto, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let scenes = Arc::clone(&state.scenes);
    blocking(move || {
        let tel = engine.telemetry();
        let decks_state: Vec<Vec<Vec<Option<String>>>> = tel
            .decks
            .iter()
            .map(|d| {
                d.columns
                    .iter()
                    .map(|c| c.slots.iter().map(|s| s.loop_id.clone()).collect())
                    .collect()
            })
            .collect();

        let set = MashupSetDto {
            id: format!("set_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
            name: if name.trim().is_empty() {
                "Untitled Mashup Set".into()
            } else {
                name.trim().to_string()
            },
            master_bpm: tel.master_bpm,
            master_camelot: tel.master_camelot,
            decks_state: serde_json::to_value(decks_state).map_err(err_str)?,
            scenes: scenes.lock().unwrap().clone(),
            updated_at: Utc::now().to_rfc3339(),
        };
        store.save_mashup_set(&set).map_err(err_str)?;
        Ok(set)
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
            .ok_or_else(|| format!("Mashup Set not found: {set_id}"))?;

        engine.stop_all();

        if let Ok(decks_loops) =
            serde_json::from_value::<Vec<Vec<Vec<Option<String>>>>>(set.decks_state.clone())
        {
            for (di, deck) in DeckId::ALL.into_iter().enumerate() {
                let mut deck_metas = Vec::new();
                for si in 0..4 {
                    for slot in 0..8 {
                        if let Some(lid) = decks_loops
                            .get(di)
                            .and_then(|d| d.get(si))
                            .and_then(|c| c.get(slot))
                            .and_then(|x| x.as_ref())
                        {
                            if let Ok(mut meta) = store.get_loop_slot_meta(lid) {
                                meta.slot_order = slot;
                                deck_metas.push(meta);
                            }
                        }
                    }
                }
                let _ = engine.load_loops_batch(deck, true, deck_metas);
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
    blocking(move || store.delete_track(&track_id).map_err(err_str)).await
}

#[tauri::command]
pub async fn enqueue_ingest(
    state: State<'_, AppState>,
    app: AppHandle,
    paths: Vec<String>,
    force_stems: Option<bool>,
    backend_override: Option<String>,
    quick_mode: Option<bool>,
) -> Result<Vec<IngestJobDto>, String> {
    let ingest = Arc::clone(&state.ingest);
    let force = force_stems.unwrap_or(false);
    let quick = quick_mode.unwrap_or(false);
    let cleaned_override = backend_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalize_stem_backend);
    blocking(move || Ok(ingest.enqueue_with_options(paths, force, cleaned_override, quick, app)))
        .await
}

#[tauri::command]
pub fn get_ingest_jobs(state: State<'_, AppState>) -> Vec<IngestJobDto> {
    state.ingest.list_jobs()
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
    let ai = use_ai.unwrap_or(true);
    let replace = replace_pinned.unwrap_or(false);
    let result = blocking(move || {
        ingest
            .reselect_track_loops(&track_id, ai, replace, model.as_deref())
            .map_err(err_str)
    })
    .await?;
    let _ = app.emit("mashedup://library-updated", true);
    Ok(result)
}

#[derive(Debug, Clone, Serialize)]
pub struct StemWaveformsDto {
    pub drums: Vec<f32>,
    pub bass: Vec<f32>,
    pub melody: Vec<f32>,
    pub vocals: Vec<f32>,
    pub duration_sec: f64,
}

/// Fast metadata fingerprint for a track's 4 stem files so SQLite waveform cache auto-invalidates on re-analysis.
fn stem_paths_and_fingerprint(dir_path: &Path) -> ([Option<PathBuf>; 4], String) {
    let mut paths: [Option<PathBuf>; 4] = [None, None, None, None];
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

/// Fast non-blocking 4-stem waveform peak loader:
/// 1. Checks persistent SQLite `waveform_cache` (< 1ms!) and spawns background stem prefetch into RAM.
/// 2. On first load, decodes all 4 stems IN PARALLEL off the main thread via `AudioBufferCache`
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
    let n_bins = bins.unwrap_or(600).clamp(64, 16000);

    blocking(move || {
        let (stems_dir_opt, db_duration) =
            store.get_track_stems_info(&track_id).map_err(err_str)?;
        let stems_dir = stems_dir_opt.ok_or_else(|| "Track has no stems directory".to_string())?;
        let dir_path = Path::new(&stems_dir);
        let (stem_paths, fingerprint) = stem_paths_and_fingerprint(dir_path);

        // 1. Instant SQLite waveform cache hit (< 1ms!)
        if let Some((drums, bass, melody, vocals, duration_sec)) =
            store.get_cached_waveforms(&track_id, n_bins, &fingerprint)
        {
            // Quietly pre-warm the 4 stems into RAM AudioBufferCache on a background thread
            // so clicking ANY sample in Prep auditions in < 1ms!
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
                bass,
                melody,
                vocals,
                duration_sec,
            });
        }

        // 2. Cache miss: decode all 4 stems in PARALLEL via AudioBufferCache + compute peaks!
        let cache = engine.buffer_cache();
        let results: [(Vec<f32>, f64); 4] = std::thread::scope(|s| {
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
                it.next().unwrap(),
            ]
        });

        let [drums_r, bass_r, melody_r, vocals_r] = results;
        let duration_sec = if db_duration > 0.0 {
            db_duration
        } else {
            drums_r
                .1
                .max(bass_r.1)
                .max(melody_r.1)
                .max(vocals_r.1)
        };

        // Persist computed peaks in SQLite so future opens & restarts are < 1ms!
        let _ = store.put_cached_waveforms(
            &track_id,
            n_bins,
            &fingerprint,
            duration_sec,
            &drums_r.0,
            &bass_r.0,
            &melody_r.0,
            &vocals_r.0,
        );

        Ok(StemWaveformsDto {
            drums: drums_r.0,
            bass: bass_r.0,
            melody: melody_r.0,
            vocals: vocals_r.0,
            duration_sec,
        })
    })
    .await
}

/// Non-blocking fire-and-forget pre-warmer for a track's 4 stem buffers in RAM.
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

fn median_beat_duration(beat_times: &[f64], avg_bpm: Option<f64>) -> f64 {
    if beat_times.len() >= 2 {
        let mut diffs: Vec<f64> = beat_times
            .windows(2)
            .map(|w| w[1] - w[0])
            .filter(|&d| d.is_finite() && d > 0.05)
            .collect();
        if !diffs.is_empty() {
            diffs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            return diffs[diffs.len() / 2];
        }
    }
    60.0 / avg_bpm.unwrap_or(120.0).max(20.0)
}

fn percentile_sorted(sorted: &[f64], pct: f64) -> f64 {
    if sorted.is_empty() {
        return -120.0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let pos = (pct / 100.0) * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    let frac = pos - lo as f64;
    sorted[lo] + (sorted[hi] - sorted[lo]) * frac
}

/// Evaluate per-section acoustic activity for all 4 stems using the RAM `AudioBufferCache`.
fn compute_sections_stem_activity(
    stems_dir: &Path,
    beat_times: &[f64],
    duration_sec: f64,
    avg_bpm: Option<f64>,
    sections: &[SectionDto],
    cache: &mashedup_audio_engine::decoder::AudioBufferCache,
) -> Option<Vec<std::collections::HashMap<String, SectionStemStats>>> {
    if sections.is_empty() {
        return Some(Vec::new());
    }

    let mut stem_buffers: [Option<Arc<mashedup_audio_engine::decoder::StereoBuffer>>; 4] =
        [None, None, None, None];
    let mut any_loaded = false;
    for st in StemType::ALL {
        if let Ok(path) = resolve_stem_file(stems_dir, st) {
            if let Ok(buf) = cache.get_or_decode(&path) {
                stem_buffers[st.index()] = Some(buf);
                any_loaded = true;
            }
        }
    }
    if !any_loaded {
        return None;
    }

    let beat_dur = median_beat_duration(beat_times, avg_bpm);
    let mut per_section: Vec<std::collections::HashMap<String, SectionStemStats>> =
        vec![std::collections::HashMap::new(); sections.len()];

    for st in StemType::ALL {
        let Some(buf) = stem_buffers[st.index()].as_ref() else {
            continue;
        };
        let is_vocals = st == StemType::Vocals;
        let silence_thresh = if is_vocals { -38.0_f64 } else { -40.0_f64 };
        if buf.whole_rms_dbfs() < silence_thresh - 8.0 {
            continue;
        }
        let buf_dur = buf.duration_sec().max(duration_sec);

        struct RawSec {
            idx: usize,
            rms_db: f64,
            rms_lin: f64,
            act_ratio: f64,
            max_beat_db: f64,
            seam: f32,
        }

        let mut raw: Vec<RawSec> = Vec::with_capacity(sections.len());
        for (idx, sec) in sections.iter().enumerate() {
            if sec.end_beat <= sec.start_beat {
                continue;
            }
            let s_sec = if sec.start_sec.is_finite() && (sec.start_sec > 0.0 || sec.start_beat == 0)
            {
                sec.start_sec
            } else {
                beat_times.get(sec.start_beat).copied().unwrap_or(0.0)
            }
            .clamp(0.0, buf_dur);
            let e_sec = if sec.end_sec.is_finite() && sec.end_sec > s_sec {
                sec.end_sec
            } else {
                beat_times.get(sec.end_beat).copied().unwrap_or(buf_dur)
            }
            .clamp(s_sec, buf_dur);
            if e_sec <= s_sec + 0.25 {
                continue;
            }
            let (rms_db, rms_lin, act_ratio, max_beat_db, seam) =
                buf.segment_activity(s_sec, e_sec, beat_dur, silence_thresh - 4.0);
            raw.push(RawSec {
                idx,
                rms_db,
                rms_lin,
                act_ratio,
                max_beat_db,
                seam,
            });
        }
        if raw.is_empty() {
            continue;
        }

        let mut above_floor: Vec<f64> = raw
            .iter()
            .filter(|r| r.rms_db >= silence_thresh)
            .map(|r| r.rms_db)
            .collect();
        let p85 = if !above_floor.is_empty() {
            above_floor.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            percentile_sorted(&above_floor, 85.0)
        } else if is_vocals {
            let mut peaks: Vec<f64> = raw
                .iter()
                .filter(|r| r.max_beat_db >= silence_thresh + 3.0)
                .map(|r| r.max_beat_db)
                .collect();
            if peaks.is_empty() {
                continue;
            }
            peaks.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            percentile_sorted(&peaks, 85.0)
        } else {
            continue;
        };

        let adaptive_floor = silence_thresh.max(p85 - if is_vocals { 13.0 } else { 15.0 });
        let mut active_indices: Vec<usize> = Vec::new();
        for (i, r) in raw.iter().enumerate() {
            let is_active = if is_vocals {
                (r.rms_db >= adaptive_floor && r.act_ratio >= 0.12)
                    || (r.max_beat_db >= adaptive_floor + 3.0 && r.rms_db >= silence_thresh - 4.0)
            } else {
                r.rms_db >= adaptive_floor && r.act_ratio >= 0.20
            };
            if is_active {
                active_indices.push(i);
            }
        }
        if active_indices.is_empty() {
            continue;
        }

        let r_lo = active_indices
            .iter()
            .map(|&i| raw[i].rms_lin)
            .fold(f64::INFINITY, f64::min);
        let r_hi = active_indices
            .iter()
            .map(|&i| raw[i].rms_lin)
            .fold(0.0_f64, f64::max);

        for &i in &active_indices {
            let r = &raw[i];
            let energy = if active_indices.len() > 1 && (r_hi - r_lo) > 1e-8 {
                (0.15 + 0.85 * ((r.rms_lin - r_lo) / (r_hi - r_lo))).clamp(0.0, 1.0) as f32
            } else {
                ((r.rms_db + 38.0) / 34.0).clamp(0.20, 1.0) as f32
            };
            per_section[r.idx].insert(
                st.as_str().to_string(),
                SectionStemStats {
                    active: true,
                    energy_score: energy,
                    seam_score: r.seam,
                },
            );
        }
    }

    Some(per_section)
}

#[tauri::command]
pub async fn update_sections(
    state: State<'_, AppState>,
    app: AppHandle,
    track_id: String,
    sections: Vec<SectionDto>,
) -> Result<TrackDetailDto, String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    let (detail, loop_count_changed) = blocking(move || {
        let before_detail = store.get_track_detail(&track_id).map_err(err_str)?;
        let before_count = before_detail.loops.len();

        let stem_activity = before_detail.track.stems_dir.as_deref().and_then(|dir| {
            let dir_path = Path::new(dir);
            if !dir_path.is_dir() {
                return None;
            }
            let cache = engine.buffer_cache();
            compute_sections_stem_activity(
                dir_path,
                &before_detail.beat_times,
                before_detail.track.duration_sec,
                before_detail.track.avg_bpm,
                &sections,
                &cache,
            )
        });

        store
            .update_sections_and_sync_loops(&track_id, &sections, stem_activity.as_deref())
            .map_err(err_str)?;

        if let Ok(metas) = store.get_track_loop_metas(&track_id) {
            for meta in metas {
                let _ = engine.refresh_loop_if_loaded(meta);
            }
        }

        let after_detail = store.get_track_detail(&track_id).map_err(err_str)?;
        let changed = after_detail.loops.len() != before_count;
        Ok((after_detail, changed))
    })
    .await?;

    if loop_count_changed {
        let _ = app.emit("mashedup://library-updated", true);
    }
    Ok(detail)
}

#[tauri::command]
pub async fn update_loop(
    state: State<'_, AppState>,
    input: LoopUpdateInput,
) -> Result<(), String> {
    let store = Arc::clone(&state.store);
    let engine = Arc::clone(&state.engine);
    blocking(move || {
        let loop_id = input.id.clone();
        store.update_loop(&input).map_err(err_str)?;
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
    blocking(move || store.create_custom_loop(&input).map_err(err_str)).await
}

#[tauri::command]
pub async fn duplicate_loop(state: State<'_, AppState>, loop_id: String) -> Result<String, String> {
    let store = Arc::clone(&state.store);
    blocking(move || store.duplicate_loop(&loop_id).map_err(err_str)).await
}

#[tauri::command]
pub async fn delete_loop(state: State<'_, AppState>, loop_id: String) -> Result<(), String> {
    let store = Arc::clone(&state.store);
    blocking(move || store.delete_loop(&loop_id).map_err(err_str)).await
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

// ============================================================================
// Hardware Integration: 2× Kontrol F1 Native HID + Pioneer DDJ-FLX10 MIDI-Learn
// ============================================================================

#[tauri::command]
pub async fn get_hardware_status(state: State<'_, AppState>) -> Result<HardwareStatusDto, String> {
    let hardware = Arc::clone(&state.hardware);
    blocking(move || Ok(hardware.status())).await
}

#[tauri::command]
pub async fn rescan_hardware(state: State<'_, AppState>) -> Result<HardwareStatusDto, String> {
    let hardware = Arc::clone(&state.hardware);
    blocking(move || {
        hardware.rescan_f1_units();
        Ok(hardware.status())
    })
    .await
}

#[tauri::command]
pub async fn swap_f1_deck_pairs(state: State<'_, AppState>) -> Result<HardwareStatusDto, String> {
    let hardware = Arc::clone(&state.hardware);
    blocking(move || {
        hardware.swap_f1_deck_pairs();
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
pub async fn delete_sample_pack(
    state: State<'_, AppState>,
    app: AppHandle,
    pack_id: String,
    delete_exclusive_tracks: Option<bool>,
) -> Result<usize, String> {
    let store = Arc::clone(&state.store);
    let stems_root = state.stems_cache_dir.clone();
    let remove_tracks = delete_exclusive_tracks.unwrap_or(false);
    let removed = blocking(move || {
        let deleted = store
            .delete_sample_pack(&pack_id, remove_tracks)
            .map_err(err_str)?;
        for (_tid, sd_opt) in &deleted {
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
