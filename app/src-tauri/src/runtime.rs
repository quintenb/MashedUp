//! Standalone macOS runtime path resolution & `uv`-backed AI Ingest Engine bootstrapper.
//!
//! - **Dev mode (`pnpm tauri dev`)**: Uses repository-local `data/`, `stems_cache/`,
//!   `recordings/`, and `ingest-worker/.venv/bin/mashedup-ingest` so existing local
//!   development workspaces continue to work seamlessly.
//! - **Bundled `.app` / `.dmg` mode**: Uses standard macOS user directories
//!   (`~/Library/Application Support/com.mashedup.studio/` and `~/Music/MashedUp/Recordings`)
//!   and bootstraps the Apple Silicon Python 3.12 AI ingest environment on demand using
//!   the bundled `uv` sidecar + `Contents/Resources/ingest-worker/`.

use std::ffi::OsString;
use std::fs;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::ingest::IngestManager;

pub const APP_BUNDLE_IDENTIFIER: &str = "com.mashedup.studio";
pub const INGEST_RUNTIME_EVENT: &str = "mashedup://ingest-runtime-status";
const WORKER_STAMP_FILE: &str = ".mashedup-worker-stamp";

/// Resolved directories and binaries for the current MashedUp process.
#[derive(Debug, Clone)]
pub struct RuntimePaths {
    pub is_bundled: bool,
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub stems_cache_dir: PathBuf,
    pub sample_clips_dir: PathBuf,
    pub artwork_cache_dir: PathBuf,
    pub reports_dir: PathBuf,
    pub recordings_dir: PathBuf,
    pub worker_venv_dir: PathBuf,
    pub worker_bin: PathBuf,
    pub worker_source_dir: Option<PathBuf>,
    pub worker_stage_dir: PathBuf,
    pub uv_bin: Option<PathBuf>,
    pub uv_python_dir: PathBuf,
    pub uv_cache_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestRuntimeStatusDto {
    pub ready: bool,
    pub installing: bool,
    /// `"ready" | "missing" | "installing" | "error"`
    pub stage: String,
    pub progress_message: String,
    pub error: Option<String>,
    pub is_bundled: bool,
    pub uv_available: bool,
    pub worker_source_available: bool,
    pub ffmpeg_available: bool,
    pub needs_update: bool,
    pub worker_bin_path: String,
    pub data_dir_path: String,
    pub recordings_dir_path: String,
}

struct InstallState {
    installing: bool,
    stage: String,
    progress_message: String,
    error: Option<String>,
}

pub struct IngestRuntimeManager {
    paths: RuntimePaths,
    state: Arc<Mutex<InstallState>>,
    active_pid: Arc<Mutex<Option<u32>>>,
    cancel_requested: Arc<AtomicBool>,
}

/// Returns true when the current executable lives inside a macOS `.app/Contents/MacOS/` bundle.
fn exe_inside_macos_app_bundle(exe_path: &Path) -> bool {
    let Some(macos_dir) = exe_path.parent() else {
        return false;
    };
    let Some(contents_dir) = macos_dir.parent() else {
        return false;
    };
    let Some(bundle_dir) = contents_dir.parent() else {
        return false;
    };
    macos_dir.file_name().and_then(|s| s.to_str()) == Some("MacOS")
        && contents_dir.file_name().and_then(|s| s.to_str()) == Some("Contents")
        && bundle_dir
            .extension()
            .and_then(|s| s.to_str())
            .map(|ext| ext.eq_ignore_ascii_case("app"))
            .unwrap_or(false)
}

fn find_dev_repo_root(start_dir: &Path) -> Option<PathBuf> {
    let mut cur = Some(start_dir);
    for _ in 0..4 {
        let dir = cur?;
        if dir.join("ingest-worker").join("pyproject.toml").is_file() {
            return Some(dir.to_path_buf());
        }
        cur = dir.parent();
    }
    None
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn find_executable_in_paths(name: &str, extra_dirs: &[PathBuf]) -> Option<PathBuf> {
    for dir in extra_dirs {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

pub fn find_ffmpeg() -> Option<PathBuf> {
    find_executable_in_paths(
        "ffmpeg",
        &[
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ],
    )
}

fn find_uv_binary(exe_path: Option<&Path>) -> Option<PathBuf> {
    let mut extra = Vec::new();
    if let Some(exe) = exe_path {
        if let Some(exe_dir) = exe.parent() {
            extra.push(exe_dir.to_path_buf());
            // Also check Tauri target-triple suffixed name during dev tests if present
            let triple_candidate = exe_dir.join("uv-aarch64-apple-darwin");
            if triple_candidate.is_file() {
                return Some(triple_candidate);
            }
        }
    }
    let home = home_dir();
    extra.push(home.join(".local/bin"));
    extra.push(home.join(".cargo/bin"));
    extra.push(PathBuf::from("/opt/homebrew/bin"));
    extra.push(PathBuf::from("/usr/local/bin"));
    find_executable_in_paths("uv", &extra)
}

fn find_bundled_worker_source(exe_path: Option<&Path>) -> Option<PathBuf> {
    let exe = exe_path?;
    let contents_dir = exe.parent()?.parent()?;
    let resources_dir = contents_dir.join("Resources");
    for candidate in [
        resources_dir.join("ingest-worker"),
        resources_dir.join("resources").join("ingest-worker"),
    ] {
        if candidate.join("pyproject.toml").is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Build an augmented `PATH` for child processes spawned from macOS GUI apps
/// (Finder launches apps with a minimal `PATH` that omits Homebrew and venv bins).
pub fn augmented_path_env(worker_bin: Option<&Path>) -> OsString {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !p.as_os_str().is_empty() && !dirs.iter().any(|existing| existing == &p) {
            dirs.push(p);
        }
    };

    if let Some(bin) = worker_bin {
        if let Some(parent) = bin.parent() {
            push_unique(parent.to_path_buf());
        }
    }
    if let Some(existing) = std::env::var_os("PATH") {
        for p in std::env::split_paths(&existing) {
            push_unique(p);
        }
    }
    let home = home_dir();
    push_unique(home.join(".local/bin"));
    push_unique(PathBuf::from("/opt/homebrew/bin"));
    push_unique(PathBuf::from("/usr/local/bin"));
    push_unique(PathBuf::from("/usr/bin"));
    push_unique(PathBuf::from("/bin"));
    push_unique(PathBuf::from("/usr/sbin"));
    push_unique(PathBuf::from("/sbin"));

    std::env::join_paths(dirs).unwrap_or_else(|_| OsString::from("/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin"))
}

impl RuntimePaths {
    pub fn resolve() -> Self {
        let exe_path = std::env::current_exe().ok();
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let force_bundled = std::env::var("MASHEDUP_FORCE_BUNDLED")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let data_dir_override = std::env::var_os("MASHEDUP_DATA_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);

        let in_app_bundle = exe_path
            .as_deref()
            .map(exe_inside_macos_app_bundle)
            .unwrap_or(false);
        let dev_repo = if !in_app_bundle && !force_bundled && data_dir_override.is_none() {
            find_dev_repo_root(&cwd)
        } else {
            None
        };

        let uv_bin = find_uv_binary(exe_path.as_deref());

        if let Some(project_root) = dev_repo {
            let data_dir = project_root.join("data");
            let stems_cache_dir = project_root.join("stems_cache");
            let sample_clips_dir = data_dir.join("sample_clips");
            let artwork_cache_dir = data_dir.join("artwork_cache");
            let reports_dir = data_dir.join("reports");
            let recordings_dir = project_root.join("recordings");
            let worker_source = project_root.join("ingest-worker");
            let worker_venv_dir = worker_source.join(".venv");
            let worker_bin = worker_venv_dir.join("bin").join("mashedup-ingest");
            let home = home_dir();

            return Self {
                is_bundled: false,
                db_path: data_dir.join("library.db"),
                data_dir,
                stems_cache_dir,
                sample_clips_dir,
                artwork_cache_dir,
                reports_dir,
                recordings_dir,
                worker_venv_dir,
                worker_bin,
                worker_source_dir: Some(worker_source.clone()),
                worker_stage_dir: worker_source,
                uv_bin,
                uv_python_dir: home.join("Library/Application Support")
                    .join(APP_BUNDLE_IDENTIFIER)
                    .join("uv-python"),
                uv_cache_dir: home
                    .join("Library/Caches")
                    .join(APP_BUNDLE_IDENTIFIER)
                    .join("uv"),
            };
        }

        // Standalone macOS application directories (never write inside .app or `/`)
        let home = home_dir();
        let app_support_dir = data_dir_override.unwrap_or_else(|| {
            home.join("Library/Application Support")
                .join(APP_BUNDLE_IDENTIFIER)
        });
        let data_dir = app_support_dir.join("data");
        let stems_cache_dir = app_support_dir.join("stems_cache");
        let sample_clips_dir = data_dir.join("sample_clips");
        let artwork_cache_dir = data_dir.join("artwork_cache");
        let reports_dir = data_dir.join("reports");
        let recordings_dir = home.join("Music").join("MashedUp").join("Recordings");
        let worker_venv_dir = app_support_dir.join("ingest-venv");
        let worker_bin = worker_venv_dir.join("bin").join("mashedup-ingest");
        let worker_stage_dir = app_support_dir.join("ingest-worker-src");
        let uv_python_dir = app_support_dir.join("uv-python");
        let uv_cache_dir = home
            .join("Library/Caches")
            .join(APP_BUNDLE_IDENTIFIER)
            .join("uv");
        let worker_source_dir = find_bundled_worker_source(exe_path.as_deref())
            .or_else(|| find_dev_repo_root(&cwd).map(|r| r.join("ingest-worker")));

        Self {
            is_bundled: true,
            db_path: data_dir.join("library.db"),
            data_dir,
            stems_cache_dir,
            sample_clips_dir,
            artwork_cache_dir,
            reports_dir,
            recordings_dir,
            worker_venv_dir,
            worker_bin,
            worker_source_dir,
            worker_stage_dir,
            uv_bin,
            uv_python_dir,
            uv_cache_dir,
        }
    }

    pub fn ensure_directories(&self) -> Result<()> {
        for dir in [
            &self.data_dir,
            &self.stems_cache_dir,
            &self.sample_clips_dir,
            &self.artwork_cache_dir,
            &self.reports_dir,
            &self.recordings_dir,
        ] {
            fs::create_dir_all(dir)
                .with_context(|| format!("Failed to create directory {}", dir.display()))?;
        }
        Ok(())
    }

    /// Deterministic FNV-1a fingerprint of the bundled `ingest-worker` metadata & sources
    /// so app upgrades can detect when the installed venv should be refreshed.
    pub fn expected_worker_stamp(&self) -> Option<String> {
        let src_dir = self.worker_source_dir.as_deref()?;
        if !src_dir.join("pyproject.toml").is_file() {
            return None;
        }
        let mut hash: u64 = 0xcbf29ce484222325;
        let mix = |h: &mut u64, bytes: &[u8]| {
            for &b in bytes {
                *h ^= b as u64;
                *h = h.wrapping_mul(0x100000001b3);
            }
        };
        mix(&mut hash, env!("CARGO_PKG_VERSION").as_bytes());
        for rel in ["pyproject.toml", "uv.lock"] {
            if let Ok(bytes) = fs::read(src_dir.join(rel)) {
                mix(&mut hash, rel.as_bytes());
                mix(&mut hash, &bytes);
            }
        }
        // Hash sorted Python source files under src/
        let py_root = src_dir.join("src");
        if py_root.is_dir() {
            let mut files = Vec::new();
            collect_files_sorted(&py_root, &mut files);
            for path in files {
                if path.extension().and_then(|e| e.to_str()) == Some("py") {
                    if let Ok(rel) = path.strip_prefix(src_dir) {
                        mix(&mut hash, rel.to_string_lossy().as_bytes());
                    }
                    if let Ok(bytes) = fs::read(&path) {
                        mix(&mut hash, &bytes);
                    }
                }
            }
        }
        Some(format!("{}-{:016x}", env!("CARGO_PKG_VERSION"), hash))
    }

    pub fn installed_worker_stamp(&self) -> Option<String> {
        fs::read_to_string(self.worker_venv_dir.join(WORKER_STAMP_FILE))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }
}

fn collect_files_sorted(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for p in paths {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name == "__pycache__" || name.starts_with('.') {
            continue;
        }
        if p.is_dir() {
            collect_files_sorted(&p, out);
        } else if p.is_file() {
            out.push(p);
        }
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == "__pycache__"
            || name_str == ".venv"
            || name_str == ".pytest_cache"
            || name_str == ".DS_Store"
        {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        if src_path.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if src_path.is_file() {
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

/// Stage `ingest-worker` metadata & Python sources into a writable directory so `uv sync`
/// works even when `MashedUp.app` resides on a read-only volume or in `/Applications`.
fn stage_worker_sources(src_dir: &Path, stage_dir: &Path) -> Result<()> {
    if src_dir == stage_dir {
        return Ok(());
    }
    if stage_dir.exists() {
        fs::remove_dir_all(stage_dir)
            .with_context(|| format!("Failed to clean staging dir {}", stage_dir.display()))?;
    }
    fs::create_dir_all(stage_dir)?;
    for file_name in ["pyproject.toml", "uv.lock", "README.md"] {
        let from = src_dir.join(file_name);
        if from.is_file() {
            fs::copy(&from, stage_dir.join(file_name))?;
        }
    }
    let src_py = src_dir.join("src");
    if src_py.is_dir() {
        copy_dir_recursive(&src_py, &stage_dir.join("src"))?;
    }
    Ok(())
}

fn sanitize_uv_progress_line(raw: &str) -> Option<String> {
    // Strip ANSI escape codes and control characters
    let mut cleaned = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for esc in chars.by_ref() {
                    if esc.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        if !c.is_control() || c == ' ' {
            cleaned.push(c);
        }
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_string())
}

impl IngestRuntimeManager {
    pub fn new(paths: RuntimePaths) -> Self {
        let ready = paths.worker_bin.is_file();
        let initial_stage = if ready { "ready" } else { "missing" };
        let initial_msg = if ready {
            "AI Ingest Engine ready.".to_string()
        } else {
            "AI Ingest Engine is not installed yet.".to_string()
        };
        Self {
            paths,
            state: Arc::new(Mutex::new(InstallState {
                installing: false,
                stage: initial_stage.to_string(),
                progress_message: initial_msg,
                error: None,
            })),
            active_pid: Arc::new(Mutex::new(None)),
            cancel_requested: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn paths(&self) -> &RuntimePaths {
        &self.paths
    }

    pub fn is_worker_ready(&self) -> bool {
        self.paths.worker_bin.is_file()
    }

    pub fn status(&self) -> IngestRuntimeStatusDto {
        let st = self.state.lock().unwrap();
        let ready = self.paths.worker_bin.is_file() && !st.installing;
        let needs_update = if ready && self.paths.is_bundled {
            match (
                self.paths.expected_worker_stamp(),
                self.paths.installed_worker_stamp(),
            ) {
                (Some(expected), Some(installed)) => expected != installed,
                (Some(_), None) => true,
                _ => false,
            }
        } else {
            false
        };

        let stage = if st.installing {
            "installing".to_string()
        } else if ready {
            "ready".to_string()
        } else if st.error.is_some() {
            "error".to_string()
        } else {
            "missing".to_string()
        };

        let progress_message = if st.installing || st.error.is_some() {
            st.progress_message.clone()
        } else if ready {
            if needs_update {
                "AI Ingest Engine update available for this version of MashedUp.".to_string()
            } else {
                "AI Ingest Engine ready.".to_string()
            }
        } else {
            "AI Ingest Engine is not installed yet.".to_string()
        };

        IngestRuntimeStatusDto {
            ready,
            installing: st.installing,
            stage,
            progress_message,
            error: st.error.clone(),
            is_bundled: self.paths.is_bundled,
            uv_available: self.paths.uv_bin.as_ref().map(|p| p.is_file()).unwrap_or(false),
            worker_source_available: self
                .paths
                .worker_source_dir
                .as_ref()
                .map(|p| p.join("pyproject.toml").is_file())
                .unwrap_or(false),
            ffmpeg_available: find_ffmpeg().is_some(),
            needs_update,
            worker_bin_path: self.paths.worker_bin.to_string_lossy().to_string(),
            data_dir_path: self.paths.data_dir.to_string_lossy().to_string(),
            recordings_dir_path: self.paths.recordings_dir.to_string_lossy().to_string(),
        }
    }

    fn emit_status(&self, app: &AppHandle) {
        let dto = self.status();
        let _ = app.emit(INGEST_RUNTIME_EVENT, &dto);
    }

    fn update_progress(&self, app: &AppHandle, message: impl Into<String>) {
        {
            let mut st = self.state.lock().unwrap();
            st.progress_message = message.into();
        }
        self.emit_status(app);
    }

    pub fn cancel_install(&self, app: &AppHandle) -> IngestRuntimeStatusDto {
        self.cancel_requested.store(true, Ordering::SeqCst);
        if let Some(pid) = self.active_pid.lock().unwrap().take() {
            let _ = Command::new("kill").arg("-TERM").arg(pid.to_string()).status();
        }
        {
            let mut st = self.state.lock().unwrap();
            if st.installing {
                st.installing = false;
                st.stage = if self.paths.worker_bin.is_file() {
                    "ready".into()
                } else {
                    "missing".into()
                };
                st.progress_message = "AI Ingest Engine setup cancelled.".into();
                st.error = None;
            }
        }
        let dto = self.status();
        let _ = app.emit(INGEST_RUNTIME_EVENT, &dto);
        dto
    }

    pub fn start_install(
        self: &Arc<Self>,
        app: AppHandle,
        ingest: Arc<IngestManager>,
        force: bool,
    ) -> Result<IngestRuntimeStatusDto> {
        {
            let mut st = self.state.lock().unwrap();
            if st.installing {
                return Ok(self.status_locked(&st));
            }
            st.installing = true;
            st.stage = "installing".to_string();
            st.progress_message = "Preparing Apple Silicon AI Ingest Engine…".to_string();
            st.error = None;
        }
        self.cancel_requested.store(false, Ordering::SeqCst);
        let initial = self.status();
        let _ = app.emit(INGEST_RUNTIME_EVENT, &initial);

        let manager = Arc::clone(self);
        thread::Builder::new()
            .name("mashedup-runtime-installer".into())
            .spawn(move || {
                let res = manager.run_install(&app, &ingest, force);
                let cancelled = manager.cancel_requested.load(Ordering::SeqCst);
                *manager.active_pid.lock().unwrap() = None;

                let mut st = manager.state.lock().unwrap();
                st.installing = false;
                if cancelled {
                    st.stage = if manager.paths.worker_bin.is_file() {
                        "ready".to_string()
                    } else {
                        "missing".to_string()
                    };
                    st.progress_message = "AI Ingest Engine setup cancelled.".to_string();
                    st.error = None;
                } else {
                    match res {
                        Ok(()) => {
                            st.stage = "ready".to_string();
                            st.progress_message = "AI Ingest Engine ready.".to_string();
                            st.error = None;
                        }
                        Err(err) => {
                            let msg = format!("{err:#}");
                            st.stage = "error".to_string();
                            st.progress_message = "AI Ingest Engine setup failed.".to_string();
                            st.error = Some(msg);
                        }
                    }
                }
                drop(st);
                manager.emit_status(&app);
            })
            .context("Failed to spawn AI Ingest Engine installer thread")?;

        Ok(initial)
    }

    fn status_locked(&self, st: &InstallState) -> IngestRuntimeStatusDto {
        let ready = self.paths.worker_bin.is_file() && !st.installing;
        IngestRuntimeStatusDto {
            ready,
            installing: st.installing,
            stage: st.stage.clone(),
            progress_message: st.progress_message.clone(),
            error: st.error.clone(),
            is_bundled: self.paths.is_bundled,
            uv_available: self.paths.uv_bin.as_ref().map(|p| p.is_file()).unwrap_or(false),
            worker_source_available: self
                .paths
                .worker_source_dir
                .as_ref()
                .map(|p| p.join("pyproject.toml").is_file())
                .unwrap_or(false),
            ffmpeg_available: find_ffmpeg().is_some(),
            needs_update: false,
            worker_bin_path: self.paths.worker_bin.to_string_lossy().to_string(),
            data_dir_path: self.paths.data_dir.to_string_lossy().to_string(),
            recordings_dir_path: self.paths.recordings_dir.to_string_lossy().to_string(),
        }
    }

    fn run_install(&self, app: &AppHandle, ingest: &Arc<IngestManager>, force: bool) -> Result<()> {
        let uv_bin = self.paths.uv_bin.as_deref().ok_or_else(|| {
            anyhow::anyhow!(
                "Bundled `uv` installer binary was not found. Re-download MashedUp or install uv (https://docs.astral.sh/uv/)."
            )
        })?;
        if !uv_bin.is_file() {
            anyhow::bail!("`uv` binary not found at {}", uv_bin.display());
        }

        let source_dir = self.paths.worker_source_dir.as_deref().ok_or_else(|| {
            anyhow::anyhow!(
                "Bundled `ingest-worker` sources were not found inside the application bundle."
            )
        })?;
        if !source_dir.join("pyproject.toml").is_file() {
            anyhow::bail!(
                "`ingest-worker/pyproject.toml` missing at {}",
                source_dir.display()
            );
        }

        // Stop any running warm worker before modifying its venv
        ingest.shutdown_persistent_worker();

        self.paths.ensure_directories()?;
        fs::create_dir_all(&self.paths.uv_python_dir)?;
        fs::create_dir_all(&self.paths.uv_cache_dir)?;

        if force && self.paths.worker_venv_dir.exists() {
            self.update_progress(app, "Removing previous AI Ingest environment…");
            let _ = fs::remove_dir_all(&self.paths.worker_venv_dir);
        }

        self.update_progress(app, "Staging AI ingest worker package…");
        stage_worker_sources(source_dir, &self.paths.worker_stage_dir)?;

        if self.cancel_requested.load(Ordering::SeqCst) {
            anyhow::bail!("Cancelled");
        }

        let project_dir = &self.paths.worker_stage_dir;
        let has_lock = project_dir.join("uv.lock").is_file();

        self.update_progress(
            app,
            "Downloading Python 3.12 (Apple Silicon) & AI libraries — first run takes ~1–3 minutes…",
        );

        let mut cmd = Command::new(uv_bin);
        cmd.arg("sync")
            .arg("--directory")
            .arg(project_dir)
            .arg("--no-dev")
            .arg("--no-editable")
            .arg("--managed-python")
            .arg("--python")
            .arg("3.12");
        if has_lock {
            cmd.arg("--frozen");
        }
        cmd.env("UV_PROJECT_ENVIRONMENT", &self.paths.worker_venv_dir)
            .env("UV_PYTHON_INSTALL_DIR", &self.paths.uv_python_dir)
            .env("UV_CACHE_DIR", &self.paths.uv_cache_dir)
            .env("PATH", augmented_path_env(Some(&self.paths.worker_bin)))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .with_context(|| format!("Failed to launch uv at {}", uv_bin.display()))?;
        *self.active_pid.lock().unwrap() = Some(child.id());

        let recent_lines = Arc::new(Mutex::new(Vec::<String>::new()));

        // Drain stdout in background
        let stdout_handle = child.stdout.take().map(|stdout| {
            let lines_ref = Arc::clone(&recent_lines);
            thread::spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut buf = [0u8; 512];
                let mut pending = String::new();
                while let Ok(n) = reader.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    pending.push_str(&String::from_utf8_lossy(&buf[..n]));
                    while let Some(pos) = pending.find(['\n', '\r']) {
                        let line = pending[..pos].to_string();
                        pending.drain(..=pos);
                        if let Some(clean) = sanitize_uv_progress_line(&line) {
                            let mut guard = lines_ref.lock().unwrap();
                            guard.push(clean);
                            if guard.len() > 24 {
                                guard.remove(0);
                            }
                        }
                    }
                }
            })
        });

        // Stream stderr progress lines to UI (uv prints download/install progress to stderr)
        if let Some(stderr) = child.stderr.take() {
            let mut reader = BufReader::new(stderr);
            let mut buf = [0u8; 512];
            let mut pending = String::new();
            let mut last_emit = Instant::now();

            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                pending.push_str(&String::from_utf8_lossy(&buf[..n]));
                while let Some(pos) = pending.find(['\n', '\r']) {
                    let line = pending[..pos].to_string();
                    pending.drain(..=pos);
                    if let Some(clean) = sanitize_uv_progress_line(&line) {
                        {
                            let mut guard = recent_lines.lock().unwrap();
                            guard.push(clean.clone());
                            if guard.len() > 24 {
                                guard.remove(0);
                            }
                        }
                        if last_emit.elapsed().as_millis() >= 140 {
                            last_emit = Instant::now();
                            self.update_progress(app, clean);
                        }
                    }
                }
            }
            if let Some(clean) = sanitize_uv_progress_line(&pending) {
                let mut guard = recent_lines.lock().unwrap();
                guard.push(clean.clone());
                drop(guard);
                self.update_progress(app, clean);
            }
        }

        if let Some(h) = stdout_handle {
            let _ = h.join();
        }

        let status = child.wait().context("Failed waiting for uv sync")?;
        *self.active_pid.lock().unwrap() = None;

        if self.cancel_requested.load(Ordering::SeqCst) {
            anyhow::bail!("Cancelled");
        }

        if !status.success() {
            let tail = {
                let guard = recent_lines.lock().unwrap();
                guard
                    .iter()
                    .rev()
                    .take(6)
                    .cloned()
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join(" | ")
            };
            anyhow::bail!("uv sync exited with {status}: {tail}");
        }

        if !self.paths.worker_bin.is_file() {
            anyhow::bail!(
                "Installation finished, but {} was not created.",
                self.paths.worker_bin.display()
            );
        }

        self.update_progress(app, "Verifying AI Ingest Engine…");
        let verify = Command::new(&self.paths.worker_bin)
            .arg("--help")
            .env("PATH", augmented_path_env(Some(&self.paths.worker_bin)))
            .output()
            .context("Failed to verify mashedup-ingest binary")?;
        if !verify.status.success() {
            let err_txt = String::from_utf8_lossy(&verify.stderr);
            anyhow::bail!("AI Ingest Engine verification failed: {}", err_txt.trim());
        }

        if let Some(stamp) = self.paths.expected_worker_stamp() {
            let _ = fs::write(self.paths.worker_venv_dir.join(WORKER_STAMP_FILE), stamp);
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_macos_app_bundle_exe_path() {
        assert!(exe_inside_macos_app_bundle(Path::new(
            "/Applications/MashedUp.app/Contents/MacOS/mashedup-app"
        )));
        assert!(exe_inside_macos_app_bundle(Path::new(
            "/Users/me/Desktop/MashedUp.app/Contents/MacOS/MashedUp"
        )));
        assert!(!exe_inside_macos_app_bundle(Path::new(
            "/Users/me/mashedup/target/debug/mashedup-app"
        )));
        assert!(!exe_inside_macos_app_bundle(Path::new(
            "/usr/local/bin/mashedup-app"
        )));
    }

    #[test]
    fn augmented_path_includes_homebrew_and_worker_bin() {
        let worker = Path::new("/tmp/mashedup/ingest-venv/bin/mashedup-ingest");
        let joined = augmented_path_env(Some(worker));
        let entries: Vec<PathBuf> = std::env::split_paths(&joined).collect();
        assert_eq!(entries.first(), Some(&PathBuf::from("/tmp/mashedup/ingest-venv/bin")));
        assert!(entries.contains(&PathBuf::from("/opt/homebrew/bin")));
        assert!(entries.contains(&PathBuf::from("/usr/local/bin")));
    }

    #[test]
    fn sanitizes_ansi_escape_sequences_from_uv_output() {
        let line = "\x1b[32mInstalled\x1b[0m 42 packages in 1.2s\r";
        assert_eq!(
            sanitize_uv_progress_line(line),
            Some("Installed 42 packages in 1.2s".to_string())
        );
        assert_eq!(sanitize_uv_progress_line("   \x1b[2K  "), None);
    }
}
