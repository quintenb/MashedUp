//! Lock-free streaming Master WAV (24-bit PCM via `hound`) & FLAC (via `flacenc`) live set recorder.
//!
//! The CoreAudio callback pushes stereo `[f32; 2]` frames into an `rtrb` SPSC ring buffer
//! without locking or allocating; a dedicated background writer thread drains it cleanly to disk.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result};
use flacenc::bitsink::ByteSink;
use flacenc::component::BitRepr;
use flacenc::error::Verify;
use rtrb::{Consumer, Producer, RingBuffer};

use crate::types::RecorderFormat;

/// Audio-thread handle for pushing master stereo frames lock-free into the recorder.
pub struct RecorderTap {
    producer: Producer<[f32; 2]>,
    active: Arc<AtomicBool>,
}

impl RecorderTap {
    #[inline]
    pub fn push_frame(&mut self, l: f32, r: f32) {
        if self.active.load(Ordering::Relaxed) {
            let _ = self.producer.push([l, r]);
        }
    }
}

/// Controller-side handle for starting/stopping a lossless live set recording.
pub struct LiveSetRecorder {
    active: Arc<AtomicBool>,
    frames_written: Arc<AtomicU64>,
    sample_rate: u32,
    output_path: PathBuf,
    worker: Option<JoinHandle<Result<()>>>,
}

impl LiveSetRecorder {
    /// Start a new lock-free recording session. Returns `(LiveSetRecorder, RecorderTap)`.
    pub fn start(
        output_path: PathBuf,
        sample_rate: u32,
        format: RecorderFormat,
    ) -> Result<(Self, RecorderTap)> {
        if let Some(parent) = output_path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create recordings directory {:?}", parent))?;
        }

        // ~4 seconds of lock-free ring buffer headroom at 44.1 kHz
        let (producer, consumer) = RingBuffer::<[f32; 2]>::new(sample_rate as usize * 4);
        let active = Arc::new(AtomicBool::new(true));
        let frames_written = Arc::new(AtomicU64::new(0));

        let w_active = Arc::clone(&active);
        let w_frames = Arc::clone(&frames_written);
        let w_path = output_path.clone();

        let worker = thread::Builder::new()
            .name("mashedup-recorder".into())
            .spawn(move || {
                run_writer_thread(consumer, w_active, w_frames, &w_path, sample_rate, format)
            })
            .context("Failed to spawn recorder writer thread")?;

        let tap = RecorderTap {
            producer,
            active: Arc::clone(&active),
        };

        Ok((
            Self {
                active,
                frames_written,
                sample_rate,
                output_path,
                worker: Some(worker),
            },
            tap,
        ))
    }

    pub fn elapsed_sec(&self) -> f64 {
        self.frames_written.load(Ordering::Relaxed) as f64 / self.sample_rate.max(1) as f64
    }

    pub fn output_path(&self) -> &Path {
        &self.output_path
    }

    /// Stop recording, flush remaining buffered frames, finalize WAV/FLAC header, and return path.
    pub fn stop(mut self) -> Result<PathBuf> {
        self.active.store(false, Ordering::SeqCst);
        if let Some(handle) = self.worker.take() {
            handle
                .join()
                .map_err(|_| anyhow::anyhow!("Recorder thread panicked"))??;
        }
        Ok(self.output_path)
    }
}

fn run_writer_thread(
    mut consumer: Consumer<[f32; 2]>,
    active: Arc<AtomicBool>,
    frames_written: Arc<AtomicU64>,
    output_path: &Path,
    sample_rate: u32,
    format: RecorderFormat,
) -> Result<()> {
    match format {
        RecorderFormat::Wav => {
            let spec = hound::WavSpec {
                channels: 2,
                sample_rate,
                bits_per_sample: 24,
                sample_format: hound::SampleFormat::Int,
            };
            let mut writer = hound::WavWriter::create(output_path, spec)
                .with_context(|| format!("Failed to create WAV file {:?}", output_path))?;

            let scale = 8_388_607.0_f32; // 2^23 - 1
            loop {
                let mut drained = 0usize;
                while let Ok([l, r]) = consumer.pop() {
                    let li = (l.clamp(-1.0, 1.0) * scale).round() as i32;
                    let ri = (r.clamp(-1.0, 1.0) * scale).round() as i32;
                    writer.write_sample(li)?;
                    writer.write_sample(ri)?;
                    drained += 1;
                }
                if drained > 0 {
                    frames_written.fetch_add(drained as u64, Ordering::Relaxed);
                } else if !active.load(Ordering::Acquire) {
                    break;
                } else {
                    thread::sleep(Duration::from_millis(8));
                }
            }
            writer.finalize()?;
            Ok(())
        }
        RecorderFormat::Flac => {
            // Collect 16-bit interleaved PCM off the RT thread and encode with pure-Rust `flacenc`
            let mut pcm_i32: Vec<i32> = Vec::with_capacity(sample_rate as usize * 10 * 2);
            let scale = 32_767.0_f32;
            loop {
                let mut drained = 0usize;
                while let Ok([l, r]) = consumer.pop() {
                    pcm_i32.push((l.clamp(-1.0, 1.0) * scale).round() as i32);
                    pcm_i32.push((r.clamp(-1.0, 1.0) * scale).round() as i32);
                    drained += 1;
                }
                if drained > 0 {
                    frames_written.fetch_add(drained as u64, Ordering::Relaxed);
                } else if !active.load(Ordering::Acquire) {
                    break;
                } else {
                    thread::sleep(Duration::from_millis(8));
                }
            }

            if pcm_i32.is_empty() {
                pcm_i32.extend_from_slice(&[0, 0]);
            }

            encode_stereo_i32_flac(output_path, &pcm_i32, sample_rate)
        }
    }
}

/// Encode interleaved stereo `f32` PCM (`-1.0..=1.0`) to a standards-compliant 16-bit FLAC file.
pub fn encode_stereo_flac(
    output_path: &Path,
    interleaved_stereo: &[f32],
    sample_rate: u32,
) -> Result<()> {
    let scale = 32_767.0_f32;
    let mut pcm_i32: Vec<i32> = Vec::with_capacity(interleaved_stereo.len().max(2));
    for &s in interleaved_stereo {
        pcm_i32.push((s.clamp(-1.0, 1.0) * scale).round() as i32);
    }
    if pcm_i32.len() < 2 {
        pcm_i32.resize(2, 0);
    } else if pcm_i32.len() % 2 != 0 {
        pcm_i32.push(0);
    }
    encode_stereo_i32_flac(output_path, &pcm_i32, sample_rate)
}

fn encode_stereo_i32_flac(output_path: &Path, pcm_i32: &[i32], sample_rate: u32) -> Result<()> {
    let config = flacenc::config::Encoder::default()
        .into_verified()
        .map_err(|(_, e)| anyhow::anyhow!("FLAC encoder config error: {:?}", e))?;
    let source = flacenc::source::MemSource::from_samples(pcm_i32, 2, 16, sample_rate as usize);
    let flac_stream = flacenc::encode_with_fixed_block_size(&config, source, config.block_size)
        .map_err(|e| anyhow::anyhow!("FLAC encoding error: {:?}", e))?;
    let mut sink = ByteSink::new();
    flac_stream
        .write(&mut sink)
        .map_err(|e| anyhow::anyhow!("FLAC write error: {:?}", e))?;
    let mut flac_bytes = sink.as_slice().to_vec();
    // RFC 9639 §8.2: fixed-blocksize streams MUST report min_block_size == max_block_size
    // in STREAMINFO even when the final frame is shorter. `flacenc` writes the shorter
    // trailing frame length into min_block_size, which causes strict parsers (such as
    // Symphonia) to treat the stream as variable-blocksize and reject fixed-strategy frames.
    if flac_bytes.len() >= 12 && &flac_bytes[0..4] == b"fLaC" && (flac_bytes[4] & 0x7f) == 0 {
        flac_bytes[8] = flac_bytes[10];
        flac_bytes[9] = flac_bytes[11];
    }
    fs::write(output_path, &flac_bytes)
        .with_context(|| format!("Failed to write FLAC file {:?}", output_path))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_wav_and_flac_lock_free() {
        for (fmt, ext) in [(RecorderFormat::Wav, "wav"), (RecorderFormat::Flac, "flac")] {
            let path = std::env::temp_dir().join(format!("mashedup_rec_test.{ext}"));
            let (rec, mut tap) = LiveSetRecorder::start(path.clone(), 44100, fmt).unwrap();
            // Write > 4096 frames (non-multiple of FLAC block size 4096) to verify trailing
            // partial FLAC block produces a spec-compliant STREAMINFO decodable by Symphonia.
            let total_frames = 5500usize;
            for i in 0..total_frames {
                let s = (2.0 * std::f32::consts::PI * 220.0 * i as f32 / 44100.0).sin() * 0.4;
                tap.push_frame(s, -s);
            }
            thread::sleep(Duration::from_millis(30));
            assert!(rec.elapsed_sec() > 0.05);
            let out = rec.stop().unwrap();
            let meta = fs::metadata(&out).unwrap();
            assert!(meta.len() > 200, "Expected non-empty {ext} file");

            let probed = crate::decoder::probe_audio_file(&out, false).unwrap();
            assert!(
                probed.duration_sec > 0.10,
                "Expected valid probed duration for {ext}, got {}",
                probed.duration_sec
            );
            let decoded = crate::decoder::decode_audio_file(&out).unwrap();
            assert_eq!(decoded.num_frames(), total_frames);

            let _ = fs::remove_file(&out);
        }
    }
}
