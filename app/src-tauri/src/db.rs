//! SQLite persistence layer shared with the Phase 1 Python `ingest-worker`.
//!
//! Uses the exact `tracks`, `beatgrids`, `loops`, `loops_fts` (FTS5), and `mashup_sets`
//! schema from `docs/architecture-and-plan.md`, plus `app_settings` for audio/MIDI/F1 prefs.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{anyhow, Context, Result};
use chrono::Utc;
use mashedup_audio_engine::camelot::{is_camelot_adjacent, semitone_distance};
use mashedup_audio_engine::types::{
    canonicalize_active_stems, default_stop_fx_beats, default_stop_fx_decay, BeatGridData,
    LoopSlotMeta, SamplePlayMode, StemType, StopFxKind, WarpMode,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

const SCHEMA_SQL: &str = r#"
PRAGMA foreign_keys = ON;
PRAGMA journal_mode = WAL;
PRAGMA busy_timeout = 5000;
PRAGMA synchronous = NORMAL;
PRAGMA temp_store = MEMORY;

CREATE TABLE IF NOT EXISTS tracks (
    id TEXT PRIMARY KEY,
    file_path TEXT NOT NULL UNIQUE,
    title TEXT,
    artist TEXT,
    duration_sec REAL,
    avg_bpm REAL,
    musical_key TEXT,
    camelot_key TEXT,
    is_variable_bpm INTEGER DEFAULT 0,
    integrated_lufs REAL,
    stems_dir TEXT,
    analysis_status TEXT DEFAULT 'pending',
    created_at TEXT,
    last_touched_at TEXT
);

CREATE TABLE IF NOT EXISTS beatgrids (
    track_id TEXT PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
    beat_times_json TEXT NOT NULL,
    downbeat_indices_json TEXT NOT NULL,
    sections_json TEXT
);

CREATE TABLE IF NOT EXISTS loops (
    id TEXT PRIMARY KEY,
    track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    stem_type TEXT NOT NULL,
    slot_order INTEGER NOT NULL,
    label TEXT NOT NULL,
    lyrics_text TEXT,
    start_beat INTEGER NOT NULL,
    end_beat INTEGER NOT NULL,
    bar_count INTEGER NOT NULL,
    pickup_ms REAL DEFAULT 0.0,
    energy_score REAL NOT NULL,
    seam_score REAL NOT NULL,
    warp_mode TEXT DEFAULT 'beat_lock',
    is_pinned INTEGER DEFAULT 0,
    is_hidden INTEGER DEFAULT 0,
    active_stems_json TEXT,
    section_index INTEGER,
    bpm_override REAL,
    camelot_override TEXT,
    musical_key_override TEXT,
    key_sync INTEGER DEFAULT 1,
    play_mode TEXT DEFAULT 'loop',
    quantize_oneshot INTEGER DEFAULT 0,
    warp_enabled INTEGER DEFAULT 1,
    start_sec REAL,
    end_sec REAL,
    color TEXT,
    audio_file_path TEXT,
    prep_slot INTEGER,
    stop_fx TEXT DEFAULT 'none',
    stop_fx_beats REAL DEFAULT 0.75,
    stop_fx_decay REAL DEFAULT 0.62,
    intro_beats REAL DEFAULT 0.0,
    outro_beats REAL DEFAULT 0.0,
    clip_dir TEXT,
    clip_offset_sec REAL DEFAULT 0.0
);

CREATE INDEX IF NOT EXISTS idx_loops_track_stem_slot
    ON loops(track_id, stem_type, slot_order);

CREATE VIRTUAL TABLE IF NOT EXISTS loops_fts USING fts5(
    loop_id UNINDEXED,
    track_id UNINDEXED,
    label,
    lyrics_text,
    content='loops',
    content_rowid='rowid',
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS loops_ai AFTER INSERT ON loops BEGIN
    INSERT INTO loops_fts(rowid, loop_id, track_id, label, lyrics_text)
    VALUES (new.rowid, new.id, new.track_id, new.label, COALESCE(new.lyrics_text, ''));
END;

CREATE TRIGGER IF NOT EXISTS loops_ad AFTER DELETE ON loops BEGIN
    INSERT INTO loops_fts(loops_fts, rowid, loop_id, track_id, label, lyrics_text)
    VALUES ('delete', old.rowid, old.id, old.track_id, old.label, COALESCE(old.lyrics_text, ''));
END;

CREATE TRIGGER IF NOT EXISTS loops_au AFTER UPDATE ON loops BEGIN
    INSERT INTO loops_fts(loops_fts, rowid, loop_id, track_id, label, lyrics_text)
    VALUES ('delete', old.rowid, old.id, old.track_id, old.label, COALESCE(old.lyrics_text, ''));
    INSERT INTO loops_fts(rowid, loop_id, track_id, label, lyrics_text)
    VALUES (new.rowid, new.id, new.track_id, new.label, COALESCE(new.lyrics_text, ''));
END;

CREATE TABLE IF NOT EXISTS mashup_sets (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    master_bpm REAL,
    master_camelot TEXT,
    decks_state_json TEXT NOT NULL,
    scenes_json TEXT NOT NULL,
    updated_at TEXT
);

CREATE TABLE IF NOT EXISTS app_settings (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS waveform_cache (
    track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    bins INTEGER NOT NULL,
    fingerprint TEXT NOT NULL,
    duration_sec REAL NOT NULL,
    drums_json TEXT NOT NULL,
    instrumental_json TEXT NOT NULL,
    vocals_json TEXT NOT NULL,
    PRIMARY KEY (track_id, bins)
);

CREATE TABLE IF NOT EXISTS file_meta_cache (
    file_path TEXT PRIMARY KEY,
    file_size INTEGER NOT NULL,
    mtime_sec INTEGER NOT NULL,
    title TEXT,
    artist TEXT,
    duration_sec REAL NOT NULL DEFAULT 0.0,
    tag_bpm REAL,
    tag_key TEXT,
    has_artwork INTEGER NOT NULL DEFAULT 0,
    artwork_key TEXT,
    added_at TEXT
);

CREATE TABLE IF NOT EXISTS track_colors (
    file_path TEXT PRIMARY KEY,
    color TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS djay_file_cache (
    file_path TEXT PRIMARY KEY,
    avg_bpm REAL,
    is_variable_bpm INTEGER DEFAULT 0,
    musical_key TEXT,
    camelot_key TEXT,
    num_beats INTEGER DEFAULT 0,
    beat_times_json TEXT,
    downbeat_indices_json TEXT,
    had_manual_edits INTEGER DEFAULT 0,
    synced_at TEXT
);

CREATE TABLE IF NOT EXISTS sample_packs (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    author TEXT NOT NULL DEFAULT '',
    description TEXT NOT NULL DEFAULT '',
    tags_json TEXT NOT NULL DEFAULT '[]',
    cover_artwork_key TEXT,
    accent_color TEXT,
    version TEXT NOT NULL DEFAULT '1.0.0',
    source_kind TEXT NOT NULL DEFAULT 'local',
    source_url TEXT,
    published_pack_id TEXT,
    published_url TEXT,
    published_delete_token TEXT,
    published_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS sample_pack_tracks (
    pack_id TEXT NOT NULL REFERENCES sample_packs(id) ON DELETE CASCADE,
    track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    position INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (pack_id, track_id)
);

CREATE INDEX IF NOT EXISTS idx_sample_pack_tracks_pack
    ON sample_pack_tracks(pack_id, position);
"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DjayCachedMeta {
    pub file_path: String,
    pub avg_bpm: Option<f64>,
    pub is_variable_bpm: bool,
    pub musical_key: Option<String>,
    pub camelot_key: Option<String>,
    pub num_beats: usize,
    pub had_manual_edits: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedFileMeta {
    pub file_path: String,
    pub file_size: u64,
    pub mtime_sec: u64,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub duration_sec: f64,
    pub tag_bpm: Option<f64>,
    pub tag_key: Option<String>,
    pub has_artwork: bool,
    pub artwork_key: Option<String>,
    pub added_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackDto {
    pub id: String,
    pub file_path: String,
    pub title: String,
    pub artist: Option<String>,
    pub duration_sec: f64,
    pub avg_bpm: Option<f64>,
    pub musical_key: Option<String>,
    pub camelot_key: Option<String>,
    pub is_variable_bpm: bool,
    #[serde(default)]
    pub integrated_lufs: Option<f64>,
    pub stems_dir: Option<String>,
    pub analysis_status: String,
    pub created_at: Option<String>,
    #[serde(default)]
    pub last_touched_at: Option<String>,
    pub loop_count: usize,
    pub artwork_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SectionDto {
    pub label: String,
    pub start_beat: usize,
    pub end_beat: usize,
    #[serde(default)]
    pub start_sec: f64,
    #[serde(default)]
    pub end_sec: f64,
}

fn default_true_field() -> bool {
    true
}

fn default_loop_play_mode() -> String {
    "loop".to_string()
}

fn default_stop_fx_str() -> String {
    "none".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoopDto {
    pub id: String,
    pub track_id: String,
    pub track_title: String,
    pub track_artist: Option<String>,
    pub track_bpm: Option<f64>,
    pub track_camelot: Option<String>,
    pub track_musical_key: Option<String>,
    /// Effective BPM of this sample (`bpm_override.or(track_bpm)`).
    #[serde(default)]
    pub bpm: Option<f64>,
    /// Effective Camelot key of this sample (`camelot_override.or(track_camelot)`).
    #[serde(default)]
    pub camelot_key: Option<String>,
    /// Effective musical key of this sample (`musical_key_override.or(track_musical_key)`).
    #[serde(default)]
    pub musical_key: Option<String>,
    #[serde(default)]
    pub bpm_override: Option<f64>,
    #[serde(default)]
    pub camelot_override: Option<String>,
    #[serde(default = "default_true_field")]
    pub key_sync: bool,
    #[serde(default = "default_loop_play_mode")]
    pub play_mode: String,
    #[serde(default)]
    pub quantize_oneshot: bool,
    #[serde(default = "default_true_field")]
    pub warp_enabled: bool,
    #[serde(default)]
    pub start_sec: Option<f64>,
    #[serde(default)]
    pub end_sec: Option<f64>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default = "default_stop_fx_str")]
    pub stop_fx: String,
    #[serde(default = "default_stop_fx_beats")]
    pub stop_fx_beats: f32,
    #[serde(default = "default_stop_fx_decay")]
    pub stop_fx_decay: f32,
    pub stem_type: String,
    pub active_stems: Vec<String>,
    pub slot_order: usize,
    #[serde(default)]
    pub prep_slot: Option<usize>,
    pub label: String,
    pub lyrics_text: Option<String>,
    pub start_beat: usize,
    pub end_beat: usize,
    pub bar_count: usize,
    pub pickup_ms: f64,
    #[serde(default)]
    pub intro_beats: f64,
    #[serde(default)]
    pub outro_beats: f64,
    #[serde(default)]
    pub clip_dir: Option<String>,
    #[serde(default)]
    pub clip_offset_sec: f64,
    pub energy_score: f32,
    pub seam_score: f32,
    pub warp_mode: String,
    pub is_pinned: bool,
    pub is_hidden: bool,
    #[serde(default)]
    pub section_index: Option<usize>,
    pub semitone_distance: Option<i32>,
    pub key_compatible: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackDetailDto {
    pub track: TrackDto,
    pub beat_times: Vec<f64>,
    pub downbeat_indices: Vec<usize>,
    pub sections: Vec<SectionDto>,
    pub loops: Vec<LoopDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoopFilterQuery {
    pub stem_type: Option<String>,
    pub master_camelot: Option<String>,
    pub compatible_only: Option<bool>,
    pub min_bpm: Option<f64>,
    pub max_bpm: Option<f64>,
    pub min_energy: Option<f32>,
    pub max_energy: Option<f32>,
    pub search_text: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LoopUpdateInput {
    pub id: String,
    pub label: Option<String>,
    pub start_beat: Option<usize>,
    pub end_beat: Option<usize>,
    pub bar_count: Option<usize>,
    pub pickup_ms: Option<f64>,
    pub warp_mode: Option<String>,
    pub is_pinned: Option<bool>,
    pub is_hidden: Option<bool>,
    pub lyrics_text: Option<String>,
    pub active_stems: Option<Vec<String>>,
    #[serde(default)]
    pub bpm_override: Option<f64>,
    #[serde(default)]
    pub clear_bpm_override: Option<bool>,
    #[serde(default)]
    pub camelot_override: Option<String>,
    #[serde(default)]
    pub clear_camelot_override: Option<bool>,
    #[serde(default)]
    pub key_sync: Option<bool>,
    #[serde(default)]
    pub play_mode: Option<String>,
    #[serde(default)]
    pub quantize_oneshot: Option<bool>,
    #[serde(default)]
    pub warp_enabled: Option<bool>,
    #[serde(default)]
    pub start_sec: Option<f64>,
    #[serde(default)]
    pub end_sec: Option<f64>,
    #[serde(default)]
    pub clear_free_bounds: Option<bool>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub clear_color: Option<bool>,
    #[serde(default)]
    pub stop_fx: Option<String>,
    #[serde(default)]
    pub stop_fx_beats: Option<f32>,
    #[serde(default)]
    pub stop_fx_decay: Option<f32>,
    #[serde(default)]
    pub intro_beats: Option<f64>,
    #[serde(default)]
    pub outro_beats: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewLoopInput {
    pub track_id: String,
    pub stem_type: String,
    pub label: String,
    pub start_beat: usize,
    pub end_beat: usize,
    pub bar_count: usize,
    pub pickup_ms: f64,
    pub lyrics_text: Option<String>,
    pub active_stems: Option<Vec<String>>,
    #[serde(default)]
    pub bpm_override: Option<f64>,
    #[serde(default)]
    pub camelot_override: Option<String>,
    #[serde(default)]
    pub key_sync: Option<bool>,
    #[serde(default)]
    pub play_mode: Option<String>,
    #[serde(default)]
    pub quantize_oneshot: Option<bool>,
    #[serde(default)]
    pub warp_enabled: Option<bool>,
    #[serde(default)]
    pub start_sec: Option<f64>,
    #[serde(default)]
    pub end_sec: Option<f64>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub prep_slot: Option<usize>,
    #[serde(default)]
    pub stop_fx: Option<String>,
    #[serde(default)]
    pub stop_fx_beats: Option<f32>,
    #[serde(default)]
    pub stop_fx_decay: Option<f32>,
    #[serde(default)]
    pub intro_beats: Option<f64>,
    #[serde(default)]
    pub outro_beats: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrepSlotAssignment {
    pub id: String,
    pub prep_slot: usize,
}

fn deserialize_scene_active_slots<'de, D>(
    deserializer: D,
) -> std::result::Result<[Option<usize>; 16], D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum SceneSlotsWire {
        Flat([Option<usize>; 16]),
        LegacyGrid([[Option<usize>; 4]; 4]),
        VecFlat(Vec<Option<usize>>),
    }

    match SceneSlotsWire::deserialize(deserializer)? {
        SceneSlotsWire::Flat(arr) => Ok(arr),
        SceneSlotsWire::LegacyGrid(grid) => {
            let mut out = [None; 16];
            for d in 0..4 {
                for c in 0..4 {
                    out[d * 4 + c] = grid[d][c];
                }
            }
            Ok(out)
        }
        SceneSlotsWire::VecFlat(v) => {
            let mut out = [None; 16];
            for (i, val) in v.into_iter().take(16).enumerate() {
                out[i] = val;
            }
            Ok(out)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MashupSceneDto {
    pub index: usize,
    pub name: String,
    /// 16 sample lanes active slot index (`Option<usize>`). Deserializes both flat 16 and legacy 4×4 grids.
    #[serde(deserialize_with = "deserialize_scene_active_slots")]
    pub active_slots: [Option<usize>; 16],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MashupSetDto {
    pub id: String,
    pub name: String,
    pub master_bpm: f64,
    pub master_camelot: String,
    #[serde(alias = "decks_state")]
    pub lanes_state: serde_json::Value,
    pub scenes: Vec<MashupSceneDto>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SamplePackDto {
    pub id: String,
    pub name: String,
    pub author: String,
    pub description: String,
    pub tags: Vec<String>,
    pub cover_artwork_key: Option<String>,
    pub accent_color: Option<String>,
    pub version: String,
    /// `"local" | "installed_file" | "installed_hub"`
    pub source_kind: String,
    pub source_url: Option<String>,
    pub published_pack_id: Option<String>,
    pub published_url: Option<String>,
    pub published_at: Option<String>,
    pub has_publish_token: bool,
    pub created_at: String,
    pub updated_at: String,
    pub track_ids: Vec<String>,
    pub tracks: Vec<TrackDto>,
    pub track_count: usize,
    pub loop_count: usize,
    pub bpm_min: Option<f64>,
    pub bpm_max: Option<f64>,
    pub camelot_keys: Vec<String>,
    pub total_size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSamplePackInput {
    pub name: String,
    pub author: Option<String>,
    pub description: Option<String>,
    pub tags: Option<Vec<String>>,
    pub accent_color: Option<String>,
    pub version: Option<String>,
    pub track_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateSamplePackInput {
    pub id: String,
    pub name: Option<String>,
    pub author: Option<String>,
    pub description: Option<String>,
    pub tags: Option<Vec<String>>,
    pub accent_color: Option<String>,
    pub version: Option<String>,
    pub cover_artwork_key: Option<Option<String>>,
    pub track_ids: Option<Vec<String>>,
}

pub struct LibraryStore {
    pub db_path: PathBuf,
    conn: Mutex<Connection>,
}

impl LibraryStore {
    pub fn open(db_path: PathBuf) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&db_path)
            .with_context(|| format!("Failed to open SQLite database {:?}", db_path))?;
        conn.execute_batch(SCHEMA_SQL)?;
        ensure_loops_active_stems_column(&conn)?;
        Ok(Self {
            db_path,
            conn: Mutex::new(conn),
        })
    }

    pub fn list_tracks(&self) -> Result<Vec<TrackDto>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT t.id, t.file_path, t.title,
                    COALESCE(NULLIF(TRIM(t.artist), ''), f.artist) AS artist,
                    t.duration_sec, t.avg_bpm,
                    t.musical_key, t.camelot_key, t.is_variable_bpm, t.stems_dir,
                    t.analysis_status, t.created_at,
                    (SELECT COUNT(*) FROM loops l WHERE l.track_id = t.id AND l.is_hidden = 0) AS loop_count,
                    CASE WHEN f.has_artwork = 1 THEN f.artwork_key ELSE NULL END AS artwork_key,
                    t.integrated_lufs,
                    COALESCE(t.last_touched_at, t.created_at) AS last_touched_at
             FROM tracks t
             LEFT JOIN file_meta_cache f ON f.file_path = t.file_path
             ORDER BY t.created_at DESC, t.title ASC",
        )?;
        let rows = stmt.query_map([], row_to_track_dto)?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    /// Return up to `limit` most recently touched tracks (falling back to `created_at` for
    /// tracks created before `last_touched_at` existed), newest first.
    pub fn list_recent_tracks(&self, limit: usize) -> Result<Vec<TrackDto>> {
        let conn = self.conn.lock().unwrap();
        let cap = limit.clamp(1, 200) as i64;
        let mut stmt = conn.prepare(
            "SELECT t.id, t.file_path, t.title,
                    COALESCE(NULLIF(TRIM(t.artist), ''), f.artist) AS artist,
                    t.duration_sec, t.avg_bpm,
                    t.musical_key, t.camelot_key, t.is_variable_bpm, t.stems_dir,
                    t.analysis_status, t.created_at,
                    (SELECT COUNT(*) FROM loops l WHERE l.track_id = t.id AND l.is_hidden = 0) AS loop_count,
                    CASE WHEN f.has_artwork = 1 THEN f.artwork_key ELSE NULL END AS artwork_key,
                    t.integrated_lufs,
                    COALESCE(t.last_touched_at, t.created_at) AS last_touched_at
             FROM tracks t
             LEFT JOIN file_meta_cache f ON f.file_path = t.file_path
             ORDER BY COALESCE(t.last_touched_at, t.created_at) DESC,
                      CASE WHEN loop_count > 0 THEN 0 ELSE 1 END ASC,
                      t.title ASC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![cap], row_to_track_dto)?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    pub fn touch_track(&self, track_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        touch_track_conn(&conn, track_id)
    }

    pub fn touch_track_by_loop_id(&self, loop_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        touch_track_by_loop_conn(&conn, loop_id)
    }

    pub fn get_track_detail(&self, track_id: &str) -> Result<TrackDetailDto> {
        let conn = self.conn.lock().unwrap();
        let track: TrackDto = conn
            .query_row(
                "SELECT t.id, t.file_path, t.title,
                        COALESCE(NULLIF(TRIM(t.artist), ''), f.artist) AS artist,
                        t.duration_sec, t.avg_bpm,
                        t.musical_key, t.camelot_key, t.is_variable_bpm, t.stems_dir,
                        t.analysis_status, t.created_at,
                        (SELECT COUNT(*) FROM loops l WHERE l.track_id = t.id AND l.is_hidden = 0) AS loop_count,
                        CASE WHEN f.has_artwork = 1 THEN f.artwork_key ELSE NULL END AS artwork_key,
                        t.integrated_lufs,
                        COALESCE(t.last_touched_at, t.created_at) AS last_touched_at
                 FROM tracks t
                 LEFT JOIN file_meta_cache f ON f.file_path = t.file_path
                 WHERE t.id = ?1",
                params![track_id],
                row_to_track_dto,
            )
            .optional()?
            .ok_or_else(|| anyhow!("Track not found: {track_id}"))?;

        let bg_row: Option<(String, String, Option<String>)> = conn
            .query_row(
                "SELECT beat_times_json, downbeat_indices_json, sections_json FROM beatgrids WHERE track_id = ?1",
                params![track_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;

        let (beat_times, downbeat_indices, sections) = if let Some((bt, db, sec)) = bg_row {
            (
                serde_json::from_str(&bt).unwrap_or_default(),
                serde_json::from_str(&db).unwrap_or_default(),
                sec.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default(),
            )
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };

        let mut stmt = conn.prepare_cached(
            "SELECT id, track_id, stem_type, slot_order, label, lyrics_text, start_beat,
                    end_beat, bar_count, pickup_ms, energy_score, seam_score, warp_mode,
                    is_pinned, is_hidden, active_stems_json, section_index,
                    bpm_override, camelot_override, musical_key_override, key_sync,
                    play_mode, quantize_oneshot, warp_enabled, start_sec, end_sec, color,
                    prep_slot, stop_fx, stop_fx_beats, stop_fx_decay,
                    intro_beats, outro_beats, clip_dir, clip_offset_sec
             FROM loops
             WHERE track_id = ?1
             ORDER BY stem_type ASC, slot_order ASC",
        )?;
        let loops = stmt
            .query_map(params![track_id], |r| {
                let raw_stem: String = r.get(2)?;
                let stem_type = StemType::from_str_name(&raw_stem)
                    .map(|s| s.as_str().to_string())
                    .unwrap_or(raw_stem);
                let active_json: Option<String> = r.get(15)?;
                let active_stems = parse_active_stems_strings(&stem_type, active_json.as_deref());
                let section_index = r
                    .get::<_, Option<i64>>(16)?
                    .and_then(|v| usize::try_from(v).ok());
                let bpm_override: Option<f64> = r.get(17)?;
                let camelot_override: Option<String> = r.get(18)?;
                let musical_key_override: Option<String> = r.get(19)?;
                let key_sync: bool = r.get::<_, Option<i32>>(20)?.unwrap_or(1) != 0;
                let play_mode: String = r
                    .get::<_, Option<String>>(21)?
                    .unwrap_or_else(|| "loop".into());
                let quantize_oneshot: bool = r.get::<_, Option<i32>>(22)?.unwrap_or(0) != 0;
                let warp_enabled: bool = r.get::<_, Option<i32>>(23)?.unwrap_or(1) != 0;
                let start_sec: Option<f64> = r.get(24)?;
                let end_sec: Option<f64> = r.get(25)?;
                let color: Option<String> = r.get(26)?;
                let prep_slot = r
                    .get::<_, Option<i64>>(27)?
                    .and_then(|v| usize::try_from(v).ok());
                let stop_fx: String = r
                    .get::<_, Option<String>>(28)?
                    .unwrap_or_else(|| "none".into());
                let stop_fx_beats: f32 = r
                    .get::<_, Option<f64>>(29)?
                    .map(|v| v as f32)
                    .unwrap_or_else(default_stop_fx_beats);
                let stop_fx_decay: f32 = r
                    .get::<_, Option<f64>>(30)?
                    .map(|v| v as f32)
                    .unwrap_or_else(default_stop_fx_decay);
                let intro_beats: f64 = r.get::<_, Option<f64>>(31)?.unwrap_or(0.0).max(0.0);
                let outro_beats: f64 = r.get::<_, Option<f64>>(32)?.unwrap_or(0.0).max(0.0);
                let clip_dir: Option<String> = r.get(33).ok().flatten();
                let clip_offset_sec: f64 = r.get::<_, Option<f64>>(34).ok().flatten().unwrap_or(0.0).max(0.0);
                Ok(LoopDto {
                    id: r.get(0)?,
                    track_id: r.get(1)?,
                    track_title: track.title.clone(),
                    track_artist: track.artist.clone(),
                    track_bpm: track.avg_bpm,
                    track_camelot: track.camelot_key.clone(),
                    track_musical_key: track.musical_key.clone(),
                    bpm: bpm_override.or(track.avg_bpm),
                    camelot_key: camelot_override.clone().or_else(|| track.camelot_key.clone()),
                    musical_key: musical_key_override.or_else(|| track.musical_key.clone()),
                    bpm_override,
                    camelot_override,
                    key_sync,
                    play_mode,
                    quantize_oneshot,
                    warp_enabled,
                    start_sec,
                    end_sec,
                    color,
                    stop_fx,
                    stop_fx_beats,
                    stop_fx_decay,
                    stem_type,
                    active_stems,
                    slot_order: r.get::<_, i64>(3)?.max(0) as usize,
                    prep_slot,
                    label: r.get(4)?,
                    lyrics_text: r.get(5)?,
                    start_beat: r.get::<_, i64>(6)?.max(0) as usize,
                    end_beat: r.get::<_, i64>(7)?.max(0) as usize,
                    bar_count: r.get::<_, i64>(8)?.max(1) as usize,
                    pickup_ms: r.get::<_, Option<f64>>(9)?.unwrap_or(0.0),
                    intro_beats,
                    outro_beats,
                    clip_dir,
                    clip_offset_sec,
                    energy_score: r.get::<_, f64>(10)? as f32,
                    seam_score: r.get::<_, f64>(11)? as f32,
                    warp_mode: r.get::<_, Option<String>>(12)?.unwrap_or_else(|| "beat_lock".into()),
                    is_pinned: r.get::<_, Option<i32>>(13)?.unwrap_or(0) != 0,
                    is_hidden: r.get::<_, Option<i32>>(14)?.unwrap_or(0) != 0,
                    section_index,
                    semitone_distance: None,
                    key_compatible: true,
                })
            })?
            .filter_map(Result::ok)
            .collect();

        Ok(TrackDetailDto {
            track,
            beat_times,
            downbeat_indices,
            sections,
            loops,
        })
    }

    /// Fast lookup of a track's `(stems_dir, duration_sec)` without loading loops or beatgrids.
    pub fn get_track_stems_info(&self, track_id: &str) -> Result<(Option<String>, f64)> {
        let conn = self.conn.lock().unwrap();
        let row: Option<(Option<String>, Option<f64>)> = conn
            .query_row(
                "SELECT stems_dir, duration_sec FROM tracks WHERE id = ?1",
                params![track_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let (stems_dir, dur) = row.ok_or_else(|| anyhow!("Track not found: {track_id}"))?;
        Ok((stems_dir, dur.unwrap_or(0.0)))
    }

    pub fn get_track_file_path(&self, track_id: &str) -> Result<String> {
        let conn = self.conn.lock().unwrap();
        let path: Option<String> = conn
            .query_row(
                "SELECT file_path FROM tracks WHERE id = ?1",
                params![track_id],
                |r| r.get(0),
            )
            .optional()?;
        path.ok_or_else(|| anyhow!("Track not found: {track_id}"))
    }

    /// Ensure an audio file has a `tracks` row (using cached metadata + djay Pro BPM/Key/beatgrid
    /// if already synced) so Prepare Mode can open instantaneously while stems separate!
    /// Returns `(track_id, stems_ready, has_beatgrid)`.
    pub fn ensure_track_for_prepare(
        &self,
        file_path: &str,
        stems_cache_dir: &Path,
    ) -> Result<(String, bool, bool)> {
        let canonical = std::fs::canonicalize(file_path)
            .unwrap_or_else(|_| PathBuf::from(file_path));
        let path_str = canonical.to_string_lossy().to_string();

        let existing: Option<(String, Option<String>)> = {
            let conn = self.conn.lock().unwrap();
            conn.query_row(
                "SELECT id, stems_dir FROM tracks WHERE file_path = ?1 OR file_path = ?2 LIMIT 1",
                params![path_str, file_path],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
        };

        let (track_id, stems_dir_opt) = if let Some((id, sdir)) = existing {
            let conn = self.conn.lock().unwrap();
            let _ = touch_track_conn(&conn, &id);
            (id, sdir)
        } else {
            let id = compute_file_sha256_16(&canonical)?;
            let fallback_title = canonical
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "Untitled".into());
            let stems_dir_candidate = stems_cache_dir.join(&id);
            let stems_exist = ["drums", "instrumental", "vocals"].iter().all(|s| {
                stems_dir_candidate.join(format!("{s}.flac")).is_file()
                    || stems_dir_candidate.join(format!("{s}.wav")).is_file()
            });
            let stems_dir_str = if stems_exist {
                Some(stems_dir_candidate.to_string_lossy().to_string())
            } else {
                None
            };

            let conn = self.conn.lock().unwrap();
            // Pull cached file metadata & djay Pro metadata if available
            let file_meta: Option<(Option<String>, Option<String>, f64, Option<f64>, Option<String>)> =
                conn.query_row(
                    "SELECT title, artist, duration_sec, tag_bpm, tag_key
                     FROM file_meta_cache WHERE file_path = ?1 OR file_path = ?2 LIMIT 1",
                    params![path_str, file_path],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()?;
            let djay_meta: Option<(
                Option<f64>,
                i32,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
            )> = conn
                .query_row(
                    "SELECT avg_bpm, is_variable_bpm, musical_key, camelot_key,
                            beat_times_json, downbeat_indices_json
                     FROM djay_file_cache WHERE file_path = ?1 OR file_path = ?2 LIMIT 1",
                    params![path_str, file_path],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
                )
                .optional()?;

            let title = file_meta
                .as_ref()
                .and_then(|m| m.0.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(fallback_title);
            let artist = file_meta.as_ref().and_then(|m| m.1.clone());
            let duration_sec = file_meta.as_ref().map(|m| m.2).unwrap_or(0.0);
            let avg_bpm = djay_meta
                .as_ref()
                .and_then(|d| d.0)
                .or_else(|| file_meta.as_ref().and_then(|m| m.3));
            let is_var = djay_meta.as_ref().map(|d| d.1).unwrap_or(0);
            let musical_key = djay_meta.as_ref().and_then(|d| d.2.clone());
            let camelot_key = djay_meta.as_ref().and_then(|d| d.3.clone());
            let status = if stems_exist { "ready" } else { "processing" };

            let now = Utc::now().to_rfc3339();
            conn.execute(
                "INSERT OR IGNORE INTO tracks (
                    id, file_path, title, artist, duration_sec, avg_bpm,
                    musical_key, camelot_key, is_variable_bpm, stems_dir,
                    analysis_status, created_at, last_touched_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    id,
                    path_str,
                    title,
                    artist,
                    duration_sec,
                    avg_bpm,
                    musical_key,
                    camelot_key,
                    is_var,
                    stems_dir_str,
                    status,
                    now,
                    now,
                ],
            )?;

            if let Some((_, _, _, _, Some(bt_json), Some(db_json))) = djay_meta {
                conn.execute(
                    "INSERT OR IGNORE INTO beatgrids (track_id, beat_times_json, downbeat_indices_json, sections_json)
                     VALUES (?1, ?2, ?3, '[]')",
                    params![id, bt_json, db_json],
                )?;
            }

            (id, stems_dir_str)
        };

        let sdir = stems_dir_opt
            .map(PathBuf::from)
            .unwrap_or_else(|| stems_cache_dir.join(&track_id));
        let stems_ready = ["drums", "instrumental", "vocals"].iter().all(|s| {
            sdir.join(format!("{s}.flac")).is_file() || sdir.join(format!("{s}.wav")).is_file()
        });
        let has_beatgrid: bool = {
            let conn = self.conn.lock().unwrap();
            conn.query_row(
                "SELECT LENGTH(beat_times_json) > 4 FROM beatgrids WHERE track_id = ?1",
                params![track_id],
                |r| r.get::<_, i32>(0),
            )
            .optional()?
            .unwrap_or(0)
                != 0
        };
        Ok((track_id, stems_ready, has_beatgrid))
    }

    /// Resolve ALL non-hidden loops (< slot 8) of a track into `LoopSlotMeta` in a single query
    /// and a single beatgrid JSON parse (used by `load_track_to_deck`).
    /// Prefers each loop's baked sample-slice clip when present, falling back to full-track stems.
    pub fn get_track_loop_metas(&self, track_id: &str) -> Result<Vec<LoopSlotMeta>> {
        let detail = self.get_track_detail(track_id)?;

        // Resolve full-track stem paths once (may be empty if ephemeral Prep stems were pruned)
        let mut track_stem_paths: [Option<String>; 3] = [None, None, None];
        if let Some(stems_dir) = detail.track.stems_dir.as_deref() {
            let dir_path = Path::new(stems_dir);
            for st in StemType::ALL {
                if let Ok(p) = resolve_stem_file(dir_path, st) {
                    track_stem_paths[st.index()] = Some(p.to_string_lossy().to_string());
                }
            }
        }

        let track_avg_bpm = detail
            .track
            .avg_bpm
            .or_else(|| fallback_grid_bpm(&detail.beat_times))
            .unwrap_or(120.0);
        let beatgrid = BeatGridData {
            beat_times: detail.beat_times,
            downbeat_indices: detail.downbeat_indices,
            avg_bpm: track_avg_bpm,
        };

        let mut out = Vec::with_capacity(detail.loops.len());
        for lp in detail.loops {
            if lp.is_hidden || lp.slot_order >= 8 {
                continue;
            }
            let Some(stem_type) = StemType::from_str_name(&lp.stem_type) else {
                continue;
            };
            let parsed_active: Vec<StemType> = lp
                .active_stems
                .iter()
                .filter_map(|s| StemType::from_str_name(s))
                .collect();
            let active_stems = canonicalize_active_stems(stem_type, &parsed_active);

            let (stem_paths, clip_offset_sec) = resolve_loop_stem_paths(
                lp.clip_dir.as_deref(),
                lp.clip_offset_sec,
                &track_stem_paths,
            );

            let stem_file_path = stem_paths[stem_type.index()]
                .clone()
                .or_else(|| {
                    active_stems
                        .iter()
                        .find_map(|st| stem_paths[st.index()].clone())
                });
            let Some(stem_file_path) = stem_file_path else {
                continue;
            };
            out.push(LoopSlotMeta {
                loop_id: lp.id,
                track_id: lp.track_id,
                track_title: lp.track_title,
                stem_type,
                active_stems,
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
                warp_mode: WarpMode::from_str_name(&lp.warp_mode),
                bpm: lp.bpm_override,
                is_variable_bpm: detail.track.is_variable_bpm,
                camelot_key: lp.camelot_key.or(lp.track_camelot),
                musical_key: lp.musical_key.or(lp.track_musical_key),
                semitone_override: 0,
                key_sync: lp.key_sync,
                play_mode: SamplePlayMode::from_str_name(&lp.play_mode),
                quantize_oneshot: lp.quantize_oneshot,
                warp_enabled: lp.warp_enabled,
                start_sec: lp.start_sec,
                end_sec: lp.end_sec,
                color: lp.color,
                stop_fx: StopFxKind::from_str_name(&lp.stop_fx),
                stop_fx_beats: lp.stop_fx_beats,
                stop_fx_decay: lp.stop_fx_decay,
                integrated_lufs: detail.track.integrated_lufs.map(|v| v as f32),
                clip_offset_sec,
                stem_file_path,
                stem_file_paths: stem_paths,
                beatgrid: beatgrid.clone(),
            });
        }
        Ok(out)
    }

    pub fn get_cached_waveforms(
        &self,
        track_id: &str,
        bins: usize,
        fingerprint: &str,
    ) -> Option<(Vec<f32>, Vec<f32>, Vec<f32>, f64)> {
        let conn = self.conn.lock().unwrap();
        let row: Option<(String, f64, String, String, String)> = conn
            .query_row(
                "SELECT fingerprint, duration_sec, drums_json, instrumental_json, vocals_json
                 FROM waveform_cache
                 WHERE track_id = ?1 AND bins = ?2",
                params![track_id, bins as i64],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()
            .ok()
            .flatten();

        let (fp, dur, d_json, i_json, v_json) = row?;
        if fp != fingerprint {
            return None;
        }
        Some((
            serde_json::from_str(&d_json).ok()?,
            serde_json::from_str(&i_json).ok()?,
            serde_json::from_str(&v_json).ok()?,
            dur,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn put_cached_waveforms(
        &self,
        track_id: &str,
        bins: usize,
        fingerprint: &str,
        duration_sec: f64,
        drums: &[f32],
        instrumental: &[f32],
        vocals: &[f32],
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO waveform_cache
                (track_id, bins, fingerprint, duration_sec, drums_json, instrumental_json, vocals_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                track_id,
                bins as i64,
                fingerprint,
                duration_sec,
                serde_json::to_string(drums)?,
                serde_json::to_string(instrumental)?,
                serde_json::to_string(vocals)?,
            ],
        )?;
        Ok(())
    }

    /// Smart Library query: combines Stem Type, Compatible Camelot Key (0..±2 st), BPM, Energy,
    /// and SQLite FTS5 lyric/label search!
    pub fn query_loops(&self, q: &LoopFilterQuery) -> Result<Vec<LoopDto>> {
        let conn = self.conn.lock().unwrap();
        let search = q
            .search_text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let mut results: Vec<LoopDto> = if let Some(raw_q) = search {
            // Try FTS5 prefix search first, fall back gracefully to LIKE if query has special chars
            let fts_expr = build_fts_query(raw_q);
            let fts_res = conn
                .prepare(
                    "SELECT l.id, l.track_id, t.title, t.artist, t.avg_bpm, t.camelot_key,
                            t.musical_key, l.stem_type, l.slot_order, l.label, l.lyrics_text,
                            l.start_beat, l.end_beat, l.bar_count, l.pickup_ms, l.energy_score,
                            l.seam_score, l.warp_mode, l.is_pinned, l.is_hidden, l.active_stems_json,
                            l.section_index, l.bpm_override, l.camelot_override, l.musical_key_override,
                            l.key_sync, l.play_mode, l.quantize_oneshot, l.warp_enabled,
                            l.start_sec, l.end_sec, l.color, l.prep_slot,
                            l.stop_fx, l.stop_fx_beats, l.stop_fx_decay,
                            l.intro_beats, l.outro_beats
                     FROM loops_fts
                     JOIN loops l ON l.rowid = loops_fts.rowid
                     JOIN tracks t ON t.id = l.track_id
                     WHERE loops_fts MATCH ?1 AND l.is_hidden = 0
                     ORDER BY bm25(loops_fts) ASC
                     LIMIT 250",
                )
                .and_then(|mut stmt| {
                    let rows = stmt.query_map(params![fts_expr], map_loop_row)?;
                    Ok(rows.filter_map(Result::ok).collect::<Vec<_>>())
                });

            match fts_res {
                Ok(v) if !v.is_empty() => v,
                _ => {
                    let pat = format!("%{}%", raw_q.to_lowercase());
                    let mut stmt = conn.prepare(
                        "SELECT l.id, l.track_id, t.title, t.artist, t.avg_bpm, t.camelot_key,
                                t.musical_key, l.stem_type, l.slot_order, l.label, l.lyrics_text,
                                l.start_beat, l.end_beat, l.bar_count, l.pickup_ms, l.energy_score,
                                l.seam_score, l.warp_mode, l.is_pinned, l.is_hidden, l.active_stems_json,
                                l.section_index, l.bpm_override, l.camelot_override, l.musical_key_override,
                                l.key_sync, l.play_mode, l.quantize_oneshot, l.warp_enabled,
                                l.start_sec, l.end_sec, l.color, l.prep_slot,
                                l.stop_fx, l.stop_fx_beats, l.stop_fx_decay,
                                l.intro_beats, l.outro_beats
                         FROM loops l
                         JOIN tracks t ON t.id = l.track_id
                         WHERE l.is_hidden = 0
                           AND (LOWER(l.label) LIKE ?1
                                OR LOWER(COALESCE(l.lyrics_text, '')) LIKE ?1
                                OR LOWER(COALESCE(t.title, '')) LIKE ?1
                                OR LOWER(COALESCE(t.artist, '')) LIKE ?1)
                         ORDER BY t.created_at DESC, l.stem_type ASC, l.slot_order ASC
                         LIMIT 250",
                    )?;
                    let rows = stmt.query_map(params![pat], map_loop_row)?;
                    rows.filter_map(Result::ok).collect()
                }
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT l.id, l.track_id, t.title, t.artist, t.avg_bpm, t.camelot_key,
                        t.musical_key, l.stem_type, l.slot_order, l.label, l.lyrics_text,
                        l.start_beat, l.end_beat, l.bar_count, l.pickup_ms, l.energy_score,
                        l.seam_score, l.warp_mode, l.is_pinned, l.is_hidden, l.active_stems_json,
                        l.section_index, l.bpm_override, l.camelot_override, l.musical_key_override,
                        l.key_sync, l.play_mode, l.quantize_oneshot, l.warp_enabled,
                        l.start_sec, l.end_sec, l.color, l.prep_slot,
                        l.stop_fx, l.stop_fx_beats, l.stop_fx_decay,
                        l.intro_beats, l.outro_beats
                 FROM loops l
                 JOIN tracks t ON t.id = l.track_id
                 WHERE l.is_hidden = 0
                 ORDER BY t.created_at DESC, l.stem_type ASC, l.slot_order ASC
                 LIMIT 400",
            )?;
            let rows = stmt.query_map([], map_loop_row)?;
            rows.filter_map(Result::ok).collect()
        };

        // Annotate Camelot compatibility against Master Key & apply interactive filters
        let master_cam = q.master_camelot.as_deref();
        for lp in &mut results {
            let has_pitched = lp.active_stems.iter().any(|s| s != "drums") && lp.key_sync;
            let effective_cam = lp.camelot_key.as_deref().or(lp.track_camelot.as_deref());
            if !has_pitched {
                lp.semitone_distance = Some(0);
                lp.key_compatible = true;
            } else if let (Some(src), Some(dst)) = (effective_cam, master_cam) {
                let adjacent = is_camelot_adjacent(src, dst);
                lp.semitone_distance = if adjacent {
                    Some(0)
                } else {
                    semitone_distance(src, dst)
                };
                lp.key_compatible = adjacent;
            }
        }

        results.retain(|lp| {
            if let Some(stem) = q.stem_type.as_deref().filter(|s| !s.is_empty() && *s != "all") {
                if lp.stem_type != stem && !lp.active_stems.iter().any(|s| s == stem) {
                    return false;
                }
            }
            if q.compatible_only.unwrap_or(false) && !lp.key_compatible {
                return false;
            }
            if let Some(min_bpm) = q.min_bpm {
                if lp.track_bpm.unwrap_or(0.0) < min_bpm {
                    return false;
                }
            }
            if let Some(max_bpm) = q.max_bpm {
                if lp.track_bpm.unwrap_or(999.0) > max_bpm {
                    return false;
                }
            }
            if let Some(min_e) = q.min_energy {
                if lp.energy_score < min_e {
                    return false;
                }
            }
            if let Some(max_e) = q.max_energy {
                if lp.energy_score > max_e {
                    return false;
                }
            }
            true
        });

        Ok(results)
    }

    /// Resolve a `loop_id` into `LoopSlotMeta` ready for `AudioEngine::load_sample_into_slot`.
    pub fn get_loop_slot_meta(&self, loop_id: &str) -> Result<LoopSlotMeta> {
        let conn = self.conn.lock().unwrap();
        struct MetaRow {
            id: String,
            track_id: String,
            track_title: String,
            stem_str: String,
            slot_order: usize,
            label: String,
            lyrics_text: Option<String>,
            start_beat: usize,
            end_beat: usize,
            bar_count: usize,
            pickup_ms: f64,
            energy_score: f32,
            seam_score: f32,
            warp_mode: String,
            camelot_key: Option<String>,
            musical_key: Option<String>,
            stems_dir: Option<String>,
            avg_bpm: Option<f64>,
            is_variable_bpm: bool,
            bt_json: Option<String>,
            db_json: Option<String>,
            active_json: Option<String>,
            integrated_lufs: Option<f64>,
            bpm_override: Option<f64>,
            camelot_override: Option<String>,
            musical_key_override: Option<String>,
            key_sync: bool,
            play_mode: String,
            quantize_oneshot: bool,
            warp_enabled: bool,
            start_sec: Option<f64>,
            end_sec: Option<f64>,
            color: Option<String>,
            audio_file_path: Option<String>,
            stop_fx: String,
            stop_fx_beats: f32,
            stop_fx_decay: f32,
            intro_beats: f64,
            outro_beats: f64,
            clip_dir: Option<String>,
            clip_offset_sec: f64,
        }
        let row = conn.query_row(
            "SELECT l.id, l.track_id, COALESCE(t.title, t.file_path), l.stem_type, l.slot_order,
                    l.label, l.lyrics_text, l.start_beat, l.end_beat, l.bar_count, l.pickup_ms,
                    l.energy_score, l.seam_score, l.warp_mode, t.camelot_key, t.musical_key,
                    t.stems_dir, t.avg_bpm, b.beat_times_json, b.downbeat_indices_json,
                    l.active_stems_json, t.integrated_lufs,
                    l.bpm_override, l.camelot_override, l.musical_key_override, l.key_sync,
                    l.play_mode, l.quantize_oneshot, l.warp_enabled, l.start_sec, l.end_sec,
                    l.color, l.audio_file_path, l.stop_fx, l.stop_fx_beats, l.stop_fx_decay,
                    l.intro_beats, l.outro_beats, t.is_variable_bpm, l.clip_dir, l.clip_offset_sec
             FROM loops l
             JOIN tracks t ON t.id = l.track_id
             LEFT JOIN beatgrids b ON b.track_id = t.id
             WHERE l.id = ?1",
            params![loop_id],
            |r| {
                Ok(MetaRow {
                    id: r.get(0)?,
                    track_id: r.get(1)?,
                    track_title: r.get(2)?,
                    stem_str: r.get(3)?,
                    slot_order: r.get::<_, i64>(4)?.max(0) as usize,
                    label: r.get(5)?,
                    lyrics_text: r.get(6)?,
                    start_beat: r.get::<_, i64>(7)?.max(0) as usize,
                    end_beat: r.get::<_, i64>(8)?.max(1) as usize,
                    bar_count: r.get::<_, i64>(9)?.max(1) as usize,
                    pickup_ms: r.get::<_, Option<f64>>(10)?.unwrap_or(0.0),
                    energy_score: r.get::<_, f64>(11)? as f32,
                    seam_score: r.get::<_, f64>(12)? as f32,
                    warp_mode: r.get::<_, Option<String>>(13)?.unwrap_or_else(|| "beat_lock".into()),
                    camelot_key: r.get(14)?,
                    musical_key: r.get(15)?,
                    stems_dir: r.get(16)?,
                    avg_bpm: r.get(17)?,
                    is_variable_bpm: r.get::<_, Option<i32>>(38)?.unwrap_or(0) != 0,
                    bt_json: r.get(18)?,
                    db_json: r.get(19)?,
                    active_json: r.get(20)?,
                    integrated_lufs: r.get(21)?,
                    bpm_override: r.get(22)?,
                    camelot_override: r.get(23)?,
                    musical_key_override: r.get(24)?,
                    key_sync: r.get::<_, Option<i32>>(25)?.unwrap_or(1) != 0,
                    play_mode: r
                        .get::<_, Option<String>>(26)?
                        .unwrap_or_else(|| "loop".into()),
                    quantize_oneshot: r.get::<_, Option<i32>>(27)?.unwrap_or(0) != 0,
                    warp_enabled: r.get::<_, Option<i32>>(28)?.unwrap_or(1) != 0,
                    start_sec: r.get(29)?,
                    end_sec: r.get(30)?,
                    color: r.get(31)?,
                    audio_file_path: r.get(32)?,
                    stop_fx: r
                        .get::<_, Option<String>>(33)?
                        .unwrap_or_else(|| "none".into()),
                    stop_fx_beats: r
                        .get::<_, Option<f64>>(34)?
                        .map(|v| v as f32)
                        .unwrap_or_else(default_stop_fx_beats),
                    stop_fx_decay: r
                        .get::<_, Option<f64>>(35)?
                        .map(|v| v as f32)
                        .unwrap_or_else(default_stop_fx_decay),
                    intro_beats: r.get::<_, Option<f64>>(36)?.unwrap_or(0.0).max(0.0),
                    outro_beats: r.get::<_, Option<f64>>(37)?.unwrap_or(0.0).max(0.0),
                    clip_dir: r.get(39).ok().flatten(),
                    clip_offset_sec: r.get::<_, Option<f64>>(40).ok().flatten().unwrap_or(0.0).max(0.0),
                })
            },
        )?;

        let stem_type =
            StemType::from_str_name(&row.stem_str).ok_or_else(|| anyhow!("Unknown stem type: {}", row.stem_str))?;
        let mut track_stem_paths: [Option<String>; 3] = [None, None, None];
        if let Some(stems_dir) = row.stems_dir.as_deref() {
            let dir_path = Path::new(stems_dir);
            for st in StemType::ALL {
                if let Ok(p) = resolve_stem_file(dir_path, st) {
                    track_stem_paths[st.index()] = Some(p.to_string_lossy().to_string());
                }
            }
        }
        let (mut stem_file_paths, clip_offset_sec) = resolve_loop_stem_paths(
            row.clip_dir.as_deref(),
            row.clip_offset_sec,
            &track_stem_paths,
        );
        let parsed_active: Vec<StemType> =
            parse_active_stems_strings(&row.stem_str, row.active_json.as_deref())
                .iter()
                .filter_map(|s| StemType::from_str_name(s))
                .collect();
        let active_stems = canonicalize_active_stems(stem_type, &parsed_active);

        let (stem_file_path, effective_clip_offset_sec) = if let Some(explicit) = row.audio_file_path.clone() {
            (explicit, 0.0)
        } else {
            let resolved = stem_file_paths[stem_type.index()]
                .clone()
                .or_else(|| {
                    active_stems
                        .iter()
                        .find_map(|st| stem_file_paths[st.index()].clone())
                })
                .ok_or_else(|| anyhow!("Audio/stem file for sample {} not found", row.id))?;
            (resolved, clip_offset_sec)
        };
        if stem_file_paths.iter().all(|p| p.is_none()) {
            stem_file_paths[stem_type.index()] = Some(stem_file_path.clone());
        }

        let beat_times: Vec<f64> = row
            .bt_json
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let downbeat_indices: Vec<usize> = row
            .db_json
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        let track_avg_bpm = row
            .avg_bpm
            .or_else(|| fallback_grid_bpm(&beat_times))
            .unwrap_or(120.0);

        Ok(LoopSlotMeta {
            loop_id: row.id,
            track_id: row.track_id,
            track_title: row.track_title,
            stem_type,
            active_stems,
            slot_order: row.slot_order,
            label: row.label,
            lyrics_text: row.lyrics_text,
            start_beat: row.start_beat,
            end_beat: row.end_beat,
            bar_count: row.bar_count,
            pickup_ms: row.pickup_ms,
            intro_beats: row.intro_beats,
            outro_beats: row.outro_beats,
            energy_score: row.energy_score,
            seam_score: row.seam_score,
            warp_mode: WarpMode::from_str_name(&row.warp_mode),
            bpm: row.bpm_override,
            is_variable_bpm: row.is_variable_bpm,
            camelot_key: row.camelot_override.or(row.camelot_key),
            musical_key: row.musical_key_override.or(row.musical_key),
            semitone_override: 0,
            key_sync: row.key_sync,
            play_mode: SamplePlayMode::from_str_name(&row.play_mode),
            quantize_oneshot: row.quantize_oneshot,
            warp_enabled: row.warp_enabled,
            start_sec: row.start_sec,
            end_sec: row.end_sec,
            color: row.color,
            stop_fx: StopFxKind::from_str_name(&row.stop_fx),
            stop_fx_beats: row.stop_fx_beats,
            stop_fx_decay: row.stop_fx_decay,
            integrated_lufs: row.integrated_lufs.map(|v| v as f32),
            clip_offset_sec: effective_clip_offset_sec,
            stem_file_path,
            stem_file_paths,
            beatgrid: BeatGridData {
                beat_times,
                downbeat_indices,
                avg_bpm: row.bpm_override.unwrap_or(track_avg_bpm),
            },
        })
    }

    pub fn update_beatgrid(
        &self,
        track_id: &str,
        beat_times: &[f64],
        downbeat_indices: &[usize],
        avg_bpm: Option<f64>,
        remap_loops: bool,
        sections_override: Option<&[SectionDto]>,
    ) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;

        let existing: Option<(String, Option<String>)> = tx
            .query_row(
                "SELECT beat_times_json, sections_json FROM beatgrids WHERE track_id = ?1",
                params![track_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;

        let old_beats: Vec<f64> = existing
            .as_ref()
            .and_then(|(bt, _)| serde_json::from_str(bt).ok())
            .unwrap_or_default();
        let mut sections: Vec<SectionDto> = if let Some(override_secs) = sections_override {
            override_secs.to_vec()
        } else {
            existing
                .as_ref()
                .and_then(|(_, sec)| sec.as_deref().and_then(|s| serde_json::from_str(s).ok()))
                .unwrap_or_default()
        };

        if remap_loops && !old_beats.is_empty() && beat_times.len() >= 2 {
            let max_new = beat_times.len() - 1;
            let loop_rows: Vec<(String, usize, usize, f64, f64)> = {
                let mut stmt = tx.prepare(
                    "SELECT id, start_beat, end_beat, COALESCE(intro_beats, 0.0), COALESCE(outro_beats, 0.0) FROM loops WHERE track_id = ?1",
                )?;
                let rows = stmt.query_map(params![track_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?.max(0) as usize,
                        r.get::<_, i64>(2)?.max(1) as usize,
                        r.get::<_, f64>(3)?.max(0.0),
                        r.get::<_, f64>(4)?.max(0.0),
                    ))
                })?;
                rows.filter_map(Result::ok).collect()
            };

            for (loop_id, old_sb, old_eb, old_intro, old_outro) in loop_rows {
                let start_sec = old_beats
                    .get(old_sb.min(old_beats.len() - 1))
                    .copied()
                    .unwrap_or(0.0);
                let end_sec = old_beats
                    .get(old_eb.min(old_beats.len() - 1))
                    .copied()
                    .unwrap_or(start_sec);
                let new_sb = nearest_beat_index_f64(beat_times, start_sec).min(max_new - 1);
                let new_eb = nearest_beat_index_f64(beat_times, end_sec)
                    .max(new_sb + 1)
                    .min(max_new);
                let new_bars = (((new_eb - new_sb) as f64) / 4.0).round().max(1.0) as i64;
                let old_span = old_eb.saturating_sub(old_sb).max(1) as f64;
                let beat_ratio = ((new_eb - new_sb) as f64 / old_span).clamp(0.25, 4.0);
                let new_intro = ((old_intro * beat_ratio) * 1000.0).round() / 1000.0;
                let new_outro = ((old_outro * beat_ratio) * 1000.0).round() / 1000.0;
                tx.execute(
                    "UPDATE loops SET start_beat = ?2, end_beat = ?3, bar_count = ?4, intro_beats = ?5, outro_beats = ?6 WHERE id = ?1",
                    params![loop_id, new_sb as i64, new_eb as i64, new_bars, new_intro, new_outro],
                )?;
            }

            if sections_override.is_none() {
                for sec in &mut sections {
                    let s_sec = if sec.start_sec > 0.0 || sec.start_beat == 0 {
                        sec.start_sec
                    } else {
                        old_beats
                            .get(sec.start_beat.min(old_beats.len() - 1))
                            .copied()
                            .unwrap_or(0.0)
                    };
                    let e_sec = if sec.end_sec > s_sec {
                        sec.end_sec
                    } else {
                        old_beats
                            .get(sec.end_beat.min(old_beats.len() - 1))
                            .copied()
                            .unwrap_or(s_sec)
                    };
                    let new_sb = nearest_beat_index_f64(beat_times, s_sec).min(max_new - 1);
                    let new_eb = nearest_beat_index_f64(beat_times, e_sec)
                        .max(new_sb + 1)
                        .min(max_new);
                    sec.start_beat = new_sb;
                    sec.end_beat = new_eb;
                    if let Some(&t) = beat_times.get(new_sb) {
                        sec.start_sec = t;
                    }
                    if let Some(&t) = beat_times.get(new_eb) {
                        sec.end_sec = t;
                    }
                }
            }
        }

        let bt_json = serde_json::to_string(beat_times)?;
        let db_json = serde_json::to_string(downbeat_indices)?;
        let sec_json = if sections_override.is_some()
            || existing.as_ref().and_then(|(_, s)| s.as_ref()).is_some()
        {
            Some(serde_json::to_string(&sections)?)
        } else {
            None
        };

        tx.execute(
            "INSERT INTO beatgrids (track_id, beat_times_json, downbeat_indices_json, sections_json)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(track_id) DO UPDATE SET
               beat_times_json = excluded.beat_times_json,
               downbeat_indices_json = excluded.downbeat_indices_json,
               sections_json = COALESCE(excluded.sections_json, beatgrids.sections_json)",
            params![track_id, bt_json, db_json, sec_json],
        )?;

        if let Some(bpm) = avg_bpm.filter(|b| b.is_finite() && *b > 0.0) {
            tx.execute(
                "UPDATE tracks SET avg_bpm = ?2 WHERE id = ?1",
                params![track_id, bpm],
            )?;
        }

        touch_track_conn(&tx, track_id)?;
        tx.commit()?;
        Ok(())
    }

    /// Persist edited song sections without creating, deleting, or altering any samples.
    pub fn update_sections(&self, track_id: &str, sections: &[SectionDto]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;

        let cleaned: Vec<SectionDto> = sections
            .iter()
            .map(|s| {
                let label = s.label.trim();
                let start_sec = if s.start_sec.is_finite() && s.start_sec >= 0.0 {
                    s.start_sec
                } else {
                    0.0
                };
                let end_sec = if s.end_sec.is_finite() && s.end_sec >= start_sec {
                    s.end_sec
                } else {
                    start_sec
                };
                SectionDto {
                    label: if label.is_empty() {
                        "section".to_string()
                    } else {
                        label.to_string()
                    },
                    start_beat: s.start_beat,
                    end_beat: s.end_beat.max(s.start_beat),
                    start_sec,
                    end_sec,
                }
            })
            .collect();

        let sec_json = serde_json::to_string(&cleaned)?;
        let updated = tx.execute(
            "UPDATE beatgrids SET sections_json = ?2 WHERE track_id = ?1",
            params![track_id, sec_json],
        )?;
        if updated == 0 {
            tx.execute(
                "INSERT INTO beatgrids (track_id, beat_times_json, downbeat_indices_json, sections_json)
                 VALUES (?1, '[]', '[]', ?2)",
                params![track_id, sec_json],
            )?;
        }

        touch_track_conn(&tx, track_id)?;
        tx.commit()?;
        Ok(())
    }

    pub fn update_loop(&self, input: &LoopUpdateInput) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        if let Some(label) = &input.label {
            conn.execute("UPDATE loops SET label = ?2 WHERE id = ?1", params![input.id, label])?;
        }
        if let Some(sb) = input.start_beat {
            conn.execute("UPDATE loops SET start_beat = ?2 WHERE id = ?1", params![input.id, sb as i64])?;
        }
        if let Some(eb) = input.end_beat {
            conn.execute("UPDATE loops SET end_beat = ?2 WHERE id = ?1", params![input.id, eb as i64])?;
        }
        if input.start_beat.is_some() || input.end_beat.is_some() {
            // Manual edge trim detaches the loop from automatic section-boundary syncing
            // and marks it as user-preserved so later section edits won't delete it.
            conn.execute(
                "UPDATE loops SET section_index = NULL, is_pinned = 1 WHERE id = ?1",
                params![input.id],
            )?;
        }
        if let Some(bc) = input.bar_count {
            conn.execute("UPDATE loops SET bar_count = ?2 WHERE id = ?1", params![input.id, bc as i64])?;
        }
        if let Some(pm) = input.pickup_ms {
            conn.execute("UPDATE loops SET pickup_ms = ?2 WHERE id = ?1", params![input.id, pm])?;
        }
        if let Some(wm) = &input.warp_mode {
            conn.execute("UPDATE loops SET warp_mode = ?2 WHERE id = ?1", params![input.id, wm])?;
        }
        if let Some(pinned) = input.is_pinned {
            conn.execute(
                "UPDATE loops SET is_pinned = ?2 WHERE id = ?1",
                params![input.id, if pinned { 1 } else { 0 }],
            )?;
        }
        if let Some(hidden) = input.is_hidden {
            conn.execute(
                "UPDATE loops SET is_hidden = ?2 WHERE id = ?1",
                params![input.id, if hidden { 1 } else { 0 }],
            )?;
        }
        if let Some(lyrics) = &input.lyrics_text {
            conn.execute(
                "UPDATE loops SET lyrics_text = ?2 WHERE id = ?1",
                params![input.id, lyrics],
            )?;
        }
        if let Some(active_stems) = &input.active_stems {
            let primary: String = conn
                .query_row(
                    "SELECT stem_type FROM loops WHERE id = ?1",
                    params![input.id],
                    |r| r.get(0),
                )
                .unwrap_or_else(|_| "drums".into());
            let json = serialize_active_stems(&primary, active_stems);
            conn.execute(
                "UPDATE loops SET active_stems_json = ?2 WHERE id = ?1",
                params![input.id, json],
            )?;
        }
        if input.clear_bpm_override == Some(true) {
            conn.execute(
                "UPDATE loops SET bpm_override = NULL WHERE id = ?1",
                params![input.id],
            )?;
        } else if let Some(bpm) = input.bpm_override {
            let clamped = bpm.clamp(40.0, 240.0);
            conn.execute(
                "UPDATE loops SET bpm_override = ?2 WHERE id = ?1",
                params![input.id, clamped],
            )?;
        }
        if input.clear_camelot_override == Some(true) {
            conn.execute(
                "UPDATE loops SET camelot_override = NULL, musical_key_override = NULL WHERE id = ?1",
                params![input.id],
            )?;
        } else if let Some(cam) = &input.camelot_override {
            let clean = cam.trim().to_ascii_uppercase();
            let val = if clean.is_empty() { None } else { Some(clean) };
            conn.execute(
                "UPDATE loops SET camelot_override = ?2 WHERE id = ?1",
                params![input.id, val],
            )?;
        }
        if let Some(ks) = input.key_sync {
            conn.execute(
                "UPDATE loops SET key_sync = ?2 WHERE id = ?1",
                params![input.id, if ks { 1 } else { 0 }],
            )?;
        }
        if let Some(pm) = &input.play_mode {
            let clean = SamplePlayMode::from_str_name(pm).as_str();
            conn.execute(
                "UPDATE loops SET play_mode = ?2 WHERE id = ?1",
                params![input.id, clean],
            )?;
        }
        if let Some(qo) = input.quantize_oneshot {
            conn.execute(
                "UPDATE loops SET quantize_oneshot = ?2 WHERE id = ?1",
                params![input.id, if qo { 1 } else { 0 }],
            )?;
        }
        if let Some(we) = input.warp_enabled {
            conn.execute(
                "UPDATE loops SET warp_enabled = ?2 WHERE id = ?1",
                params![input.id, if we { 1 } else { 0 }],
            )?;
        }
        if input.clear_free_bounds == Some(true) {
            conn.execute(
                "UPDATE loops SET start_sec = NULL, end_sec = NULL WHERE id = ?1",
                params![input.id],
            )?;
        } else {
            if let Some(ss) = input.start_sec {
                conn.execute(
                    "UPDATE loops SET start_sec = ?2 WHERE id = ?1",
                    params![input.id, ss.max(0.0)],
                )?;
            }
            if let Some(es) = input.end_sec {
                conn.execute(
                    "UPDATE loops SET end_sec = ?2 WHERE id = ?1",
                    params![input.id, es.max(0.0)],
                )?;
            }
        }
        if input.clear_color == Some(true) {
            conn.execute(
                "UPDATE loops SET color = NULL WHERE id = ?1",
                params![input.id],
            )?;
        } else if let Some(col) = &input.color {
            let clean = col.trim();
            let val = if clean.is_empty() { None } else { Some(clean) };
            conn.execute(
                "UPDATE loops SET color = ?2 WHERE id = ?1",
                params![input.id, val],
            )?;
        }
        if let Some(sf) = &input.stop_fx {
            let clean = StopFxKind::from_str_name(sf).as_str();
            conn.execute(
                "UPDATE loops SET stop_fx = ?2 WHERE id = ?1",
                params![input.id, clean],
            )?;
        }
        if let Some(sb) = input.stop_fx_beats {
            let clamped = if sb.is_finite() {
                sb.clamp(0.25, 8.0) as f64
            } else {
                default_stop_fx_beats() as f64
            };
            conn.execute(
                "UPDATE loops SET stop_fx_beats = ?2 WHERE id = ?1",
                params![input.id, clamped],
            )?;
        }
        if let Some(sd) = input.stop_fx_decay {
            let clamped = if sd.is_finite() {
                sd.clamp(0.0, 1.0) as f64
            } else {
                default_stop_fx_decay() as f64
            };
            conn.execute(
                "UPDATE loops SET stop_fx_decay = ?2 WHERE id = ?1",
                params![input.id, clamped],
            )?;
        }
        if let Some(ib) = input.intro_beats {
            let clamped = if ib.is_finite() { ib.clamp(0.0, 64.0) } else { 0.0 };
            conn.execute(
                "UPDATE loops SET intro_beats = ?2 WHERE id = ?1",
                params![input.id, clamped],
            )?;
        }
        if let Some(ob) = input.outro_beats {
            let clamped = if ob.is_finite() { ob.clamp(0.0, 64.0) } else { 0.0 };
            conn.execute(
                "UPDATE loops SET outro_beats = ?2 WHERE id = ?1",
                params![input.id, clamped],
            )?;
        }
        let _ = touch_track_by_loop_conn(&conn, &input.id);
        Ok(())
    }

    pub fn create_custom_loop(&self, input: &NewLoopInput) -> Result<String> {
        let conn = self.conn.lock().unwrap();
        let next_slot: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(slot_order) + 1, 0) FROM loops WHERE track_id = ?1 AND stem_type = ?2",
                params![input.track_id, input.stem_type],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let id = format!(
            "{}_{}_sample_{}",
            input.track_id,
            input.stem_type,
            &uuid::Uuid::new_v4().simple().to_string()[..6]
        );
        let active_stems_json = input
            .active_stems
            .as_deref()
            .map(|stems| serialize_active_stems(&input.stem_type, stems));
        let bpm_override = input.bpm_override.map(|b| b.clamp(40.0, 240.0));
        let camelot_override = input
            .camelot_override
            .as_deref()
            .map(|c| c.trim().to_ascii_uppercase())
            .filter(|c| !c.is_empty());
        let key_sync = if input.key_sync.unwrap_or(true) { 1 } else { 0 };
        let play_mode = input
            .play_mode
            .as_deref()
            .map(|s| SamplePlayMode::from_str_name(s).as_str())
            .unwrap_or("loop");
        let quantize_oneshot = if input.quantize_oneshot.unwrap_or(false) { 1 } else { 0 };
        let warp_enabled = if input.warp_enabled.unwrap_or(true) { 1 } else { 0 };
        let color = input
            .color
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let prep_slot = input.prep_slot.map(|v| v as i64);
        let stop_fx = input
            .stop_fx
            .as_deref()
            .map(|s| StopFxKind::from_str_name(s).as_str())
            .unwrap_or("none");
        let stop_fx_beats = input
            .stop_fx_beats
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.25, 8.0))
            .unwrap_or_else(default_stop_fx_beats) as f64;
        let stop_fx_decay = input
            .stop_fx_decay
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 1.0))
            .unwrap_or_else(default_stop_fx_decay) as f64;
        let intro_beats = input
            .intro_beats
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 64.0))
            .unwrap_or(0.0);
        let outro_beats = input
            .outro_beats
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 64.0))
            .unwrap_or(0.0);
        conn.execute(
            "INSERT INTO loops (
                id, track_id, stem_type, slot_order, label, lyrics_text,
                start_beat, end_beat, bar_count, pickup_ms, energy_score,
                seam_score, warp_mode, is_pinned, is_hidden, active_stems_json,
                bpm_override, camelot_override, key_sync, play_mode,
                quantize_oneshot, warp_enabled, start_sec, end_sec, color, prep_slot,
                stop_fx, stop_fx_beats, stop_fx_decay, intro_beats, outro_beats
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0.5, 0.9, 'beat_lock', 1, 0, ?11,
                ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26
            )",
            params![
                id,
                input.track_id,
                input.stem_type,
                next_slot,
                input.label,
                input.lyrics_text,
                input.start_beat as i64,
                input.end_beat as i64,
                input.bar_count.max(1) as i64,
                input.pickup_ms,
                active_stems_json,
                bpm_override,
                camelot_override,
                key_sync,
                play_mode,
                quantize_oneshot,
                warp_enabled,
                input.start_sec,
                input.end_sec,
                color,
                prep_slot,
                stop_fx,
                stop_fx_beats,
                stop_fx_decay,
                intro_beats,
                outro_beats,
            ],
        )?;
        let _ = touch_track_conn(&conn, &input.track_id);
        Ok(id)
    }

    pub fn duplicate_loop(&self, loop_id: &str) -> Result<String> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;

        struct SourceLoopRow {
            track_id: String,
            stem_type: String,
            label: String,
            lyrics_text: Option<String>,
            start_beat: i64,
            end_beat: i64,
            bar_count: i64,
            pickup_ms: f64,
            energy_score: f64,
            seam_score: f64,
            warp_mode: String,
            active_stems_json: Option<String>,
            intro_beats: f64,
            outro_beats: f64,
        }

        let source = tx
            .query_row(
                "SELECT track_id, stem_type, label, lyrics_text,
                        start_beat, end_beat, bar_count, pickup_ms,
                        energy_score, seam_score, warp_mode, active_stems_json,
                        COALESCE(intro_beats, 0.0), COALESCE(outro_beats, 0.0)
                 FROM loops WHERE id = ?1",
                params![loop_id],
                |r| {
                    Ok(SourceLoopRow {
                        track_id: r.get(0)?,
                        stem_type: r.get(1)?,
                        label: r.get(2)?,
                        lyrics_text: r.get(3)?,
                        start_beat: r.get(4)?,
                        end_beat: r.get(5)?,
                        bar_count: r.get(6)?,
                        pickup_ms: r.get(7)?,
                        energy_score: r.get(8)?,
                        seam_score: r.get(9)?,
                        warp_mode: r.get(10)?,
                        active_stems_json: r.get(11)?,
                        intro_beats: r.get(12)?,
                        outro_beats: r.get(13)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(|| anyhow::anyhow!("Sample not found: {loop_id}"))?;

        let existing: Vec<(String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT id, label FROM loops
                 WHERE track_id = ?1 AND stem_type = ?2
                 ORDER BY slot_order ASC, rowid ASC",
            )?;
            let rows = stmt.query_map(params![source.track_id, source.stem_type], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
            rows.filter_map(Result::ok).collect()
        };

        if existing.len() >= 8 {
            anyhow::bail!("Stem column is full (8/8 slots)");
        }

        let existing_labels: HashSet<String> = existing.iter().map(|(_, lbl)| lbl.clone()).collect();
        let copy_label = next_copy_label(&source.label, &existing_labels);

        let new_id = format!(
            "{}_{}_custom_{}",
            source.track_id,
            source.stem_type,
            &uuid::Uuid::new_v4().simple().to_string()[..6]
        );

        let src_idx = existing
            .iter()
            .position(|(id, _)| id == loop_id)
            .unwrap_or(existing.len().saturating_sub(1));
        let insert_idx = (src_idx + 1).min(existing.len());

        tx.execute(
            "INSERT INTO loops (
                id, track_id, stem_type, slot_order, label, lyrics_text,
                start_beat, end_beat, bar_count, pickup_ms, energy_score,
                seam_score, warp_mode, is_pinned, is_hidden, section_index, active_stems_json,
                intro_beats, outro_beats
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 1, 0, NULL, ?14, ?15, ?16)",
            params![
                new_id,
                source.track_id,
                source.stem_type,
                insert_idx as i64,
                copy_label,
                source.lyrics_text,
                source.start_beat,
                source.end_beat,
                source.bar_count.max(1),
                source.pickup_ms,
                source.energy_score,
                source.seam_score,
                source.warp_mode,
                source.active_stems_json,
                source.intro_beats,
                source.outro_beats,
            ],
        )?;

        let mut ordered_ids: Vec<String> = existing.into_iter().map(|(id, _)| id).collect();
        ordered_ids.insert(insert_idx, new_id.clone());
        for (idx, lid) in ordered_ids.iter().enumerate() {
            tx.execute(
                "UPDATE loops SET slot_order = ?1 WHERE id = ?2",
                params![idx as i64, lid],
            )?;
        }

        touch_track_conn(&tx, &source.track_id)?;
        tx.commit()?;
        Ok(new_id)
    }

    pub fn delete_loop(&self, loop_id: &str) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let scope: Option<(String, String)> = tx
            .query_row(
                "SELECT track_id, stem_type FROM loops WHERE id = ?1",
                params![loop_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        tx.execute("DELETE FROM loops WHERE id = ?1", params![loop_id])?;
        if let Some((track_id, stem_type)) = scope {
            let remaining: Vec<String> = {
                let mut stmt = tx.prepare(
                    "SELECT id FROM loops
                     WHERE track_id = ?1 AND stem_type = ?2
                     ORDER BY slot_order ASC, rowid ASC",
                )?;
                let rows = stmt.query_map(params![track_id, stem_type], |r| r.get(0))?;
                rows.filter_map(Result::ok).collect()
            };
            for (idx, lid) in remaining.iter().enumerate() {
                tx.execute(
                    "UPDATE loops SET slot_order = ?1 WHERE id = ?2",
                    params![idx as i64, lid],
                )?;
            }
            touch_track_conn(&tx, &track_id)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn reorder_loops(&self, track_id: &str, stem_type: &str, ordered_ids: &[String]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for (idx, lid) in ordered_ids.iter().enumerate().take(8) {
            tx.execute(
                "UPDATE loops SET slot_order = ?1 WHERE id = ?2 AND track_id = ?3 AND stem_type = ?4",
                params![idx as i64, lid, track_id, stem_type],
            )?;
        }
        touch_track_conn(&tx, track_id)?;
        tx.commit()?;
        Ok(())
    }

    /// Persist flat Prep Editor pad slot indices (`0..15`) for samples belonging to `track_id`.
    pub fn set_prep_slots(&self, track_id: &str, assignments: &[PrepSlotAssignment]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for item in assignments {
            tx.execute(
                "UPDATE loops SET prep_slot = ?1 WHERE id = ?2 AND track_id = ?3",
                params![item.prep_slot as i64, item.id, track_id],
            )?;
        }
        touch_track_conn(&tx, track_id)?;
        tx.commit()?;
        Ok(())
    }

    /// Duplicate a sample directly into a specific flat Prep pad slot, copying all sample settings.
    pub fn duplicate_loop_to_slot(&self, loop_id: &str, prep_slot: usize) -> Result<String> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;

        struct FullSourceLoop {
            track_id: String,
            stem_type: String,
            label: String,
            lyrics_text: Option<String>,
            start_beat: i64,
            end_beat: i64,
            bar_count: i64,
            pickup_ms: f64,
            energy_score: f64,
            seam_score: f64,
            warp_mode: String,
            active_stems_json: Option<String>,
            bpm_override: Option<f64>,
            camelot_override: Option<String>,
            musical_key_override: Option<String>,
            key_sync: i32,
            play_mode: String,
            quantize_oneshot: i32,
            warp_enabled: i32,
            start_sec: Option<f64>,
            end_sec: Option<f64>,
            color: Option<String>,
            stop_fx: String,
            stop_fx_beats: f64,
            stop_fx_decay: f64,
            intro_beats: f64,
            outro_beats: f64,
        }

        let source = tx
            .query_row(
                "SELECT track_id, stem_type, label, lyrics_text,
                        start_beat, end_beat, bar_count, pickup_ms,
                        energy_score, seam_score, warp_mode, active_stems_json,
                        bpm_override, camelot_override, musical_key_override,
                        COALESCE(key_sync, 1), COALESCE(play_mode, 'loop'),
                        COALESCE(quantize_oneshot, 0), COALESCE(warp_enabled, 1),
                        start_sec, end_sec, color,
                        COALESCE(stop_fx, 'none'), COALESCE(stop_fx_beats, 0.75), COALESCE(stop_fx_decay, 0.62),
                        COALESCE(intro_beats, 0.0), COALESCE(outro_beats, 0.0)
                 FROM loops WHERE id = ?1",
                params![loop_id],
                |r| {
                    Ok(FullSourceLoop {
                        track_id: r.get(0)?,
                        stem_type: r.get(1)?,
                        label: r.get(2)?,
                        lyrics_text: r.get(3)?,
                        start_beat: r.get(4)?,
                        end_beat: r.get(5)?,
                        bar_count: r.get(6)?,
                        pickup_ms: r.get(7)?,
                        energy_score: r.get(8)?,
                        seam_score: r.get(9)?,
                        warp_mode: r.get(10)?,
                        active_stems_json: r.get(11)?,
                        bpm_override: r.get(12)?,
                        camelot_override: r.get(13)?,
                        musical_key_override: r.get(14)?,
                        key_sync: r.get(15)?,
                        play_mode: r.get(16)?,
                        quantize_oneshot: r.get(17)?,
                        warp_enabled: r.get(18)?,
                        start_sec: r.get(19)?,
                        end_sec: r.get(20)?,
                        color: r.get(21)?,
                        stop_fx: r.get(22)?,
                        stop_fx_beats: r.get(23)?,
                        stop_fx_decay: r.get(24)?,
                        intro_beats: r.get(25)?,
                        outro_beats: r.get(26)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(|| anyhow::anyhow!("Sample not found: {loop_id}"))?;

        let existing_labels: HashSet<String> = {
            let mut stmt = tx.prepare("SELECT label FROM loops WHERE track_id = ?1")?;
            let rows = stmt.query_map(params![source.track_id], |r| r.get::<_, String>(0))?;
            rows.filter_map(Result::ok).collect()
        };
        let copy_label = next_copy_label(&source.label, &existing_labels);

        let next_slot_order: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(slot_order) + 1, 0) FROM loops WHERE track_id = ?1 AND stem_type = ?2",
                params![source.track_id, source.stem_type],
                |r| r.get(0),
            )
            .unwrap_or(0);

        let new_id = format!(
            "{}_{}_sample_{}",
            source.track_id,
            source.stem_type,
            &uuid::Uuid::new_v4().simple().to_string()[..6]
        );

        tx.execute(
            "INSERT INTO loops (
                id, track_id, stem_type, slot_order, label, lyrics_text,
                start_beat, end_beat, bar_count, pickup_ms, energy_score,
                seam_score, warp_mode, is_pinned, is_hidden, section_index, active_stems_json,
                bpm_override, camelot_override, musical_key_override, key_sync,
                play_mode, quantize_oneshot, warp_enabled, start_sec, end_sec, color, prep_slot,
                stop_fx, stop_fx_beats, stop_fx_decay, intro_beats, outro_beats
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 1, 0, NULL, ?14,
                ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30
            )",
            params![
                new_id,
                source.track_id,
                source.stem_type,
                next_slot_order,
                copy_label,
                source.lyrics_text,
                source.start_beat,
                source.end_beat,
                source.bar_count.max(1),
                source.pickup_ms,
                source.energy_score,
                source.seam_score,
                source.warp_mode,
                source.active_stems_json,
                source.bpm_override,
                source.camelot_override,
                source.musical_key_override,
                source.key_sync,
                source.play_mode,
                source.quantize_oneshot,
                source.warp_enabled,
                source.start_sec,
                source.end_sec,
                source.color,
                prep_slot as i64,
                source.stop_fx,
                source.stop_fx_beats,
                source.stop_fx_decay,
                source.intro_beats,
                source.outro_beats,
            ],
        )?;

        touch_track_conn(&tx, &source.track_id)?;
        tx.commit()?;
        Ok(new_id)
    }

    pub fn delete_track(&self, track_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM tracks WHERE id = ?1", params![track_id])?;
        Ok(())
    }

    pub fn set_loop_clip_info(
        &self,
        loop_id: &str,
        clip_dir: Option<&str>,
        clip_offset_sec: f64,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let safe_offset = if clip_offset_sec.is_finite() && clip_offset_sec > 0.0 {
            clip_offset_sec
        } else {
            0.0
        };
        conn.execute(
            "UPDATE loops SET clip_dir = ?1, clip_offset_sec = ?2 WHERE id = ?3",
            params![clip_dir, safe_offset, loop_id],
        )?;
        Ok(())
    }

    pub fn get_loop_clip_info(&self, loop_id: &str) -> Result<Option<(Option<String>, f64)>> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT clip_dir, COALESCE(clip_offset_sec, 0.0) FROM loops WHERE id = ?1",
                params![loop_id],
                |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, f64>(1)?)),
            )
            .optional()?;
        Ok(row)
    }

    pub fn get_track_id_for_loop(&self, loop_id: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        let tid = conn
            .query_row(
                "SELECT track_id FROM loops WHERE id = ?1",
                params![loop_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        Ok(tid)
    }

    pub fn get_track_loop_ids(&self, track_id: &str) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT id FROM loops WHERE track_id = ?1")?;
        let rows = stmt.query_map(params![track_id], |r| r.get::<_, String>(0))?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    pub fn get_track_stems_dir(&self, track_id: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        let sd = conn
            .query_row(
                "SELECT stems_dir FROM tracks WHERE id = ?1",
                params![track_id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        Ok(sd)
    }

    pub fn clear_track_stems_dir(&self, track_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE tracks SET stems_dir = NULL WHERE id = ?1",
            params![track_id],
        )?;
        Ok(())
    }

    pub fn all_track_ids(&self) -> Result<HashSet<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT id FROM tracks")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    pub fn all_loop_ids(&self) -> Result<HashSet<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT id FROM loops")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    pub fn find_tracks_by_file_path(&self, file_path: &str) -> Result<Vec<(String, Option<String>)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, stems_dir FROM tracks WHERE file_path = ?1",
        )?;
        let rows = stmt.query_map(params![file_path], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    /// List tracks ordered from most-recently-touched to oldest for ephemeral Prep stem pruning.
    pub fn list_tracks_for_stem_pruning(&self) -> Result<Vec<TrackPruneCandidate>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT t.id, t.file_path, t.stems_dir,
                    (SELECT COUNT(*) FROM loops l WHERE l.track_id = t.id) AS loop_count,
                    (SELECT COUNT(*) FROM loops l WHERE l.track_id = t.id AND (l.clip_dir IS NULL OR l.clip_dir = '')) AS unbaked_count
             FROM tracks t
             ORDER BY COALESCE(t.last_touched_at, t.created_at, '') DESC, t.rowid DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(TrackPruneCandidate {
                id: r.get(0)?,
                file_path: r.get(1)?,
                stems_dir: r.get(2)?,
                loop_count: r.get::<_, i64>(3)?.max(0) as usize,
                unbaked_loop_count: r.get::<_, i64>(4)?.max(0) as usize,
            })
        })?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    pub fn rename_file_path_records(
        &self,
        old_path: &str,
        new_path: &str,
        new_title: &str,
    ) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE tracks SET file_path = ?1, title = ?2 WHERE file_path = ?3",
            params![new_path, new_title, old_path],
        )?;
        tx.execute(
            "UPDATE file_meta_cache SET file_path = ?1 WHERE file_path = ?2",
            params![new_path, old_path],
        )?;
        tx.execute(
            "UPDATE track_colors SET file_path = ?1 WHERE file_path = ?2",
            params![new_path, old_path],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete_file_path_records(&self, file_path: &str) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM tracks WHERE file_path = ?1", params![file_path])?;
        tx.execute(
            "DELETE FROM file_meta_cache WHERE file_path = ?1",
            params![file_path],
        )?;
        tx.execute(
            "DELETE FROM track_colors WHERE file_path = ?1",
            params![file_path],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn list_mashup_sets(&self) -> Result<Vec<MashupSetDto>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, master_bpm, master_camelot, decks_state_json, scenes_json, updated_at
             FROM mashup_sets ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            let decks_str: String = r.get(4)?;
            let scenes_str: String = r.get(5)?;
            Ok(MashupSetDto {
                id: r.get(0)?,
                name: r.get(1)?,
                master_bpm: r.get::<_, Option<f64>>(2)?.unwrap_or(124.0),
                master_camelot: r.get::<_, Option<String>>(3)?.unwrap_or_else(|| "8A".into()),
                lanes_state: serde_json::from_str(&decks_str).unwrap_or(serde_json::Value::Null),
                scenes: serde_json::from_str(&scenes_str).unwrap_or_default(),
                updated_at: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
            })
        })?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    pub fn save_mashup_set(&self, set: &MashupSetDto) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO mashup_sets (id, name, master_bpm, master_camelot, decks_state_json, scenes_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               master_bpm = excluded.master_bpm,
               master_camelot = excluded.master_camelot,
               decks_state_json = excluded.decks_state_json,
               scenes_json = excluded.scenes_json",
            params![
                set.id,
                set.name,
                set.master_bpm,
                set.master_camelot,
                serde_json::to_string(&set.lanes_state)?,
                serde_json::to_string(&set.scenes)?,
                now,
            ],
        )?;
        Ok(())
    }

    pub fn rename_mashup_set(&self, set_id: &str, name: &str) -> Result<Option<MashupSetDto>> {
        let conn = self.conn.lock().unwrap();
        let changed = conn.execute(
            "UPDATE mashup_sets SET name = ?2 WHERE id = ?1",
            params![set_id, name],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        let mut stmt = conn.prepare(
            "SELECT id, name, master_bpm, master_camelot, decks_state_json, scenes_json, updated_at
             FROM mashup_sets WHERE id = ?1",
        )?;
        let set = stmt
            .query_row(params![set_id], |r| {
                let decks_str: String = r.get(4)?;
                let scenes_str: String = r.get(5)?;
                Ok(MashupSetDto {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    master_bpm: r.get::<_, Option<f64>>(2)?.unwrap_or(124.0),
                    master_camelot: r.get::<_, Option<String>>(3)?.unwrap_or_else(|| "8A".into()),
                    lanes_state: serde_json::from_str(&decks_str)
                        .unwrap_or(serde_json::Value::Null),
                    scenes: serde_json::from_str(&scenes_str).unwrap_or_default(),
                    updated_at: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                })
            })
            .optional()?;
        Ok(set)
    }

    pub fn delete_mashup_set(&self, set_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM mashup_sets WHERE id = ?1", params![set_id])?;
        Ok(())
    }

    pub fn get_setting(&self, key: &str) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT value_json FROM app_settings WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn set_setting(&self, key: &str, value_json: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO app_settings (key, value_json) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json",
            params![key, value_json],
        )?;
        Ok(())
    }

    pub fn get_all_cached_file_metas(&self) -> HashMap<String, CachedFileMeta> {
        let conn = self.conn.lock().unwrap();
        let mut out = HashMap::new();
        let Ok(mut stmt) = conn.prepare(
            "SELECT file_path, file_size, mtime_sec, title, artist, duration_sec,
                    tag_bpm, tag_key, has_artwork, artwork_key, added_at
             FROM file_meta_cache",
        ) else {
            return out;
        };
        let Ok(rows) = stmt.query_map([], |r| {
            Ok(CachedFileMeta {
                file_path: r.get(0)?,
                file_size: r.get::<_, i64>(1)?.max(0) as u64,
                mtime_sec: r.get::<_, i64>(2)?.max(0) as u64,
                title: r.get(3)?,
                artist: r.get(4)?,
                duration_sec: r.get::<_, Option<f64>>(5)?.unwrap_or(0.0),
                tag_bpm: r.get(6)?,
                tag_key: r.get(7)?,
                has_artwork: r.get::<_, i32>(8)? != 0,
                artwork_key: r.get(9)?,
                added_at: r.get(10)?,
            })
        }) else {
            return out;
        };
        for m in rows.flatten() {
            out.insert(m.file_path.clone(), m);
        }
        out
    }

    pub fn put_cached_file_metas_batch(&self, items: &[CachedFileMeta]) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO file_meta_cache (
                    file_path, file_size, mtime_sec, title, artist, duration_sec,
                    tag_bpm, tag_key, has_artwork, artwork_key, added_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )?;
            for m in items {
                stmt.execute(params![
                    m.file_path,
                    m.file_size as i64,
                    m.mtime_sec as i64,
                    m.title,
                    m.artist,
                    m.duration_sec,
                    m.tag_bpm,
                    m.tag_key,
                    if m.has_artwork { 1 } else { 0 },
                    m.artwork_key,
                    m.added_at,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn get_all_track_colors(&self) -> HashMap<String, String> {
        let conn = self.conn.lock().unwrap();
        let mut out = HashMap::new();
        let Ok(mut stmt) = conn.prepare("SELECT file_path, color FROM track_colors") else {
            return out;
        };
        let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        else {
            return out;
        };
        for (fp, c) in rows.flatten() {
            out.insert(fp, c);
        }
        out
    }

    pub fn set_track_color(&self, file_path: &str, color: Option<&str>) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        match color.map(str::trim).filter(|s| !s.is_empty()) {
            Some(c) => {
                conn.execute(
                    "INSERT INTO track_colors (file_path, color) VALUES (?1, ?2)
                     ON CONFLICT(file_path) DO UPDATE SET color = excluded.color",
                    params![file_path, c],
                )?;
            }
            None => {
                conn.execute(
                    "DELETE FROM track_colors WHERE file_path = ?1",
                    params![file_path],
                )?;
            }
        }
        Ok(())
    }

    pub fn djay_file_cache_count(&self) -> usize {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT COUNT(*) FROM djay_file_cache", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0)
            .max(0) as usize
    }

    pub fn get_all_djay_file_cache(&self) -> HashMap<String, DjayCachedMeta> {
        let conn = self.conn.lock().unwrap();
        let mut out = HashMap::new();
        let Ok(mut stmt) = conn.prepare(
            "SELECT file_path, avg_bpm, is_variable_bpm, musical_key, camelot_key, num_beats, had_manual_edits
             FROM djay_file_cache",
        ) else {
            return out;
        };
        let Ok(rows) = stmt.query_map([], |r| {
            Ok(DjayCachedMeta {
                file_path: r.get(0)?,
                avg_bpm: r.get(1)?,
                is_variable_bpm: r.get::<_, Option<i32>>(2)?.unwrap_or(0) != 0,
                musical_key: r.get(3)?,
                camelot_key: r.get(4)?,
                num_beats: r.get::<_, Option<i64>>(5)?.unwrap_or(0).max(0) as usize,
                had_manual_edits: r.get::<_, Option<i32>>(6)?.unwrap_or(0) != 0,
            })
        }) else {
            return out;
        };
        for m in rows.flatten() {
            out.insert(m.file_path.clone(), m);
        }
        out
    }

    /// Insert a synthesized/demo track + beatgrid + loops directly into SQLite (used by Demo Seeder).
    #[allow(clippy::too_many_arguments)]
    pub fn insert_track_bundle(
        &self,
        id: &str,
        file_path: &str,
        title: &str,
        artist: &str,
        duration_sec: f64,
        avg_bpm: f64,
        musical_key: &str,
        camelot_key: &str,
        is_variable_bpm: bool,
        stems_dir: &str,
        beat_times: &[f64],
        downbeat_indices: &[usize],
        sections: &[SectionDto],
        loops: &[LoopDto],
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT OR REPLACE INTO tracks (
                id, file_path, title, artist, duration_sec, avg_bpm, musical_key,
                camelot_key, is_variable_bpm, stems_dir, analysis_status, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'ready', ?11)",
            params![
                id,
                file_path,
                title,
                artist,
                duration_sec,
                avg_bpm,
                musical_key,
                camelot_key,
                if is_variable_bpm { 1 } else { 0 },
                stems_dir,
                now,
            ],
        )?;
        conn.execute(
            "INSERT OR REPLACE INTO beatgrids (track_id, beat_times_json, downbeat_indices_json, sections_json)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                id,
                serde_json::to_string(beat_times)?,
                serde_json::to_string(downbeat_indices)?,
                serde_json::to_string(sections)?,
            ],
        )?;
        conn.execute("DELETE FROM loops WHERE track_id = ?1", params![id])?;
        for lp in loops {
            let active_json = if lp.active_stems.is_empty() {
                None
            } else {
                Some(serialize_active_stems(&lp.stem_type, &lp.active_stems))
            };
            conn.execute(
                "INSERT INTO loops (
                    id, track_id, stem_type, slot_order, label, lyrics_text,
                    start_beat, end_beat, bar_count, pickup_ms, energy_score,
                    seam_score, warp_mode, is_pinned, is_hidden, active_stems_json,
                    section_index, stop_fx, stop_fx_beats, stop_fx_decay, intro_beats, outro_beats
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22)",
                params![
                    lp.id,
                    id,
                    lp.stem_type,
                    lp.slot_order as i64,
                    lp.label,
                    lp.lyrics_text,
                    lp.start_beat as i64,
                    lp.end_beat as i64,
                    lp.bar_count as i64,
                    lp.pickup_ms,
                    lp.energy_score as f64,
                    lp.seam_score as f64,
                    lp.warp_mode,
                    if lp.is_pinned { 1 } else { 0 },
                    if lp.is_hidden { 1 } else { 0 },
                    active_json,
                    lp.section_index.map(|v| v as i64),
                    StopFxKind::from_str_name(&lp.stop_fx).as_str(),
                    lp.stop_fx_beats.clamp(0.25, 8.0) as f64,
                    lp.stop_fx_decay.clamp(0.0, 1.0) as f64,
                    lp.intro_beats.clamp(0.0, 64.0),
                    lp.outro_beats.clamp(0.0, 64.0),
                ],
            )?;
        }
        Ok(())
    }

    // ========================================================================
    // Sample Packs (Multi-track shareable & installable collections)
    // ========================================================================

    pub fn list_sample_packs(&self) -> Result<Vec<SamplePackDto>> {
        let all_tracks = self.list_tracks()?;
        let tracks_by_id: HashMap<String, TrackDto> = all_tracks
            .into_iter()
            .map(|t| (t.id.clone(), t))
            .collect();

        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, author, description, tags_json, cover_artwork_key, accent_color,
                    version, source_kind, source_url, published_pack_id, published_url,
                    published_delete_token, published_at, created_at, updated_at
             FROM sample_packs
             ORDER BY updated_at DESC, name ASC",
        )?;

        let raw_packs: Vec<_> = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, Option<String>>(9)?,
                    r.get::<_, Option<String>>(10)?,
                    r.get::<_, Option<String>>(11)?,
                    r.get::<_, Option<String>>(12)?,
                    r.get::<_, Option<String>>(13)?,
                    r.get::<_, String>(14)?,
                    r.get::<_, String>(15)?,
                ))
            })?
            .filter_map(Result::ok)
            .collect();

        let mut track_link_stmt = conn.prepare(
            "SELECT track_id FROM sample_pack_tracks WHERE pack_id = ?1 ORDER BY position ASC",
        )?;

        let mut out = Vec::with_capacity(raw_packs.len());
        for (
            id,
            name,
            author,
            description,
            tags_json,
            cover_artwork_key,
            accent_color,
            version,
            source_kind,
            source_url,
            published_pack_id,
            published_url,
            published_delete_token,
            published_at,
            created_at,
            updated_at,
        ) in raw_packs
        {
            let track_ids: Vec<String> = track_link_stmt
                .query_map(params![&id], |r| r.get::<_, String>(0))?
                .filter_map(Result::ok)
                .collect();

            let mut tracks = Vec::with_capacity(track_ids.len());
            let mut bpm_min: Option<f64> = None;
            let mut bpm_max: Option<f64> = None;
            let mut keys_set: Vec<String> = Vec::new();
            let mut loop_count = 0usize;
            let mut total_size_bytes = 0u64;

            for tid in &track_ids {
                if let Some(t) = tracks_by_id.get(tid) {
                    if let Some(bpm) = t.avg_bpm.filter(|b| b.is_finite() && *b > 0.0) {
                        bpm_min = Some(bpm_min.map_or(bpm, |m| m.min(bpm)));
                        bpm_max = Some(bpm_max.map_or(bpm, |m| m.max(bpm)));
                    }
                    if let Some(cam) = t.camelot_key.as_deref().map(|s| s.trim().to_uppercase()) {
                        if !cam.is_empty() && !keys_set.contains(&cam) {
                            keys_set.push(cam);
                        }
                    }
                    loop_count += t.loop_count;
                    if let Some(sd) = t.stems_dir.as_deref() {
                        total_size_bytes += dir_stems_size_bytes(Path::new(sd));
                    }
                    tracks.push(t.clone());
                }
            }
            keys_set.sort();

            let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
            let has_publish_token = published_delete_token
                .as_deref()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);

            out.push(SamplePackDto {
                id,
                name,
                author,
                description,
                tags,
                cover_artwork_key,
                accent_color,
                version,
                source_kind,
                source_url,
                published_pack_id,
                published_url,
                published_at,
                has_publish_token,
                created_at,
                updated_at,
                track_count: tracks.len(),
                track_ids: tracks.iter().map(|t| t.id.clone()).collect(),
                tracks,
                loop_count,
                bpm_min,
                bpm_max,
                camelot_keys: keys_set,
                total_size_bytes,
            });
        }

        Ok(out)
    }

    pub fn get_sample_pack(&self, pack_id: &str) -> Result<SamplePackDto> {
        self.list_sample_packs()?
            .into_iter()
            .find(|p| p.id == pack_id)
            .ok_or_else(|| anyhow!("Sample pack not found: {pack_id}"))
    }

    pub fn get_sample_pack_publish_token(&self, pack_id: &str) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT published_delete_token FROM sample_packs WHERE id = ?1",
            params![pack_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()
        .ok()
        .flatten()
        .flatten()
        .filter(|s| !s.trim().is_empty())
    }

    pub fn find_sample_pack_by_published_id(&self, published_id: &str) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id FROM sample_packs WHERE published_pack_id = ?1 LIMIT 1",
            params![published_id],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn create_sample_pack(&self, input: &CreateSamplePackInput) -> Result<SamplePackDto> {
        let name = input.name.trim();
        if name.is_empty() {
            anyhow::bail!("Sample pack name is required");
        }
        let id = format!("pack_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let now = Utc::now().to_rfc3339();
        let author = input
            .author
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Local Studio")
            .to_string();
        let description = input
            .description
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let tags: Vec<String> = input
            .tags
            .clone()
            .unwrap_or_default()
            .into_iter()
            .map(|t| t.trim().trim_start_matches('#').to_string())
            .filter(|t| !t.is_empty())
            .collect();
        let version = input
            .version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("1.0.0")
            .to_string();
        let accent_color = input
            .accent_color
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| Some("blue".to_string()));

        {
            let mut conn = self.conn.lock().unwrap();
            let tx = conn.transaction()?;
            tx.execute(
                "INSERT INTO sample_packs (
                    id, name, author, description, tags_json, cover_artwork_key, accent_color,
                    version, source_kind, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7, 'local', ?8, ?8)",
                params![
                    id,
                    name,
                    author,
                    description,
                    serde_json::to_string(&tags)?,
                    accent_color,
                    version,
                    now,
                ],
            )?;
            let mut seen = std::collections::HashSet::new();
            let mut pos = 0i64;
            for tid in &input.track_ids {
                if seen.insert(tid.clone()) {
                    tx.execute(
                        "INSERT OR IGNORE INTO sample_pack_tracks (pack_id, track_id, position)
                         VALUES (?1, ?2, ?3)",
                        params![id, tid, pos],
                    )?;
                    pos += 1;
                }
            }
            tx.commit()?;
        }

        self.get_sample_pack(&id)
    }

    pub fn update_sample_pack(&self, input: &UpdateSamplePackInput) -> Result<SamplePackDto> {
        let now = Utc::now().to_rfc3339();
        {
            let mut conn = self.conn.lock().unwrap();
            let tx = conn.transaction()?;
            if let Some(name) = &input.name {
                let trimmed = name.trim();
                if !trimmed.is_empty() {
                    tx.execute(
                        "UPDATE sample_packs SET name = ?2, updated_at = ?3 WHERE id = ?1",
                        params![input.id, trimmed, now],
                    )?;
                }
            }
            if let Some(author) = &input.author {
                tx.execute(
                    "UPDATE sample_packs SET author = ?2, updated_at = ?3 WHERE id = ?1",
                    params![input.id, author.trim(), now],
                )?;
            }
            if let Some(desc) = &input.description {
                tx.execute(
                    "UPDATE sample_packs SET description = ?2, updated_at = ?3 WHERE id = ?1",
                    params![input.id, desc.trim(), now],
                )?;
            }
            if let Some(tags) = &input.tags {
                let cleaned: Vec<String> = tags
                    .iter()
                    .map(|t| t.trim().trim_start_matches('#').to_string())
                    .filter(|t| !t.is_empty())
                    .collect();
                tx.execute(
                    "UPDATE sample_packs SET tags_json = ?2, updated_at = ?3 WHERE id = ?1",
                    params![input.id, serde_json::to_string(&cleaned)?, now],
                )?;
            }
            if let Some(accent) = &input.accent_color {
                tx.execute(
                    "UPDATE sample_packs SET accent_color = ?2, updated_at = ?3 WHERE id = ?1",
                    params![input.id, accent.trim(), now],
                )?;
            }
            if let Some(ver) = &input.version {
                if !ver.trim().is_empty() {
                    tx.execute(
                        "UPDATE sample_packs SET version = ?2, updated_at = ?3 WHERE id = ?1",
                        params![input.id, ver.trim(), now],
                    )?;
                }
            }
            if let Some(cover_opt) = &input.cover_artwork_key {
                tx.execute(
                    "UPDATE sample_packs SET cover_artwork_key = ?2, updated_at = ?3 WHERE id = ?1",
                    params![input.id, cover_opt.as_deref(), now],
                )?;
            }
            if let Some(track_ids) = &input.track_ids {
                tx.execute(
                    "DELETE FROM sample_pack_tracks WHERE pack_id = ?1",
                    params![input.id],
                )?;
                let mut seen = std::collections::HashSet::new();
                let mut pos = 0i64;
                for tid in track_ids {
                    if seen.insert(tid.clone()) {
                        tx.execute(
                            "INSERT OR IGNORE INTO sample_pack_tracks (pack_id, track_id, position)
                             VALUES (?1, ?2, ?3)",
                            params![input.id, tid, pos],
                        )?;
                        pos += 1;
                    }
                }
                tx.execute(
                    "UPDATE sample_packs SET updated_at = ?2 WHERE id = ?1",
                    params![input.id, now],
                )?;
            }
            tx.commit()?;
        }
        self.get_sample_pack(&input.id)
    }

    pub fn add_tracks_to_sample_pack(
        &self,
        pack_id: &str,
        track_ids: &[String],
    ) -> Result<SamplePackDto> {
        let now = Utc::now().to_rfc3339();
        {
            let mut conn = self.conn.lock().unwrap();
            let tx = conn.transaction()?;
            let mut next_pos: i64 = tx
                .query_row(
                    "SELECT COALESCE(MAX(position) + 1, 0) FROM sample_pack_tracks WHERE pack_id = ?1",
                    params![pack_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            for tid in track_ids {
                let inserted = tx.execute(
                    "INSERT OR IGNORE INTO sample_pack_tracks (pack_id, track_id, position)
                     VALUES (?1, ?2, ?3)",
                    params![pack_id, tid, next_pos],
                )?;
                if inserted > 0 {
                    next_pos += 1;
                }
            }
            tx.execute(
                "UPDATE sample_packs SET updated_at = ?2 WHERE id = ?1",
                params![pack_id, now],
            )?;
            tx.commit()?;
        }
        self.get_sample_pack(pack_id)
    }

    pub fn remove_track_from_sample_pack(
        &self,
        pack_id: &str,
        track_id: &str,
    ) -> Result<SamplePackDto> {
        let now = Utc::now().to_rfc3339();
        {
            let mut conn = self.conn.lock().unwrap();
            let tx = conn.transaction()?;
            tx.execute(
                "DELETE FROM sample_pack_tracks WHERE pack_id = ?1 AND track_id = ?2",
                params![pack_id, track_id],
            )?;
            tx.execute(
                "UPDATE sample_packs SET updated_at = ?2 WHERE id = ?1",
                params![pack_id, now],
            )?;
            tx.commit()?;
        }
        self.get_sample_pack(pack_id)
    }

    pub fn set_sample_pack_publish_info(
        &self,
        pack_id: &str,
        published_pack_id: &str,
        published_url: &str,
        delete_token: &str,
    ) -> Result<SamplePackDto> {
        let now = Utc::now().to_rfc3339();
        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "UPDATE sample_packs
                 SET published_pack_id = ?2,
                     published_url = ?3,
                     published_delete_token = ?4,
                     published_at = ?5,
                     updated_at = ?5
                 WHERE id = ?1",
                params![pack_id, published_pack_id, published_url, delete_token, now],
            )?;
        }
        self.get_sample_pack(pack_id)
    }

    pub fn clear_sample_pack_publish_info(&self, pack_id: &str) -> Result<SamplePackDto> {
        let now = Utc::now().to_rfc3339();
        {
            let conn = self.conn.lock().unwrap();
            conn.execute(
                "UPDATE sample_packs
                 SET published_pack_id = NULL,
                     published_url = NULL,
                     published_delete_token = NULL,
                     published_at = NULL,
                     updated_at = ?2
                 WHERE id = ?1",
                params![pack_id, now],
            )?;
        }
        self.get_sample_pack(pack_id)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_installed_sample_pack(
        &self,
        pack_id: &str,
        name: &str,
        author: &str,
        description: &str,
        tags: &[String],
        cover_artwork_key: Option<&str>,
        accent_color: Option<&str>,
        version: &str,
        source_kind: &str,
        source_url: Option<&str>,
        published_pack_id: Option<&str>,
        published_url: Option<&str>,
        track_ids: &[String],
    ) -> Result<SamplePackDto> {
        let now = Utc::now().to_rfc3339();
        {
            let mut conn = self.conn.lock().unwrap();
            let tx = conn.transaction()?;
            tx.execute(
                "INSERT INTO sample_packs (
                    id, name, author, description, tags_json, cover_artwork_key, accent_color,
                    version, source_kind, source_url, published_pack_id, published_url,
                    created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13)
                 ON CONFLICT(id) DO UPDATE SET
                    name = excluded.name,
                    author = excluded.author,
                    description = excluded.description,
                    tags_json = excluded.tags_json,
                    cover_artwork_key = COALESCE(excluded.cover_artwork_key, sample_packs.cover_artwork_key),
                    accent_color = excluded.accent_color,
                    version = excluded.version,
                    source_kind = excluded.source_kind,
                    source_url = COALESCE(excluded.source_url, sample_packs.source_url),
                    published_pack_id = COALESCE(excluded.published_pack_id, sample_packs.published_pack_id),
                    published_url = COALESCE(excluded.published_url, sample_packs.published_url),
                    updated_at = excluded.updated_at",
                params![
                    pack_id,
                    name,
                    author,
                    description,
                    serde_json::to_string(tags)?,
                    cover_artwork_key,
                    accent_color,
                    version,
                    source_kind,
                    source_url,
                    published_pack_id,
                    published_url,
                    now,
                ],
            )?;
            tx.execute(
                "DELETE FROM sample_pack_tracks WHERE pack_id = ?1",
                params![pack_id],
            )?;
            for (pos, tid) in track_ids.iter().enumerate() {
                tx.execute(
                    "INSERT OR IGNORE INTO sample_pack_tracks (pack_id, track_id, position)
                     VALUES (?1, ?2, ?3)",
                    params![pack_id, tid, pos as i64],
                )?;
            }
            tx.commit()?;
        }
        self.get_sample_pack(pack_id)
    }

    /// Delete a sample pack. When `delete_exclusive_tracks` is true, also deletes any installed
    /// pack tracks (`id LIKE 'pack_%'`) that are not referenced by any other sample pack, and
    /// returns their `(track_id, stems_dir)` so the caller can remove stem files from disk.
    pub fn delete_sample_pack(
        &self,
        pack_id: &str,
        delete_exclusive_tracks: bool,
    ) -> Result<Vec<(String, Option<String>)>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;

        let mut removed_tracks = Vec::new();
        if delete_exclusive_tracks {
            let candidates: Vec<(String, Option<String>)> = {
                let mut stmt = tx.prepare(
                    "SELECT t.id, t.stems_dir
                     FROM sample_pack_tracks spt
                     JOIN tracks t ON t.id = spt.track_id
                     WHERE spt.pack_id = ?1
                       AND t.id LIKE 'pack_%'
                       AND NOT EXISTS (
                           SELECT 1 FROM sample_pack_tracks other
                           WHERE other.track_id = t.id AND other.pack_id != ?1
                       )",
                )?;
                let rows = stmt.query_map(params![pack_id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
                })?;
                rows.filter_map(Result::ok).collect()
            };
            for (tid, sd) in candidates {
                tx.execute("DELETE FROM tracks WHERE id = ?1", params![tid])?;
                removed_tracks.push((tid, sd));
            }
        }

        tx.execute("DELETE FROM sample_packs WHERE id = ?1", params![pack_id])?;
        tx.commit()?;
        Ok(removed_tracks)
    }

    pub fn get_pack_track_ids(&self, pack_id: &str) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT track_id FROM sample_pack_tracks WHERE pack_id = ?1 ORDER BY position ASC",
        )?;
        let rows = stmt.query_map(params![pack_id], |r| r.get::<_, String>(0))?;
        Ok(rows.filter_map(Result::ok).collect())
    }
}

fn fallback_grid_bpm(beat_times: &[f64]) -> Option<f64> {
    if beat_times.len() < 2 {
        return None;
    }
    let span = beat_times[beat_times.len() - 1] - beat_times[0];
    if span > 0.05 && span.is_finite() {
        let bpm = 60.0 * (beat_times.len() - 1) as f64 / span;
        if bpm.is_finite() && (40.0..=240.0).contains(&bpm) {
            return Some((bpm * 100.0).round() / 100.0);
        }
    }
    None
}

fn nearest_beat_index_f64(beat_times: &[f64], target_sec: f64) -> usize {
    let n = beat_times.len();
    if n <= 1 {
        return 0;
    }
    if target_sec <= beat_times[0] {
        return 0;
    }
    if target_sec >= beat_times[n - 1] {
        return n - 1;
    }
    let idx = beat_times.partition_point(|&t| t < target_sec);
    if idx == 0 {
        0
    } else if idx >= n {
        n - 1
    } else if (target_sec - beat_times[idx - 1]).abs() <= (beat_times[idx] - target_sec).abs() {
        idx - 1
    } else {
        idx
    }
}

fn dir_stems_size_bytes(stems_dir: &Path) -> u64 {
    let mut total = 0u64;
    for st in StemType::ALL {
        if let Ok(p) = resolve_stem_file(stems_dir, st) {
            if let Ok(m) = std::fs::metadata(p) {
                total = total.saturating_add(m.len());
            }
        }
    }
    total
}

#[derive(Debug, Clone)]
pub struct TrackPruneCandidate {
    pub id: String,
    pub file_path: String,
    pub stems_dir: Option<String>,
    pub loop_count: usize,
    pub unbaked_loop_count: usize,
}

/// Prefer a loop's baked sample-slice stem directory when present on disk;
/// otherwise fall back to the track's full-song stem paths with `clip_offset_sec = 0.0`.
pub fn resolve_loop_stem_paths(
    clip_dir: Option<&str>,
    clip_offset_sec: f64,
    track_stem_paths: &[Option<String>; 3],
) -> ([Option<String>; 3], f64) {
    if let Some(dir_str) = clip_dir.filter(|s| !s.trim().is_empty()) {
        let dir_path = Path::new(dir_str);
        if dir_path.is_dir() {
            let mut clip_paths: [Option<String>; 3] = [None, None, None];
            for st in StemType::ALL {
                if let Ok(p) = resolve_stem_file(dir_path, st) {
                    clip_paths[st.index()] = Some(p.to_string_lossy().to_string());
                }
            }
            if clip_paths.iter().any(|p| p.is_some()) {
                let offset = if clip_offset_sec.is_finite() && clip_offset_sec > 0.0 {
                    clip_offset_sec
                } else {
                    0.0
                };
                return (clip_paths, offset);
            }
        }
    }
    (track_stem_paths.clone(), 0.0)
}

pub fn resolve_stem_file(stems_dir: &Path, stem_type: StemType) -> Result<PathBuf> {
    let base = stem_type.as_str();
    for ext in ["flac", "wav", "aiff", "m4a", "mp3", "ogg"] {
        let p = stems_dir.join(format!("{base}.{ext}"));
        if p.is_file() {
            return Ok(p);
        }
    }
    if stem_type == StemType::Instrumental {
        for fallback in ["melody", "other", "bass"] {
            for ext in ["flac", "wav", "aiff", "m4a", "mp3", "ogg"] {
                let p = stems_dir.join(format!("{fallback}.{ext}"));
                if p.is_file() {
                    return Ok(p);
                }
            }
        }
    }
    Err(anyhow!(
        "Stem file for {} not found in {:?}",
        base,
        stems_dir
    ))
}

fn build_fts_query(raw: &str) -> String {
    raw.split_whitespace()
        .map(|tok| {
            let clean: String = tok
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '\'')
                .collect();
            if clean.is_empty() {
                String::new()
            } else {
                format!("{clean}*")
            }
        })
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn ensure_loops_active_stems_column(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(loops)")?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .filter_map(Result::ok)
        .collect();
    let migrations: [(&str, &str); 21] = [
        ("active_stems_json", "ALTER TABLE loops ADD COLUMN active_stems_json TEXT"),
        ("section_index", "ALTER TABLE loops ADD COLUMN section_index INTEGER"),
        ("bpm_override", "ALTER TABLE loops ADD COLUMN bpm_override REAL"),
        ("camelot_override", "ALTER TABLE loops ADD COLUMN camelot_override TEXT"),
        ("musical_key_override", "ALTER TABLE loops ADD COLUMN musical_key_override TEXT"),
        ("key_sync", "ALTER TABLE loops ADD COLUMN key_sync INTEGER DEFAULT 1"),
        ("play_mode", "ALTER TABLE loops ADD COLUMN play_mode TEXT DEFAULT 'loop'"),
        ("quantize_oneshot", "ALTER TABLE loops ADD COLUMN quantize_oneshot INTEGER DEFAULT 0"),
        ("warp_enabled", "ALTER TABLE loops ADD COLUMN warp_enabled INTEGER DEFAULT 1"),
        ("start_sec", "ALTER TABLE loops ADD COLUMN start_sec REAL"),
        ("end_sec", "ALTER TABLE loops ADD COLUMN end_sec REAL"),
        ("color", "ALTER TABLE loops ADD COLUMN color TEXT"),
        ("audio_file_path", "ALTER TABLE loops ADD COLUMN audio_file_path TEXT"),
        ("prep_slot", "ALTER TABLE loops ADD COLUMN prep_slot INTEGER"),
        ("stop_fx", "ALTER TABLE loops ADD COLUMN stop_fx TEXT DEFAULT 'none'"),
        ("stop_fx_beats", "ALTER TABLE loops ADD COLUMN stop_fx_beats REAL DEFAULT 0.75"),
        ("stop_fx_decay", "ALTER TABLE loops ADD COLUMN stop_fx_decay REAL DEFAULT 0.62"),
        ("intro_beats", "ALTER TABLE loops ADD COLUMN intro_beats REAL DEFAULT 0.0"),
        ("outro_beats", "ALTER TABLE loops ADD COLUMN outro_beats REAL DEFAULT 0.0"),
        ("clip_dir", "ALTER TABLE loops ADD COLUMN clip_dir TEXT"),
        ("clip_offset_sec", "ALTER TABLE loops ADD COLUMN clip_offset_sec REAL DEFAULT 0.0"),
    ];
    for (col_name, sql) in migrations {
        if !cols.iter().any(|c| c == col_name) {
            conn.execute(sql, [])?;
        }
    }
    let mut tstmt = conn.prepare("PRAGMA table_info(tracks)")?;
    let tcols: Vec<String> = tstmt
        .query_map([], |r| r.get::<_, String>(1))?
        .filter_map(Result::ok)
        .collect();
    if !tcols.iter().any(|c| c == "integrated_lufs") {
        conn.execute("ALTER TABLE tracks ADD COLUMN integrated_lufs REAL", [])?;
    }
    if !tcols.iter().any(|c| c == "last_touched_at") {
        conn.execute("ALTER TABLE tracks ADD COLUMN last_touched_at TEXT", [])?;
    }
    let mut wf_stmt = conn.prepare("PRAGMA table_info(waveform_cache)")?;
    let wf_cols: Vec<String> = wf_stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .filter_map(Result::ok)
        .collect();
    drop(wf_stmt);
    if !wf_cols.iter().any(|c| c == "instrumental_json") {
        conn.execute_batch(
            "DROP TABLE IF EXISTS waveform_cache;
             CREATE TABLE waveform_cache (
                 track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                 bins INTEGER NOT NULL,
                 fingerprint TEXT NOT NULL,
                 duration_sec REAL NOT NULL,
                 drums_json TEXT NOT NULL,
                 instrumental_json TEXT NOT NULL,
                 vocals_json TEXT NOT NULL,
                 PRIMARY KEY (track_id, bins)
             );",
        )?;
    }
    Ok(())
}

fn row_to_track_dto(r: &rusqlite::Row<'_>) -> rusqlite::Result<TrackDto> {
    let file_path: String = r.get(1)?;
    let fallback_title = Path::new(&file_path)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "Untitled".into());
    Ok(TrackDto {
        id: r.get(0)?,
        file_path,
        title: r.get::<_, Option<String>>(2)?.unwrap_or(fallback_title),
        artist: r.get(3)?,
        duration_sec: r.get::<_, Option<f64>>(4)?.unwrap_or(0.0),
        avg_bpm: r.get(5)?,
        musical_key: r.get(6)?,
        camelot_key: r.get(7)?,
        is_variable_bpm: r.get::<_, Option<i32>>(8)?.unwrap_or(0) != 0,
        integrated_lufs: r.get(14)?,
        stems_dir: r.get(9)?,
        analysis_status: r.get::<_, Option<String>>(10)?.unwrap_or_else(|| "ready".into()),
        created_at: r.get(11)?,
        last_touched_at: r.get(15)?,
        loop_count: r.get::<_, i64>(12)?.max(0) as usize,
        artwork_key: r.get(13)?,
    })
}

fn touch_track_conn(conn: &Connection, track_id: &str) -> Result<()> {
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "UPDATE tracks SET last_touched_at = ?2 WHERE id = ?1",
        params![track_id, now],
    )?;
    Ok(())
}

fn touch_track_by_loop_conn(conn: &Connection, loop_id: &str) -> Result<()> {
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "UPDATE tracks SET last_touched_at = ?2
         WHERE id = (SELECT track_id FROM loops WHERE id = ?1)",
        params![loop_id, now],
    )?;
    Ok(())
}

fn parse_active_stems_strings(primary: &str, raw_json: Option<&str>) -> Vec<String> {
    let primary_stem = StemType::from_str_name(primary).unwrap_or(StemType::Drums);
    let parsed: Vec<StemType> = raw_json
        .and_then(|j| serde_json::from_str::<Vec<String>>(j).ok())
        .map(|items| {
            items
                .iter()
                .filter_map(|s| StemType::from_str_name(s))
                .collect()
        })
        .unwrap_or_default();
    canonicalize_active_stems(primary_stem, &parsed)
        .into_iter()
        .map(|s| s.as_str().to_string())
        .collect()
}

fn serialize_active_stems(primary: &str, stems: &[String]) -> String {
    let primary_stem = StemType::from_str_name(primary).unwrap_or(StemType::Drums);
    let parsed: Vec<StemType> = stems
        .iter()
        .filter_map(|s| StemType::from_str_name(s))
        .collect();
    let canonical: Vec<&'static str> = canonicalize_active_stems(primary_stem, &parsed)
        .into_iter()
        .map(|s| s.as_str())
        .collect();
    serde_json::to_string(&canonical).unwrap_or_else(|_| format!("[\"{}\"]", primary_stem.as_str()))
}

fn next_copy_label(source_label: &str, existing_labels: &HashSet<String>) -> String {
    let trimmed = source_label.trim();
    let base = if let Some(prefix) = trimmed.strip_suffix(" (Copy)") {
        prefix.trim_end()
    } else if let Some(prefix) = trimmed.strip_suffix(')') {
        if let Some(idx) = prefix.rfind(" (Copy ") {
            let num_part = &prefix[idx + " (Copy ".len()..];
            if !num_part.is_empty() && num_part.bytes().all(|b| b.is_ascii_digit()) {
                prefix[..idx].trim_end()
            } else {
                trimmed
            }
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    let base = if base.is_empty() { "Sample" } else { base };

    let first = format!("{base} (Copy)");
    if !existing_labels.contains(&first) {
        return first;
    }
    for n in 2..=999 {
        let candidate = format!("{base} (Copy {n})");
        if !existing_labels.contains(&candidate) {
            return candidate;
        }
    }
    format!("{base} (Copy)")
}

fn map_loop_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<LoopDto> {
    let track_bpm: Option<f64> = r.get(4)?;
    let track_camelot: Option<String> = r.get(5)?;
    let track_musical_key: Option<String> = r.get(6)?;
    let raw_stem: String = r.get(7)?;
    let stem_type = StemType::from_str_name(&raw_stem)
        .map(|s| s.as_str().to_string())
        .unwrap_or(raw_stem);
    let active_json: Option<String> = r.get(20)?;
    let active_stems = parse_active_stems_strings(&stem_type, active_json.as_deref());
    let section_index = r
        .get::<_, Option<i64>>(21)?
        .and_then(|v| usize::try_from(v).ok());
    let bpm_override: Option<f64> = r.get(22).ok().flatten();
    let camelot_override: Option<String> = r.get(23).ok().flatten();
    let musical_key_override: Option<String> = r.get(24).ok().flatten();
    let key_sync: bool = r.get::<_, Option<i32>>(25).ok().flatten().unwrap_or(1) != 0;
    let play_mode: String = r
        .get::<_, Option<String>>(26)
        .ok()
        .flatten()
        .unwrap_or_else(|| "loop".into());
    let quantize_oneshot: bool = r.get::<_, Option<i32>>(27).ok().flatten().unwrap_or(0) != 0;
    let warp_enabled: bool = r.get::<_, Option<i32>>(28).ok().flatten().unwrap_or(1) != 0;
    let start_sec: Option<f64> = r.get(29).ok().flatten();
    let end_sec: Option<f64> = r.get(30).ok().flatten();
    let color: Option<String> = r.get(31).ok().flatten();
    let prep_slot = r
        .get::<_, Option<i64>>(32)
        .ok()
        .flatten()
        .and_then(|v| usize::try_from(v).ok());
    let stop_fx: String = r
        .get::<_, Option<String>>(33)
        .ok()
        .flatten()
        .unwrap_or_else(|| "none".into());
    let stop_fx_beats: f32 = r
        .get::<_, Option<f64>>(34)
        .ok()
        .flatten()
        .map(|v| v as f32)
        .unwrap_or_else(default_stop_fx_beats);
    let stop_fx_decay: f32 = r
        .get::<_, Option<f64>>(35)
        .ok()
        .flatten()
        .map(|v| v as f32)
        .unwrap_or_else(default_stop_fx_decay);
    let intro_beats: f64 = r.get::<_, Option<f64>>(36).ok().flatten().unwrap_or(0.0).max(0.0);
    let outro_beats: f64 = r.get::<_, Option<f64>>(37).ok().flatten().unwrap_or(0.0).max(0.0);
    Ok(LoopDto {
        id: r.get(0)?,
        track_id: r.get(1)?,
        track_title: r.get::<_, Option<String>>(2)?.unwrap_or_else(|| "Untitled".into()),
        track_artist: r.get(3)?,
        track_bpm,
        track_camelot: track_camelot.clone(),
        track_musical_key: track_musical_key.clone(),
        bpm: bpm_override.or(track_bpm),
        camelot_key: camelot_override.clone().or(track_camelot),
        musical_key: musical_key_override.or(track_musical_key),
        bpm_override,
        camelot_override,
        key_sync,
        play_mode,
        quantize_oneshot,
        warp_enabled,
        start_sec,
        end_sec,
        color,
        stop_fx,
        stop_fx_beats,
        stop_fx_decay,
        stem_type,
        active_stems,
        slot_order: r.get::<_, i64>(8)?.max(0) as usize,
        prep_slot,
        label: r.get(9)?,
        lyrics_text: r.get(10)?,
        start_beat: r.get::<_, i64>(11)?.max(0) as usize,
        end_beat: r.get::<_, i64>(12)?.max(0) as usize,
        bar_count: r.get::<_, i64>(13)?.max(1) as usize,
        pickup_ms: r.get::<_, Option<f64>>(14)?.unwrap_or(0.0),
        intro_beats,
        outro_beats,
        clip_dir: r.get(38).ok().flatten(),
        clip_offset_sec: r.get::<_, Option<f64>>(39).ok().flatten().unwrap_or(0.0).max(0.0),
        energy_score: r.get::<_, f64>(15)? as f32,
        seam_score: r.get::<_, f64>(16)? as f32,
        warp_mode: r.get::<_, Option<String>>(17)?.unwrap_or_else(|| "beat_lock".into()),
        is_pinned: r.get::<_, Option<i32>>(18)?.unwrap_or(0) != 0,
        is_hidden: r.get::<_, Option<i32>>(19)?.unwrap_or(0) != 0,
        section_index,
        semitone_distance: None,
        key_compatible: true,
    })
}

/// Deterministic 16-hex-char SHA-256 content hash matching Python `mashedup_ingest.audio_io.compute_track_id`.
pub fn compute_file_sha256_16(path: &Path) -> Result<String> {
    use std::io::Read;

    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let compress = |st: &mut [u32; 8], block: &[u8; 64]| {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *st;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        st[0] = st[0].wrapping_add(a);
        st[1] = st[1].wrapping_add(b);
        st[2] = st[2].wrapping_add(c);
        st[3] = st[3].wrapping_add(d);
        st[4] = st[4].wrapping_add(e);
        st[5] = st[5].wrapping_add(f);
        st[6] = st[6].wrapping_add(g);
        st[7] = st[7].wrapping_add(h);
    };

    let mut file = std::fs::File::open(path)
        .with_context(|| format!("Failed to open audio file for hashing: {path:?}"))?;
    let mut buf = vec![0u8; 256 * 1024];
    let mut rem = [0u8; 64];
    let mut rem_len = 0usize;
    let mut total_len = 0u64;

    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total_len += n as u64;
        let mut off = 0usize;
        if rem_len > 0 {
            let take = (64 - rem_len).min(n);
            rem[rem_len..rem_len + take].copy_from_slice(&buf[..take]);
            rem_len += take;
            off += take;
            if rem_len == 64 {
                compress(&mut state, &rem);
                rem_len = 0;
            }
        }
        while off + 64 <= n {
            let block: &[u8; 64] = buf[off..off + 64].try_into().unwrap();
            compress(&mut state, block);
            off += 64;
        }
        if off < n {
            let tail = n - off;
            rem[..tail].copy_from_slice(&buf[off..n]);
            rem_len = tail;
        }
    }

    let bit_len = total_len.wrapping_mul(8);
    rem[rem_len] = 0x80;
    rem_len += 1;
    if rem_len > 56 {
        rem[rem_len..64].fill(0);
        compress(&mut state, &rem);
        rem_len = 0;
    }
    rem[rem_len..56].fill(0);
    rem[56..64].copy_from_slice(&bit_len.to_be_bytes());
    compress(&mut state, &rem);

    Ok(format!("{:08x}{:08x}", state[0], state[1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_legacy_loops_and_persists_multi_stem_loops() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "mashedup_db_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let db_path = tmp_dir.join("library.db");
        let stems_dir = tmp_dir.join("stems");
        std::fs::create_dir_all(&stems_dir).unwrap();
        for name in ["drums.wav", "instrumental.wav", "vocals.wav"] {
            std::fs::write(stems_dir.join(name), b"").unwrap();
        }

        // Simulate a legacy DB without `active_stems_json`
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE tracks (
                    id TEXT PRIMARY KEY,
                    file_path TEXT NOT NULL UNIQUE,
                    title TEXT, artist TEXT, duration_sec REAL, avg_bpm REAL,
                    musical_key TEXT, camelot_key TEXT, is_variable_bpm INTEGER DEFAULT 0,
                    stems_dir TEXT, analysis_status TEXT DEFAULT 'ready', created_at TEXT
                );
                CREATE TABLE loops (
                    id TEXT PRIMARY KEY,
                    track_id TEXT NOT NULL,
                    stem_type TEXT NOT NULL,
                    slot_order INTEGER NOT NULL,
                    label TEXT NOT NULL,
                    lyrics_text TEXT,
                    start_beat INTEGER NOT NULL,
                    end_beat INTEGER NOT NULL,
                    bar_count INTEGER NOT NULL,
                    pickup_ms REAL DEFAULT 0.0,
                    energy_score REAL NOT NULL,
                    seam_score REAL NOT NULL,
                    warp_mode TEXT DEFAULT 'beat_lock',
                    is_pinned INTEGER DEFAULT 0,
                    is_hidden INTEGER DEFAULT 0
                );
                CREATE TABLE waveform_cache (
                    track_id TEXT NOT NULL,
                    bins INTEGER NOT NULL,
                    fingerprint TEXT NOT NULL,
                    duration_sec REAL NOT NULL,
                    drums_json TEXT NOT NULL,
                    bass_json TEXT NOT NULL,
                    melody_json TEXT NOT NULL,
                    vocals_json TEXT NOT NULL,
                    PRIMARY KEY (track_id, bins)
                );",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tracks (id, file_path, title, avg_bpm, camelot_key, stems_dir, analysis_status)
                 VALUES ('t1', '/tmp/t1.wav', 'Track One', 124.0, '8A', ?1, 'ready')",
                params![stems_dir.to_string_lossy().to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO loops (id, track_id, stem_type, slot_order, label, start_beat, end_beat, bar_count, energy_score, seam_score)
                 VALUES ('l_legacy', 't1', 'drums', 0, 'Kick · 4b', 0, 16, 4, 0.5, 0.9)",
                [],
            )
            .unwrap();
        }

        // Opening via LibraryStore migrates `active_stems_json` cleanly
        let store = LibraryStore::open(db_path).unwrap();
        let detail = store.get_track_detail("t1").unwrap();
        assert_eq!(detail.loops.len(), 1);
        assert_eq!(detail.loops[0].active_stems, vec!["drums".to_string()]);

        // Create a multi-stem custom loop in drums column activating drums + instrumental + vocals
        // (legacy alias "bass" normalizes cleanly to "instrumental")
        let new_id = store
            .create_custom_loop(&NewLoopInput {
                track_id: "t1".into(),
                stem_type: "drums".into(),
                label: "DRM + INS + VOX · 4b".into(),
                start_beat: 16,
                end_beat: 32,
                bar_count: 4,
                pickup_ms: 50.0,
                lyrics_text: Some("Hook".into()),
                active_stems: Some(vec!["vocals".into(), "drums".into(), "bass".into()]),
                ..Default::default()
            })
            .unwrap();

        // Canonical order: drums, instrumental, vocals
        let meta = store.get_loop_slot_meta(&new_id).unwrap();
        assert_eq!(
            meta.active_stems,
            vec![StemType::Drums, StemType::Instrumental, StemType::Vocals]
        );
        assert!(meta.stem_file_paths.iter().all(|p| p.is_some()));

        // Update active stems (legacy "melody" also maps to "instrumental")
        store
            .update_loop(&LoopUpdateInput {
                id: new_id.clone(),
                active_stems: Some(vec!["melody".into(), "drums".into()]),
                ..Default::default()
            })
            .unwrap();

        // Query loops with an adjacent Camelot key (9A is right next to 8A on the wheel):
        // both drums-only and pitched multi-stem loops are compatible with 0st shift needed!
        let queried_adj = store
            .query_loops(&LoopFilterQuery {
                stem_type: None,
                master_camelot: Some("9A".into()),
                compatible_only: Some(false),
                min_bpm: None,
                max_bpm: None,
                min_energy: None,
                max_energy: None,
                search_text: None,
            })
            .unwrap();
        let multi_adj = queried_adj.iter().find(|l| l.id == new_id).unwrap();
        assert_eq!(multi_adj.semitone_distance, Some(0));
        assert!(multi_adj.key_compatible);

        // Non-adjacent ±1st (3A) and ±2st (10A) keys are NOT Camelot neighbours -> key_compatible = false
        for non_adj_key in ["3A", "10A"] {
            let queried_non_adj = store
                .query_loops(&LoopFilterQuery {
                    stem_type: None,
                    master_camelot: Some(non_adj_key.into()),
                    compatible_only: Some(false),
                    min_bpm: None,
                    max_bpm: None,
                    min_energy: None,
                    max_energy: None,
                    search_text: None,
                })
                .unwrap();
            let lp = queried_non_adj.iter().find(|l| l.id == new_id).unwrap();
            assert!(!lp.key_compatible, "{non_adj_key} should not be Camelot-adjacent to 8A");
        }

        // Query loops with a distant master key (4A is -4st from 8A and not adjacent):
        // - legacy drums-only loop stays key_compatible = true (0st)
        // - drums+melody multi-stem loop computes pitched semitone distance (-4st -> not compatible)
        let queried = store
            .query_loops(&LoopFilterQuery {
                stem_type: None,
                master_camelot: Some("4A".into()),
                compatible_only: Some(false),
                min_bpm: None,
                max_bpm: None,
                min_energy: None,
                max_energy: None,
                search_text: None,
            })
            .unwrap();
        let legacy = queried.iter().find(|l| l.id == "l_legacy").unwrap();
        assert!(legacy.key_compatible);
        assert_eq!(legacy.semitone_distance, Some(0));

        let multi = queried.iter().find(|l| l.id == new_id).unwrap();
        assert_eq!(multi.active_stems, vec!["drums".to_string(), "instrumental".to_string()]);
        assert_eq!(multi.semitone_distance, Some(-4));
        assert!(!multi.key_compatible);

        // Verify legacy 4-stem waveform_cache migrates cleanly to 3-stem schema and round-trips
        store
            .put_cached_waveforms("t1", 64, "fp1", 12.5, &[0.1, 0.2], &[0.3, 0.4], &[0.5, 0.6])
            .unwrap();
        let cached = store.get_cached_waveforms("t1", 64, "fp1").unwrap();
        assert_eq!(cached.0, vec![0.1, 0.2]);
        assert_eq!(cached.1, vec![0.3, 0.4]);
        assert_eq!(cached.2, vec![0.5, 0.6]);
        assert!((cached.3 - 12.5).abs() < 1e-6);

        // Verify StemType serde aliases deserialize cleanly to Instrumental
        for raw in ["\"instrumental\"", "\"melody\"", "\"bass\"", "\"other\""] {
            let parsed: StemType = serde_json::from_str(raw).unwrap();
            assert_eq!(parsed, StemType::Instrumental);
        }
        assert_eq!(serde_json::to_string(&StemType::Instrumental).unwrap(), "\"instrumental\"");

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn update_beatgrid_updates_bpm_and_remaps_loops_and_sections() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "mashedup_db_grid_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let db_path = tmp_dir.join("library.db");
        let store = LibraryStore::open(db_path).unwrap();

        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO tracks (id, file_path, title, duration_sec, avg_bpm, analysis_status)
                 VALUES ('tg1', '/tmp/tg1.wav', 'Grid Test', 20.0, 120.0, 'ready')",
                [],
            )
            .unwrap();
            let orig_beats: Vec<f64> = (0..17).map(|i| i as f64 * 0.5).collect();
            let orig_db: Vec<usize> = vec![0, 4, 8, 12, 16];
            let orig_sections = vec![SectionDto {
                label: "drop".into(),
                start_beat: 4,
                end_beat: 12,
                start_sec: 2.0,
                end_sec: 6.0,
            }];
            conn.execute(
                "INSERT INTO beatgrids (track_id, beat_times_json, downbeat_indices_json, sections_json)
                 VALUES ('tg1', ?1, ?2, ?3)",
                params![
                    serde_json::to_string(&orig_beats).unwrap(),
                    serde_json::to_string(&orig_db).unwrap(),
                    serde_json::to_string(&orig_sections).unwrap(),
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO loops (id, track_id, stem_type, slot_order, label, start_beat, end_beat, bar_count, energy_score, seam_score)
                 VALUES ('lg1', 'tg1', 'drums', 0, 'Drop', 4, 12, 2, 0.8, 0.9)",
                [],
            )
            .unwrap();
        }

        // Double beatgrid (120 -> 240 BPM): loop 4..12 (2s..6s) should remap to 8..24 (4 bars)
        let doubled_beats: Vec<f64> = (0..33).map(|i| i as f64 * 0.25).collect();
        let doubled_db: Vec<usize> = (0..33).step_by(4).collect();
        store
            .update_beatgrid("tg1", &doubled_beats, &doubled_db, Some(240.0), true, None)
            .unwrap();

        let after_double = store.get_track_detail("tg1").unwrap();
        assert_eq!(after_double.track.avg_bpm, Some(240.0));
        assert_eq!(after_double.beat_times.len(), 33);
        assert_eq!(after_double.loops[0].start_beat, 8);
        assert_eq!(after_double.loops[0].end_beat, 24);
        assert_eq!(after_double.loops[0].bar_count, 4);
        assert_eq!(after_double.sections[0].start_beat, 8);
        assert_eq!(after_double.sections[0].end_beat, 24);

        // Halve back (240 -> 120 BPM): loop remaps cleanly back to 4..12 (2 bars)
        let halved_beats: Vec<f64> = (0..17).map(|i| i as f64 * 0.5).collect();
        let halved_db: Vec<usize> = vec![0, 4, 8, 12, 16];
        store
            .update_beatgrid("tg1", &halved_beats, &halved_db, Some(120.0), true, None)
            .unwrap();

        let after_halve = store.get_track_detail("tg1").unwrap();
        assert_eq!(after_halve.track.avg_bpm, Some(120.0));
        assert_eq!(after_halve.loops[0].start_beat, 4);
        assert_eq!(after_halve.loops[0].end_beat, 12);
        assert_eq!(after_halve.loops[0].bar_count, 2);

        // Downbeat shift + nudge with moved sections persists updated sections
        let nudged_beats: Vec<f64> = halved_beats.iter().map(|t| t + 0.015).collect();
        let shifted_db = vec![1, 5, 9, 13];
        let moved_sections = vec![SectionDto {
            label: "drop".into(),
            start_beat: 5,
            end_beat: 13,
            start_sec: nudged_beats[5],
            end_sec: nudged_beats[13],
        }];
        store
            .update_beatgrid(
                "tg1",
                &nudged_beats,
                &shifted_db,
                None,
                false,
                Some(&moved_sections),
            )
            .unwrap();

        let after_shift = store.get_track_detail("tg1").unwrap();
        assert_eq!(after_shift.track.avg_bpm, Some(120.0));
        assert_eq!(after_shift.downbeat_indices, shifted_db);
        assert!((after_shift.beat_times[0] - 0.015).abs() < 1e-6);
        assert_eq!(after_shift.sections[0].start_beat, 5);
        assert_eq!(after_shift.sections[0].end_beat, 13);
        assert!((after_shift.sections[0].start_sec - nudged_beats[5]).abs() < 1e-6);
        assert_eq!(after_shift.loops[0].start_beat, 4);
        assert_eq!(after_shift.loops[0].end_beat, 12);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn update_sections_persists_edited_boundaries() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "mashedup_db_sections_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let db_path = tmp_dir.join("library.db");
        let store = LibraryStore::open(db_path).unwrap();

        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO tracks (id, file_path, title, duration_sec, avg_bpm, analysis_status)
                 VALUES ('ts1', '/tmp/ts1.wav', 'Section Test', 60.0, 120.0, 'ready')",
                [],
            )
            .unwrap();
            let beats: Vec<f64> = (0..33).map(|i| i as f64 * 0.5).collect();
            let dbs: Vec<usize> = (0..33).step_by(4).collect();
            let orig_sections = vec![
                SectionDto {
                    label: "chorus".into(),
                    start_beat: 0,
                    end_beat: 12,
                    start_sec: 0.0,
                    end_sec: 6.0,
                },
                SectionDto {
                    label: "break".into(),
                    start_beat: 12,
                    end_beat: 32,
                    start_sec: 6.0,
                    end_sec: 16.0,
                },
            ];
            conn.execute(
                "INSERT INTO beatgrids (track_id, beat_times_json, downbeat_indices_json, sections_json)
                 VALUES ('ts1', ?1, ?2, ?3)",
                params![
                    serde_json::to_string(&beats).unwrap(),
                    serde_json::to_string(&dbs).unwrap(),
                    serde_json::to_string(&orig_sections).unwrap(),
                ],
            )
            .unwrap();
        }

        // Move the shared chorus/break boundary from beat 12 (6.0s) to beat 16 (8.0s)
        let edited_sections = vec![
            SectionDto {
                label: "chorus".into(),
                start_beat: 0,
                end_beat: 16,
                start_sec: 0.0,
                end_sec: 8.0,
            },
            SectionDto {
                label: "break".into(),
                start_beat: 16,
                end_beat: 32,
                start_sec: 8.0,
                end_sec: 16.0,
            },
        ];
        store.update_sections("ts1", &edited_sections).unwrap();

        let detail = store.get_track_detail("ts1").unwrap();
        // Beatgrid itself is untouched
        assert_eq!(detail.beat_times.len(), 33);
        assert_eq!(detail.downbeat_indices.len(), 9);
        // Sections reflect updated boundary and no samples were auto-created
        assert_eq!(detail.sections.len(), 2);
        assert_eq!(detail.sections[0].end_beat, 16);
        assert!((detail.sections[0].end_sec - 8.0).abs() < 1e-6);
        assert_eq!(detail.sections[1].start_beat, 16);
        assert!((detail.sections[1].start_sec - 8.0).abs() < 1e-6);
        assert!(detail.loops.is_empty());

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn update_sections_does_not_create_delete_or_modify_samples() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "mashedup_db_sec_manual_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let db_path = tmp_dir.join("library.db");
        let store = LibraryStore::open(db_path).unwrap();

        let beats: Vec<f64> = (0..65).map(|i| i as f64 * 0.5).collect();
        let dbs: Vec<usize> = (0..65).step_by(4).collect();
        let orig_sections = vec![
            SectionDto {
                label: "intro".into(),
                start_beat: 0,
                end_beat: 16,
                start_sec: 0.0,
                end_sec: 8.0,
            },
            SectionDto {
                label: "chorus".into(),
                start_beat: 16,
                end_beat: 48,
                start_sec: 8.0,
                end_sec: 24.0,
            },
            SectionDto {
                label: "outro".into(),
                start_beat: 48,
                end_beat: 64,
                start_sec: 24.0,
                end_sec: 32.0,
            },
        ];

        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO tracks (id, file_path, title, duration_sec, avg_bpm, analysis_status)
                 VALUES ('ts2', '/tmp/ts2.wav', 'Section Manual Test', 32.0, 120.0, 'ready')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO beatgrids (track_id, beat_times_json, downbeat_indices_json, sections_json)
                 VALUES ('ts2', ?1, ?2, ?3)",
                params![
                    serde_json::to_string(&beats).unwrap(),
                    serde_json::to_string(&dbs).unwrap(),
                    serde_json::to_string(&orig_sections).unwrap(),
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO loops (id, track_id, stem_type, slot_order, label, start_beat, end_beat, bar_count, energy_score, seam_score, is_pinned, section_index)
                 VALUES ('ts2_drums_sample_abc123', 'ts2', 'drums', 0, 'My Custom Fill', 16, 32, 4, 0.8, 0.9, 1, NULL)",
                [],
            )
            .unwrap();
        }

        // Resize, split, rename, and delete sections — existing sample stays untouched, no new samples added
        let split_sections = vec![
            SectionDto {
                label: "intro".into(),
                start_beat: 0,
                end_beat: 20,
                start_sec: 0.0,
                end_sec: 10.0,
            },
            SectionDto {
                label: "drop".into(),
                start_beat: 20,
                end_beat: 36,
                start_sec: 10.0,
                end_sec: 18.0,
            },
            SectionDto {
                label: "break".into(),
                start_beat: 36,
                end_beat: 48,
                start_sec: 18.0,
                end_sec: 24.0,
            },
            SectionDto {
                label: "chorus".into(),
                start_beat: 48,
                end_beat: 64,
                start_sec: 24.0,
                end_sec: 32.0,
            },
        ];
        store.update_sections("ts2", &split_sections).unwrap();

        let detail = store.get_track_detail("ts2").unwrap();
        assert_eq!(detail.sections.len(), 4);
        assert_eq!(detail.sections[1].label, "drop");
        assert_eq!(detail.loops.len(), 1);
        assert_eq!(detail.loops[0].id, "ts2_drums_sample_abc123");
        assert_eq!(detail.loops[0].label, "My Custom Fill");
        assert_eq!(detail.loops[0].start_beat, 16);
        assert_eq!(detail.loops[0].end_beat, 32);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn duplicate_loop_copies_fields_inserts_adjacent_and_enforces_slot_limit() {
        let tmp_dir = std::env::temp_dir().join(format!("mashedup_dup_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let db_path = tmp_dir.join("dup.db");
        let store = LibraryStore::open(db_path).unwrap();

        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO tracks (id, file_path, title, avg_bpm, camelot_key, analysis_status)
                 VALUES ('tdup', '/tmp/tdup.wav', 'Dup Track', 124.0, '8A', 'ready')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO loops (
                    id, track_id, stem_type, slot_order, label, lyrics_text,
                    start_beat, end_beat, bar_count, pickup_ms, energy_score,
                    seam_score, warp_mode, is_pinned, is_hidden, section_index, active_stems_json
                 ) VALUES
                 ('l0', 'tdup', 'drums', 0, 'Chorus', 'Drop it', 16, 32, 4, 25.0, 0.82, 0.94, 'bar_lock', 0, 0, 1, '[\"drums\",\"instrumental\"]'),
                 ('l1', 'tdup', 'drums', 1, 'Outro', NULL, 64, 80, 4, 0.0, 0.45, 0.88, 'beat_lock', 0, 0, 2, '[\"drums\"]')",
                [],
            )
            .unwrap();
        }

        let copy1_id = store.duplicate_loop("l0").unwrap();
        let detail = store.get_track_detail("tdup").unwrap();
        assert_eq!(detail.loops.len(), 3);
        assert_eq!(detail.loops[0].id, "l0");
        assert_eq!(detail.loops[0].slot_order, 0);
        assert_eq!(detail.loops[1].id, copy1_id);
        assert_eq!(detail.loops[1].slot_order, 1);
        assert_eq!(detail.loops[1].label, "Chorus (Copy)");
        assert_eq!(detail.loops[1].lyrics_text.as_deref(), Some("Drop it"));
        assert_eq!(detail.loops[1].start_beat, 16);
        assert_eq!(detail.loops[1].end_beat, 32);
        assert_eq!(detail.loops[1].bar_count, 4);
        assert!((detail.loops[1].pickup_ms - 25.0).abs() < 1e-6);
        assert!((detail.loops[1].energy_score - 0.82).abs() < 1e-6);
        assert!((detail.loops[1].seam_score - 0.94).abs() < 1e-6);
        assert_eq!(detail.loops[1].warp_mode, "bar_lock");
        assert!(detail.loops[1].is_pinned);
        assert_eq!(detail.loops[1].section_index, None);
        assert_eq!(
            detail.loops[1].active_stems,
            vec!["drums".to_string(), "instrumental".to_string()]
        );
        assert_eq!(detail.loops[2].id, "l1");
        assert_eq!(detail.loops[2].slot_order, 2);

        // Duplicating the copy produces "(Copy 2)" rather than "(Copy) (Copy)"
        let copy2_id = store.duplicate_loop(&copy1_id).unwrap();
        let detail2 = store.get_track_detail("tdup").unwrap();
        let copy2 = detail2.loops.iter().find(|l| l.id == copy2_id).unwrap();
        assert_eq!(copy2.label, "Chorus (Copy 2)");
        assert_eq!(copy2.slot_order, 2);

        // Fill remaining slots up to 8, then verify 9th copy is rejected
        for _ in 0..4 {
            store.duplicate_loop("l0").unwrap();
        }
        assert_eq!(store.get_track_detail("tdup").unwrap().loops.len(), 8);
        assert!(store.duplicate_loop("l0").is_err());

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn prep_slots_create_move_swap_and_duplicate_to_slot() {
        let tmp_dir =
            std::env::temp_dir().join(format!("mashedup_prep_slot_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let db_path = tmp_dir.join("prep_slots.db");
        let store = LibraryStore::open(db_path).unwrap();

        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO tracks (id, file_path, title, avg_bpm, camelot_key, analysis_status)
                 VALUES ('tp', '/tmp/tp.wav', 'Prep Track', 128.0, '8A', 'ready')",
                [],
            )
            .unwrap();
        }

        let id_a = store
            .create_custom_loop(&NewLoopInput {
                track_id: "tp".into(),
                stem_type: "drums".into(),
                label: "Groove A".into(),
                start_beat: 0,
                end_beat: 16,
                bar_count: 4,
                pickup_ms: 0.0,
                lyrics_text: None,
                active_stems: Some(vec!["drums".into(), "instrumental".into()]),
                play_mode: Some("one_shot".into()),
                key_sync: Some(false),
                prep_slot: Some(3),
                ..Default::default()
            })
            .unwrap();

        let id_b = store
            .create_custom_loop(&NewLoopInput {
                track_id: "tp".into(),
                stem_type: "vocals".into(),
                label: "Hook B".into(),
                start_beat: 32,
                end_beat: 48,
                bar_count: 4,
                pickup_ms: 20.0,
                lyrics_text: Some("Yeah".into()),
                active_stems: Some(vec!["vocals".into()]),
                prep_slot: Some(10),
                ..Default::default()
            })
            .unwrap();

        let detail = store.get_track_detail("tp").unwrap();
        assert_eq!(
            detail.loops.iter().find(|l| l.id == id_a).unwrap().prep_slot,
            Some(3)
        );
        assert_eq!(
            detail.loops.iter().find(|l| l.id == id_b).unwrap().prep_slot,
            Some(10)
        );

        // Swap A (3) and B (10)
        store
            .set_prep_slots(
                "tp",
                &[
                    PrepSlotAssignment {
                        id: id_a.clone(),
                        prep_slot: 10,
                    },
                    PrepSlotAssignment {
                        id: id_b.clone(),
                        prep_slot: 3,
                    },
                ],
            )
            .unwrap();
        let detail2 = store.get_track_detail("tp").unwrap();
        assert_eq!(
            detail2.loops.iter().find(|l| l.id == id_a).unwrap().prep_slot,
            Some(10)
        );
        assert_eq!(
            detail2.loops.iter().find(|l| l.id == id_b).unwrap().prep_slot,
            Some(3)
        );

        // Duplicate A into slot 15 and verify full metadata copied
        let copy_id = store.duplicate_loop_to_slot(&id_a, 15).unwrap();
        let detail3 = store.get_track_detail("tp").unwrap();
        let copy = detail3.loops.iter().find(|l| l.id == copy_id).unwrap();
        assert_eq!(copy.prep_slot, Some(15));
        assert_eq!(copy.label, "Groove A (Copy)");
        assert_eq!(copy.play_mode, "one_shot");
        assert!(!copy.key_sync);
        assert_eq!(
            copy.active_stems,
            vec!["drums".to_string(), "instrumental".to_string()]
        );

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn list_recent_tracks_limits_to_30_and_tracks_touches() {
        let tmp_dir =
            std::env::temp_dir().join(format!("mashedup_recent_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let db_path = tmp_dir.join("recent.db");
        let store = LibraryStore::open(db_path).unwrap();

        {
            let conn = store.conn.lock().unwrap();
            for i in 0..35usize {
                let id = format!("t_{i:02}");
                let path = format!("/tmp/track_{i:02}.wav");
                let title = format!("Song {i:02}");
                let created = format!("2026-01-{:02}T00:00:00+00:00", (i % 28) + 1);
                let created = if i >= 28 {
                    format!("2026-02-{:02}T00:00:00+00:00", i - 27)
                } else {
                    created
                };
                conn.execute(
                    "INSERT INTO tracks (id, file_path, title, avg_bpm, camelot_key, analysis_status, created_at)
                     VALUES (?1, ?2, ?3, 124.0, '8A', 'ready', ?4)",
                    params![id, path, title, created],
                )
                .unwrap();
            }
        }

        // Fallback to created_at DESC and limit to 30
        let recent = store.list_recent_tracks(30).unwrap();
        assert_eq!(recent.len(), 30);
        assert_eq!(recent[0].id, "t_34");
        assert_eq!(recent[29].id, "t_05");

        // Touching the oldest track via direct touch promotes it to #1
        store.touch_track("t_00").unwrap();
        let recent2 = store.list_recent_tracks(30).unwrap();
        assert_eq!(recent2.len(), 30);
        assert_eq!(recent2[0].id, "t_00");

        // Creating a sample on another old track promotes it to #1
        std::thread::sleep(std::time::Duration::from_millis(5));
        let loop_id = store
            .create_custom_loop(&NewLoopInput {
                track_id: "t_01".into(),
                stem_type: "drums".into(),
                label: "Kick".into(),
                start_beat: 0,
                end_beat: 16,
                bar_count: 4,
                pickup_ms: 0.0,
                ..Default::default()
            })
            .unwrap();
        let recent3 = store.list_recent_tracks(30).unwrap();
        assert_eq!(recent3[0].id, "t_01");
        assert_eq!(recent3[1].id, "t_00");

        // Updating a sample on t_02 after creating one, or touching by loop_id promotes that track
        std::thread::sleep(std::time::Duration::from_millis(5));
        store.touch_track("t_02").unwrap();
        assert_eq!(store.list_recent_tracks(30).unwrap()[0].id, "t_02");

        std::thread::sleep(std::time::Duration::from_millis(5));
        store.touch_track_by_loop_id(&loop_id).unwrap();
        assert_eq!(store.list_recent_tracks(30).unwrap()[0].id, "t_01");

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
