//! Sample Editor 4-Lane Mini DAW: Non-destructive multi-lane arrangement renderer,
//! live preview generator, source waveform provider, and lossless FLAC stem baker.

use std::collections::HashMap;
use std::f32::consts::FRAC_PI_2;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{anyhow, Result};
use mashedup_audio_engine::decoder::{AudioBufferCache, StereoBuffer};
use mashedup_audio_engine::engine::{
    compute_slot_waveform_peaks_with_wings, effective_beatgrid_for_loop, AudioEngine,
    SlotWaveformData,
};
use mashedup_audio_engine::recorder::encode_stereo_flac;
use mashedup_audio_engine::types::{
    canonicalize_active_stems, stems_to_mask, BeatGridData, SlotStemWaveforms, StemType,
};
use mashedup_audio_engine::warp::offline_stretch_and_pitch_stereo;
use serde::{Deserialize, Serialize};

use crate::db::{resolve_stem_file, LibraryStore, LoopDto, NewLoopInput};
use crate::sample_clips::{self, CLIP_PADDING_SEC};

pub const DAW_SAMPLE_RATE: u32 = 44100;
pub const DAW_NUM_LANES: usize = 4;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DawLane {
    pub index: usize,
    pub name: String,
    #[serde(default = "default_one_f32")]
    pub volume: f32,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub solo: bool,
    #[serde(default)]
    pub color: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DawClipSourceKind {
    #[serde(rename = "self")]
    SelfClip,
    Loop,
    TrackRegion,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DawClip {
    pub id: String,
    pub lane: usize,
    pub label: String,
    pub source_kind: DawClipSourceKind,
    #[serde(default)]
    pub source_loop_id: Option<String>,
    #[serde(default)]
    pub source_track_id: Option<String>,
    #[serde(default)]
    pub source_start_beat: f64,
    #[serde(default = "default_four_f64")]
    pub source_total_beats: f64,
    #[serde(default = "default_bpm_f64")]
    pub source_bpm: f64,
    #[serde(default)]
    pub timeline_start_beat: f64,
    #[serde(default = "default_four_f64")]
    pub duration_beats: f64,
    #[serde(default)]
    pub active_stems: Vec<String>,
    #[serde(default = "default_one_f32")]
    pub gain: f32,
    #[serde(default)]
    pub fade_in_beats: f64,
    #[serde(default)]
    pub fade_out_beats: f64,
    #[serde(default)]
    pub pitch_semitones: i32,
    #[serde(default)]
    pub reverse: bool,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub color: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DawOriginSnapshot {
    pub start_beat: usize,
    pub end_beat: usize,
    pub bar_count: usize,
    #[serde(default)]
    pub start_sec: Option<f64>,
    #[serde(default)]
    pub end_sec: Option<f64>,
    #[serde(default)]
    pub intro_beats: f64,
    #[serde(default)]
    pub outro_beats: f64,
    #[serde(default)]
    pub pickup_ms: f64,
    #[serde(default)]
    pub clip_offset_sec: f64,
    #[serde(default = "default_bpm_f64")]
    pub bpm: f64,
    #[serde(default)]
    pub active_stems: Option<Vec<String>>,
    #[serde(default)]
    pub bpm_override: Option<f64>,
    #[serde(default)]
    pub available_stems: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SampleArrangement {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default = "default_bpm_f64")]
    pub bpm: f64,
    #[serde(default = "default_sixteen_f64")]
    pub length_beats: f64,
    #[serde(default = "default_quarter_f64")]
    pub snap_beats: f64,
    #[serde(default)]
    pub lanes: Vec<DawLane>,
    #[serde(default)]
    pub clips: Vec<DawClip>,
    #[serde(default)]
    pub origin: Option<DawOriginSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DawPreviewResult {
    pub preview_id: String,
    pub duration_sec: f64,
    pub peaks: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DawBakeResult {
    pub loop_id: String,
    pub is_new: bool,
    pub bar_count: usize,
    pub length_beats: f64,
    pub bpm: f64,
    pub active_stems: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DawSourceWaveformResult {
    pub peaks: Vec<u8>,
    pub stems: SlotStemWaveforms,
    pub total_beats: f64,
    pub bpm: f64,
}

fn default_one_f32() -> f32 {
    1.0
}
fn default_four_f64() -> f64 {
    4.0
}
fn default_sixteen_f64() -> f64 {
    16.0
}
fn default_quarter_f64() -> f64 {
    0.25
}
fn default_bpm_f64() -> f64 {
    124.0
}
fn default_version() -> u32 {
    1
}

struct ResolvedSource {
    stems: [Option<Arc<StereoBuffer>>; 3],
    grid: BeatGridData,
    anchor_beat: f64,
    total_beats: f64,
    bpm: f64,
    /// `true` when audio came from a single unseparated track or standalone audio file
    /// (populated into a single slot), so clips requesting another stem name fall back
    /// to rendering this buffer once rather than outputting silence.
    is_single_file_fallback: bool,
}

const STEM_AUDIO_EXTS: &[&str] = &["flac", "wav", "aiff", "m4a", "mp3", "ogg"];
const STEM_BASENAMES: &[&str] = &["drums", "instrumental", "vocals", "melody", "other", "bass"];

fn remove_dir_stem_files(dir: &Path) {
    if !dir.is_dir() {
        return;
    }
    for base in STEM_BASENAMES {
        for ext in STEM_AUDIO_EXTS {
            let p = dir.join(format!("{base}.{ext}"));
            if p.is_file() {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
}

fn find_origin_standalone_audio(origin_dir: &Path) -> Option<PathBuf> {
    if !origin_dir.is_dir() {
        return None;
    }
    for ext in STEM_AUDIO_EXTS {
        let p = origin_dir.join(format!("source.{ext}"));
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
enum SourceCacheKey {
    SelfOrigin(String),
    Loop(String),
    Track(String),
}

fn origin_dir_for_loop(sample_clips_dir: &Path, loop_id: &str) -> Result<PathBuf> {
    Ok(sample_clips::clip_dir_for_loop(sample_clips_dir, loop_id)?.join("origin"))
}

fn has_valid_dir_stems(dir: &Path) -> bool {
    dir.is_dir()
        && StemType::ALL
            .into_iter()
            .any(|st| resolve_stem_file(dir, st).is_ok())
}

fn decode_stems_from_dir(
    dir: &Path,
    offset_sec: f64,
    cache: &AudioBufferCache,
) -> [Option<Arc<StereoBuffer>>; 3] {
    let mut out: [Option<Arc<StereoBuffer>>; 3] = [None, None, None];
    if !dir.is_dir() {
        return out;
    }
    for st in StemType::ALL {
        if let Ok(p) = resolve_stem_file(dir, st) {
            out[st.index()] = cache.get_or_decode_with_offset(&p, offset_sec).ok();
        }
    }
    out
}

/// Snapshot the original unedited sample audio into `data/sample_clips/<loop_id>/origin/`
/// before the very first Mini DAW bake overwrites `data/sample_clips/<loop_id>/`.
pub fn ensure_origin_snapshot(
    store: &LibraryStore,
    cache: &AudioBufferCache,
    sample_clips_dir: &Path,
    stems_cache_dir: &Path,
    loop_id: &str,
) -> Result<(PathBuf, DawOriginSnapshot)> {
    let track_id = store
        .get_track_id_for_loop(loop_id)?
        .ok_or_else(|| anyhow!("Sample {loop_id} not found"))?;
    let detail = store.get_track_detail(&track_id)?;
    let lp = detail
        .loops
        .iter()
        .find(|l| l.id == loop_id)
        .ok_or_else(|| anyhow!("Sample {loop_id} not found on track"))?;

    let origin_dir = origin_dir_for_loop(sample_clips_dir, loop_id)?;
    let origin_meta_path = origin_dir.join("origin_meta.json");

    // If `origin_meta.json` already exists and parses cleanly, preserve the authoritative
    // pre-DAW snapshot (works for both 3-stem clips and standalone/unseparated tracks!).
    if let Some(meta) = load_origin_meta(&origin_dir) {
        return Ok((origin_dir, meta));
    }

    // Ensure the unedited loop has a baked clip first if we only have full-track stems.
    if !sample_clips::has_valid_baked_clip(lp.clip_dir.as_deref()) {
        let _ = sample_clips::bake_sample_clip(
            store,
            cache,
            sample_clips_dir,
            stems_cache_dir,
            loop_id,
        )?;
    }

    let fresh_detail = store.get_track_detail(&track_id)?;
    let fresh_lp = fresh_detail
        .loops
        .iter()
        .find(|l| l.id == loop_id)
        .ok_or_else(|| anyhow!("Sample {loop_id} vanished"))?;

    let snap = DawOriginSnapshot {
        start_beat: fresh_lp.start_beat,
        end_beat: fresh_lp.end_beat,
        bar_count: fresh_lp.bar_count,
        start_sec: fresh_lp.start_sec,
        end_sec: fresh_lp.end_sec,
        intro_beats: fresh_lp.intro_beats,
        outro_beats: fresh_lp.outro_beats,
        pickup_ms: fresh_lp.pickup_ms,
        clip_offset_sec: fresh_lp.clip_offset_sec,
        bpm: fresh_lp
            .bpm
            .or(fresh_detail.track.avg_bpm)
            .unwrap_or(124.0),
        active_stems: Some(fresh_lp.active_stems.clone()),
        bpm_override: fresh_lp.bpm_override,
        available_stems: fresh_lp.available_stems.clone(),
    };

    std::fs::create_dir_all(&origin_dir)?;
    let mut copied_stems = false;
    if let Some(clip_dir_str) = fresh_lp.clip_dir.as_deref().filter(|s| !s.trim().is_empty()) {
        let src_dir = Path::new(clip_dir_str);
        if has_valid_dir_stems(src_dir) {
            for st in StemType::ALL {
                if let Ok(src_file) = resolve_stem_file(src_dir, st) {
                    let ext = src_file
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("flac");
                    let dst_file = origin_dir.join(format!("{}.{ext}", st.as_str()));
                    std::fs::copy(&src_file, &dst_file)?;
                    copied_stems = true;
                }
            }
        }
    }

    // For standalone audio samples (no 3-stem clip_dir), preserve a copy of the standalone
    // audio file inside `origin/source.<ext>` so future re-edits remain self-contained.
    if !copied_stems {
        if let Some(loop_audio) = store.get_loop_audio_file_path(loop_id) {
            let src_file = Path::new(&loop_audio);
            if src_file.is_file() {
                let ext = src_file
                    .extension()
                    .and_then(|e| e.to_str())
                    .filter(|e| STEM_AUDIO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
                    .map(|e| e.to_ascii_lowercase())
                    .unwrap_or_else(|| "wav".to_string());
                let dst_file = origin_dir.join(format!("source.{ext}"));
                std::fs::copy(src_file, &dst_file)?;
            }
        }
    }

    // Always persist `origin_meta.json` even for standalone / unseparated tracks so re-editing
    // and resetting never lose pre-DAW metadata or overwrite the snapshot.
    std::fs::write(&origin_meta_path, serde_json::to_string_pretty(&snap)?)?;

    Ok((origin_dir, snap))
}

fn load_origin_meta(origin_dir: &Path) -> Option<DawOriginSnapshot> {
    let txt = std::fs::read_to_string(origin_dir.join("origin_meta.json")).ok()?;
    serde_json::from_str(&txt).ok()
}

fn build_origin_snapshot_from_loop(lp: &LoopDto, fallback_bpm: f64) -> DawOriginSnapshot {
    DawOriginSnapshot {
        start_beat: lp.start_beat,
        end_beat: lp.end_beat,
        bar_count: lp.bar_count,
        start_sec: lp.start_sec,
        end_sec: lp.end_sec,
        intro_beats: lp.intro_beats,
        outro_beats: lp.outro_beats,
        pickup_ms: lp.pickup_ms,
        clip_offset_sec: lp.clip_offset_sec,
        bpm: lp.bpm.unwrap_or(fallback_bpm),
        active_stems: Some(lp.active_stems.clone()),
        bpm_override: lp.bpm_override,
        available_stems: lp.available_stems.clone(),
    }
}

fn resolve_self_source(
    store: &LibraryStore,
    cache: &AudioBufferCache,
    sample_clips_dir: &Path,
    stems_cache_dir: &Path,
    loop_id: &str,
    arrangement_origin: Option<&DawOriginSnapshot>,
) -> Result<ResolvedSource> {
    let track_id = store
        .get_track_id_for_loop(loop_id)?
        .ok_or_else(|| anyhow!("Target sample {loop_id} not found"))?;
    let detail = store.get_track_detail(&track_id)?;
    let lp = detail
        .loops
        .iter()
        .find(|l| l.id == loop_id)
        .ok_or_else(|| anyhow!("Target sample {loop_id} not found on track"))?;

    let base_grid = BeatGridData {
        beat_times: detail.beat_times.clone(),
        downbeat_indices: detail.downbeat_indices.clone(),
        avg_bpm: detail.track.avg_bpm.unwrap_or(124.0),
    };

    let origin_dir = origin_dir_for_loop(sample_clips_dir, loop_id)?;
    let has_origin_stems = has_valid_dir_stems(&origin_dir);
    let disk_origin = load_origin_meta(&origin_dir);
    let snap = if let Some(disk) = disk_origin {
        // Authoritative on-disk origin snapshot always takes precedence over client payload
        disk
    } else if lp.arrangement_json.is_none() {
        // Before the first DAW bake, DB `lp` is authoritative — never trust a client-supplied
        // `arrangement_origin.clip_offset_sec` of 0.0 over `lp.clip_offset_sec`!
        build_origin_snapshot_from_loop(lp, base_grid.avg_bpm)
    } else {
        arrangement_origin
            .cloned()
            .unwrap_or_else(|| build_origin_snapshot_from_loop(lp, base_grid.avg_bpm))
    };

    let bpm_override_for_grid = if lp.arrangement_json.is_some() {
        snap.bpm_override.or_else(|| {
            if (snap.bpm - base_grid.avg_bpm).abs() > 0.05 {
                Some(snap.bpm)
            } else {
                None
            }
        })
    } else {
        lp.bpm_override
    };

    let eff_grid = effective_beatgrid_for_loop(
        &base_grid,
        snap.start_beat,
        snap.end_beat,
        bpm_override_for_grid,
    );

    let mut is_single_file_fallback = false;
    let mut stems = if has_origin_stems {
        decode_stems_from_dir(&origin_dir, snap.clip_offset_sec, cache)
    } else if lp.arrangement_json.is_none() {
        if let Some(cd) = lp.clip_dir.as_deref().filter(|s| !s.trim().is_empty()) {
            // Always decode `lp.clip_dir` with authoritative `lp.clip_offset_sec`
            decode_stems_from_dir(Path::new(cd), lp.clip_offset_sec, cache)
        } else {
            [None, None, None]
        }
    } else {
        [None, None, None]
    };

    // Standalone audio preserved inside `origin/source.<ext>`
    if stems.iter().all(|b| b.is_none()) {
        if let Some(orig_audio) = find_origin_standalone_audio(&origin_dir) {
            if let Ok(buf) = cache.get_or_decode_with_offset(&orig_audio, snap.clip_offset_sec) {
                stems[StemType::Instrumental.index()] = Some(buf);
                is_single_file_fallback = true;
            }
        }
    }

    // Standalone loop audio (`loops.audio_file_path`)
    if stems.iter().all(|b| b.is_none()) {
        if let Some(loop_audio) = store.get_loop_audio_file_path(loop_id) {
            let p = Path::new(&loop_audio);
            if p.is_file() {
                if let Ok(buf) = cache.get_or_decode(p) {
                    stems[StemType::Instrumental.index()] = Some(buf);
                    is_single_file_fallback = true;
                }
            }
        }
    }

    if stems.iter().all(|b| b.is_none()) {
        let track_stems_dir = detail
            .track
            .stems_dir
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| stems_cache_dir.join(&detail.track.id));
        stems = decode_stems_from_dir(&track_stems_dir, 0.0, cache);
    }

    if stems.iter().all(|b| b.is_none()) {
        let src_path = Path::new(&detail.track.file_path);
        if src_path.is_file() {
            if let Ok(buf) = cache.get_or_decode(src_path) {
                stems[StemType::Instrumental.index()] = Some(buf);
                is_single_file_fallback = true;
            }
        }
    }

    let (anchor_beat, total_beats) = match (snap.start_sec, snap.end_sec) {
        (Some(s), Some(e)) if s.is_finite() && e.is_finite() && e > s + 0.01 => {
            let b0 = eff_grid.beat_at_time(s.max(0.0));
            let b1 = eff_grid.beat_at_time(e.max(s + 0.05));
            (b0, (b1 - b0).max(0.25))
        }
        _ => (
            snap.start_beat as f64,
            snap.end_beat.saturating_sub(snap.start_beat).max(1) as f64,
        ),
    };

    let bpm = snap.bpm.clamp(40.0, 240.0);

    Ok(ResolvedSource {
        stems,
        grid: eff_grid,
        anchor_beat,
        total_beats,
        bpm,
        is_single_file_fallback,
    })
}

fn resolve_loop_source(
    store: &LibraryStore,
    cache: &AudioBufferCache,
    source_loop_id: &str,
) -> Result<ResolvedSource> {
    let meta = store.get_loop_slot_meta(source_loop_id)?;
    let eff_grid = effective_beatgrid_for_loop(
        &meta.beatgrid,
        meta.start_beat,
        meta.end_beat,
        meta.bpm,
    );

    let mut is_single_file_fallback = false;
    let mut stems: [Option<Arc<StereoBuffer>>; 3] = [None, None, None];
    for st in StemType::ALL {
        if let Some(ref path_str) = meta.stem_file_paths[st.index()] {
            let p = Path::new(path_str);
            if p.is_file() {
                stems[st.index()] = cache
                    .get_or_decode_with_offset(p, meta.clip_offset_sec)
                    .ok();
            }
        }
    }
    if stems.iter().all(|b| b.is_none()) {
        let p = Path::new(&meta.stem_file_path);
        if p.is_file() {
            stems[meta.stem_type.index()] = cache
                .get_or_decode_with_offset(p, meta.clip_offset_sec)
                .ok();
            if stems[meta.stem_type.index()].is_some() {
                is_single_file_fallback = true;
            }
        }
    } else if store.get_loop_audio_file_path(source_loop_id).is_some()
        && stems.iter().filter(|b| b.is_some()).count() == 1
    {
        is_single_file_fallback = true;
    }

    let (anchor_beat, total_beats) = match (meta.start_sec, meta.end_sec) {
        (Some(s), Some(e)) if s.is_finite() && e.is_finite() && e > s + 0.01 => {
            let b0 = eff_grid.beat_at_time(s.max(0.0));
            let b1 = eff_grid.beat_at_time(e.max(s + 0.05));
            (b0, (b1 - b0).max(0.25))
        }
        _ => (
            meta.start_beat as f64,
            meta.end_beat.saturating_sub(meta.start_beat).max(1) as f64,
        ),
    };

    let bpm = meta
        .bpm
        .unwrap_or_else(|| eff_grid.nominal_loop_bpm(meta.start_beat, meta.end_beat))
        .clamp(40.0, 240.0);

    Ok(ResolvedSource {
        stems,
        grid: eff_grid,
        anchor_beat,
        total_beats,
        bpm,
        is_single_file_fallback,
    })
}

fn resolve_track_source(
    store: &LibraryStore,
    cache: &AudioBufferCache,
    stems_cache_dir: &Path,
    track_id: &str,
) -> Result<ResolvedSource> {
    let detail = store.get_track_detail(track_id)?;
    let dir_path = detail
        .track
        .stems_dir
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| stems_cache_dir.join(track_id));

    let mut is_single_file_fallback = false;
    let mut stems = decode_stems_from_dir(&dir_path, 0.0, cache);
    if stems.iter().all(|b| b.is_none()) {
        let src_path = Path::new(&detail.track.file_path);
        if src_path.is_file() {
            if let Ok(buf) = cache.get_or_decode(src_path) {
                stems[StemType::Instrumental.index()] = Some(buf);
                is_single_file_fallback = true;
            }
        }
    }

    let bpm = detail.track.avg_bpm.unwrap_or(124.0).clamp(40.0, 240.0);
    let grid = BeatGridData {
        beat_times: detail.beat_times.clone(),
        downbeat_indices: detail.downbeat_indices.clone(),
        avg_bpm: bpm,
    };

    let total_beats = if detail.beat_times.len() >= 2 {
        (detail.beat_times.len() - 1) as f64
    } else {
        (detail.track.duration_sec.max(1.0) * bpm / 60.0).max(4.0)
    };

    Ok(ResolvedSource {
        stems,
        grid,
        anchor_beat: 0.0,
        total_beats,
        bpm,
        is_single_file_fallback,
    })
}

/// Extract stereo audio from `buf` over `[src_start_sec, src_end_sec]`, resampled cleanly to
/// `DAW_SAMPLE_RATE` using 4-point Catmull-Rom cubic interpolation.
fn extract_resampled_slice(
    buf: &StereoBuffer,
    src_start_sec: f64,
    src_end_sec: f64,
    out_sr: u32,
) -> Vec<f32> {
    let dur_sec = (src_end_sec - src_start_sec).max(0.005);
    let out_frames = (dur_sec * out_sr as f64).round().max(16.0) as usize;
    let mut out = vec![0.0_f32; out_frames * 2];
    let src_sr = buf.sample_rate.max(1) as f64;
    let buf_start_f = buf.start_frame_offset as f64;
    let buf_end_f = buf.end_frame() as f64;

    if buf.num_frames() == 0 {
        return out;
    }

    for i in 0..out_frames {
        let t = src_start_sec + (i as f64 / out_sr as f64);
        let pos_f = t * src_sr;
        if pos_f >= buf_start_f && pos_f <= buf_end_f - 1.0 {
            let (l, r) = buf.sample_cubic(pos_f);
            out[i * 2] = l;
            out[i * 2 + 1] = r;
        }
    }
    out
}

#[inline]
fn soft_limit(x: f32) -> f32 {
    let ax = x.abs();
    if ax <= 0.94 {
        x
    } else {
        let over = ax - 0.94;
        let shaped = 0.94 + 0.055 * (over / 0.055).tanh();
        x.signum() * shaped.min(0.995)
    }
}

/// Render all 4 Mini DAW lanes into 3 separated stem buffers (`[drums, instrumental, vocals]`)
/// at `DAW_SAMPLE_RATE`, returning `(stems, total_frames, arr_bpm, length_beats)`.
pub fn render_arrangement_stems(
    store: &LibraryStore,
    cache: &AudioBufferCache,
    sample_clips_dir: &Path,
    stems_cache_dir: &Path,
    target_loop_id: &str,
    arrangement: &SampleArrangement,
) -> Result<([Vec<f32>; 3], usize, f64, f64)> {
    let arr_bpm = if arrangement.bpm.is_finite() {
        arrangement.bpm.clamp(40.0, 240.0)
    } else {
        124.0
    };
    let length_beats = if arrangement.length_beats.is_finite() {
        arrangement.length_beats.clamp(0.5, 256.0)
    } else {
        16.0
    };

    let beat_sec = 60.0 / arr_bpm;
    let total_frames = ((length_beats * beat_sec * DAW_SAMPLE_RATE as f64).round() as usize)
        .clamp(64, DAW_SAMPLE_RATE as usize * 60 * 5);

    let mut out_stems: [Vec<f32>; 3] = [
        vec![0.0_f32; total_frames * 2],
        vec![0.0_f32; total_frames * 2],
        vec![0.0_f32; total_frames * 2],
    ];

    // Resolve lane mixer states (always 4 lanes)
    let any_solo = arrangement
        .lanes
        .iter()
        .any(|l| l.index < DAW_NUM_LANES && l.solo);
    let mut lane_enabled = [!any_solo; DAW_NUM_LANES];
    let mut lane_volume = [1.0_f32; DAW_NUM_LANES];
    for lane in &arrangement.lanes {
        if lane.index < DAW_NUM_LANES {
            lane_enabled[lane.index] = if any_solo { lane.solo } else { !lane.muted };
            lane_volume[lane.index] = if lane.volume.is_finite() {
                lane.volume.clamp(0.0, 2.0)
            } else {
                1.0
            };
        }
    }

    let mut source_cache: HashMap<SourceCacheKey, ResolvedSource> = HashMap::new();

    for clip in &arrangement.clips {
        if clip.muted || clip.lane >= DAW_NUM_LANES {
            continue;
        }
        if !lane_enabled[clip.lane] {
            continue;
        }
        let clip_gain = if clip.gain.is_finite() {
            clip.gain.clamp(0.0, 2.5)
        } else {
            1.0
        } * lane_volume[clip.lane];
        if clip_gain <= 1e-6 {
            continue;
        }
        if !clip.duration_beats.is_finite() || clip.duration_beats <= 0.01 {
            continue;
        }
        if !clip.timeline_start_beat.is_finite() {
            continue;
        }

        let target_clip_frames =
            ((clip.duration_beats * beat_sec * DAW_SAMPLE_RATE as f64).round() as usize).max(16);
        let dst_start_frame =
            (clip.timeline_start_beat * beat_sec * DAW_SAMPLE_RATE as f64).round() as isize;
        if dst_start_frame >= total_frames as isize
            || dst_start_frame + (target_clip_frames as isize) <= 0
        {
            continue;
        }

        // Resolve source audio & beatgrid (cached per render pass)
        let cache_key = match clip.source_kind {
            DawClipSourceKind::SelfClip => SourceCacheKey::SelfOrigin(target_loop_id.to_string()),
            DawClipSourceKind::Loop => {
                let lid = clip
                    .source_loop_id
                    .as_deref()
                    .unwrap_or(target_loop_id);
                if lid == target_loop_id {
                    SourceCacheKey::SelfOrigin(target_loop_id.to_string())
                } else {
                    SourceCacheKey::Loop(lid.to_string())
                }
            }
            DawClipSourceKind::TrackRegion => {
                let Some(tid) = clip.source_track_id.as_deref() else {
                    continue;
                };
                SourceCacheKey::Track(tid.to_string())
            }
        };

        if !source_cache.contains_key(&cache_key) {
            let resolved = match &cache_key {
                SourceCacheKey::SelfOrigin(lid) => resolve_self_source(
                    store,
                    cache,
                    sample_clips_dir,
                    stems_cache_dir,
                    lid,
                    arrangement.origin.as_ref(),
                ),
                SourceCacheKey::Loop(lid) => resolve_loop_source(store, cache, lid),
                SourceCacheKey::Track(tid) => {
                    resolve_track_source(store, cache, stems_cache_dir, tid)
                }
            };
            if let Ok(src) = resolved {
                source_cache.insert(cache_key.clone(), src);
            } else {
                continue;
            }
        }

        let Some(src) = source_cache.get(&cache_key) else {
            continue;
        };

        // Determine active stems for this clip
        let mut requested_stems: Vec<StemType> = clip
            .active_stems
            .iter()
            .filter_map(|s| StemType::from_str_name(s))
            .collect();
        if requested_stems.is_empty() {
            requested_stems = StemType::ALL.to_vec();
        }
        let active_stems = canonicalize_active_stems(requested_stems[0], &requested_stems);

        let src_start_b = src.anchor_beat + clip.source_start_beat.max(0.0);
        let src_end_b = src_start_b + clip.duration_beats;
        let src_t0 = src.grid.time_at_beat(src_start_b);
        let src_t1 = src.grid.time_at_beat(src_end_b).max(src_t0 + 0.01);

        let min_edge_frames = ((0.004 * DAW_SAMPLE_RATE as f64).round() as usize)
            .min(target_clip_frames / 4);
        let fade_in_frames = ((clip.fade_in_beats.max(0.0) * beat_sec * DAW_SAMPLE_RATE as f64)
            .round() as usize)
            .max(min_edge_frames)
            .min(target_clip_frames / 2);
        let fade_out_frames = ((clip.fade_out_beats.max(0.0) * beat_sec * DAW_SAMPLE_RATE as f64)
            .round() as usize)
            .max(min_edge_frames)
            .min(target_clip_frames / 2);

        let any_requested_present = active_stems
            .iter()
            .any(|st| src.stems[st.index()].is_some());
        let stems_to_render: Vec<StemType> =
            if !any_requested_present && src.is_single_file_fallback {
                // Single-file fallback (unseparated track or standalone audio): render the single
                // available audio buffer once rather than outputting complete silence.
                StemType::ALL
                    .into_iter()
                    .find(|st| src.stems[st.index()].is_some())
                    .into_iter()
                    .collect()
            } else {
                active_stems
            };

        for st in stems_to_render {
            let Some(buf) = src.stems[st.index()].as_deref() else {
                continue;
            };

            let raw_slice = extract_resampled_slice(buf, src_t0, src_t1, DAW_SAMPLE_RATE);
            let mut processed = offline_stretch_and_pitch_stereo(
                &raw_slice,
                DAW_SAMPLE_RATE,
                target_clip_frames,
                clip.pitch_semitones,
                st,
            );

            if clip.reverse {
                let n = processed.len() / 2;
                for i in 0..(n / 2) {
                    let j = n - 1 - i;
                    processed.swap(i * 2, j * 2);
                    processed.swap(i * 2 + 1, j * 2 + 1);
                }
            }

            let dst_buf = &mut out_stems[st.index()];
            let proc_frames = processed.len() / 2;
            for i in 0..proc_frames {
                let dst_f = dst_start_frame + i as isize;
                if dst_f < 0 || dst_f >= total_frames as isize {
                    continue;
                }
                let mut env = clip_gain;
                if fade_in_frames > 0 && i < fade_in_frames {
                    let t = (i as f32 + 0.5) / fade_in_frames as f32;
                    env *= (t * FRAC_PI_2).sin();
                }
                if fade_out_frames > 0 && i >= proc_frames - fade_out_frames {
                    let rem = proc_frames - i;
                    let t = (rem as f32 - 0.5).max(0.0) / fade_out_frames as f32;
                    env *= (t * FRAC_PI_2).sin();
                }
                let df = dst_f as usize;
                dst_buf[df * 2] += processed[i * 2] * env;
                dst_buf[df * 2 + 1] += processed[i * 2 + 1] * env;
            }
        }
    }

    // Gentle transparent soft-limit only on peaks above 0.94
    for stem_buf in &mut out_stems {
        for s in stem_buf.iter_mut() {
            *s = soft_limit(*s);
        }
    }

    Ok((out_stems, total_frames, arr_bpm, length_beats))
}

fn stem_has_signal(samples: &[f32]) -> bool {
    samples.iter().any(|&s| s.abs() > 1e-5)
}

/// Render an in-memory combined stereo mix buffer for immediate looped DAW timeline previewing.
pub fn preview_arrangement(
    store: &LibraryStore,
    engine: &AudioEngine,
    sample_clips_dir: &Path,
    stems_cache_dir: &Path,
    target_loop_id: &str,
    arrangement: &SampleArrangement,
    start_beat: Option<f64>,
    autoplay: bool,
) -> Result<DawPreviewResult> {
    // Claim generation token BEFORE offline rendering so stopping preview, starting cue preview,
    // or triggering a newer preview cancels this stale render cleanly.
    let req_gen = engine.begin_track_preview_request();
    let cache = engine.buffer_cache();
    let (stems, total_frames, arr_bpm, _length_beats) = render_arrangement_stems(
        store,
        &cache,
        sample_clips_dir,
        stems_cache_dir,
        target_loop_id,
        arrangement,
    )?;

    let preview_id = format!("daw:{target_loop_id}");
    let duration_sec = total_frames as f64 / DAW_SAMPLE_RATE as f64;
    if !engine.is_track_preview_request_current(req_gen) {
        return Ok(DawPreviewResult {
            preview_id,
            duration_sec,
            peaks: Vec::new(),
        });
    }

    let mut mix = vec![0.0_f32; total_frames * 2];
    for i in 0..(total_frames * 2) {
        mix[i] = soft_limit(stems[0][i] + stems[1][i] + stems[2][i]);
    }

    let buf = Arc::new(StereoBuffer {
        samples: mix,
        sample_rate: DAW_SAMPLE_RATE,
        start_frame_offset: 0,
    });
    let peaks_f32 = buf.waveform_peaks(512);
    let peaks: Vec<u8> = peaks_f32
        .into_iter()
        .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
        .collect();

    let start_sec = start_beat.map(|b| (b.max(0.0) * (60.0 / arr_bpm)).clamp(0.0, duration_sec));
    let _ = engine.load_track_preview_looping_if_current(
        req_gen,
        preview_id.clone(),
        buf,
        start_sec,
        autoplay,
        true,
    );

    Ok(DawPreviewResult {
        preview_id,
        duration_sec,
        peaks,
    })
}

/// Build a wrapped `[1.0s tail | main | 1.0s head]` stereo buffer for seamless `LoopWarper` playback.
fn wrap_with_loop_padding(main: &[f32], total_frames: usize, sample_rate: u32) -> Vec<f32> {
    let pad_frames = (CLIP_PADDING_SEC * sample_rate as f64).round() as usize;
    let out_frames = pad_frames + total_frames + pad_frames;
    let mut out = vec![0.0_f32; out_frames * 2];
    if total_frames == 0 {
        return out;
    }

    // Pre-roll: wrapped tail of the loop
    for i in 0..pad_frames {
        let src_f = (total_frames + i - (pad_frames % total_frames)) % total_frames;
        out[i * 2] = main[src_f * 2];
        out[i * 2 + 1] = main[src_f * 2 + 1];
    }
    // Main loop body
    out[pad_frames * 2..(pad_frames + total_frames) * 2].copy_from_slice(&main[..total_frames * 2]);
    // Post-roll: wrapped head of the loop
    for i in 0..pad_frames {
        let src_f = i % total_frames;
        let dst_f = pad_frames + total_frames + i;
        out[dst_f * 2] = main[src_f * 2];
        out[dst_f * 2 + 1] = main[src_f * 2 + 1];
    }
    out
}

/// Bake the 4-lane Mini DAW arrangement to lossless 16-bit FLAC stems in `data/sample_clips/`,
/// persist `arrangement_json` in SQLite, and refresh any loaded live Sample Bank slots!
#[allow(clippy::too_many_arguments)]
pub fn bake_arrangement(
    store: &LibraryStore,
    engine: &AudioEngine,
    sample_clips_dir: &Path,
    stems_cache_dir: &Path,
    target_loop_id: &str,
    arrangement: &SampleArrangement,
    save_as_new: bool,
    new_label: Option<&str>,
) -> Result<DawBakeResult> {
    let cache = engine.buffer_cache();

    // Always snapshot the source sample's unedited origin before the first DAW bake!
    let (_origin_dir, origin_snap) = ensure_origin_snapshot(
        store,
        &cache,
        sample_clips_dir,
        stems_cache_dir,
        target_loop_id,
    )?;

    // NEVER let client-supplied `arrangement.origin` override authoritative `origin_snap`
    // (e.g. client initializes `clip_offset_sec: 0.0` before the first bake).
    let mut arr_to_save = arrangement.clone();
    arr_to_save.origin = Some(origin_snap.clone());

    // Render and encode FLAC stems into a temporary directory BEFORE creating any new DB loop
    // or mutating destination directories so failed renders/encodes leave zero orphans!
    let (stems, total_frames, arr_bpm, length_beats) = render_arrangement_stems(
        store,
        &cache,
        sample_clips_dir,
        stems_cache_dir,
        target_loop_id,
        &arr_to_save,
    )?;

    arr_to_save.bpm = arr_bpm;
    arr_to_save.length_beats = length_beats;

    // Identify which stems contain audio (always keep at least one stem so playback never fails)
    let mut active_stems: Vec<StemType> = StemType::ALL
        .into_iter()
        .filter(|st| stem_has_signal(&stems[st.index()]))
        .collect();
    if active_stems.is_empty() {
        active_stems.push(StemType::Instrumental);
    }

    std::fs::create_dir_all(sample_clips_dir)?;
    let tmp_dir = sample_clips_dir.join(format!(
        ".daw_bake_{}_{}",
        target_loop_id,
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    ));
    std::fs::create_dir_all(&tmp_dir)?;

    // Encode all 3 stems (silent stems compress to ~2 KB in FLAC and keep multi-stem availability consistent!)
    let encode_res: Result<Vec<(StemType, PathBuf)>> = std::thread::scope(|s| {
        let mut handles = Vec::new();
        for st in StemType::ALL {
            let main_buf = &stems[st.index()];
            let out_file = tmp_dir.join(format!("{}.flac", st.as_str()));
            handles.push(s.spawn(move || -> Result<(StemType, PathBuf)> {
                let padded = wrap_with_loop_padding(main_buf, total_frames, DAW_SAMPLE_RATE);
                encode_stereo_flac(&out_file, &padded, DAW_SAMPLE_RATE)?;
                Ok((st, out_file))
            }));
        }
        let mut written = Vec::with_capacity(handles.len());
        for h in handles {
            match h.join() {
                Ok(Ok(pair)) => written.push(pair),
                Ok(Err(e)) => return Err(e),
                Err(_) => return Err(anyhow!("DAW FLAC encoder thread panicked")),
            }
        }
        Ok(written)
    });

    let written = match encode_res {
        Ok(w) => w,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(err);
        }
    };

    let bar_count = ((length_beats / 4.0).ceil() as usize).max(1);
    let active_strings: Vec<String> = active_stems
        .iter()
        .map(|s| s.as_str().to_string())
        .collect();

    let dest_loop_id = if save_as_new {
        let track_id = match store.get_track_id_for_loop(target_loop_id) {
            Ok(Some(tid)) => tid,
            Ok(None) => {
                let _ = std::fs::remove_dir_all(&tmp_dir);
                return Err(anyhow!("Source sample {target_loop_id} not found"));
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&tmp_dir);
                return Err(e);
            }
        };
        let detail = match store.get_track_detail(&track_id) {
            Ok(d) => d,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&tmp_dir);
                return Err(e);
            }
        };
        let Some(src_lp) = detail.loops.iter().find(|l| l.id == target_loop_id) else {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(anyhow!("Source sample {target_loop_id} not found"));
        };

        let label = new_label
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("{} (Edit)", src_lp.label));
        let new_id = match store.create_custom_loop(&NewLoopInput {
            track_id: src_lp.track_id.clone(),
            stem_type: src_lp.stem_type.clone(),
            label,
            start_beat: origin_snap.start_beat,
            end_beat: origin_snap.end_beat,
            bar_count,
            pickup_ms: 0.0,
            intro_beats: Some(0.0),
            outro_beats: Some(0.0),
            lyrics_text: src_lp.lyrics_text.clone(),
            active_stems: Some(active_strings.clone()),
            available_stems: None,
            bpm_override: Some(arr_bpm),
            camelot_override: src_lp.camelot_override.clone(),
            key_sync: Some(src_lp.key_sync),
            play_mode: Some(src_lp.play_mode.clone()),
            quantize_oneshot: Some(src_lp.quantize_oneshot),
            warp_enabled: Some(src_lp.warp_enabled),
            start_sec: origin_snap.start_sec,
            end_sec: origin_snap.end_sec,
            color: src_lp.color.clone(),
            prep_slot: None,
            stop_fx: Some(src_lp.stop_fx.clone()),
            stop_fx_beats: Some(src_lp.stop_fx_beats),
            stop_fx_decay: Some(src_lp.stop_fx_decay),
        }) {
            Ok(id) => id,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&tmp_dir);
                return Err(e);
            }
        };

        // Rewrite `SelfClip` and self-referencing `Loop` clips to point to the new loop's own
        // copied `origin/` so reopening the saved-as-new sample is 100% self-contained!
        for clip in &mut arr_to_save.clips {
            match clip.source_kind {
                DawClipSourceKind::SelfClip => {
                    clip.source_loop_id = Some(new_id.clone());
                }
                DawClipSourceKind::Loop
                    if clip.source_loop_id.as_deref() == Some(target_loop_id) =>
                {
                    clip.source_kind = DawClipSourceKind::SelfClip;
                    clip.source_loop_id = Some(new_id.clone());
                }
                _ => {}
            }
        }

        // Commit files + origin/ + DB row atomically; roll back `new_id` & dirs on any failure!
        let clip_dir_res = sample_clips::clip_dir_for_loop(sample_clips_dir, &new_id);
        let commit_res: Result<()> = (|| {
            let clip_dir = clip_dir_res?;
            std::fs::create_dir_all(&clip_dir)?;

            // Copy `origin/` from source loop to new loop
            let src_origin = origin_dir_for_loop(sample_clips_dir, target_loop_id)?;
            let dst_origin = origin_dir_for_loop(sample_clips_dir, &new_id)?;
            if src_origin.is_dir() {
                std::fs::create_dir_all(&dst_origin)?;
                for entry in std::fs::read_dir(&src_origin)? {
                    let p = entry?.path();
                    if p.is_file() {
                        if let Some(name) = p.file_name() {
                            std::fs::copy(&p, dst_origin.join(name))?;
                        }
                    }
                }
            }

            for (st, tmp_file) in &written {
                let dst = clip_dir.join(format!("{}.flac", st.as_str()));
                std::fs::rename(tmp_file, &dst)?;
            }

            let arr_json = serde_json::to_string(&arr_to_save)?;
            let clip_dir_str = clip_dir.to_string_lossy().to_string();
            store.set_loop_arrangement(
                &new_id,
                Some(&arr_json),
                Some(&clip_dir_str),
                0.0,
                bar_count,
                Some(arr_bpm),
                &active_strings,
                None,
                None,
            )?;
            Ok(())
        })();

        let _ = std::fs::remove_dir_all(&tmp_dir);
        if let Err(err) = commit_res {
            let _ = store.delete_loop(&new_id);
            if let Ok(cd) = sample_clips::clip_dir_for_loop(sample_clips_dir, &new_id) {
                let _ = std::fs::remove_dir_all(&cd);
            }
            return Err(err);
        }

        new_id
    } else {
        let clip_dir = match sample_clips::clip_dir_for_loop(sample_clips_dir, target_loop_id) {
            Ok(d) => d,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&tmp_dir);
                return Err(e);
            }
        };
        let commit_res: Result<()> = (|| {
            std::fs::create_dir_all(&clip_dir)?;
            remove_dir_stem_files(&clip_dir);
            for (st, tmp_file) in &written {
                let dst = clip_dir.join(format!("{}.flac", st.as_str()));
                std::fs::rename(tmp_file, &dst)?;
            }
            let arr_json = serde_json::to_string(&arr_to_save)?;
            let clip_dir_str = clip_dir.to_string_lossy().to_string();
            store.set_loop_arrangement(
                target_loop_id,
                Some(&arr_json),
                Some(&clip_dir_str),
                0.0,
                bar_count,
                Some(arr_bpm),
                &active_strings,
                None,
                None,
            )?;
            Ok(())
        })();
        let _ = std::fs::remove_dir_all(&tmp_dir);
        commit_res?;
        target_loop_id.to_string()
    };

    if let Ok(meta) = store.get_loop_slot_meta(&dest_loop_id) {
        let _ = engine.refresh_loop_if_loaded(meta);
    }

    Ok(DawBakeResult {
        loop_id: dest_loop_id,
        is_new: save_as_new,
        bar_count,
        length_beats,
        bpm: arr_bpm,
        active_stems: active_strings,
    })
}

/// Reset a Mini DAW arranged sample back to its original unedited source clip from `origin/`.
pub fn reset_arrangement(
    store: &LibraryStore,
    engine: &AudioEngine,
    sample_clips_dir: &Path,
    loop_id: &str,
) -> Result<()> {
    let origin_dir = origin_dir_for_loop(sample_clips_dir, loop_id)?;
    let clip_dir = sample_clips::clip_dir_for_loop(sample_clips_dir, loop_id)?;

    let existing_arr_json = store.get_loop_arrangement_json(loop_id)?;
    let had_arrangement = existing_arr_json.is_some();
    let existing_arr_origin: Option<DawOriginSnapshot> = existing_arr_json
        .and_then(|s| serde_json::from_str::<SampleArrangement>(&s).ok())
        .and_then(|a| a.origin);
    // Prefer authoritative on-disk `origin_meta.json` over arrangement JSON origin!
    let disk_origin = load_origin_meta(&origin_dir);
    let snap = disk_origin.clone().or(existing_arr_origin);

    let origin_has_stems = has_valid_dir_stems(&origin_dir);
    if origin_has_stems {
        std::fs::create_dir_all(&clip_dir)?;
        // Remove stale DAW-baked stem files directly inside `clip_dir` (never `origin/`)
        // so `.flac` files cannot shadow restored `.wav` stems or deleted stems.
        remove_dir_stem_files(&clip_dir);
        for st in StemType::ALL {
            if let Ok(src) = resolve_stem_file(&origin_dir, st) {
                let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("flac");
                let dst = clip_dir.join(format!("{}.{ext}", st.as_str()));
                std::fs::copy(&src, &dst)?;
            }
        }
    } else if had_arrangement || disk_origin.is_some() {
        // Standalone / unseparated track that had no pre-DAW 3-stem `clip_dir`:
        // clean up DAW-baked stem files (keeping `origin/`) so playback reverts to original audio.
        remove_dir_stem_files(&clip_dir);
    }

    let track_id = store
        .get_track_id_for_loop(loop_id)?
        .ok_or_else(|| anyhow!("Sample {loop_id} not found"))?;
    let detail = store.get_track_detail(&track_id)?;
    let lp = detail
        .loops
        .iter()
        .find(|l| l.id == loop_id)
        .ok_or_else(|| anyhow!("Sample {loop_id} not found"))?;

    let clip_dir_str = if has_valid_dir_stems(&clip_dir) {
        Some(clip_dir.to_string_lossy().to_string())
    } else if had_arrangement || disk_origin.is_some() {
        None
    } else {
        lp.clip_dir.clone()
    };

    if let Some(s) = snap {
        let restored_active = s
            .active_stems
            .as_deref()
            .filter(|v| !v.is_empty())
            .unwrap_or(&lp.active_stems);
        store.set_loop_arrangement(
            loop_id,
            None,
            clip_dir_str.as_deref(),
            s.clip_offset_sec,
            s.bar_count.max(1),
            s.bpm_override,
            restored_active,
            s.available_stems.as_deref(),
            Some((
                s.start_beat,
                s.end_beat,
                s.start_sec,
                s.end_sec,
                s.intro_beats,
                s.outro_beats,
                s.pickup_ms,
            )),
        )?;
    } else {
        store.set_loop_arrangement(
            loop_id,
            None,
            clip_dir_str.as_deref(),
            lp.clip_offset_sec,
            lp.bar_count.max(1),
            lp.bpm_override,
            &lp.active_stems,
            lp.available_stems.as_deref(),
            None,
        )?;
    }

    if let Ok(meta) = store.get_loop_slot_meta(loop_id) {
        let _ = engine.refresh_loop_if_loaded(meta);
    }

    Ok(())
}

/// Compute HD per-stem waveforms for any DAW clip source (`self` origin, another library `loop`,
/// or a full `track`) so every clip placed on the 4 lanes renders its true stem-colored waveform.
pub fn get_source_waveform(
    store: &LibraryStore,
    cache: &AudioBufferCache,
    sample_clips_dir: &Path,
    stems_cache_dir: &Path,
    source_kind: DawClipSourceKind,
    target_loop_id: Option<&str>,
    source_loop_id: Option<&str>,
    source_track_id: Option<&str>,
    bins: usize,
) -> Result<DawSourceWaveformResult> {
    let n_bins = bins.clamp(64, 2048);
    let src = match source_kind {
        DawClipSourceKind::SelfClip => {
            let lid = target_loop_id
                .or(source_loop_id)
                .ok_or_else(|| anyhow!("Missing loop_id for self source"))?;
            let existing_origin = store
                .get_loop_arrangement_json(lid)
                .ok()
                .flatten()
                .and_then(|s| serde_json::from_str::<SampleArrangement>(&s).ok())
                .and_then(|a| a.origin);
            resolve_self_source(
                store,
                cache,
                sample_clips_dir,
                stems_cache_dir,
                lid,
                existing_origin.as_ref(),
            )?
        }
        DawClipSourceKind::Loop => {
            let lid = source_loop_id
                .or(target_loop_id)
                .ok_or_else(|| anyhow!("Missing source_loop_id"))?;
            resolve_loop_source(store, cache, lid)?
        }
        DawClipSourceKind::TrackRegion => {
            let tid = source_track_id.ok_or_else(|| anyhow!("Missing source_track_id"))?;
            resolve_track_source(store, cache, stems_cache_dir, tid)?
        }
    };

    let t0 = src.grid.time_at_beat(src.anchor_beat);
    let t1 = src
        .grid
        .time_at_beat(src.anchor_beat + src.total_beats)
        .max(t0 + 0.05);

    let wf: SlotWaveformData = compute_slot_waveform_peaks_with_wings(
        &src.stems,
        stems_to_mask(&StemType::ALL),
        &src.grid,
        0,
        1,
        Some(t0),
        Some(t1),
        0.0,
        0.0,
        n_bins,
    );

    Ok(DawSourceWaveformResult {
        peaks: wf.peaks,
        stems: wf.stems,
        total_beats: src.total_beats,
        bpm: src.bpm,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mashedup_audio_engine::types::AudioRoutingConfig;
    use rusqlite::Connection;

    fn write_sine_flac(path: &Path, sr: u32, duration_sec: f64, freq_hz: f32, amp: f32) {
        let frames = (sr as f64 * duration_sec).round() as usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let s = (2.0 * std::f32::consts::PI * freq_hz * i as f32 / sr as f32).sin() * amp;
            samples.push(s);
            samples.push(s);
        }
        encode_stereo_flac(path, &samples, sr).unwrap();
    }

    #[test]
    fn daw_render_bake_save_new_and_reset_roundtrip() {
        let tmp = std::env::temp_dir().join(format!(
            "mashedup_daw_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let stems_cache = tmp.join("stems_cache");
        let sample_clips = tmp.join("sample_clips");
        std::fs::create_dir_all(&stems_cache).unwrap();
        std::fs::create_dir_all(&sample_clips).unwrap();

        let store = LibraryStore::open(tmp.join("library.db")).unwrap();
        let engine = AudioEngine::new(AudioRoutingConfig::default());

        // Seed a 120 BPM track (0.5s/beat, 16 beats = 8.0s) with 3 distinct stems
        let tdir = stems_cache.join("t1");
        std::fs::create_dir_all(&tdir).unwrap();
        write_sine_flac(&tdir.join("drums.flac"), 44100, 8.0, 110.0, 0.4);
        write_sine_flac(&tdir.join("instrumental.flac"), 44100, 8.0, 440.0, 0.3);
        write_sine_flac(&tdir.join("vocals.flac"), 44100, 8.0, 880.0, 0.25);

        let conn = Connection::open(&store.db_path).unwrap();
        conn.execute(
            "INSERT INTO tracks (id, file_path, title, duration_sec, avg_bpm, stems_dir, analysis_status)
             VALUES ('t1', ?1, 'Test Song', 8.0, 120.0, ?2, 'ready')",
            rusqlite::params![
                tdir.join("drums.flac").to_string_lossy().to_string(),
                tdir.to_string_lossy().to_string(),
            ],
        )
        .unwrap();
        let beats: Vec<f64> = (0..=16).map(|b| b as f64 * 0.5).collect();
        let downbeats: Vec<usize> = (0..=16).step_by(4).collect();
        conn.execute(
            "INSERT INTO beatgrids (track_id, beat_times_json, downbeat_indices_json, sections_json)
             VALUES ('t1', ?1, ?2, '[]')",
            rusqlite::params![
                serde_json::to_string(&beats).unwrap(),
                serde_json::to_string(&downbeats).unwrap(),
            ],
        )
        .unwrap();
        drop(conn);

        let loop_id = store
            .create_custom_loop(&NewLoopInput {
                track_id: "t1".into(),
                stem_type: "drums".into(),
                active_stems: Some(vec!["drums".into(), "instrumental".into(), "vocals".into()]),
                label: "Main Hook".into(),
                start_beat: 0,
                end_beat: 8,
                bar_count: 2,
                pickup_ms: 0.0,
                ..Default::default()
            })
            .unwrap();

        // Build a 4-lane Mini DAW arrangement with pitched + reversed chops across lanes
        let arr = SampleArrangement {
            version: 1,
            bpm: 120.0,
            length_beats: 8.0,
            snap_beats: 0.25,
            lanes: (0..4)
                .map(|i| DawLane {
                    index: i,
                    name: format!("Lane {}", i + 1),
                    volume: 1.0,
                    muted: i == 3, // Lane 4 muted
                    solo: false,
                    color: None,
                })
                .collect(),
            clips: vec![
                DawClip {
                    id: "c1".into(),
                    lane: 0,
                    label: "Drums".into(),
                    source_kind: DawClipSourceKind::SelfClip,
                    source_loop_id: Some(loop_id.clone()),
                    source_track_id: Some("t1".into()),
                    source_start_beat: 0.0,
                    source_total_beats: 8.0,
                    source_bpm: 120.0,
                    timeline_start_beat: 0.0,
                    duration_beats: 4.0,
                    active_stems: vec!["drums".into()],
                    gain: 1.0,
                    fade_in_beats: 0.125,
                    fade_out_beats: 0.125,
                    pitch_semitones: 0,
                    reverse: false,
                    muted: false,
                    color: None,
                },
                DawClip {
                    id: "c2".into(),
                    lane: 1,
                    label: "Vox Chop Rev".into(),
                    source_kind: DawClipSourceKind::SelfClip,
                    source_loop_id: Some(loop_id.clone()),
                    source_track_id: Some("t1".into()),
                    source_start_beat: 2.0,
                    source_total_beats: 8.0,
                    source_bpm: 120.0,
                    timeline_start_beat: 4.0,
                    duration_beats: 4.0,
                    active_stems: vec!["vocals".into()],
                    gain: 0.9,
                    fade_in_beats: 0.25,
                    fade_out_beats: 0.25,
                    pitch_semitones: 3,
                    reverse: true,
                    muted: false,
                    color: None,
                },
                // Muted lane clip should not render instrumental audio
                DawClip {
                    id: "c3".into(),
                    lane: 3,
                    label: "Muted Inst".into(),
                    source_kind: DawClipSourceKind::SelfClip,
                    source_loop_id: Some(loop_id.clone()),
                    source_track_id: Some("t1".into()),
                    source_start_beat: 0.0,
                    source_total_beats: 8.0,
                    source_bpm: 120.0,
                    timeline_start_beat: 0.0,
                    duration_beats: 8.0,
                    active_stems: vec!["instrumental".into()],
                    gain: 1.0,
                    fade_in_beats: 0.0,
                    fade_out_beats: 0.0,
                    pitch_semitones: 0,
                    reverse: false,
                    muted: false,
                    color: None,
                },
            ],
            origin: None,
        };

        // 1. Bake into the sample
        let bake_res = bake_arrangement(
            &store,
            &engine,
            &sample_clips,
            &stems_cache,
            &loop_id,
            &arr,
            false,
            None,
        )
        .unwrap();
        assert_eq!(bake_res.loop_id, loop_id);
        assert!(!bake_res.is_new);
        assert_eq!(bake_res.bar_count, 2);
        assert!(bake_res.active_stems.contains(&"drums".to_string()));
        assert!(bake_res.active_stems.contains(&"vocals".to_string()));
        assert!(!bake_res.active_stems.contains(&"instrumental".to_string()));

        // Origin snapshot must exist on disk so future re-edits are 100% non-destructive
        let origin_dir = origin_dir_for_loop(&sample_clips, &loop_id).unwrap();
        assert!(has_valid_dir_stems(&origin_dir));

        // LoopSlotMeta must now synthesize the exact uniform 120 BPM grid with 1.0s pre-roll
        let meta = store.get_loop_slot_meta(&loop_id).unwrap();
        assert_eq!(meta.start_beat, 0);
        assert_eq!(meta.end_beat, 8);
        assert!((meta.beatgrid.beat_time(0) - 1.0).abs() < 1e-6);
        assert!((meta.beatgrid.beat_time(8) - 5.0).abs() < 1e-6);

        // 2. Save as New Sample
        let new_res = bake_arrangement(
            &store,
            &engine,
            &sample_clips,
            &stems_cache,
            &loop_id,
            &arr,
            true,
            Some("Chopped Remix"),
        )
        .unwrap();
        assert!(new_res.is_new);
        assert_ne!(new_res.loop_id, loop_id);

        // 3. Reset original sample back to pre-DAW unedited state
        reset_arrangement(&store, &engine, &sample_clips, &loop_id).unwrap();
        assert!(store.get_loop_arrangement_json(&loop_id).unwrap().is_none());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn mid_song_sample_ignores_client_zero_clip_offset_preserves_origin_rewrites_save_as_new_and_resets_cleanly()
    {
        let tmp = std::env::temp_dir().join(format!(
            "mashedup_daw_midsong_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let stems_cache = tmp.join("stems_cache");
        let sample_clips = tmp.join("sample_clips");
        std::fs::create_dir_all(&stems_cache).unwrap();
        std::fs::create_dir_all(&sample_clips).unwrap();

        let store = LibraryStore::open(tmp.join("library.db")).unwrap();
        let engine = AudioEngine::new(AudioRoutingConfig::default());

        // Seed a 120 BPM 32-beat (16.0s) track with 3 stems
        let tdir = stems_cache.join("t_mid");
        std::fs::create_dir_all(&tdir).unwrap();
        write_sine_flac(&tdir.join("drums.flac"), 44100, 16.0, 110.0, 0.45);
        write_sine_flac(&tdir.join("instrumental.flac"), 44100, 16.0, 440.0, 0.35);
        write_sine_flac(&tdir.join("vocals.flac"), 44100, 16.0, 880.0, 0.30);

        let conn = Connection::open(&store.db_path).unwrap();
        conn.execute(
            "INSERT INTO tracks (id, file_path, title, duration_sec, avg_bpm, stems_dir, analysis_status)
             VALUES ('t_mid', ?1, 'Mid Song', 16.0, 120.0, ?2, 'ready')",
            rusqlite::params![
                tdir.join("drums.flac").to_string_lossy().to_string(),
                tdir.to_string_lossy().to_string(),
            ],
        )
        .unwrap();
        let beats: Vec<f64> = (0..=32).map(|b| b as f64 * 0.5).collect();
        let downbeats: Vec<usize> = (0..=32).step_by(4).collect();
        conn.execute(
            "INSERT INTO beatgrids (track_id, beat_times_json, downbeat_indices_json, sections_json)
             VALUES ('t_mid', ?1, ?2, '[]')",
            rusqlite::params![
                serde_json::to_string(&beats).unwrap(),
                serde_json::to_string(&downbeats).unwrap(),
            ],
        )
        .unwrap();
        drop(conn);

        // Mid-song loop: beats 16..24 (8.0s..12.0s) with explicit active_stems, available_stems, and bpm_override!
        let loop_id = store
            .create_custom_loop(&NewLoopInput {
                track_id: "t_mid".into(),
                stem_type: "drums".into(),
                active_stems: Some(vec!["drums".into(), "vocals".into()]),
                available_stems: Some(vec!["drums".into(), "vocals".into()]),
                bpm_override: Some(122.5),
                label: "Mid Hook".into(),
                start_beat: 16,
                end_beat: 24,
                bar_count: 2,
                pickup_ms: 0.0,
                ..Default::default()
            })
            .unwrap();

        // Bake clip first so `lp.clip_offset_sec` is ~7.0s (8.0s - 1.0s padding), then delete full track stems
        // so ONLY the baked clip exists (just like after ephemeral cache pruning!).
        let cache = engine.buffer_cache();
        assert!(sample_clips::bake_sample_clip(
            &store,
            &cache,
            &sample_clips,
            &stems_cache,
            &loop_id,
        )
        .unwrap());
        std::fs::remove_dir_all(&tdir).unwrap();

        let pre_detail = store.get_track_detail("t_mid").unwrap();
        let pre_lp = pre_detail.loops.iter().find(|l| l.id == loop_id).unwrap();
        let orig_offset = pre_lp.clip_offset_sec;
        assert!(
            orig_offset > 6.5 && orig_offset < 7.5,
            "Expected mid-song clip_offset_sec ~7.0s, got {orig_offset}"
        );

        // Client sends bogus `origin: Some(clip_offset_sec: 0.0)` just like frontend `createInitialArrangement`!
        let bogus_client_origin = DawOriginSnapshot {
            start_beat: 16,
            end_beat: 24,
            bar_count: 2,
            start_sec: None,
            end_sec: None,
            intro_beats: 0.0,
            outro_beats: 0.0,
            pickup_ms: 0.0,
            clip_offset_sec: 0.0,
            bpm: 122.5,
            active_stems: None,
            bpm_override: None,
            available_stems: None,
        };
        let arr = SampleArrangement {
            version: 1,
            bpm: 128.0,
            length_beats: 8.0,
            snap_beats: 0.25,
            lanes: (0..4)
                .map(|i| DawLane {
                    index: i,
                    name: format!("Lane {}", i + 1),
                    volume: 1.0,
                    muted: false,
                    solo: false,
                    color: None,
                })
                .collect(),
            clips: vec![
                DawClip {
                    id: "c1".into(),
                    lane: 0,
                    label: "Self Mid".into(),
                    source_kind: DawClipSourceKind::SelfClip,
                    source_loop_id: Some(loop_id.clone()),
                    source_track_id: Some("t_mid".into()),
                    source_start_beat: 0.0,
                    source_total_beats: 8.0,
                    source_bpm: 122.5,
                    timeline_start_beat: 0.0,
                    duration_beats: 4.0,
                    active_stems: vec!["drums".into()],
                    gain: 1.0,
                    fade_in_beats: 0.0,
                    fade_out_beats: 0.0,
                    pitch_semitones: 0,
                    reverse: false,
                    muted: false,
                    color: None,
                },
                // Also include a `Loop` clip referencing `target_loop_id` to verify `save_as_new` rewrite!
                DawClip {
                    id: "c2".into(),
                    lane: 1,
                    label: "Self Loop Ref".into(),
                    source_kind: DawClipSourceKind::Loop,
                    source_loop_id: Some(loop_id.clone()),
                    source_track_id: Some("t_mid".into()),
                    source_start_beat: 4.0,
                    source_total_beats: 8.0,
                    source_bpm: 122.5,
                    timeline_start_beat: 4.0,
                    duration_beats: 4.0,
                    active_stems: vec!["vocals".into()],
                    gain: 1.0,
                    fade_in_beats: 0.0,
                    fade_out_beats: 0.0,
                    pitch_semitones: 0,
                    reverse: false,
                    muted: false,
                    color: None,
                },
            ],
            origin: Some(bogus_client_origin),
        };

        // 1. Initial preview BEFORE first bake must render NON-SILENT peaks despite client `clip_offset_sec: 0.0`!
        let prev = preview_arrangement(
            &store,
            &engine,
            &sample_clips,
            &stems_cache,
            &loop_id,
            &arr,
            Some(0.0),
            false,
        )
        .unwrap();
        assert!(
            prev.peaks.iter().any(|&p| p > 20),
            "Initial DAW preview of mid-song sample must NOT be silent!"
        );

        // 2. Bake arrangement -> must preserve authoritative `clip_offset_sec`, NOT client 0.0, and produce non-silent audio!
        let bake1 = bake_arrangement(
            &store,
            &engine,
            &sample_clips,
            &stems_cache,
            &loop_id,
            &arr,
            false,
            None,
        )
        .unwrap();
        assert!(bake1.active_stems.contains(&"drums".to_string()));
        assert!(bake1.active_stems.contains(&"vocals".to_string()));
        let saved_arr: SampleArrangement = serde_json::from_str(
            &store
                .get_loop_arrangement_json(&loop_id)
                .unwrap()
                .expect("arrangement_json saved"),
        )
        .unwrap();
        let saved_origin = saved_arr.origin.expect("origin preserved");
        assert!(
            (saved_origin.clip_offset_sec - orig_offset).abs() < 1e-6,
            "Saved origin must preserve authoritative clip_offset_sec ({orig_offset}), got {}",
            saved_origin.clip_offset_sec
        );
        assert_eq!(
            saved_origin.active_stems,
            Some(vec!["drums".to_string(), "vocals".to_string()])
        );
        assert_eq!(saved_origin.bpm_override, Some(122.5));
        assert_eq!(
            saved_origin.available_stems,
            Some(vec!["drums".to_string(), "vocals".to_string()])
        );

        // 3. Second bake with bogus client origin STILL resolves non-silent audio from `origin_meta.json`
        let bake2 = bake_arrangement(
            &store,
            &engine,
            &sample_clips,
            &stems_cache,
            &loop_id,
            &arr,
            false,
            None,
        )
        .unwrap();
        assert!(bake2.active_stems.contains(&"drums".to_string()));
        assert!(bake2.active_stems.contains(&"vocals".to_string()));

        // 4. `save_as_new = true` rewrites `Loop(target_loop_id)` -> `SelfClip(new_id)` and copies `origin/`
        let new_res = bake_arrangement(
            &store,
            &engine,
            &sample_clips,
            &stems_cache,
            &loop_id,
            &arr,
            true,
            Some("Mid Remix"),
        )
        .unwrap();
        let new_arr: SampleArrangement = serde_json::from_str(
            &store
                .get_loop_arrangement_json(&new_res.loop_id)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert!(new_arr.clips.iter().all(|c| {
            c.source_kind == DawClipSourceKind::SelfClip
                && c.source_loop_id.as_deref() == Some(new_res.loop_id.as_str())
        }));
        let (new_stems, _, _, _) = render_arrangement_stems(
            &store,
            &cache,
            &sample_clips,
            &stems_cache,
            &new_res.loop_id,
            &new_arr,
        )
        .unwrap();
        assert!(stem_has_signal(&new_stems[StemType::Drums.index()]));
        assert!(stem_has_signal(&new_stems[StemType::Vocals.index()]));

        // 5. Simulate `.wav` stem in `origin/` to verify `reset_arrangement` deletes stale DAW `.flac`
        // so `.flac` cannot shadow restored `.wav`!
        let origin_dir = origin_dir_for_loop(&sample_clips, &loop_id).unwrap();
        let clip_dir = sample_clips::clip_dir_for_loop(&sample_clips, &loop_id).unwrap();
        std::fs::remove_file(origin_dir.join("instrumental.flac")).unwrap();
        std::fs::rename(
            origin_dir.join("drums.flac"),
            origin_dir.join("drums.wav"),
        )
        .unwrap();

        reset_arrangement(&store, &engine, &sample_clips, &loop_id).unwrap();
        assert!(store.get_loop_arrangement_json(&loop_id).unwrap().is_none());
        assert!(
            !clip_dir.join("drums.flac").exists(),
            "Stale DAW drums.flac must be removed so restored drums.wav is not shadowed"
        );
        assert!(clip_dir.join("drums.wav").is_file());
        assert!(
            !clip_dir.join("instrumental.flac").exists(),
            "Stale DAW instrumental.flac must be removed when absent from origin/"
        );

        let restored_detail = store.get_track_detail("t_mid").unwrap();
        let restored_lp = restored_detail
            .loops
            .iter()
            .find(|l| l.id == loop_id)
            .unwrap();
        assert!((restored_lp.clip_offset_sec - orig_offset).abs() < 1e-6);
        assert_eq!(restored_lp.start_beat, 16);
        assert_eq!(restored_lp.end_beat, 24);
        assert_eq!(restored_lp.bpm_override, Some(122.5));
        assert_eq!(
            restored_lp.active_stems,
            vec!["drums".to_string(), "vocals".to_string()]
        );
        assert_eq!(
            restored_lp.available_stems,
            Some(vec!["drums".to_string(), "vocals".to_string()])
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn standalone_and_unseparated_fallback_and_lane_solo_edge_cases() {
        let tmp = std::env::temp_dir().join(format!(
            "mashedup_daw_standalone_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let stems_cache = tmp.join("stems_cache");
        let sample_clips = tmp.join("sample_clips");
        std::fs::create_dir_all(&stems_cache).unwrap();
        std::fs::create_dir_all(&sample_clips).unwrap();

        let store = LibraryStore::open(tmp.join("library.db")).unwrap();
        let engine = AudioEngine::new(AudioRoutingConfig::default());
        let cache = engine.buffer_cache();

        // 1. Standalone / unseparated track (NO stems_dir, only standalone audio file)
        let standalone_wav = tmp.join("standalone_vox.flac");
        write_sine_flac(&standalone_wav, 44100, 4.0, 520.0, 0.4);

        let conn = Connection::open(&store.db_path).unwrap();
        conn.execute(
            "INSERT INTO tracks (id, file_path, title, duration_sec, avg_bpm, stems_dir, analysis_status)
             VALUES ('t_single', ?1, 'Single File', 4.0, 120.0, NULL, 'ready')",
            rusqlite::params![standalone_wav.to_string_lossy().to_string()],
        )
        .unwrap();
        let beats: Vec<f64> = (0..=8).map(|b| b as f64 * 0.5).collect();
        conn.execute(
            "INSERT INTO beatgrids (track_id, beat_times_json, downbeat_indices_json, sections_json)
             VALUES ('t_single', ?1, '[0,4,8]', '[]')",
            rusqlite::params![serde_json::to_string(&beats).unwrap()],
        )
        .unwrap();
        drop(conn);

        let single_loop_id = store
            .create_custom_loop(&NewLoopInput {
                track_id: "t_single".into(),
                stem_type: "vocals".into(),
                active_stems: Some(vec!["vocals".into()]),
                label: "Standalone Vox".into(),
                start_beat: 0,
                end_beat: 8,
                bar_count: 2,
                pickup_ms: 0.0,
                ..Default::default()
            })
            .unwrap();
        // Attach explicit standalone `audio_file_path`
        let conn = Connection::open(&store.db_path).unwrap();
        conn.execute(
            "UPDATE loops SET audio_file_path = ?1 WHERE id = ?2",
            rusqlite::params![
                standalone_wav.to_string_lossy().to_string(),
                &single_loop_id
            ],
        )
        .unwrap();
        drop(conn);

        let single_arr = SampleArrangement {
            version: 1,
            bpm: 120.0,
            length_beats: 4.0,
            snap_beats: 0.25,
            // Test lane solo edge cases too: out-of-range lane 99 solo=true must NOT silence lane 0!
            lanes: vec![
                DawLane {
                    index: 0,
                    name: "Lane 1".into(),
                    volume: 1.0,
                    muted: false,
                    solo: false,
                    color: None,
                },
                DawLane {
                    index: 99,
                    name: "Ghost Lane".into(),
                    volume: 1.0,
                    muted: false,
                    solo: true,
                    color: None,
                },
            ],
            clips: vec![DawClip {
                id: "s1".into(),
                lane: 0,
                label: "Standalone".into(),
                source_kind: DawClipSourceKind::SelfClip,
                source_loop_id: Some(single_loop_id.clone()),
                source_track_id: Some("t_single".into()),
                source_start_beat: 0.0,
                source_total_beats: 8.0,
                source_bpm: 120.0,
                timeline_start_beat: 0.0,
                duration_beats: 4.0,
                // Requesting "vocals" on a single-file fallback must NOT output silence!
                active_stems: vec!["vocals".into()],
                gain: 1.0,
                fade_in_beats: 0.0,
                fade_out_beats: 0.0,
                pitch_semitones: 0,
                reverse: false,
                muted: false,
                color: None,
            }],
            origin: None,
        };

        let (rendered, _, _, _) = render_arrangement_stems(
            &store,
            &cache,
            &sample_clips,
            &stems_cache,
            &single_loop_id,
            &single_arr,
        )
        .unwrap();
        assert!(
            rendered.iter().any(|s| stem_has_signal(s)),
            "Single-file fallback must render non-silent audio and ignore out-of-range solo lane"
        );

        // Verify soloing lane 1 with lane 0 omitted from `lanes` mutes omitted lane 0!
        let mut solo_omitted_arr = single_arr.clone();
        solo_omitted_arr.lanes = vec![DawLane {
            index: 1,
            name: "Lane 2".into(),
            volume: 1.0,
            muted: false,
            solo: true,
            color: None,
        }];
        let (muted_rendered, _, _, _) = render_arrangement_stems(
            &store,
            &cache,
            &sample_clips,
            &stems_cache,
            &single_loop_id,
            &solo_omitted_arr,
        )
        .unwrap();
        assert!(
            muted_rendered.iter().all(|s| !stem_has_signal(s)),
            "Omitted lane 0 must be muted when lane 1 is soloed"
        );

        // Bake standalone loop -> `ensure_origin_snapshot` must persist `origin_meta.json` + `source.*`
        let bake_single = bake_arrangement(
            &store,
            &engine,
            &sample_clips,
            &stems_cache,
            &single_loop_id,
            &single_arr,
            false,
            None,
        )
        .unwrap();
        assert!(!bake_single.active_stems.is_empty());
        let origin_dir = origin_dir_for_loop(&sample_clips, &single_loop_id).unwrap();
        assert!(load_origin_meta(&origin_dir).is_some());
        assert!(find_origin_standalone_audio(&origin_dir).is_some());

        // Reset standalone loop -> cleans DAW stems from clip_dir and restores original active_stems
        reset_arrangement(&store, &engine, &sample_clips, &single_loop_id).unwrap();
        let clip_dir = sample_clips::clip_dir_for_loop(&sample_clips, &single_loop_id).unwrap();
        assert!(!has_valid_dir_stems(&clip_dir));
        let detail_after = store.get_track_detail("t_single").unwrap();
        let lp_after = detail_after
            .loops
            .iter()
            .find(|l| l.id == single_loop_id)
            .unwrap();
        assert!(lp_after.arrangement_json.is_none());
        assert!(lp_after.clip_dir.is_none());
        assert_eq!(lp_after.active_stems, vec!["vocals".to_string()]);

        // 2. Normal separated track missing `vocals.flac` MUST still respect the missing stem (silence)
        let sep_dir = stems_cache.join("t_sep");
        std::fs::create_dir_all(&sep_dir).unwrap();
        write_sine_flac(&sep_dir.join("drums.flac"), 44100, 4.0, 110.0, 0.4);
        write_sine_flac(&sep_dir.join("instrumental.flac"), 44100, 4.0, 440.0, 0.4);
        let conn = Connection::open(&store.db_path).unwrap();
        conn.execute(
            "INSERT INTO tracks (id, file_path, title, duration_sec, avg_bpm, stems_dir, analysis_status)
             VALUES ('t_sep', ?1, 'Two Stems', 4.0, 120.0, ?2, 'ready')",
            rusqlite::params![
                sep_dir.join("drums.flac").to_string_lossy().to_string(),
                sep_dir.to_string_lossy().to_string(),
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO beatgrids (track_id, beat_times_json, downbeat_indices_json, sections_json)
             VALUES ('t_sep', ?1, '[0,4,8]', '[]')",
            rusqlite::params![serde_json::to_string(&beats).unwrap()],
        )
        .unwrap();
        drop(conn);
        let sep_loop_id = store
            .create_custom_loop(&NewLoopInput {
                track_id: "t_sep".into(),
                stem_type: "drums".into(),
                active_stems: Some(vec!["drums".into(), "instrumental".into()]),
                label: "No Vocals".into(),
                start_beat: 0,
                end_beat: 8,
                bar_count: 2,
                pickup_ms: 0.0,
                ..Default::default()
            })
            .unwrap();
        let mut missing_vox_arr = single_arr.clone();
        missing_vox_arr.clips[0].source_loop_id = Some(sep_loop_id.clone());
        missing_vox_arr.clips[0].source_track_id = Some("t_sep".into());
        missing_vox_arr.clips[0].active_stems = vec!["vocals".into()];
        let (sep_rendered, _, _, _) = render_arrangement_stems(
            &store,
            &cache,
            &sample_clips,
            &stems_cache,
            &sep_loop_id,
            &missing_vox_arr,
        )
        .unwrap();
        assert!(
            sep_rendered.iter().all(|s| !stem_has_signal(s)),
            "Separated track with intentionally absent vocals stem must stay silent when only vocals requested"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
