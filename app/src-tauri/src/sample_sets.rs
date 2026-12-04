//! Shareable & installable Sample Sets (16-lane Sample Bank arrangements + compact baked 3-stem clips):
//! - Online Sample Sets Hub integration (Vercel + Vercel Blob direct & multipart uploads/downloads).
//! - Publishes compact baked lossless FLAC sample slices so a full 16-lane mashup set uploads and
//!   imports in seconds while preserving all 3 stems, intro/outro wings, per-sample FX/overrides,
//!   Master BPM/Camelot Key, and Global Scenes.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{anyhow, Context, Result};
use chrono::Utc;
use mashedup_audio_engine::decoder::AudioBufferCache;
use mashedup_audio_engine::types::{canonicalize_active_stems, StemType, NUM_LANES, SLOTS_PER_LANE};
use serde::{Deserialize, Serialize};
use tauri::AppHandle;
use url::Url;

use crate::db::{
    resolve_stem_file, CachedFileMeta, LibraryStore, LoopDto, MashupSceneDto, MashupSetDto,
    SectionDto,
};
use crate::sample_clips;
use crate::sample_packs::{
    build_http_client_for_origin, cache_bust_blob_url, clear_stale_stem_files,
    delete_blobs_direct, download_url_to_file, emit_progress, ext_to_mime,
    extract_direct_manifest_url, extract_origin, find_exact_blob_direct, get_hub_url,
    get_vercel_blob_token, guess_ext_from_url, list_blobs_direct,
    prepend_scheme_if_schemeless_url, put_json_blob_direct, resolve_cloud_backend, sanitize_ext,
    sanitize_key, slugify, upload_blob_direct, upload_blob_with_token_endpoint,
    validate_download_url, CloudBackend, PackProgressEvent,
};

pub const SET_FORMAT_VERSION: u32 = 1;

fn default_set_format_version() -> u32 {
    SET_FORMAT_VERSION
}

fn default_set_version() -> String {
    "1.0.0".to_string()
}

fn default_warp_mode() -> String {
    "beat_lock".to_string()
}

fn default_true() -> bool {
    true
}

fn default_play_mode() -> String {
    "loop".to_string()
}

fn default_stop_fx_none() -> String {
    "none".to_string()
}

fn default_stop_fx_beats() -> f32 {
    0.75
}

fn default_stop_fx_decay() -> f32 {
    0.62
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetTrackEntry {
    pub track_key: String,
    pub title: String,
    pub artist: Option<String>,
    pub duration_sec: f64,
    pub avg_bpm: Option<f64>,
    pub musical_key: Option<String>,
    pub camelot_key: Option<String>,
    #[serde(default)]
    pub is_variable_bpm: bool,
    #[serde(default)]
    pub integrated_lufs: Option<f64>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub artwork_filename: Option<String>,
    #[serde(default)]
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub beat_times: Vec<f64>,
    #[serde(default)]
    pub downbeat_indices: Vec<usize>,
    #[serde(default)]
    pub sections: Vec<SectionDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetSampleAsset {
    pub stem_type: String,
    pub filename: String,
    pub ext: String,
    pub size_bytes: u64,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetSampleEntry {
    pub sample_key: String,
    pub track_key: String,
    pub stem_type: String,
    #[serde(default)]
    pub active_stems: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub available_stems: Option<Vec<String>>,
    pub slot_order: usize,
    pub label: String,
    pub lyrics_text: Option<String>,
    pub start_beat: usize,
    pub end_beat: usize,
    pub bar_count: usize,
    #[serde(default)]
    pub pickup_ms: f64,
    #[serde(default)]
    pub intro_beats: f64,
    #[serde(default)]
    pub outro_beats: f64,
    pub energy_score: f32,
    pub seam_score: f32,
    #[serde(default = "default_warp_mode")]
    pub warp_mode: String,
    #[serde(default)]
    pub is_pinned: bool,
    #[serde(default)]
    pub is_hidden: bool,
    #[serde(default)]
    pub section_index: Option<usize>,
    #[serde(default)]
    pub bpm_override: Option<f64>,
    #[serde(default)]
    pub camelot_override: Option<String>,
    #[serde(default = "default_true")]
    pub key_sync: bool,
    #[serde(default = "default_play_mode")]
    pub play_mode: String,
    #[serde(default)]
    pub quantize_oneshot: bool,
    #[serde(default = "default_true")]
    pub warp_enabled: bool,
    #[serde(default)]
    pub start_sec: Option<f64>,
    #[serde(default)]
    pub end_sec: Option<f64>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub prep_slot: Option<usize>,
    #[serde(default = "default_stop_fx_none")]
    pub stop_fx: String,
    #[serde(default = "default_stop_fx_beats")]
    pub stop_fx_beats: f32,
    #[serde(default = "default_stop_fx_decay")]
    pub stop_fx_decay: f32,
    #[serde(default)]
    pub clip_offset_sec: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrangement_json: Option<String>,
    #[serde(default)]
    pub is_standalone_audio: bool,
    #[serde(default)]
    pub stems: Vec<SetSampleAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetManifest {
    #[serde(default = "default_set_format_version")]
    pub format_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default = "default_set_version")]
    pub version: String,
    #[serde(default)]
    pub accent_color: Option<String>,
    #[serde(default)]
    pub cover_filename: Option<String>,
    #[serde(default)]
    pub cover_url: Option<String>,
    pub master_bpm: f64,
    pub master_camelot: String,
    #[serde(default)]
    pub lanes_state: Vec<Vec<Option<String>>>,
    #[serde(default)]
    pub scenes: Vec<MashupSceneDto>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub tracks: Vec<SetTrackEntry>,
    #[serde(default)]
    pub samples: Vec<SetSampleEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubSetSamplePreview {
    pub sample_key: String,
    pub label: String,
    pub track_title: String,
    pub track_artist: Option<String>,
    pub stem_type: String,
    #[serde(default)]
    pub active_stems: Vec<String>,
    pub bpm: Option<f64>,
    pub camelot_key: Option<String>,
    pub bar_count: usize,
    pub play_mode: String,
    pub lane: Option<usize>,
    pub slot: Option<usize>,
    pub artwork_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubSetSummary {
    pub id: String,
    pub name: String,
    pub author: String,
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub version: String,
    pub accent_color: Option<String>,
    pub cover_url: Option<String>,
    pub master_bpm: f64,
    pub master_camelot: String,
    pub sample_count: usize,
    pub track_count: usize,
    pub scene_count: usize,
    pub total_size_bytes: u64,
    #[serde(default)]
    pub installs: u64,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub samples_preview: Vec<HubSetSamplePreview>,
    #[serde(default)]
    pub manifest_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubSetDetailDto {
    pub manifest: SetManifest,
    pub summary: Option<HubSetSummary>,
    pub share_url: String,
    pub installed_set_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PublishSampleSetOptions {
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub accent_color: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishSetResultDto {
    pub set: MashupSetDto,
    pub published_set_id: String,
    pub share_url: String,
}

#[derive(Debug, Deserialize)]
struct PublishSetApiResponse {
    id: String,
    share_url: String,
    delete_token: String,
}

#[derive(Debug, Deserialize)]
struct ListHubSetsResponse {
    sets: Vec<HubSetSummary>,
}

#[derive(Debug, Deserialize)]
struct GetHubSetResponse {
    manifest: SetManifest,
    summary: Option<HubSetSummary>,
}

struct PreparedSetAsset {
    archive_path: String,
    disk_path: PathBuf,
    ext: String,
    size_bytes: u64,
}

struct PreparedSetBundle {
    manifest: SetManifest,
    /// `(track_index, artwork_asset)`
    track_artworks: HashMap<usize, PreparedSetAsset>,
    /// `(sample_index, stem_index, stem_asset)`
    sample_assets: Vec<(usize, usize, PreparedSetAsset)>,
    total_bytes: u64,
}

/// Normalize both flat 16×8 and legacy 4×4×8 `lanes_state` JSON into a fixed 16×8 matrix.
fn normalize_lanes_state(lanes_state: &serde_json::Value) -> Vec<Vec<Option<String>>> {
    let mut normalized = vec![vec![None; SLOTS_PER_LANE]; NUM_LANES];
    if let Ok(flat) = serde_json::from_value::<Vec<Vec<Option<String>>>>(lanes_state.clone()) {
        for (lane, row) in flat.into_iter().take(NUM_LANES).enumerate() {
            for (slot, val) in row.into_iter().take(SLOTS_PER_LANE).enumerate() {
                normalized[lane][slot] = val.filter(|s| !s.trim().is_empty());
            }
        }
        return normalized;
    }
    if let Ok(legacy) =
        serde_json::from_value::<Vec<Vec<Vec<Option<String>>>>>(lanes_state.clone())
    {
        for (d, deck) in legacy.into_iter().take(4).enumerate() {
            for (c, col) in deck.into_iter().take(4).enumerate() {
                let lane = d * 4 + c;
                for (slot, val) in col.into_iter().take(SLOTS_PER_LANE).enumerate() {
                    normalized[lane][slot] = val.filter(|s| !s.trim().is_empty());
                }
            }
        }
    }
    normalized
}

fn prepare_set_bundle(
    store: &LibraryStore,
    stems_cache_dir: &Path,
    sample_clips_dir: &Path,
    artwork_cache_dir: &Path,
    set_id: &str,
    published_set_id: &str,
    options: &PublishSampleSetOptions,
) -> Result<PreparedSetBundle> {
    let set = store
        .get_mashup_set(set_id)?
        .ok_or_else(|| anyhow!("Sample Set not found: {set_id}"))?;

    let raw_grid = normalize_lanes_state(&set.lanes_state);
    let mut unique_loop_ids: Vec<String> = Vec::new();
    let mut seen_loops: HashSet<String> = HashSet::new();
    for lane in &raw_grid {
        for slot_opt in lane {
            if let Some(lid) = slot_opt {
                if seen_loops.insert(lid.clone()) {
                    unique_loop_ids.push(lid.clone());
                }
            }
        }
    }

    if unique_loop_ids.is_empty() {
        anyhow::bail!("Sample Set \"{}\" has no samples loaded to share", set.name);
    }

    let colors = store.get_all_track_colors();
    let clip_cache = AudioBufferCache::default();

    let mut manifest_tracks: Vec<SetTrackEntry> = Vec::new();
    let mut track_key_by_id: HashMap<String, String> = HashMap::new();
    let mut track_details_cache: HashMap<String, crate::db::TrackDetailDto> = HashMap::new();
    let mut track_artworks: HashMap<usize, PreparedSetAsset> = HashMap::new();

    let mut manifest_samples: Vec<SetSampleEntry> = Vec::new();
    let mut sample_key_by_loop_id: HashMap<String, String> = HashMap::new();
    let mut sample_assets: Vec<(usize, usize, PreparedSetAsset)> = Vec::new();
    let mut total_bytes = 0u64;

    for loop_id in &unique_loop_ids {
        let Some(track_id) = store.get_track_id_for_loop(loop_id)? else {
            continue;
        };

        if !track_details_cache.contains_key(&track_id) {
            let detail = store.get_track_detail(&track_id)?;
            track_details_cache.insert(track_id.clone(), detail);
        }
        let detail = track_details_cache.get(&track_id).unwrap();
        let Some(mut lp) = detail.loops.iter().find(|l| l.id == *loop_id).cloned() else {
            continue;
        };

        // Ensure parent track is registered once in manifest.tracks
        let track_key = if let Some(existing_key) = track_key_by_id.get(&track_id) {
            existing_key.clone()
        } else {
            let t_idx = manifest_tracks.len();
            let t_key = format!("{:02}_{}", t_idx + 1, slugify(&detail.track.title, 28));

            let mut artwork_filename = None;
            if let Some(ref art_key) = detail.track.artwork_key {
                let art_path = artwork_cache_dir.join(art_key);
                if art_path.is_file() {
                    let ext = art_path
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("jpg")
                        .to_ascii_lowercase();
                    let sz = std::fs::metadata(&art_path).map(|m| m.len()).unwrap_or(0);
                    let archive_path = format!("tracks/{t_key}/artwork.{ext}");
                    artwork_filename = Some(archive_path.clone());
                    total_bytes += sz;
                    track_artworks.insert(
                        t_idx,
                        PreparedSetAsset {
                            archive_path,
                            disk_path: art_path,
                            ext,
                            size_bytes: sz,
                        },
                    );
                }
            }

            manifest_tracks.push(SetTrackEntry {
                track_key: t_key.clone(),
                title: detail.track.title.clone(),
                artist: detail.track.artist.clone(),
                duration_sec: detail.track.duration_sec,
                avg_bpm: detail.track.avg_bpm,
                musical_key: detail.track.musical_key.clone(),
                camelot_key: detail.track.camelot_key.clone(),
                is_variable_bpm: detail.track.is_variable_bpm,
                integrated_lufs: detail.track.integrated_lufs,
                color: colors.get(&detail.track.file_path).cloned(),
                artwork_filename,
                artwork_url: None,
                beat_times: detail.beat_times.clone(),
                downbeat_indices: detail.downbeat_indices.clone(),
                sections: detail.sections.clone(),
            });
            track_key_by_id.insert(track_id.clone(), t_key.clone());
            t_key
        };

        let s_idx = manifest_samples.len();
        let sample_key = format!("s{:02}_{}", s_idx + 1, slugify(&lp.label, 24));
        let mut stems: Vec<SetSampleAsset> = Vec::new();
        let mut is_standalone_audio = false;

        // 1. Standalone audio file sample?
        if let Some(explicit_audio) = store.get_loop_audio_file_path(loop_id) {
            let p = PathBuf::from(&explicit_audio);
            if p.is_file() {
                let ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("flac")
                    .to_ascii_lowercase();
                let sz = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                let filename = format!("samples/{sample_key}/audio.{ext}");
                stems.push(SetSampleAsset {
                    stem_type: "audio".into(),
                    filename: filename.clone(),
                    ext: ext.clone(),
                    size_bytes: sz,
                    url: None,
                });
                sample_assets.push((
                    s_idx,
                    0,
                    PreparedSetAsset {
                        archive_path: filename,
                        disk_path: p,
                        ext,
                        size_bytes: sz,
                    },
                ));
                total_bytes += sz;
                is_standalone_audio = true;
            }
        }

        // 2. Otherwise ensure compact baked 3-stem FLAC slices exist for this loop!
        if !is_standalone_audio {
            if !sample_clips::has_valid_baked_clip(lp.clip_dir.as_deref()) {
                let baked = sample_clips::bake_sample_clip(
                    store,
                    &clip_cache,
                    sample_clips_dir,
                    stems_cache_dir,
                    loop_id,
                )?;
                if baked {
                    if let Ok(Some((clip_dir, clip_offset))) = store.get_loop_clip_info(loop_id) {
                        lp.clip_dir = clip_dir;
                        lp.clip_offset_sec = clip_offset;
                    }
                }
            }

            if let Some(ref clip_dir_str) = lp.clip_dir {
                let clip_dir = Path::new(clip_dir_str);
                let allowed_stems: Option<Vec<StemType>> = lp.available_stems.as_ref().and_then(|v| {
                    let parsed: Vec<StemType> = v
                        .iter()
                        .filter_map(|s| StemType::from_str_name(s))
                        .collect();
                    if parsed.is_empty() {
                        None
                    } else {
                        Some(parsed)
                    }
                });
                for st in StemType::ALL {
                    if let Some(ref allowed) = allowed_stems {
                        if !allowed.contains(&st) {
                            continue;
                        }
                    }
                    if let Ok(stem_path) = resolve_stem_file(clip_dir, st) {
                        let ext = stem_path
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or("flac")
                            .to_ascii_lowercase();
                        let sz = std::fs::metadata(&stem_path).map(|m| m.len()).unwrap_or(0);
                        let filename = format!("samples/{sample_key}/{}.{ext}", st.as_str());
                        let stem_idx = stems.len();
                        stems.push(SetSampleAsset {
                            stem_type: st.as_str().to_string(),
                            filename: filename.clone(),
                            ext: ext.clone(),
                            size_bytes: sz,
                            url: None,
                        });
                        sample_assets.push((
                            s_idx,
                            stem_idx,
                            PreparedSetAsset {
                                archive_path: filename,
                                disk_path: stem_path,
                                ext,
                                size_bytes: sz,
                            },
                        ));
                        total_bytes += sz;
                    }
                }
            }
        }

        if stems.is_empty() {
            anyhow::bail!(
                "Sample \"{}\" from \"{}\" has no stem audio or baked clip on disk",
                lp.label,
                detail.track.title
            );
        }

        sample_key_by_loop_id.insert(loop_id.clone(), sample_key.clone());
        manifest_samples.push(SetSampleEntry {
            sample_key,
            track_key,
            stem_type: lp.stem_type,
            active_stems: lp.active_stems,
            available_stems: lp.available_stems,
            slot_order: lp.slot_order,
            label: lp.label,
            lyrics_text: lp.lyrics_text,
            start_beat: lp.start_beat,
            end_beat: lp.end_beat,
            bar_count: lp.bar_count,
            pickup_ms: lp.pickup_ms,
            intro_beats: lp.intro_beats,
            outro_beats: lp.outro_beats,
            energy_score: lp.energy_score,
            seam_score: lp.seam_score,
            warp_mode: lp.warp_mode,
            is_pinned: lp.is_pinned,
            is_hidden: lp.is_hidden,
            section_index: lp.section_index,
            bpm_override: lp.bpm_override,
            camelot_override: lp.camelot_override,
            key_sync: lp.key_sync,
            play_mode: lp.play_mode,
            quantize_oneshot: lp.quantize_oneshot,
            warp_enabled: lp.warp_enabled,
            start_sec: lp.start_sec,
            end_sec: lp.end_sec,
            color: lp.color,
            prep_slot: lp.prep_slot,
            stop_fx: lp.stop_fx,
            stop_fx_beats: lp.stop_fx_beats,
            stop_fx_decay: lp.stop_fx_decay,
            clip_offset_sec: lp.clip_offset_sec,
            arrangement_json: lp.arrangement_json,
            is_standalone_audio,
            stems,
        });
    }

    if manifest_samples.is_empty() {
        anyhow::bail!(
            "None of the samples in Sample Set \"{}\" were found in the local library",
            set.name
        );
    }

    // Remap lanes_state from local loop_ids to portable sample_keys
    let portable_lanes: Vec<Vec<Option<String>>> = raw_grid
        .into_iter()
        .map(|lane| {
            lane.into_iter()
                .map(|slot_opt| slot_opt.and_then(|lid| sample_key_by_loop_id.get(&lid).cloned()))
                .collect()
        })
        .collect();

    let resolved_author = options
        .author
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            let trimmed = set.author.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        })
        .unwrap_or_else(|| "Unknown DJ".to_string());

    let resolved_desc = options
        .description
        .as_deref()
        .map(str::trim)
        .map(str::to_string)
        .unwrap_or_else(|| set.description.clone());

    let resolved_tags = options
        .tags
        .clone()
        .unwrap_or_else(|| set.tags.clone())
        .into_iter()
        .map(|t| t.trim().trim_start_matches('#').to_string())
        .filter(|t| !t.is_empty())
        .take(12)
        .collect::<Vec<_>>();

    let resolved_accent = options
        .accent_color
        .clone()
        .or(set.accent_color.clone())
        .or_else(|| Some("teal".to_string()));

    let now = Utc::now().to_rfc3339();
    let manifest = SetManifest {
        format_version: SET_FORMAT_VERSION,
        id: published_set_id.to_string(),
        name: set.name,
        author: resolved_author,
        description: resolved_desc,
        tags: resolved_tags,
        version: "1.0.0".to_string(),
        accent_color: resolved_accent,
        cover_filename: None,
        cover_url: None,
        master_bpm: set.master_bpm,
        master_camelot: set.master_camelot,
        lanes_state: portable_lanes,
        scenes: set.scenes,
        created_at: set.updated_at.clone(),
        updated_at: now,
        tracks: manifest_tracks,
        samples: manifest_samples,
    };

    Ok(PreparedSetBundle {
        manifest,
        track_artworks,
        sample_assets,
        total_bytes,
    })
}

fn build_set_catalog_summary(
    manifest: &SetManifest,
    manifest_url: Option<String>,
) -> HubSetSummary {
    let tracks_by_key: HashMap<&str, &SetTrackEntry> = manifest
        .tracks
        .iter()
        .map(|t| (t.track_key.as_str(), t))
        .collect();

    let mut slot_coords: HashMap<&str, (usize, usize)> = HashMap::new();
    for (lane_idx, lane_slots) in manifest.lanes_state.iter().enumerate() {
        for (slot_idx, cell) in lane_slots.iter().enumerate() {
            if let Some(ref key) = cell {
                slot_coords.entry(key.as_str()).or_insert((lane_idx, slot_idx));
            }
        }
    }

    let mut total_size_bytes = 0u64;
    let samples_preview: Vec<HubSetSamplePreview> = manifest
        .samples
        .iter()
        .map(|s| {
            for st in &s.stems {
                total_size_bytes = total_size_bytes.saturating_add(st.size_bytes);
            }
            let trk = tracks_by_key.get(s.track_key.as_str()).copied();
            let coords = slot_coords.get(s.sample_key.as_str()).copied();
            HubSetSamplePreview {
                sample_key: s.sample_key.clone(),
                label: s.label.clone(),
                track_title: trk.map(|t| t.title.clone()).unwrap_or_default(),
                track_artist: trk.and_then(|t| t.artist.clone()),
                stem_type: s.stem_type.clone(),
                active_stems: s.active_stems.clone(),
                bpm: s.bpm_override.or_else(|| trk.and_then(|t| t.avg_bpm)),
                camelot_key: s
                    .camelot_override
                    .clone()
                    .or_else(|| trk.and_then(|t| t.camelot_key.clone())),
                bar_count: s.bar_count,
                play_mode: s.play_mode.clone(),
                lane: coords.map(|(l, _)| l),
                slot: coords.map(|(_, sl)| sl),
                artwork_url: trk.and_then(|t| t.artwork_url.clone()),
            }
        })
        .collect();

    HubSetSummary {
        id: manifest.id.clone(),
        name: manifest.name.clone(),
        author: if manifest.author.trim().is_empty() {
            "Unknown DJ".to_string()
        } else {
            manifest.author.clone()
        },
        description: manifest.description.clone(),
        tags: manifest.tags.clone(),
        version: if manifest.version.trim().is_empty() {
            "1.0.0".to_string()
        } else {
            manifest.version.clone()
        },
        accent_color: manifest.accent_color.clone(),
        cover_url: manifest.cover_url.clone(),
        master_bpm: manifest.master_bpm,
        master_camelot: manifest.master_camelot.clone(),
        sample_count: manifest.samples.len(),
        track_count: manifest.tracks.len(),
        scene_count: manifest.scenes.len(),
        total_size_bytes,
        installs: 0,
        created_at: manifest.created_at.clone(),
        updated_at: manifest.updated_at.clone(),
        samples_preview,
        manifest_url,
    }
}

fn upload_set_asset_to_cloud_backend(
    client: &reqwest::blocking::Client,
    backend: &CloudBackend,
    published_set_id: &str,
    owner_token: Option<&str>,
    asset: &PreparedSetAsset,
    on_bytes: &mut impl FnMut(u64),
) -> Result<String> {
    let pathname = format!("sets/{}/{}", published_set_id, asset.archive_path);
    match backend {
        CloudBackend::DirectBlob(blob_token) => upload_blob_direct(
            client,
            blob_token,
            &pathname,
            &asset.disk_path,
            &asset.ext,
            asset.size_bytes,
            on_bytes,
        ),
        CloudBackend::CustomHub(hub_url) => {
            let content_type = ext_to_mime(&asset.ext);
            let token_endpoint = format!("{hub_url}/api/sets/upload-token");
            let token_body = serde_json::json!({
                "set_id": published_set_id,
                "pathname": pathname,
                "content_type": content_type,
            });
            upload_blob_with_token_endpoint(
                client,
                &token_endpoint,
                &token_body,
                owner_token,
                &asset.disk_path,
                &asset.ext,
                asset.size_bytes,
                on_bytes,
            )
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn publish_sample_set_to_hub(
    store: &LibraryStore,
    stems_cache_dir: &Path,
    sample_clips_dir: &Path,
    artwork_cache_dir: &Path,
    set_id: &str,
    options: &PublishSampleSetOptions,
    app: Option<&AppHandle>,
) -> Result<PublishSetResultDto> {
    let existing_set = store
        .get_mashup_set(set_id)?
        .ok_or_else(|| anyhow!("Sample Set not found: {set_id}"))?;
    let backend = resolve_cloud_backend(store)?;
    let existing_token = store.get_mashup_set_publish_token(set_id);

    let published_set_id = existing_set
        .published_set_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            format!(
                "{}-{}",
                slugify(&existing_set.name, 28),
                &uuid::Uuid::new_v4().simple().to_string()[..6]
            )
        });

    emit_progress(
        app,
        PackProgressEvent {
            operation: "publish_set".into(),
            pack_name: existing_set.name.clone(),
            stage: "Preparing compact stem clips...".into(),
            progress: 0.02,
            bytes_done: 0,
            bytes_total: 1,
        },
    );

    let mut bundle = prepare_set_bundle(
        store,
        stems_cache_dir,
        sample_clips_dir,
        artwork_cache_dir,
        set_id,
        &published_set_id,
        options,
    )?;

    let allowed_origin = match &backend {
        CloudBackend::CustomHub(hub_url) => extract_origin(hub_url),
        CloudBackend::DirectBlob(_) => None,
    };
    let client = build_http_client_for_origin(allowed_origin)?;
    let total_bytes = bundle.total_bytes.max(1);
    let mut bytes_done = 0u64;
    let set_name = bundle.manifest.name.clone();

    for (&t_idx, art) in &bundle.track_artworks {
        let title = bundle.manifest.tracks[t_idx].title.clone();
        let stage = format!("Uploading artwork for {title}...");
        let url = upload_set_asset_to_cloud_backend(
            &client,
            &backend,
            &published_set_id,
            existing_token.as_deref(),
            art,
            &mut |delta| {
                bytes_done = bytes_done.saturating_add(delta);
                emit_progress(
                    app,
                    PackProgressEvent {
                        operation: "publish_set".into(),
                        pack_name: set_name.clone(),
                        stage: stage.clone(),
                        progress: (bytes_done as f32 / total_bytes as f32).clamp(0.04, 0.96),
                        bytes_done,
                        bytes_total: total_bytes,
                    },
                );
            },
        )?;
        bundle.manifest.tracks[t_idx].artwork_url = Some(url);
    }

    for (s_idx, st_idx, asset) in &bundle.sample_assets {
        let label = bundle.manifest.samples[*s_idx].label.clone();
        let stem_name = bundle.manifest.samples[*s_idx].stems[*st_idx]
            .stem_type
            .clone();
        let stage = format!("Uploading {label} ({stem_name})...");
        let url = upload_set_asset_to_cloud_backend(
            &client,
            &backend,
            &published_set_id,
            existing_token.as_deref(),
            asset,
            &mut |delta| {
                bytes_done = bytes_done.saturating_add(delta);
                emit_progress(
                    app,
                    PackProgressEvent {
                        operation: "publish_set".into(),
                        pack_name: set_name.clone(),
                        stage: stage.clone(),
                        progress: (bytes_done as f32 / total_bytes as f32).clamp(0.04, 0.96),
                        bytes_done,
                        bytes_total: total_bytes,
                    },
                );
            },
        )?;
        bundle.manifest.samples[*s_idx].stems[*st_idx].url = Some(url);
    }

    emit_progress(
        app,
        PackProgressEvent {
            operation: "publish_set".into(),
            pack_name: set_name.clone(),
            stage: "Publishing Sample Set manifest...".into(),
            progress: 0.98,
            bytes_done: total_bytes,
            bytes_total: total_bytes,
        },
    );

    let (final_id, share_url, delete_token) = match &backend {
        CloudBackend::DirectBlob(blob_token) => {
            let now = Utc::now().to_rfc3339();
            if bundle.manifest.created_at.trim().is_empty() {
                bundle.manifest.created_at = now.clone();
            }
            bundle.manifest.updated_at = now;
            let manifest_json = serde_json::to_vec_pretty(&bundle.manifest)?;
            let manifest_url = put_json_blob_direct(
                &client,
                blob_token,
                &format!("sets/{published_set_id}/manifest.json"),
                manifest_json,
            )?;
            let summary = build_set_catalog_summary(&bundle.manifest, Some(manifest_url.clone()));
            let catalog_json = serde_json::to_vec_pretty(&summary)?;
            let _ = put_json_blob_direct(
                &client,
                blob_token,
                &format!("catalog/sets/{published_set_id}.json"),
                catalog_json,
            )?;
            let custom_hub = get_hub_url(store);
            let share = if !custom_hub.is_empty() {
                format!("{custom_hub}/set/{published_set_id}")
            } else {
                manifest_url
            };
            (
                published_set_id.clone(),
                share,
                "vercel-blob-direct".to_string(),
            )
        }
        CloudBackend::CustomHub(hub_url) => {
            let mut pub_req = client
                .post(format!("{hub_url}/api/sets"))
                .json(&serde_json::json!({ "manifest": bundle.manifest }));
            if let Some(tok) = existing_token.as_deref() {
                pub_req = pub_req.header("x-pack-token", tok);
            }
            let pub_res = pub_req
                .send()
                .context("Failed to register published Sample Set on Hub")?;
            if !pub_res.status().is_success() {
                let status = pub_res.status();
                let body = pub_res.text().unwrap_or_default();
                anyhow::bail!("Publish set failed ({status}): {body}");
            }
            let published: PublishSetApiResponse = pub_res.json()?;
            (published.id, published.share_url, published.delete_token)
        }
    };

    let updated_set = store.set_mashup_set_publish_info(
        set_id,
        &final_id,
        &share_url,
        &delete_token,
        Some(&bundle.manifest.author),
        Some(&bundle.manifest.description),
        Some(&bundle.manifest.tags),
        Some(bundle.manifest.accent_color.as_deref()),
    )?;

    emit_progress(
        app,
        PackProgressEvent {
            operation: "publish_set".into(),
            pack_name: set_name,
            stage: "Published!".into(),
            progress: 1.0,
            bytes_done: total_bytes,
            bytes_total: total_bytes,
        },
    );

    Ok(PublishSetResultDto {
        set: updated_set,
        published_set_id: final_id,
        share_url,
    })
}

pub fn unpublish_sample_set_from_hub(store: &LibraryStore, set_id: &str) -> Result<MashupSetDto> {
    let set = store
        .get_mashup_set(set_id)?
        .ok_or_else(|| anyhow!("Sample Set not found: {set_id}"))?;
    let published_id = set
        .published_set_id
        .as_deref()
        .ok_or_else(|| anyhow!("Sample Set is not published online"))?;
    let owner_token = store.get_mashup_set_publish_token(set_id);

    let is_direct_blob = owner_token.as_deref() == Some("vercel-blob-direct")
        || set
            .published_url
            .as_deref()
            .map(|u| u.contains("blob.vercel-storage.com"))
            .unwrap_or(false);

    if is_direct_blob {
        let blob_token = get_vercel_blob_token(store).ok_or_else(|| {
            anyhow!(
                "Configure your Vercel Blob Read/Write Token in Settings → Cloud Storage to unpublish this Sample Set."
            )
        })?;
        let client = build_http_client_for_origin(None)?;
        let mut urls: Vec<String> = list_blobs_direct(
            &client,
            &blob_token,
            &format!("sets/{published_id}/"),
        )?
        .into_iter()
        .map(|b| b.url)
        .collect();
        if let Some(cat) = find_exact_blob_direct(
            &client,
            &blob_token,
            &format!("catalog/sets/{published_id}.json"),
        )? {
            urls.push(cat.url);
        }
        delete_blobs_direct(&client, &blob_token, &urls)?;
        return store.clear_mashup_set_publish_info(set_id);
    }

    let token = owner_token
        .ok_or_else(|| anyhow!("No owner token found for this published Sample Set"))?;
    let hub_url = set
        .published_url
        .as_deref()
        .and_then(extract_origin)
        .unwrap_or_else(|| get_hub_url(store));
    if hub_url.is_empty() {
        anyhow::bail!("No Hub URL configured to unpublish this Sample Set.");
    }

    let client = build_http_client_for_origin(extract_origin(&hub_url))?;
    let res = client
        .delete(format!("{hub_url}/api/sets/{published_id}"))
        .header("x-pack-token", token)
        .send()
        .context("Failed to contact Hub to unpublish Sample Set")?;

    if !res.status().is_success() && res.status().as_u16() != 404 {
        let status = res.status();
        let body = res.text().unwrap_or_default();
        anyhow::bail!("Unpublish set failed ({status}): {body}");
    }

    store.clear_mashup_set_publish_info(set_id)
}

pub fn list_hub_sample_sets(
    store: &LibraryStore,
    query: Option<&str>,
) -> Result<Vec<HubSetSummary>> {
    match resolve_cloud_backend(store)? {
        CloudBackend::DirectBlob(blob_token) => {
            let client = build_http_client_for_origin(None)?;
            let blobs = list_blobs_direct(&client, &blob_token, "catalog/sets/")?;
            let mut summaries = Vec::new();
            for b in blobs {
                if !b.pathname.ends_with(".json") {
                    continue;
                }
                let fetch_url = cache_bust_blob_url(&b.url, b.uploaded_at.as_deref());
                if validate_download_url(&fetch_url, None).is_err() {
                    continue;
                }
                if let Ok(res) = client.get(&fetch_url).send() {
                    if res.status().is_success() {
                        if let Ok(entry) = res.json::<HubSetSummary>() {
                            if !entry.id.is_empty() && !entry.name.is_empty() {
                                summaries.push(entry);
                            }
                        }
                    }
                }
            }
            if let Some(q) = query
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
            {
                summaries.retain(|s| {
                    s.name.to_ascii_lowercase().contains(&q)
                        || s.author.to_ascii_lowercase().contains(&q)
                        || s.description.to_ascii_lowercase().contains(&q)
                        || s.tags.iter().any(|t| t.to_ascii_lowercase().contains(&q))
                        || s.master_camelot.to_ascii_lowercase().contains(&q)
                        || s.samples_preview.iter().any(|sp| {
                            sp.label.to_ascii_lowercase().contains(&q)
                                || sp.track_title.to_ascii_lowercase().contains(&q)
                                || sp
                                    .track_artist
                                    .as_deref()
                                    .unwrap_or("")
                                    .to_ascii_lowercase()
                                    .contains(&q)
                        })
                });
            }
            summaries.sort_by(|a, b| {
                let b_ts = if b.updated_at.is_empty() {
                    &b.created_at
                } else {
                    &b.updated_at
                };
                let a_ts = if a.updated_at.is_empty() {
                    &a.created_at
                } else {
                    &a.updated_at
                };
                b_ts.cmp(a_ts)
            });
            Ok(summaries)
        }
        CloudBackend::CustomHub(hub_url) => {
            let client = build_http_client_for_origin(extract_origin(&hub_url))?;
            let mut url = Url::parse(&format!("{hub_url}/api/sets"))?;
            if let Some(q) = query.map(str::trim).filter(|s| !s.is_empty()) {
                url.query_pairs_mut().append_pair("q", q);
            }
            let res = client
                .get(url)
                .send()
                .context("Failed to fetch Sample Sets Hub catalog")?;
            if !res.status().is_success() {
                let status = res.status();
                let body = res.text().unwrap_or_default();
                anyhow::bail!("Hub sets catalog error ({status}): {body}");
            }
            let parsed: ListHubSetsResponse = res.json()?;
            Ok(parsed.sets)
        }
    }
}

/// Resolve a raw set ID, a `/set/<id>` share URL, an `/api/sets/<id>` URL,
/// a scheme-less URL (`packs.example.com/set/<id>`),
/// or a `mashedup://install-set?...` / `mashedup://install-set/<id>` deep link into `(hub_origin, set_id)`.
fn resolve_hub_set_target(default_hub_url: &str, id_or_url: &str) -> Result<(String, String)> {
    let trimmed = id_or_url.trim();
    if trimmed.is_empty() {
        anyhow::bail!("Enter a sample set link or set ID");
    }

    if trimmed.len() >= 11 && trimmed[..11].eq_ignore_ascii_case("mashedup://") {
        let parsed = Url::parse(trimmed).context("Invalid mashedup:// deep link")?;
        for (k, v) in parsed.query_pairs() {
            if (k == "url" || k == "set" || k == "id") && !v.trim().is_empty() {
                return resolve_hub_set_target(default_hub_url, &v);
            }
        }
        let segments: Vec<&str> = parsed
            .path_segments()
            .map(|it| it.filter(|s| !s.is_empty()).collect())
            .unwrap_or_default();
        if let Some(last) = segments.last().copied() {
            let clean_id = last.trim_end_matches(".json").to_string();
            return Ok((default_hub_url.to_string(), clean_id));
        }
        anyhow::bail!("Could not extract set ID from deep link: {trimmed}");
    }

    let normalized_url = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        Some(trimmed.to_string())
    } else {
        prepend_scheme_if_schemeless_url(trimmed)
    };

    if let Some(url_str) = normalized_url {
        let parsed = Url::parse(&url_str).context("Invalid sample set URL")?;
        let origin = extract_origin(&url_str)
            .ok_or_else(|| anyhow!("Invalid sample set URL origin: {trimmed}"))?;
        let segments: Vec<&str> = parsed
            .path_segments()
            .map(|it| it.filter(|s| !s.is_empty()).collect())
            .unwrap_or_default();
        let id = segments
            .last()
            .copied()
            .ok_or_else(|| anyhow!("Could not extract set ID from URL: {trimmed}"))?;
        let clean_id = id.trim_end_matches(".json").to_string();
        return Ok((origin, clean_id));
    }

    Ok((default_hub_url.to_string(), trimmed.to_string()))
}

pub fn fetch_hub_sample_set(store: &LibraryStore, id_or_url: &str) -> Result<HubSetDetailDto> {
    let default_hub = get_hub_url(store);
    let allowed_local_origin = extract_origin(&default_hub);

    // 1. Direct manifest JSON URL (works without any Blob key so anyone can install a shared link)
    if let Some(direct_url) = extract_direct_manifest_url(id_or_url) {
        validate_download_url(&direct_url, allowed_local_origin.as_deref())?;
        let client = build_http_client_for_origin(allowed_local_origin)?;
        let res = client
            .get(&direct_url)
            .send()
            .with_context(|| format!("Failed to fetch sample set manifest from {direct_url}"))?;
        if !res.status().is_success() {
            let status = res.status();
            let body = res.text().unwrap_or_default();
            anyhow::bail!("Sample set manifest fetch failed ({status}): {body}");
        }
        let body_bytes = res.bytes()?;
        let (manifest, summary) =
            if let Ok(wrapped) = serde_json::from_slice::<GetHubSetResponse>(&body_bytes) {
                (wrapped.manifest, wrapped.summary)
            } else {
                let m: SetManifest = serde_json::from_slice(&body_bytes)
                    .context("Invalid Sample Set manifest JSON")?;
                let s = build_set_catalog_summary(&m, Some(direct_url.clone()));
                (m, Some(s))
            };
        let installed_set_id = store.find_mashup_set_by_published_id(&manifest.id);
        return Ok(HubSetDetailDto {
            share_url: direct_url,
            manifest,
            summary,
            installed_set_id,
        });
    }

    // 2. Resolve URL or bare ID
    let (origin, set_id) = resolve_hub_set_target(&default_hub, id_or_url)?;

    if origin.is_empty() || (origin == default_hub && get_vercel_blob_token(store).is_some()) {
        if let Some(blob_token) = get_vercel_blob_token(store) {
            let client = build_http_client_for_origin(None)?;
            let pathname = format!("sets/{set_id}/manifest.json");
            let blob = find_exact_blob_direct(&client, &blob_token, &pathname)?
                .ok_or_else(|| {
                    anyhow!("Sample set \"{set_id}\" not found in your Vercel Blob store")
                })?;
            let fetch_url = cache_bust_blob_url(&blob.url, blob.uploaded_at.as_deref());
            validate_download_url(&fetch_url, None)?;
            let res = client
                .get(&fetch_url)
                .send()
                .with_context(|| format!("Failed to fetch sample set \"{set_id}\" manifest"))?;
            if !res.status().is_success() {
                let status = res.status();
                let body = res.text().unwrap_or_default();
                anyhow::bail!("Sample set lookup failed ({status}): {body}");
            }
            let manifest: SetManifest = res.json()?;
            let summary = build_set_catalog_summary(&manifest, Some(blob.url.clone()));
            let installed_set_id = store.find_mashup_set_by_published_id(&manifest.id);
            let share_url = if !default_hub.is_empty() {
                format!("{default_hub}/set/{}", manifest.id)
            } else {
                blob.url
            };
            return Ok(HubSetDetailDto {
                share_url,
                manifest,
                summary: Some(summary),
                installed_set_id,
            });
        }
    }

    if origin.is_empty() {
        anyhow::bail!(
            "Paste a full manifest/share URL or configure your Vercel Blob Read/Write Token in Settings → Cloud Storage."
        );
    }

    let api_url = format!("{origin}/api/sets/{set_id}");
    validate_download_url(&api_url, allowed_local_origin.as_deref())?;
    let client = build_http_client_for_origin(allowed_local_origin)?;
    let res = client
        .get(&api_url)
        .send()
        .with_context(|| format!("Failed to fetch sample set \"{set_id}\" from {origin}"))?;
    if !res.status().is_success() {
        let status = res.status();
        let body = res.text().unwrap_or_default();
        anyhow::bail!("Sample set lookup failed ({status}): {body}");
    }
    let parsed: GetHubSetResponse = res.json()?;
    let installed_set_id = store.find_mashup_set_by_published_id(&parsed.manifest.id);

    Ok(HubSetDetailDto {
        share_url: format!("{origin}/set/{}", parsed.manifest.id),
        manifest: parsed.manifest,
        summary: parsed.summary,
        installed_set_id,
    })
}

fn normalize_installed_set_id(raw_id: &str) -> String {
    let clean = sanitize_key(raw_id);
    if clean.starts_with("set_") {
        clean
    } else {
        format!("set_{clean}")
    }
}

fn make_installed_set_track_id(local_set_id: &str, track_key: &str, idx: usize) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in format!("{local_set_id}::trk::{track_key}::{idx}").as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("set_{:012x}", hash & 0xFFFF_FFFF_FFFF)
}

fn make_installed_set_loop_id(local_set_id: &str, sample_key: &str, idx: usize) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in format!("{local_set_id}::smp::{sample_key}::{idx}").as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("setloop_{:012x}", hash & 0xFFFF_FFFF_FFFF)
}

fn persist_installed_set_manifest(
    store: &LibraryStore,
    local_set_id: &str,
    share_url: &str,
    manifest: &SetManifest,
    local_track_id_by_key: &HashMap<String, String>,
    track_artwork_keys: &HashMap<String, String>,
    sample_local_data: &HashMap<String, (String, PathBuf, Option<PathBuf>)>,
) -> Result<MashupSetDto> {
    // Group installed LoopDtos by track_key
    let mut loops_by_track_key: HashMap<String, Vec<(LoopDto, Option<String>)>> = HashMap::new();
    let mut primary_file_by_track_key: HashMap<String, PathBuf> = HashMap::new();
    let mut loop_id_by_sample_key: HashMap<String, String> = HashMap::new();

    let tracks_by_key: HashMap<&str, &SetTrackEntry> = manifest
        .tracks
        .iter()
        .map(|t| (t.track_key.as_str(), t))
        .collect();

    for smp in &manifest.samples {
        let Some((local_loop_id, clip_dir, standalone_audio_path)) =
            sample_local_data.get(&smp.sample_key)
        else {
            continue;
        };
        let Some(local_track_id) = local_track_id_by_key.get(&smp.track_key) else {
            continue;
        };
        let trk = tracks_by_key.get(smp.track_key.as_str()).copied();

        let primary_stem = StemType::from_str_name(&smp.stem_type).unwrap_or(StemType::Drums);
        let parsed_active: Vec<StemType> = smp
            .active_stems
            .iter()
            .filter_map(|s| StemType::from_str_name(s))
            .collect();
        let canonical_active: Vec<String> =
            canonicalize_active_stems(primary_stem, &parsed_active)
                .into_iter()
                .map(|s| s.as_str().to_string())
                .collect();
        let canonical_stem = primary_stem.as_str().to_string();

        // Pick a representative audio file on disk for the parent track's unique `file_path`
        if !primary_file_by_track_key.contains_key(&smp.track_key) {
            if let Some(ref sa) = standalone_audio_path {
                primary_file_by_track_key.insert(smp.track_key.clone(), sa.clone());
            } else {
                for st in StemType::ALL {
                    if let Ok(p) = resolve_stem_file(clip_dir, st) {
                        primary_file_by_track_key.insert(smp.track_key.clone(), p);
                        break;
                    }
                }
            }
        }

        let loop_dto = LoopDto {
            id: local_loop_id.clone(),
            track_id: local_track_id.clone(),
            track_title: trk.map(|t| t.title.clone()).unwrap_or_else(|| smp.label.clone()),
            track_artist: trk.and_then(|t| t.artist.clone()),
            track_bpm: trk.and_then(|t| t.avg_bpm),
            track_camelot: trk.and_then(|t| t.camelot_key.clone()),
            track_musical_key: trk.and_then(|t| t.musical_key.clone()),
            bpm: smp.bpm_override.or_else(|| trk.and_then(|t| t.avg_bpm)),
            camelot_key: smp
                .camelot_override
                .clone()
                .or_else(|| trk.and_then(|t| t.camelot_key.clone())),
            musical_key: trk.and_then(|t| t.musical_key.clone()),
            bpm_override: smp.bpm_override,
            camelot_override: smp.camelot_override.clone(),
            key_sync: smp.key_sync,
            play_mode: smp.play_mode.clone(),
            quantize_oneshot: smp.quantize_oneshot,
            warp_enabled: smp.warp_enabled,
            start_sec: smp.start_sec,
            end_sec: smp.end_sec,
            color: smp.color.clone(),
            stop_fx: smp.stop_fx.clone(),
            stop_fx_beats: smp.stop_fx_beats,
            stop_fx_decay: smp.stop_fx_decay,
            stem_type: canonical_stem,
            active_stems: canonical_active,
            available_stems: smp.available_stems.clone(),
            slot_order: smp.slot_order,
            prep_slot: smp.prep_slot,
            label: smp.label.clone(),
            lyrics_text: smp.lyrics_text.clone(),
            start_beat: smp.start_beat,
            end_beat: smp.end_beat,
            bar_count: smp.bar_count.max(1),
            pickup_ms: smp.pickup_ms,
            intro_beats: smp.intro_beats,
            outro_beats: smp.outro_beats,
            clip_dir: if standalone_audio_path.is_some() {
                None
            } else {
                Some(clip_dir.to_string_lossy().to_string())
            },
            clip_offset_sec: if standalone_audio_path.is_some() {
                0.0
            } else {
                smp.clip_offset_sec.max(0.0)
            },
            arrangement_json: smp.arrangement_json.clone(),
            energy_score: smp.energy_score,
            seam_score: smp.seam_score,
            warp_mode: smp.warp_mode.clone(),
            is_pinned: smp.is_pinned,
            is_hidden: smp.is_hidden,
            section_index: smp.section_index,
            semitone_distance: None,
            key_compatible: true,
        };

        let standalone_str = standalone_audio_path
            .as_ref()
            .map(|p| p.to_string_lossy().to_string());
        loops_by_track_key
            .entry(smp.track_key.clone())
            .or_default()
            .push((loop_dto, standalone_str));
        loop_id_by_sample_key.insert(smp.sample_key.clone(), local_loop_id.clone());
    }

    let mut cached_metas = Vec::new();
    for trk in &manifest.tracks {
        let Some(local_track_id) = local_track_id_by_key.get(&trk.track_key) else {
            continue;
        };
        let Some(track_loops) = loops_by_track_key.get(&trk.track_key) else {
            continue;
        };
        let primary_path = primary_file_by_track_key
            .get(&trk.track_key)
            .cloned()
            .unwrap_or_else(|| PathBuf::from(format!("set://{local_set_id}/{}", trk.track_key)));
        let file_path_str = primary_path.to_string_lossy().to_string();

        store.upsert_set_imported_track(
            local_track_id,
            &file_path_str,
            &trk.title,
            trk.artist.as_deref().unwrap_or(""),
            trk.duration_sec,
            trk.avg_bpm.unwrap_or(120.0),
            trk.musical_key.as_deref().unwrap_or(""),
            trk.camelot_key.as_deref().unwrap_or(""),
            trk.is_variable_bpm,
            trk.integrated_lufs,
            &trk.beat_times,
            &trk.downbeat_indices,
            &trk.sections,
            track_loops,
        )?;

        if let Some(ref color) = trk.color {
            let _ = store.set_track_color(&file_path_str, Some(color));
        }

        let (file_size, mtime_sec) = std::fs::metadata(&primary_path)
            .map(|m| {
                let mt = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                (m.len(), mt)
            })
            .unwrap_or((0, 0));

        let art_key = track_artwork_keys.get(&trk.track_key).cloned();
        cached_metas.push(CachedFileMeta {
            file_path: file_path_str,
            file_size,
            mtime_sec,
            title: Some(trk.title.clone()),
            artist: trk.artist.clone(),
            duration_sec: trk.duration_sec,
            tag_bpm: trk.avg_bpm,
            tag_key: trk.camelot_key.clone(),
            has_artwork: art_key.is_some(),
            artwork_key: art_key,
            added_at: Some(Utc::now().to_rfc3339()),
        });
    }

    let _ = store.put_cached_file_metas_batch(&cached_metas);

    // Remap lanes_state from portable sample_keys -> local_loop_ids
    let mut local_lanes: Vec<Vec<Option<String>>> = vec![vec![None; SLOTS_PER_LANE]; NUM_LANES];
    for (lane, row) in manifest.lanes_state.iter().take(NUM_LANES).enumerate() {
        for (slot, key_opt) in row.iter().take(SLOTS_PER_LANE).enumerate() {
            if let Some(key) = key_opt {
                local_lanes[lane][slot] = loop_id_by_sample_key.get(key).cloned();
            }
        }
    }

    let lanes_value = serde_json::to_value(&local_lanes)?;
    store.upsert_installed_mashup_set(
        local_set_id,
        &manifest.name,
        &manifest.author,
        &manifest.description,
        &manifest.tags,
        manifest.accent_color.as_deref(),
        manifest.master_bpm,
        &manifest.master_camelot,
        &lanes_value,
        &manifest.scenes,
        "installed_hub",
        Some(share_url),
        Some(&manifest.id),
        Some(share_url),
    )
}

fn ensure_not_local_set_overwrite(store: &LibraryStore, local_set_id: &str) -> Result<()> {
    if let Ok(Some(existing)) = store.get_mashup_set(local_set_id) {
        if existing.source_kind == "local" {
            anyhow::bail!(
                "This Sample Set is already your local set (\"{}\") — edit or publish updates from My Sets instead of re-importing.",
                existing.name
            );
        }
    }
    Ok(())
}

pub fn install_sample_set_from_hub(
    store: &LibraryStore,
    sample_clips_dir: &Path,
    artwork_cache_dir: &Path,
    id_or_url: &str,
    app: Option<&AppHandle>,
) -> Result<MashupSetDto> {
    let detail = fetch_hub_sample_set(store, id_or_url)?;
    let manifest = detail.manifest;
    if manifest.samples.is_empty() {
        anyhow::bail!("Sample Set \"{}\" contains no samples", manifest.name);
    }

    if let Some(ref existing_id) = detail.installed_set_id {
        ensure_not_local_set_overwrite(store, existing_id)?;
    }

    let local_set_id = detail
        .installed_set_id
        .unwrap_or_else(|| normalize_installed_set_id(&manifest.id));
    ensure_not_local_set_overwrite(store, &local_set_id)?;

    let allowed_local_origin = extract_origin(&get_hub_url(store));
    let client = build_http_client_for_origin(allowed_local_origin.clone())?;
    std::fs::create_dir_all(sample_clips_dir)?;
    std::fs::create_dir_all(artwork_cache_dir)?;

    let total_bytes: u64 = manifest
        .samples
        .iter()
        .flat_map(|s| s.stems.iter())
        .map(|st| st.size_bytes)
        .sum::<u64>()
        .max(1);
    let mut bytes_done = 0u64;
    let set_name = manifest.name.clone();

    emit_progress(
        app,
        PackProgressEvent {
            operation: "install_set_hub".into(),
            pack_name: set_name.clone(),
            stage: "Downloading Sample Set clips...".into(),
            progress: 0.02,
            bytes_done: 0,
            bytes_total: total_bytes,
        },
    );

    let mut local_track_id_by_key = HashMap::new();
    let mut track_artwork_keys = HashMap::new();

    for (t_idx, trk) in manifest.tracks.iter().enumerate() {
        let local_track_id = make_installed_set_track_id(&local_set_id, &trk.track_key, t_idx);
        local_track_id_by_key.insert(trk.track_key.clone(), local_track_id.clone());

        if let Some(ref art_url) = trk.artwork_url {
            let ext = guess_ext_from_url(art_url, "jpg");
            let key = format!("setart_{}.{}", sanitize_key(&local_track_id), ext);
            let out_path = artwork_cache_dir.join(&key);
            if download_url_to_file(
                &client,
                art_url,
                &out_path,
                allowed_local_origin.as_deref(),
                &mut |_| {},
            )
            .is_ok()
            {
                track_artwork_keys.insert(trk.track_key.clone(), key);
            }
        }
    }

    let mut sample_local_data: HashMap<String, (String, PathBuf, Option<PathBuf>)> = HashMap::new();

    for (s_idx, smp) in manifest.samples.iter().enumerate() {
        let local_loop_id = make_installed_set_loop_id(&local_set_id, &smp.sample_key, s_idx);
        let clip_dir = sample_clips_dir.join(&local_loop_id);
        std::fs::create_dir_all(&clip_dir)?;
        clear_stale_stem_files(&clip_dir);

        let mut standalone_path: Option<PathBuf> = None;

        for stem in &smp.stems {
            let stem_url = stem.url.as_deref().ok_or_else(|| {
                anyhow!(
                    "Stem {} for sample \"{}\" has no download URL",
                    stem.stem_type,
                    smp.label
                )
            })?;
            let ext = sanitize_ext(&stem.ext);
            let dest = if smp.is_standalone_audio || stem.stem_type.eq_ignore_ascii_case("audio") {
                let p = clip_dir.join(format!("audio.{ext}"));
                standalone_path = Some(p.clone());
                p
            } else {
                let stem_type =
                    StemType::from_str_name(&stem.stem_type).unwrap_or(StemType::Drums);
                clip_dir.join(format!("{}.{}", stem_type.as_str(), ext))
            };

            let stage = format!("Downloading {} ({})...", smp.label, stem.stem_type);
            let mut last_emit = 0u64;
            download_url_to_file(
                &client,
                stem_url,
                &dest,
                allowed_local_origin.as_deref(),
                &mut |delta| {
                    bytes_done = bytes_done.saturating_add(delta);
                    if bytes_done.saturating_sub(last_emit) >= 128 * 1024
                        || bytes_done >= total_bytes
                    {
                        last_emit = bytes_done;
                        emit_progress(
                            app,
                            PackProgressEvent {
                                operation: "install_set_hub".into(),
                                pack_name: set_name.clone(),
                                stage: stage.clone(),
                                progress: (bytes_done as f32 / total_bytes as f32)
                                    .clamp(0.04, 0.96),
                                bytes_done,
                                bytes_total: total_bytes,
                            },
                        );
                    }
                },
            )?;
        }

        sample_local_data.insert(
            smp.sample_key.clone(),
            (local_loop_id, clip_dir, standalone_path),
        );
    }

    let set_dto = persist_installed_set_manifest(
        store,
        &local_set_id,
        &detail.share_url,
        &manifest,
        &local_track_id_by_key,
        &track_artwork_keys,
        &sample_local_data,
    )?;

    // Fire-and-forget import counter bump on the Hub
    if let Some(origin) = extract_origin(&detail.share_url) {
        let hit_url = format!("{origin}/api/sets/{}/install-hit", manifest.id);
        let _ = client.post(hit_url).send();
    }

    emit_progress(
        app,
        PackProgressEvent {
            operation: "install_set_hub".into(),
            pack_name: set_name,
            stage: "Imported!".into(),
            progress: 1.0,
            bytes_done: total_bytes,
            bytes_total: total_bytes,
        },
    );

    Ok(set_dto)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::seed_demo_tracks;

    #[test]
    fn roundtrip_sample_set_bundle_and_install_preserves_clips_lanes_and_metadata() {
        let tmp = std::env::temp_dir().join(format!(
            "mashedup_set_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let src_dir = tmp.join("src");
        let dst_dir = tmp.join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        let src_store = LibraryStore::open(src_dir.join("library.db")).unwrap();
        let src_stems = src_dir.join("stems_cache");
        let src_clips = src_dir.join("sample_clips");
        let src_art = src_dir.join("artwork_cache");
        std::fs::create_dir_all(&src_stems).unwrap();
        std::fs::create_dir_all(&src_clips).unwrap();
        std::fs::create_dir_all(&src_art).unwrap();

        let seeded = seed_demo_tracks(&src_store, &src_stems).unwrap();
        assert_eq!(seeded, 2);

        let t1 = src_store.get_track_detail("demo_sunset_8a").unwrap();
        let t2 = src_store.get_track_detail("demo_neon_10a").unwrap();
        let l1 = t1.loops[0].id.clone();
        let l2 = t2.loops[0].id.clone();

        // Customize l1 with one-shot mode, color, stop FX & a DAW arrangement_json to verify full fidelity
        src_store
            .update_loop(&crate::db::LoopUpdateInput {
                id: l1.clone(),
                play_mode: Some("one_shot".into()),
                color: Some("purple".into()),
                stop_fx: Some("echo_out".into()),
                stop_fx_beats: Some(1.0),
                stop_fx_decay: Some(0.7),
                ..Default::default()
            })
            .unwrap();
        let sample_arr_json = r#"{"version":1,"bpm":124.0,"length_beats":16.0,"snap_beats":0.25,"lanes":[],"clips":[]}"#;
        src_store
            .set_loop_arrangement(
                &l1,
                Some(sample_arr_json),
                None,
                0.0,
                4,
                Some(124.0),
                &["drums".into(), "instrumental".into(), "vocals".into()],
                None,
                None,
            )
            .unwrap();

        let mut lanes = vec![vec![None; SLOTS_PER_LANE]; NUM_LANES];
        lanes[0][0] = Some(l1.clone());
        lanes[2][1] = Some(l2.clone());

        let saved_set = MashupSetDto {
            id: "set_local_test".into(),
            name: "Peak Hour Test Set".into(),
            master_bpm: 126.5,
            master_camelot: "8A".into(),
            lanes_state: serde_json::to_value(&lanes).unwrap(),
            scenes: vec![MashupSceneDto {
                index: 0,
                name: "Drop".into(),
                active_slots: [
                    Some(0),
                    None,
                    Some(1),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                ],
            }],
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
        src_store.save_mashup_set(&saved_set).unwrap();

        let bundle = prepare_set_bundle(
            &src_store,
            &src_stems,
            &src_clips,
            &src_art,
            &saved_set.id,
            "peak-hour-test-set-abc123",
            &PublishSampleSetOptions {
                author: Some("DJ Demo".into()),
                description: Some("Shared test set".into()),
                tags: Some(vec!["house".into(), "mashup".into()]),
                accent_color: Some("teal".into()),
            },
        )
        .unwrap();

        assert_eq!(bundle.manifest.samples.len(), 2);
        assert_eq!(bundle.manifest.tracks.len(), 2);
        assert!(bundle.total_bytes > 0);
        // Verify JSON roundtrip of manifest
        let json = serde_json::to_string(&bundle.manifest).unwrap();
        let manifest: SetManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(manifest.samples[0].play_mode, "one_shot");
        assert_eq!(manifest.samples[0].color.as_deref(), Some("purple"));
        assert_eq!(manifest.samples[0].stop_fx, "echo_out");
        assert_eq!(
            manifest.samples[0].arrangement_json.as_deref(),
            Some(sample_arr_json)
        );

        // Simulate destination user importing the set by copying prepared clip files locally
        let dst_store = LibraryStore::open(dst_dir.join("library.db")).unwrap();
        let dst_clips = dst_dir.join("sample_clips");
        std::fs::create_dir_all(&dst_clips).unwrap();

        let local_set_id = normalize_installed_set_id(&manifest.id);
        let mut local_track_id_by_key = HashMap::new();
        for (ti, trk) in manifest.tracks.iter().enumerate() {
            local_track_id_by_key.insert(
                trk.track_key.clone(),
                make_installed_set_track_id(&local_set_id, &trk.track_key, ti),
            );
        }

        let mut sample_local_data = HashMap::new();
        for (si, smp) in manifest.samples.iter().enumerate() {
            let lid = make_installed_set_loop_id(&local_set_id, &smp.sample_key, si);
            let cdir = dst_clips.join(&lid);
            std::fs::create_dir_all(&cdir).unwrap();
            for (asset_si, asset_sti, asset) in &bundle.sample_assets {
                if *asset_si == si {
                    let stem_name = &smp.stems[*asset_sti].stem_type;
                    let dst_file = cdir.join(format!("{stem_name}.{}", asset.ext));
                    std::fs::copy(&asset.disk_path, &dst_file).unwrap();
                }
            }
            sample_local_data.insert(smp.sample_key.clone(), (lid, cdir, None));
        }

        let installed = persist_installed_set_manifest(
            &dst_store,
            &local_set_id,
            "https://packs.example.com/set/peak-hour-test-set-abc123",
            &manifest,
            &local_track_id_by_key,
            &HashMap::new(),
            &sample_local_data,
        )
        .unwrap();

        assert_eq!(installed.name, "Peak Hour Test Set");
        assert_eq!(installed.author, "DJ Demo");
        assert_eq!(installed.master_bpm, 126.5);
        assert_eq!(installed.master_camelot, "8A");
        assert_eq!(installed.source_kind, "installed_hub");
        assert_eq!(installed.scenes.len(), 1);

        let imported_lanes = normalize_lanes_state(&installed.lanes_state);
        let imported_l1 = imported_lanes[0][0].as_ref().unwrap();
        let imported_l2 = imported_lanes[2][1].as_ref().unwrap();

        let meta1 = dst_store.get_loop_slot_meta(imported_l1).unwrap();
        let meta2 = dst_store.get_loop_slot_meta(imported_l2).unwrap();
        assert_eq!(meta1.play_mode.as_str(), "one_shot");
        assert_eq!(meta1.color.as_deref(), Some("purple"));
        assert_eq!(meta1.stop_fx.as_str(), "echo_out");
        assert!(meta1.stem_file_paths.iter().all(|p| p.is_some()));
        assert!(meta2.stem_file_paths.iter().all(|p| p.is_some()));
        assert_eq!(
            dst_store
                .get_loop_arrangement_json(imported_l1)
                .unwrap()
                .as_deref(),
            Some(sample_arr_json)
        );

        // Re-importing the exact same set is idempotent (no duplicate tracks or sets!)
        let _reinstalled = persist_installed_set_manifest(
            &dst_store,
            &local_set_id,
            "https://packs.example.com/set/peak-hour-test-set-abc123",
            &manifest,
            &local_track_id_by_key,
            &HashMap::new(),
            &sample_local_data,
        )
        .unwrap();
        assert_eq!(dst_store.list_mashup_sets().unwrap().len(), 1);
        assert_eq!(dst_store.list_tracks().unwrap().len(), 2);

        // Self-reimport guard blocks overwriting a local set, but allows installed_hub sets
        assert!(ensure_not_local_set_overwrite(&src_store, &saved_set.id).is_err());
        assert!(ensure_not_local_set_overwrite(&dst_store, &local_set_id).is_ok());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn resolve_hub_set_target_handles_schemeless_and_path_based_deep_links() {
        let default_hub = "https://packs.example.com";

        // Raw ID
        assert_eq!(
            resolve_hub_set_target(default_hub, "my-set-abc123").unwrap(),
            (default_hub.to_string(), "my-set-abc123".to_string())
        );

        // Full HTTPS share URL
        assert_eq!(
            resolve_hub_set_target(
                default_hub,
                "https://packs.example.com/set/my-set-abc123"
            )
            .unwrap(),
            (default_hub.to_string(), "my-set-abc123".to_string())
        );

        // Path-based mashedup:// deep link
        assert_eq!(
            resolve_hub_set_target(default_hub, "mashedup://install-set/my-set-abc123").unwrap(),
            (default_hub.to_string(), "my-set-abc123".to_string())
        );

        // Query-based mashedup:// deep link
        assert_eq!(
            resolve_hub_set_target(default_hub, "mashedup://install-set?id=my-set-abc123").unwrap(),
            (default_hub.to_string(), "my-set-abc123".to_string())
        );

        // Scheme-less domain URL
        assert_eq!(
            resolve_hub_set_target(default_hub, "packs.example.com/set/my-set-abc123")
                .unwrap(),
            (
                "https://packs.example.com".to_string(),
                "my-set-abc123".to_string()
            )
        );

        // Scheme-less localhost URL
        assert_eq!(
            resolve_hub_set_target(default_hub, "localhost:3090/set/my-set-abc123").unwrap(),
            (
                "http://localhost:3090".to_string(),
                "my-set-abc123".to_string()
            )
        );

        // Empty deep link without query or path segment is rejected
        assert!(resolve_hub_set_target(default_hub, "mashedup://install-set").is_err());
    }
}
