//! SQLite persistence layer shared with the Phase 1 Python `ingest-worker`.
//!
//! Uses the exact `tracks`, `beatgrids`, `loops`, `loops_fts` (FTS5), and `mashup_sets`
//! schema from `docs/architecture-and-plan.md`, plus `app_settings` for audio/MIDI/F1 prefs.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{anyhow, Context, Result};
use chrono::Utc;
use mashedup_audio_engine::camelot::semitone_distance;
use mashedup_audio_engine::types::{
    canonicalize_active_stems, BeatGridData, LoopSlotMeta, StemType, WarpMode,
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
    stems_dir TEXT,
    analysis_status TEXT DEFAULT 'pending',
    created_at TEXT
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
    active_stems_json TEXT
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
    bass_json TEXT NOT NULL,
    melody_json TEXT NOT NULL,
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
    pub stems_dir: Option<String>,
    pub analysis_status: String,
    pub created_at: Option<String>,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoopDto {
    pub id: String,
    pub track_id: String,
    pub track_title: String,
    pub track_artist: Option<String>,
    pub track_bpm: Option<f64>,
    pub track_camelot: Option<String>,
    pub track_musical_key: Option<String>,
    pub stem_type: String,
    pub active_stems: Vec<String>,
    pub slot_order: usize,
    pub label: String,
    pub lyrics_text: Option<String>,
    pub start_beat: usize,
    pub end_beat: usize,
    pub bar_count: usize,
    pub pickup_ms: f64,
    pub energy_score: f32,
    pub seam_score: f32,
    pub warp_mode: String,
    pub is_pinned: bool,
    pub is_hidden: bool,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MashupSceneDto {
    pub index: usize,
    pub name: String,
    /// 4 decks × 4 columns active slot index (`Option<usize>`).
    pub active_slots: [[Option<usize>; 4]; 4],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MashupSetDto {
    pub id: String,
    pub name: String,
    pub master_bpm: f64,
    pub master_camelot: String,
    pub decks_state: serde_json::Value,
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
                    CASE WHEN f.has_artwork = 1 THEN f.artwork_key ELSE NULL END AS artwork_key
             FROM tracks t
             LEFT JOIN file_meta_cache f ON f.file_path = t.file_path
             ORDER BY t.created_at DESC, t.title ASC",
        )?;
        let rows = stmt.query_map([], |r| {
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
                stems_dir: r.get(9)?,
                analysis_status: r.get::<_, Option<String>>(10)?.unwrap_or_else(|| "ready".into()),
                created_at: r.get(11)?,
                loop_count: r.get::<_, i64>(12)?.max(0) as usize,
                artwork_key: r.get(13)?,
            })
        })?;
        Ok(rows.filter_map(Result::ok).collect())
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
                        CASE WHEN f.has_artwork = 1 THEN f.artwork_key ELSE NULL END AS artwork_key
                 FROM tracks t
                 LEFT JOIN file_meta_cache f ON f.file_path = t.file_path
                 WHERE t.id = ?1",
                params![track_id],
                |r| {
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
                        stems_dir: r.get(9)?,
                        analysis_status: r.get::<_, Option<String>>(10)?.unwrap_or_else(|| "ready".into()),
                        created_at: r.get(11)?,
                        loop_count: r.get::<_, i64>(12)?.max(0) as usize,
                        artwork_key: r.get(13)?,
                    })
                },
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
                    is_pinned, is_hidden, active_stems_json
             FROM loops
             WHERE track_id = ?1
             ORDER BY stem_type ASC, slot_order ASC",
        )?;
        let loops = stmt
            .query_map(params![track_id], |r| {
                let stem_type: String = r.get(2)?;
                let active_json: Option<String> = r.get(15)?;
                let active_stems = parse_active_stems_strings(&stem_type, active_json.as_deref());
                Ok(LoopDto {
                    id: r.get(0)?,
                    track_id: r.get(1)?,
                    track_title: track.title.clone(),
                    track_artist: track.artist.clone(),
                    track_bpm: track.avg_bpm,
                    track_camelot: track.camelot_key.clone(),
                    track_musical_key: track.musical_key.clone(),
                    stem_type,
                    active_stems,
                    slot_order: r.get::<_, i64>(3)?.max(0) as usize,
                    label: r.get(4)?,
                    lyrics_text: r.get(5)?,
                    start_beat: r.get::<_, i64>(6)?.max(0) as usize,
                    end_beat: r.get::<_, i64>(7)?.max(0) as usize,
                    bar_count: r.get::<_, i64>(8)?.max(1) as usize,
                    pickup_ms: r.get::<_, Option<f64>>(9)?.unwrap_or(0.0),
                    energy_score: r.get::<_, f64>(10)? as f32,
                    seam_score: r.get::<_, f64>(11)? as f32,
                    warp_mode: r.get::<_, Option<String>>(12)?.unwrap_or_else(|| "beat_lock".into()),
                    is_pinned: r.get::<_, Option<i32>>(13)?.unwrap_or(0) != 0,
                    is_hidden: r.get::<_, Option<i32>>(14)?.unwrap_or(0) != 0,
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

    /// Resolve ALL non-hidden loops (< slot 8) of a track into `LoopSlotMeta` in a single query
    /// and a single beatgrid JSON parse (used by `load_track_to_deck`).
    pub fn get_track_loop_metas(&self, track_id: &str) -> Result<Vec<LoopSlotMeta>> {
        let detail = self.get_track_detail(track_id)?;
        let stems_dir = detail
            .track
            .stems_dir
            .as_deref()
            .ok_or_else(|| anyhow!("Track {} has no stems_dir", track_id))?;
        let dir_path = Path::new(stems_dir);

        // Resolve each of the 4 stem paths once
        let mut stem_paths: [Option<String>; 4] = [None, None, None, None];
        for st in StemType::ALL {
            if let Ok(p) = resolve_stem_file(dir_path, st) {
                stem_paths[st.index()] = Some(p.to_string_lossy().to_string());
            }
        }

        let beatgrid = BeatGridData {
            beat_times: detail.beat_times,
            downbeat_indices: detail.downbeat_indices,
            avg_bpm: detail.track.avg_bpm.unwrap_or(120.0),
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
                energy_score: lp.energy_score,
                seam_score: lp.seam_score,
                warp_mode: WarpMode::from_str_name(&lp.warp_mode),
                camelot_key: lp.track_camelot,
                musical_key: lp.track_musical_key,
                semitone_override: 0,
                stem_file_path,
                stem_file_paths: stem_paths.clone(),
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
    ) -> Option<(Vec<f32>, Vec<f32>, Vec<f32>, Vec<f32>, f64)> {
        let conn = self.conn.lock().unwrap();
        let row: Option<(String, f64, String, String, String, String)> = conn
            .query_row(
                "SELECT fingerprint, duration_sec, drums_json, bass_json, melody_json, vocals_json
                 FROM waveform_cache
                 WHERE track_id = ?1 AND bins = ?2",
                params![track_id, bins as i64],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()
            .ok()
            .flatten();

        let (fp, dur, d_json, b_json, m_json, v_json) = row?;
        if fp != fingerprint {
            return None;
        }
        Some((
            serde_json::from_str(&d_json).ok()?,
            serde_json::from_str(&b_json).ok()?,
            serde_json::from_str(&m_json).ok()?,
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
        bass: &[f32],
        melody: &[f32],
        vocals: &[f32],
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO waveform_cache
                (track_id, bins, fingerprint, duration_sec, drums_json, bass_json, melody_json, vocals_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                track_id,
                bins as i64,
                fingerprint,
                duration_sec,
                serde_json::to_string(drums)?,
                serde_json::to_string(bass)?,
                serde_json::to_string(melody)?,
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
                            l.seam_score, l.warp_mode, l.is_pinned, l.is_hidden, l.active_stems_json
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
                                l.seam_score, l.warp_mode, l.is_pinned, l.is_hidden, l.active_stems_json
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
                        l.seam_score, l.warp_mode, l.is_pinned, l.is_hidden, l.active_stems_json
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
            let has_pitched = lp.active_stems.iter().any(|s| s != "drums");
            if !has_pitched {
                lp.semitone_distance = Some(0);
                lp.key_compatible = true;
            } else if let (Some(src), Some(dst)) = (lp.track_camelot.as_deref(), master_cam) {
                let d = semitone_distance(src, dst);
                lp.semitone_distance = d;
                lp.key_compatible = d.map(|v| v.abs() <= 2).unwrap_or(false);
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

    /// Resolve a `loop_id` into `LoopSlotMeta` ready for `AudioEngine::load_loop_into_slot`.
    pub fn get_loop_slot_meta(&self, loop_id: &str) -> Result<LoopSlotMeta> {
        let conn = self.conn.lock().unwrap();
        let row = conn.query_row(
            "SELECT l.id, l.track_id, COALESCE(t.title, t.file_path), l.stem_type, l.slot_order,
                    l.label, l.lyrics_text, l.start_beat, l.end_beat, l.bar_count, l.pickup_ms,
                    l.energy_score, l.seam_score, l.warp_mode, t.camelot_key, t.musical_key,
                    t.stems_dir, t.avg_bpm, b.beat_times_json, b.downbeat_indices_json,
                    l.active_stems_json
             FROM loops l
             JOIN tracks t ON t.id = l.track_id
             LEFT JOIN beatgrids b ON b.track_id = t.id
             WHERE l.id = ?1",
            params![loop_id],
            |r| {
                let stem_str: String = r.get(3)?;
                let stems_dir: Option<String> = r.get(16)?;
                let bt_json: Option<String> = r.get(18)?;
                let db_json: Option<String> = r.get(19)?;
                let active_json: Option<String> = r.get(20)?;
                let avg_bpm: f64 = r.get::<_, Option<f64>>(17)?.unwrap_or(120.0);
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    stem_str,
                    r.get::<_, i64>(4)?.max(0) as usize,
                    r.get::<_, String>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, i64>(7)?.max(0) as usize,
                    r.get::<_, i64>(8)?.max(1) as usize,
                    r.get::<_, i64>(9)?.max(1) as usize,
                    r.get::<_, Option<f64>>(10)?.unwrap_or(0.0),
                    r.get::<_, f64>(11)? as f32,
                    r.get::<_, f64>(12)? as f32,
                    r.get::<_, Option<String>>(13)?.unwrap_or_else(|| "beat_lock".into()),
                    r.get::<_, Option<String>>(14)?,
                    r.get::<_, Option<String>>(15)?,
                    stems_dir,
                    avg_bpm,
                    bt_json,
                    db_json,
                    active_json,
                ))
            },
        )?;

        let stem_type =
            StemType::from_str_name(&row.3).ok_or_else(|| anyhow!("Unknown stem type: {}", row.3))?;
        let stems_dir = row
            .16
            .ok_or_else(|| anyhow!("Track {} has no stems_dir", row.1))?;
        let dir_path = Path::new(&stems_dir);
        let mut stem_file_paths: [Option<String>; 4] = [None, None, None, None];
        for st in StemType::ALL {
            if let Ok(p) = resolve_stem_file(dir_path, st) {
                stem_file_paths[st.index()] = Some(p.to_string_lossy().to_string());
            }
        }
        let parsed_active: Vec<StemType> =
            parse_active_stems_strings(&row.3, row.20.as_deref())
                .iter()
                .filter_map(|s| StemType::from_str_name(s))
                .collect();
        let active_stems = canonicalize_active_stems(stem_type, &parsed_active);

        let stem_file_path = stem_file_paths[stem_type.index()]
            .clone()
            .or_else(|| {
                active_stems
                    .iter()
                    .find_map(|st| stem_file_paths[st.index()].clone())
            })
            .ok_or_else(|| anyhow!("Stem file for {} not found in {:?}", row.3, dir_path))?;

        let beat_times: Vec<f64> = row
            .18
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let downbeat_indices: Vec<usize> = row
            .19
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        Ok(LoopSlotMeta {
            loop_id: row.0,
            track_id: row.1,
            track_title: row.2,
            stem_type,
            active_stems,
            slot_order: row.4,
            label: row.5,
            lyrics_text: row.6,
            start_beat: row.7,
            end_beat: row.8,
            bar_count: row.9,
            pickup_ms: row.10,
            energy_score: row.11,
            seam_score: row.12,
            warp_mode: WarpMode::from_str_name(&row.13),
            camelot_key: row.14,
            musical_key: row.15,
            semitone_override: 0,
            stem_file_path,
            stem_file_paths,
            beatgrid: BeatGridData {
                beat_times,
                downbeat_indices,
                avg_bpm: row.17,
            },
        })
    }

    pub fn update_beatgrid(
        &self,
        track_id: &str,
        beat_times: &[f64],
        downbeat_indices: &[usize],
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let bt_json = serde_json::to_string(beat_times)?;
        let db_json = serde_json::to_string(downbeat_indices)?;
        conn.execute(
            "UPDATE beatgrids SET beat_times_json = ?2, downbeat_indices_json = ?3 WHERE track_id = ?1",
            params![track_id, bt_json, db_json],
        )?;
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
            .unwrap_or(0)
            .min(7);
        let id = format!(
            "{}_{}_custom_{}",
            input.track_id,
            input.stem_type,
            &uuid::Uuid::new_v4().simple().to_string()[..6]
        );
        let active_stems_json = input
            .active_stems
            .as_deref()
            .map(|stems| serialize_active_stems(&input.stem_type, stems));
        conn.execute(
            "INSERT INTO loops (
                id, track_id, stem_type, slot_order, label, lyrics_text,
                start_beat, end_beat, bar_count, pickup_ms, energy_score,
                seam_score, warp_mode, is_pinned, is_hidden, active_stems_json
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0.5, 0.9, 'beat_lock', 1, 0, ?11)",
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
            ],
        )?;
        Ok(id)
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
        }
        tx.commit()?;
        Ok(())
    }

    pub fn reorder_loops(&self, track_id: &str, stem_type: &str, ordered_ids: &[String]) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        for (idx, lid) in ordered_ids.iter().enumerate().take(8) {
            conn.execute(
                "UPDATE loops SET slot_order = ?1, is_pinned = 1 WHERE id = ?2 AND track_id = ?3 AND stem_type = ?4",
                params![idx as i64, lid, track_id, stem_type],
            )?;
        }
        Ok(())
    }

    pub fn delete_track(&self, track_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM tracks WHERE id = ?1", params![track_id])?;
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
                decks_state: serde_json::from_str(&decks_str).unwrap_or(serde_json::Value::Null),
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
               scenes_json = excluded.scenes_json,
               updated_at = excluded.updated_at",
            params![
                set.id,
                set.name,
                set.master_bpm,
                set.master_camelot,
                serde_json::to_string(&set.decks_state)?,
                serde_json::to_string(&set.scenes)?,
                now,
            ],
        )?;
        Ok(())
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
                    seam_score, warp_mode, is_pinned, is_hidden, active_stems_json
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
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

pub fn resolve_stem_file(stems_dir: &Path, stem_type: StemType) -> Result<PathBuf> {
    let base = stem_type.as_str();
    for ext in ["flac", "wav", "aiff", "m4a", "mp3", "ogg"] {
        let p = stems_dir.join(format!("{base}.{ext}"));
        if p.is_file() {
            return Ok(p);
        }
    }
    if stem_type == StemType::Melody {
        for ext in ["flac", "wav", "aiff", "m4a", "mp3", "ogg"] {
            let p = stems_dir.join(format!("other.{ext}"));
            if p.is_file() {
                return Ok(p);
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
    if !cols.iter().any(|c| c == "active_stems_json") {
        conn.execute("ALTER TABLE loops ADD COLUMN active_stems_json TEXT", [])?;
    }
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

fn map_loop_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<LoopDto> {
    let stem_type: String = r.get(7)?;
    let active_json: Option<String> = r.get(20)?;
    let active_stems = parse_active_stems_strings(&stem_type, active_json.as_deref());
    Ok(LoopDto {
        id: r.get(0)?,
        track_id: r.get(1)?,
        track_title: r.get::<_, Option<String>>(2)?.unwrap_or_else(|| "Untitled".into()),
        track_artist: r.get(3)?,
        track_bpm: r.get(4)?,
        track_camelot: r.get(5)?,
        track_musical_key: r.get(6)?,
        stem_type,
        active_stems,
        slot_order: r.get::<_, i64>(8)?.max(0) as usize,
        label: r.get(9)?,
        lyrics_text: r.get(10)?,
        start_beat: r.get::<_, i64>(11)?.max(0) as usize,
        end_beat: r.get::<_, i64>(12)?.max(0) as usize,
        bar_count: r.get::<_, i64>(13)?.max(1) as usize,
        pickup_ms: r.get::<_, Option<f64>>(14)?.unwrap_or(0.0),
        energy_score: r.get::<_, f64>(15)? as f32,
        seam_score: r.get::<_, f64>(16)? as f32,
        warp_mode: r.get::<_, Option<String>>(17)?.unwrap_or_else(|| "beat_lock".into()),
        is_pinned: r.get::<_, Option<i32>>(18)?.unwrap_or(0) != 0,
        is_hidden: r.get::<_, Option<i32>>(19)?.unwrap_or(0) != 0,
        semitone_distance: None,
        key_compatible: true,
    })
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
        for name in ["drums.wav", "bass.wav", "melody.wav", "vocals.wav"] {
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

        // Create a multi-stem custom loop in drums column activating drums + bass + vocals
        let new_id = store
            .create_custom_loop(&NewLoopInput {
                track_id: "t1".into(),
                stem_type: "drums".into(),
                label: "DRM + BAS + VOX · 4b".into(),
                start_beat: 16,
                end_beat: 32,
                bar_count: 4,
                pickup_ms: 50.0,
                lyrics_text: Some("Hook".into()),
                active_stems: Some(vec!["vocals".into(), "drums".into(), "bass".into()]),
            })
            .unwrap();

        // Canonical order: drums, bass, vocals
        let meta = store.get_loop_slot_meta(&new_id).unwrap();
        assert_eq!(
            meta.active_stems,
            vec![StemType::Drums, StemType::Bass, StemType::Vocals]
        );
        assert!(meta.stem_file_paths.iter().all(|p| p.is_some()));

        // Update active stems
        store
            .update_loop(&LoopUpdateInput {
                id: new_id.clone(),
                label: None,
                start_beat: None,
                end_beat: None,
                bar_count: None,
                pickup_ms: None,
                warp_mode: None,
                is_pinned: None,
                is_hidden: None,
                lyrics_text: None,
                active_stems: Some(vec!["melody".into(), "drums".into()]),
            })
            .unwrap();

        // Query loops with a distant master key (9A is -5st from 8A):
        // - legacy drums-only loop stays key_compatible = true (0st)
        // - drums+melody multi-stem loop computes pitched semitone distance (-5st -> not compatible)
        let queried = store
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
        let legacy = queried.iter().find(|l| l.id == "l_legacy").unwrap();
        assert!(legacy.key_compatible);
        assert_eq!(legacy.semitone_distance, Some(0));

        let multi = queried.iter().find(|l| l.id == new_id).unwrap();
        assert_eq!(multi.active_stems, vec!["drums".to_string(), "melody".to_string()]);
        assert_eq!(multi.semitone_distance, Some(-5));
        assert!(!multi.key_compatible);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
