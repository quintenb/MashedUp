//! djay Pro-style "My Files" folder tree browsing, fast parallel audio metadata & album artwork
//! extraction/caching, and unified library track rows joined against MashedUp's SQLite DB.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::Result;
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
    /// `"ready" | "pending" | "processing" | "error" | "unimported"`
    pub analysis_status: String,
    pub loop_count: usize,
    /// True when MashedUp or djay Pro already has a beatgrid for this track.
    pub has_beatgrid: bool,
    /// Filename inside `data/artwork_cache/` (served via `mashedup-art://localhost/<artwork_key>`).
    pub artwork_key: Option<String>,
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
            if cached.file_size == size && cached.mtime_sec == mtime && art_ok {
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
        .filter(|t| !t.id.starts_with("demo_") && !t.id.starts_with("pack_"))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_artist_and_title_from_filename() {
        assert_eq!(
            fallback_title_artist_from_filename(Path::new("01 Daft Punk - One More Time.m4a")),
            ("One More Time".to_string(), Some("Daft Punk".to_string()))
        );
        assert_eq!(
            fallback_title_artist_from_filename(Path::new("07 Disco's Revenge.m4a")),
            ("Disco's Revenge".to_string(), None)
        );
    }
}
