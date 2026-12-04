//! Shareable & installable multi-track Sample Packs:
//! - Portable `.mupack` ZIP archive export, inspection, and installation.
//! - Online Sample Pack Hub integration (Vercel + Vercel Blob direct & multipart uploads/downloads).

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{anyhow, Context, Result};
use chrono::Utc;
use mashedup_audio_engine::decoder::{decode_audio_file, AudioBufferCache};
use mashedup_audio_engine::recorder::encode_stereo_flac;
use mashedup_audio_engine::types::{canonicalize_active_stems, StemType};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use url::Url;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::db::{
    resolve_stem_file, CachedFileMeta, LibraryStore, LoopDto, SamplePackDto, SectionDto,
};
use crate::sample_clips;

pub const DEFAULT_PACK_HUB_URL: &str = "";
pub const PACK_HUB_URL_SETTING_KEY: &str = "sample_pack_hub_url_v1";
pub const VERCEL_BLOB_TOKEN_SETTING_KEY: &str = "vercel_blob_token_v1";
pub(crate) const VERCEL_BLOB_API_URL: &str = "https://vercel.com/api/blob";
pub(crate) const VERCEL_BLOB_API_VERSION: &str = "11";
pub const PACK_FORMAT_VERSION: u32 = 1;

/// Threshold above which Vercel Blob uploads switch from single `PUT` to S3-compatible multipart upload.
const BLOB_MULTIPART_THRESHOLD_BYTES: u64 = 4_500_000;
/// 8 MiB per multipart part (Vercel Blob / S3 requires >= 5 MiB for non-final parts).
const BLOB_PART_SIZE_BYTES: usize = 8 * 1024 * 1024;
/// Hard per-file download cap (512 MiB) so a malicious manifest cannot exhaust local disk space.
pub(crate) const MAX_DOWNLOAD_FILE_BYTES: u64 = 512 * 1024 * 1024;

fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackLoopEntry {
    pub id: String,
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
    #[serde(default = "default_true_pack")]
    pub key_sync: bool,
    #[serde(default = "default_play_mode_loop")]
    pub play_mode: String,
    #[serde(default)]
    pub quantize_oneshot: bool,
    #[serde(default = "default_true_pack")]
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
    #[serde(default = "default_stop_fx_beats_pack")]
    pub stop_fx_beats: f32,
    #[serde(default = "default_stop_fx_decay_pack")]
    pub stop_fx_decay: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrangement_json: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub clip_offset_sec: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clip_stems: Vec<PackStemAsset>,
}

fn default_true_pack() -> bool {
    true
}

fn default_play_mode_loop() -> String {
    "loop".to_string()
}

fn default_warp_mode() -> String {
    "beat_lock".to_string()
}

fn default_stop_fx_none() -> String {
    "none".to_string()
}

fn default_stop_fx_beats_pack() -> f32 {
    0.75
}

fn default_stop_fx_decay_pack() -> f32 {
    0.62
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackStemAsset {
    pub stem_type: String,
    pub filename: String,
    pub ext: String,
    pub size_bytes: u64,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackTrackManifest {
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
    #[serde(default)]
    pub loops: Vec<PackLoopEntry>,
    #[serde(default)]
    pub stems: Vec<PackStemAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackManifest {
    #[serde(default = "default_format_version")]
    pub format_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default)]
    pub accent_color: Option<String>,
    #[serde(default)]
    pub cover_filename: Option<String>,
    #[serde(default)]
    pub cover_url: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub tracks: Vec<PackTrackManifest>,
}

fn default_format_version() -> u32 {
    PACK_FORMAT_VERSION
}

fn default_version() -> String {
    "1.0.0".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubPackTrackPreview {
    pub track_key: String,
    pub title: String,
    pub artist: Option<String>,
    pub avg_bpm: Option<f64>,
    pub camelot_key: Option<String>,
    pub duration_sec: f64,
    pub loop_count: usize,
    pub artwork_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubPackSummary {
    pub id: String,
    pub name: String,
    pub author: String,
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub version: String,
    pub accent_color: Option<String>,
    pub cover_url: Option<String>,
    pub track_count: usize,
    pub loop_count: usize,
    pub bpm_min: Option<f64>,
    pub bpm_max: Option<f64>,
    #[serde(default)]
    pub camelot_keys: Vec<String>,
    pub total_size_bytes: u64,
    #[serde(default)]
    pub installs: u64,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub tracks_preview: Vec<HubPackTrackPreview>,
    #[serde(default)]
    pub manifest_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudStorageSettingsDto {
    pub vercel_blob_token: String,
    pub env_token_present: bool,
    pub hub_url: String,
    pub configured: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudStorageTestResultDto {
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone)]
pub(crate) enum CloudBackend {
    DirectBlob(String),
    CustomHub(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubPackDetailDto {
    pub manifest: PackManifest,
    pub summary: Option<HubPackSummary>,
    pub share_url: String,
    pub installed_pack_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishPackResultDto {
    pub pack: SamplePackDto,
    pub published_pack_id: String,
    pub share_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackProgressEvent {
    /// `"export" | "install_file" | "publish" | "install_hub"`
    pub operation: String,
    pub pack_name: String,
    pub stage: String,
    /// `0.0..=1.0`
    pub progress: f32,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

pub(crate) fn emit_progress(app: Option<&AppHandle>, evt: PackProgressEvent) {
    if let Some(h) = app {
        let _ = h.emit("mashedup://pack-progress", &evt);
    }
}

pub fn vercel_blob_env_token_present() -> bool {
    std::env::var("BLOB_READ_WRITE_TOKEN")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
}

pub fn get_stored_vercel_blob_token(store: &LibraryStore) -> String {
    store
        .get_setting(VERCEL_BLOB_TOKEN_SETTING_KEY)
        .and_then(|raw| serde_json::from_str::<String>(&raw).ok().or(Some(raw)))
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

pub fn get_vercel_blob_token(store: &LibraryStore) -> Option<String> {
    let stored = get_stored_vercel_blob_token(store);
    if !stored.is_empty() {
        return Some(stored);
    }
    std::env::var("BLOB_READ_WRITE_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn get_hub_url(store: &LibraryStore) -> String {
    store
        .get_setting(PACK_HUB_URL_SETTING_KEY)
        .and_then(|raw| serde_json::from_str::<String>(&raw).ok().or(Some(raw)))
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        .unwrap_or_else(|| DEFAULT_PACK_HUB_URL.to_string())
}

pub fn set_hub_url(store: &LibraryStore, url: &str) -> Result<String> {
    let cleaned = url.trim().trim_end_matches('/');
    let final_url = if cleaned.is_empty() {
        String::new()
    } else if cleaned.starts_with("http://") || cleaned.starts_with("https://") {
        cleaned.to_string()
    } else {
        anyhow::bail!("Hub URL must start with https:// or http://");
    };
    store.set_setting(PACK_HUB_URL_SETTING_KEY, &serde_json::to_string(&final_url)?)?;
    Ok(final_url)
}

pub fn get_cloud_storage_settings(store: &LibraryStore) -> CloudStorageSettingsDto {
    let vercel_blob_token = get_stored_vercel_blob_token(store);
    let env_token_present = vercel_blob_env_token_present();
    let hub_url = get_hub_url(store);
    let configured = !vercel_blob_token.is_empty() || env_token_present || !hub_url.is_empty();
    CloudStorageSettingsDto {
        vercel_blob_token,
        env_token_present,
        hub_url,
        configured,
    }
}

pub fn set_cloud_storage_settings(
    store: &LibraryStore,
    vercel_blob_token: &str,
    hub_url: &str,
) -> Result<CloudStorageSettingsDto> {
    let cleaned_token = vercel_blob_token.trim().to_string();
    store.set_setting(
        VERCEL_BLOB_TOKEN_SETTING_KEY,
        &serde_json::to_string(&cleaned_token)?,
    )?;
    let _ = set_hub_url(store, hub_url)?;
    Ok(get_cloud_storage_settings(store))
}

pub(crate) fn resolve_cloud_backend(store: &LibraryStore) -> Result<CloudBackend> {
    if let Some(tok) = get_vercel_blob_token(store) {
        return Ok(CloudBackend::DirectBlob(tok));
    }
    let hub_url = get_hub_url(store);
    if !hub_url.is_empty() {
        return Ok(CloudBackend::CustomHub(hub_url));
    }
    anyhow::bail!(
        "Cloud storage is not configured. Add your own Vercel Blob Read/Write Token (BLOB_READ_WRITE_TOKEN) in Settings → Cloud Storage to publish or browse online Sample Packs & Sets."
    )
}

pub fn test_vercel_blob_connection(token_override: &str) -> CloudStorageTestResultDto {
    let token = {
        let trimmed = token_override.trim();
        if !trimmed.is_empty() {
            trimmed.to_string()
        } else {
            std::env::var("BLOB_READ_WRITE_TOKEN")
                .ok()
                .map(|s| s.trim().to_string())
                .unwrap_or_default()
        }
    };
    if token.is_empty() {
        return CloudStorageTestResultDto {
            ok: false,
            message: "Enter your Vercel Blob Read/Write Token (vercel_blob_rw_...) or set BLOB_READ_WRITE_TOKEN in your environment.".to_string(),
        };
    }
    let client = match build_http_client_for_origin(None) {
        Ok(c) => c,
        Err(e) => {
            return CloudStorageTestResultDto {
                ok: false,
                message: format!("HTTP client error: {e}"),
            };
        }
    };
    let mut url = match Url::parse(VERCEL_BLOB_API_URL) {
        Ok(u) => u,
        Err(e) => {
            return CloudStorageTestResultDto {
                ok: false,
                message: format!("Invalid Vercel Blob API URL: {e}"),
            };
        }
    };
    url.query_pairs_mut().append_pair("limit", "1");
    match client
        .get(url)
        .header("authorization", format!("Bearer {token}"))
        .header("x-api-version", VERCEL_BLOB_API_VERSION)
        .send()
    {
        Ok(res) if res.status().is_success() => CloudStorageTestResultDto {
            ok: true,
            message: "Connected to your Vercel Blob store! Ready to publish and browse Sample Packs & Sets.".to_string(),
        },
        Ok(res) => {
            let status = res.status();
            let body = res.text().unwrap_or_default();
            let detail = body.trim();
            CloudStorageTestResultDto {
                ok: false,
                message: if detail.is_empty() {
                    format!("Vercel Blob rejected the token (HTTP {status}).")
                } else {
                    format!("Vercel Blob error ({status}): {detail}")
                },
            }
        }
        Err(e) => CloudStorageTestResultDto {
            ok: false,
            message: format!("Could not reach Vercel Blob API: {e}"),
        },
    }
}

pub(crate) fn slugify(input: &str, max_len: usize) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= max_len {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "pack".to_string()
    } else {
        trimmed
    }
}

pub(crate) fn sanitize_key(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        uuid::Uuid::new_v4().simple().to_string()[..10].to_string()
    } else {
        cleaned.chars().take(48).collect()
    }
}

pub(crate) fn ext_to_mime(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "aif" | "aiff" => "audio/aiff",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "ogg" => "audio/ogg",
        "png" => "image/png",
        "webp" => "image/webp",
        "jpg" | "jpeg" => "image/jpeg",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

fn is_already_compressed_audio(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "flac" | "mp3" | "m4a" | "ogg" | "aac" | "png" | "jpg" | "jpeg" | "webp"
    )
}

/// Copy a user-selected cover image into `artwork_cache_dir` and link it to a Sample Pack.
pub fn set_sample_pack_cover_image(
    store: &LibraryStore,
    artwork_cache_dir: &Path,
    pack_id: &str,
    image_path: &str,
) -> Result<SamplePackDto> {
    let src = Path::new(image_path);
    if !src.is_file() {
        anyhow::bail!("Image file not found: {image_path}");
    }
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .filter(|e| matches!(e.as_str(), "png" | "jpg" | "jpeg" | "webp"))
        .unwrap_or_else(|| "jpg".to_string());
    let norm_ext = if ext == "jpeg" { "jpg" } else { &ext };
    std::fs::create_dir_all(artwork_cache_dir)?;
    let key = format!(
        "packcover_{}_{}.{}",
        sanitize_key(pack_id),
        &uuid::Uuid::new_v4().simple().to_string()[..6],
        norm_ext
    );
    let dest = artwork_cache_dir.join(&key);
    std::fs::copy(src, &dest)?;

    store.update_sample_pack(&crate::db::UpdateSamplePackInput {
        id: pack_id.to_string(),
        name: None,
        author: None,
        description: None,
        tags: None,
        accent_color: None,
        version: None,
        cover_artwork_key: Some(Some(key)),
        track_ids: None,
        loop_ids: None,
    })
}

struct PreparedExportAsset {
    archive_path: String,
    disk_path: PathBuf,
    ext: String,
    size_bytes: u64,
}

struct PreparedPackBundle {
    manifest: PackManifest,
    cover_asset: Option<PreparedExportAsset>,
    /// `(track_index, artwork_asset)`
    track_artworks: HashMap<usize, PreparedExportAsset>,
    /// `(track_index, stem_index_in_manifest, stem_asset)`
    stem_assets: Vec<(usize, usize, PreparedExportAsset)>,
    /// `(track_index, loop_index_in_track, clip_stem_index, clip_stem_asset)` for DAW-baked loops
    loop_clip_assets: Vec<(usize, usize, usize, PreparedExportAsset)>,
    total_bytes: u64,
    /// Temporary directories holding sparse-assembled stems for pruned tracks (auto-cleaned on drop).
    temp_dirs: Vec<PathBuf>,
}

impl Drop for PreparedPackBundle {
    fn drop(&mut self) {
        for dir in &self.temp_dirs {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

fn prepare_pack_bundle(
    store: &LibraryStore,
    artwork_cache_dir: &Path,
    pack_id: &str,
    manifest_id_override: Option<&str>,
) -> Result<PreparedPackBundle> {
    let pack = store.get_sample_pack(pack_id)?;
    if pack.tracks.is_empty() && pack.loops.is_empty() {
        anyhow::bail!("Sample pack \"{}\" has no samples or tracks to package", pack.name);
    }

    let whole_track_set: HashSet<&str> = pack.track_ids.iter().map(String::as_str).collect();
    let pack_loop_set: HashSet<&str> = pack.loop_ids.iter().map(String::as_str).collect();

    let colors = store.get_all_track_colors();
    let mut total_bytes = 0u64;

    let mut cover_filename: Option<String> = None;
    let mut cover_asset: Option<PreparedExportAsset> = None;
    if let Some(ref key) = pack.cover_artwork_key {
        let p = artwork_cache_dir.join(key);
        if p.is_file() {
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("jpg")
                .to_ascii_lowercase();
            let sz = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            let archive_path = format!("cover.{ext}");
            cover_filename = Some(archive_path.clone());
            total_bytes += sz;
            cover_asset = Some(PreparedExportAsset {
                archive_path,
                disk_path: p,
                ext,
                size_bytes: sz,
            });
        }
    }

    let mut manifest_tracks = Vec::with_capacity(pack.tracks.len());
    let mut track_artworks = HashMap::new();
    let mut stem_assets = Vec::new();
    let mut loop_clip_assets = Vec::new();
    let mut temp_dirs = Vec::new();
    let clip_cache = AudioBufferCache::default();

    for trk in &pack.tracks {
        let mut detail = store.get_track_detail(&trk.id)?;
        let is_whole_track = whole_track_set.contains(trk.id.as_str());
        if !is_whole_track {
            detail
                .loops
                .retain(|l| !l.is_hidden && pack_loop_set.contains(l.id.as_str()));
            if detail.loops.is_empty() {
                continue;
            }
        }
        let t_idx = manifest_tracks.len();

        let existing_stems_dir = detail
            .track
            .stems_dir
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| {
                p.is_dir()
                    && StemType::ALL
                        .into_iter()
                        .any(|st| resolve_stem_file(p, st).is_ok())
            });

        // For partial tracks (individual samples picked from a song), prefer sparse FLAC stems
        // assembled strictly from those samples' baked clips when available so the exported pack
        // stays compact and only carries audio for the selected samples.
        let all_loops_baked = !detail.loops.is_empty()
            && detail
                .loops
                .iter()
                .all(|l| sample_clips::has_valid_baked_clip(l.clip_dir.as_deref()));

        let prefer_sparse = !is_whole_track && all_loops_baked;

        let resolved_stems_dir = if !prefer_sparse {
            if let Some(dir) = existing_stems_dir {
                dir
            } else {
                let tmp_dir = std::env::temp_dir().join(format!(
                    "mashedup_pack_sparse_{}_{}",
                    sanitize_key(&detail.track.id),
                    &uuid::Uuid::new_v4().simple().to_string()[..8]
                ));
                let assembled = sample_clips::assemble_sparse_track_stems_from_clips(
                    &detail,
                    &clip_cache,
                    &tmp_dir,
                )?;
                if assembled == 0 {
                    let _ = std::fs::remove_dir_all(&tmp_dir);
                    anyhow::bail!(
                        "Track \"{}\" has no analyzed stems or baked sample clips on disk",
                        detail.track.title
                    );
                }
                temp_dirs.push(tmp_dir.clone());
                tmp_dir
            }
        } else {
            let tmp_dir = std::env::temp_dir().join(format!(
                "mashedup_pack_sparse_{}_{}",
                sanitize_key(&detail.track.id),
                &uuid::Uuid::new_v4().simple().to_string()[..8]
            ));
            let assembled = sample_clips::assemble_sparse_track_stems_from_clips(
                &detail,
                &clip_cache,
                &tmp_dir,
            )?;
            if assembled > 0 {
                temp_dirs.push(tmp_dir.clone());
                tmp_dir
            } else {
                let _ = std::fs::remove_dir_all(&tmp_dir);
                existing_stems_dir.ok_or_else(|| {
                    anyhow!(
                        "Track \"{}\" has no analyzed stems or baked sample clips on disk",
                        detail.track.title
                    )
                })?
            }
        };

        let track_key = format!("{:02}_{}", t_idx + 1, slugify(&detail.track.title, 28));
        let mut stems = Vec::new();
        for st in StemType::ALL {
            if let Ok(stem_path) = resolve_stem_file(&resolved_stems_dir, st) {
                let ext = stem_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("flac")
                    .to_ascii_lowercase();
                let sz = std::fs::metadata(&stem_path).map(|m| m.len()).unwrap_or(0);
                let filename = format!("tracks/{track_key}/stems/{}.{ext}", st.as_str());
                let stem_idx = stems.len();
                stems.push(PackStemAsset {
                    stem_type: st.as_str().to_string(),
                    filename: filename.clone(),
                    ext: ext.clone(),
                    size_bytes: sz,
                    url: None,
                });
                stem_assets.push((
                    t_idx,
                    stem_idx,
                    PreparedExportAsset {
                        archive_path: filename,
                        disk_path: stem_path,
                        ext,
                        size_bytes: sz,
                    },
                ));
                total_bytes += sz;
            }
        }

        if stems.is_empty() {
            anyhow::bail!(
                "Track \"{}\" has no stem audio files on disk",
                detail.track.title
            );
        }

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
                let archive_path = format!("tracks/{track_key}/artwork.{ext}");
                artwork_filename = Some(archive_path.clone());
                total_bytes += sz;
                track_artworks.insert(
                    t_idx,
                    PreparedExportAsset {
                        archive_path,
                        disk_path: art_path,
                        ext,
                        size_bytes: sz,
                    },
                );
            }
        }

        let mut loops: Vec<PackLoopEntry> = Vec::with_capacity(detail.loops.len());
        for (l_idx, l) in detail.loops.into_iter().enumerate() {
            let mut clip_stems: Vec<PackStemAsset> = Vec::new();
            let mut clip_offset_sec = 0.0;
            // For Mini DAW baked arrangements, bundle the loop's own baked clip stems so
            // importing the pack restores both `arrangement_json` and its exact DAW audio.
            if l.arrangement_json.is_some()
                && sample_clips::has_valid_baked_clip(l.clip_dir.as_deref())
            {
                if let Some(ref clip_dir_str) = l.clip_dir {
                    let clip_dir = Path::new(clip_dir_str);
                    let loop_key = format!("l{:02}_{}", l_idx + 1, slugify(&l.label, 20));
                    for st in StemType::ALL {
                        if let Ok(stem_path) = resolve_stem_file(clip_dir, st) {
                            let ext = stem_path
                                .extension()
                                .and_then(|e| e.to_str())
                                .unwrap_or("flac")
                                .to_ascii_lowercase();
                            let sz = std::fs::metadata(&stem_path).map(|m| m.len()).unwrap_or(0);
                            let filename = format!(
                                "tracks/{track_key}/clips/{loop_key}/{}.{ext}",
                                st.as_str()
                            );
                            let cs_idx = clip_stems.len();
                            clip_stems.push(PackStemAsset {
                                stem_type: st.as_str().to_string(),
                                filename: filename.clone(),
                                ext: ext.clone(),
                                size_bytes: sz,
                                url: None,
                            });
                            loop_clip_assets.push((
                                t_idx,
                                l_idx,
                                cs_idx,
                                PreparedExportAsset {
                                    archive_path: filename,
                                    disk_path: stem_path,
                                    ext,
                                    size_bytes: sz,
                                },
                            ));
                            total_bytes += sz;
                        }
                    }
                    if !clip_stems.is_empty() {
                        clip_offset_sec = l.clip_offset_sec.max(0.0);
                    }
                }
            }

            loops.push(PackLoopEntry {
                id: l.id,
                stem_type: l.stem_type,
                active_stems: l.active_stems,
                available_stems: l.available_stems,
                slot_order: l.slot_order,
                label: l.label,
                lyrics_text: l.lyrics_text,
                start_beat: l.start_beat,
                end_beat: l.end_beat,
                bar_count: l.bar_count,
                pickup_ms: l.pickup_ms,
                intro_beats: l.intro_beats,
                outro_beats: l.outro_beats,
                energy_score: l.energy_score,
                seam_score: l.seam_score,
                warp_mode: l.warp_mode,
                is_pinned: l.is_pinned,
                is_hidden: l.is_hidden,
                section_index: l.section_index,
                bpm_override: l.bpm_override,
                camelot_override: l.camelot_override,
                key_sync: l.key_sync,
                play_mode: l.play_mode,
                quantize_oneshot: l.quantize_oneshot,
                warp_enabled: l.warp_enabled,
                start_sec: l.start_sec,
                end_sec: l.end_sec,
                color: l.color,
                prep_slot: l.prep_slot,
                stop_fx: l.stop_fx,
                stop_fx_beats: l.stop_fx_beats,
                stop_fx_decay: l.stop_fx_decay,
                arrangement_json: l.arrangement_json,
                clip_offset_sec,
                clip_stems,
            });
        }

        manifest_tracks.push(PackTrackManifest {
            track_key,
            title: detail.track.title,
            artist: detail.track.artist,
            duration_sec: detail.track.duration_sec,
            avg_bpm: detail.track.avg_bpm,
            musical_key: detail.track.musical_key,
            camelot_key: detail.track.camelot_key,
            is_variable_bpm: detail.track.is_variable_bpm,
            color: colors.get(&detail.track.file_path).cloned(),
            artwork_filename,
            artwork_url: None,
            beat_times: detail.beat_times,
            downbeat_indices: detail.downbeat_indices,
            sections: detail.sections,
            loops,
            stems,
        });
    }

    let manifest = PackManifest {
        format_version: PACK_FORMAT_VERSION,
        id: manifest_id_override
            .map(str::to_string)
            .unwrap_or_else(|| pack.id.clone()),
        name: pack.name,
        author: pack.author,
        description: pack.description,
        tags: pack.tags,
        version: pack.version,
        accent_color: pack.accent_color,
        cover_filename,
        cover_url: None,
        created_at: pack.created_at,
        updated_at: Utc::now().to_rfc3339(),
        tracks: manifest_tracks,
    };

    Ok(PreparedPackBundle {
        manifest,
        cover_asset,
        track_artworks,
        stem_assets,
        loop_clip_assets,
        total_bytes,
        temp_dirs,
    })
}

// ============================================================================
// Portable `.mupack` File Export, Inspection & Installation
// ============================================================================

pub fn export_sample_pack_to_file(
    store: &LibraryStore,
    artwork_cache_dir: &Path,
    pack_id: &str,
    dest_path: &Path,
    app: Option<&AppHandle>,
) -> Result<String> {
    let bundle = prepare_pack_bundle(store, artwork_cache_dir, pack_id, None)?;
    if let Some(parent) = dest_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let file = File::create(dest_path)
        .with_context(|| format!("Failed to create sample pack archive {:?}", dest_path))?;
    let mut zip = ZipWriter::new(file);

    let mut bytes_done = 0u64;
    let total_bytes = bundle.total_bytes.max(1);
    let pack_name = bundle.manifest.name.clone();

    emit_progress(
        app,
        PackProgressEvent {
            operation: "export".into(),
            pack_name: pack_name.clone(),
            stage: "Writing manifest...".into(),
            progress: 0.02,
            bytes_done: 0,
            bytes_total: total_bytes,
        },
    );

    let manifest_json = serde_json::to_vec_pretty(&bundle.manifest)?;
    zip.start_file(
        "manifest.json",
        SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
    )?;
    zip.write_all(&manifest_json)?;

    let mut write_asset = |asset: &PreparedExportAsset, stage: String| -> Result<()> {
        let method = if is_already_compressed_audio(&asset.ext) {
            CompressionMethod::Stored
        } else {
            CompressionMethod::Deflated
        };
        zip.start_file(
            &asset.archive_path,
            SimpleFileOptions::default().compression_method(method),
        )?;
        let mut f = File::open(&asset.disk_path)?;
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            zip.write_all(&buf[..n])?;
            bytes_done = bytes_done.saturating_add(n as u64);
        }
        emit_progress(
            app,
            PackProgressEvent {
                operation: "export".into(),
                pack_name: pack_name.clone(),
                stage,
                progress: (bytes_done as f32 / total_bytes as f32).clamp(0.02, 0.99),
                bytes_done,
                bytes_total: total_bytes,
            },
        );
        Ok(())
    };

    if let Some(ref cover) = bundle.cover_asset {
        write_asset(cover, "Packaging pack cover artwork...".into())?;
    }

    for (t_idx, art) in &bundle.track_artworks {
        let title = &bundle.manifest.tracks[*t_idx].title;
        write_asset(art, format!("Packaging artwork for {title}..."))?;
    }

    for (t_idx, s_idx, asset) in &bundle.stem_assets {
        let track = &bundle.manifest.tracks[*t_idx];
        let stem = &track.stems[*s_idx];
        write_asset(
            asset,
            format!("Packaging {} ({})...", track.title, stem.stem_type),
        )?;
    }

    for (t_idx, l_idx, cs_idx, asset) in &bundle.loop_clip_assets {
        let track = &bundle.manifest.tracks[*t_idx];
        let lp = &track.loops[*l_idx];
        let stem = &lp.clip_stems[*cs_idx];
        write_asset(
            asset,
            format!("Packaging {} clip ({})...", lp.label, stem.stem_type),
        )?;
    }

    zip.finish()?;
    emit_progress(
        app,
        PackProgressEvent {
            operation: "export".into(),
            pack_name,
            stage: "Export complete".into(),
            progress: 1.0,
            bytes_done: total_bytes,
            bytes_total: total_bytes,
        },
    );

    Ok(dest_path.to_string_lossy().to_string())
}

pub fn inspect_sample_pack_file(file_path: &Path) -> Result<PackManifest> {
    let file = File::open(file_path)
        .with_context(|| format!("Failed to open sample pack file {:?}", file_path))?;
    let mut archive = ZipArchive::new(file)
        .with_context(|| format!("Invalid .mupack archive {:?}", file_path))?;
    let mut manifest_file = archive
        .by_name("manifest.json")
        .context("Sample pack archive is missing manifest.json")?;
    let mut raw = String::new();
    manifest_file.read_to_string(&mut raw)?;
    let manifest: PackManifest =
        serde_json::from_str(&raw).context("Invalid manifest.json inside sample pack")?;
    Ok(manifest)
}

pub fn install_sample_pack_from_file(
    store: &LibraryStore,
    stems_cache_dir: &Path,
    artwork_cache_dir: &Path,
    file_path: &Path,
    app: Option<&AppHandle>,
) -> Result<SamplePackDto> {
    let manifest = inspect_sample_pack_file(file_path)?;
    if manifest.tracks.is_empty() {
        anyhow::bail!("Sample pack \"{}\" contains no tracks", manifest.name);
    }

    let file = File::open(file_path)?;
    let mut archive = ZipArchive::new(file)?;

    std::fs::create_dir_all(stems_cache_dir)?;
    std::fs::create_dir_all(artwork_cache_dir)?;

    let local_pack_id = normalize_installed_pack_id(&manifest.id);
    if let Ok(existing) = store.get_sample_pack(&local_pack_id) {
        if existing.source_kind == "local" {
            anyhow::bail!(
                "This Sample Pack is already your local pack (\"{}\") — edit or publish updates from My Packs instead of re-importing.",
                existing.name
            );
        }
    }

    let total_bytes: u64 = manifest
        .tracks
        .iter()
        .flat_map(|t| {
            t.stems
                .iter()
                .map(|s| s.size_bytes)
                .chain(
                    t.loops
                        .iter()
                        .flat_map(|l| l.clip_stems.iter().map(|cs| cs.size_bytes)),
                )
        })
        .sum::<u64>()
        .max(1);
    let mut bytes_done = 0u64;

    let mut cover_artwork_key: Option<String> = None;
    if let Some(ref cover_entry) = manifest.cover_filename {
        if let Ok(mut entry) = archive.by_name(cover_entry) {
            let ext = sanitize_artwork_ext(cover_entry);
            let key = format!("packcover_{}.{}", sanitize_key(&local_pack_id), ext);
            let out_path = artwork_cache_dir.join(&key);
            let mut out = File::create(&out_path)?;
            std::io::copy(&mut entry, &mut out)?;
            cover_artwork_key = Some(key);
        }
    }

    let mut installed_track_ids = Vec::with_capacity(manifest.tracks.len());
    let mut cached_metas = Vec::new();

    for (t_idx, trk) in manifest.tracks.iter().enumerate() {
        let local_track_id = make_installed_track_id(&local_pack_id, &trk.track_key, t_idx);
        let track_stems_dir = stems_cache_dir.join(&local_track_id);
        std::fs::create_dir_all(&track_stems_dir)?;
        clear_stale_stem_files(&track_stems_dir);

        let mut primary_file_path: Option<PathBuf> = None;
        let (stem_dests, legacy_inst_paths) = plan_stem_install_dests(&trk.stems, &track_stems_dir);

        for (stem, dest_opt) in trk.stems.iter().zip(stem_dests.into_iter()) {
            let Some(dest) = dest_opt else {
                continue;
            };
            let mut entry = archive.by_name(&stem.filename).with_context(|| {
                format!(
                    "Missing stem file {} in sample pack for {}",
                    stem.filename, trk.title
                )
            })?;
            let stem_type = StemType::from_str_name(&stem.stem_type).unwrap_or(StemType::Drums);
            let mut out = File::create(&dest)?;
            let mut buf = vec![0u8; 256 * 1024];
            loop {
                let n = entry.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n])?;
                bytes_done = bytes_done.saturating_add(n as u64);
            }
            if !legacy_inst_paths.contains(&dest)
                && (primary_file_path.is_none() || stem_type == StemType::Drums)
            {
                primary_file_path = Some(dest);
            }

            emit_progress(
                app,
                PackProgressEvent {
                    operation: "install_file".into(),
                    pack_name: manifest.name.clone(),
                    stage: format!("Installing {} ({})...", trk.title, stem.stem_type),
                    progress: (bytes_done as f32 / total_bytes as f32).clamp(0.05, 0.96),
                    bytes_done,
                    bytes_total: total_bytes,
                },
            );
        }

        if !legacy_inst_paths.is_empty() {
            let merged_inst =
                merge_legacy_instrumental_stems(&track_stems_dir, &legacy_inst_paths)?;
            if primary_file_path.is_none() {
                primary_file_path = Some(merged_inst);
            }
        }

        // Extract any DAW-baked per-loop clip stems bundled with this track
        let mut loop_clip_dirs: HashMap<usize, PathBuf> = HashMap::new();
        for (li, lp) in trk.loops.iter().enumerate() {
            if lp.clip_stems.is_empty() {
                continue;
            }
            let local_loop_id =
                make_installed_pack_loop_id(&local_track_id, &lp.stem_type, lp.slot_order, li);
            let clip_dir = track_stems_dir.join("clips").join(&local_loop_id);
            std::fs::create_dir_all(&clip_dir)?;
            clear_stale_stem_files(&clip_dir);
            let mut extracted_any = false;
            for cstem in &lp.clip_stems {
                let Ok(mut entry) = archive.by_name(&cstem.filename) else {
                    continue;
                };
                let stem_type = StemType::from_str_name(&cstem.stem_type).unwrap_or(StemType::Drums);
                let ext = sanitize_ext(&cstem.ext);
                let dest = clip_dir.join(format!("{}.{}", stem_type.as_str(), ext));
                let mut out = File::create(&dest)?;
                let mut buf = vec![0u8; 256 * 1024];
                loop {
                    let n = entry.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    out.write_all(&buf[..n])?;
                    bytes_done = bytes_done.saturating_add(n as u64);
                }
                extracted_any = true;
            }
            if extracted_any {
                loop_clip_dirs.insert(li, clip_dir);
            }
        }

        let mut track_art_key: Option<String> = None;
        if let Some(ref art_entry) = trk.artwork_filename {
            if let Ok(mut entry) = archive.by_name(art_entry) {
                let ext = sanitize_artwork_ext(art_entry);
                let key = format!("packart_{}.{}", sanitize_key(&local_track_id), ext);
                let out_path = artwork_cache_dir.join(&key);
                let mut out = File::create(&out_path)?;
                std::io::copy(&mut entry, &mut out)?;
                track_art_key = Some(key);
            }
        }

        let primary_path = primary_file_path
            .ok_or_else(|| anyhow!("Track \"{}\" had no extractable stems", trk.title))?;
        persist_installed_track(
            store,
            &local_track_id,
            &primary_path,
            &track_stems_dir,
            trk,
            &loop_clip_dirs,
            track_art_key.or_else(|| cover_artwork_key.clone()),
            &mut cached_metas,
        )?;
        installed_track_ids.push(local_track_id);
    }

    let _ = store.put_cached_file_metas_batch(&cached_metas);

    let pack_dto = store.upsert_installed_sample_pack(
        &local_pack_id,
        &manifest.name,
        &manifest.author,
        &manifest.description,
        &manifest.tags,
        cover_artwork_key.as_deref(),
        manifest.accent_color.as_deref(),
        &manifest.version,
        "installed_file",
        Some(&file_path.to_string_lossy()),
        None,
        None,
        &installed_track_ids,
    )?;

    emit_progress(
        app,
        PackProgressEvent {
            operation: "install_file".into(),
            pack_name: manifest.name,
            stage: "Installed!".into(),
            progress: 1.0,
            bytes_done: total_bytes,
            bytes_total: total_bytes,
        },
    );

    Ok(pack_dto)
}

// ============================================================================
// Online Hub (Vercel + Vercel Blob) Publish, Browse, Fetch & Install
// ============================================================================

#[derive(Debug, Deserialize)]
struct UploadTokenResponse {
    client_token: String,
    pathname: String,
    api_version: String,
    blob_api_url: String,
}

#[derive(Debug, Deserialize)]
struct BlobPutResponse {
    url: String,
}

#[derive(Debug, Deserialize)]
struct MpuCreateResponse {
    #[serde(rename = "uploadId")]
    upload_id: String,
    key: String,
}

#[derive(Debug, Deserialize)]
struct MpuUploadPartResponse {
    etag: String,
}

#[derive(Debug, Serialize)]
struct MpuCompletedPart {
    #[serde(rename = "partNumber")]
    part_number: usize,
    etag: String,
}

#[derive(Debug, Deserialize)]
struct PublishApiResponse {
    id: String,
    share_url: String,
    delete_token: String,
}

#[derive(Debug, Deserialize)]
struct ListHubPacksResponse {
    packs: Vec<HubPackSummary>,
}

#[derive(Debug, Deserialize)]
struct GetHubPackResponse {
    manifest: PackManifest,
    summary: Option<HubPackSummary>,
}

fn is_forbidden_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || a == 0
        || (a == 100 && (b & 0b1100_0000) == 64) // CGNAT 100.64.0.0/10
}

fn is_forbidden_ipv6(ip: std::net::Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_forbidden_ipv4(v4);
    }
    let s0 = ip.segments()[0];
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (s0 & 0xfe00) == 0xfc00 // Unique Local fc00::/7
        || (s0 & 0xffc0) == 0xfe80 // Link-Local fe80::/10
}

fn is_loopback_host(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Domain(d) => d.eq_ignore_ascii_case("localhost"),
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
    }
}

/// Validate a remote download or Hub API URL against SSRF and insecure schemes:
/// - Always allows `https://` to public hosts.
/// - Rejects private, link-local, metadata, CGNAT, and loopback hosts/IPs, EXCEPT when
///   the host is explicitly loopback (`localhost` / `127.0.0.1` / `[::1]`) AND its exact
///   `scheme://host[:port]` origin matches `allowed_local_origin` (local dev Hub).
/// - Rejects `http://` unless it matches that loopback `allowed_local_origin`.
pub(crate) fn validate_download_url(
    raw_url: &str,
    allowed_local_origin: Option<&str>,
) -> Result<Url> {
    let parsed = Url::parse(raw_url).with_context(|| format!("Invalid URL: {raw_url}"))?;
    let scheme = parsed.scheme();
    if scheme != "https" && scheme != "http" {
        anyhow::bail!("Disallowed URL scheme \"{scheme}\" for {raw_url}");
    }
    let host = parsed
        .host()
        .ok_or_else(|| anyhow!("URL is missing host: {raw_url}"))?;

    let matches_local_dev_hub = if let Some(allowed) = allowed_local_origin
        .map(|s| s.trim().trim_end_matches('/'))
        .filter(|s| !s.is_empty())
    {
        if is_loopback_host(&host) {
            extract_origin(raw_url)
                .map(|orig| orig.eq_ignore_ascii_case(allowed))
                .unwrap_or(false)
        } else {
            false
        }
    } else {
        false
    };

    if scheme == "http" {
        if matches_local_dev_hub {
            return Ok(parsed);
        }
        anyhow::bail!("Insecure http:// URL rejected (must use https://): {raw_url}");
    }

    // scheme == "https"
    if matches_local_dev_hub {
        return Ok(parsed);
    }
    match host {
        url::Host::Ipv4(ip) => {
            if is_forbidden_ipv4(ip) {
                anyhow::bail!("Disallowed private/local IP address in URL: {raw_url}");
            }
        }
        url::Host::Ipv6(ip) => {
            if is_forbidden_ipv6(ip) {
                anyhow::bail!("Disallowed private/local IPv6 address in URL: {raw_url}");
            }
        }
        url::Host::Domain(d) => {
            let lower = d.trim_end_matches('.').to_ascii_lowercase();
            if lower == "localhost"
                || lower.ends_with(".localhost")
                || lower.ends_with(".local")
                || lower == "metadata.google.internal"
                || lower == "metadata.goog"
            {
                anyhow::bail!("Disallowed local/metadata hostname in URL: {raw_url}");
            }
        }
    }

    Ok(parsed)
}

pub(crate) fn build_http_client_for_origin(
    allowed_local_origin: Option<String>,
) -> Result<reqwest::blocking::Client> {
    let allowed_owned = allowed_local_origin
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty());
    let redirect_policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= 10 {
            return attempt.error("Too many HTTP redirects");
        }
        match validate_download_url(attempt.url().as_str(), allowed_owned.as_deref()) {
            Ok(_) => attempt.follow(),
            Err(e) => attempt.error(e.to_string()),
        }
    });
    reqwest::blocking::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(20))
        .timeout(std::time::Duration::from_secs(600))
        .redirect(redirect_policy)
        .user_agent("MashedUp-Studio/0.1")
        .build()
        .context("Failed to create HTTP client")
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct VercelBlobItem {
    pub url: String,
    pub pathname: String,
    #[serde(default, rename = "uploadedAt")]
    pub uploaded_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct VercelBlobListResponse {
    #[serde(default)]
    blobs: Vec<VercelBlobItem>,
    #[serde(default, rename = "hasMore")]
    has_more: bool,
    #[serde(default)]
    cursor: Option<String>,
}

/// Low-level upload of a local file to Vercel Blob using an explicit bearer token
/// (either a scoped client token from a custom hub OR a user's own `BLOB_READ_WRITE_TOKEN`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn upload_blob_raw(
    client: &reqwest::blocking::Client,
    blob_api_url: &str,
    api_version: &str,
    bearer_token: &str,
    pathname: &str,
    disk_path: &Path,
    content_type: &str,
    size_bytes: u64,
    add_random_suffix: bool,
    allow_overwrite: bool,
    on_bytes: &mut impl FnMut(u64),
) -> Result<String> {
    let mut blob_url = Url::parse(blob_api_url)
        .unwrap_or_else(|_| Url::parse(VERCEL_BLOB_API_URL).unwrap());
    let suffix_header = if add_random_suffix { "1" } else { "0" };
    let overwrite_header = if allow_overwrite { "1" } else { "0" };

    if size_bytes <= BLOB_MULTIPART_THRESHOLD_BYTES {
        let bytes = std::fs::read(disk_path)?;
        let len = bytes.len() as u64;
        let mut put_url = blob_url;
        put_url.set_path(&format!(
            "{}/",
            put_url.path().trim_end_matches('/')
        ));
        put_url
            .query_pairs_mut()
            .append_pair("pathname", pathname);

        let res = client
            .put(put_url)
            .header("authorization", format!("Bearer {bearer_token}"))
            .header("x-api-version", api_version)
            .header("x-content-type", content_type)
            .header("x-add-random-suffix", suffix_header)
            .header("x-allow-overwrite", overwrite_header)
            .body(bytes)
            .send()
            .context("Failed to upload asset to Vercel Blob")?;
        if !res.status().is_success() {
            let status = res.status();
            let body = res.text().unwrap_or_default();
            anyhow::bail!("Blob upload failed ({status}): {body}");
        }
        let parsed: BlobPutResponse = res.json()?;
        on_bytes(len);
        return Ok(parsed.url);
    }

    // Large file (> 4.5 MB): Vercel Blob Multipart Upload in 8 MiB parts
    let base_path = blob_url.path().trim_end_matches('/').to_string();
    blob_url.set_path(&format!("{base_path}/mpu"));
    blob_url
        .query_pairs_mut()
        .append_pair("pathname", pathname);

    let create_res = client
        .post(blob_url.clone())
        .header("authorization", format!("Bearer {bearer_token}"))
        .header("x-api-version", api_version)
        .header("x-content-type", content_type)
        .header("x-add-random-suffix", suffix_header)
        .header("x-allow-overwrite", overwrite_header)
        .header("x-mpu-action", "create")
        .send()
        .context("Failed to start multipart blob upload")?;
    if !create_res.status().is_success() {
        let status = create_res.status();
        let body = create_res.text().unwrap_or_default();
        anyhow::bail!("Multipart create failed ({status}): {body}");
    }
    let mpu: MpuCreateResponse = create_res.json()?;
    let encoded_key: String =
        url::form_urlencoded::byte_serialize(mpu.key.as_bytes()).collect();

    let mut file = File::open(disk_path)?;
    let mut completed_parts = Vec::new();
    let mut part_number = 1usize;

    loop {
        let mut chunk = vec![0u8; BLOB_PART_SIZE_BYTES];
        let mut filled = 0usize;
        while filled < BLOB_PART_SIZE_BYTES {
            let n = file.read(&mut chunk[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        if filled == 0 {
            break;
        }
        chunk.truncate(filled);

        let part_res = client
            .post(blob_url.clone())
            .header("authorization", format!("Bearer {bearer_token}"))
            .header("x-api-version", api_version)
            .header("x-content-type", content_type)
            .header("x-mpu-action", "upload")
            .header("x-mpu-upload-id", &mpu.upload_id)
            .header("x-mpu-key", &encoded_key)
            .header("x-mpu-part-number", part_number.to_string())
            .body(chunk)
            .send()
            .with_context(|| format!("Failed uploading multipart part #{part_number}"))?;
        if !part_res.status().is_success() {
            let status = part_res.status();
            let body = part_res.text().unwrap_or_default();
            anyhow::bail!("Multipart part #{part_number} failed ({status}): {body}");
        }
        let part_resp: MpuUploadPartResponse = part_res.json()?;
        completed_parts.push(MpuCompletedPart {
            part_number,
            etag: part_resp.etag,
        });
        on_bytes(filled as u64);
        part_number += 1;
    }

    let complete_res = client
        .post(blob_url)
        .header("authorization", format!("Bearer {bearer_token}"))
        .header("x-api-version", api_version)
        .header("x-content-type", content_type)
        .header("x-add-random-suffix", suffix_header)
        .header("x-allow-overwrite", overwrite_header)
        .header("x-mpu-action", "complete")
        .header("x-mpu-upload-id", &mpu.upload_id)
        .header("x-mpu-key", &encoded_key)
        .json(&completed_parts)
        .send()
        .context("Failed to finalize multipart blob upload")?;
    if !complete_res.status().is_success() {
        let status = complete_res.status();
        let body = complete_res.text().unwrap_or_default();
        anyhow::bail!("Multipart complete failed ({status}): {body}");
    }
    let final_blob: BlobPutResponse = complete_res.json()?;
    Ok(final_blob.url)
}

/// Upload a local asset directly to the user's own Vercel Blob store using `BLOB_READ_WRITE_TOKEN`.
pub(crate) fn upload_blob_direct(
    client: &reqwest::blocking::Client,
    blob_token: &str,
    pathname: &str,
    disk_path: &Path,
    ext: &str,
    size_bytes: u64,
    on_bytes: &mut impl FnMut(u64),
) -> Result<String> {
    let content_type = ext_to_mime(ext);
    upload_blob_raw(
        client,
        VERCEL_BLOB_API_URL,
        VERCEL_BLOB_API_VERSION,
        blob_token,
        pathname,
        disk_path,
        content_type,
        size_bytes,
        true,
        false,
        on_bytes,
    )
}

/// Write a JSON document directly to the user's own Vercel Blob store at an exact pathname.
pub(crate) fn put_json_blob_direct(
    client: &reqwest::blocking::Client,
    blob_token: &str,
    pathname: &str,
    json_bytes: Vec<u8>,
) -> Result<String> {
    let mut put_url = Url::parse(VERCEL_BLOB_API_URL)?;
    put_url.set_path(&format!("{}/", put_url.path().trim_end_matches('/')));
    put_url.query_pairs_mut().append_pair("pathname", pathname);
    let res = client
        .put(put_url)
        .header("authorization", format!("Bearer {blob_token}"))
        .header("x-api-version", VERCEL_BLOB_API_VERSION)
        .header("x-content-type", "application/json")
        .header("x-add-random-suffix", "0")
        .header("x-allow-overwrite", "1")
        .header("x-cache-control-max-age", "60")
        .body(json_bytes)
        .send()
        .with_context(|| format!("Failed writing {pathname} to Vercel Blob"))?;
    if !res.status().is_success() {
        let status = res.status();
        let body = res.text().unwrap_or_default();
        anyhow::bail!("Vercel Blob write failed ({status}) for {pathname}: {body}");
    }
    let parsed: BlobPutResponse = res.json()?;
    Ok(parsed.url)
}

/// List all blobs matching `prefix` from the user's own Vercel Blob store.
pub(crate) fn list_blobs_direct(
    client: &reqwest::blocking::Client,
    blob_token: &str,
    prefix: &str,
) -> Result<Vec<VercelBlobItem>> {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut url = Url::parse(VERCEL_BLOB_API_URL)?;
        {
            let mut qp = url.query_pairs_mut();
            qp.append_pair("prefix", prefix);
            qp.append_pair("limit", "200");
            if let Some(ref c) = cursor {
                qp.append_pair("cursor", c);
            }
        }
        let res = client
            .get(url)
            .header("authorization", format!("Bearer {blob_token}"))
            .header("x-api-version", VERCEL_BLOB_API_VERSION)
            .send()
            .context("Failed to list Vercel Blob store")?;
        if !res.status().is_success() {
            let status = res.status();
            let body = res.text().unwrap_or_default();
            anyhow::bail!("Vercel Blob list failed ({status}): {body}");
        }
        let page: VercelBlobListResponse = res.json()?;
        out.extend(page.blobs);
        if page.has_more {
            if let Some(next_cursor) = page.cursor.filter(|c| !c.is_empty()) {
                cursor = Some(next_cursor);
                continue;
            }
        }
        break;
    }
    Ok(out)
}

pub(crate) fn find_exact_blob_direct(
    client: &reqwest::blocking::Client,
    blob_token: &str,
    pathname: &str,
) -> Result<Option<VercelBlobItem>> {
    let mut url = Url::parse(VERCEL_BLOB_API_URL)?;
    url.query_pairs_mut()
        .append_pair("prefix", pathname)
        .append_pair("limit", "10");
    let res = client
        .get(url)
        .header("authorization", format!("Bearer {blob_token}"))
        .header("x-api-version", VERCEL_BLOB_API_VERSION)
        .send()
        .with_context(|| format!("Failed to query Vercel Blob for {pathname}"))?;
    if !res.status().is_success() {
        let status = res.status();
        let body = res.text().unwrap_or_default();
        anyhow::bail!("Vercel Blob query failed ({status}): {body}");
    }
    let page: VercelBlobListResponse = res.json()?;
    Ok(page.blobs.into_iter().find(|b| b.pathname == pathname))
}

pub(crate) fn delete_blobs_direct(
    client: &reqwest::blocking::Client,
    blob_token: &str,
    urls: &[String],
) -> Result<()> {
    if urls.is_empty() {
        return Ok(());
    }
    let del_url = format!("{VERCEL_BLOB_API_URL}/delete");
    for chunk in urls.chunks(100) {
        let res = client
            .post(&del_url)
            .header("authorization", format!("Bearer {blob_token}"))
            .header("x-api-version", VERCEL_BLOB_API_VERSION)
            .json(&serde_json::json!({ "urls": chunk }))
            .send()
            .context("Failed to delete blobs from Vercel Blob")?;
        if !res.status().is_success() {
            let status = res.status();
            let body = res.text().unwrap_or_default();
            anyhow::bail!("Vercel Blob delete failed ({status}): {body}");
        }
    }
    Ok(())
}

pub(crate) fn cache_bust_blob_url(url: &str, uploaded_at: Option<&str>) -> String {
    let sep = if url.contains('?') { '&' } else { '?' };
    let v = uploaded_at.unwrap_or("0");
    let now_ms = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("{url}{sep}v={v}&_t={now_ms}")
}

/// If `id_or_url` (or a `mashedup://` deep link wrapping a `url=` param) points directly to
/// a JSON manifest URL (e.g. `https://<store>.public.blob.vercel-storage.com/packs/<id>/manifest.json`),
/// return that URL so it can be fetched directly without a Hub server or Blob key.
pub(crate) fn extract_direct_manifest_url(id_or_url: &str) -> Option<String> {
    let trimmed = id_or_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() >= 11 && trimmed[..11].eq_ignore_ascii_case("mashedup://") {
        if let Ok(parsed) = Url::parse(trimmed) {
            for (k, v) in parsed.query_pairs() {
                if (k == "url" || k == "pack" || k == "set" || k == "id") && !v.trim().is_empty() {
                    return extract_direct_manifest_url(&v);
                }
            }
        }
        return None;
    }
    let candidate = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        prepend_scheme_if_schemeless_url(trimmed)?
    };
    let parsed = Url::parse(&candidate).ok()?;
    let path_lower = parsed.path().to_ascii_lowercase();
    if path_lower.ends_with(".json") {
        Some(candidate)
    } else {
        None
    }
}

/// Build a public `HubPackSummary` catalog entry from a `PackManifest` (matching `packs-hub` schema).
pub(crate) fn build_pack_catalog_summary(
    manifest: &PackManifest,
    manifest_url: Option<String>,
) -> HubPackSummary {
    let mut bpms = Vec::new();
    let mut keys_set = std::collections::BTreeSet::new();
    let mut total_loops = 0usize;
    let mut total_size_bytes = 0u64;

    let tracks_preview: Vec<HubPackTrackPreview> = manifest
        .tracks
        .iter()
        .map(|t| {
            if let Some(b) = t.avg_bpm {
                if b.is_finite() && b > 0.0 {
                    bpms.push(b);
                }
            }
            if let Some(ref k) = t.camelot_key {
                let up = k.trim().to_ascii_uppercase();
                if !up.is_empty() {
                    keys_set.insert(up);
                }
            }
            let visible_loops = t.loops.iter().filter(|l| !l.is_hidden).count();
            total_loops += visible_loops;
            for s in &t.stems {
                total_size_bytes = total_size_bytes.saturating_add(s.size_bytes);
            }
            for lp in &t.loops {
                for cs in &lp.clip_stems {
                    total_size_bytes = total_size_bytes.saturating_add(cs.size_bytes);
                }
            }
            HubPackTrackPreview {
                track_key: t.track_key.clone(),
                title: t.title.clone(),
                artist: t.artist.clone(),
                avg_bpm: t.avg_bpm,
                camelot_key: t.camelot_key.clone(),
                duration_sec: t.duration_sec,
                loop_count: visible_loops,
                artwork_url: t.artwork_url.clone(),
            }
        })
        .collect();

    let bpm_min = bpms.iter().copied().reduce(f64::min);
    let bpm_max = bpms.iter().copied().reduce(f64::max);

    HubPackSummary {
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
        track_count: manifest.tracks.len(),
        loop_count: total_loops,
        bpm_min,
        bpm_max,
        camelot_keys: keys_set.into_iter().collect(),
        total_size_bytes,
        installs: 0,
        created_at: manifest.created_at.clone(),
        updated_at: manifest.updated_at.clone(),
        tracks_preview,
        manifest_url,
    }
}

/// Upload a local file to Vercel Blob by requesting a scoped client token from `token_endpoint`
/// (e.g. `{hub_url}/api/packs/upload-token` or `{hub_url}/api/sets/upload-token`) and uploading
/// via direct PUT (<= 4.5 MB) or S3-compatible Multipart Upload (> 4.5 MB).
pub(crate) fn upload_blob_with_token_endpoint(
    client: &reqwest::blocking::Client,
    token_endpoint: &str,
    token_body: &serde_json::Value,
    owner_token: Option<&str>,
    disk_path: &Path,
    ext: &str,
    size_bytes: u64,
    on_bytes: &mut impl FnMut(u64),
) -> Result<String> {
    let content_type = ext_to_mime(ext);

    let mut token_req = client.post(token_endpoint).json(token_body);
    if let Some(tok) = owner_token.filter(|s| !s.trim().is_empty()) {
        token_req = token_req.header("x-pack-token", tok);
    }
    let token_res = token_req
        .send()
        .context("Failed to contact MashedUp Hub for upload token")?;
    if !token_res.status().is_success() {
        let status = token_res.status();
        let body = token_res.text().unwrap_or_default();
        anyhow::bail!("Upload token error ({status}): {body}");
    }
    let tok: UploadTokenResponse = token_res.json()?;

    upload_blob_raw(
        client,
        &tok.blob_api_url,
        &tok.api_version,
        &tok.client_token,
        &tok.pathname,
        disk_path,
        content_type,
        size_bytes,
        true,
        false,
        on_bytes,
    )
}

fn upload_file_to_cloud_backend(
    client: &reqwest::blocking::Client,
    backend: &CloudBackend,
    published_pack_id: &str,
    owner_token: Option<&str>,
    asset: &PreparedExportAsset,
    on_bytes: &mut impl FnMut(u64),
) -> Result<String> {
    let pathname = format!("packs/{}/{}", published_pack_id, asset.archive_path);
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
            let token_endpoint = format!("{hub_url}/api/packs/upload-token");
            let token_body = serde_json::json!({
                "pack_id": published_pack_id,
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

pub fn publish_sample_pack_to_hub(
    store: &LibraryStore,
    artwork_cache_dir: &Path,
    pack_id: &str,
    app: Option<&AppHandle>,
) -> Result<PublishPackResultDto> {
    let existing_pack = store.get_sample_pack(pack_id)?;
    let backend = resolve_cloud_backend(store)?;
    let existing_token = store.get_sample_pack_publish_token(pack_id);

    let published_pack_id = existing_pack
        .published_pack_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            format!(
                "{}-{}",
                slugify(&existing_pack.name, 28),
                &uuid::Uuid::new_v4().simple().to_string()[..6]
            )
        });

    let mut bundle =
        prepare_pack_bundle(store, artwork_cache_dir, pack_id, Some(&published_pack_id))?;
    let allowed_origin = match &backend {
        CloudBackend::CustomHub(hub_url) => extract_origin(hub_url),
        CloudBackend::DirectBlob(_) => None,
    };
    let client = build_http_client_for_origin(allowed_origin)?;

    let total_bytes = bundle.total_bytes.max(1);
    let mut bytes_done = 0u64;
    let pack_name = bundle.manifest.name.clone();

    emit_progress(
        app,
        PackProgressEvent {
            operation: "publish".into(),
            pack_name: pack_name.clone(),
            stage: "Preparing cloud upload...".into(),
            progress: 0.02,
            bytes_done: 0,
            bytes_total: total_bytes,
        },
    );

    if let Some(ref cover) = bundle.cover_asset {
        let stage = "Uploading cover artwork...".to_string();
        let url = upload_file_to_cloud_backend(
            &client,
            &backend,
            &published_pack_id,
            existing_token.as_deref(),
            cover,
            &mut |delta| {
                bytes_done = bytes_done.saturating_add(delta);
                emit_progress(
                    app,
                    PackProgressEvent {
                        operation: "publish".into(),
                        pack_name: pack_name.clone(),
                        stage: stage.clone(),
                        progress: (bytes_done as f32 / total_bytes as f32).clamp(0.03, 0.96),
                        bytes_done,
                        bytes_total: total_bytes,
                    },
                );
            },
        )?;
        bundle.manifest.cover_url = Some(url);
    }

    for (&t_idx, art) in &bundle.track_artworks {
        let title = bundle.manifest.tracks[t_idx].title.clone();
        let stage = format!("Uploading artwork for {title}...");
        let url = upload_file_to_cloud_backend(
            &client,
            &backend,
            &published_pack_id,
            existing_token.as_deref(),
            art,
            &mut |delta| {
                bytes_done = bytes_done.saturating_add(delta);
                emit_progress(
                    app,
                    PackProgressEvent {
                        operation: "publish".into(),
                        pack_name: pack_name.clone(),
                        stage: stage.clone(),
                        progress: (bytes_done as f32 / total_bytes as f32).clamp(0.03, 0.96),
                        bytes_done,
                        bytes_total: total_bytes,
                    },
                );
            },
        )?;
        bundle.manifest.tracks[t_idx].artwork_url = Some(url);
    }

    for (t_idx, s_idx, asset) in &bundle.stem_assets {
        let track_title = bundle.manifest.tracks[*t_idx].title.clone();
        let stem_name = bundle.manifest.tracks[*t_idx].stems[*s_idx].stem_type.clone();
        let stage = format!("Uploading {track_title} ({stem_name})...");
        let url = upload_file_to_cloud_backend(
            &client,
            &backend,
            &published_pack_id,
            existing_token.as_deref(),
            asset,
            &mut |delta| {
                bytes_done = bytes_done.saturating_add(delta);
                emit_progress(
                    app,
                    PackProgressEvent {
                        operation: "publish".into(),
                        pack_name: pack_name.clone(),
                        stage: stage.clone(),
                        progress: (bytes_done as f32 / total_bytes as f32).clamp(0.03, 0.96),
                        bytes_done,
                        bytes_total: total_bytes,
                    },
                );
            },
        )?;
        bundle.manifest.tracks[*t_idx].stems[*s_idx].url = Some(url);
    }

    for (t_idx, l_idx, cs_idx, asset) in &bundle.loop_clip_assets {
        let lp_label = bundle.manifest.tracks[*t_idx].loops[*l_idx].label.clone();
        let stem_name = bundle.manifest.tracks[*t_idx].loops[*l_idx].clip_stems[*cs_idx]
            .stem_type
            .clone();
        let stage = format!("Uploading {lp_label} clip ({stem_name})...");
        let url = upload_file_to_cloud_backend(
            &client,
            &backend,
            &published_pack_id,
            existing_token.as_deref(),
            asset,
            &mut |delta| {
                bytes_done = bytes_done.saturating_add(delta);
                emit_progress(
                    app,
                    PackProgressEvent {
                        operation: "publish".into(),
                        pack_name: pack_name.clone(),
                        stage: stage.clone(),
                        progress: (bytes_done as f32 / total_bytes as f32).clamp(0.03, 0.96),
                        bytes_done,
                        bytes_total: total_bytes,
                    },
                );
            },
        )?;
        bundle.manifest.tracks[*t_idx].loops[*l_idx].clip_stems[*cs_idx].url = Some(url);
    }

    emit_progress(
        app,
        PackProgressEvent {
            operation: "publish".into(),
            pack_name: pack_name.clone(),
            stage: "Publishing pack manifest...".into(),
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
                &format!("packs/{published_pack_id}/manifest.json"),
                manifest_json,
            )?;
            let summary = build_pack_catalog_summary(&bundle.manifest, Some(manifest_url.clone()));
            let catalog_json = serde_json::to_vec_pretty(&summary)?;
            let _ = put_json_blob_direct(
                &client,
                blob_token,
                &format!("catalog/packs/{published_pack_id}.json"),
                catalog_json,
            )?;
            let custom_hub = get_hub_url(store);
            let share = if !custom_hub.is_empty() {
                format!("{custom_hub}/pack/{published_pack_id}")
            } else {
                manifest_url
            };
            (
                published_pack_id.clone(),
                share,
                "vercel-blob-direct".to_string(),
            )
        }
        CloudBackend::CustomHub(hub_url) => {
            let mut pub_req = client
                .post(format!("{hub_url}/api/packs"))
                .json(&serde_json::json!({ "manifest": bundle.manifest }));
            if let Some(tok) = existing_token.as_deref() {
                pub_req = pub_req.header("x-pack-token", tok);
            }
            let pub_res = pub_req
                .send()
                .context("Failed to register published pack on Hub")?;
            if !pub_res.status().is_success() {
                let status = pub_res.status();
                let body = pub_res.text().unwrap_or_default();
                anyhow::bail!("Publish failed ({status}): {body}");
            }
            let published: PublishApiResponse = pub_res.json()?;
            (published.id, published.share_url, published.delete_token)
        }
    };

    let updated_pack =
        store.set_sample_pack_publish_info(pack_id, &final_id, &share_url, &delete_token)?;

    emit_progress(
        app,
        PackProgressEvent {
            operation: "publish".into(),
            pack_name,
            stage: "Published!".into(),
            progress: 1.0,
            bytes_done: total_bytes,
            bytes_total: total_bytes,
        },
    );

    Ok(PublishPackResultDto {
        pack: updated_pack,
        published_pack_id: final_id,
        share_url,
    })
}

pub fn unpublish_sample_pack_from_hub(
    store: &LibraryStore,
    pack_id: &str,
) -> Result<SamplePackDto> {
    let pack = store.get_sample_pack(pack_id)?;
    let published_id = pack
        .published_pack_id
        .as_deref()
        .ok_or_else(|| anyhow!("Sample pack is not published online"))?;
    let owner_token = store.get_sample_pack_publish_token(pack_id);

    let is_direct_blob = owner_token.as_deref() == Some("vercel-blob-direct")
        || pack
            .published_url
            .as_deref()
            .map(|u| u.contains("blob.vercel-storage.com"))
            .unwrap_or(false);

    if is_direct_blob {
        let blob_token = get_vercel_blob_token(store).ok_or_else(|| {
            anyhow!(
                "Configure your Vercel Blob Read/Write Token in Settings → Cloud Storage to unpublish this pack."
            )
        })?;
        let client = build_http_client_for_origin(None)?;
        let mut urls: Vec<String> = list_blobs_direct(
            &client,
            &blob_token,
            &format!("packs/{published_id}/"),
        )?
        .into_iter()
        .map(|b| b.url)
        .collect();
        if let Some(cat) = find_exact_blob_direct(
            &client,
            &blob_token,
            &format!("catalog/packs/{published_id}.json"),
        )? {
            urls.push(cat.url);
        }
        delete_blobs_direct(&client, &blob_token, &urls)?;
        return store.clear_sample_pack_publish_info(pack_id);
    }

    let token = owner_token
        .ok_or_else(|| anyhow!("No owner token found for this published pack"))?;
    let hub_url = pack
        .published_url
        .as_deref()
        .and_then(extract_origin)
        .unwrap_or_else(|| get_hub_url(store));
    if hub_url.is_empty() {
        anyhow::bail!("No Pack Hub URL configured to unpublish this pack.");
    }

    let client = build_http_client_for_origin(extract_origin(&hub_url))?;
    let res = client
        .delete(format!("{hub_url}/api/packs/{published_id}"))
        .header("x-pack-token", token)
        .send()
        .context("Failed to contact Hub to unpublish pack")?;

    if !res.status().is_success() && res.status().as_u16() != 404 {
        let status = res.status();
        let body = res.text().unwrap_or_default();
        anyhow::bail!("Unpublish failed ({status}): {body}");
    }

    store.clear_sample_pack_publish_info(pack_id)
}

pub fn list_hub_sample_packs(
    store: &LibraryStore,
    query: Option<&str>,
) -> Result<Vec<HubPackSummary>> {
    match resolve_cloud_backend(store)? {
        CloudBackend::DirectBlob(blob_token) => {
            let client = build_http_client_for_origin(None)?;
            let blobs = list_blobs_direct(&client, &blob_token, "catalog/packs/")?;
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
                        if let Ok(entry) = res.json::<HubPackSummary>() {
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
                summaries.retain(|p| {
                    p.name.to_ascii_lowercase().contains(&q)
                        || p.author.to_ascii_lowercase().contains(&q)
                        || p.description.to_ascii_lowercase().contains(&q)
                        || p.tags.iter().any(|t| t.to_ascii_lowercase().contains(&q))
                        || p.camelot_keys
                            .iter()
                            .any(|k| k.to_ascii_lowercase().contains(&q))
                        || p.tracks_preview.iter().any(|t| {
                            t.title.to_ascii_lowercase().contains(&q)
                                || t.artist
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
            let mut url = Url::parse(&format!("{hub_url}/api/packs"))?;
            if let Some(q) = query.map(str::trim).filter(|s| !s.is_empty()) {
                url.query_pairs_mut().append_pair("q", q);
            }
            let res = client
                .get(url)
                .send()
                .context("Failed to fetch Sample Packs Hub catalog")?;
            if !res.status().is_success() {
                let status = res.status();
                let body = res.text().unwrap_or_default();
                anyhow::bail!("Hub catalog error ({status}): {body}");
            }
            let parsed: ListHubPacksResponse = res.json()?;
            Ok(parsed.packs)
        }
    }
}

pub(crate) fn extract_origin(raw_url: &str) -> Option<String> {
    let parsed = Url::parse(raw_url).ok()?;
    let host = parsed.host_str()?;
    let mut origin = format!("{}://{}", parsed.scheme(), host);
    if let Some(port) = parsed.port() {
        origin.push_str(&format!(":{port}"));
    }
    Some(origin)
}

/// If `trimmed` looks like a scheme-less URL containing a host/domain and a `/` path
/// (e.g. `packs.example.com/pack/abc` or `localhost:3090/set/abc`), return it with
/// an explicit `http://` (for loopback) or `https://` scheme prepended.
pub(crate) fn prepend_scheme_if_schemeless_url(trimmed: &str) -> Option<String> {
    if trimmed.contains("://") || !trimmed.contains('/') {
        return None;
    }
    let host_part = trimmed.split('/').next().unwrap_or("").trim();
    if host_part.is_empty() {
        return None;
    }
    let lower_host = host_part.to_ascii_lowercase();
    let is_local = lower_host == "localhost"
        || lower_host.starts_with("localhost:")
        || lower_host == "127.0.0.1"
        || lower_host.starts_with("127.0.0.1:");
    if is_local {
        return Some(format!("http://{trimmed}"));
    }
    if host_part.contains('.') {
        return Some(format!("https://{trimmed}"));
    }
    None
}

/// Resolve a raw pack ID, a `/pack/<id>` share URL, an `/api/packs/<id>` URL,
/// a scheme-less URL (`packs.example.com/pack/<id>`),
/// or a `mashedup://install-pack?...` / `mashedup://install-pack/<id>` deep link into `(hub_origin, pack_id)`.
fn resolve_hub_pack_target(default_hub_url: &str, id_or_url: &str) -> Result<(String, String)> {
    let trimmed = id_or_url.trim();
    if trimmed.is_empty() {
        anyhow::bail!("Enter a sample pack link or pack ID");
    }

    if trimmed.len() >= 11 && trimmed[..11].eq_ignore_ascii_case("mashedup://") {
        let parsed = Url::parse(trimmed).context("Invalid mashedup:// deep link")?;
        for (k, v) in parsed.query_pairs() {
            if (k == "url" || k == "pack" || k == "id") && !v.trim().is_empty() {
                return resolve_hub_pack_target(default_hub_url, &v);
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
        anyhow::bail!("Could not extract pack ID from deep link: {trimmed}");
    }

    let normalized_url = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        Some(trimmed.to_string())
    } else {
        prepend_scheme_if_schemeless_url(trimmed)
    };

    if let Some(url_str) = normalized_url {
        let parsed = Url::parse(&url_str).context("Invalid pack URL")?;
        let origin = extract_origin(&url_str)
            .ok_or_else(|| anyhow!("Invalid pack URL origin: {trimmed}"))?;
        let segments: Vec<&str> = parsed
            .path_segments()
            .map(|it| it.filter(|s| !s.is_empty()).collect())
            .unwrap_or_default();
        let id = segments
            .last()
            .copied()
            .ok_or_else(|| anyhow!("Could not extract pack ID from URL: {trimmed}"))?;
        let clean_id = id.trim_end_matches(".json").to_string();
        return Ok((origin, clean_id));
    }

    Ok((default_hub_url.to_string(), trimmed.to_string()))
}

pub fn fetch_hub_sample_pack(
    store: &LibraryStore,
    id_or_url: &str,
) -> Result<HubPackDetailDto> {
    let default_hub = get_hub_url(store);
    let allowed_local_origin = extract_origin(&default_hub);

    // 1. Direct manifest JSON URL (works without any Blob key so friends can install a shared link)
    if let Some(direct_url) = extract_direct_manifest_url(id_or_url) {
        validate_download_url(&direct_url, allowed_local_origin.as_deref())?;
        let client = build_http_client_for_origin(allowed_local_origin)?;
        let res = client
            .get(&direct_url)
            .send()
            .with_context(|| format!("Failed to fetch pack manifest from {direct_url}"))?;
        if !res.status().is_success() {
            let status = res.status();
            let body = res.text().unwrap_or_default();
            anyhow::bail!("Pack manifest fetch failed ({status}): {body}");
        }
        let body_bytes = res.bytes()?;
        let (manifest, summary) =
            if let Ok(wrapped) = serde_json::from_slice::<GetHubPackResponse>(&body_bytes) {
                (wrapped.manifest, wrapped.summary)
            } else {
                let m: PackManifest = serde_json::from_slice(&body_bytes)
                    .context("Invalid Sample Pack manifest JSON")?;
                let s = build_pack_catalog_summary(&m, Some(direct_url.clone()));
                (m, Some(s))
            };
        let installed_pack_id = store.find_sample_pack_by_published_id(&manifest.id);
        return Ok(HubPackDetailDto {
            share_url: direct_url,
            manifest,
            summary,
            installed_pack_id,
        });
    }

    // 2. Resolve URL or bare ID
    let (origin, pack_id) = resolve_hub_pack_target(&default_hub, id_or_url)?;

    if origin.is_empty() || (origin == default_hub && get_vercel_blob_token(store).is_some()) {
        if let Some(blob_token) = get_vercel_blob_token(store) {
            let client = build_http_client_for_origin(None)?;
            let pathname = format!("packs/{pack_id}/manifest.json");
            let blob = find_exact_blob_direct(&client, &blob_token, &pathname)?
                .ok_or_else(|| {
                    anyhow!("Sample pack \"{pack_id}\" not found in your Vercel Blob store")
                })?;
            let fetch_url = cache_bust_blob_url(&blob.url, blob.uploaded_at.as_deref());
            validate_download_url(&fetch_url, None)?;
            let res = client
                .get(&fetch_url)
                .send()
                .with_context(|| format!("Failed to fetch pack \"{pack_id}\" manifest"))?;
            if !res.status().is_success() {
                let status = res.status();
                let body = res.text().unwrap_or_default();
                anyhow::bail!("Pack lookup failed ({status}): {body}");
            }
            let manifest: PackManifest = res.json()?;
            let summary = build_pack_catalog_summary(&manifest, Some(blob.url.clone()));
            let installed_pack_id = store.find_sample_pack_by_published_id(&manifest.id);
            let share_url = if !default_hub.is_empty() {
                format!("{default_hub}/pack/{}", manifest.id)
            } else {
                blob.url
            };
            return Ok(HubPackDetailDto {
                share_url,
                manifest,
                summary: Some(summary),
                installed_pack_id,
            });
        }
    }

    if origin.is_empty() {
        anyhow::bail!(
            "Paste a full manifest/share URL or configure your Vercel Blob Read/Write Token in Settings → Cloud Storage."
        );
    }

    let api_url = format!("{origin}/api/packs/{pack_id}");
    validate_download_url(&api_url, allowed_local_origin.as_deref())?;
    let client = build_http_client_for_origin(allowed_local_origin)?;
    let res = client
        .get(&api_url)
        .send()
        .with_context(|| format!("Failed to fetch pack \"{pack_id}\" from {origin}"))?;
    if !res.status().is_success() {
        let status = res.status();
        let body = res.text().unwrap_or_default();
        anyhow::bail!("Pack lookup failed ({status}): {body}");
    }
    let parsed: GetHubPackResponse = res.json()?;
    let installed_pack_id = store.find_sample_pack_by_published_id(&parsed.manifest.id);

    Ok(HubPackDetailDto {
        share_url: format!("{origin}/pack/{}", parsed.manifest.id),
        manifest: parsed.manifest,
        summary: parsed.summary,
        installed_pack_id,
    })
}

pub(crate) fn download_url_to_file(
    client: &reqwest::blocking::Client,
    url: &str,
    dest: &Path,
    allowed_local_origin: Option<&str>,
    on_bytes: &mut impl FnMut(u64),
) -> Result<u64> {
    download_url_to_file_with_limit(
        client,
        url,
        dest,
        allowed_local_origin,
        MAX_DOWNLOAD_FILE_BYTES,
        on_bytes,
    )
}

pub(crate) fn download_url_to_file_with_limit(
    client: &reqwest::blocking::Client,
    url: &str,
    dest: &Path,
    allowed_local_origin: Option<&str>,
    max_bytes: u64,
    on_bytes: &mut impl FnMut(u64),
) -> Result<u64> {
    validate_download_url(url, allowed_local_origin)?;
    let mut res = client
        .get(url)
        .send()
        .with_context(|| format!("Failed downloading {url}"))?;
    validate_download_url(res.url().as_str(), allowed_local_origin)?;
    if !res.status().is_success() {
        let status = res.status();
        anyhow::bail!("Download failed ({status}) for {url}");
    }
    if let Some(cl) = res.content_length() {
        if cl > max_bytes {
            anyhow::bail!(
                "Download size ({cl} bytes) exceeds maximum allowed limit ({max_bytes} bytes) for {url}"
            );
        }
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = File::create(dest)?;
    let mut buf = vec![0u8; 128 * 1024];
    let mut total = 0u64;
    let res_copy: Result<u64> = (|| {
        loop {
            let n = res.read(&mut buf)?;
            if n == 0 {
                break;
            }
            let next_total = total.saturating_add(n as u64);
            if next_total > max_bytes {
                anyhow::bail!(
                    "Download exceeded maximum allowed limit ({max_bytes} bytes) for {url}"
                );
            }
            out.write_all(&buf[..n])?;
            total = next_total;
            on_bytes(n as u64);
        }
        Ok(total)
    })();
    if res_copy.is_err() {
        drop(out);
        let _ = std::fs::remove_file(dest);
    }
    res_copy
}

pub fn install_sample_pack_from_hub(
    store: &LibraryStore,
    stems_cache_dir: &Path,
    artwork_cache_dir: &Path,
    id_or_url: &str,
    app: Option<&AppHandle>,
) -> Result<SamplePackDto> {
    let detail = fetch_hub_sample_pack(store, id_or_url)?;
    let manifest = detail.manifest;
    if manifest.tracks.is_empty() {
        anyhow::bail!("Sample pack \"{}\" has no tracks", manifest.name);
    }

    if let Some(ref existing_id) = detail.installed_pack_id {
        if let Ok(existing) = store.get_sample_pack(existing_id) {
            if existing.source_kind == "local" {
                anyhow::bail!(
                    "This Sample Pack is already your local pack (\"{}\") — edit or publish updates from My Packs instead of re-importing.",
                    existing.name
                );
            }
        }
    }

    let allowed_local_origin = extract_origin(&get_hub_url(store));
    let client = build_http_client_for_origin(allowed_local_origin.clone())?;
    std::fs::create_dir_all(stems_cache_dir)?;
    std::fs::create_dir_all(artwork_cache_dir)?;

    let local_pack_id = detail
        .installed_pack_id
        .unwrap_or_else(|| normalize_installed_pack_id(&manifest.id));
    if let Ok(existing) = store.get_sample_pack(&local_pack_id) {
        if existing.source_kind == "local" {
            anyhow::bail!(
                "This Sample Pack is already your local pack (\"{}\") — edit or publish updates from My Packs instead of re-importing.",
                existing.name
            );
        }
    }

    let total_bytes: u64 = manifest
        .tracks
        .iter()
        .flat_map(|t| {
            t.stems
                .iter()
                .map(|s| s.size_bytes)
                .chain(
                    t.loops
                        .iter()
                        .flat_map(|l| l.clip_stems.iter().map(|cs| cs.size_bytes)),
                )
        })
        .sum::<u64>()
        .max(1);
    let mut bytes_done = 0u64;
    let pack_name = manifest.name.clone();

    emit_progress(
        app,
        PackProgressEvent {
            operation: "install_hub".into(),
            pack_name: pack_name.clone(),
            stage: "Downloading pack assets...".into(),
            progress: 0.02,
            bytes_done: 0,
            bytes_total: total_bytes,
        },
    );

    let mut cover_artwork_key: Option<String> = None;
    if let Some(ref cover_url) = manifest.cover_url {
        let ext = guess_ext_from_url(cover_url, "jpg");
        let key = format!("packcover_{}.{}", sanitize_key(&local_pack_id), ext);
        let out_path = artwork_cache_dir.join(&key);
        if download_url_to_file(
            &client,
            cover_url,
            &out_path,
            allowed_local_origin.as_deref(),
            &mut |_| {},
        )
        .is_ok()
        {
            cover_artwork_key = Some(key);
        }
    }

    let mut installed_track_ids = Vec::with_capacity(manifest.tracks.len());
    let mut cached_metas = Vec::new();

    for (t_idx, trk) in manifest.tracks.iter().enumerate() {
        let local_track_id = make_installed_track_id(&local_pack_id, &trk.track_key, t_idx);
        let track_stems_dir = stems_cache_dir.join(&local_track_id);
        std::fs::create_dir_all(&track_stems_dir)?;
        clear_stale_stem_files(&track_stems_dir);

        let mut primary_file_path: Option<PathBuf> = None;
        let (stem_dests, legacy_inst_paths) = plan_stem_install_dests(&trk.stems, &track_stems_dir);

        for (stem, dest_opt) in trk.stems.iter().zip(stem_dests.into_iter()) {
            let Some(dest) = dest_opt else {
                continue;
            };
            let stem_url = stem.url.as_deref().ok_or_else(|| {
                anyhow!(
                    "Stem {} for \"{}\" has no download URL",
                    stem.stem_type,
                    trk.title
                )
            })?;
            let stem_type = StemType::from_str_name(&stem.stem_type).unwrap_or(StemType::Drums);
            let stage = format!("Downloading {} ({})...", trk.title, stem.stem_type);
            let mut last_emit = 0u64;
            download_url_to_file(
                &client,
                stem_url,
                &dest,
                allowed_local_origin.as_deref(),
                &mut |delta| {
                    bytes_done = bytes_done.saturating_add(delta);
                    if bytes_done.saturating_sub(last_emit) >= 256 * 1024
                        || bytes_done >= total_bytes
                    {
                        last_emit = bytes_done;
                        emit_progress(
                            app,
                            PackProgressEvent {
                                operation: "install_hub".into(),
                                pack_name: pack_name.clone(),
                                stage: stage.clone(),
                                progress: (bytes_done as f32 / total_bytes as f32)
                                    .clamp(0.03, 0.96),
                                bytes_done,
                                bytes_total: total_bytes,
                            },
                        );
                    }
                },
            )?;

            if !legacy_inst_paths.contains(&dest)
                && (primary_file_path.is_none() || stem_type == StemType::Drums)
            {
                primary_file_path = Some(dest);
            }
        }

        if !legacy_inst_paths.is_empty() {
            let merged_inst =
                merge_legacy_instrumental_stems(&track_stems_dir, &legacy_inst_paths)?;
            if primary_file_path.is_none() {
                primary_file_path = Some(merged_inst);
            }
        }

        // Download any DAW-baked per-loop clip stems bundled with this track
        let mut loop_clip_dirs: HashMap<usize, PathBuf> = HashMap::new();
        for (li, lp) in trk.loops.iter().enumerate() {
            if lp.clip_stems.is_empty() {
                continue;
            }
            let local_loop_id =
                make_installed_pack_loop_id(&local_track_id, &lp.stem_type, lp.slot_order, li);
            let clip_dir = track_stems_dir.join("clips").join(&local_loop_id);
            std::fs::create_dir_all(&clip_dir)?;
            clear_stale_stem_files(&clip_dir);
            let mut downloaded_any = false;
            for cstem in &lp.clip_stems {
                let Some(cstem_url) = cstem.url.as_deref() else {
                    continue;
                };
                let stem_type = StemType::from_str_name(&cstem.stem_type).unwrap_or(StemType::Drums);
                let ext = sanitize_ext(&cstem.ext);
                let dest = clip_dir.join(format!("{}.{}", stem_type.as_str(), ext));
                let stage = format!("Downloading {} clip ({})...", lp.label, cstem.stem_type);
                let mut last_emit = 0u64;
                download_url_to_file(
                    &client,
                    cstem_url,
                    &dest,
                    allowed_local_origin.as_deref(),
                    &mut |delta| {
                        bytes_done = bytes_done.saturating_add(delta);
                        if bytes_done.saturating_sub(last_emit) >= 256 * 1024
                            || bytes_done >= total_bytes
                        {
                            last_emit = bytes_done;
                            emit_progress(
                                app,
                                PackProgressEvent {
                                    operation: "install_hub".into(),
                                    pack_name: pack_name.clone(),
                                    stage: stage.clone(),
                                    progress: (bytes_done as f32 / total_bytes as f32)
                                        .clamp(0.03, 0.96),
                                    bytes_done,
                                    bytes_total: total_bytes,
                                },
                            );
                        }
                    },
                )?;
                downloaded_any = true;
            }
            if downloaded_any {
                loop_clip_dirs.insert(li, clip_dir);
            }
        }

        let mut track_art_key: Option<String> = None;
        if let Some(ref art_url) = trk.artwork_url {
            let ext = guess_ext_from_url(art_url, "jpg");
            let key = format!("packart_{}.{}", sanitize_key(&local_track_id), ext);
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
                track_art_key = Some(key);
            }
        }

        let primary_path = primary_file_path
            .ok_or_else(|| anyhow!("Track \"{}\" had no downloadable stems", trk.title))?;
        persist_installed_track(
            store,
            &local_track_id,
            &primary_path,
            &track_stems_dir,
            trk,
            &loop_clip_dirs,
            track_art_key.or_else(|| cover_artwork_key.clone()),
            &mut cached_metas,
        )?;
        installed_track_ids.push(local_track_id);
    }

    let _ = store.put_cached_file_metas_batch(&cached_metas);

    let pack_dto = store.upsert_installed_sample_pack(
        &local_pack_id,
        &manifest.name,
        &manifest.author,
        &manifest.description,
        &manifest.tags,
        cover_artwork_key.as_deref(),
        manifest.accent_color.as_deref(),
        &manifest.version,
        "installed_hub",
        Some(&detail.share_url),
        Some(&manifest.id),
        Some(&detail.share_url),
        &installed_track_ids,
    )?;

    // Fire-and-forget install counter bump on the Hub
    if let Some(origin) = extract_origin(&detail.share_url) {
        let hit_url = format!("{origin}/api/packs/{}/install-hit", manifest.id);
        let _ = client.post(hit_url).send();
    }

    emit_progress(
        app,
        PackProgressEvent {
            operation: "install_hub".into(),
            pack_name,
            stage: "Installed!".into(),
            progress: 1.0,
            bytes_done: total_bytes,
            bytes_total: total_bytes,
        },
    );

    Ok(pack_dto)
}

fn normalize_installed_pack_id(raw_id: &str) -> String {
    let clean = sanitize_key(raw_id);
    if clean.starts_with("pack_") {
        clean
    } else {
        format!("pack_{clean}")
    }
}

fn make_installed_track_id(local_pack_id: &str, track_key: &str, idx: usize) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in format!("{local_pack_id}::{track_key}::{idx}").as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("pack_{:012x}", hash & 0xFFFF_FFFF_FFFF)
}

fn make_installed_pack_loop_id(
    local_track_id: &str,
    raw_stem_type: &str,
    slot_order: usize,
    loop_idx: usize,
) -> String {
    let primary_stem = StemType::from_str_name(raw_stem_type).unwrap_or(StemType::Drums);
    format!(
        "{local_track_id}_{}_{}_{loop_idx}",
        primary_stem.as_str(),
        slot_order
    )
}

/// Whitelist artwork file extensions extracted from `.mupack` archives.
pub(crate) fn sanitize_artwork_ext(raw_path: &str) -> &'static str {
    match Path::new(raw_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "png",
        Some("webp") => "webp",
        Some("jpg") | Some("jpeg") => "jpg",
        _ => "jpg",
    }
}

/// Remove stale stem audio files (`drums.*`, `instrumental.*`, `vocals.*`, `audio.*`, and
/// legacy `bass.*`/`melody.*`/`other.*`) from a clip or stems directory before writing fresh
/// downloads so old `.flac` files cannot shadow newly written `.wav` files or removed stems.
pub(crate) fn clear_stale_stem_files(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(
            stem.as_str(),
            "drums" | "instrumental" | "vocals" | "audio" | "bass" | "melody" | "other"
        ) {
            let _ = std::fs::remove_file(&p);
        }
    }
}

pub(crate) fn sanitize_ext(ext: &str) -> String {
    let lower = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    if matches!(lower.as_str(), "flac" | "wav" | "aiff" | "aif" | "m4a" | "mp3" | "ogg") {
        lower
    } else {
        "flac".to_string()
    }
}

pub(crate) fn guess_ext_from_url(url: &str, fallback: &str) -> String {
    let path_part = url.split('?').next().unwrap_or(url);
    Path::new(path_part)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .filter(|e| matches!(e.as_str(), "png" | "jpg" | "jpeg" | "webp"))
        .map(|e| if e == "jpeg" { "jpg".to_string() } else { e })
        .unwrap_or_else(|| fallback.to_string())
}

/// Plan destination paths for each stem asset in an imported track.
///
/// - New 3-stem packs (`drums`, `instrumental`, `vocals`) extract directly to `{stem}.{ext}`.
/// - Legacy 4-stem packs containing multiple instrumental stems (e.g. `bass` + `melody`) extract
///   those to temporary `_legacy_inst_{idx}.{ext}` files so they can be summed into
///   `instrumental.flac` via `merge_legacy_instrumental_stems`.
/// - Legacy packs with only a single `bass`/`melody`/`other` stem map directly to `instrumental.{ext}`.
fn plan_stem_install_dests(
    stems: &[PackStemAsset],
    track_stems_dir: &Path,
) -> (Vec<Option<PathBuf>>, Vec<PathBuf>) {
    let has_explicit_inst = stems
        .iter()
        .any(|s| s.stem_type.trim().eq_ignore_ascii_case("instrumental"));
    let inst_count = stems
        .iter()
        .filter(|s| StemType::from_str_name(&s.stem_type) == Some(StemType::Instrumental))
        .count();

    let mut dests = Vec::with_capacity(stems.len());
    let mut legacy_inst_paths = Vec::new();
    for (idx, stem) in stems.iter().enumerate() {
        let stem_type = StemType::from_str_name(&stem.stem_type).unwrap_or(StemType::Drums);
        let ext = sanitize_ext(&stem.ext);
        if stem_type == StemType::Instrumental {
            if has_explicit_inst {
                if stem.stem_type.trim().eq_ignore_ascii_case("instrumental") {
                    dests.push(Some(track_stems_dir.join(format!("instrumental.{ext}"))));
                } else {
                    dests.push(None);
                }
            } else if inst_count <= 1 {
                dests.push(Some(track_stems_dir.join(format!("instrumental.{ext}"))));
            } else {
                let tmp = track_stems_dir.join(format!("_legacy_inst_{idx}.{ext}"));
                legacy_inst_paths.push(tmp.clone());
                dests.push(Some(tmp));
            }
        } else {
            dests.push(Some(
                track_stems_dir.join(format!("{}.{}", stem_type.as_str(), ext)),
            ));
        }
    }
    (dests, legacy_inst_paths)
}

/// Sum multiple legacy instrumental stems (e.g. `bass` + `melody`) into `instrumental.flac`
/// and clean up the temporary extracted files.
fn merge_legacy_instrumental_stems(
    track_stems_dir: &Path,
    legacy_paths: &[PathBuf],
) -> Result<PathBuf> {
    let mut decoded = Vec::with_capacity(legacy_paths.len());
    for p in legacy_paths {
        if let Ok(buf) = decode_audio_file(p) {
            if buf.num_frames() > 0 {
                decoded.push(buf);
            }
        }
    }
    if decoded.is_empty() {
        for p in legacy_paths {
            let _ = std::fs::remove_file(p);
        }
        anyhow::bail!("Failed to decode legacy instrumental stems for merging");
    }

    let ref_sr = decoded[0].sample_rate.max(8000);
    let max_frames = decoded
        .iter()
        .map(|b| {
            if b.sample_rate == ref_sr {
                b.num_frames()
            } else {
                ((b.duration_sec() * ref_sr as f64).round() as usize).max(1)
            }
        })
        .max()
        .unwrap_or(0);

    let mut mixed = vec![0.0_f32; max_frames * 2];
    for buf in &decoded {
        if buf.sample_rate == ref_sr {
            for (dst, &src) in mixed.iter_mut().zip(buf.samples.iter()) {
                *dst += src;
            }
        } else {
            let ratio = buf.sample_rate as f64 / ref_sr as f64;
            for f in 0..max_frames {
                let (l, r) = buf.sample_lerp(f as f64 * ratio);
                mixed[f * 2] += l;
                mixed[f * 2 + 1] += r;
            }
        }
    }

    let peak = mixed.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
    if peak > 0.99 {
        let scale = 0.99 / peak;
        for s in &mut mixed {
            *s *= scale;
        }
    }

    let out_path = track_stems_dir.join("instrumental.flac");
    encode_stereo_flac(&out_path, &mixed, ref_sr)?;
    for p in legacy_paths {
        let _ = std::fs::remove_file(p);
    }
    Ok(out_path)
}

#[allow(clippy::too_many_arguments)]
fn persist_installed_track(
    store: &LibraryStore,
    local_track_id: &str,
    primary_file_path: &Path,
    track_stems_dir: &Path,
    trk: &PackTrackManifest,
    loop_clip_dirs: &HashMap<usize, PathBuf>,
    artwork_key: Option<String>,
    cached_metas: &mut Vec<CachedFileMeta>,
) -> Result<()> {
    let loops: Vec<LoopDto> = trk
        .loops
        .iter()
        .enumerate()
        .map(|(li, lp)| {
            let primary_stem = StemType::from_str_name(&lp.stem_type).unwrap_or(StemType::Drums);
            let parsed_active: Vec<StemType> = lp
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
            let clip_dir_opt = loop_clip_dirs
                .get(&li)
                .map(|p| p.to_string_lossy().to_string());
            let clip_offset = if clip_dir_opt.is_some() {
                lp.clip_offset_sec.max(0.0)
            } else {
                0.0
            };
            LoopDto {
                id: make_installed_pack_loop_id(local_track_id, &lp.stem_type, lp.slot_order, li),
                track_id: local_track_id.to_string(),
                track_title: trk.title.clone(),
                track_artist: trk.artist.clone(),
                track_bpm: trk.avg_bpm,
                track_camelot: trk.camelot_key.clone(),
                track_musical_key: trk.musical_key.clone(),
                bpm: lp.bpm_override.or(trk.avg_bpm),
                camelot_key: lp.camelot_override.clone().or_else(|| trk.camelot_key.clone()),
                musical_key: trk.musical_key.clone(),
                bpm_override: lp.bpm_override,
                camelot_override: lp.camelot_override.clone(),
                key_sync: lp.key_sync,
                play_mode: lp.play_mode.clone(),
                quantize_oneshot: lp.quantize_oneshot,
                warp_enabled: lp.warp_enabled,
                start_sec: lp.start_sec,
                end_sec: lp.end_sec,
                color: lp.color.clone(),
                stop_fx: lp.stop_fx.clone(),
                stop_fx_beats: lp.stop_fx_beats,
                stop_fx_decay: lp.stop_fx_decay,
                stem_type: canonical_stem,
                active_stems: canonical_active,
                available_stems: lp.available_stems.clone(),
                slot_order: lp.slot_order,
                prep_slot: lp.prep_slot,
                label: lp.label.clone(),
                lyrics_text: lp.lyrics_text.clone(),
                start_beat: lp.start_beat,
                end_beat: lp.end_beat,
                bar_count: lp.bar_count.max(1),
                pickup_ms: lp.pickup_ms,
                intro_beats: lp.intro_beats,
                outro_beats: lp.outro_beats,
                clip_dir: clip_dir_opt,
                clip_offset_sec: clip_offset,
                arrangement_json: lp.arrangement_json.clone(),
                energy_score: lp.energy_score,
                seam_score: lp.seam_score,
                warp_mode: lp.warp_mode.clone(),
                is_pinned: lp.is_pinned,
                is_hidden: lp.is_hidden,
                section_index: lp.section_index,
                semitone_distance: None,
                key_compatible: true,
            }
        })
        .collect();

    let file_path_str = primary_file_path.to_string_lossy().to_string();

    store.insert_track_bundle(
        local_track_id,
        &file_path_str,
        &trk.title,
        trk.artist.as_deref().unwrap_or(""),
        trk.duration_sec,
        trk.avg_bpm.unwrap_or(120.0),
        trk.musical_key.as_deref().unwrap_or(""),
        trk.camelot_key.as_deref().unwrap_or(""),
        trk.is_variable_bpm,
        &track_stems_dir.to_string_lossy(),
        &trk.beat_times,
        &trk.downbeat_indices,
        &trk.sections,
        &loops,
    )?;

    if let Some(ref color) = trk.color {
        let _ = store.set_track_color(&file_path_str, Some(color));
    }

    let (file_size, mtime_sec) = std::fs::metadata(primary_file_path)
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

    cached_metas.push(CachedFileMeta {
        file_path: file_path_str,
        file_size,
        mtime_sec,
        title: Some(trk.title.clone()),
        artist: trk.artist.clone(),
        duration_sec: trk.duration_sec,
        tag_bpm: trk.avg_bpm,
        tag_key: trk.camelot_key.clone(),
        has_artwork: artwork_key.is_some(),
        artwork_key,
        added_at: Some(Utc::now().to_rfc3339()),
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::CreateSamplePackInput;
    use crate::ingest::seed_demo_tracks;

    #[test]
    fn roundtrip_mupack_export_inspect_and_install() {
        let tmp = std::env::temp_dir().join(format!(
            "mashedup_pack_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let src_dir = tmp.join("src");
        let dst_dir = tmp.join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        let src_store = LibraryStore::open(src_dir.join("library.db")).unwrap();
        let src_stems = src_dir.join("stems_cache");
        let src_art = src_dir.join("artwork_cache");
        std::fs::create_dir_all(&src_stems).unwrap();
        std::fs::create_dir_all(&src_art).unwrap();

        let seeded = seed_demo_tracks(&src_store, &src_stems).unwrap();
        assert_eq!(seeded, 2);

        let pack = src_store
            .create_sample_pack(&CreateSamplePackInput {
                name: "Test House Pack".into(),
                author: Some("DJ Test".into()),
                description: Some("2-track multi-stem test pack".into()),
                tags: Some(vec!["house".into(), "demo".into()]),
                accent_color: Some("purple".into()),
                version: Some("1.0.0".into()),
                track_ids: vec!["demo_sunset_8a".into(), "demo_neon_10a".into()],
                loop_ids: vec![],
            })
            .unwrap();
        assert_eq!(pack.track_count, 2);
        assert_eq!(pack.bpm_min, Some(124.0));
        assert_eq!(pack.bpm_max, Some(128.0));

        let mupack_path = tmp.join("test_house.mupack");
        export_sample_pack_to_file(&src_store, &src_art, &pack.id, &mupack_path, None).unwrap();
        assert!(mupack_path.is_file());

        let inspected = inspect_sample_pack_file(&mupack_path).unwrap();
        assert_eq!(inspected.name, "Test House Pack");
        assert_eq!(inspected.tracks.len(), 2);
        assert_eq!(inspected.tracks[0].stems.len(), 3);

        let dst_store = LibraryStore::open(dst_dir.join("library.db")).unwrap();
        let dst_stems = dst_dir.join("stems_cache");
        let dst_art = dst_dir.join("artwork_cache");

        let installed =
            install_sample_pack_from_file(&dst_store, &dst_stems, &dst_art, &mupack_path, None)
                .unwrap();
        assert_eq!(installed.name, "Test House Pack");
        assert_eq!(installed.track_count, 2);
        assert_eq!(installed.source_kind, "installed_file");

        // Verify installed tracks resolve all 3 stems and loop metas cleanly
        for t in &installed.tracks {
            let metas = dst_store.get_track_loop_metas(&t.id).unwrap();
            assert!(metas.len() >= 10, "expected loops for {}", t.title);
            assert!(metas[0].stem_file_paths.iter().all(|p| p.is_some()));
        }

        // Re-installing the same pack is idempotent (no duplicate tracks!)
        let reinstalled =
            install_sample_pack_from_file(&dst_store, &dst_stems, &dst_art, &mupack_path, None)
                .unwrap();
        assert_eq!(reinstalled.track_count, 2);
        assert_eq!(dst_store.list_tracks().unwrap().len(), 2);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn install_legacy_four_stem_mupack_merges_bass_and_melody_to_instrumental() {
        let tmp = std::env::temp_dir().join(format!(
            "mashedup_legacy_pack_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp).unwrap();

        let make_wav_bytes = |amp: f32| -> Vec<u8> {
            let mut cursor = std::io::Cursor::new(Vec::<u8>::new());
            let spec = hound::WavSpec {
                channels: 2,
                sample_rate: 44100,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            {
                let mut writer = hound::WavWriter::new(&mut cursor, spec).unwrap();
                let s = (amp.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
                for _ in 0..4410 {
                    writer.write_sample(s).unwrap();
                    writer.write_sample(s).unwrap();
                }
                writer.finalize().unwrap();
            }
            cursor.into_inner()
        };

        let drums_wav = make_wav_bytes(0.25);
        let bass_wav = make_wav_bytes(0.20);
        let melody_wav = make_wav_bytes(0.30);
        let vocals_wav = make_wav_bytes(0.15);

        let manifest = PackManifest {
            format_version: PACK_FORMAT_VERSION,
            id: "legacy_4stem_pack".into(),
            name: "Legacy 4-Stem Pack".into(),
            author: "Old DJ".into(),
            description: "Legacy 4-stem archive".into(),
            tags: vec!["legacy".into()],
            accent_color: None,
            version: "1.0.0".into(),
            created_at: Utc::now().to_rfc3339(),
            updated_at: Utc::now().to_rfc3339(),
            cover_filename: None,
            cover_url: None,
            tracks: vec![PackTrackManifest {
                track_key: "01_classic".into(),
                title: "Classic Four Stem".into(),
                artist: Some("Legacy Artist".into()),
                duration_sec: 0.1,
                avg_bpm: Some(124.0),
                musical_key: Some("A minor".into()),
                camelot_key: Some("8A".into()),
                is_variable_bpm: false,
                color: None,
                artwork_filename: None,
                artwork_url: None,
                beat_times: (0..=8).map(|i| i as f64 * 0.5).collect(),
                downbeat_indices: vec![0, 4, 8],
                sections: Vec::new(),
                loops: vec![
                    PackLoopEntry {
                        id: "l_bass".into(),
                        stem_type: "bass".into(),
                        active_stems: vec!["bass".into()],
                        available_stems: None,
                        slot_order: 0,
                        label: "Bassline".into(),
                        lyrics_text: None,
                        start_beat: 0,
                        end_beat: 4,
                        bar_count: 1,
                        pickup_ms: 0.0,
                        intro_beats: 0.0,
                        outro_beats: 0.0,
                        energy_score: 0.7,
                        seam_score: 0.9,
                        warp_mode: "beat_lock".into(),
                        is_pinned: false,
                        is_hidden: false,
                        section_index: None,
                        bpm_override: None,
                        camelot_override: None,
                        key_sync: true,
                        play_mode: "loop".into(),
                        quantize_oneshot: false,
                        warp_enabled: true,
                        start_sec: None,
                        end_sec: None,
                        color: None,
                        prep_slot: None,
                        stop_fx: "none".into(),
                        stop_fx_beats: 0.75,
                        stop_fx_decay: 0.62,
                        arrangement_json: None,
                        clip_offset_sec: 0.0,
                        clip_stems: Vec::new(),
                    },
                    PackLoopEntry {
                        id: "l_combo".into(),
                        stem_type: "melody".into(),
                        active_stems: vec!["drums".into(), "bass".into(), "melody".into()],
                        available_stems: None,
                        slot_order: 1,
                        label: "Full Groove".into(),
                        lyrics_text: None,
                        start_beat: 0,
                        end_beat: 8,
                        bar_count: 2,
                        pickup_ms: 0.0,
                        intro_beats: 0.0,
                        outro_beats: 0.0,
                        energy_score: 0.9,
                        seam_score: 0.95,
                        warp_mode: "beat_lock".into(),
                        is_pinned: false,
                        is_hidden: false,
                        section_index: None,
                        bpm_override: None,
                        camelot_override: None,
                        key_sync: true,
                        play_mode: "loop".into(),
                        quantize_oneshot: false,
                        warp_enabled: true,
                        start_sec: None,
                        end_sec: None,
                        color: None,
                        prep_slot: None,
                        stop_fx: "none".into(),
                        stop_fx_beats: 0.75,
                        stop_fx_decay: 0.62,
                        arrangement_json: None,
                        clip_offset_sec: 0.0,
                        clip_stems: Vec::new(),
                    },
                ],
                stems: vec![
                    PackStemAsset {
                        stem_type: "drums".into(),
                        filename: "tracks/01_classic/drums.wav".into(),
                        ext: "wav".into(),
                        size_bytes: drums_wav.len() as u64,
                        url: None,
                    },
                    PackStemAsset {
                        stem_type: "bass".into(),
                        filename: "tracks/01_classic/bass.wav".into(),
                        ext: "wav".into(),
                        size_bytes: bass_wav.len() as u64,
                        url: None,
                    },
                    PackStemAsset {
                        stem_type: "melody".into(),
                        filename: "tracks/01_classic/melody.wav".into(),
                        ext: "wav".into(),
                        size_bytes: melody_wav.len() as u64,
                        url: None,
                    },
                    PackStemAsset {
                        stem_type: "vocals".into(),
                        filename: "tracks/01_classic/vocals.wav".into(),
                        ext: "wav".into(),
                        size_bytes: vocals_wav.len() as u64,
                        url: None,
                    },
                ],
            }],
        };

        let mupack_path = tmp.join("legacy.mupack");
        {
            let file = File::create(&mupack_path).unwrap();
            let mut zip = ZipWriter::new(file);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            zip.start_file("manifest.json", opts).unwrap();
            zip.write_all(&serde_json::to_vec_pretty(&manifest).unwrap())
                .unwrap();
            for (name, bytes) in [
                ("tracks/01_classic/drums.wav", &drums_wav),
                ("tracks/01_classic/bass.wav", &bass_wav),
                ("tracks/01_classic/melody.wav", &melody_wav),
                ("tracks/01_classic/vocals.wav", &vocals_wav),
            ] {
                zip.start_file(name, opts).unwrap();
                zip.write_all(bytes).unwrap();
            }
            zip.finish().unwrap();
        }

        let dst_store = LibraryStore::open(tmp.join("library.db")).unwrap();
        let dst_stems = tmp.join("stems_cache");
        let dst_art = tmp.join("artwork_cache");
        let installed =
            install_sample_pack_from_file(&dst_store, &dst_stems, &dst_art, &mupack_path, None)
                .unwrap();
        assert_eq!(installed.track_count, 1);

        let track = &installed.tracks[0];
        let track_dir = PathBuf::from(track.stems_dir.as_ref().unwrap());
        let inst_path = track_dir.join("instrumental.flac");
        assert!(inst_path.is_file(), "bass + melody should merge into instrumental.flac");
        // Verify summed amplitude ≈ 0.20 + 0.30 = 0.50
        let merged_buf = decode_audio_file(&inst_path).unwrap();
        assert!(merged_buf.num_frames() == 4410);
        let avg_amp = merged_buf.samples[100].abs();
        assert!(
            (avg_amp - 0.50).abs() < 0.02,
            "expected summed bass(0.20) + melody(0.30) ≈ 0.50, got {avg_amp}"
        );
        // No temp legacy files left behind
        for entry in std::fs::read_dir(&track_dir).unwrap().flatten() {
            let fname = entry.file_name().to_string_lossy().to_string();
            assert!(!fname.starts_with("_legacy_"), "temp file left behind: {fname}");
        }

        // Verify loops were normalized to 3-stem canonical values
        let detail = dst_store.get_track_detail(&track.id).unwrap();
        assert_eq!(detail.loops.len(), 2);
        for lp in &detail.loops {
            assert_eq!(lp.stem_type, "instrumental");
        }
        let combo = detail.loops.iter().find(|l| l.label == "Full Groove").unwrap();
        assert_eq!(
            combo.active_stems,
            vec!["drums".to_string(), "instrumental".to_string()]
        );

        let metas = dst_store.get_track_loop_metas(&track.id).unwrap();
        assert_eq!(metas.len(), 2);
        assert!(metas[0].stem_file_paths.iter().all(|p| p.is_some()));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn individual_samples_dedup_recents_remove_and_partial_export() {
        let tmp = std::env::temp_dir().join(format!(
            "mashedup_sample_pack_loops_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let src_dir = tmp.join("src");
        let src_stems = src_dir.join("stems_cache");
        let src_art = src_dir.join("artwork_cache");
        std::fs::create_dir_all(&src_stems).unwrap();
        std::fs::create_dir_all(&src_art).unwrap();

        let store = LibraryStore::open(src_dir.join("library.db")).unwrap();
        let seeded = seed_demo_tracks(&store, &src_stems).unwrap();
        assert_eq!(seeded, 2);

        let sunset = store.get_track_detail("demo_sunset_8a").unwrap();
        let neon = store.get_track_detail("demo_neon_10a").unwrap();
        assert!(sunset.loops.len() >= 2);
        assert!(neon.loops.len() >= 2);

        let loop_a = sunset.loops[0].id.clone();
        let loop_b = sunset.loops[1].id.clone();
        let loop_c = neon.loops[0].id.clone();

        // Create two packs: Pack 1 (empty) and Pack 2 (whole track demo_sunset_8a)
        let pack1 = store
            .create_sample_pack(&CreateSamplePackInput {
                name: "Live Picks".into(),
                author: Some("DJ".into()),
                description: None,
                tags: None,
                accent_color: Some("teal".into()),
                version: None,
                track_ids: vec![],
                loop_ids: vec![],
            })
            .unwrap();
        assert_eq!(pack1.loop_count, 0);
        assert_eq!(pack1.track_count, 0);

        let pack2 = store
            .create_sample_pack(&CreateSamplePackInput {
                name: "Whole Track Pack".into(),
                author: Some("DJ".into()),
                description: None,
                tags: None,
                accent_color: Some("blue".into()),
                version: None,
                track_ids: vec!["demo_sunset_8a".into()],
                loop_ids: vec![],
            })
            .unwrap();
        assert_eq!(pack2.loop_count, sunset.loops.len());
        assert!(pack2.loop_ids.contains(&loop_a));

        // Adding loop_a to pack2 must be rejected as already present (whole track covers it)
        let dup_whole = store
            .add_loops_to_sample_pack(&pack2.id, &[loop_a.clone()])
            .unwrap();
        assert!(dup_whole.added_loop_ids.is_empty());
        assert_eq!(dup_whole.already_present_loop_ids, vec![loop_a.clone()]);

        // Add loop_a and loop_c (with an intra-batch duplicate) to pack1
        std::thread::sleep(std::time::Duration::from_millis(15));
        let added = store
            .add_loops_to_sample_pack(&pack1.id, &[loop_a.clone(), loop_c.clone(), loop_a.clone()])
            .unwrap();
        assert_eq!(added.added_loop_ids, vec![loop_a.clone(), loop_c.clone()]);
        assert!(added.already_present_loop_ids.is_empty());
        assert_eq!(added.pack.loop_count, 2);
        assert_eq!(added.pack.track_count, 2);
        assert!(added.pack.track_ids.is_empty()); // not whole-track links!
        assert!(added.pack.last_added_at.is_some());

        // Re-adding loop_a to pack1 must report already present and keep count at 2
        let dup = store
            .add_loops_to_sample_pack(&pack1.id, &[loop_a.clone()])
            .unwrap();
        assert!(dup.added_loop_ids.is_empty());
        assert_eq!(dup.already_present_loop_ids, vec![loop_a.clone()]);
        assert_eq!(dup.pack.loop_count, 2);

        // Recents ordering: pack1 was just added to most recently, so it must be first
        let packs = store.list_sample_packs().unwrap();
        assert_eq!(packs[0].id, pack1.id);

        // Export pack1 and verify ONLY the 2 selected samples are exported (not all track loops!)
        let mupack_path = tmp.join("live_picks.mupack");
        export_sample_pack_to_file(&store, &src_art, &pack1.id, &mupack_path, None).unwrap();
        let manifest = inspect_sample_pack_file(&mupack_path).unwrap();
        assert_eq!(manifest.tracks.len(), 2);
        let exported_loops: usize = manifest.tracks.iter().map(|t| t.loops.len()).sum();
        assert_eq!(exported_loops, 2);

        // Removing a single sample from whole-track pack2 expands remaining loops and removes only loop_a
        let after_remove = store
            .remove_loop_from_sample_pack(&pack2.id, &loop_a)
            .unwrap();
        assert_eq!(after_remove.loop_count, sunset.loops.len() - 1);
        assert!(!after_remove.loop_ids.contains(&loop_a));
        assert!(after_remove.loop_ids.contains(&loop_b));
        assert!(after_remove.track_ids.is_empty());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn self_reimport_guard_daw_arrangement_and_artwork_ext_sanitization() {
        let tmp = std::env::temp_dir().join(format!(
            "mashedup_pack_guard_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let src_dir = tmp.join("src");
        let dst_dir = tmp.join("dst");
        let src_stems = src_dir.join("stems_cache");
        let src_art = src_dir.join("artwork_cache");
        let src_clips = src_dir.join("sample_clips");
        std::fs::create_dir_all(&src_stems).unwrap();
        std::fs::create_dir_all(&src_art).unwrap();
        std::fs::create_dir_all(&src_clips).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        let src_store = LibraryStore::open(src_dir.join("library.db")).unwrap();
        seed_demo_tracks(&src_store, &src_stems).unwrap();

        // Give demo_sunset_8a's first loop a baked clip_dir and arrangement_json
        let sunset = src_store.get_track_detail("demo_sunset_8a").unwrap();
        let lp0_id = sunset.loops[0].id.clone();
        let clip_dir = src_clips.join(&lp0_id);
        std::fs::create_dir_all(&clip_dir).unwrap();
        let src_drums = resolve_stem_file(
            Path::new(sunset.track.stems_dir.as_deref().unwrap()),
            StemType::Drums,
        )
        .unwrap();
        let src_ext = src_drums
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("wav");
        std::fs::copy(&src_drums, clip_dir.join(format!("drums.{src_ext}"))).unwrap();
        let arr_json = r#"{"version":1,"bpm":124.0,"length_beats":8.0,"snap_beats":0.25,"lanes":[],"clips":[]}"#;
        src_store
            .set_loop_arrangement(
                &lp0_id,
                Some(arr_json),
                Some(&clip_dir.to_string_lossy()),
                0.0,
                2,
                Some(124.0),
                &["drums".into()],
                None,
                None,
            )
            .unwrap();

        let pack = src_store
            .create_sample_pack(&CreateSamplePackInput {
                name: "Local Pack".into(),
                author: Some("Author".into()),
                description: None,
                tags: None,
                accent_color: None,
                version: None,
                track_ids: vec!["demo_sunset_8a".into()],
                loop_ids: vec![],
            })
            .unwrap();

        let mupack_path = tmp.join("local_pack.mupack");
        export_sample_pack_to_file(&src_store, &src_art, &pack.id, &mupack_path, None).unwrap();

        // Self-reimport guard: installing our own local pack back into src_store must fail cleanly!
        let self_res =
            install_sample_pack_from_file(&src_store, &src_stems, &src_art, &mupack_path, None);
        assert!(self_res.is_err());
        assert!(
            self_res
                .unwrap_err()
                .to_string()
                .contains("already your local pack")
        );

        // Installing onto a fresh destination store preserves arrangement_json AND baked DAW clip_dir
        let dst_store = LibraryStore::open(dst_dir.join("library.db")).unwrap();
        let dst_stems = dst_dir.join("stems_cache");
        let dst_art = dst_dir.join("artwork_cache");
        let installed =
            install_sample_pack_from_file(&dst_store, &dst_stems, &dst_art, &mupack_path, None)
                .unwrap();
        let detail = dst_store.get_track_detail(&installed.tracks[0].id).unwrap();
        let daw_lp = detail
            .loops
            .iter()
            .find(|l| l.arrangement_json.as_deref() == Some(arr_json))
            .expect("expected DAW arrangement_json to be preserved across pack roundtrip");
        assert!(
            daw_lp.clip_dir.is_some(),
            "expected DAW baked clip_dir to be extracted and linked"
        );
        assert!(resolve_stem_file(
            Path::new(daw_lp.clip_dir.as_deref().unwrap()),
            StemType::Drums
        )
        .is_ok());

        // Artwork extension sanitization whitelist
        assert_eq!(sanitize_artwork_ext("cover.png"), "png");
        assert_eq!(sanitize_artwork_ext("cover.JPG"), "jpg");
        assert_eq!(sanitize_artwork_ext("cover.jpeg"), "jpg");
        assert_eq!(sanitize_artwork_ext("cover.webp"), "webp");
        assert_eq!(sanitize_artwork_ext("cover.exe"), "jpg");
        assert_eq!(sanitize_artwork_ext("tracks/01/art.sh"), "jpg");
        assert_eq!(sanitize_artwork_ext("cover"), "jpg");

        // Stale stem cleanup leaves subdirectories intact while removing old audio stem files
        let stale_dir = tmp.join("stale_test");
        let origin_sub = stale_dir.join("origin");
        std::fs::create_dir_all(&origin_sub).unwrap();
        std::fs::write(stale_dir.join("drums.flac"), b"old").unwrap();
        std::fs::write(stale_dir.join("vocals.wav"), b"old").unwrap();
        std::fs::write(stale_dir.join("audio.mp3"), b"old").unwrap();
        std::fs::write(origin_sub.join("drums.flac"), b"keep").unwrap();
        clear_stale_stem_files(&stale_dir);
        assert!(!stale_dir.join("drums.flac").exists());
        assert!(!stale_dir.join("vocals.wav").exists());
        assert!(!stale_dir.join("audio.mp3").exists());
        assert!(origin_sub.join("drums.flac").is_file());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn resolve_hub_pack_target_and_validate_download_url_security() {
        let default_hub = "https://packs.example.com";

        assert_eq!(
            resolve_hub_pack_target(default_hub, "mashedup://install-pack/my-pack-abc123").unwrap(),
            (default_hub.to_string(), "my-pack-abc123".to_string())
        );
        assert_eq!(
            resolve_hub_pack_target(default_hub, "packs.example.com/pack/my-pack-abc123")
                .unwrap(),
            (
                "https://packs.example.com".to_string(),
                "my-pack-abc123".to_string()
            )
        );
        assert_eq!(
            extract_direct_manifest_url(
                "https://store.public.blob.vercel-storage.com/packs/my-pack-abc123/manifest.json"
            ),
            Some(
                "https://store.public.blob.vercel-storage.com/packs/my-pack-abc123/manifest.json"
                    .to_string()
            )
        );
        assert_eq!(DEFAULT_PACK_HUB_URL, "");
        assert_eq!(
            resolve_hub_pack_target(default_hub, "localhost:3090/pack/my-pack-abc123").unwrap(),
            (
                "http://localhost:3090".to_string(),
                "my-pack-abc123".to_string()
            )
        );
        assert!(resolve_hub_pack_target(default_hub, "mashedup://install-pack").is_err());

        // URL validation: allow public HTTPS
        assert!(validate_download_url(
            "https://public.blob.vercel-storage.com/packs/abc/drums.flac",
            None
        )
        .is_ok());

        // Reject arbitrary HTTP, metadata IPs, private RFC1918, loopback without matching origin, non-HTTP schemes
        assert!(validate_download_url("http://example.com/a.flac", None).is_err());
        assert!(validate_download_url("https://169.254.169.254/latest/meta-data/", None).is_err());
        assert!(validate_download_url("https://10.0.0.1/secret.flac", None).is_err());
        assert!(validate_download_url("https://192.168.1.1/secret.flac", None).is_err());
        assert!(validate_download_url("https://172.16.0.1/secret.flac", None).is_err());
        assert!(validate_download_url("https://[::1]/secret.flac", None).is_err());
        assert!(validate_download_url("http://127.0.0.1:3090/a.flac", None).is_err());
        assert!(validate_download_url("file:///etc/passwd", None).is_err());

        // Local dev hub origin explicitly allowed ONLY when host is loopback & matches exact origin
        assert!(validate_download_url(
            "http://localhost:3090/api/packs/demo",
            Some("http://localhost:3090")
        )
        .is_ok());
        assert!(validate_download_url(
            "http://localhost:9999/api/packs/demo",
            Some("http://localhost:3090")
        )
        .is_err());
        assert!(validate_download_url(
            "http://169.254.169.254/latest",
            Some("http://169.254.169.254")
        )
        .is_err());
    }

    #[test]
    fn download_url_to_file_enforces_max_bytes_and_blocks_ssrf_redirects() {
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://127.0.0.1:{}", addr.port());

        // Spawn tiny HTTP server handling 3 requests: /small, /too-big, /evil-redirect
        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                let _ = reader.read_line(&mut req_line);
                if req_line.contains(" /small ") {
                    let body = b"hello world";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(body);
                } else if req_line.contains(" /too-big ") {
                    let body = vec![b'X'; 4096];
                    let resp = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(&body);
                } else if req_line.contains(" /evil-redirect ") {
                    let resp = "HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest/meta-data/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(resp.as_bytes());
                }
            }
        });

        let tmp = std::env::temp_dir().join(format!(
            "mashedup_dl_guard_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let client = build_http_client_for_origin(Some(origin.clone())).unwrap();

        // 1. Small download succeeds
        let small_dst = tmp.join("small.bin");
        let n = download_url_to_file_with_limit(
            &client,
            &format!("{origin}/small"),
            &small_dst,
            Some(&origin),
            1024,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(n, 11);
        assert_eq!(std::fs::read(&small_dst).unwrap(), b"hello world");

        // 2. Streamed download exceeding max_bytes fails and cleans up partial file
        let big_dst = tmp.join("big.bin");
        let big_res = download_url_to_file_with_limit(
            &client,
            &format!("{origin}/too-big"),
            &big_dst,
            Some(&origin),
            512,
            &mut |_| {},
        );
        assert!(big_res.is_err());
        assert!(!big_dst.exists(), "partial file should be removed on cap overflow");

        // 3. Redirect to metadata IP is blocked by custom redirect policy
        let redir_dst = tmp.join("redir.bin");
        let redir_res = download_url_to_file_with_limit(
            &client,
            &format!("{origin}/evil-redirect"),
            &redir_dst,
            Some(&origin),
            1024,
            &mut |_| {},
        );
        assert!(redir_res.is_err());
        assert!(!redir_dst.exists());

        let _ = server.join();
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
