//! Fast audio decoding (`symphonia`) into pre-loaded RAM stereo f32 PCM buffers,
//! a thread-safe single-flight LRU `AudioBufferCache` for instant stem sharing across
//! Remix Deck slots, Prep Editor waveforms, and Headphone Cue auditioning,
//! plus waveform peak-overview generation.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::UNIX_EPOCH;

use anyhow::{anyhow, Context, Result};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::{MetadataOptions, MetadataRevision, StandardTagKey};
use symphonia::core::probe::{Hint, ProbeResult};

/// Fast header-only audio file metadata & optional embedded cover artwork extracted via `symphonia`.
#[derive(Debug, Clone, Default)]
pub struct AudioFileProbe {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub duration_sec: f64,
    pub bpm: Option<f64>,
    pub key: Option<String>,
    pub artwork: Option<(String, Vec<u8>)>,
}

fn sniff_image_mime(bytes: &[u8], hint: &str) -> String {
    let trimmed = hint.trim().to_ascii_lowercase();
    if trimmed.starts_with("image/") {
        return trimmed;
    }
    if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        return "image/png".to_string();
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return "image/jpeg".to_string();
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp".to_string();
    }
    "image/jpeg".to_string()
}

fn apply_metadata_revision(
    rev: &MetadataRevision,
    out: &mut AudioFileProbe,
    extract_artwork: bool,
) {
    for tag in rev.tags() {
        let val = tag.value.to_string();
        let val_trimmed = val.trim();
        if val_trimmed.is_empty() {
            continue;
        }
        match tag.std_key {
            Some(StandardTagKey::TrackTitle) => {
                if out.title.is_none() {
                    out.title = Some(val_trimmed.to_string());
                }
            }
            Some(StandardTagKey::Artist) => {
                if out.artist.is_none() {
                    out.artist = Some(val_trimmed.to_string());
                }
            }
            Some(StandardTagKey::AlbumArtist) => {
                if out.artist.is_none() {
                    out.artist = Some(val_trimmed.to_string());
                }
            }
            Some(StandardTagKey::Bpm) => {
                if out.bpm.is_none() {
                    if let Ok(b) = val_trimmed.parse::<f64>() {
                        if b > 20.0 && b < 300.0 {
                            out.bpm = Some(b);
                        }
                    }
                }
            }
            _ => {
                let k = tag.key.to_ascii_uppercase();
                if out.bpm.is_none() && (k == "TBPM" || k == "BPM" || k == "TMPO") {
                    if let Ok(b) = val_trimmed.parse::<f64>() {
                        if b > 20.0 && b < 300.0 {
                            out.bpm = Some(b);
                        }
                    }
                } else if out.key.is_none()
                    && (k == "TKEY" || k == "INITIALKEY" || k == "KEY" || k == "INITIAL_KEY")
                {
                    out.key = Some(val_trimmed.to_string());
                }
            }
        }
    }

    if extract_artwork && out.artwork.is_none() {
        if let Some(vis) = rev.visuals().first() {
            if !vis.data.is_empty() {
                let mime = sniff_image_mime(&vis.data, &vis.media_type);
                out.artwork = Some((mime, vis.data.to_vec()));
            }
        }
    }
}

/// Read/Seek adapter that patches the 2-byte `STREAMINFO.min_block_size` field (bytes 8..10)
/// to match `max_block_size` (bytes 10..12) in memory for legacy `flacenc`-generated fixed-blocksize
/// FLAC files whose trailing partial block caused `min_block_size < max_block_size`.
struct FlacFixedBlockCompatSource {
    file: File,
    pos: u64,
    byte_len: Option<u64>,
    max_block_size_be: [u8; 2],
}

impl FlacFixedBlockCompatSource {
    fn try_open(path: &Path) -> Option<Self> {
        let mut file = File::open(path).ok()?;
        let byte_len = file.metadata().ok().map(|m| m.len());

        // Read "fLaC" + STREAMINFO header (4) + block sizes (4)
        let mut head = [0u8; 12];
        file.read_exact(&mut head).ok()?;
        if &head[0..4] != b"fLaC" {
            return None;
        }
        let block_type = head[4] & 0x7f;
        let streaminfo_len = u32::from_be_bytes([0, head[5], head[6], head[7]]);
        if block_type != 0 || streaminfo_len != 34 {
            return None;
        }
        // Only needed when min_block_size != max_block_size
        if head[8..10] == head[10..12] {
            return None;
        }

        // Walk metadata blocks to verify the first audio frame uses fixed-blocksize sync (0xFFF8)
        let mut is_last = (head[4] & 0x80) != 0;
        file.seek(SeekFrom::Start(4 + 4 + u64::from(streaminfo_len))).ok()?;
        let mut hops = 0usize;
        while !is_last && hops < 64 {
            let mut blk_hdr = [0u8; 4];
            file.read_exact(&mut blk_hdr).ok()?;
            is_last = (blk_hdr[0] & 0x80) != 0;
            let blk_len = u32::from_be_bytes([0, blk_hdr[1], blk_hdr[2], blk_hdr[3]]);
            file.seek(SeekFrom::Current(i64::from(blk_len))).ok()?;
            hops += 1;
        }
        if !is_last {
            return None;
        }

        let mut frame_sync = [0u8; 2];
        file.read_exact(&mut frame_sync).ok()?;
        // Fixed block-size FLAC frame sync is 0xFFF8 (bit 0 == 0).
        if frame_sync != [0xff, 0xf8] {
            return None;
        }

        file.seek(SeekFrom::Start(0)).ok()?;
        Some(Self {
            file,
            pos: 0,
            byte_len,
            max_block_size_be: [head[10], head[11]],
        })
    }
}

impl Read for FlacFixedBlockCompatSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let start = self.pos;
        let n = self.file.read(buf)?;
        self.pos = start + n as u64;
        for (target_off, patch_byte) in [(8u64, self.max_block_size_be[0]), (9u64, self.max_block_size_be[1])] {
            if target_off >= start && target_off < self.pos {
                buf[(target_off - start) as usize] = patch_byte;
            }
        }
        Ok(n)
    }
}

impl Seek for FlacFixedBlockCompatSource {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let next = self.file.seek(pos)?;
        self.pos = next;
        Ok(next)
    }
}

impl MediaSource for FlacFixedBlockCompatSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        self.byte_len
    }
}

fn probe_format_with_compat(path: &Path) -> std::result::Result<ProbeResult, SymphoniaError> {
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let file = File::open(path).map_err(SymphoniaError::IoError)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let first = symphonia::default::get_probe().format(
        &hint,
        mss,
        &FormatOptions::default(),
        &MetadataOptions::default(),
    );

    if first.is_ok() {
        return first;
    }

    if let Some(compat) = FlacFixedBlockCompatSource::try_open(path) {
        let mss_compat = MediaSourceStream::new(Box::new(compat), Default::default());
        if let Ok(probed) = symphonia::default::get_probe().format(
            &hint,
            mss_compat,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        ) {
            return Ok(probed);
        }
    }

    first
}

/// Probe tags, duration, and optionally embedded cover artwork from an audio file without decoding PCM.
pub fn probe_audio_file(path: &Path, extract_artwork: bool) -> Result<AudioFileProbe> {
    let mut probed = probe_format_with_compat(path)
        .with_context(|| format!("Failed to probe audio metadata for {:?}", path))?;

    let mut out = AudioFileProbe::default();

    // Duration from default track header (zero audio packet decoding!)
    if let Some(track) = probed.format.default_track() {
        let cp = &track.codec_params;
        if let (Some(n_frames), Some(tb)) = (cp.n_frames, cp.time_base) {
            let t = tb.calc_time(n_frames);
            out.duration_sec = t.seconds as f64 + t.frac;
        } else if let (Some(n_frames), Some(sr)) = (cp.n_frames, cp.sample_rate) {
            if sr > 0 {
                out.duration_sec = n_frames as f64 / sr as f64;
            }
        }
    }

    // Container-internal metadata (MP4/M4A atoms, FLAC Vorbis/PICTURE, OGG, AIFF, WAV)
    if let Some(rev) = probed.format.metadata().current() {
        apply_metadata_revision(rev, &mut out, extract_artwork);
    }

    // Probe-level metadata (ID3v2 prepended to MP3/AIFF/FLAC)
    if let Some(meta) = probed.metadata.get() {
        if let Some(rev) = meta.current() {
            apply_metadata_revision(rev, &mut out, extract_artwork);
        }
    }

    Ok(out)
}

/// Default strong-cache RAM budget (~1.2 GiB ≈ 10–20 full-length decoded stereo stems).
/// Any stem still referenced by an active deck slot is additionally shared via `Weak` refs at zero extra cost.
const DEFAULT_CACHE_MAX_BYTES: usize = 1280 * 1024 * 1024;

/// Pre-loaded interleaved stereo f32 PCM buffer stored in RAM for zero-latency playback.
#[derive(Debug, Clone)]
pub struct StereoBuffer {
    /// Interleaved `[L0, R0, L1, R1, ...]` samples.
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    /// Optional start frame offset in the source track (`0` for full-track buffers;
    /// `> 0` for baked sample-slice clips so track-global timestamps/beatgrids map 1:1).
    pub start_frame_offset: usize,
}

impl StereoBuffer {
    pub fn new(samples: Vec<f32>, sample_rate: u32) -> Self {
        Self {
            samples,
            sample_rate: sample_rate.max(1),
            start_frame_offset: 0,
        }
    }

    pub fn with_offset(samples: Vec<f32>, sample_rate: u32, start_frame_offset: usize) -> Self {
        Self {
            samples,
            sample_rate: sample_rate.max(1),
            start_frame_offset,
        }
    }

    #[inline]
    pub fn num_frames(&self) -> usize {
        self.samples.len() / 2
    }

    /// Track-global exclusive end frame (`start_frame_offset + num_frames()`).
    #[inline]
    pub fn end_frame(&self) -> usize {
        self.start_frame_offset.saturating_add(self.num_frames())
    }

    /// Track-global start timestamp (seconds) of frame 0 of this buffer.
    #[inline]
    pub fn start_sec(&self) -> f64 {
        self.start_frame_offset as f64 / self.sample_rate as f64
    }

    /// Track-global exclusive end timestamp (seconds) of this buffer.
    #[inline]
    pub fn end_sec(&self) -> f64 {
        self.end_frame() as f64 / self.sample_rate as f64
    }

    /// Direct stereo sample lookup by track-global integer frame index.
    #[inline]
    pub fn frame_at_global(&self, global_frame: usize) -> Option<(f32, f32)> {
        let local = global_frame.checked_sub(self.start_frame_offset)?;
        if local >= self.num_frames() {
            return None;
        }
        Some((self.samples[local * 2], self.samples[local * 2 + 1]))
    }

    #[inline]
    pub fn approx_bytes(&self) -> usize {
        self.samples.len() * std::mem::size_of::<f32>()
    }

    #[inline]
    pub fn duration_sec(&self) -> f64 {
        self.num_frames() as f64 / self.sample_rate as f64
    }

    /// Linearly interpolated stereo sample lookup at track-global fractional frame position.
    #[inline]
    pub fn sample_lerp(&self, pos_frames: f64) -> (f32, f32) {
        let n = self.num_frames();
        if n == 0 {
            return (0.0, 0.0);
        }
        let local_pos = pos_frames - self.start_frame_offset as f64;
        let clamped = local_pos.clamp(0.0, (n - 1) as f64);
        let i0 = clamped.floor() as usize;
        let i1 = (i0 + 1).min(n - 1);
        let frac = (clamped - i0 as f64) as f32;

        let l0 = self.samples[i0 * 2];
        let r0 = self.samples[i0 * 2 + 1];
        let l1 = self.samples[i1 * 2];
        let r1 = self.samples[i1 * 2 + 1];
        (l0 + (l1 - l0) * frac, r0 + (r1 - r0) * frac)
    }

    /// 4-point Catmull-Rom cubic Hermite stereo sample lookup at track-global fractional frame position.
    /// Preserves high-frequency clarity during sample-rate conversion (e.g. 44.1 kHz stems on a
    /// 48 kHz CoreAudio output) and returns exact samples at integer positions.
    #[inline]
    pub fn sample_cubic(&self, pos_frames: f64) -> (f32, f32) {
        let n = self.num_frames();
        if n == 0 {
            return (0.0, 0.0);
        }
        let max_i = n - 1;
        let local_pos = pos_frames - self.start_frame_offset as f64;
        let clamped = local_pos.clamp(0.0, max_i as f64);
        let i1 = clamped.floor() as usize;
        let t = (clamped - i1 as f64) as f32;
        if t <= 1e-6 {
            return (self.samples[i1 * 2], self.samples[i1 * 2 + 1]);
        }
        let i0 = i1.saturating_sub(1);
        let i2 = (i1 + 1).min(max_i);
        let i3 = (i1 + 2).min(max_i);

        let hermite = |y0: f32, y1: f32, y2: f32, y3: f32| -> f32 {
            let c0 = y1;
            let c1 = 0.5 * (y2 - y0);
            let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
            let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
            ((c3 * t + c2) * t + c1) * t + c0
        };

        let l = hermite(
            self.samples[i0 * 2],
            self.samples[i1 * 2],
            self.samples[i2 * 2],
            self.samples[i3 * 2],
        );
        let r = hermite(
            self.samples[i0 * 2 + 1],
            self.samples[i1 * 2 + 1],
            self.samples[i2 * 2 + 1],
            self.samples[i3 * 2 + 1],
        );
        (l, r)
    }

    /// Generate `num_bins` normalized peak amplitudes (`0.0..=1.0`) for Canvas waveform rendering.
    pub fn waveform_peaks(&self, num_bins: usize) -> Vec<f32> {
        let frames = self.num_frames();
        if frames == 0 || num_bins == 0 {
            return vec![0.0; num_bins];
        }
        let mut peaks = vec![0.0_f32; num_bins];
        for (bin, slot) in peaks.iter_mut().enumerate() {
            let start = (bin * frames) / num_bins;
            let end = (((bin + 1) * frames) / num_bins).max(start + 1).min(frames);
            let mut mx = 0.0_f32;
            for f in start..end {
                let l = self.samples[f * 2].abs();
                let r = self.samples[f * 2 + 1].abs();
                mx = mx.max(l).max(r);
            }
            *slot = mx.clamp(0.0, 1.0);
        }
        peaks
    }

    /// Compute mono-summed RMS (linear and dBFS) over frame range `[start_frame, end_frame)`.
    fn mono_rms_range(&self, start_frame: usize, end_frame: usize) -> (f64, f64) {
        let n = self.num_frames();
        let s = start_frame.min(n);
        let e = end_frame.min(n);
        if e <= s {
            return (0.0, -120.0);
        }
        let mut sum_sq = 0.0_f64;
        for f in s..e {
            let m = 0.5 * (self.samples[f * 2] as f64 + self.samples[f * 2 + 1] as f64);
            sum_sq += m * m;
        }
        let rms = (sum_sq / (e - s) as f64).sqrt();
        if rms <= 1e-10 {
            (0.0, -120.0)
        } else {
            (rms, 20.0 * rms.log10())
        }
    }

    /// Whole-buffer mono RMS in dBFS.
    pub fn whole_rms_dbfs(&self) -> f64 {
        self.mono_rms_range(0, self.num_frames()).1
    }

    /// Measure acoustic activity over `[start_sec, end_sec)`.
    ///
    /// Returns `(rms_db, rms_lin, active_beat_ratio, max_beat_db, seam_score)`.
    pub fn segment_activity(
        &self,
        start_sec: f64,
        end_sec: f64,
        beat_dur_sec: f64,
        beat_threshold_db: f64,
    ) -> (f64, f64, f64, f64, f32) {
        let frames = self.num_frames();
        if frames == 0 || end_sec <= start_sec {
            return (-120.0, 0.0, 0.0, -120.0, 0.5);
        }
        let sr = self.sample_rate as f64;
        let s_frame = (start_sec.max(0.0) * sr).round() as usize;
        let e_frame = (end_sec.max(start_sec) * sr).round() as usize;
        let s = s_frame.min(frames);
        let e = e_frame.min(frames);
        if e <= s + 32 {
            return (-120.0, 0.0, 0.0, -120.0, 0.5);
        }

        let (rms_lin, rms_db) = self.mono_rms_range(s, e);

        let win = ((beat_dur_sec.max(0.2) * sr).round() as usize).max(512);
        let seg_len = e - s;
        let (active_ratio, max_beat_db) = if seg_len <= win {
            (if rms_db >= beat_threshold_db { 1.0 } else { 0.0 }, rms_db)
        } else {
            let n_wins = (seg_len / win).max(1);
            let mut active = 0usize;
            let mut best_db = -120.0_f64;
            for i in 0..n_wins {
                let ws = s + i * win;
                let we = (ws + win).min(e);
                let (_, db) = self.mono_rms_range(ws, we);
                if db >= beat_threshold_db {
                    active += 1;
                }
                if db > best_db {
                    best_db = db;
                }
            }
            (active as f64 / n_wins as f64, best_db)
        };

        // Lightweight RMS wrap continuity at loop boundary (80ms head vs 80ms tail)
        let seam_win = ((0.08 * sr).round() as usize).max(64).min(seg_len / 2).max(1);
        let (head_rms, _) = self.mono_rms_range(s, s + seam_win);
        let (tail_rms, _) = self.mono_rms_range(e.saturating_sub(seam_win), e);
        let seam = if head_rms.max(tail_rms) <= 1e-8 {
            0.85_f32
        } else {
            let ratio = (head_rms.min(tail_rms) + 1e-8) / (head_rms.max(tail_rms) + 1e-8);
            (0.45 + 0.55 * ratio).clamp(0.0, 1.0) as f32
        };

        (rms_db, rms_lin, active_ratio, max_beat_db, seam)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    path: PathBuf,
    file_len: u64,
    modified_ns: u128,
    offset_bits: u64,
}

fn normalize_offset_sec(offset_sec: f64) -> f64 {
    if offset_sec.is_finite() && offset_sec > 1e-9 {
        offset_sec
    } else {
        0.0
    }
}

fn cache_key_for(path: &Path, offset_sec: f64) -> Result<CacheKey> {
    let meta = std::fs::metadata(path)
        .with_context(|| format!("Failed to stat audio file {:?}", path))?;
    let modified_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let norm_offset = normalize_offset_sec(offset_sec);
    Ok(CacheKey {
        path: path.to_path_buf(),
        file_len: meta.len(),
        modified_ns,
        offset_bits: norm_offset.to_bits(),
    })
}

struct StrongEntry {
    buffer: Arc<StereoBuffer>,
    bytes: usize,
    last_used: u64,
}

struct CacheState {
    weak: HashMap<CacheKey, Weak<StereoBuffer>>,
    strong: HashMap<CacheKey, StrongEntry>,
    in_flight: HashSet<CacheKey>,
    strong_bytes: usize,
    tick: u64,
}

/// Thread-safe, single-flight, two-tier (Weak + bounded LRU Strong) decoded audio buffer cache.
///
/// Prevents redundant FLAC/WAV decoding when:
/// - Loading multiple loops from the same stem onto a Remix Deck (19 loops -> 4 decodes, not 19!)
/// - Clicking between loops in Prep Editor or Library Cue Preview (0ms cache hit!)
/// - Switching between Prep Editor and Performance view.
pub struct AudioBufferCache {
    state: Mutex<CacheState>,
    cond: Condvar,
    max_strong_bytes: usize,
}

impl Default for AudioBufferCache {
    fn default() -> Self {
        Self::with_max_bytes(DEFAULT_CACHE_MAX_BYTES)
    }
}

impl AudioBufferCache {
    pub fn with_max_bytes(max_strong_bytes: usize) -> Self {
        Self {
            state: Mutex::new(CacheState {
                weak: HashMap::new(),
                strong: HashMap::new(),
                in_flight: HashSet::new(),
                strong_bytes: 0,
                tick: 0,
            }),
            cond: Condvar::new(),
            max_strong_bytes,
        }
    }

    /// Return a cached `Arc<StereoBuffer>` or decode from disk (deduplicating concurrent requests).
    pub fn get_or_decode(&self, path: &Path) -> Result<Arc<StereoBuffer>> {
        self.get_or_decode_with_offset(path, 0.0)
    }

    /// Return a cached `Arc<StereoBuffer>` with a track-global start offset (for baked sample slices).
    pub fn get_or_decode_with_offset(
        &self,
        path: &Path,
        offset_sec: f64,
    ) -> Result<Arc<StereoBuffer>> {
        let norm_offset = normalize_offset_sec(offset_sec);
        let key = cache_key_for(path, norm_offset)?;

        loop {
            let mut guard = self.state.lock().unwrap();

            // 1. Fast path: strong LRU hit
            if let Some(entry) = guard.strong.get_mut(&key) {
                let buf = Arc::clone(&entry.buffer);
                guard.tick = guard.tick.wrapping_add(1);
                let now = guard.tick;
                if let Some(e) = guard.strong.get_mut(&key) {
                    e.last_used = now;
                }
                return Ok(buf);
            }

            // 2. Weak hit (still held by a loaded Remix Deck slot or active cue preview)
            if let Some(weak) = guard.weak.get(&key) {
                if let Some(buf) = weak.upgrade() {
                    self.insert_strong_locked(&mut guard, key, Arc::clone(&buf));
                    return Ok(buf);
                } else {
                    guard.weak.remove(&key);
                }
            }

            // 3. Single-flight: if another thread is already decoding this exact file, wait for it
            if guard.in_flight.contains(&key) {
                let _guard = self.cond.wait(guard).unwrap();
                continue;
            }

            // Claim the decode slot
            guard.in_flight.insert(key.clone());
            break;
        }

        // Decode off-lock so other threads / stems decode in parallel!
        let decoded = decode_audio_file_with_offset(path, norm_offset);

        let mut guard = self.state.lock().unwrap();
        guard.in_flight.remove(&key);
        match decoded {
            Ok(buf) => {
                guard.weak.insert(key.clone(), Arc::downgrade(&buf));
                self.insert_strong_locked(&mut guard, key, Arc::clone(&buf));
                self.cond.notify_all();
                Ok(buf)
            }
            Err(err) => {
                self.cond.notify_all();
                Err(err)
            }
        }
    }

    /// Check if `path` is already decoded and hot in RAM.
    pub fn is_cached(&self, path: &Path) -> bool {
        let Ok(key) = cache_key_for(path, 0.0) else {
            return false;
        };
        let guard = self.state.lock().unwrap();
        if guard.strong.contains_key(&key) {
            return true;
        }
        guard
            .weak
            .get(&key)
            .and_then(Weak::upgrade)
            .is_some()
    }

    /// Decode a set of unique audio files in parallel (up to 4 threads) to warm the cache.
    pub fn prefetch_parallel(&self, paths: &[PathBuf]) {
        let mut unique: Vec<PathBuf> = Vec::new();
        let mut seen = HashSet::new();
        for p in paths {
            if seen.insert(p.clone()) && !self.is_cached(p) {
                unique.push(p.clone());
            }
        }
        if unique.is_empty() {
            return;
        }
        if unique.len() == 1 {
            let _ = self.get_or_decode(&unique[0]);
            return;
        }
        std::thread::scope(|s| {
            for p in &unique {
                s.spawn(move || {
                    let _ = self.get_or_decode(p);
                });
            }
        });
    }

    fn insert_strong_locked(&self, guard: &mut CacheState, key: CacheKey, buf: Arc<StereoBuffer>) {
        let bytes = buf.approx_bytes();
        guard.tick = guard.tick.wrapping_add(1);
        let now = guard.tick;

        if let Some(old) = guard.strong.insert(
            key,
            StrongEntry {
                buffer: buf,
                bytes,
                last_used: now,
            },
        ) {
            guard.strong_bytes = guard.strong_bytes.saturating_sub(old.bytes);
        }
        guard.strong_bytes = guard.strong_bytes.saturating_add(bytes);

        // Evict least-recently-used entries if over byte budget (keep at least 4 stems so active track stays hot)
        while guard.strong_bytes > self.max_strong_bytes && guard.strong.len() > 4 {
            let oldest_key = guard
                .strong
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| k.clone());
            let Some(k) = oldest_key else {
                break;
            };
            if let Some(removed) = guard.strong.remove(&k) {
                guard.strong_bytes = guard.strong_bytes.saturating_sub(removed.bytes);
            }
        }

        // Periodically prune dead weak refs
        if guard.weak.len() > 64 {
            guard.weak.retain(|_, w| w.strong_count() > 0);
        }
    }
}

/// Decode WAV, FLAC, AIFF, MP3, or M4A/AAC into a pre-loaded RAM `Arc<StereoBuffer>`.
pub fn decode_audio_file(path: &Path) -> Result<Arc<StereoBuffer>> {
    decode_audio_file_with_offset(path, 0.0)
}

/// Decode an audio file into a pre-loaded RAM `Arc<StereoBuffer>` positioned at `offset_sec`
/// within the source track timeline (used for baked sample-slice clips).
pub fn decode_audio_file_with_offset(path: &Path, offset_sec: f64) -> Result<Arc<StereoBuffer>> {
    let probed = probe_format_with_compat(path)
        .with_context(|| format!("Failed to probe audio format for {:?}", path))?;

    let mut format = probed.format;
    let track = format
        .default_track()
        .ok_or_else(|| anyhow!("No default audio track found in {:?}", path))?;
    let track_id = track.id;
    let codec_params = track.codec_params.clone();
    let sample_rate = codec_params.sample_rate.unwrap_or(44100);

    let mut decoder = symphonia::default::get_codecs()
        .make(&codec_params, &DecoderOptions::default())
        .with_context(|| format!("Unsupported codec in {:?}", path))?;

    // Pre-allocate exact stereo sample vector when the container header reports n_frames
    // (avoids repeated 100MB+ reallocations & copies on full-length FLAC/WAV stems!).
    let initial_cap = codec_params
        .n_frames
        .map(|n| (n as usize).saturating_mul(2).min(44100 * 60 * 20 * 2))
        .unwrap_or(0);
    let mut interleaved_stereo: Vec<f32> = Vec::with_capacity(initial_cap);
    let mut sample_buf: Option<SampleBuffer<f32>> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(err) => return Err(err.into()),
        };

        if packet.track_id() != track_id {
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(err) => return Err(err.into()),
        };

        let spec = *decoded.spec();
        let channels = spec.channels.count();
        let frames = decoded.frames();
        if frames == 0 || channels == 0 {
            continue;
        }

        let sb = sample_buf
            .get_or_insert_with(|| SampleBuffer::<f32>::new(decoded.capacity() as u64, spec));
        if sb.capacity() < frames * channels {
            *sb = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        }
        sb.copy_interleaved_ref(decoded);
        let raw = sb.samples();

        if channels == 2 {
            // Fast path: already interleaved stereo — single bulk memcpy!
            interleaved_stereo.extend_from_slice(&raw[..frames * 2]);
        } else if channels == 1 {
            interleaved_stereo.reserve(frames * 2);
            for &s in &raw[..frames] {
                interleaved_stereo.push(s);
                interleaved_stereo.push(s);
            }
        } else {
            interleaved_stereo.reserve(frames * 2);
            for frame in raw[..frames * channels].chunks_exact(channels) {
                interleaved_stereo.push(frame[0]);
                interleaved_stereo.push(frame[1]);
            }
        }
    }

    let start_frame_offset = if offset_sec.is_finite() && offset_sec > 1e-9 {
        (offset_sec * sample_rate.max(1) as f64).round() as usize
    } else {
        0
    };
    Ok(Arc::new(StereoBuffer::with_offset(
        interleaved_stereo,
        sample_rate,
        start_frame_offset,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_wav_roundtrip_and_waveform_peaks() {
        let tmp = std::env::temp_dir().join("mashedup_decoder_test.wav");
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 44100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        {
            let mut w = hound::WavWriter::create(&tmp, spec).unwrap();
            for i in 0..4410 {
                let s = ((2.0 * std::f32::consts::PI * 440.0 * i as f32 / 44100.0).sin() * 16000.0)
                    as i16;
                w.write_sample(s).unwrap();
                w.write_sample(s).unwrap();
            }
            w.finalize().unwrap();
        }

        let cache = AudioBufferCache::default();
        let buf1 = cache.get_or_decode(&tmp).unwrap();
        let buf2 = cache.get_or_decode(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);

        assert!(Arc::ptr_eq(&buf1, &buf2), "Cache should return identical Arc without re-decoding");
        assert_eq!(buf1.sample_rate, 44100);
        assert_eq!(buf1.num_frames(), 4410);
        let peaks = buf1.waveform_peaks(10);
        assert_eq!(peaks.len(), 10);
        assert!(peaks.iter().all(|&p| p > 0.35 && p <= 0.6));
    }

    #[test]
    fn probes_and_decodes_legacy_flacenc_mismatched_min_block_size() {
        use flacenc::bitsink::ByteSink;
        use flacenc::component::BitRepr;
        use flacenc::error::Verify;

        // Reproduce the exact raw flacenc output with a trailing short block (5500 = 4096 + 1404)
        // where flacenc writes min_block_size=1404, max_block_size=4096, and fixed-blocksize frames.
        let total_frames = 5500usize;
        let mut pcm = Vec::with_capacity(total_frames * 2);
        for i in 0..total_frames {
            let s = ((2.0 * std::f32::consts::PI * 330.0 * i as f32 / 48000.0).sin() * 12000.0)
                as i32;
            pcm.push(s);
            pcm.push(-s);
        }
        let cfg = flacenc::config::Encoder::default().into_verified().unwrap();
        let src = flacenc::source::MemSource::from_samples(&pcm, 2, 16, 48000);
        let stream = flacenc::encode_with_fixed_block_size(&cfg, src, cfg.block_size).unwrap();
        let mut sink = ByteSink::new();
        stream.write(&mut sink).unwrap();

        let tmp = std::env::temp_dir().join("mashedup_legacy_flac_compat_test.flac");
        std::fs::write(&tmp, sink.as_slice()).unwrap();

        let probe = probe_audio_file(&tmp, false).unwrap();
        assert!((probe.duration_sec - (total_frames as f64 / 48000.0)).abs() < 0.01);

        let decoded = decode_audio_file(&tmp).unwrap();
        assert_eq!(decoded.sample_rate, 48000);
        assert_eq!(decoded.num_frames(), total_frames);

        let _ = std::fs::remove_file(&tmp);
    }
}
