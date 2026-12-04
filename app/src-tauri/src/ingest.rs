//! Background AI ingest queue bridging the Tauri app to the Phase 1 Python `ingest-worker`,
//! plus a 1-click musical demo track generator so users can immediately audition cross-song mashups.

use std::collections::{HashMap, VecDeque};
use std::f32::consts::PI;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use anyhow::{Context, Result};
use mashedup_audio_engine::engine::AudioEngine;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::db::{LibraryStore, LoopDto, SectionDto};
use crate::sample_clips;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestJobDto {
    pub id: String,
    pub file_path: String,
    pub file_name: String,
    pub status: String, // queued | processing | done | error
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrepareProgressEvent {
    pub track_id: String,
    pub file_path: String,
    pub stage: String, // starting | meta | separating | ready | error | cancelled
    pub message: String,
    pub ready_stems: Vec<String>,
    pub done: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DjayImportTrackResultDto {
    pub track_id: String,
    pub title: String,
    pub matched: bool,
    pub updated: bool,
    pub match_source: Option<String>,
    pub avg_bpm: Option<f64>,
    pub is_variable_bpm: bool,
    pub camelot_key: Option<String>,
    pub musical_key: Option<String>,
    pub num_beats: usize,
    pub had_manual_edits: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DjayImportSummaryDto {
    pub djay_db_found: bool,
    pub djay_metadata_found: bool,
    pub djay_metadata_count: usize,
    pub total_tracks: usize,
    pub matched: usize,
    pub updated: usize,
    pub skipped: usize,
    pub manual_edits_applied: usize,
    pub dry_run: bool,
    #[serde(default)]
    pub djay_files_synced: usize,
    pub details: Vec<DjayImportTrackResultDto>,
}

pub const AI_SELECTOR_SETTINGS_KEY: &str = "ai_sample_selector_v1";
pub const DEFAULT_OPENROUTER_MODEL: &str = "google/gemini-2.5-flash";

pub const STEM_SEPARATOR_SETTINGS_KEY: &str = "stem_separator_v1";
pub const DEFAULT_STEM_BACKEND: &str = "local";
pub const DEFAULT_LALALAI_SPLITTER: &str = "andromeda";
pub const DEFAULT_LALALAI_EXTRACTION_LEVEL: &str = "deep_extraction";
pub const DEFAULT_MUSICAI_WORKFLOW: &str = "";

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StemSeparatorSettingsStored {
    #[serde(default = "default_stem_backend")]
    pub backend: String,
    #[serde(default = "default_true")]
    pub local_apollo_restore: bool,
    #[serde(default = "default_true")]
    pub instant_deck_split: bool,
    #[serde(default = "default_true")]
    pub instant_deck_fast_mlx: bool,
    #[serde(default)]
    pub lalalai_api_key: String,
    #[serde(default = "default_lalalai_splitter")]
    pub lalalai_splitter: String,
    #[serde(default = "default_lalalai_extraction_level")]
    pub lalalai_extraction_level: String,
    #[serde(default)]
    pub lalalai_dereverb: bool,
    #[serde(default)]
    pub musicai_api_key: String,
    #[serde(default)]
    pub musicai_workflow: String,
}

fn default_stem_backend() -> String {
    DEFAULT_STEM_BACKEND.to_string()
}

fn default_lalalai_splitter() -> String {
    DEFAULT_LALALAI_SPLITTER.to_string()
}

fn default_lalalai_extraction_level() -> String {
    DEFAULT_LALALAI_EXTRACTION_LEVEL.to_string()
}

impl Default for StemSeparatorSettingsStored {
    fn default() -> Self {
        Self {
            backend: DEFAULT_STEM_BACKEND.to_string(),
            local_apollo_restore: true,
            instant_deck_split: true,
            instant_deck_fast_mlx: true,
            lalalai_api_key: String::new(),
            lalalai_splitter: DEFAULT_LALALAI_SPLITTER.to_string(),
            lalalai_extraction_level: DEFAULT_LALALAI_EXTRACTION_LEVEL.to_string(),
            lalalai_dereverb: false,
            musicai_api_key: String::new(),
            musicai_workflow: DEFAULT_MUSICAI_WORKFLOW.to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StemSeparatorSettingsDto {
    pub backend: String,
    pub local_apollo_restore: bool,
    pub instant_deck_split: bool,
    pub instant_deck_fast_mlx: bool,
    pub lalalai_api_key: String,
    pub lalalai_splitter: String,
    pub lalalai_extraction_level: String,
    pub lalalai_dereverb: bool,
    pub env_key_present: bool,
    pub musicai_api_key: String,
    pub musicai_workflow: String,
    pub musicai_env_key_present: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StemSeparatorSettingsInput {
    pub backend: String,
    #[serde(default = "default_true")]
    pub local_apollo_restore: bool,
    #[serde(default = "default_true")]
    pub instant_deck_split: bool,
    #[serde(default = "default_true")]
    pub instant_deck_fast_mlx: bool,
    #[serde(default)]
    pub lalalai_api_key: String,
    #[serde(default = "default_lalalai_splitter")]
    pub lalalai_splitter: String,
    #[serde(default = "default_lalalai_extraction_level")]
    pub lalalai_extraction_level: String,
    #[serde(default)]
    pub lalalai_dereverb: bool,
    #[serde(default)]
    pub musicai_api_key: String,
    #[serde(default)]
    pub musicai_workflow: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LalalAiTestResultDto {
    pub ok: bool,
    #[serde(default)]
    pub minutes_left: Option<f64>,
    #[serde(default)]
    pub estimated_tracks_3min: Option<u32>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MusicAiWorkflowDto {
    pub slug: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MusicAiTestResultDto {
    pub ok: bool,
    #[serde(default)]
    pub application_name: Option<String>,
    #[serde(default)]
    pub workflow: String,
    #[serde(default)]
    pub workflow_found: bool,
    #[serde(default)]
    pub available_workflows: Vec<MusicAiWorkflowDto>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiSelectorSettingsStored {
    pub enabled: bool,
    pub api_key: String,
    pub model: String,
    pub update_sections: bool,
}

impl Default for AiSelectorSettingsStored {
    fn default() -> Self {
        Self {
            enabled: true,
            api_key: String::new(),
            model: DEFAULT_OPENROUTER_MODEL.to_string(),
            update_sections: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiSelectorSettingsDto {
    pub enabled: bool,
    pub api_key: String,
    pub model: String,
    pub update_sections: bool,
    pub env_key_present: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiSelectorSettingsInput {
    pub enabled: bool,
    pub api_key: String,
    pub model: String,
    pub update_sections: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenRouterTestResultDto {
    pub ok: bool,
    pub model: String,
    pub supports_audio: bool,
    #[serde(default)]
    pub key_label: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReselectTrackResultDto {
    pub track_id: String,
    pub title: String,
    pub backend: String,
    pub loop_count: usize,
    pub sections_updated: usize,
    #[serde(default)]
    pub stem_counts: HashMap<String, usize>,
    #[serde(default)]
    pub fallback_reason: Option<String>,
}

const PERSISTENT_WORKER_IDLE_TIMEOUT_SEC: u64 = 180;

struct WorkerStderrState {
    current_stage: String,
    recent_stderr: String,
    on_progress: Option<Box<dyn FnMut(&str) + Send>>,
}

struct PersistentWorker {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stderr_state: Arc<Mutex<WorkerStderrState>>,
}

fn missing_worker_error(worker_bin: &Path, is_bundled: bool) -> anyhow::Error {
    if is_bundled {
        anyhow::anyhow!(
            "AI Ingest Engine is not installed yet. Click \"Set Up AI Engine\" in the top banner or Settings → Stem Separation to install it."
        )
    } else {
        anyhow::anyhow!(
            "Python ingest worker not found at {:?}. Run `uv pip install -e .` inside `ingest-worker/` (or click \"Set Up AI Engine\" in Settings → Stem Separation).",
            worker_bin
        )
    }
}

impl PersistentWorker {
    fn spawn(worker_bin: &Path, is_bundled: bool) -> Result<Self> {
        if !worker_bin.is_file() {
            return Err(missing_worker_error(worker_bin, is_bundled));
        }

        let mut child = Command::new(worker_bin)
            .arg("worker")
            .arg("--idle-timeout")
            .arg(PERSISTENT_WORKER_IDLE_TIMEOUT_SEC.to_string())
            .arg("--parent-pid")
            .arg(std::process::id().to_string())
            .env("PATH", crate::runtime::augmented_path_env(Some(worker_bin)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("Failed to launch persistent mashedup-ingest worker")?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("Persistent worker stdin unavailable"))?;
        let stdout = BufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(|| anyhow::anyhow!("Persistent worker stdout unavailable"))?,
        );
        let stderr_state = Arc::new(Mutex::new(WorkerStderrState {
            current_stage: String::from("Starting warm AI worker..."),
            recent_stderr: String::new(),
            on_progress: None,
        }));

        if let Some(stderr) = child.stderr.take() {
            let st_err = Arc::clone(&stderr_state);
            thread::Builder::new()
                .name("mashedup-worker-stderr".into())
                .spawn(move || {
                    let mut reader = BufReader::new(stderr);
                    let mut buf = [0u8; 512];
                    let mut pending = String::new();
                    let mut last_emit = Instant::now();

                    while let Ok(n) = reader.read(&mut buf) {
                        if n == 0 {
                            break;
                        }
                        let chunk = String::from_utf8_lossy(&buf[..n]);
                        {
                            let mut st = st_err.lock().unwrap();
                            st.recent_stderr.push_str(&chunk);
                            if st.recent_stderr.len() > 16_384 {
                                let drop_len = st.recent_stderr.len() - 16_384;
                                st.recent_stderr.drain(..drop_len);
                            }
                        }
                        pending.push_str(&chunk);

                        while let Some(pos) = pending.find(['\r', '\n']) {
                            let line = pending[..pos].trim().to_string();
                            pending.drain(..=pos);
                            if let Some(pct_summary) = parse_tqdm_progress(&line) {
                                if last_emit.elapsed().as_millis() >= 600 {
                                    let mut st = st_err.lock().unwrap();
                                    let msg = format!("{} ({pct_summary})", st.current_stage);
                                    if let Some(cb) = st.on_progress.as_mut() {
                                        cb(&msg);
                                    }
                                    last_emit = Instant::now();
                                }
                            }
                        }
                    }
                })
                .ok();
        }

        let mut worker = Self {
            child,
            stdin,
            stdout,
            stderr_state,
        };

        // Wait for initial `{"type":"ready"}` handshake line
        let mut line = String::new();
        let n = worker.stdout.read_line(&mut line)?;
        if n == 0 {
            let stderr = worker.stderr_state.lock().unwrap().recent_stderr.clone();
            anyhow::bail!(
                "Persistent worker exited during startup: {}",
                extract_stderr_summary(&stderr)
            );
        }
        let msg: serde_json::Value = serde_json::from_str(line.trim())
            .context("Invalid handshake JSON from persistent worker")?;
        if msg.get("type").and_then(|v| v.as_str()) != Some("ready") {
            anyhow::bail!("Unexpected handshake from persistent worker: {}", line.trim());
        }
        Ok(worker)
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    #[allow(clippy::too_many_arguments)]
    fn run_analyze(
        &mut self,
        audio_path: &str,
        db_path: &Path,
        stems_dir: &Path,
        reports_dir: &Path,
        force_stems: bool,
        backend_override: Option<&str>,
        quick_mode: bool,
        on_line: impl FnMut(&str) + Send + 'static,
    ) -> Result<()> {
        self.run_analyze_streaming(
            audio_path,
            db_path,
            stems_dir,
            reports_dir,
            force_stems,
            backend_override,
            quick_mode,
            true,
            on_line,
            |_| {},
            || {},
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn run_analyze_streaming(
        &mut self,
        audio_path: &str,
        db_path: &Path,
        stems_dir: &Path,
        reports_dir: &Path,
        force_stems: bool,
        backend_override: Option<&str>,
        quick_mode: bool,
        skip_loops: bool,
        on_line: impl FnMut(&str) + Send + 'static,
        mut on_stem_ready: impl FnMut(&str),
        mut on_meta_ready: impl FnMut(),
    ) -> Result<()> {
        {
            let mut st = self.stderr_state.lock().unwrap();
            st.recent_stderr.clear();
            st.current_stage = String::from("Running AI stem separation...");
            st.on_progress = Some(Box::new(on_line));
        }

        let req = serde_json::json!({
            "cmd": "analyze",
            "audio_path": audio_path,
            "db_path": db_path.to_string_lossy(),
            "cache_dir": stems_dir.to_string_lossy(),
            "report_dir": reports_dir.to_string_lossy(),
            "force_stems": force_stems,
            "backend_override": backend_override,
            "quick_mode": quick_mode,
            "skip_loops": skip_loops,
            "no_report": true,
        });
        let write_res = writeln!(self.stdin, "{req}").and_then(|_| self.stdin.flush());
        if let Err(err) = write_res {
            self.stderr_state.lock().unwrap().on_progress = None;
            return Err(err.into());
        }

        let mut line = String::new();
        loop {
            line.clear();
            let n = match self.stdout.read_line(&mut line) {
                Ok(n) => n,
                Err(err) => {
                    self.stderr_state.lock().unwrap().on_progress = None;
                    return Err(err.into());
                }
            };
            if n == 0 {
                let mut st = self.stderr_state.lock().unwrap();
                st.on_progress = None;
                let summary = extract_stderr_summary(&st.recent_stderr);
                anyhow::bail!("Persistent worker exited unexpectedly: {summary}");
            }
            let Ok(frame) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
                continue;
            };
            match frame.get("type").and_then(|v| v.as_str()) {
                Some("progress") => {
                    if let Some(msg) = frame.get("message").and_then(|v| v.as_str()) {
                        let trimmed = msg.trim();
                        if !trimmed.is_empty() {
                            let mut st = self.stderr_state.lock().unwrap();
                            st.current_stage = trimmed.to_string();
                            if let Some(cb) = st.on_progress.as_mut() {
                                cb(trimmed);
                            }
                        }
                    }
                }
                Some("stem_ready") => {
                    if let Some(stem) = frame.get("stem").and_then(|v| v.as_str()) {
                        on_stem_ready(stem);
                    }
                }
                Some("meta_ready") => {
                    on_meta_ready();
                }
                Some("done") => {
                    self.stderr_state.lock().unwrap().on_progress = None;
                    return Ok(());
                }
                Some("error") => {
                    self.stderr_state.lock().unwrap().on_progress = None;
                    let msg = frame
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Ingest failed");
                    anyhow::bail!("{msg}");
                }
                _ => {}
            }
        }
    }
}

impl Drop for PersistentWorker {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, "{{\"cmd\":\"shutdown\"}}");
        let _ = self.stdin.flush();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct PendingIngestItem {
    job_idx: usize,
    force_stems: bool,
    backend_override: Option<String>,
    quick_mode: bool,
}

struct QueueState {
    jobs: Vec<IngestJobDto>,
    pending: VecDeque<PendingIngestItem>,
    running: bool,
}

pub struct IngestManager {
    state: Arc<Mutex<QueueState>>,
    persistent_worker: Arc<Mutex<Option<PersistentWorker>>>,
    prepare_gen: Arc<AtomicU64>,
    active_prepare_pid: Arc<Mutex<Option<u32>>>,
    worker_bin: PathBuf,
    is_bundled: bool,
    db_path: PathBuf,
    stems_cache_dir: PathBuf,
    sample_clips_dir: PathBuf,
    reports_dir: PathBuf,
    store: Arc<LibraryStore>,
    engine: Arc<AudioEngine>,
}

impl IngestManager {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        worker_bin: PathBuf,
        is_bundled: bool,
        db_path: PathBuf,
        stems_cache_dir: PathBuf,
        sample_clips_dir: PathBuf,
        reports_dir: PathBuf,
        store: Arc<LibraryStore>,
        engine: Arc<AudioEngine>,
    ) -> Self {
        Self {
            state: Arc::new(Mutex::new(QueueState {
                jobs: Vec::new(),
                pending: VecDeque::new(),
                running: false,
            })),
            persistent_worker: Arc::new(Mutex::new(None)),
            prepare_gen: Arc::new(AtomicU64::new(0)),
            active_prepare_pid: Arc::new(Mutex::new(None)),
            worker_bin,
            is_bundled,
            db_path,
            stems_cache_dir,
            sample_clips_dir,
            reports_dir,
            store,
            engine,
        }
    }

    /// Shut down any warm persistent Python worker (e.g., before reinstalling/updating the venv).
    pub fn shutdown_persistent_worker(&self) {
        self.cancel_prepare();
        if let Ok(mut guard) = self.persistent_worker.lock() {
            *guard = None;
        }
    }

    /// Cancel any in-flight Prepare Mode stem separation immediately (so switching songs never wastes GPU/CPU).
    pub fn cancel_prepare(&self) {
        self.prepare_gen.fetch_add(1, Ordering::SeqCst);
        let pid_opt = self.active_prepare_pid.lock().unwrap().take();
        if let Some(pid) = pid_opt {
            let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
        }
    }

    /// Start fast, cancellable Prepare Mode BPM/Key + quick MLX stem separation (no automatic samples!).
    /// Streams `mashedup://prepare-progress` events as metadata & individual stems complete.
    pub fn start_prepare(
        &self,
        track_id: String,
        file_path: String,
        force_stems: bool,
        backend_override: Option<String>,
        app: AppHandle,
    ) {
        // Cancel any previous in-flight prepare separation immediately
        self.cancel_prepare();
        let gen = self.prepare_gen.fetch_add(1, Ordering::SeqCst) + 1;

        let prepare_gen = Arc::clone(&self.prepare_gen);
        let active_prepare_pid = Arc::clone(&self.active_prepare_pid);
        let persistent_worker = Arc::clone(&self.persistent_worker);
        let worker_bin = self.worker_bin.clone();
        let is_bundled = self.is_bundled;
        let db_path = self.db_path.clone();
        let stems_dir = self.stems_cache_dir.clone();
        let sample_clips_dir = self.sample_clips_dir.clone();
        let reports_dir = self.reports_dir.clone();
        let store = Arc::clone(&self.store);
        let engine = Arc::clone(&self.engine);

        let backend = backend_override
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "local_mlx_fast".to_string());

        let _ = app.emit(
            "mashedup://prepare-progress",
            PrepareProgressEvent {
                track_id: track_id.clone(),
                file_path: file_path.clone(),
                stage: "starting".into(),
                message: if force_stems && backend != "local_mlx_fast" {
                    format!("Upgrading stems ({backend})...")
                } else {
                    "Detecting BPM/Key & separating 3 stems...".into()
                },
                ready_stems: Vec::new(),
                done: false,
                error: None,
            },
        );

        thread::Builder::new()
            .name("mashedup-prepare-worker".into())
            .spawn(move || {
                if prepare_gen.load(Ordering::SeqCst) != gen {
                    return;
                }

                let mut guard = persistent_worker.lock().unwrap();
                if prepare_gen.load(Ordering::SeqCst) != gen {
                    return;
                }

                let alive = guard.as_mut().map(|w| w.is_alive()).unwrap_or(false);
                if !alive {
                    *guard = None;
                    match PersistentWorker::spawn(&worker_bin, is_bundled) {
                        Ok(w) => *guard = Some(w),
                        Err(err) => {
                            if prepare_gen.load(Ordering::SeqCst) == gen {
                                let _ = app.emit(
                                    "mashedup://prepare-progress",
                                    PrepareProgressEvent {
                                        track_id,
                                        file_path,
                                        stage: "error".into(),
                                        message: format!("{err}"),
                                        ready_stems: Vec::new(),
                                        done: true,
                                        error: Some(format!("{err}")),
                                    },
                                );
                            }
                            return;
                        }
                    }
                }

                // Re-check generation after potentially slow worker spawn so rapid track
                // switching never wastes a full separation on an abandoned song.
                if prepare_gen.load(Ordering::SeqCst) != gen {
                    return;
                }

                let pid = guard.as_ref().map(|w| w.pid());
                *active_prepare_pid.lock().unwrap() = pid;

                let ready_stems = Arc::new(Mutex::new(Vec::<String>::new()));

                let gen_p = Arc::clone(&prepare_gen);
                let app_p = app.clone();
                let tid_p = track_id.clone();
                let fp_p = file_path.clone();
                let rs_p = Arc::clone(&ready_stems);
                let on_progress = move |msg: &str| {
                    if gen_p.load(Ordering::SeqCst) != gen {
                        return;
                    }
                    let rs = rs_p.lock().unwrap().clone();
                    let _ = app_p.emit(
                        "mashedup://prepare-progress",
                        PrepareProgressEvent {
                            track_id: tid_p.clone(),
                            file_path: fp_p.clone(),
                            stage: "separating".into(),
                            message: msg.to_string(),
                            ready_stems: rs,
                            done: false,
                            error: None,
                        },
                    );
                };

                let gen_s = Arc::clone(&prepare_gen);
                let app_s = app.clone();
                let tid_s = track_id.clone();
                let fp_s = file_path.clone();
                let rs_s = Arc::clone(&ready_stems);
                let on_stem = move |stem: &str| {
                    if gen_s.load(Ordering::SeqCst) != gen {
                        return;
                    }
                    let rs = {
                        let mut lock = rs_s.lock().unwrap();
                        if !lock.iter().any(|s| s == stem) {
                            lock.push(stem.to_string());
                        }
                        lock.clone()
                    };
                    let _ = app_s.emit(
                        "mashedup://prepare-progress",
                        PrepareProgressEvent {
                            track_id: tid_s.clone(),
                            file_path: fp_s.clone(),
                            stage: "separating".into(),
                            message: format!("Stem ready: {stem}"),
                            ready_stems: rs,
                            done: false,
                            error: None,
                        },
                    );
                };

                let gen_m = Arc::clone(&prepare_gen);
                let app_m = app.clone();
                let tid_m = track_id.clone();
                let fp_m = file_path.clone();
                let rs_m = Arc::clone(&ready_stems);
                let on_meta = move || {
                    if gen_m.load(Ordering::SeqCst) != gen {
                        return;
                    }
                    let rs = rs_m.lock().unwrap().clone();
                    let _ = app_m.emit(
                        "mashedup://prepare-progress",
                        PrepareProgressEvent {
                            track_id: tid_m.clone(),
                            file_path: fp_m.clone(),
                            stage: "meta".into(),
                            message: "BPM & Key detected — separating stems...".into(),
                            ready_stems: rs,
                            done: false,
                            error: None,
                        },
                    );
                    let _ = app_m.emit("mashedup://library-updated", true);
                };

                let res = guard.as_mut().unwrap().run_analyze_streaming(
                    &file_path,
                    &db_path,
                    &stems_dir,
                    &reports_dir,
                    force_stems,
                    Some(&backend),
                    true,
                    true,
                    on_progress,
                    on_stem,
                    on_meta,
                );

                *active_prepare_pid.lock().unwrap() = None;

                if res.is_err() {
                    *guard = None;
                }
                drop(guard);

                // If superseded/cancelled by another song click, stay silent!
                if prepare_gen.load(Ordering::SeqCst) != gen {
                    return;
                }

                match res {
                    Ok(()) => {
                        let cache = engine.buffer_cache();
                        let _ = sample_clips::bake_track_clips(
                            &store,
                            &cache,
                            &sample_clips_dir,
                            &stems_dir,
                            &track_id,
                            force_stems,
                        );
                        if force_stems {
                            if let Ok(metas) = store.get_track_loop_metas(&track_id) {
                                for meta in metas {
                                    let _ = engine.refresh_loop_if_loaded(meta);
                                }
                            }
                        }
                        let tid_keep = track_id.clone();
                        let _ = app.emit(
                            "mashedup://prepare-progress",
                            PrepareProgressEvent {
                                track_id,
                                file_path,
                                stage: "ready".into(),
                                message: "Stems & beatgrid ready".into(),
                                ready_stems: vec![
                                    "drums".into(),
                                    "instrumental".into(),
                                    "vocals".into(),
                                ],
                                done: true,
                                error: None,
                            },
                        );
                        let _ = app.emit("mashedup://library-updated", true);

                        // Prune ephemeral full-song Prep cache in the background while keeping `tid_keep`
                        let store_p = Arc::clone(&store);
                        let engine_p = Arc::clone(&engine);
                        let stems_p = stems_dir.clone();
                        let clips_p = sample_clips_dir.clone();
                        let app_p = app.clone();
                        thread::Builder::new()
                            .name("mashedup-prep-prune".into())
                            .spawn(move || {
                                let mut keep = std::collections::HashSet::new();
                                keep.insert(tid_keep);
                                let c = engine_p.buffer_cache();
                                if let Ok(rep) = sample_clips::prune_ephemeral_stems_cache(
                                    &store_p,
                                    &c,
                                    &stems_p,
                                    &clips_p,
                                    &keep,
                                    sample_clips::EPHEMERAL_STEMS_MAX_TRACKS,
                                ) {
                                    if rep.tracks_pruned > 0 {
                                        let _ = app_p.emit("mashedup://library-updated", true);
                                    }
                                }
                            })
                            .ok();
                    }
                    Err(err) => {
                        let _ = app.emit(
                            "mashedup://prepare-progress",
                            PrepareProgressEvent {
                                track_id,
                                file_path,
                                stage: "error".into(),
                                message: format!("{err}"),
                                ready_stems: ready_stems.lock().unwrap().clone(),
                                done: true,
                                error: Some(format!("{err}")),
                            },
                        );
                    }
                }
            })
            .ok();
    }

    pub fn list_jobs(&self) -> Vec<IngestJobDto> {
        self.state.lock().unwrap().jobs.clone()
    }

    /// Import beatgrids (+ manual grid edits, BPM & optionally Key) from Algoriddim djay Pro.
    pub fn import_djay_beatgrids(
        &self,
        track_id: Option<&str>,
        import_key: bool,
    ) -> Result<DjayImportSummaryDto> {
        if !self.worker_bin.is_file() {
            return Err(missing_worker_error(&self.worker_bin, self.is_bundled));
        }

        let mut cmd = Command::new(&self.worker_bin);
        cmd.env("PATH", crate::runtime::augmented_path_env(Some(&self.worker_bin)));
        cmd.arg("import-djay")
            .arg("--db")
            .arg(&self.db_path)
            .arg("--json");

        if let Some(tid) = track_id {
            cmd.arg("--track-id").arg(tid);
        }
        if !import_key {
            cmd.arg("--no-key");
        }

        let output = cmd
            .output()
            .context("Failed to launch mashedup-ingest import-djay")?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            anyhow::bail!("djay import failed ({}): {}", output.status, stderr.trim());
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let summary: DjayImportSummaryDto = serde_json::from_str(stdout.trim())
            .context("Failed to parse JSON output from mashedup-ingest import-djay")?;
        Ok(summary)
    }

    /// Test OpenRouter API key & verify audio-input capability for the selected model.
    pub fn test_openrouter(
        &self,
        api_key: &str,
        model: &str,
    ) -> Result<OpenRouterTestResultDto> {
        if !self.worker_bin.is_file() {
            return Err(missing_worker_error(&self.worker_bin, self.is_bundled));
        }

        let mut cmd = Command::new(&self.worker_bin);
        cmd.env("PATH", crate::runtime::augmented_path_env(Some(&self.worker_bin)));
        cmd.arg("test-openrouter")
            .arg("--db")
            .arg(&self.db_path)
            .arg("--model")
            .arg(model)
            .arg("--json");

        if !api_key.trim().is_empty() {
            cmd.env("OPENROUTER_API_KEY", api_key.trim());
        }

        let output = cmd
            .output()
            .context("Failed to launch mashedup-ingest test-openrouter")?;

        let stdout = String::from_utf8_lossy(&output.stdout);
        if let Ok(parsed) = serde_json::from_str::<OpenRouterTestResultDto>(stdout.trim()) {
            return Ok(parsed);
        }

        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!(
            "OpenRouter test failed ({}): {}",
            output.status,
            stderr.trim()
        );
    }

    /// Test LALAL.AI license key & query remaining processing minutes.
    pub fn test_lalalai(&self, api_key: &str) -> Result<LalalAiTestResultDto> {
        if !self.worker_bin.is_file() {
            return Err(missing_worker_error(&self.worker_bin, self.is_bundled));
        }

        let mut cmd = Command::new(&self.worker_bin);
        cmd.env("PATH", crate::runtime::augmented_path_env(Some(&self.worker_bin)));
        cmd.arg("test-lalalai")
            .arg("--db")
            .arg(&self.db_path)
            .arg("--json");

        if !api_key.trim().is_empty() {
            cmd.env("LALALAI_API_KEY", api_key.trim());
        }

        let output = cmd
            .output()
            .context("Failed to launch mashedup-ingest test-lalalai")?;

        let stdout = String::from_utf8_lossy(&output.stdout);
        if let Ok(parsed) = serde_json::from_str::<LalalAiTestResultDto>(stdout.trim()) {
            return Ok(parsed);
        }

        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!(
            "LALAL.AI test failed ({}): {}",
            output.status,
            stderr.trim()
        );
    }

    /// Test Music.ai API key & list available stem separation workflows.
    pub fn test_musicai(&self, api_key: &str, workflow: &str) -> Result<MusicAiTestResultDto> {
        if !self.worker_bin.is_file() {
            return Err(missing_worker_error(&self.worker_bin, self.is_bundled));
        }

        let mut cmd = Command::new(&self.worker_bin);
        cmd.env("PATH", crate::runtime::augmented_path_env(Some(&self.worker_bin)));
        cmd.arg("test-musicai")
            .arg("--db")
            .arg(&self.db_path)
            .arg("--workflow")
            .arg(workflow.trim())
            .arg("--json");

        if !api_key.trim().is_empty() {
            cmd.env("MUSICAI_API_KEY", api_key.trim());
        }

        let output = cmd
            .output()
            .context("Failed to launch mashedup-ingest test-musicai")?;

        let stdout = String::from_utf8_lossy(&output.stdout);
        if let Ok(parsed) = serde_json::from_str::<MusicAiTestResultDto>(stdout.trim()) {
            return Ok(parsed);
        }

        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!(
            "Music.ai test failed ({}): {}",
            output.status,
            stderr.trim()
        );
    }

    /// Fast loop-only re-selection for an already-analyzed track (skips stem separation!).
    pub fn reselect_track_loops(
        &self,
        track_id: &str,
        use_ai: bool,
        replace_pinned: bool,
        model_override: Option<&str>,
    ) -> Result<ReselectTrackResultDto> {
        if !self.worker_bin.is_file() {
            return Err(missing_worker_error(&self.worker_bin, self.is_bundled));
        }

        let mut cmd = Command::new(&self.worker_bin);
        cmd.env("PATH", crate::runtime::augmented_path_env(Some(&self.worker_bin)));
        cmd.arg("reselect")
            .arg(track_id)
            .arg("--db")
            .arg(&self.db_path)
            .arg(if use_ai { "--ai" } else { "--heuristic" })
            .arg("--json");

        if replace_pinned {
            cmd.arg("--replace-pinned");
        }
        if let Some(m) = model_override.filter(|s| !s.trim().is_empty()) {
            cmd.arg("--openrouter-model").arg(m.trim());
        }

        let output = cmd
            .output()
            .context("Failed to launch mashedup-ingest reselect")?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let summary = extract_stderr_summary(&stderr);
            anyhow::bail!("{summary}");
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let result: ReselectTrackResultDto = serde_json::from_str(stdout.trim())
            .context("Failed to parse JSON output from mashedup-ingest reselect")?;
        Ok(result)
    }

    /// Enqueue one or more audio files (or folders containing audio files) for background AI ingest.
    pub fn enqueue(
        &self,
        paths: Vec<String>,
        force_stems: bool,
        app: AppHandle,
    ) -> Vec<IngestJobDto> {
        self.enqueue_with_options(paths, force_stems, None, false, app)
    }

    /// Enqueue audio files with optional per-job backend override (e.g. Studio upgrade / MLX Fast)
    /// and `quick_mode` (fast Drop-and-Play deck split).
    pub fn enqueue_with_options(
        &self,
        paths: Vec<String>,
        force_stems: bool,
        backend_override: Option<String>,
        quick_mode: bool,
        app: AppHandle,
    ) -> Vec<IngestJobDto> {
        let expanded = expand_audio_paths(&paths);
        let mut added = Vec::new();
        let should_spawn;
        let cleaned_override = backend_override
            .map(|b| b.trim().to_ascii_lowercase())
            .filter(|b| !b.is_empty());

        {
            let mut st = self.state.lock().unwrap();
            for p in expanded {
                let idx = st.jobs.len();
                let fname = p
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| p.to_string_lossy().to_string());
                let job = IngestJobDto {
                    id: format!("job_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                    file_path: p.to_string_lossy().to_string(),
                    file_name: fname,
                    status: "queued".into(),
                    message: if quick_mode {
                        "Queued for fast MLX Drop-and-Play deck split...".into()
                    } else if cleaned_override.as_deref() == Some("local") && force_stems {
                        "Queued for Studio RoFormer stem upgrade...".into()
                    } else if force_stems {
                        "Waiting in queue for fresh AI stem re-separation...".into()
                    } else {
                        "Waiting in background AI ingest queue...".into()
                    },
                };
                st.jobs.push(job.clone());
                st.pending.push_back(PendingIngestItem {
                    job_idx: idx,
                    force_stems,
                    backend_override: cleaned_override.clone(),
                    quick_mode,
                });
                added.push(job);
            }
            should_spawn = !st.running && !st.pending.is_empty();
            if should_spawn {
                st.running = true;
            }
        }

        let _ = app.emit("mashedup://ingest-update", self.list_jobs());

        if should_spawn {
            let state = Arc::clone(&self.state);
            let persistent_worker = Arc::clone(&self.persistent_worker);
            let worker_bin = self.worker_bin.clone();
            let is_bundled = self.is_bundled;
            let db_path = self.db_path.clone();
            let stems_dir = self.stems_cache_dir.clone();
            let sample_clips_dir = self.sample_clips_dir.clone();
            let reports_dir = self.reports_dir.clone();
            let store = Arc::clone(&self.store);
            let engine = Arc::clone(&self.engine);

            thread::Builder::new()
                .name("mashedup-ingest-worker".into())
                .spawn(move || {
                    loop {
                        let next_item = {
                            let mut st = state.lock().unwrap();
                            match st.pending.pop_front() {
                                Some(item) => {
                                    st.jobs[item.job_idx].status = "processing".into();
                                    st.jobs[item.job_idx].message = if item.quick_mode {
                                        "Splitting 3 stems for instant deck playback...".into()
                                    } else {
                                        "Starting AI stem separation, beatgrid, key & smart loop extraction..."
                                            .into()
                                    };
                                    let file_path = st.jobs[item.job_idx].file_path.clone();
                                    Some((item, file_path))
                                }
                                None => {
                                    st.running = false;
                                    None
                                }
                            }
                        };

                        let Some((item, file_path)) = next_item else {
                            let _ = app.emit("mashedup://ingest-update", state.lock().unwrap().jobs.clone());
                            break;
                        };
                        let job_idx = item.job_idx;

                        let _ = app.emit("mashedup://ingest-update", state.lock().unwrap().jobs.clone());

                        let state_cb = Arc::clone(&state);
                        let app_cb = app.clone();
                        let progress_cb = move |line: &str| {
                            let mut st = state_cb.lock().unwrap();
                            st.jobs[job_idx].message = line.to_string();
                            let snapshot = st.jobs.clone();
                            drop(st);
                            let _ = app_cb.emit("mashedup://ingest-update", snapshot);
                        };

                        let result = run_via_persistent_or_fallback(
                            &persistent_worker,
                            &worker_bin,
                            is_bundled,
                            &file_path,
                            &db_path,
                            &stems_dir,
                            &reports_dir,
                            item.force_stems,
                            item.backend_override.as_deref(),
                            item.quick_mode,
                            progress_cb,
                        );

                        let mut completed_track_id: Option<String> = None;
                        {
                            let mut st = state.lock().unwrap();
                            match result {
                                Ok(()) => {
                                    st.jobs[job_idx].status = "done".into();
                                    st.jobs[job_idx].message = "Ready in library!".into();
                                    if let Ok(found) = store.find_tracks_by_file_path(&file_path) {
                                        completed_track_id = found.into_iter().next().map(|(id, _)| id);
                                    }
                                }
                                Err(err) => {
                                    st.jobs[job_idx].status = "error".into();
                                    st.jobs[job_idx].message = format!("{err}");
                                }
                            }
                        }

                        if let Some(tid) = completed_track_id {
                            let cache = engine.buffer_cache();
                            let _ = sample_clips::bake_track_clips(
                                &store,
                                &cache,
                                &sample_clips_dir,
                                &stems_dir,
                                &tid,
                                item.force_stems,
                            );
                            if item.force_stems {
                                if let Ok(metas) = store.get_track_loop_metas(&tid) {
                                    for meta in metas {
                                        let _ = engine.refresh_loop_if_loaded(meta);
                                    }
                                }
                            }
                            let mut keep = std::collections::HashSet::new();
                            keep.insert(tid);
                            let _ = sample_clips::prune_ephemeral_stems_cache(
                                &store,
                                &cache,
                                &stems_dir,
                                &sample_clips_dir,
                                &keep,
                                sample_clips::EPHEMERAL_STEMS_MAX_TRACKS,
                            );
                        }

                        let _ = app.emit("mashedup://ingest-update", state.lock().unwrap().jobs.clone());
                        let _ = app.emit("mashedup://library-updated", true);
                    }
                })
                .ok();
        }

        added
    }
}

fn expand_audio_paths(inputs: &[String]) -> Vec<PathBuf> {
    let valid_exts = ["wav", "flac", "aiff", "aif", "mp3", "m4a"];
    let mut out = Vec::new();
    for raw in inputs {
        let p = PathBuf::from(raw);
        if p.is_file() {
            if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                if valid_exts.contains(&ext.to_ascii_lowercase().as_str()) {
                    out.push(p);
                }
            }
        } else if p.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&p) {
                for entry in entries.flatten() {
                    let ep = entry.path();
                    if ep.is_file() {
                        if let Some(ext) = ep.extension().and_then(|e| e.to_str()) {
                            if valid_exts.contains(&ext.to_ascii_lowercase().as_str()) {
                                out.push(ep);
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn run_via_persistent_or_fallback(
    worker_slot: &Arc<Mutex<Option<PersistentWorker>>>,
    worker_bin: &Path,
    is_bundled: bool,
    audio_path: &str,
    db_path: &Path,
    stems_dir: &Path,
    reports_dir: &Path,
    force_stems: bool,
    backend_override: Option<&str>,
    quick_mode: bool,
    on_line: impl FnMut(&str) + Send + 'static,
) -> Result<()> {
    let mut guard = worker_slot.lock().unwrap();
    let alive = guard.as_mut().map(|w| w.is_alive()).unwrap_or(false);
    if !alive {
        *guard = None;
        match PersistentWorker::spawn(worker_bin, is_bundled) {
            Ok(w) => *guard = Some(w),
            Err(_) => {
                drop(guard);
                return run_python_ingest(
                    worker_bin,
                    is_bundled,
                    audio_path,
                    db_path,
                    stems_dir,
                    reports_dir,
                    force_stems,
                    backend_override,
                    quick_mode,
                    on_line,
                );
            }
        }
    }

    let res = guard.as_mut().unwrap().run_analyze(
        audio_path,
        db_path,
        stems_dir,
        reports_dir,
        force_stems,
        backend_override,
        quick_mode,
        on_line,
    );
    if res.is_err() {
        // Tear down worker after a failure so the next job starts from a clean ML memory state.
        *guard = None;
    }
    res
}

#[allow(clippy::too_many_arguments)]
fn run_python_ingest(
    worker_bin: &Path,
    is_bundled: bool,
    audio_path: &str,
    db_path: &Path,
    stems_dir: &Path,
    reports_dir: &Path,
    force_stems: bool,
    backend_override: Option<&str>,
    quick_mode: bool,
    on_line: impl FnMut(&str) + Send + 'static,
) -> Result<()> {
    if !worker_bin.is_file() {
        return Err(missing_worker_error(worker_bin, is_bundled));
    }

    let mut cmd = Command::new(worker_bin);
    cmd.env("PATH", crate::runtime::augmented_path_env(Some(worker_bin)));
    cmd.arg("analyze")
        .arg(audio_path)
        .arg("--db")
        .arg(db_path)
        .arg("--cache-dir")
        .arg(stems_dir)
        .arg("--report-dir")
        .arg(reports_dir)
        .arg("--no-report");
    if force_stems {
        cmd.arg("--force-stems");
    }
    if let Some(backend) = backend_override {
        cmd.arg("--stem-backend").arg(backend);
    }
    if quick_mode {
        cmd.arg("--quick");
    }
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Failed to launch mashedup-ingest worker")?;

    let on_line = Arc::new(Mutex::new(on_line));
    let current_stage = Arc::new(Mutex::new(String::from(
        "Running AI stem separation...",
    )));

    // Read stderr on a helper thread so tqdm `%` progress updates stream live to the UI
    // while still capturing full stderr for error reporting.
    let stderr_handle = child.stderr.take().map(|stderr| {
        let on_line_err = Arc::clone(&on_line);
        let stage_err = Arc::clone(&current_stage);
        thread::spawn(move || {
            let mut full_stderr = String::new();
            let mut reader = BufReader::new(stderr);
            let mut buf = [0u8; 512];
            let mut pending = String::new();
            let mut last_emit = Instant::now();

            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let chunk = String::from_utf8_lossy(&buf[..n]);
                full_stderr.push_str(&chunk);
                pending.push_str(&chunk);

                while let Some(pos) = pending.find(['\r', '\n']) {
                    let line = pending[..pos].trim().to_string();
                    pending.drain(..=pos);
                    if let Some(pct_summary) = parse_tqdm_progress(&line) {
                        if last_emit.elapsed().as_millis() >= 600 {
                            let stage = stage_err.lock().unwrap().clone();
                            let msg = format!("{stage} ({pct_summary})");
                            (on_line_err.lock().unwrap())(&msg);
                            last_emit = Instant::now();
                        }
                    }
                }
            }
            full_stderr
        })
    });

    if let Some(stdout) = child.stdout.take() {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            let trimmed = line.trim().trim_start_matches('•').trim();
            if !trimmed.is_empty() {
                *current_stage.lock().unwrap() = trimmed.to_string();
                (on_line.lock().unwrap())(trimmed);
            }
        }
    }

    let status = child.wait()?;
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if !status.success() {
        let summary = extract_stderr_summary(&stderr);
        if summary == "unknown error" {
            anyhow::bail!("Ingest exited with {}", status);
        }
        anyhow::bail!("{}", summary);
    }
    Ok(())
}

fn is_rich_box_line(line: &str) -> bool {
    line.starts_with('╰')
        || line.starts_with('╭')
        || line.starts_with('─')
        || line.starts_with('│')
}

/// Extract a complete human-readable error message from Python worker `stderr`.
///
/// Prefers explicit single-line `ERROR: <msg>` output emitted by `mashedup-ingest`, and
/// otherwise reconstructs full exception text even when Rich/Typer wraps it across
/// multiple 80-column lines.
fn extract_stderr_summary(stderr: &str) -> String {
    if let Some(err_line) = stderr
        .lines()
        .rev()
        .map(str::trim)
        .find_map(|line| line.strip_prefix("ERROR:").map(str::trim))
        .filter(|msg| !msg.is_empty())
    {
        return err_line.to_string();
    }

    let lines: Vec<&str> = stderr.lines().map(str::trim).collect();
    let mut end = lines.len();
    while end > 0 && (lines[end - 1].is_empty() || is_rich_box_line(lines[end - 1])) {
        end -= 1;
    }
    if end == 0 {
        return "unknown error".to_string();
    }

    // Collect the trailing non-empty, non-box block (Rich puts the wrapped `Exception: ...`
    // message right after the closing `╰───...───╯` traceback border).
    let mut start = end;
    while start > 0 {
        let prev = lines[start - 1];
        if prev.is_empty() || is_rich_box_line(prev) {
            break;
        }
        start -= 1;
    }

    let block = &lines[start..end];
    // For plain Python tracebacks (no Rich box borders), trim down to the last
    // `SomeError: ...` line and its wrapped continuation lines.
    let exc_offset = block.iter().rposition(|line| {
        line.split_once(':').is_some_and(|(head, _)| {
            !head.is_empty()
                && !head.contains(' ')
                && head
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
                && head.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        })
    });

    let slice = match exc_offset {
        Some(idx) => &block[idx..],
        None => block,
    };

    let joined = slice
        .iter()
        .copied()
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");

    if joined.is_empty() {
        "unknown error".to_string()
    } else {
        joined
    }
}

/// Extract compact progress like `"73% · 61/83 [03:45<02:20]"` from a tqdm progress line.
fn parse_tqdm_progress(line: &str) -> Option<String> {
    let pct_idx = line.find("%|")?;
    let pct_part = line[..=pct_idx].trim();
    let after_bar = line.rsplit('|').next()?.trim();
    if after_bar.is_empty() {
        Some(pct_part.to_string())
    } else {
        Some(format!("{pct_part} · {after_bar}"))
    }
}

/// Generate two musical multi-stem demo tracks (Track A: `124 BPM · 8A A minor`, Track B: `128 BPM · 10A B minor`)
/// directly in WAV stems + SQLite so you can immediately audition 4-deck mashups, Auto-Key-Sync,
/// Beat-Lock/Bar-Lock, Global Scenes, and Prep Editor before running AI stem separation on your own tracks!
pub fn seed_demo_tracks(store: &LibraryStore, stems_cache_dir: &Path) -> Result<usize> {
    let specs = [
        (
            "demo_sunset_8a",
            "Midnight Pulse (Demo)",
            "MashedUp Studio",
            124.0_f64,
            "A minor",
            "8A",
            55.0_f32, // A1 bass root
            [220.0_f32, 261.63, 329.63], // A minor triad
            [
                ("Feel the sun all night", 0.0_f64),
                ("Hands up in the light", 180.0_f64),
                ("Never let it fade away", 0.0_f64),
            ],
        ),
        (
            "demo_neon_10a",
            "Neon Horizon (Demo)",
            "MashedUp Studio",
            128.0_f64,
            "B minor",
            "10A",
            61.74_f32, // B1 bass root (+2 st above A -> Auto-Key-Sync shifts -2 st to match 8A!)
            [246.94_f32, 293.66, 369.99], // B minor triad
            [
                ("Take me to the stars", 140.0_f64),
                ("We own the night", 0.0_f64),
                ("Higher and higher now", 0.0_f64),
            ],
        ),
    ];

    let sr = 44100u32;
    let mut created = 0usize;

    for (id, title, artist, bpm, musical_key, camelot, bass_f0, chord, vocal_lines) in specs {
        let track_stems = stems_cache_dir.join(id);
        std::fs::create_dir_all(&track_stems)?;

        let beat_dur = 60.0 / bpm;
        let n_bars = 16usize;
        let n_beats = n_bars * 4;
        let dur_sec = (n_beats as f64) * beat_dur;
        let n_frames = (dur_sec * sr as f64).round() as usize;

        let beat_times: Vec<f64> = (0..=n_beats)
            .map(|i| (i as f64 * beat_dur * 10000.0).round() / 10000.0)
            .collect();
        let downbeats: Vec<usize> = (0..=n_beats).step_by(4).collect();
        let sections = vec![
            SectionDto { label: "intro".into(), start_beat: 0, end_beat: 16, start_sec: beat_times[0], end_sec: beat_times[16] },
            SectionDto { label: "verse".into(), start_beat: 16, end_beat: 32, start_sec: beat_times[16], end_sec: beat_times[32] },
            SectionDto { label: "chorus".into(), start_beat: 32, end_beat: 48, start_sec: beat_times[32], end_sec: beat_times[48] },
            SectionDto { label: "drop".into(), start_beat: 48, end_beat: 64, start_sec: beat_times[48], end_sec: beat_times[64] },
        ];

        let mut drums = vec![0.0_f32; n_frames * 2];
        let mut instrumental = vec![0.0_f32; n_frames * 2];
        let mut vocals = vec![0.0_f32; n_frames * 2];

        let mut noise_seed = 0x1234_5678_u32;
        let mut next_noise = || -> f32 {
            noise_seed = noise_seed.wrapping_mul(1664525).wrapping_add(1013904223);
            ((noise_seed >> 9) as f32 / (1u32 << 23) as f32) * 2.0 - 1.0
        };

        for i in 0..n_frames {
            let t = i as f32 / sr as f32;
            let beat_f = t / beat_dur as f32;
            let bar = (beat_f / 4.0).floor() as usize;
            let beat_frac = beat_f.fract();
            let sub8_frac = (beat_f * 2.0).fract();
            let beat_in_bar = (beat_f.floor() as usize) % 4;

            // Drums: progressive build across 4 sections (Kick -> +Hats -> +Clap -> Full Drop)
            let kick_env = (-beat_frac * 14.0).exp();
            let kick_freq = 48.0 + 115.0 * (-beat_frac * 22.0).exp();
            let kick = (2.0 * PI * kick_freq * beat_frac * beat_dur as f32).sin() * kick_env;
            let mut d = kick * if bar < 4 { 0.45 } else { 0.72 };
            if bar >= 4 {
                let hat_env = (-sub8_frac * 45.0).exp();
                let hat = next_noise() * hat_env * if bar >= 12 { 0.30 } else { 0.16 };
                d += hat;
            }
            if bar >= 8 && (beat_in_bar == 1 || beat_in_bar == 3) {
                let sn_env = (-beat_frac * 18.0).exp();
                d += (next_noise() * 0.45 + (2.0 * PI * 190.0 * t).sin() * 0.25) * sn_env * 0.45;
            }
            drums[i * 2] = d.clamp(-0.95, 0.95);
            drums[i * 2 + 1] = d.clamp(-0.95, 0.95);

            // Instrumental: bass progression + warm synth pad / bright arp combined
            let deg_mul = [1.0_f32, 0.7937, 1.1892, 0.8909][bar % 4];
            let bf = bass_f0 * deg_mul;
            let gate = if bar < 4 {
                0.35
            } else if bar < 8 {
                0.55 * (0.4 + 0.6 * (-beat_frac * 4.0).exp())
            } else {
                0.72 * (0.25 + 0.75 * (-sub8_frac * 6.0).exp())
            };
            let b_sig = ((2.0 * PI * bf * t).sin() + 0.35 * (2.0 * PI * bf * 2.0 * t).sin()) * gate * 0.48;

            let pad = (chord
                .iter()
                .map(|&f| (2.0 * PI * f * deg_mul * t).sin())
                .sum::<f32>()
                / 3.0)
                * 0.24;
            let arp_f = chord[(beat_f * 2.0).floor() as usize % 3] * 2.0 * deg_mul;
            let arp = if bar >= 8 {
                ((2.0 * PI * arp_f * t).sin() + 0.4 * (2.0 * PI * arp_f * 2.0 * t).sin())
                    * (-sub8_frac * 9.0).exp()
                    * if bar >= 12 { 0.34 } else { 0.20 }
            } else {
                0.0
            };
            instrumental[i * 2] = (b_sig + pad + arp * 0.9).clamp(-0.95, 0.95);
            instrumental[i * 2 + 1] = (b_sig + pad + arp * 1.05).clamp(-0.95, 0.95);

            // Vocals: formant-like sung melodic phrases with breathing room
            let phrase_phase = (beat_f % 8.0) / 8.0;
            let v_sig = if bar >= 4 && phrase_phase < 0.72 {
                let syll = (beat_f * 1.5).fract();
                let env = (PI * syll).sin().max(0.0);
                let vf = chord[2] * if bar >= 12 { 1.5 } else { 1.0 };
                (0.55 * (2.0 * PI * vf * t).sin()
                    + 0.28 * (2.0 * PI * vf * 2.0 * t).sin()
                    + 0.14 * (2.0 * PI * vf * 3.0 * t).sin())
                    * env
                    * if bar >= 12 { 0.52 } else { 0.36 }
            } else {
                0.0
            };
            vocals[i * 2] = v_sig;
            vocals[i * 2 + 1] = v_sig;
        }

        write_stereo_wav(&track_stems.join("drums.wav"), &drums, sr)?;
        write_stereo_wav(&track_stems.join("instrumental.wav"), &instrumental, sr)?;
        write_stereo_wav(&track_stems.join("vocals.wav"), &vocals, sr)?;

        let mut loops = Vec::new();
        let make_lp = |stem: &str,
                       slot: usize,
                       label: &str,
                       sb: usize,
                       eb: usize,
                       energy: f32,
                       seam: f32,
                       lyrics: Option<&str>,
                       pickup_ms: f64,
                       section_index: Option<usize>| LoopDto {
            id: format!("{id}_{stem}_{slot}"),
            track_id: id.into(),
            track_title: title.into(),
            track_artist: Some(artist.into()),
            track_bpm: Some(bpm),
            track_camelot: Some(camelot.into()),
            track_musical_key: Some(musical_key.into()),
            bpm: Some(bpm),
            camelot_key: Some(camelot.into()),
            musical_key: Some(musical_key.into()),
            bpm_override: None,
            camelot_override: None,
            key_sync: true,
            play_mode: "loop".into(),
            quantize_oneshot: false,
            warp_enabled: true,
            start_sec: None,
            end_sec: None,
            color: None,
            stop_fx: "none".into(),
            stop_fx_beats: 0.75,
            stop_fx_decay: 0.62,
            stem_type: stem.into(),
            active_stems: vec![stem.into()],
            available_stems: None,
            slot_order: slot,
            prep_slot: None,
            label: label.into(),
            lyrics_text: lyrics.map(str::to_string),
            start_beat: sb,
            end_beat: eb,
            bar_count: (eb - sb) / 4,
            pickup_ms,
            intro_beats: 0.0,
            outro_beats: 0.0,
            clip_dir: None,
            clip_offset_sec: 0.0,
            arrangement_json: None,
            energy_score: energy,
            seam_score: seam,
            warp_mode: "beat_lock".into(),
            is_pinned: false,
            is_hidden: false,
            section_index,
            semitone_distance: None,
            key_compatible: true,
        };

        // Section-aligned loops per active stem (Intro, Verse, Chorus, Drop)
        loops.push(make_lp("drums", 0, "Intro", 0, 16, 0.22, 0.96, None, 0.0, Some(0)));
        loops.push(make_lp("drums", 1, "Verse", 16, 32, 0.50, 0.94, None, 0.0, Some(1)));
        loops.push(make_lp("drums", 2, "Chorus", 32, 48, 0.76, 0.93, None, 0.0, Some(2)));
        loops.push(make_lp("drums", 3, "Drop", 48, 64, 0.98, 0.95, None, 0.0, Some(3)));

        loops.push(make_lp("instrumental", 0, "Intro", 0, 16, 0.25, 0.96, None, 0.0, Some(0)));
        loops.push(make_lp("instrumental", 1, "Verse", 16, 32, 0.54, 0.94, None, 0.0, Some(1)));
        loops.push(make_lp("instrumental", 2, "Chorus", 32, 48, 0.78, 0.93, None, 0.0, Some(2)));
        loops.push(make_lp("instrumental", 3, "Drop", 48, 64, 0.97, 0.95, None, 0.0, Some(3)));

        loops.push(make_lp("vocals", 0, "Verse", 16, 32, 0.42, 0.93, Some(vocal_lines[0].0), vocal_lines[0].1, Some(1)));
        loops.push(make_lp("vocals", 1, "Chorus", 32, 48, 0.74, 0.91, Some(vocal_lines[1].0), vocal_lines[1].1, Some(2)));
        loops.push(make_lp("vocals", 2, "Drop", 48, 64, 0.95, 0.94, Some(vocal_lines[2].0), vocal_lines[2].1, Some(3)));

        store.insert_track_bundle(
            id,
            &track_stems.join("drums.wav").to_string_lossy(),
            title,
            artist,
            dur_sec,
            bpm,
            musical_key,
            camelot,
            false,
            &track_stems.to_string_lossy(),
            &beat_times,
            &downbeats,
            &sections,
            &loops,
        )?;
        created += 1;
    }

    Ok(created)
}

fn write_stereo_wav(path: &Path, interleaved: &[f32], sr: u32) -> Result<()> {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: sr,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec)?;
    for &s in interleaved {
        let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
        writer.write_sample(v)?;
    }
    writer.finalize()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::extract_stderr_summary;

    #[test]
    fn extract_stderr_prefers_single_line_cli_error() {
        let stderr = "some warning\nERROR: No Music.ai workflow slug configured. Create a 4-stem workflow in Music.ai Studio.\n";
        assert_eq!(
            extract_stderr_summary(stderr),
            "No Music.ai workflow slug configured. Create a 4-stem workflow in Music.ai Studio."
        );
    }

    #[test]
    fn extract_stderr_joins_rich_wrapped_exception_lines() {
        let stderr = "\
╭───────────────────── Traceback (most recent call last) ──────────────────────╮
│ /app/musicai.py:551 in separate_stems_musicai                                │
╰──────────────────────────────────────────────────────────────────────────────╯
MusicAiError: No Music.ai workflow slug configured and no 4-stem/6-stem workflow
could be auto-detected (available: none found). Create a 4-stem or 6-stem
workflow in Music.ai Studio and set its slug in Settings.
";
        assert_eq!(
            extract_stderr_summary(stderr),
            "MusicAiError: No Music.ai workflow slug configured and no 4-stem/6-stem workflow could be auto-detected (available: none found). Create a 4-stem or 6-stem workflow in Music.ai Studio and set its slug in Settings."
        );
    }

    #[test]
    fn extract_stderr_handles_plain_python_traceback() {
        let stderr = "\
Traceback (most recent call last):
  File \"/app/cli.py\", line 132, in analyze_cmd
    run_ingest_pipeline(...)
RuntimeError: Stem separation failed because
the remote API timed out.
";
        assert_eq!(
            extract_stderr_summary(stderr),
            "RuntimeError: Stem separation failed because the remote API timed out."
        );
    }

    #[test]
    fn extract_stderr_handles_empty() {
        assert_eq!(extract_stderr_summary("   \n\n "), "unknown error");
    }
}
