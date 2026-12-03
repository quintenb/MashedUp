//! MashedUp Tauri v2 Desktop Application Backend.

pub mod commands;
pub mod db;
pub mod hardware;
pub mod ingest;
pub mod library_files;
pub mod power;
pub mod sample_clips;
pub mod sample_daw;
pub mod sample_packs;
pub mod sample_sets;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use mashedup_audio_engine::engine::{AudioEngine, TelemetrySyncState};
use mashedup_audio_engine::types::AudioRoutingConfig;
use tauri::{Emitter, Manager};

use crate::db::{LibraryStore, MashupSceneDto};
use crate::hardware::HardwareManager;
use crate::ingest::IngestManager;
use crate::power::{telemetry_requires_display_awake, DisplayAwakeManager};

pub struct AppState {
    pub store: Arc<LibraryStore>,
    pub engine: Arc<AudioEngine>,
    pub ingest: Arc<IngestManager>,
    pub hardware: Arc<HardwareManager>,
    pub display_awake: Arc<DisplayAwakeManager>,
    pub scenes: Arc<Mutex<Vec<MashupSceneDto>>>,
    pub stems_cache_dir: PathBuf,
    pub sample_clips_dir: PathBuf,
    pub artwork_cache_dir: PathBuf,
    pub recordings_dir: PathBuf,
}

fn default_scenes() -> Vec<MashupSceneDto> {
    (0..8)
        .map(|i| MashupSceneDto {
            index: i,
            name: format!("Scene {}", i + 1),
            active_slots: [None; 16],
        })
        .collect()
}

fn resolve_project_root() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    // Support running from repo root, `app/`, or `app/src-tauri/`
    for candidate in [
        cwd.clone(),
        cwd.parent().map(PathBuf::from).unwrap_or_else(|| cwd.clone()),
        cwd.parent()
            .and_then(|p| p.parent())
            .map(PathBuf::from)
            .unwrap_or_else(|| cwd.clone()),
    ] {
        if candidate.join("ingest-worker").is_dir() {
            return candidate;
        }
    }
    cwd
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let project_root = resolve_project_root();
    let data_dir = project_root.join("data");
    let db_path = data_dir.join("library.db");
    let stems_cache_dir = project_root.join("stems_cache");
    let sample_clips_dir = data_dir.join("sample_clips");
    let artwork_cache_dir = data_dir.join("artwork_cache");
    let reports_dir = data_dir.join("reports");
    let recordings_dir = project_root.join("recordings");

    let _ = std::fs::create_dir_all(&data_dir);
    let _ = std::fs::create_dir_all(&stems_cache_dir);
    let _ = std::fs::create_dir_all(&sample_clips_dir);
    let _ = std::fs::create_dir_all(&artwork_cache_dir);
    let _ = std::fs::create_dir_all(&recordings_dir);

    let store = Arc::new(
        LibraryStore::open(db_path.clone()).expect("Failed to initialize MashedUp SQLite database"),
    );

    // Load saved audio routing config or sensible multi-channel default
    let routing: AudioRoutingConfig = store
        .get_setting("audio_routing_v1")
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    let engine = Arc::new(AudioEngine::new(routing));
    let scenes = Arc::new(Mutex::new(default_scenes()));
    let ingest = Arc::new(IngestManager::new(
        &project_root,
        db_path,
        stems_cache_dir.clone(),
        sample_clips_dir.clone(),
        reports_dir,
        Arc::clone(&store),
        Arc::clone(&engine),
    ));
    let display_awake = Arc::new(DisplayAwakeManager::new());
    let hardware = Arc::new(HardwareManager::new(
        Arc::clone(&store),
        Arc::clone(&engine),
        Arc::clone(&scenes),
        recordings_dir.clone(),
        Arc::clone(&display_awake),
    ));

    let artwork_protocol_dir = artwork_cache_dir.clone();
    let store_for_setup = Arc::clone(&store);
    let ingest_for_setup = Arc::clone(&ingest);
    let engine_for_prune = Arc::clone(&engine);
    let stems_for_prune = stems_cache_dir.clone();
    let clips_for_prune = sample_clips_dir.clone();

    let state = AppState {
        store,
        engine: Arc::clone(&engine),
        ingest,
        hardware: Arc::clone(&hardware),
        display_awake: Arc::clone(&display_awake),
        scenes,
        stems_cache_dir,
        sample_clips_dir,
        artwork_cache_dir,
        recordings_dir,
    };

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .register_uri_scheme_protocol("mashedup-art", move |_ctx, request| {
            let raw_path = request.uri().path().trim_start_matches('/');
            let key = raw_path.split('/').next_back().unwrap_or("");
            let valid_key = !key.is_empty()
                && !key.contains("..")
                && key
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-');
            if valid_key {
                let img_path = artwork_protocol_dir.join(key);
                if let Ok(bytes) = std::fs::read(&img_path) {
                    let mime = if key.ends_with(".png") {
                        "image/png"
                    } else if key.ends_with(".webp") {
                        "image/webp"
                    } else {
                        "image/jpeg"
                    };
                    return tauri::http::Response::builder()
                        .status(200)
                        .header("Content-Type", mime)
                        .header("Cache-Control", "public, max-age=31536000, immutable")
                        .header("Access-Control-Allow-Origin", "*")
                        .body(bytes)
                        .unwrap_or_else(|_| tauri::http::Response::new(Vec::new()));
                }
            }
            tauri::http::Response::builder()
                .status(404)
                .body(Vec::new())
                .unwrap_or_else(|_| tauri::http::Response::new(Vec::new()))
        })
        .manage(state)
        .setup(move |app| {
            let handle = app.handle().clone();

            // Start 2× Kontrol F1 Native USB HID background loop
            hardware.start_f1_background_loop(handle.clone());

            // Auto-connect saved MIDI port or an attached Pioneer DDJ-FLX10
            if hardware.auto_connect_midi(handle.clone()).is_some() {
                let _ = handle.emit("mashedup://hardware-updated", true);
            }

            // Quietly pre-populate djay Pro BPM / Camelot Key / Beatgrid cache once if empty
            if store_for_setup.djay_file_cache_count() == 0 {
                let ingest_bg = Arc::clone(&ingest_for_setup);
                let handle_bg = handle.clone();
                thread::Builder::new()
                    .name("mashedup-djay-presync".into())
                    .spawn(move || {
                        if let Ok(summary) = ingest_bg.import_djay_beatgrids(None, true) {
                            if summary.updated > 0 || summary.djay_files_synced > 0 {
                                let _ = handle_bg.emit("mashedup://library-updated", true);
                            }
                        }
                    })
                    .ok();
            }

            // Background ephemeral Prep stems cache maintenance:
            // bakes any unbaked saved samples into `data/sample_clips/` and prunes full-song
            // stems beyond the rolling 5-track Prep window without blocking app startup.
            {
                let store_bg = Arc::clone(&store_for_setup);
                let engine_bg = Arc::clone(&engine_for_prune);
                let handle_bg = handle.clone();
                thread::Builder::new()
                    .name("mashedup-stems-prune".into())
                    .spawn(move || {
                        thread::sleep(Duration::from_secs(3));
                        let cache = engine_bg.buffer_cache();
                        if let Ok(rep) = sample_clips::prune_ephemeral_stems_cache(
                            &store_bg,
                            &cache,
                            &stems_for_prune,
                            &clips_for_prune,
                            &std::collections::HashSet::new(),
                            sample_clips::EPHEMERAL_STEMS_MAX_TRACKS,
                        ) {
                            if rep.tracks_pruned > 0 || rep.clips_baked > 0 {
                                let _ = handle_bg.emit("mashedup://library-updated", true);
                            }
                        }
                    })
                    .ok();
            }

            // CoreAudio output device monitor: automatically follows macOS System Default Output
            // changes (e.g. MacBook Pro Speakers <-> External Headphones / AirPods) and recovers
            // seamlessly from disconnects/reconnects while preserving all loaded decks & playback!
            let engine_monitor = Arc::clone(&engine);
            thread::Builder::new()
                .name("mashedup-audio-monitor".into())
                .spawn(move || loop {
                    thread::sleep(Duration::from_millis(500));
                    engine_monitor.sync_output_device();
                })
                .ok();

            // Split telemetry emitter:
            // - Structural state (`mashedup://telemetry`): emitted ONLY when state actually changes (0 Hz idle!)
            // - Live meters & clock (`mashedup://meters`): ~200B payload at ~30 Hz ONLY when values change!
            let engine_ref = Arc::clone(&engine);
            let display_awake_ref = Arc::clone(&display_awake);
            thread::Builder::new()
                .name("mashedup-telemetry-ui".into())
                .spawn(move || {
                    let mut sync = TelemetrySyncState::default();
                    let mut tick = 0u64;
                    loop {
                        tick = tick.wrapping_add(1);
                        let emit_meters = tick % 2 == 0; // ~30 Hz for meters/clock, 60 Hz for structural changes
                        let (full, meters) = engine_ref.poll_updates(&mut sync, emit_meters);
                        let mut power_sync_due = false;
                        if let Some(snap) = full {
                            display_awake_ref
                                .set_audio_active(telemetry_requires_display_awake(&snap));
                            power_sync_due = true;
                            let _ = handle.emit("mashedup://telemetry", &snap);
                        }
                        if let Some(m) = meters {
                            let _ = handle.emit("mashedup://meters", &m);
                        }
                        if power_sync_due
                            || tick % 60 == 0
                            || display_awake_ref.has_pending_hardware_activity()
                        {
                            display_awake_ref.sync();
                        }
                        thread::sleep(Duration::from_millis(16));
                    }
                })
                .ok();

            if let Some(win) = app.get_webview_window("main") {
                let _ = win.set_title("MashedUp — Live Stem Mashup Studio");
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_telemetry,
            commands::set_playing,
            commands::set_master_bpm,
            commands::set_master_camelot,
            commands::set_quantize,
            commands::stop_all,
            commands::load_sample_to_slot,
            commands::load_track_to_lanes,
            commands::clear_slot,
            commands::clear_lane,
            commands::clear_all_lanes,
            commands::move_or_swap_slot,
            commands::trigger_slot,
            commands::toggle_slot,
            commands::stop_lane,
            commands::set_lane_volume,
            commands::set_lane_filter,
            commands::set_lane_color_fx,
            commands::list_superknobs,
            commands::set_lane_superknob,
            commands::preview_superknob_live,
            commands::save_superknob,
            commands::delete_superknob,
            commands::set_lane_mute,
            commands::set_lane_cue,
            commands::set_lane_label,
            commands::set_slot_warp_mode,
            commands::set_slot_semitone_override,
            commands::set_slot_key_sync,
            commands::set_slot_play_mode,
            commands::set_slot_quantize_oneshot,
            commands::set_slot_warp_enabled,
            commands::set_slot_stop_fx,
            commands::set_slot_active_stems,
            commands::set_fx_unit_enabled,
            commands::set_fx_unit_kind,
            commands::set_fx_unit_wet,
            commands::set_fx_unit_param,
            commands::set_fx_unit_beat_div,
            commands::set_fx_unit_routing,
            commands::start_cue_preview,
            commands::set_cue_preview_stems,
            commands::stop_cue_preview,
            commands::play_track_preview,
            commands::set_track_preview_stems,
            commands::pause_track_preview,
            commands::seek_track_preview,
            commands::stop_track_preview,
            commands::play_file_preview,
            commands::get_recording_format,
            commands::set_recording_format,
            commands::start_recording,
            commands::stop_recording,
            commands::list_recordings,
            commands::rename_recording,
            commands::delete_recording,
            commands::reveal_in_finder,
            commands::list_audio_devices,
            commands::get_audio_routing,
            commands::set_audio_routing,
            commands::get_scenes,
            commands::capture_scene,
            commands::trigger_scene,
            commands::rename_scene,
            commands::list_mashup_sets,
            commands::get_mashup_set_samples,
            commands::save_mashup_set,
            commands::rename_mashup_set,
            commands::load_mashup_set,
            commands::delete_mashup_set,
            commands::list_tracks,
            commands::list_library_folders,
            commands::add_library_folder,
            commands::remove_library_folder,
            commands::list_subfolders,
            commands::scan_folder_tracks,
            commands::list_library_rows,
            commands::list_recent_library_rows,
            commands::list_pack_library_rows,
            commands::set_track_color,
            commands::get_track_detail,
            commands::query_loops,
            commands::delete_track,
            commands::enqueue_ingest,
            commands::get_ingest_jobs,
            commands::seed_demo_library,
            commands::import_djay_beatgrids,
            commands::get_ai_selector_settings,
            commands::set_ai_selector_settings,
            commands::test_openrouter_connection,
            commands::get_stem_separator_settings,
            commands::set_stem_separator_settings,
            commands::test_lalalai_connection,
            commands::test_musicai_connection,
            commands::reselect_track_loops,
            commands::open_track_for_prepare,
            commands::cancel_prepare,
            commands::prune_stems_cache,
            commands::get_track_waveforms,
            commands::get_track_loop_waveforms,
            commands::prefetch_track_stems,
            commands::update_beatgrid,
            commands::update_sections,
            commands::update_loop,
            commands::create_custom_loop,
            commands::duplicate_loop,
            commands::delete_loop,
            commands::reorder_loops,
            commands::set_prep_slots,
            commands::get_hardware_status,
            commands::rescan_hardware,
            commands::swap_f1_lane_pairs,
            commands::set_f1_bank,
            commands::set_f1_browse_state,
            commands::connect_midi_port,
            commands::disconnect_midi,
            commands::arm_midi_learn,
            commands::cancel_midi_learn,
            commands::remove_midi_binding,
            commands::reset_ddj_flx10_preset,
            commands::test_midi_bytes,
            commands::list_sample_packs,
            commands::get_sample_pack,
            commands::create_sample_pack,
            commands::update_sample_pack,
            commands::set_sample_pack_cover,
            commands::add_tracks_to_sample_pack,
            commands::remove_track_from_sample_pack,
            commands::add_loops_to_sample_pack,
            commands::remove_loop_from_sample_pack,
            commands::delete_sample_pack,
            commands::export_sample_pack,
            commands::inspect_sample_pack_file,
            commands::install_sample_pack_file,
            commands::get_sample_pack_hub_url,
            commands::set_sample_pack_hub_url,
            commands::publish_sample_pack,
            commands::unpublish_sample_pack,
            commands::list_hub_sample_packs,
            commands::fetch_hub_sample_pack,
            commands::install_hub_sample_pack,
            commands::publish_sample_set,
            commands::unpublish_sample_set,
            commands::list_hub_sample_sets,
            commands::fetch_hub_sample_set,
            commands::install_hub_sample_set,
            commands::preview_sample_arrangement,
            commands::seek_daw_preview,
            commands::bake_sample_arrangement,
            commands::reset_sample_arrangement,
            commands::get_daw_source_waveform,
            commands::list_audio_plugins,
            commands::load_fx_plugin,
            commands::unload_fx_plugin,
            commands::open_fx_plugin_editor,
            commands::close_fx_plugin_editor,
            commands::get_fx_plugin_params,
            commands::set_fx_plugin_param,
            commands::set_lane_mode,
            commands::load_lane_instrument,
            commands::unload_lane_instrument,
            commands::open_lane_instrument_editor,
            commands::close_lane_instrument_editor,
            commands::set_lane_instrument_enabled,
            commands::send_lane_midi_note,
            commands::send_lane_midi_cc,
            commands::get_lane_instrument_params,
            commands::set_lane_instrument_param,
            commands::export_sample_for_plugin,
            commands::list_builtin_instruments,
            commands::list_midi_clips,
            commands::get_midi_clip,
            commands::create_midi_clip,
            commands::update_midi_clip,
            commands::delete_midi_clip,
            commands::load_midi_clip_to_slot,
            commands::set_midi_clip_instrument,
            commands::open_slot_midi_plugin_editor,
            commands::close_slot_midi_plugin_editor,
            commands::save_slot_midi_plugin_state,
            commands::audition_midi_note,
            commands::start_midi_preview,
            commands::stop_midi_preview,
        ])
        .run(tauri::generate_context!())
        .expect("error while running MashedUp Tauri application");
}
