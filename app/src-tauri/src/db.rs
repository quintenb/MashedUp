//! SQLite persistence layer shared with the Phase 1 Python `ingest-worker`.
//!
//! Uses the exact `tracks`, `beatgrids`, `loops`, `loops_fts` (FTS5), and `mashup_sets`
//! schema from `docs/architecture-and-plan.md`, plus `app_settings` for audio/MIDI/F1 prefs.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{anyhow, Context, Result};
use chrono::Utc;
use mashedup_audio_engine::camelot::{is_camelot_adjacent, is_compatible, semitone_distance};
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
    integrated_lufs REAL,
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
    active_stems_json TEXT,
    section_index INTEGER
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
    #[serde(default)]
    pub integrated_lufs: Option<f64>,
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
    #[serde(default)]
    pub section_index: Option<usize>,
    pub semitone_distance: Option<i32>,
    pub key_compatible: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct SectionStemStats {
    pub active: bool,
    pub energy_score: f32,
    pub seam_score: f32,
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
                    CASE WHEN f.has_artwork = 1 THEN f.artwork_key ELSE NULL END AS artwork_key,
                    t.integrated_lufs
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
                integrated_lufs: r.get(14)?,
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
                        CASE WHEN f.has_artwork = 1 THEN f.artwork_key ELSE NULL END AS artwork_key,
                        t.integrated_lufs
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
                        integrated_lufs: r.get(14)?,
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
                    is_pinned, is_hidden, active_stems_json, section_index
             FROM loops
             WHERE track_id = ?1
             ORDER BY stem_type ASC, slot_order ASC",
        )?;
        let loops = stmt
            .query_map(params![track_id], |r| {
                let stem_type: String = r.get(2)?;
                let active_json: Option<String> = r.get(15)?;
                let active_stems = parse_active_stems_strings(&stem_type, active_json.as_deref());
                let section_index = r
                    .get::<_, Option<i64>>(16)?
                    .and_then(|v| usize::try_from(v).ok());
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
                integrated_lufs: detail.track.integrated_lufs.map(|v| v as f32),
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
                            l.seam_score, l.warp_mode, l.is_pinned, l.is_hidden, l.active_stems_json,
                            l.section_index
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
                                l.section_index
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
                        l.section_index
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
                let d = if is_camelot_adjacent(src, dst) {
                    Some(0)
                } else {
                    semitone_distance(src, dst)
                };
                lp.semitone_distance = d;
                lp.key_compatible = is_compatible(src, dst, 2);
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
                    l.active_stems_json, t.integrated_lufs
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
                let integrated_lufs: Option<f64> = r.get(21)?;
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
                    integrated_lufs,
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
            integrated_lufs: row.21.map(|v| v as f32),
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
            let loop_rows: Vec<(String, usize, usize)> = {
                let mut stmt = tx.prepare(
                    "SELECT id, start_beat, end_beat FROM loops WHERE track_id = ?1",
                )?;
                let rows = stmt.query_map(params![track_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?.max(0) as usize,
                        r.get::<_, i64>(2)?.max(1) as usize,
                    ))
                })?;
                rows.filter_map(Result::ok).collect()
            };

            for (loop_id, old_sb, old_eb) in loop_rows {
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
                tx.execute(
                    "UPDATE loops SET start_beat = ?2, end_beat = ?3, bar_count = ?4 WHERE id = ?1",
                    params![loop_id, new_sb as i64, new_eb as i64, new_bars],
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

        if !remap_loops {
            if let Some(override_secs) = sections_override {
                let linked_rows: Vec<(String, usize)> = {
                    let mut stmt = tx.prepare(
                        "SELECT id, section_index FROM loops WHERE track_id = ?1 AND section_index IS NOT NULL",
                    )?;
                    let rows = stmt.query_map(params![track_id], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as usize))
                    })?;
                    rows.filter_map(Result::ok).collect()
                };
                for (loop_id, sec_idx) in linked_rows {
                    if let Some(sec) = override_secs.get(sec_idx) {
                        if sec.end_beat > sec.start_beat {
                            let new_bars =
                                (((sec.end_beat - sec.start_beat) as f64) / 4.0).round().max(1.0)
                                    as i64;
                            tx.execute(
                                "UPDATE loops SET start_beat = ?2, end_beat = ?3, bar_count = ?4 WHERE id = ?1",
                                params![loop_id, sec.start_beat as i64, sec.end_beat as i64, new_bars],
                            )?;
                        }
                    }
                }
            }
        }

        if let Some(bpm) = avg_bpm.filter(|b| b.is_finite() && *b > 0.0) {
            tx.execute(
                "UPDATE tracks SET avg_bpm = ?2 WHERE id = ?1",
                params![track_id, bpm],
            )?;
        }

        tx.commit()?;
        Ok(())
    }

    pub fn update_sections(&self, track_id: &str, sections: &[SectionDto]) -> Result<()> {
        self.update_sections_and_sync_loops(track_id, sections, None)
    }

    /// Persist edited section boundaries and automatically keep section-based samples in sync.
    ///
    /// - Updates existing section-linked loops in-place (preserving their IDs so UI selection &
    ///   loaded Remix Deck slots update seamlessly).
    /// - When `stem_activity` is provided, creates automatic samples for newly active stems and
    ///   removes unpinned auto-samples for stems that became silent in a moved section, while
    ///   never deleting user-created custom loops (`_custom_`) or pinned non-section loops.
    pub fn update_sections_and_sync_loops(
        &self,
        track_id: &str,
        sections: &[SectionDto],
        stem_activity: Option<&[HashMap<String, SectionStemStats>]>,
    ) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;

        let old_sections: Vec<SectionDto> = tx
            .query_row(
                "SELECT sections_json FROM beatgrids WHERE track_id = ?1",
                params![track_id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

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

        let new_display_labels = format_section_display_labels(&cleaned);
        let old_display_labels = format_section_display_labels(&old_sections);
        let old_to_new = map_old_sections_to_new(&old_sections, &cleaned);

        #[derive(Clone)]
        struct ExistingLoopRow {
            id: String,
            stem_type: String,
            label: String,
            start_beat: usize,
            end_beat: usize,
            is_pinned: bool,
            section_index: Option<usize>,
        }

        let existing_loops: Vec<ExistingLoopRow> = {
            let mut stmt = tx.prepare(
                "SELECT id, stem_type, label, start_beat, end_beat, is_pinned, section_index
                 FROM loops
                 WHERE track_id = ?1
                 ORDER BY stem_type ASC, slot_order ASC, rowid ASC",
            )?;
            let rows = stmt.query_map(params![track_id], |r| {
                Ok(ExistingLoopRow {
                    id: r.get(0)?,
                    stem_type: r.get(1)?,
                    label: r.get(2)?,
                    start_beat: r.get::<_, i64>(3)?.max(0) as usize,
                    end_beat: r.get::<_, i64>(4)?.max(0) as usize,
                    is_pinned: r.get::<_, Option<i32>>(5)?.unwrap_or(0) != 0,
                    section_index: r
                        .get::<_, Option<i64>>(6)?
                        .and_then(|v| usize::try_from(v).ok()),
                })
            })?;
            rows.filter_map(Result::ok).collect()
        };

        let any_linked = existing_loops.iter().any(|l| l.section_index.is_some());

        for stem in ["drums", "bass", "melody", "vocals"] {
            let stem_rows: Vec<&ExistingLoopRow> = existing_loops
                .iter()
                .filter(|l| l.stem_type == stem)
                .collect();

            // Manual custom loops and pinned non-section loops are always preserved untouched.
            let mut preserved_manual: Vec<&ExistingLoopRow> = Vec::new();
            let mut linked_by_sec: HashMap<usize, (usize, &ExistingLoopRow)> = HashMap::new();
            let mut unlinked_auto_ids: Vec<String> = Vec::new();

            for &row in &stem_rows {
                let is_manual =
                    row.id.contains("_custom_") || (row.is_pinned && row.section_index.is_none());
                if is_manual {
                    preserved_manual.push(row);
                    continue;
                }
                if let Some(old_sec_idx) = row.section_index {
                    if let Some(&new_sec_idx) = old_to_new.get(&old_sec_idx) {
                        if new_sec_idx < cleaned.len() && !linked_by_sec.contains_key(&new_sec_idx)
                        {
                            linked_by_sec.insert(new_sec_idx, (old_sec_idx, row));
                            continue;
                        }
                    }
                    if row.is_pinned {
                        tx.execute(
                            "UPDATE loops SET section_index = NULL WHERE id = ?1",
                            params![row.id],
                        )?;
                        preserved_manual.push(row);
                    } else {
                        unlinked_auto_ids.push(row.id.clone());
                    }
                    continue;
                }
                // Legacy unpinned auto-loop (section_index IS NULL): try matching old section exact bounds
                if !any_linked {
                    let matched_old_idx = old_sections.iter().position(|os| {
                        os.start_beat == row.start_beat && os.end_beat == row.end_beat
                    });
                    if let Some(old_sec_idx) = matched_old_idx {
                        if let Some(&new_sec_idx) = old_to_new.get(&old_sec_idx) {
                            if new_sec_idx < cleaned.len()
                                && !linked_by_sec.contains_key(&new_sec_idx)
                            {
                                linked_by_sec.insert(new_sec_idx, (old_sec_idx, row));
                                continue;
                            }
                        }
                    }
                }
                unlinked_auto_ids.push(row.id.clone());
            }

            // Decide which sections should have an automatic sample for this stem
            let mut target_sec_indices: Vec<usize> = if let Some(activity_list) = stem_activity {
                let mut active: Vec<usize> = cleaned
                    .iter()
                    .enumerate()
                    .filter(|(idx, sec)| {
                        sec.end_beat > sec.start_beat
                            && activity_list
                                .get(*idx)
                                .and_then(|m| m.get(stem))
                                .map(|st| st.active)
                                .unwrap_or(false)
                    })
                    .map(|(idx, _)| idx)
                    .collect();

                // Always keep pinned section-linked loops even if audio dipped quiet
                for (&sec_idx, &(_, row)) in &linked_by_sec {
                    if row.is_pinned
                        && cleaned[sec_idx].end_beat > cleaned[sec_idx].start_beat
                        && !active.contains(&sec_idx)
                    {
                        active.push(sec_idx);
                    }
                }

                let max_auto = 8usize.saturating_sub(preserved_manual.len());
                if active.len() > max_auto {
                    active.sort_by(|&a, &b| {
                        let a_pin = linked_by_sec.get(&a).map(|(_, r)| r.is_pinned).unwrap_or(false);
                        let b_pin = linked_by_sec.get(&b).map(|(_, r)| r.is_pinned).unwrap_or(false);
                        let a_pri = section_priority(&cleaned[a].label);
                        let b_pri = section_priority(&cleaned[b].label);
                        let a_e = activity_list
                            .get(a)
                            .and_then(|m| m.get(stem))
                            .map(|s| s.energy_score)
                            .unwrap_or(0.5);
                        let b_e = activity_list
                            .get(b)
                            .and_then(|m| m.get(stem))
                            .map(|s| s.energy_score)
                            .unwrap_or(0.5);
                        b_pin
                            .cmp(&a_pin)
                            .then_with(|| b_pri.cmp(&a_pri))
                            .then_with(|| {
                                b_e.partial_cmp(&a_e)
                                    .unwrap_or(std::cmp::Ordering::Equal)
                            })
                            .then_with(|| a.cmp(&b))
                    });
                    active.truncate(max_auto);
                }
                active.sort_unstable();
                active
            } else {
                // Without audio buffers (e.g. unit tests / missing files), keep and update linked loops
                let mut linked_indices: Vec<usize> = linked_by_sec
                    .keys()
                    .copied()
                    .filter(|&idx| cleaned[idx].end_beat > cleaned[idx].start_beat)
                    .collect();
                linked_indices.sort_unstable();
                linked_indices
            };

            let should_prune_unlinked = stem_activity.is_some();

            let mut surviving_ids: HashSet<String> = HashSet::new();
            let mut newly_created_ids: Vec<String> = Vec::new();

            // Delete unpinned auto-loops that are no longer active; keep surviving ones tracked
            if should_prune_unlinked {
                for id in &unlinked_auto_ids {
                    tx.execute("DELETE FROM loops WHERE id = ?1", params![id])?;
                }
                for (&sec_idx, &(_, row)) in &linked_by_sec {
                    if !target_sec_indices.contains(&sec_idx) {
                        if !row.is_pinned {
                            tx.execute("DELETE FROM loops WHERE id = ?1", params![row.id])?;
                        } else {
                            surviving_ids.insert(row.id.clone());
                        }
                    }
                }
            } else {
                for id in &unlinked_auto_ids {
                    tx.execute(
                        "UPDATE loops SET section_index = NULL WHERE id = ?1",
                        params![id],
                    )?;
                    surviving_ids.insert(id.clone());
                }
                for (&sec_idx, &(_, row)) in &linked_by_sec {
                    if !target_sec_indices.contains(&sec_idx) {
                        surviving_ids.insert(row.id.clone());
                    }
                }
            }

            // Upsert every target active section loop
            for sec_idx in target_sec_indices.drain(..) {
                let sec = &cleaned[sec_idx];
                let sb = sec.start_beat;
                let eb = sec.end_beat;
                let bars = (((eb.saturating_sub(sb)) as f64) / 4.0).round().max(1.0) as i64;
                let new_label = &new_display_labels[sec_idx];
                let stats = stem_activity
                    .and_then(|list| list.get(sec_idx))
                    .and_then(|m| m.get(stem))
                    .copied();

                if let Some(&(old_sec_idx, existing)) = linked_by_sec.get(&sec_idx) {
                    let old_auto_label = old_display_labels.get(old_sec_idx).map(String::as_str);
                    let old_raw_label = old_sections.get(old_sec_idx).map(|s| s.label.as_str());
                    let cur_trimmed = existing.label.trim();
                    let keep_custom_label = !cur_trimmed.is_empty()
                        && !old_auto_label
                            .map(|o| o.eq_ignore_ascii_case(cur_trimmed))
                            .unwrap_or(false)
                        && !old_raw_label
                            .map(|o| o.eq_ignore_ascii_case(cur_trimmed))
                            .unwrap_or(false)
                        && !new_label.eq_ignore_ascii_case(cur_trimmed);
                    let final_label = if keep_custom_label {
                        existing.label.as_str()
                    } else {
                        new_label.as_str()
                    };

                    if let Some(st) = stats {
                        tx.execute(
                            "UPDATE loops
                             SET start_beat = ?2, end_beat = ?3, bar_count = ?4, label = ?5,
                                 energy_score = ?6, seam_score = ?7, section_index = ?8
                             WHERE id = ?1",
                            params![
                                existing.id,
                                sb as i64,
                                eb as i64,
                                bars,
                                final_label,
                                st.energy_score as f64,
                                st.seam_score as f64,
                                sec_idx as i64,
                            ],
                        )?;
                    } else {
                        tx.execute(
                            "UPDATE loops
                             SET start_beat = ?2, end_beat = ?3, bar_count = ?4, label = ?5,
                                 section_index = ?6
                             WHERE id = ?1",
                            params![
                                existing.id,
                                sb as i64,
                                eb as i64,
                                bars,
                                final_label,
                                sec_idx as i64,
                            ],
                        )?;
                    }
                    surviving_ids.insert(existing.id.clone());
                } else {
                    let new_id = format!(
                        "{track_id}_{stem}_sec{sec_idx}_{}",
                        &uuid::Uuid::new_v4().simple().to_string()[..6]
                    );
                    let (energy, seam) = stats
                        .map(|s| (s.energy_score as f64, s.seam_score as f64))
                        .unwrap_or((0.5, 0.85));
                    tx.execute(
                        "INSERT INTO loops (
                            id, track_id, stem_type, slot_order, label, lyrics_text,
                            start_beat, end_beat, bar_count, pickup_ms, energy_score,
                            seam_score, warp_mode, is_pinned, is_hidden, section_index
                        ) VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7, ?8, 0.0, ?9, ?10, 'beat_lock', 0, 0, ?11)",
                        params![
                            new_id,
                            track_id,
                            stem,
                            (stem_rows.len() + newly_created_ids.len()) as i64,
                            new_label,
                            sb as i64,
                            eb as i64,
                            bars,
                            energy,
                            seam,
                            sec_idx as i64,
                        ],
                    )?;
                    newly_created_ids.push(new_id);
                }
            }

            for row in &preserved_manual {
                surviving_ids.insert(row.id.clone());
            }

            // Preserve the user's dragged slot order for all surviving loops,
            // then append any newly created section loops at the end.
            let mut ordered_final_ids: Vec<String> = stem_rows
                .iter()
                .filter(|r| surviving_ids.contains(&r.id))
                .map(|r| r.id.clone())
                .collect();
            ordered_final_ids.extend(newly_created_ids);

            // Assign clean contiguous slot_order (0..N-1)
            for (slot_idx, loop_id) in ordered_final_ids.iter().enumerate() {
                tx.execute(
                    "UPDATE loops SET slot_order = ?2 WHERE id = ?1",
                    params![loop_id, slot_idx as i64],
                )?;
            }
        }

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
        }

        let source = tx
            .query_row(
                "SELECT track_id, stem_type, label, lyrics_text,
                        start_beat, end_beat, bar_count, pickup_ms,
                        energy_score, seam_score, warp_mode, active_stems_json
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
                seam_score, warp_mode, is_pinned, is_hidden, section_index, active_stems_json
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 1, 0, NULL, ?14)",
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
        tx.commit()?;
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
                    seam_score, warp_mode, is_pinned, is_hidden, active_stems_json,
                    section_index
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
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
    if !cols.iter().any(|c| c == "section_index") {
        conn.execute("ALTER TABLE loops ADD COLUMN section_index INTEGER", [])?;
    }
    let mut tstmt = conn.prepare("PRAGMA table_info(tracks)")?;
    let tcols: Vec<String> = tstmt
        .query_map([], |r| r.get::<_, String>(1))?
        .filter_map(Result::ok)
        .collect();
    if !tcols.iter().any(|c| c == "integrated_lufs") {
        conn.execute("ALTER TABLE tracks ADD COLUMN integrated_lufs REAL", [])?;
    }
    Ok(())
}

fn title_case_section_label(raw: &str) -> String {
    let words: Vec<String> = raw
        .split_whitespace()
        .map(|w| {
            w.split('-')
                .map(|part| {
                    let mut chars = part.chars();
                    match chars.next() {
                        Some(first) => {
                            let mut out = first.to_uppercase().to_string();
                            out.push_str(&chars.as_str().to_lowercase());
                            out
                        }
                        None => String::new(),
                    }
                })
                .collect::<Vec<_>>()
                .join("-")
        })
        .collect();
    if words.is_empty() {
        "Section".to_string()
    } else {
        words.join(" ")
    }
}

fn strip_trailing_section_number(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some((head, tail)) = trimmed.rsplit_once(char::is_whitespace) {
        if !head.trim().is_empty() && !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) {
            return head.trim();
        }
    }
    trimmed
}

/// Produce numbered section display labels (`Intro`, `Chorus`, `Break 2`, `Bridge`, `Chorus 2`, ...).
pub fn format_section_display_labels(sections: &[SectionDto]) -> Vec<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut labels = Vec::with_capacity(sections.len());
    for sec in sections {
        let base = strip_trailing_section_number(&sec.label);
        let base_or_default = if base.is_empty() { "section" } else { base };
        let key = base_or_default.to_lowercase();
        let n = counts.entry(key).and_modify(|c| *c += 1).or_insert(1);
        let pretty = title_case_section_label(base_or_default);
        if *n == 1 {
            labels.push(pretty);
        } else {
            labels.push(format!("{pretty} {}", *n));
        }
    }
    labels
}

fn section_priority(label: &str) -> u8 {
    match strip_trailing_section_number(label).to_lowercase().as_str() {
        "chorus" | "drop" => 6,
        "bridge" => 5,
        "intro" | "break" => 4,
        "verse" => 3,
        "outro" => 2,
        _ => 3,
    }
}

fn map_old_sections_to_new(
    old_sections: &[SectionDto],
    new_sections: &[SectionDto],
) -> HashMap<usize, usize> {
    let mut map = HashMap::new();
    if old_sections.is_empty() || new_sections.is_empty() {
        return map;
    }
    if old_sections.len() == new_sections.len() {
        for idx in 0..old_sections.len() {
            map.insert(idx, idx);
        }
        return map;
    }

    let mut used_new = vec![false; new_sections.len()];

    // Pass 1: exact (start_beat, end_beat) and case-insensitive label match
    for (old_idx, old_s) in old_sections.iter().enumerate() {
        if let Some(new_idx) = new_sections.iter().enumerate().position(|(ni, new_s)| {
            !used_new[ni]
                && old_s.start_beat == new_s.start_beat
                && old_s.end_beat == new_s.end_beat
                && old_s.label.eq_ignore_ascii_case(&new_s.label)
        }) {
            used_new[new_idx] = true;
            map.insert(old_idx, new_idx);
        }
    }

    // Pass 2: same label with overlapping beat range (e.g. a split section keeping its left half)
    for (old_idx, old_s) in old_sections.iter().enumerate() {
        if map.contains_key(&old_idx) {
            continue;
        }
        let best = new_sections
            .iter()
            .enumerate()
            .filter(|(ni, new_s)| {
                !used_new[*ni] && old_s.label.eq_ignore_ascii_case(&new_s.label)
            })
            .filter_map(|(ni, new_s)| {
                let overlap_start = old_s.start_beat.max(new_s.start_beat);
                let overlap_end = old_s.end_beat.min(new_s.end_beat);
                if overlap_end <= overlap_start {
                    return None;
                }
                let anchor_bonus = usize::from(old_s.start_beat == new_s.start_beat)
                    + usize::from(old_s.end_beat == new_s.end_beat);
                let overlap = overlap_end - overlap_start;
                Some((ni, anchor_bonus, overlap))
            })
            .max_by_key(|&(_, bonus, overlap)| (bonus, overlap));
        if let Some((new_idx, _, _)) = best {
            used_new[new_idx] = true;
            map.insert(old_idx, new_idx);
        }
    }

    map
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
    let stem_type: String = r.get(7)?;
    let active_json: Option<String> = r.get(20)?;
    let active_stems = parse_active_stems_strings(&stem_type, active_json.as_deref());
    let section_index = r
        .get::<_, Option<i64>>(21)?
        .and_then(|v| usize::try_from(v).ok());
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
        section_index,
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
        assert_eq!(multi.active_stems, vec!["drums".to_string(), "melody".to_string()]);
        assert_eq!(multi.semitone_distance, Some(-4));
        assert!(!multi.key_compatible);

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
        // Sections reflect updated boundary
        assert_eq!(detail.sections.len(), 2);
        assert_eq!(detail.sections[0].end_beat, 16);
        assert!((detail.sections[0].end_sec - 8.0).abs() < 1e-6);
        assert_eq!(detail.sections[1].start_beat, 16);
        assert!((detail.sections[1].start_sec - 8.0).abs() < 1e-6);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn update_sections_syncs_exact_section_loops_and_preserves_custom_loops() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "mashedup_db_sec_sync_test_{}",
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
                end_beat: 32,
                start_sec: 8.0,
                end_sec: 16.0,
            },
            SectionDto {
                label: "break".into(),
                start_beat: 32,
                end_beat: 40,
                start_sec: 16.0,
                end_sec: 20.0,
            },
            SectionDto {
                label: "bridge".into(),
                start_beat: 40,
                end_beat: 48,
                start_sec: 20.0,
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

        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO tracks (id, file_path, title, duration_sec, avg_bpm, analysis_status)
                 VALUES ('ts2', '/tmp/ts2.wav', 'Section Sync Test', 32.0, 120.0, 'ready')",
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
            // Seed section-linked drums loops + one custom user loop
            conn.execute(
                "INSERT INTO loops (id, track_id, stem_type, slot_order, label, start_beat, end_beat, bar_count, energy_score, seam_score, is_pinned, section_index)
                 VALUES ('ts2_drums_sec0', 'ts2', 'drums', 0, 'Intro', 0, 16, 4, 0.3, 0.9, 0, 0)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO loops (id, track_id, stem_type, slot_order, label, start_beat, end_beat, bar_count, energy_score, seam_score, is_pinned, section_index)
                 VALUES ('ts2_drums_sec1', 'ts2', 'drums', 1, 'Chorus', 16, 32, 4, 0.9, 0.9, 0, 1)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO loops (id, track_id, stem_type, slot_order, label, start_beat, end_beat, bar_count, energy_score, seam_score, is_pinned, section_index)
                 VALUES ('ts2_drums_custom_abc123', 'ts2', 'drums', 2, 'My Custom Fill', 28, 32, 1, 0.8, 0.9, 1, NULL)",
                [],
            )
            .unwrap();
        }

        // Move Intro/Chorus seam from beat 16 to beat 20, and supply stem activity:
        // drums active on Intro (0), Chorus (1), Chorus 2 (4); silent on Break (2) and Bridge (3).
        // vocals active only on Chorus (1), Bridge (3), Chorus 2 (4).
        let mut edited_sections = orig_sections.clone();
        edited_sections[0].end_beat = 20;
        edited_sections[0].end_sec = 10.0;
        edited_sections[1].start_beat = 20;
        edited_sections[1].start_sec = 10.0;

        let active_stat = SectionStemStats {
            active: true,
            energy_score: 0.75,
            seam_score: 0.92,
        };
        let mut activity: Vec<HashMap<String, SectionStemStats>> =
            vec![HashMap::new(); edited_sections.len()];
        activity[0].insert("drums".into(), active_stat);
        activity[1].insert("drums".into(), active_stat);
        activity[1].insert("vocals".into(), active_stat);
        activity[3].insert("vocals".into(), active_stat);
        activity[4].insert("drums".into(), active_stat);
        activity[4].insert("vocals".into(), active_stat);

        store
            .update_sections_and_sync_loops("ts2", &edited_sections, Some(&activity))
            .unwrap();

        let detail = store.get_track_detail("ts2").unwrap();
        let drums: Vec<&LoopDto> = detail.loops.iter().filter(|l| l.stem_type == "drums").collect();
        let vocals: Vec<&LoopDto> = detail.loops.iter().filter(|l| l.stem_type == "vocals").collect();

        // Drums: existing loops stay in order (Intro, Chorus, custom), newly active Chorus 2 appends at end!
        assert_eq!(drums.len(), 4);
        assert_eq!(drums[0].id, "ts2_drums_sec0");
        assert_eq!(drums[0].label, "Intro");
        assert_eq!(drums[0].start_beat, 0);
        assert_eq!(drums[0].end_beat, 20);
        assert_eq!(drums[0].bar_count, 5);
        assert_eq!(drums[1].id, "ts2_drums_sec1");
        assert_eq!(drums[1].label, "Chorus");
        assert_eq!(drums[1].start_beat, 20);
        assert_eq!(drums[1].end_beat, 32);
        assert_eq!(drums[1].bar_count, 3);
        assert_eq!(drums[2].id, "ts2_drums_custom_abc123");
        assert_eq!(drums[2].start_beat, 28);
        assert_eq!(drums[2].end_beat, 32);
        assert_eq!(drums[3].label, "Chorus 2");
        assert_eq!(drums[3].start_beat, 48);
        assert_eq!(drums[3].end_beat, 64);
        assert_eq!(drums[3].section_index, Some(4));

        // Drag-reordering loops keeps their exact order without auto-pinning, even across section edits
        let chorus2_id = drums[3].id.clone();
        let dragged_order = vec![
            chorus2_id.clone(),
            "ts2_drums_custom_abc123".to_string(),
            "ts2_drums_sec1".to_string(),
            "ts2_drums_sec0".to_string(),
        ];
        store
            .reorder_loops("ts2", "drums", &dragged_order)
            .unwrap();
        let after_reorder = store.get_track_detail("ts2").unwrap();
        let reordered_drums: Vec<&LoopDto> = after_reorder
            .loops
            .iter()
            .filter(|l| l.stem_type == "drums")
            .collect();
        assert_eq!(
            reordered_drums.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(),
            vec![
                chorus2_id.as_str(),
                "ts2_drums_custom_abc123",
                "ts2_drums_sec1",
                "ts2_drums_sec0"
            ]
        );
        assert!(!reordered_drums[0].is_pinned);
        assert!(!reordered_drums[2].is_pinned);
        assert!(!reordered_drums[3].is_pinned);

        store
            .update_sections_and_sync_loops("ts2", &edited_sections, Some(&activity))
            .unwrap();
        let after_resync = store.get_track_detail("ts2").unwrap();
        let resynced_drums: Vec<&LoopDto> = after_resync
            .loops
            .iter()
            .filter(|l| l.stem_type == "drums")
            .collect();
        assert_eq!(
            resynced_drums.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(),
            vec![
                chorus2_id.as_str(),
                "ts2_drums_custom_abc123",
                "ts2_drums_sec1",
                "ts2_drums_sec0"
            ]
        );

        // Vocals: created only for active sections Chorus, Bridge, Chorus 2 (Intro & Break skipped!)
        assert_eq!(
            vocals.iter().map(|v| v.label.as_str()).collect::<Vec<_>>(),
            vec!["Chorus", "Bridge", "Chorus 2"]
        );
        assert_eq!(vocals[0].start_beat, 20);
        assert_eq!(vocals[0].end_beat, 32);

        // Manually trimming a loop detaches its section_index
        store
            .update_loop(&LoopUpdateInput {
                id: "ts2_drums_sec0".into(),
                label: None,
                start_beat: Some(4),
                end_beat: Some(20),
                bar_count: Some(4),
                pickup_ms: None,
                warp_mode: None,
                is_pinned: None,
                is_hidden: None,
                lyrics_text: None,
                active_stems: None,
            })
            .unwrap();
        let after_trim = store.get_track_detail("ts2").unwrap();
        let trimmed = after_trim.loops.iter().find(|l| l.id == "ts2_drums_sec0").unwrap();
        assert_eq!(trimmed.section_index, None);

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
                 ('l0', 'tdup', 'drums', 0, 'Chorus', 'Drop it', 16, 32, 4, 25.0, 0.82, 0.94, 'bar_lock', 0, 0, 1, '[\"drums\",\"melody\"]'),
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
            vec!["drums".to_string(), "melody".to_string()]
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
    fn update_sections_insert_split_and_delete_preserves_downstream_loop_ids() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "mashedup_db_test_sec_insert_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let store = LibraryStore::open(tmp_dir.join("test.db")).unwrap();
        {
            let conn = store.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO tracks (id, file_path, title, avg_bpm, camelot_key, analysis_status)
                 VALUES ('ts3', '/tmp/ts3.wav', 'Section Insert Test', 120.0, '8A', 'ready')",
                [],
            )
            .unwrap();
            let initial_sections = vec![
                SectionDto {
                    label: "intro".into(),
                    start_beat: 0,
                    end_beat: 16,
                    start_sec: 0.0,
                    end_sec: 8.0,
                },
                SectionDto {
                    label: "drop".into(),
                    start_beat: 16,
                    end_beat: 48,
                    start_sec: 8.0,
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
            let beat_times: Vec<f64> = (0..=64).map(|b| b as f64 * 0.5).collect();
            conn.execute(
                "INSERT INTO beatgrids (track_id, beat_times_json, downbeat_indices_json, sections_json)
                 VALUES ('ts3', ?1, '[0,4,8,12,16,20,24,28,32,36,40,44,48,52,56,60,64]', ?2)",
                params![
                    serde_json::to_string(&beat_times).unwrap(),
                    serde_json::to_string(&initial_sections).unwrap(),
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO loops (
                    id, track_id, stem_type, slot_order, label, lyrics_text,
                    start_beat, end_beat, bar_count, pickup_ms, energy_score,
                    seam_score, warp_mode, is_pinned, is_hidden, section_index
                 ) VALUES
                 ('ts3_drums_intro', 'ts3', 'drums', 0, 'Intro', NULL, 0, 16, 4, 0.0, 0.6, 0.9, 'beat_lock', 0, 0, 0),
                 ('ts3_drums_drop', 'ts3', 'drums', 1, 'Drop', NULL, 16, 48, 8, 0.0, 0.9, 0.9, 'beat_lock', 0, 0, 1),
                 ('ts3_drums_chorus', 'ts3', 'drums', 2, 'Main Hook', NULL, 48, 64, 4, 0.0, 0.85, 0.9, 'beat_lock', 1, 0, 2)",
                [],
            )
            .unwrap();
        }

        // Split Drop (16..48) into Drop (16..32) + Break (32..48), shifting Chorus from idx 2 -> 3
        let split_sections = vec![
            SectionDto {
                label: "intro".into(),
                start_beat: 0,
                end_beat: 16,
                start_sec: 0.0,
                end_sec: 8.0,
            },
            SectionDto {
                label: "drop".into(),
                start_beat: 16,
                end_beat: 32,
                start_sec: 8.0,
                end_sec: 16.0,
            },
            SectionDto {
                label: "break".into(),
                start_beat: 32,
                end_beat: 48,
                start_sec: 16.0,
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
        let active_drums = || {
            let mut m = HashMap::new();
            m.insert(
                "drums".to_string(),
                SectionStemStats {
                    active: true,
                    energy_score: 0.8,
                    seam_score: 0.9,
                },
            );
            m
        };
        let activity = vec![active_drums(), active_drums(), active_drums(), active_drums()];
        store
            .update_sections_and_sync_loops("ts3", &split_sections, Some(&activity))
            .unwrap();

        let detail = store.get_track_detail("ts3").unwrap();
        assert_eq!(detail.sections.len(), 4);
        let drums: Vec<&LoopDto> = detail
            .loops
            .iter()
            .filter(|l| l.stem_type == "drums")
            .collect();
        assert_eq!(drums.len(), 4);

        let drop_lp = drums.iter().find(|l| l.id == "ts3_drums_drop").unwrap();
        assert_eq!(drop_lp.start_beat, 16);
        assert_eq!(drop_lp.end_beat, 32);
        assert_eq!(drop_lp.section_index, Some(1));

        // Downstream Chorus loop keeps its original ID, custom label, pinned state, and remaps to section_index 3!
        let chorus_lp = drums.iter().find(|l| l.id == "ts3_drums_chorus").unwrap();
        assert_eq!(chorus_lp.start_beat, 48);
        assert_eq!(chorus_lp.end_beat, 64);
        assert_eq!(chorus_lp.label, "Main Hook");
        assert_eq!(chorus_lp.section_index, Some(3));
        assert!(chorus_lp.is_pinned);

        // New Break loop was automatically created for section_index 2
        let break_lp = drums.iter().find(|l| l.section_index == Some(2)).unwrap();
        assert_eq!(break_lp.label, "Break");
        assert_eq!(break_lp.start_beat, 32);
        assert_eq!(break_lp.end_beat, 48);

        // Now delete Break (idx 2): Break loop is removed, Chorus remaps back to section_index 2
        let after_delete = vec![
            split_sections[0].clone(),
            split_sections[1].clone(),
            split_sections[3].clone(),
        ];
        let del_activity = vec![active_drums(), active_drums(), active_drums()];
        store
            .update_sections_and_sync_loops("ts3", &after_delete, Some(&del_activity))
            .unwrap();

        let detail2 = store.get_track_detail("ts3").unwrap();
        let drums2: Vec<&LoopDto> = detail2
            .loops
            .iter()
            .filter(|l| l.stem_type == "drums")
            .collect();
        assert_eq!(drums2.len(), 3);
        let chorus_lp2 = drums2.iter().find(|l| l.id == "ts3_drums_chorus").unwrap();
        assert_eq!(chorus_lp2.section_index, Some(2));
        assert_eq!(chorus_lp2.label, "Main Hook");

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
