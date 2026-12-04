//! djay Pro-style "My Files" folder tree browsing, fast parallel audio metadata & album artwork
//! extraction/caching, and unified library track rows joined against MashedUp's SQLite DB.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{anyhow, Result};
use chrono::{DateTime, Utc};
use mashedup_audio_engine::camelot::{camelot_to_musical_key, parse_key_to_camelot};
use mashedup_audio_engine::decoder::probe_audio_file;
use serde::{Deserialize, Serialize};

use crate::db::{CachedFileMeta, DjayCachedMeta, LibraryStore, TrackDto};

pub const AUDIO_EXTENSIONS: [&str; 8] = ["wav", "flac", "aiff", "aif", "mp3", "m4a", "aac", "ogg"];
const LIBRARY_FOLDERS_SETTING_KEY: &str = "library_folders_v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderNodeDto {
    pub path: String,
    pub name: String,
    pub has_children: bool,
    pub exists: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryRowDto {
    pub file_path: String,
    pub track_id: Option<String>,
    pub title: String,
    pub artist: Option<String>,
    pub duration_sec: f64,
    pub bpm: Option<f64>,
    pub camelot_key: Option<String>,
    pub musical_key: Option<String>,
    pub is_variable_bpm: bool,
    pub color: Option<String>,
    pub added_at: Option<String>,
    /// Most recent time this song or any of its samples was touched (falls back to `created_at`).
    #[serde(default)]
    pub last_touched_at: Option<String>,
    /// `"ready" | "pending" | "processing" | "error" | "unimported"`
    pub analysis_status: String,
    pub loop_count: usize,
    /// True when MashedUp or djay Pro already has a beatgrid for this track.
    pub has_beatgrid: bool,
    /// Filename inside `data/artwork_cache/` (served via `mashedup-art://localhost/<artwork_key>`).
    pub artwork_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingDto {
    pub file_path: String,
    pub file_name: String,
    pub title: String,
    /// Uppercase format label, e.g. `"WAV"` or `"FLAC"`.
    pub format: String,
    pub duration_sec: f64,
    pub file_size_bytes: u64,
    /// ISO-8601 timestamp (file created or modified time).
    pub created_at: Option<String>,
    /// True while the live recorder is actively writing to this file.
    pub is_recording: bool,
    pub track_id: Option<String>,
    /// `"ready" | "pending" | "processing" | "error" | "unimported"`
    pub analysis_status: String,
    pub loop_count: usize,
}

fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| AUDIO_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

fn is_hidden_name(name: &str) -> bool {
    name.starts_with('.')
}

fn dir_has_subfolders(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if is_hidden_name(&name.to_string_lossy()) {
            continue;
        }
        if entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false) {
            return true;
        }
    }
    false
}

fn build_folder_node(path: &Path) -> FolderNodeDto {
    let exists = path.is_dir();
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().to_string());
    let has_children = if exists { dir_has_subfolders(path) } else { false };
    FolderNodeDto {
        path: path.to_string_lossy().to_string(),
        name,
        has_children,
        exists,
    }
}

fn is_generic_system_dir(p: &Path) -> bool {
    if p.parent().is_none() {
        return true;
    }
    let s = p.to_string_lossy();
    if let Ok(home) = std::env::var("HOME") {
        let h = PathBuf::from(&home);
        if p == h
            || p == h.join("Documents")
            || p == h.join("Music")
            || p == h.join("Desktop")
            || p == Path::new("/Users")
        {
            return true;
        }
    }
    s == "/" || s == "/Users"
}

/// Bootstrap initial "My Files" root folders from existing non-demo tracks in SQLite if the user
/// hasn't customized their folder list yet.
fn bootstrap_folders_from_tracks(tracks: &[TrackDto]) -> Vec<String> {
    let mut roots: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for t in tracks {
        if t.id.starts_with("demo_") || t.id.starts_with("pack_") {
            continue;
        }
        if t.stems_dir
            .as_deref()
            .map(|sd| Path::new(&t.file_path).starts_with(Path::new(sd)))
            .unwrap_or(false)
        {
            continue;
        }
        let p = Path::new(&t.file_path);
        let Some(parent) = p.parent() else {
            continue;
        };
        if !parent.is_dir() {
            continue;
        }
        // Prefer the top music library container if parent is a nested genre/playlist subfolder
        // (e.g. `~/Documents/Sidify Music Converter/Happy House` -> `~/Documents/Sidify Music Converter`)
        let candidate = match parent.parent() {
            Some(gp) if gp.is_dir() && !is_generic_system_dir(gp) => gp,
            _ => parent,
        };
        let s = candidate.to_string_lossy().to_string();
        if seen.insert(s.clone()) {
            roots.push(s);
        }
    }

    roots.sort_by_key(|a| a.to_ascii_lowercase());
    roots
}

pub fn list_library_folders(store: &LibraryStore) -> Result<Vec<FolderNodeDto>> {
    let saved_opt: Option<Vec<String>> = store
        .get_setting(LIBRARY_FOLDERS_SETTING_KEY)
        .and_then(|s| serde_json::from_str(&s).ok());

    let paths = match saved_opt {
        Some(list) => list,
        None => {
            let tracks = store.list_tracks().unwrap_or_default();
            let bootstrapped = bootstrap_folders_from_tracks(&tracks);
            if !bootstrapped.is_empty() {
                if let Ok(json) = serde_json::to_string(&bootstrapped) {
                    let _ = store.set_setting(LIBRARY_FOLDERS_SETTING_KEY, &json);
                }
            }
            bootstrapped
        }
    };

    Ok(paths
        .into_iter()
        .map(|p| build_folder_node(Path::new(&p)))
        .collect())
}

pub fn add_library_folder(store: &LibraryStore, folder_path: &str) -> Result<Vec<FolderNodeDto>> {
    let trimmed = folder_path.trim();
    if trimmed.is_empty() {
        return list_library_folders(store);
    }
    let normalized = PathBuf::from(trimmed)
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(trimmed))
        .to_string_lossy()
        .to_string();

    let mut current: Vec<String> = store
        .get_setting(LIBRARY_FOLDERS_SETTING_KEY)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| {
            let tracks = store.list_tracks().unwrap_or_default();
            bootstrap_folders_from_tracks(&tracks)
        });

    if !current.iter().any(|p| p == &normalized) {
        current.push(normalized);
        let json = serde_json::to_string(&current)?;
        store.set_setting(LIBRARY_FOLDERS_SETTING_KEY, &json)?;
    }

    list_library_folders(store)
}

pub fn remove_library_folder(store: &LibraryStore, folder_path: &str) -> Result<Vec<FolderNodeDto>> {
    let mut current: Vec<String> = store
        .get_setting(LIBRARY_FOLDERS_SETTING_KEY)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    current.retain(|p| p != folder_path);
    let json = serde_json::to_string(&current)?;
    store.set_setting(LIBRARY_FOLDERS_SETTING_KEY, &json)?;
    list_library_folders(store)
}

pub fn list_subfolders(dir_path: &str) -> Result<Vec<FolderNodeDto>> {
    let dir = Path::new(dir_path);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if is_hidden_name(&name.to_string_lossy()) {
                continue;
            }
            if entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false) {
                out.push(build_folder_node(&entry.path()));
            }
        }
    }
    out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    Ok(out)
}

fn collect_audio_files(dir: &Path, recursive: bool, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        if is_hidden_name(&name.to_string_lossy()) {
            continue;
        }
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_file() && is_audio_file(&path) {
            out.push(path);
        } else if ft.is_dir() && recursive {
            subdirs.push(path);
        }
    }
    if recursive {
        subdirs.sort();
        for sd in subdirs {
            collect_audio_files(&sd, true, depth + 1, out);
        }
    }
}

fn fnv1a_64_hex(s: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

fn mime_to_ext(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/webp" => "webp",
        _ => "jpg",
    }
}

/// Strip leading track number prefixes like `"01 "` or `"07 "` and split `"Artist - Title"` filenames.
fn fallback_title_artist_from_filename(path: &Path) -> (String, Option<String>) {
    let raw_stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "Untitled".to_string());

    // Strip leading "01 ", "02. ", "07 - " track numbers
    let mut s = raw_stem.trim();
    let bytes = s.as_bytes();
    let mut digits = 0usize;
    while digits < bytes.len() && digits < 3 && bytes[digits].is_ascii_digit() {
        digits += 1;
    }
    if digits > 0 && digits < bytes.len() {
        let rest = &s[digits..];
        if rest.starts_with(' ') || rest.starts_with('.') || rest.starts_with('_') {
            let trimmed_rest = rest.trim_start_matches([' ', '.', '_', '-']);
            if !trimmed_rest.is_empty() {
                s = trimmed_rest;
            }
        }
    }

    if let Some((left, right)) = s.split_once(" - ") {
        let artist = left.trim();
        let title = right.trim();
        if !artist.is_empty() && !title.is_empty() {
            return (title.to_string(), Some(artist.to_string()));
        }
    }

    (s.to_string(), None)
}

fn file_stat_info(path: &Path) -> (u64, u64, Option<String>) {
    let Ok(meta) = std::fs::metadata(path) else {
        return (0, 0, None);
    };
    let size = meta.len();
    let mtime_sec = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let added_sys = meta.created().ok().or_else(|| meta.modified().ok());
    let added_iso = added_sys.map(|st| {
        let dt: DateTime<Utc> = st.into();
        dt.to_rfc3339()
    });
    (size, mtime_sec, added_iso)
}

fn probe_and_cache_file(
    path: &Path,
    file_size: u64,
    mtime_sec: u64,
    added_at: Option<String>,
    artwork_cache_dir: &Path,
) -> CachedFileMeta {
    let path_str = path.to_string_lossy().to_string();
    let probe = probe_audio_file(path, true).ok();

    let mut has_artwork = false;
    let mut artwork_key: Option<String> = None;

    if let Some(ref p) = probe {
        if let Some((ref mime, ref bytes)) = p.artwork {
            if !bytes.is_empty() {
                let ext = mime_to_ext(mime);
                let key = format!("{}_{}.{}", fnv1a_64_hex(&path_str), mtime_sec, ext);
                let out_path = artwork_cache_dir.join(&key);
                if out_path.is_file() || std::fs::write(&out_path, bytes).is_ok() {
                    has_artwork = true;
                    artwork_key = Some(key);
                }
            }
        }
    }

    let (title, artist, duration_sec, tag_bpm, tag_key) = match probe {
        Some(p) => (p.title, p.artist, p.duration_sec, p.bpm, p.key),
        None => (None, None, 0.0, None, None),
    };

    CachedFileMeta {
        file_path: path_str,
        file_size,
        mtime_sec,
        title,
        artist,
        duration_sec,
        tag_bpm,
        tag_key,
        has_artwork,
        artwork_key,
        added_at,
    }
}

fn build_row_from_parts(
    path: &Path,
    meta: Option<&CachedFileMeta>,
    db_track: Option<&TrackDto>,
    djay_meta: Option<&DjayCachedMeta>,
    color: Option<String>,
) -> LibraryRowDto {
    let path_str = path.to_string_lossy().to_string();
    let (fallback_title, fallback_artist) = fallback_title_artist_from_filename(path);

    let title = db_track
        .map(|t| t.title.clone())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| meta.and_then(|m| m.title.clone()).filter(|s| !s.trim().is_empty()))
        .unwrap_or(fallback_title);

    let artist = db_track
        .and_then(|t| t.artist.clone())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| meta.and_then(|m| m.artist.clone()).filter(|s| !s.trim().is_empty()))
        .or(fallback_artist);

    let duration_sec = db_track
        .map(|t| t.duration_sec)
        .filter(|&d| d > 0.0)
        .or_else(|| meta.map(|m| m.duration_sec).filter(|&d| d > 0.0))
        .unwrap_or(0.0);

    let bpm = db_track
        .and_then(|t| t.avg_bpm)
        .or_else(|| djay_meta.and_then(|d| d.avg_bpm))
        .or_else(|| meta.and_then(|m| m.tag_bpm));

    let camelot_key = db_track
        .and_then(|t| t.camelot_key.clone())
        .or_else(|| djay_meta.and_then(|d| d.camelot_key.clone()))
        .or_else(|| meta.and_then(|m| m.tag_key.as_deref()).and_then(parse_key_to_camelot));

    let musical_key = db_track
        .and_then(|t| t.musical_key.clone())
        .or_else(|| djay_meta.and_then(|d| d.musical_key.clone()))
        .or_else(|| {
            camelot_key
                .as_deref()
                .and_then(camelot_to_musical_key)
                .map(str::to_string)
        });

    let added_at = meta
        .and_then(|m| m.added_at.clone())
        .or_else(|| db_track.and_then(|t| t.created_at.clone()));

    let last_touched_at = db_track
        .and_then(|t| t.last_touched_at.clone().or_else(|| t.created_at.clone()));

    let artwork_key = meta.and_then(|m| {
        if m.has_artwork {
            m.artwork_key.clone()
        } else {
            None
        }
    });

    let is_variable_bpm = db_track
        .map(|t| t.is_variable_bpm)
        .unwrap_or(false)
        || djay_meta.map(|d| d.is_variable_bpm).unwrap_or(false);

    let has_beatgrid = db_track
        .map(|t| t.analysis_status == "ready" || t.avg_bpm.is_some())
        .unwrap_or(false)
        || djay_meta.map(|d| d.num_beats >= 2).unwrap_or(false);

    LibraryRowDto {
        file_path: path_str,
        track_id: db_track.map(|t| t.id.clone()),
        title,
        artist,
        duration_sec,
        bpm,
        camelot_key,
        musical_key,
        is_variable_bpm,
        color,
        added_at,
        last_touched_at,
        analysis_status: db_track
            .map(|t| t.analysis_status.clone())
            .unwrap_or_else(|| "unimported".to_string()),
        loop_count: db_track.map(|t| t.loop_count).unwrap_or(0),
        has_beatgrid,
        artwork_key,
    }
}

fn list_existing_artwork_files(artwork_cache_dir: &Path) -> HashSet<String> {
    let mut existing = HashSet::new();
    if let Ok(entries) = std::fs::read_dir(artwork_cache_dir) {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                existing.insert(name.to_string());
            }
        }
    }
    existing
}

fn ensure_file_metas_cached(
    store: &LibraryStore,
    artwork_cache_dir: &Path,
    paths: &[PathBuf],
) -> HashMap<String, CachedFileMeta> {
    let _ = std::fs::create_dir_all(artwork_cache_dir);
    let existing = store.get_all_cached_file_metas();
    let existing_artworks = list_existing_artwork_files(artwork_cache_dir);

    let mut result: HashMap<String, CachedFileMeta> = HashMap::with_capacity(paths.len());
    let mut to_probe: Vec<(PathBuf, u64, u64, Option<String>)> = Vec::new();

    for p in paths {
        let p_str = p.to_string_lossy().to_string();
        let (size, mtime, added_at) = file_stat_info(p);
        if size == 0 && mtime == 0 {
            continue;
        }
        if let Some(cached) = existing.get(&p_str) {
            let art_ok = !cached.has_artwork
                || cached
                    .artwork_key
                    .as_deref()
                    .map(|k| existing_artworks.contains(k))
                    .unwrap_or(false);
            if cached.file_size == size
                && cached.mtime_sec == mtime
                && art_ok
                && cached.duration_sec > 0.0
            {
                result.insert(p_str, cached.clone());
                continue;
            }
        }
        to_probe.push((p.clone(), size, mtime, added_at));
    }

    if !to_probe.is_empty() {
        let n_threads = to_probe.len().min(6);
        let chunk_size = to_probe.len().div_ceil(n_threads);
        let probed: Vec<CachedFileMeta> = std::thread::scope(|s| {
            let mut handles = Vec::new();
            for chunk in to_probe.chunks(chunk_size) {
                handles.push(s.spawn(move || {
                    chunk
                        .iter()
                        .map(|(p, sz, mt, added)| {
                            probe_and_cache_file(p, *sz, *mt, added.clone(), artwork_cache_dir)
                        })
                        .collect::<Vec<_>>()
                }));
            }
            let mut merged = Vec::with_capacity(to_probe.len());
            for h in handles {
                if let Ok(v) = h.join() {
                    merged.extend(v);
                }
            }
            merged
        });

        let _ = store.put_cached_file_metas_batch(&probed);
        for m in probed {
            result.insert(m.file_path.clone(), m);
        }
    }

    result
}

/// Build a fast path + basename lookup map over `djay_file_cache` rows (handling symlinks & NFD/NFC filenames).
fn build_djay_lookup(
    store: &LibraryStore,
) -> (HashMap<String, DjayCachedMeta>, HashMap<String, DjayCachedMeta>) {
    let raw = store.get_all_djay_file_cache();
    let mut by_path = HashMap::with_capacity(raw.len() * 2);
    let mut by_basename: HashMap<String, Option<DjayCachedMeta>> = HashMap::new();

    for (fp, meta) in raw {
        if let Some(name) = Path::new(&fp).file_name().and_then(|s| s.to_str()) {
            let key = name.to_ascii_lowercase();
            by_basename
                .entry(key)
                .and_modify(|slot| {
                    // Only allow basename fallback when unique or same BPM/key
                    if let Some(existing) = slot {
                        if existing.camelot_key != meta.camelot_key {
                            *slot = None;
                        }
                    }
                })
                .or_insert_with(|| Some(meta.clone()));
        }
        by_path.insert(fp, meta);
    }

    let unique_basenames = by_basename
        .into_iter()
        .filter_map(|(k, v)| v.map(|m| (k, m)))
        .collect();
    (by_path, unique_basenames)
}

fn find_djay_meta<'a>(
    p: &Path,
    p_str: &str,
    canon_str: Option<&str>,
    by_path: &'a HashMap<String, DjayCachedMeta>,
    by_basename: &'a HashMap<String, DjayCachedMeta>,
) -> Option<&'a DjayCachedMeta> {
    if let Some(hit) = by_path.get(p_str) {
        return Some(hit);
    }
    if let Some(c_str) = canon_str {
        if let Some(hit) = by_path.get(c_str) {
            return Some(hit);
        }
    }
    p.file_name()
        .and_then(|s| s.to_str())
        .and_then(|name| by_basename.get(&name.to_ascii_lowercase()))
}

/// Scan a folder from "My Files" and return rich djay Pro-style track rows joined with MashedUp DB & djay cache.
pub fn scan_folder_tracks(
    store: &LibraryStore,
    artwork_cache_dir: &Path,
    folder_path: &str,
    recursive: bool,
) -> Result<Vec<LibraryRowDto>> {
    let dir = Path::new(folder_path);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }

    let mut files = Vec::new();
    collect_audio_files(dir, recursive, 0, &mut files);
    files.sort();

    let metas = ensure_file_metas_cached(store, artwork_cache_dir, &files);
    let tracks_vec = store.list_tracks().unwrap_or_default();
    let mut tracks_by_path: HashMap<String, TrackDto> = HashMap::with_capacity(tracks_vec.len() * 2);
    let mut track_basenames: HashSet<String> = HashSet::with_capacity(tracks_vec.len());
    for t in tracks_vec {
        if let Some(name) = Path::new(&t.file_path).file_name().and_then(|s| s.to_str()) {
            track_basenames.insert(name.to_ascii_lowercase());
        }
        tracks_by_path.insert(t.file_path.clone(), t.clone());
        if let Ok(canon) = Path::new(&t.file_path).canonicalize() {
            tracks_by_path.insert(canon.to_string_lossy().to_string(), t);
        }
    }
    let (djay_by_path, djay_by_base) = build_djay_lookup(store);
    let colors = store.get_all_track_colors();

    // Canonicalize the scanned root once instead of calling realpath() per file (saves thousands of syscalls).
    let canon_root_prefix: Option<PathBuf> = dir.canonicalize().ok().filter(|c| c != dir);

    let mut rows: Vec<LibraryRowDto> = files
        .iter()
        .map(|p| {
            let p_str = p.to_string_lossy().to_string();
            let canon_str: Option<String> = canon_root_prefix.as_ref().and_then(|c_root| {
                p.strip_prefix(dir)
                    .ok()
                    .map(|rel| c_root.join(rel).to_string_lossy().to_string())
            });
            let db_track = tracks_by_path
                .get(&p_str)
                .or_else(|| canon_str.as_deref().and_then(|c| tracks_by_path.get(c)))
                .or_else(|| {
                    let has_matching_name = p
                        .file_name()
                        .and_then(|s| s.to_str())
                        .map(|n| track_basenames.contains(&n.to_ascii_lowercase()))
                        .unwrap_or(false);
                    if !has_matching_name {
                        return None;
                    }
                    p.canonicalize()
                        .ok()
                        .and_then(|c| tracks_by_path.get(&c.to_string_lossy().to_string()))
                });
            let djay_meta = find_djay_meta(
                p,
                &p_str,
                canon_str.as_deref(),
                &djay_by_path,
                &djay_by_base,
            );
            let color = colors.get(&p_str).cloned();
            build_row_from_parts(p, metas.get(&p_str), db_track, djay_meta, color)
        })
        .collect();

    rows.sort_by(|a, b| a.title.to_ascii_lowercase().cmp(&b.title.to_ascii_lowercase()));
    Ok(rows)
}

/// Ensure any non-demo tracks missing from `file_meta_cache` have their artwork & artist probed once.
pub fn ensure_tracks_artwork_cached(
    store: &LibraryStore,
    artwork_cache_dir: &Path,
    tracks: &mut [TrackDto],
) {
    let existing = store.get_all_cached_file_metas();
    let missing_paths: Vec<PathBuf> = tracks
        .iter()
        .filter(|t| !t.id.starts_with("demo_"))
        .filter(|t| {
            match existing.get(&t.file_path) {
                None => true,
                Some(cached) => {
                    cached.has_artwork
                        && cached
                            .artwork_key
                            .as_deref()
                            .map(|k| !artwork_cache_dir.join(k).is_file())
                            .unwrap_or(true)
                }
            }
        })
        .map(|t| PathBuf::from(&t.file_path))
        .filter(|p| p.is_file())
        .collect();

    if missing_paths.is_empty() {
        return;
    }

    let metas = ensure_file_metas_cached(store, artwork_cache_dir, &missing_paths);
    for t in tracks.iter_mut() {
        if let Some(m) = metas.get(&t.file_path) {
            if t.artwork_key.is_none() && m.has_artwork {
                t.artwork_key = m.artwork_key.clone();
            }
            if t.artist.as_deref().map(str::trim).unwrap_or("").is_empty() {
                if let Some(ref artist) = m.artist {
                    if !artist.trim().is_empty() {
                        t.artist = Some(artist.clone());
                    }
                }
            }
        }
    }
}

/// Return all tracks stored in MashedUp's SQLite DB enriched with album artwork, djay cache, color tags, and file metadata.
pub fn list_library_rows(
    store: &LibraryStore,
    artwork_cache_dir: &Path,
) -> Result<Vec<LibraryRowDto>> {
    let tracks = store.list_tracks()?;
    build_rows_for_tracks(store, artwork_cache_dir, &tracks)
}

/// Return up to `limit` most recently touched tracks (newest first), enriched with album artwork,
/// djay cache, color tags, and file metadata.
pub fn list_recent_library_rows(
    store: &LibraryStore,
    artwork_cache_dir: &Path,
    limit: usize,
) -> Result<Vec<LibraryRowDto>> {
    let tracks = store.list_recent_tracks(limit)?;
    build_rows_for_tracks(store, artwork_cache_dir, &tracks)
}

/// Return tracks belonging to a specific Sample Pack in pack order, enriched with artwork & color tags.
pub fn list_pack_library_rows(
    store: &LibraryStore,
    artwork_cache_dir: &Path,
    pack_id: &str,
) -> Result<Vec<LibraryRowDto>> {
    let pack = store.get_sample_pack(pack_id)?;
    build_rows_for_tracks(store, artwork_cache_dir, &pack.tracks)
}

fn build_rows_for_tracks(
    store: &LibraryStore,
    artwork_cache_dir: &Path,
    tracks: &[TrackDto],
) -> Result<Vec<LibraryRowDto>> {
    let existing_paths: Vec<PathBuf> = tracks
        .iter()
        .filter(|t| {
            !t.id.starts_with("demo_") && !t.id.starts_with("pack_") && !t.id.starts_with("set_")
        })
        .map(|t| PathBuf::from(&t.file_path))
        .filter(|p| p.is_file())
        .collect();

    let mut metas = ensure_file_metas_cached(store, artwork_cache_dir, &existing_paths);
    let cached_all = store.get_all_cached_file_metas();
    for t in tracks {
        if !metas.contains_key(&t.file_path) {
            if let Some(m) = cached_all.get(&t.file_path) {
                metas.insert(t.file_path.clone(), m.clone());
            }
        }
    }
    let (djay_by_path, djay_by_base) = build_djay_lookup(store);
    let colors = store.get_all_track_colors();

    let rows = tracks
        .iter()
        .map(|t| {
            let p = Path::new(&t.file_path);
            let canon_str = p
                .canonicalize()
                .ok()
                .map(|c| c.to_string_lossy().to_string());
            let djay_meta = find_djay_meta(
                p,
                &t.file_path,
                canon_str.as_deref(),
                &djay_by_path,
                &djay_by_base,
            );
            let color = colors.get(&t.file_path).cloned();
            build_row_from_parts(p, metas.get(&t.file_path), Some(t), djay_meta, color)
        })
        .collect();

    Ok(rows)
}

fn format_from_path(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_uppercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "AUDIO".to_string())
}

fn title_from_recording_path(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Untitled Recording".to_string())
}

fn file_name_from_path(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| path.to_string_lossy().to_string())
}

fn validate_recording_path(recordings_dir: &Path, file_path: &str) -> Result<PathBuf> {
    let canon_dir = recordings_dir
        .canonicalize()
        .map_err(|_| anyhow!("Recordings folder not found"))?;
    let candidate = PathBuf::from(file_path);
    let canon_file = candidate
        .canonicalize()
        .map_err(|_| anyhow!("Recording file not found"))?;
    if !canon_file.starts_with(&canon_dir) {
        return Err(anyhow!("File is outside the recordings folder"));
    }
    if !canon_file.is_file() {
        return Err(anyhow!("Recording path is not a file"));
    }
    Ok(canon_file)
}

fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

/// List all audio recordings saved in `recordings_dir`, newest first, enriched with duration,
/// file size, live recording state, and MashedUp DB analysis status if already prepared.
pub fn list_recordings(
    store: &LibraryStore,
    artwork_cache_dir: &Path,
    recordings_dir: &Path,
    active_recording: Option<(&str, f64)>,
) -> Result<Vec<RecordingDto>> {
    let _ = std::fs::create_dir_all(recordings_dir);
    let mut files = Vec::new();
    collect_audio_files(recordings_dir, true, 0, &mut files);

    let active_path_opt = active_recording.map(|(p, _)| PathBuf::from(p));
    let active_sec = active_recording.map(|(_, s)| s).unwrap_or(0.0);

    // Probe only finalized recordings so we never cache a 0-duration header for an active WAV write.
    let probe_files: Vec<PathBuf> = files
        .iter()
        .filter(|p| {
            active_path_opt
                .as_deref()
                .map(|ap| !same_path(p, ap))
                .unwrap_or(true)
        })
        .cloned()
        .collect();
    let metas = ensure_file_metas_cached(store, artwork_cache_dir, &probe_files);

    let tracks_vec = store.list_tracks().unwrap_or_default();
    let mut tracks_by_path: HashMap<String, TrackDto> = HashMap::with_capacity(tracks_vec.len() * 2);
    for t in tracks_vec {
        tracks_by_path.insert(t.file_path.clone(), t.clone());
        if let Ok(canon) = Path::new(&t.file_path).canonicalize() {
            tracks_by_path.insert(canon.to_string_lossy().to_string(), t);
        }
    }

    let mut items: Vec<(u64, RecordingDto)> = Vec::with_capacity(files.len() + 1);
    let mut active_seen = false;

    for p in &files {
        let p_str = p.to_string_lossy().to_string();
        let (size, mtime_sec, added_at) = file_stat_info(p);
        let is_active = active_path_opt
            .as_deref()
            .map(|ap| same_path(p, ap))
            .unwrap_or(false);
        if is_active {
            active_seen = true;
        }

        let cached_meta = if is_active { None } else { metas.get(&p_str) };
        let db_track = tracks_by_path.get(&p_str).or_else(|| {
            p.canonicalize()
                .ok()
                .and_then(|c| tracks_by_path.get(&c.to_string_lossy().to_string()))
        });

        let duration_sec = if is_active {
            active_sec
        } else {
            cached_meta
                .map(|m| m.duration_sec)
                .filter(|&d| d > 0.0)
                .or_else(|| db_track.map(|t| t.duration_sec).filter(|&d| d > 0.0))
                .unwrap_or(0.0)
        };

        let created_at = added_at
            .or_else(|| cached_meta.and_then(|m| m.added_at.clone()))
            .or_else(|| db_track.and_then(|t| t.created_at.clone()));

        items.push((
            mtime_sec,
            RecordingDto {
                file_path: p_str,
                file_name: file_name_from_path(p),
                title: title_from_recording_path(p),
                format: format_from_path(p),
                duration_sec,
                file_size_bytes: size,
                created_at,
                is_recording: is_active,
                track_id: db_track.map(|t| t.id.clone()),
                analysis_status: db_track
                    .map(|t| t.analysis_status.clone())
                    .unwrap_or_else(|| "unimported".to_string()),
                loop_count: db_track.map(|t| t.loop_count).unwrap_or(0),
            },
        ));
    }

    // Include in-progress FLAC recordings (written to disk only when stopped) at the top.
    if let Some((active_str, elapsed)) = active_recording {
        if !active_seen {
            let p = Path::new(active_str);
            items.push((
                u64::MAX,
                RecordingDto {
                    file_path: active_str.to_string(),
                    file_name: file_name_from_path(p),
                    title: title_from_recording_path(p),
                    format: format_from_path(p),
                    duration_sec: elapsed,
                    file_size_bytes: 0,
                    created_at: Some(Utc::now().to_rfc3339()),
                    is_recording: true,
                    track_id: None,
                    analysis_status: "unimported".to_string(),
                    loop_count: 0,
                },
            ));
        }
    }

    // Active recording first, then newest modified timestamp first, then name descending.
    items.sort_by(|(mt_a, a), (mt_b, b)| {
        b.is_recording
            .cmp(&a.is_recording)
            .then_with(|| mt_b.cmp(mt_a))
            .then_with(|| b.file_name.to_ascii_lowercase().cmp(&a.file_name.to_ascii_lowercase()))
    });

    Ok(items.into_iter().map(|(_, dto)| dto).collect())
}

/// Rename a recording inside `recordings_dir`, preserving its audio file extension.
pub fn rename_recording(
    store: &LibraryStore,
    artwork_cache_dir: &Path,
    recordings_dir: &Path,
    file_path: &str,
    new_name: &str,
    active_recording_path: Option<&str>,
) -> Result<RecordingDto> {
    let canon_old = validate_recording_path(recordings_dir, file_path)?;
    if let Some(active) = active_recording_path {
        if same_path(&canon_old, Path::new(active)) {
            return Err(anyhow!("Cannot rename a recording while it is still active"));
        }
    }

    let trimmed = new_name.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("Recording name cannot be empty"));
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains('\0') || trimmed == "." || trimmed == ".." || trimmed.contains("..") {
        return Err(anyhow!("Recording name contains invalid characters"));
    }

    let orig_ext = canon_old
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_string();

    // Strip matching trailing extension if the user typed it, then re-attach original extension.
    let clean_stem = if !orig_ext.is_empty() {
        let suffix = format!(".{orig_ext}");
        if trimmed.len() > suffix.len()
            && trimmed[trimmed.len() - suffix.len()..].eq_ignore_ascii_case(&suffix)
        {
            trimmed[..trimmed.len() - suffix.len()].trim()
        } else {
            trimmed
        }
    } else {
        trimmed
    };

    if clean_stem.is_empty() {
        return Err(anyhow!("Recording name cannot be empty"));
    }

    let new_file_name = if orig_ext.is_empty() {
        clean_stem.to_string()
    } else {
        format!("{clean_stem}.{orig_ext}")
    };

    let parent = canon_old
        .parent()
        .ok_or_else(|| anyhow!("Invalid recording path"))?;
    let target_path = parent.join(&new_file_name);

    if target_path != canon_old {
        if target_path.exists() {
            return Err(anyhow!("A recording named \"{new_file_name}\" already exists"));
        }
        std::fs::rename(&canon_old, &target_path)?;
        let old_str = canon_old.to_string_lossy().to_string();
        let new_str = target_path.to_string_lossy().to_string();
        let _ = store.rename_file_path_records(file_path, &new_str, clean_stem);
        if old_str != file_path {
            let _ = store.rename_file_path_records(&old_str, &new_str, clean_stem);
        }
    }

    let list = list_recordings(store, artwork_cache_dir, recordings_dir, None)?;
    list.into_iter()
        .find(|r| same_path(Path::new(&r.file_path), &target_path))
        .ok_or_else(|| anyhow!("Renamed recording could not be reloaded"))
}

/// Permanently delete a recording inside `recordings_dir`.
pub fn delete_recording(
    store: &LibraryStore,
    recordings_dir: &Path,
    file_path: &str,
    active_recording_path: Option<&str>,
) -> Result<()> {
    let canon = validate_recording_path(recordings_dir, file_path)?;
    if let Some(active) = active_recording_path {
        if same_path(&canon, Path::new(active)) {
            return Err(anyhow!("Cannot delete a recording while it is still active"));
        }
    }

    std::fs::remove_file(&canon)?;
    let canon_str = canon.to_string_lossy().to_string();
    let _ = store.delete_file_path_records(file_path);
    if canon_str != file_path {
        let _ = store.delete_file_path_records(&canon_str);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_artist_and_title_from_filename() {
        assert_eq!(
            fallback_title_artist_from_filename(Path::new("01 Demo Artist - Midnight Groove.m4a")),
            ("Midnight Groove".to_string(), Some("Demo Artist".to_string()))
        );
        assert_eq!(
            fallback_title_artist_from_filename(Path::new("07 Disco's Revenge.m4a")),
            ("Disco's Revenge".to_string(), None)
        );
    }

    #[test]
    fn lists_renames_and_deletes_recordings_safely() {
        let tmp = std::env::temp_dir().join(format!("mashedup_rec_lib_test_{}", uuid::Uuid::new_v4()));
        let rec_dir = tmp.join("recordings");
        let art_dir = tmp.join("artwork");
        std::fs::create_dir_all(&rec_dir).unwrap();
        std::fs::create_dir_all(&art_dir).unwrap();

        let store = LibraryStore::open(tmp.join("test.db")).unwrap();

        // Create a real tiny WAV file so probing succeeds with non-zero duration.
        let wav_path = rec_dir.join("mashedup_set_20261129_210440.wav");
        {
            let spec = hound::WavSpec {
                channels: 2,
                sample_rate: 44100,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut w = hound::WavWriter::create(&wav_path, spec).unwrap();
            for _ in 0..44100 {
                w.write_sample(0i16).unwrap();
                w.write_sample(0i16).unwrap();
            }
            w.finalize().unwrap();
        }

        let listed = list_recordings(&store, &art_dir, &rec_dir, None).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].title, "mashedup_set_20261129_210440");
        assert_eq!(listed[0].format, "WAV");
        assert!((listed[0].duration_sec - 1.0).abs() < 0.05);
        assert!(!listed[0].is_recording);

        // Reject path traversal on rename
        assert!(rename_recording(
            &store,
            &art_dir,
            &rec_dir,
            &listed[0].file_path,
            "../escape",
            None
        )
        .is_err());

        // Rename cleanly preserving extension
        let renamed = rename_recording(
            &store,
            &art_dir,
            &rec_dir,
            &listed[0].file_path,
            "Friday Warmup Set",
            None,
        )
        .unwrap();
        assert_eq!(renamed.file_name, "Friday Warmup Set.wav");
        assert_eq!(renamed.title, "Friday Warmup Set");
        assert!(Path::new(&renamed.file_path).is_file());

        // Delete recording
        delete_recording(&store, &rec_dir, &renamed.file_path, None).unwrap();
        assert!(list_recordings(&store, &art_dir, &rec_dir, None)
            .unwrap()
            .is_empty());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
