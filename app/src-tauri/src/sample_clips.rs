//! Baked Sample Slices + Ephemeral Prep Stems Cache Manager.
//!
//! Architecture (Option 2):
//! - **Prep Mode (`stems_cache/<track_id>/`)** is an ephemeral rolling cache holding at most
//!   `EPHEMERAL_STEMS_MAX_TRACKS` recently prepared regenerable tracks (never evicting installed
//!   sample-pack or demo tracks whose only audio lives in `stems_cache/`).
//! - **Saved Samples (`data/sample_clips/<loop_id>/`)** store permanently baked 16-bit lossless
//!   FLAC slices (`drums.flac`, `instrumental.flac`, `vocals.flac`) covering only the sample's
//!   window (including intro/outro wings, pickup, and ±1.0s DSP pre/post-roll padding).
//! - Live Mode decodes these tiny clips with `StereoBuffer::start_frame_offset`, cutting both
//!   disk usage and Live RAM usage by ~85–90% while preserving 0 ms live load latency, zero
//!   GPU/Python contention during sets, and Studio RoFormer / cloud stem quality.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use anyhow::{anyhow, Result};
use mashedup_audio_engine::decoder::{AudioBufferCache, StereoBuffer};
use mashedup_audio_engine::engine::effective_beatgrid_for_loop;
use mashedup_audio_engine::recorder::encode_stereo_flac;
use mashedup_audio_engine::types::{BeatGridData, StemType};
use serde::Serialize;

use crate::db::{resolve_stem_file, LibraryStore, LoopDto, TrackDetailDto};

/// Extra real audio context baked before & after each sample slice so Signalsmith Stretch's
/// STFT seek pre-roll, pickup, cubic SRC, and loop-wrap/outro never starve for frames.
pub const CLIP_PADDING_SEC: f64 = 1.0;

/// Maximum number of recently prepared regenerable full-song stem directories retained in `stems_cache/`.
pub const EPHEMERAL_STEMS_MAX_TRACKS: usize = 5;

static PRUNE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

#[derive(Debug, Clone, Default, Serialize)]
pub struct PruneCacheReport {
    pub clips_baked: usize,
    pub tracks_pruned: usize,
    pub orphan_dirs_removed: usize,
    pub bytes_freed: u64,
}

fn sanitize_loop_dir_name(loop_id: &str) -> Result<&str> {
    if loop_id.is_empty()
        || loop_id.contains("..")
        || loop_id.contains('/')
        || loop_id.contains('\\')
    {
        return Err(anyhow!("Invalid loop_id for clip directory: {loop_id:?}"));
    }
    Ok(loop_id)
}

pub fn clip_dir_for_loop(sample_clips_dir: &Path, loop_id: &str) -> Result<PathBuf> {
    let safe = sanitize_loop_dir_name(loop_id)?;
    Ok(sample_clips_dir.join(safe))
}

/// Returns `true` if `dir` exists and contains at least one resolvable stem audio file.
pub fn has_valid_baked_clip(clip_dir: Option<&str>) -> bool {
    let Some(dir_str) = clip_dir.filter(|s| !s.trim().is_empty()) else {
        return false;
    };
    let dir = Path::new(dir_str);
    if !dir.is_dir() {
        return false;
    }
    StemType::ALL
        .into_iter()
        .any(|st| resolve_stem_file(dir, st).is_ok())
}

/// Compute the `[slice_start_sec, slice_end_sec]` track-global audio window required for `lp`
/// (including intro/outro wings, vocal pickup, and `±CLIP_PADDING_SEC` DSP context),
/// clamped to `[0.0, track_duration_sec]`.
pub fn compute_clip_window_sec(
    lp: &LoopDto,
    base_grid: &BeatGridData,
    track_duration_sec: f64,
) -> (f64, f64) {
    let eff_grid = effective_beatgrid_for_loop(
        base_grid,
        lp.start_beat,
        lp.end_beat,
        lp.bpm_override,
    );
    let safe_intro = if lp.intro_beats.is_finite() && lp.intro_beats > 1e-4 {
        lp.intro_beats.clamp(0.0, 64.0)
    } else {
        0.0
    };
    let safe_outro = if lp.outro_beats.is_finite() && lp.outro_beats > 1e-4 {
        lp.outro_beats.clamp(0.0, 64.0)
    } else {
        0.0
    };
    let pickup_sec = (lp.pickup_ms / 1000.0).clamp(0.0, 0.75);

    let (core_start_sec, core_end_sec) = match (lp.start_sec, lp.end_sec) {
        (Some(s), Some(e)) if s.is_finite() && e.is_finite() && e > s + 0.01 => {
            let s0 = s.max(0.0);
            let e0 = e.max(s0 + 0.05);
            let start_with_wing = if safe_intro > 0.0 {
                let sb = eff_grid.beat_at_time(s0);
                eff_grid.time_at_beat(sb - safe_intro).max(0.0)
            } else {
                (s0 - pickup_sec).max(0.0)
            };
            let end_with_wing = if safe_outro > 0.0 {
                let eb = eff_grid.beat_at_time(e0);
                eff_grid.time_at_beat(eb + safe_outro).max(e0)
            } else {
                e0
            };
            (start_with_wing, end_with_wing)
        }
        _ => {
            let start_b = lp.start_beat as f64;
            let end_b = lp.end_beat.max(lp.start_beat + 1) as f64;
            let base_start = eff_grid.beat_time(lp.start_beat);
            let base_end = eff_grid.beat_time(lp.end_beat.max(lp.start_beat + 1));
            let start_with_wing = if safe_intro > 0.0 {
                eff_grid.time_at_beat(start_b - safe_intro).max(0.0)
            } else {
                (base_start - pickup_sec).max(0.0)
            };
            let end_with_wing = if safe_outro > 0.0 {
                eff_grid.time_at_beat(end_b + safe_outro).max(base_end)
            } else {
                base_end
            };
            (start_with_wing, end_with_wing)
        }
    };

    let dur = track_duration_sec.max(core_end_sec);
    let win_start = (core_start_sec - CLIP_PADDING_SEC).clamp(0.0, dur);
    let win_end = (core_end_sec + CLIP_PADDING_SEC).clamp((win_start + 0.1).min(dur), dur);
    (win_start, win_end)
}

fn decode_full_track_stems(
    detail: &TrackDetailDto,
    cache: &AudioBufferCache,
    stems_cache_dir: &Path,
) -> [Option<Arc<StereoBuffer>>; 3] {
    let dir_path = detail
        .track
        .stems_dir
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| stems_cache_dir.join(&detail.track.id));
    if !dir_path.is_dir() {
        return [None, None, None];
    }

    let mut stem_paths: [Option<PathBuf>; 3] = [None, None, None];
    for st in StemType::ALL {
        if let Ok(p) = resolve_stem_file(&dir_path, st) {
            stem_paths[st.index()] = Some(p);
        }
    }
    if stem_paths.iter().all(|p| p.is_none()) {
        return [None, None, None];
    }

    std::thread::scope(|s| {
        let handles: Vec<_> = stem_paths
            .iter()
            .map(|p_opt| s.spawn(move || p_opt.as_ref().and_then(|p| cache.get_or_decode(p).ok())))
            .collect();
        let mut it = handles.into_iter().map(|h| h.join().ok().flatten());
        [
            it.next().unwrap_or(None),
            it.next().unwrap_or(None),
            it.next().unwrap_or(None),
        ]
    })
}

use std::sync::Arc;

fn bake_loop_from_buffers(
    lp: &LoopDto,
    base_grid: &BeatGridData,
    stem_buffers: &[Option<Arc<StereoBuffer>>; 3],
    sample_clips_dir: &Path,
    store: &LibraryStore,
) -> Result<bool> {
    let ref_buf = match stem_buffers.iter().flatten().next() {
        Some(b) => b,
        None => return Ok(false),
    };
    let ref_sr = ref_buf.sample_rate.max(1);
    let track_dur = stem_buffers
        .iter()
        .flatten()
        .map(|b| b.duration_sec())
        .fold(0.0_f64, f64::max);
    if track_dur <= 0.01 {
        return Ok(false);
    }

    let (win_start_sec, win_end_sec) = compute_clip_window_sec(lp, base_grid, track_dur);
    // Align offset on exact integer sample frames of `ref_sr` so frame 0 == `clip_offset_sec` exactly.
    let start_frame_ref = (win_start_sec * ref_sr as f64).floor().max(0.0) as usize;
    let clip_offset_sec = start_frame_ref as f64 / ref_sr as f64;

    let clip_dir = clip_dir_for_loop(sample_clips_dir, &lp.id)?;
    std::fs::create_dir_all(sample_clips_dir)?;
    let tmp_dir = sample_clips_dir.join(format!(
        ".bake_{}_{}",
        sanitize_loop_dir_name(&lp.id)?,
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    ));
    std::fs::create_dir_all(&tmp_dir)?;

    let encode_result: Result<Vec<(StemType, PathBuf)>> = std::thread::scope(|s| {
        let mut handles = Vec::new();
        for st in StemType::ALL {
            if let Some(buf) = stem_buffers[st.index()].as_ref() {
                let b = Arc::clone(buf);
                let out_file = tmp_dir.join(format!("{}.flac", st.as_str()));
                handles.push(s.spawn(move || -> Result<(StemType, PathBuf)> {
                    let sr = b.sample_rate.max(1);
                    let total_frames = b.num_frames();
                    let s_frame = if sr == ref_sr {
                        start_frame_ref.min(total_frames.saturating_sub(1))
                    } else {
                        ((clip_offset_sec * sr as f64).round() as usize)
                            .min(total_frames.saturating_sub(1))
                    };
                    let e_frame = ((win_end_sec * sr as f64).ceil() as usize)
                        .max(s_frame + 64)
                        .min(total_frames);
                    let slice = if e_frame > s_frame && e_frame * 2 <= b.samples.len() {
                        &b.samples[s_frame * 2..e_frame * 2]
                    } else {
                        &b.samples[..]
                    };
                    encode_stereo_flac(&out_file, slice, sr)?;
                    Ok((st, out_file))
                }));
            }
        }
        let mut written = Vec::with_capacity(handles.len());
        for h in handles {
            match h.join() {
                Ok(Ok(pair)) => written.push(pair),
                Ok(Err(e)) => return Err(e),
                Err(_) => return Err(anyhow!("Clip FLAC encoder thread panicked")),
            }
        }
        Ok(written)
    });

    let written = match encode_result {
        Ok(w) if !w.is_empty() => w,
        Ok(_) => {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Ok(false);
        }
        Err(err) => {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(err);
        }
    };

    std::fs::create_dir_all(&clip_dir)?;
    for (st, tmp_file) in written {
        let dst = clip_dir.join(format!("{}.flac", st.as_str()));
        std::fs::rename(&tmp_file, &dst)?;
    }
    let _ = std::fs::remove_dir_all(&tmp_dir);

    let clip_dir_str = clip_dir.to_string_lossy().to_string();
    store.set_loop_clip_info(&lp.id, Some(&clip_dir_str), clip_offset_sec)?;
    Ok(true)
}

/// Bake a single loop's 3 stem slices into `sample_clips_dir/<loop_id>/`.
/// Returns `Ok(true)` if baked, `Ok(false)` if full-track stems are unavailable on disk.
pub fn bake_sample_clip(
    store: &LibraryStore,
    cache: &AudioBufferCache,
    sample_clips_dir: &Path,
    stems_cache_dir: &Path,
    loop_id: &str,
) -> Result<bool> {
    let Some(track_id) = store.get_track_id_for_loop(loop_id)? else {
        return Ok(false);
    };
    let detail = store.get_track_detail(&track_id)?;
    let Some(lp) = detail.loops.iter().find(|l| l.id == loop_id) else {
        return Ok(false);
    };
    // Never overwrite a Mini DAW baked arrangement with raw full-track slices
    if lp.arrangement_json.is_some() && has_valid_baked_clip(lp.clip_dir.as_deref()) {
        return Ok(false);
    }

    let stem_buffers = decode_full_track_stems(&detail, cache, stems_cache_dir);
    if stem_buffers.iter().all(|b| b.is_none()) {
        return Ok(false);
    }

    let base_grid = BeatGridData {
        beat_times: detail.beat_times.clone(),
        downbeat_indices: detail.downbeat_indices.clone(),
        avg_bpm: detail.track.avg_bpm.unwrap_or(120.0),
    };
    bake_loop_from_buffers(lp, &base_grid, &stem_buffers, sample_clips_dir, store)
}

/// Bake all loops (or only unbaked loops when `force_rebake == false`) for a track,
/// decoding its full-song stems at most once.
/// Returns `(baked_count, all_loops_have_valid_clips)`.
pub fn bake_track_clips(
    store: &LibraryStore,
    cache: &AudioBufferCache,
    sample_clips_dir: &Path,
    stems_cache_dir: &Path,
    track_id: &str,
    force_rebake: bool,
) -> Result<(usize, bool)> {
    let detail = store.get_track_detail(track_id)?;
    if detail.loops.is_empty() {
        return Ok((0, true));
    }

    let targets: Vec<&LoopDto> = detail
        .loops
        .iter()
        .filter(|lp| {
            // Never overwrite a Mini DAW baked arrangement with raw full-track slices,
            // even when `force_rebake == true`.
            if lp.arrangement_json.is_some() && has_valid_baked_clip(lp.clip_dir.as_deref()) {
                return false;
            }
            force_rebake || !has_valid_baked_clip(lp.clip_dir.as_deref())
        })
        .collect();
    if targets.is_empty() {
        return Ok((0, true));
    }

    let stem_buffers = decode_full_track_stems(&detail, cache, stems_cache_dir);
    if stem_buffers.iter().all(|b| b.is_none()) {
        let all_ok = detail
            .loops
            .iter()
            .all(|lp| has_valid_baked_clip(lp.clip_dir.as_deref()));
        return Ok((0, all_ok));
    }

    let base_grid = BeatGridData {
        beat_times: detail.beat_times.clone(),
        downbeat_indices: detail.downbeat_indices.clone(),
        avg_bpm: detail.track.avg_bpm.unwrap_or(120.0),
    };

    let mut baked = 0usize;
    let mut all_ok = true;
    for lp in targets {
        match bake_loop_from_buffers(lp, &base_grid, &stem_buffers, sample_clips_dir, store) {
            Ok(true) => baked += 1,
            Ok(false) | Err(_) => all_ok = false,
        }
    }
    Ok((baked, all_ok))
}

/// Copy an existing loop's baked clip directory to a duplicated loop without re-encoding.
pub fn copy_sample_clip(
    store: &LibraryStore,
    sample_clips_dir: &Path,
    src_loop_id: &str,
    dst_loop_id: &str,
) -> Result<bool> {
    let Some((Some(src_dir_str), offset_sec)) = store.get_loop_clip_info(src_loop_id)? else {
        return Ok(false);
    };
    let src_dir = Path::new(&src_dir_str);
    if !src_dir.is_dir() {
        return Ok(false);
    }
    let dst_dir = clip_dir_for_loop(sample_clips_dir, dst_loop_id)?;
    std::fs::create_dir_all(&dst_dir)?;
    let mut copied = 0usize;
    for st in StemType::ALL {
        if let Ok(src_file) = resolve_stem_file(src_dir, st) {
            let ext = src_file
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("flac");
            let dst_file = dst_dir.join(format!("{}.{ext}", st.as_str()));
            std::fs::copy(&src_file, &dst_file)?;
            copied += 1;
        }
    }
    if copied == 0 {
        let _ = std::fs::remove_dir_all(&dst_dir);
        return Ok(false);
    }
    // Also copy the Mini DAW `origin/` snapshot subdirectory if present so duplicated
    // DAW-edited samples stay self-contained and resettable.
    let src_origin = src_dir.join("origin");
    if src_origin.is_dir() {
        let dst_origin = dst_dir.join("origin");
        std::fs::create_dir_all(&dst_origin)?;
        if let Ok(entries) = std::fs::read_dir(&src_origin) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_file() {
                    if let Some(name) = p.file_name() {
                        std::fs::copy(&p, dst_origin.join(name))?;
                    }
                }
            }
        }
    }
    let dst_dir_str = dst_dir.to_string_lossy().to_string();
    store.set_loop_clip_info(dst_loop_id, Some(&dst_dir_str), offset_sec)?;
    Ok(true)
}

/// Delete the baked clip directory for a single loop (if present).
pub fn delete_sample_clip(sample_clips_dir: &Path, loop_id: &str) {
    if let Ok(dir) = clip_dir_for_loop(sample_clips_dir, loop_id) {
        if dir.is_dir() {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

/// Delete baked clip directories for multiple loops.
pub fn delete_sample_clips(sample_clips_dir: &Path, loop_ids: &[String]) {
    for lid in loop_ids {
        delete_sample_clip(sample_clips_dir, lid);
    }
}

/// Assemble sparse full-timeline 16-bit FLAC stems inside `dest_dir` from a track's baked sample clips
/// (silence outside baked ranges compresses to ~1.5 KB/min in FLAC!). Used by Sample Pack export
/// when a track's ephemeral full-song stems have already been pruned.
pub fn assemble_sparse_track_stems_from_clips(
    detail: &TrackDetailDto,
    cache: &AudioBufferCache,
    dest_dir: &Path,
) -> Result<usize> {
    std::fs::create_dir_all(dest_dir)?;

    let mut per_stem_clips: [Vec<Arc<StereoBuffer>>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let mut sample_rate = 44100u32;
    let mut max_end_frame = 0usize;

    for lp in &detail.loops {
        // Skip Mini DAW baked arrangements: their clips live in a 1.0s-padded arrangement
        // coordinate space (clip_offset_sec = 0.0), not the track's raw timeline.
        if lp.arrangement_json.is_some() {
            continue;
        }
        let Some(clip_dir_str) = lp.clip_dir.as_deref() else {
            continue;
        };
        let dir = Path::new(clip_dir_str);
        if !dir.is_dir() {
            continue;
        }
        for st in StemType::ALL {
            if let Ok(p) = resolve_stem_file(dir, st) {
                if let Ok(buf) = cache.get_or_decode_with_offset(&p, lp.clip_offset_sec) {
                    sample_rate = buf.sample_rate.max(1);
                    max_end_frame = max_end_frame.max(buf.end_frame());
                    per_stem_clips[st.index()].push(buf);
                }
            }
        }
    }

    if max_end_frame == 0 {
        return Ok(0);
    }

    let dur_frames = if detail.track.duration_sec.is_finite() && detail.track.duration_sec > 0.0 {
        ((detail.track.duration_sec * sample_rate as f64).ceil() as usize).max(max_end_frame)
    } else {
        max_end_frame
    };
    // Cap at 30 minutes to guard against corrupt metadata
    let total_frames = dur_frames.min(sample_rate as usize * 60 * 30);

    let mut written = 0usize;
    for st in StemType::ALL {
        let clips = &per_stem_clips[st.index()];
        if clips.is_empty() {
            continue;
        }
        let mut sparse = vec![0.0_f32; total_frames * 2];
        for buf in clips {
            let start = buf.start_frame_offset;
            let len = buf.num_frames();
            if start >= total_frames || len == 0 {
                continue;
            }
            let copy_frames = len.min(total_frames - start);
            let dst_start = start * 2;
            let dst_end = dst_start + copy_frames * 2;
            sparse[dst_start..dst_end].copy_from_slice(&buf.samples[..copy_frames * 2]);
        }
        let out_path = dest_dir.join(format!("{}.flac", st.as_str()));
        encode_stereo_flac(&out_path, &sparse, sample_rate)?;
        written += 1;
    }

    Ok(written)
}

fn dir_size_bytes(path: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            total = total.saturating_add(dir_size_bytes(&p));
        } else if let Ok(m) = entry.metadata() {
            total = total.saturating_add(m.len());
        }
    }
    total
}

fn is_regenerable_track(
    track_id: &str,
    file_path: &str,
    stems_cache_dir: &Path,
) -> bool {
    if track_id.starts_with("demo_")
        || track_id.starts_with("pack_")
        || track_id.starts_with("set_")
    {
        return false;
    }
    if file_path.trim().is_empty() {
        return false;
    }
    let src = Path::new(file_path);
    if !src.is_file() {
        return false;
    }
    if src.starts_with(stems_cache_dir) {
        return false;
    }
    if let (Ok(c_src), Ok(c_cache)) = (
        std::fs::canonicalize(src),
        std::fs::canonicalize(stems_cache_dir),
    ) {
        if c_src.starts_with(&c_cache) {
            return false;
        }
    }
    true
}

/// Enforce the ephemeral Prep cache policy:
/// 1. Keeps up to `max_tracks` most-recently-touched regenerable tracks in `stems_cache_dir`
///    (plus any track in `keep_track_ids`, and ALL non-regenerable pack/demo tracks).
/// 2. For any older regenerable track beyond `max_tracks`:
///    - First bakes any unbaked loops into `sample_clips_dir`.
///    - Only if every loop of that track has a valid baked clip on disk (or it has 0 loops),
///      deletes its full-song directory in `stems_cache_dir` and clears `tracks.stems_dir`.
/// 3. Removes empty directories and orphan directories in `stems_cache_dir` and `sample_clips_dir`.
pub fn prune_ephemeral_stems_cache(
    store: &LibraryStore,
    cache: &AudioBufferCache,
    stems_cache_dir: &Path,
    sample_clips_dir: &Path,
    keep_track_ids: &HashSet<String>,
    max_tracks: usize,
) -> Result<PruneCacheReport> {
    let lock = PRUNE_LOCK.get_or_init(|| Mutex::new(()));
    let _guard = lock.lock().unwrap();

    let mut report = PruneCacheReport::default();
    if !stems_cache_dir.is_dir() {
        return Ok(report);
    }

    let candidates = store.list_tracks_for_stem_pruning()?;
    let mut kept_regenerable = 0usize;

    for cand in &candidates {
        let dir_path = cand
            .stems_dir
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| stems_cache_dir.join(&cand.id));

        // Only consider tracks whose stems live inside `stems_cache_dir` and exist on disk
        let inside_cache = dir_path.starts_with(stems_cache_dir)
            || std::fs::canonicalize(&dir_path)
                .ok()
                .zip(std::fs::canonicalize(stems_cache_dir).ok())
                .map(|(a, b)| a.starts_with(&b))
                .unwrap_or(false);
        if !inside_cache || !dir_path.is_dir() {
            continue;
        }

        let has_any_stem = StemType::ALL
            .into_iter()
            .any(|st| resolve_stem_file(&dir_path, st).is_ok());
        if !has_any_stem {
            // Empty/corrupt dir inside stems_cache — safe to remove
            let sz = dir_size_bytes(&dir_path);
            if std::fs::remove_dir_all(&dir_path).is_ok() {
                let _ = store.clear_track_stems_dir(&cand.id);
                report.orphan_dirs_removed += 1;
                report.bytes_freed = report.bytes_freed.saturating_add(sz);
            }
            continue;
        }

        if !is_regenerable_track(&cand.id, &cand.file_path, stems_cache_dir) {
            continue;
        }

        if keep_track_ids.contains(&cand.id) {
            kept_regenerable += 1;
            continue;
        }

        if kept_regenerable < max_tracks {
            kept_regenerable += 1;
            continue;
        }

        // Beyond rolling Prep cache cap: ensure all loops are safely baked BEFORE pruning!
        if cand.loop_count > 0 {
            let (baked, all_ok) = bake_track_clips(
                store,
                cache,
                sample_clips_dir,
                stems_cache_dir,
                &cand.id,
                false,
            )?;
            report.clips_baked += baked;
            if !all_ok {
                // Safety first: never delete full stems if any loop failed to bake!
                continue;
            }
        }

        let sz = dir_size_bytes(&dir_path);
        if std::fs::remove_dir_all(&dir_path).is_ok() {
            let _ = store.clear_track_stems_dir(&cand.id);
            report.tracks_pruned += 1;
            report.bytes_freed = report.bytes_freed.saturating_add(sz);
        }
    }

    // Clean up empty / orphan directories in `stems_cache_dir` not owned by any DB track
    if let Ok(known_tracks) = store.all_track_ids() {
        if let Ok(entries) = std::fs::read_dir(stems_cache_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_dir() {
                    continue;
                }
                let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if name.starts_with('.') {
                    continue;
                }
                let is_empty = std::fs::read_dir(&p)
                    .map(|mut d| d.next().is_none())
                    .unwrap_or(false);
                if is_empty || !known_tracks.contains(name) {
                    let sz = dir_size_bytes(&p);
                    if std::fs::remove_dir_all(&p).is_ok() {
                        report.orphan_dirs_removed += 1;
                        report.bytes_freed = report.bytes_freed.saturating_add(sz);
                    }
                }
            }
        }
    }

    // Clean up orphan clip directories in `sample_clips_dir` not owned by any DB loop
    if sample_clips_dir.is_dir() {
        if let Ok(known_loops) = store.all_loop_ids() {
            if let Ok(entries) = std::fs::read_dir(sample_clips_dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if !p.is_dir() {
                        continue;
                    }
                    let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    if name.starts_with('.') {
                        continue;
                    }
                    if !known_loops.contains(name) {
                        let sz = dir_size_bytes(&p);
                        if std::fs::remove_dir_all(&p).is_ok() {
                            report.orphan_dirs_removed += 1;
                            report.bytes_freed = report.bytes_freed.saturating_add(sz);
                        }
                    }
                }
            }
        }
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::NewLoopInput;
    use rusqlite::Connection;

    fn write_test_stem_flac(path: &Path, sr: u32, duration_sec: f64, freq_hz: f32) {
        let frames = (sr as f64 * duration_sec).round() as usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let s = (2.0 * std::f32::consts::PI * freq_hz * i as f32 / sr as f32).sin() * 0.4;
            samples.push(s);
            samples.push(s * 0.8);
        }
        encode_stereo_flac(path, &samples, sr).unwrap();
    }

    fn seed_track_with_stems(
        store: &LibraryStore,
        stems_cache: &Path,
        src_dir: &Path,
        track_id: &str,
        touched_at: &str,
        create_source_file: bool,
    ) {
        let src_file = if create_source_file {
            let p = src_dir.join(format!("{track_id}.flac"));
            std::fs::write(&p, b"fake-source").unwrap();
            p
        } else {
            stems_cache.join(track_id).join("drums.flac")
        };

        let tdir = stems_cache.join(track_id);
        std::fs::create_dir_all(&tdir).unwrap();
        write_test_stem_flac(&tdir.join("drums.flac"), 44100, 12.0, 110.0);
        write_test_stem_flac(&tdir.join("instrumental.flac"), 44100, 12.0, 440.0);
        write_test_stem_flac(&tdir.join("vocals.flac"), 44100, 12.0, 880.0);

        let conn = Connection::open(&store.db_path).unwrap();
        conn.execute(
            "INSERT INTO tracks (id, file_path, title, duration_sec, avg_bpm, stems_dir, analysis_status, created_at, last_touched_at)
             VALUES (?1, ?2, ?3, 12.0, 120.0, ?4, 'ready', ?5, ?5)",
            rusqlite::params![
                track_id,
                src_file.to_string_lossy().to_string(),
                format!("Track {track_id}"),
                tdir.to_string_lossy().to_string(),
                touched_at,
            ],
        )
        .unwrap();
        let beats: Vec<f64> = (0..=24).map(|b| b as f64 * 0.5).collect();
        let downbeats: Vec<usize> = (0..=24).step_by(4).collect();
        conn.execute(
            "INSERT INTO beatgrids (track_id, beat_times_json, downbeat_indices_json, sections_json)
             VALUES (?1, ?2, ?3, '[]')",
            rusqlite::params![
                track_id,
                serde_json::to_string(&beats).unwrap(),
                serde_json::to_string(&downbeats).unwrap(),
            ],
        )
        .unwrap();
    }

    #[test]
    fn bake_prune_and_play_from_baked_clip_after_full_stems_evicted() {
        let tmp = std::env::temp_dir().join(format!(
            "mashedup_clips_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let stems_cache = tmp.join("stems_cache");
        let sample_clips = tmp.join("sample_clips");
        let src_dir = tmp.join("music");
        std::fs::create_dir_all(&stems_cache).unwrap();
        std::fs::create_dir_all(&sample_clips).unwrap();
        std::fs::create_dir_all(&src_dir).unwrap();

        let store = LibraryStore::open(tmp.join("library.db")).unwrap();
        let cache = AudioBufferCache::default();

        // Seed 3 tracks: oldest `t1` (has a loop), middle `t2` (0 loops), newest `t3`, plus `pack_p1` (non-regenerable)
        seed_track_with_stems(&store, &stems_cache, &src_dir, "t1", "2026-01-01T00:00:00Z", true);
        seed_track_with_stems(&store, &stems_cache, &src_dir, "t2", "2026-01-02T00:00:00Z", true);
        seed_track_with_stems(&store, &stems_cache, &src_dir, "t3", "2026-01-03T00:00:00Z", true);
        seed_track_with_stems(&store, &stems_cache, &src_dir, "pack_p1", "2025-01-01T00:00:00Z", false);

        // Add one loop on `t1` (beats 8..16 = 4.0s..8.0s, with 1 beat intro & 1 beat outro)
        let loop_id = store
            .create_custom_loop(&NewLoopInput {
                track_id: "t1".into(),
                stem_type: "drums".into(),
                active_stems: Some(vec!["drums".into(), "vocals".into()]),
                label: "Chorus Slice".into(),
                start_beat: 8,
                end_beat: 16,
                bar_count: 2,
                pickup_ms: 0.0,
                intro_beats: Some(1.0),
                outro_beats: Some(1.0),
                ..Default::default()
            })
            .unwrap();

        // Touch `t3` after creating `t1`'s loop so `t3` is the most recently touched track!
        let conn = Connection::open(&store.db_path).unwrap();
        conn.execute(
            "UPDATE tracks SET last_touched_at = '2026-01-01T00:00:00Z' WHERE id = 't1'",
            [],
        )
        .unwrap();
        drop(conn);

        // Prune with max_tracks = 1 -> keeps only `t3` (+ non-regenerable `pack_p1`),
        // bakes `t1`'s loop first, then deletes full-song stems for `t1` and `t2`!
        let report = prune_ephemeral_stems_cache(
            &store,
            &cache,
            &stems_cache,
            &sample_clips,
            &HashSet::new(),
            1,
        )
        .unwrap();

        assert_eq!(report.clips_baked, 1);
        assert_eq!(report.tracks_pruned, 2);
        assert!(!stems_cache.join("t1").exists());
        assert!(!stems_cache.join("t2").exists());
        assert!(stems_cache.join("t3").is_dir());
        assert!(stems_cache.join("pack_p1").is_dir());

        // `t1`'s loop MUST still resolve into a valid LoopSlotMeta pointing at the baked clip!
        let meta = store.get_loop_slot_meta(&loop_id).unwrap();
        assert!(meta.clip_offset_sec > 2.0 && meta.clip_offset_sec < 3.0);
        assert!(meta.stem_file_path.contains("sample_clips"));
        let buf = cache
            .get_or_decode_with_offset(Path::new(&meta.stem_file_path), meta.clip_offset_sec)
            .unwrap();
        // Clip should be ~7s (2.5s..9.5s), much shorter than the full 12s track
        assert!(buf.duration_sec() > 6.5 && buf.duration_sec() < 7.5);
        assert!((buf.start_sec() - meta.clip_offset_sec).abs() < 1e-4);

        // Sparse stem assembly for Sample Pack export works even after `t1` full stems were pruned!
        let detail = store.get_track_detail("t1").unwrap();
        let sparse_dir = tmp.join("sparse_export");
        let n_stems = assemble_sparse_track_stems_from_clips(&detail, &cache, &sparse_dir).unwrap();
        assert_eq!(n_stems, 3);
        assert!(sparse_dir.join("drums.flac").is_file());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn bake_track_clips_force_rebake_preserves_daw_clips_copy_preserves_origin_and_sparse_skips_daw()
    {
        let tmp = std::env::temp_dir().join(format!(
            "mashedup_clips_daw_guard_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let stems_cache = tmp.join("stems_cache");
        let sample_clips = tmp.join("sample_clips");
        let src_dir = tmp.join("music");
        std::fs::create_dir_all(&stems_cache).unwrap();
        std::fs::create_dir_all(&sample_clips).unwrap();
        std::fs::create_dir_all(&src_dir).unwrap();

        let store = LibraryStore::open(tmp.join("library.db")).unwrap();
        let cache = AudioBufferCache::default();
        seed_track_with_stems(&store, &stems_cache, &src_dir, "t1", "2026-01-01T00:00:00Z", true);

        // Create two loops on t1: one normal loop (beats 8..16 = 4..8s) and one DAW-arranged loop
        let normal_id = store
            .create_custom_loop(&NewLoopInput {
                track_id: "t1".into(),
                stem_type: "drums".into(),
                active_stems: Some(vec!["drums".into()]),
                label: "Normal Loop".into(),
                start_beat: 8,
                end_beat: 16,
                bar_count: 2,
                pickup_ms: 0.0,
                ..Default::default()
            })
            .unwrap();
        let daw_id = store
            .create_custom_loop(&NewLoopInput {
                track_id: "t1".into(),
                stem_type: "vocals".into(),
                active_stems: Some(vec!["vocals".into()]),
                label: "DAW Arranged".into(),
                start_beat: 4,
                end_beat: 12,
                bar_count: 2,
                pickup_ms: 0.0,
                ..Default::default()
            })
            .unwrap();

        // Write a distinctive DAW-baked clip (990 Hz tone, 3.0s) + origin/ snapshot
        let daw_dir = clip_dir_for_loop(&sample_clips, &daw_id).unwrap();
        let daw_origin = daw_dir.join("origin");
        std::fs::create_dir_all(&daw_origin).unwrap();
        write_test_stem_flac(&daw_dir.join("vocals.flac"), 44100, 3.0, 990.0);
        write_test_stem_flac(&daw_origin.join("vocals.flac"), 44100, 4.0, 880.0);
        std::fs::write(daw_origin.join("origin_meta.json"), r#"{"clip_offset_sec":1.0}"#).unwrap();

        let daw_bytes_before = std::fs::read(daw_dir.join("vocals.flac")).unwrap();
        store
            .set_loop_arrangement(
                &daw_id,
                Some(r#"{"version":1,"bpm":120.0,"length_beats":8.0,"lanes":[],"clips":[]}"#),
                Some(&daw_dir.to_string_lossy()),
                0.0,
                2,
                Some(120.0),
                &["vocals".into()],
                None,
                None,
            )
            .unwrap();

        // 1. `bake_track_clips(..., force_rebake = true)` must bake ONLY `normal_id`, NOT overwrite `daw_id`!
        let (baked, all_ok) =
            bake_track_clips(&store, &cache, &sample_clips, &stems_cache, "t1", true).unwrap();
        assert_eq!(baked, 1, "Only the non-DAW loop should be baked");
        assert!(all_ok);
        let daw_bytes_after = std::fs::read(daw_dir.join("vocals.flac")).unwrap();
        assert_eq!(
            daw_bytes_before, daw_bytes_after,
            "DAW-baked clip audio must NOT be overwritten by force_rebake"
        );
        let detail = store.get_track_detail("t1").unwrap();
        let normal_lp = detail.loops.iter().find(|l| l.id == normal_id).unwrap();
        assert!(
            has_valid_baked_clip(normal_lp.clip_dir.as_deref()),
            "Normal loop must have been baked"
        );
        let daw_lp = detail.loops.iter().find(|l| l.id == daw_id).unwrap();
        assert!(daw_lp.arrangement_json.is_some());
        assert!((daw_lp.clip_offset_sec - 0.0).abs() < 1e-9);

        // 2. `copy_sample_clip` must copy `origin/` subdirectory as well!
        let dup_id = store
            .create_custom_loop(&NewLoopInput {
                track_id: "t1".into(),
                stem_type: "vocals".into(),
                active_stems: Some(vec!["vocals".into()]),
                label: "DAW Copy".into(),
                start_beat: 4,
                end_beat: 12,
                bar_count: 2,
                pickup_ms: 0.0,
                ..Default::default()
            })
            .unwrap();
        assert!(copy_sample_clip(&store, &sample_clips, &daw_id, &dup_id).unwrap());
        let dup_dir = clip_dir_for_loop(&sample_clips, &dup_id).unwrap();
        assert!(dup_dir.join("vocals.flac").is_file());
        assert!(
            dup_dir.join("origin").join("vocals.flac").is_file(),
            "Duplicated DAW clip must preserve origin/ stem audio"
        );
        assert!(
            dup_dir.join("origin").join("origin_meta.json").is_file(),
            "Duplicated DAW clip must preserve origin/origin_meta.json"
        );

        // 3. `assemble_sparse_track_stems_from_clips` must skip DAW-baked loops (frame 0 stays silent!)
        // Clear `dup_id` first so only `normal_id` (4..8s, offset ~3.0s) and `daw_id` (offset 0.0s) are on t1
        store.delete_loop(&dup_id).unwrap();
        let detail2 = store.get_track_detail("t1").unwrap();
        let sparse_dir = tmp.join("sparse_out");
        let n_stems =
            assemble_sparse_track_stems_from_clips(&detail2, &cache, &sparse_dir).unwrap();
        assert_eq!(n_stems, 3);
        let assembled_vox = cache
            .get_or_decode(&sparse_dir.join("vocals.flac"))
            .unwrap();
        // First 1.0s (44100 frames) must be pure silence because `normal_id` starts at ~3.0s
        // and `daw_id` (at offset 0.0s) MUST have been skipped!
        let early_peak = assembled_vox.samples[..44100 * 2]
            .iter()
            .fold(0.0_f32, |m, &s| m.max(s.abs()));
        assert!(
            early_peak < 1e-4,
            "Frame 0..1s of sparse assembled vocals must remain silent when DAW clip is skipped (peak={early_peak})"
        );
        // Meanwhile, inside `normal_id`'s window (5.0s..6.0s), vocals must be non-silent!
        let mid_start = 44100 * 5 * 2;
        let mid_end = 44100 * 6 * 2;
        let mid_peak = assembled_vox.samples[mid_start..mid_end]
            .iter()
            .fold(0.0_f32, |m, &s| m.max(s.abs()));
        assert!(
            mid_peak > 0.1,
            "Normal baked clip window must still be assembled (peak={mid_peak})"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
