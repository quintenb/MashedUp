//! Real-Time Multi-Core Deck Renderer (`RtDeckPool`) with Apple Silicon CoreAudio Audio Workgroups
//! (`os_workgroup_t`) + Apple `Accelerate` (`vDSP`) SIMD vector mixing helpers.
//!
//! Architecture invariants:
//! - Audio callback dispatch performs ZERO heap allocations and acquires ZERO mutexes.
//! - On macOS (Apple Silicon M1/M2/M3/M4), 3 persistent worker threads join the active CoreAudio
//!   output device's `os_workgroup_t` and use Mach `THREAD_TIME_CONSTRAINT_POLICY` + lock-free
//!   Mach semaphores (`semaphore_signal`) so Decks A/B/C/D render in parallel across Performance cores!
//! - When 0 or 1 deck is active, zero workers are woken (0% idle CPU, zero overhead).

use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use crate::types::AudioDeviceInfo;

pub const MAX_WORKERS: usize = 3;

const STATE_IDLE: u32 = 0;
const STATE_READY: u32 = 1;
const STATE_DONE: u32 = 2;
const STATE_SHUTDOWN: u32 = 3;

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Clone, Copy)]
struct MashedupCoreAudioDeviceInfo {
    name: [c_char; 256],
    channels: u32,
    sample_rate: u32,
    is_default: u8,
    _pad: [u8; 3],
}

#[cfg(target_os = "macos")]
extern "C" {
    fn mashedup_list_output_devices(
        out_devices: *mut MashedupCoreAudioDeviceInfo,
        max_devices: u32,
    ) -> u32;
    fn mashedup_get_device_buffer_frame_size(device_name: *const c_char) -> u32;
    fn mashedup_get_audio_workgroup(device_name: *const c_char) -> *mut c_void;
    fn mashedup_workgroup_retain(wg: *mut c_void) -> *mut c_void;
    fn mashedup_workgroup_release(wg: *mut c_void);
    fn mashedup_workgroup_join(wg: *mut c_void, token_buf: *mut c_void) -> i32;
    fn mashedup_workgroup_leave(wg: *mut c_void, token_buf: *mut c_void);
    fn mashedup_set_realtime_thread(sample_rate: u32, buffer_frames: u32);
    fn mashedup_sem_create() -> u32;
    fn mashedup_sem_signal(sem: u32);
    fn mashedup_sem_wait(sem: u32);
    fn mashedup_sem_destroy(sem: u32);

    // Apple Accelerate vDSP (hardware-tuned NEON / AMX vector math)
    fn vDSP_vadd(
        a: *const f32,
        ia: isize,
        b: *const f32,
        ib: isize,
        c: *mut f32,
        ic: isize,
        n: usize,
    );
    fn vDSP_vsma(
        a: *const f32,
        ia: isize,
        b: *const f32,
        c: *const f32,
        ic: isize,
        d: *mut f32,
        id: isize,
        n: usize,
    );
}

/// Pure read-only CoreAudio HAL enumeration of active output devices on macOS.
/// Unlike `cpal::Host::output_devices()`, this NEVER instantiates AUHAL `AudioUnit`s or sends
/// `HALC_ProxyIOContext::_TellServerAboutStreamUsage` IPCs into `coreaudiod` / `usbaudiod`.
#[cfg(target_os = "macos")]
pub fn list_macos_output_devices() -> Vec<AudioDeviceInfo> {
    let mut raw = [MashedupCoreAudioDeviceInfo {
        name: [0; 256],
        channels: 0,
        sample_rate: 0,
        is_default: 0,
        _pad: [0; 3],
    }; 64];

    let count = unsafe { mashedup_list_output_devices(raw.as_mut_ptr(), raw.len() as u32) } as usize;
    let mut out = Vec::with_capacity(count);
    for item in raw.iter().take(count.min(raw.len())) {
        let name = unsafe { CStr::from_ptr(item.name.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        if name.is_empty() || item.channels == 0 || item.sample_rate == 0 {
            continue;
        }
        out.push(AudioDeviceInfo {
            name,
            channels: item.channels as usize,
            default_sample_rate: item.sample_rate,
            is_default: item.is_default != 0,
        });
    }
    out
}

/// Pure read-only query of a CoreAudio output device's live hardware IO buffer frame size on macOS.
#[cfg(target_os = "macos")]
pub fn get_macos_device_buffer_frame_size(device_name: Option<&str>) -> Option<u32> {
    let c_name = device_name.and_then(|n| CString::new(n).ok());
    let ptr = c_name
        .as_ref()
        .map(|s| s.as_ptr())
        .unwrap_or(std::ptr::null());
    let frames = unsafe { mashedup_get_device_buffer_frame_size(ptr) };
    if frames > 0 {
        Some(frames)
    } else {
        None
    }
}

/// Fast vectorized `dst[i] += src[i]` using Apple `vDSP_vadd` on macOS (NEON/AMX) and
/// auto-vectorized slice loop elsewhere.
#[inline]
pub fn mix_add_in_place(dst: &mut [f32], src: &[f32]) {
    let n = dst.len().min(src.len());
    if n == 0 {
        return;
    }
    #[cfg(target_os = "macos")]
    unsafe {
        vDSP_vadd(src.as_ptr(), 1, dst.as_ptr(), 1, dst.as_mut_ptr(), 1, n);
    }
    #[cfg(not(target_os = "macos"))]
    {
        for (d, &s) in dst[..n].iter_mut().zip(&src[..n]) {
            *d += s;
        }
    }
}

/// Fast vectorized `dst[i] += src[i] * gain` using Apple `vDSP_vsma` on macOS (NEON/AMX).
#[inline]
pub fn mix_add_scaled(dst: &mut [f32], src: &[f32], gain: f32) {
    let n = dst.len().min(src.len());
    if n == 0 || gain == 0.0 {
        return;
    }
    #[cfg(target_os = "macos")]
    unsafe {
        vDSP_vsma(
            src.as_ptr(),
            1,
            &gain as *const f32,
            dst.as_ptr(),
            1,
            dst.as_mut_ptr(),
            1,
            n,
        );
    }
    #[cfg(not(target_os = "macos"))]
    {
        for (d, &s) in dst[..n].iter_mut().zip(&src[..n]) {
            *d += s * gain;
        }
    }
}

/// Job function signature executed by a real-time worker thread on an exclusive `RtDeck` pointer.
pub type DeckJobFn = unsafe fn(deck_ptr: *mut c_void, bpm: f64, frames: usize, xf_gain: f32, needs_stem_taps: bool);

/// Cache-line-aligned per-worker communication slot (zero false sharing across Apple Silicon cores).
#[repr(align(128))]
struct WorkerSlot {
    state: AtomicU32,
    job_fn: AtomicPtr<c_void>,
    deck_ptr: AtomicPtr<c_void>,
    bpm_bits: AtomicU64,
    frames: AtomicUsize,
    xf_gain_bits: AtomicU32,
    needs_stem_taps: AtomicBool,
    #[cfg(target_os = "macos")]
    sem: u32,
    #[cfg(not(target_os = "macos"))]
    wake_mutex: std::sync::Mutex<bool>,
    #[cfg(not(target_os = "macos"))]
    wake_cv: std::sync::Condvar,
}

unsafe impl Send for WorkerSlot {}
unsafe impl Sync for WorkerSlot {}

impl WorkerSlot {
    fn new() -> Self {
        Self {
            state: AtomicU32::new(STATE_IDLE),
            job_fn: AtomicPtr::new(std::ptr::null_mut()),
            deck_ptr: AtomicPtr::new(std::ptr::null_mut()),
            bpm_bits: AtomicU64::new(124.0_f64.to_bits()),
            frames: AtomicUsize::new(0),
            xf_gain_bits: AtomicU32::new(1.0_f32.to_bits()),
            needs_stem_taps: AtomicBool::new(false),
            #[cfg(target_os = "macos")]
            sem: unsafe { mashedup_sem_create() },
            #[cfg(not(target_os = "macos"))]
            wake_mutex: std::sync::Mutex::new(false),
            #[cfg(not(target_os = "macos"))]
            wake_cv: std::sync::Condvar::new(),
        }
    }

    #[inline]
    fn signal(&self) {
        #[cfg(target_os = "macos")]
        unsafe {
            mashedup_sem_signal(self.sem);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let mut g = self.wake_mutex.lock().unwrap();
            *g = true;
            self.wake_cv.notify_one();
        }
    }

    #[inline]
    fn wait(&self) {
        #[cfg(target_os = "macos")]
        unsafe {
            mashedup_sem_wait(self.sem);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let mut g = self.wake_mutex.lock().unwrap();
            while !*g {
                g = self.wake_cv.wait(g).unwrap();
            }
            *g = false;
        }
    }
}

impl Drop for WorkerSlot {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        unsafe {
            mashedup_sem_destroy(self.sem);
        }
    }
}

struct WorkgroupCell(*mut c_void);
unsafe impl Send for WorkgroupCell {}

struct SharedPoolState {
    slots: [WorkerSlot; MAX_WORKERS],
    /// Current CoreAudio `os_workgroup_t` (retained by pool; mutex is ONLY locked on
    /// startup / device switches when `workgroup_gen` changes — NEVER on the RT audio thread!).
    workgroup: std::sync::Mutex<WorkgroupCell>,
    workgroup_gen: AtomicU64,
    sample_rate: AtomicU32,
    buffer_frames: AtomicU32,
}

unsafe impl Send for SharedPoolState {}
unsafe impl Sync for SharedPoolState {}

impl Drop for SharedPoolState {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        if let Ok(mut guard) = self.workgroup.lock() {
            let old = guard.0;
            guard.0 = std::ptr::null_mut();
            if !old.is_null() {
                unsafe { mashedup_workgroup_release(old) };
            }
        }
    }
}

/// Real-time 3-worker parallel deck rendering pool (CoreAudio thread + 3 workers = 4 decks on 4 P-cores).
pub struct RtDeckPool {
    shared: Arc<SharedPoolState>,
    handles: Vec<JoinHandle<()>>,
}

impl RtDeckPool {
    pub fn new(sample_rate: u32, buffer_frames: u32, device_name: Option<&str>) -> Self {
        #[cfg(target_os = "macos")]
        let wg_ptr = query_macos_workgroup(device_name);
        #[cfg(not(target_os = "macos"))]
        let wg_ptr: *mut c_void = {
            let _ = device_name;
            std::ptr::null_mut()
        };

        let shared = Arc::new(SharedPoolState {
            slots: std::array::from_fn(|_| WorkerSlot::new()),
            workgroup: std::sync::Mutex::new(WorkgroupCell(wg_ptr)),
            workgroup_gen: AtomicU64::new(if wg_ptr.is_null() { 0 } else { 1 }),
            sample_rate: AtomicU32::new(sample_rate.max(8000)),
            buffer_frames: AtomicU32::new(buffer_frames.max(64)),
        });

        let mut handles = Vec::with_capacity(MAX_WORKERS);
        for wi in 0..MAX_WORKERS {
            let shared_ref = Arc::clone(&shared);
            let h = thread::Builder::new()
                .name(format!("mashedup-rt-deck-{}", wi + 1))
                .spawn(move || worker_main(wi, shared_ref))
                .expect("Failed to spawn real-time audio deck worker");
            handles.push(h);
        }

        Self { shared, handles }
    }

    /// Rebind worker threads to a new CoreAudio output device's Audio Workgroup (called off-RT).
    pub fn reconfigure(&self, sample_rate: u32, buffer_frames: u32, device_name: Option<&str>) {
        self.shared
            .sample_rate
            .store(sample_rate.max(8000), Ordering::Release);
        self.shared
            .buffer_frames
            .store(buffer_frames.max(64), Ordering::Release);

        #[cfg(target_os = "macos")]
        {
            let new_wg = query_macos_workgroup(device_name);
            let old = {
                let mut guard = self.shared.workgroup.lock().unwrap();
                let prev = guard.0;
                guard.0 = new_wg;
                prev
            };
            self.shared.workgroup_gen.fetch_add(1, Ordering::Release);
            if !old.is_null() {
                unsafe { mashedup_workgroup_release(old) };
            }
            // Wake idle workers immediately (off-RT, before the new stream starts) so they join
            // the new device's Audio Workgroup and refresh Mach real-time timing before the first callback!
            for slot in &self.shared.slots {
                if slot.state.load(Ordering::Acquire) == STATE_IDLE {
                    slot.signal();
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = device_name;
        }
    }

    /// Dispatch `jobs` (`len` in `2..=4`) across the CoreAudio thread (`jobs[0]`) and
    /// `len - 1` real-time worker threads (`jobs[1..]`), returning only after all jobs complete.
    ///
    /// # Safety
    /// All `deck_ptr` pointers in `jobs` must be valid, disjoint `&mut RtDeck` pointers that
    /// remain live for the duration of this call.
    #[inline]
    pub unsafe fn run_batch(
        &self,
        job_fn: DeckJobFn,
        jobs: &[(*mut c_void, f64, usize, f32, bool)],
    ) {
        let count = jobs.len();
        if count == 0 {
            return;
        }
        if count == 1 {
            let (ptr, bpm, frames, xf, taps) = jobs[0];
            job_fn(ptr, bpm, frames, xf, taps);
            return;
        }

        let worker_jobs = (count - 1).min(MAX_WORKERS);
        let fn_ptr = job_fn as *mut c_void;

        // 1. Dispatch jobs[1..=worker_jobs] to workers via lock-free atomics + Mach semaphore
        for w in 0..worker_jobs {
            let (ptr, bpm, frames, xf, taps) = jobs[w + 1];
            let slot = &self.shared.slots[w];
            slot.job_fn.store(fn_ptr, Ordering::Relaxed);
            slot.deck_ptr.store(ptr, Ordering::Relaxed);
            slot.bpm_bits.store(bpm.to_bits(), Ordering::Relaxed);
            slot.frames.store(frames, Ordering::Relaxed);
            slot.xf_gain_bits.store(xf.to_bits(), Ordering::Relaxed);
            slot.needs_stem_taps.store(taps, Ordering::Relaxed);
            slot.state.store(STATE_READY, Ordering::Release);
            slot.signal();
        }

        // 2. Render jobs[0] right now on the CoreAudio I/O thread in parallel with workers!
        let (ptr0, bpm0, frames0, xf0, taps0) = jobs[0];
        job_fn(ptr0, bpm0, frames0, xf0, taps0);

        // 3. Spin-wait (Acquire) until all dispatched workers finish (sub-microsecond latency)
        for w in 0..worker_jobs {
            let slot = &self.shared.slots[w];
            let mut spins = 0u32;
            while slot.state.load(Ordering::Acquire) != STATE_DONE {
                std::hint::spin_loop();
                spins = spins.wrapping_add(1);
                if spins > 40_000 {
                    thread::yield_now();
                    spins = 0;
                }
            }
            slot.state.store(STATE_IDLE, Ordering::Relaxed);
        }
    }
}

impl Drop for RtDeckPool {
    fn drop(&mut self) {
        for slot in &self.shared.slots {
            slot.state.store(STATE_SHUTDOWN, Ordering::Release);
            slot.signal();
        }
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
    }
}

#[cfg(target_os = "macos")]
fn query_macos_workgroup(device_name: Option<&str>) -> *mut c_void {
    let c_name = device_name.and_then(|n| CString::new(n).ok());
    let ptr = c_name
        .as_ref()
        .map(|s| s.as_ptr())
        .unwrap_or(std::ptr::null());
    unsafe { mashedup_get_audio_workgroup(ptr) }
}

fn worker_main(worker_idx: usize, shared: Arc<SharedPoolState>) {
    #[cfg(target_os = "macos")]
    let mut joined_wg: *mut c_void = std::ptr::null_mut();
    #[cfg(target_os = "macos")]
    let mut join_token = [0u64; 16];
    #[cfg(target_os = "macos")]
    let mut seen_gen: u64 = u64::MAX;

    #[cfg(target_os = "macos")]
    {
        let sr = shared.sample_rate.load(Ordering::Acquire);
        let buf = shared.buffer_frames.load(Ordering::Acquire);
        unsafe { mashedup_set_realtime_thread(sr, buf) };
    }

    let slot = &shared.slots[worker_idx];

    loop {
        #[cfg(target_os = "macos")]
        {
            let cur_gen = shared.workgroup_gen.load(Ordering::Acquire);
            if cur_gen != seen_gen {
                seen_gen = cur_gen;
                if !joined_wg.is_null() {
                    unsafe {
                        mashedup_workgroup_leave(joined_wg, join_token.as_mut_ptr() as *mut c_void);
                        mashedup_workgroup_release(joined_wg);
                    }
                    joined_wg = std::ptr::null_mut();
                }
                let retained = {
                    let guard = shared.workgroup.lock().unwrap();
                    if guard.0.is_null() {
                        std::ptr::null_mut()
                    } else {
                        unsafe { mashedup_workgroup_retain(guard.0) }
                    }
                };
                if !retained.is_null() {
                    let rc = unsafe {
                        mashedup_workgroup_join(
                            retained,
                            join_token.as_mut_ptr() as *mut c_void,
                        )
                    };
                    if rc == 0 {
                        joined_wg = retained;
                    } else {
                        unsafe { mashedup_workgroup_release(retained) };
                    }
                }
                let sr = shared.sample_rate.load(Ordering::Acquire);
                let buf = shared.buffer_frames.load(Ordering::Acquire);
                unsafe { mashedup_set_realtime_thread(sr, buf) };
            }
        }

        slot.wait();

        let st = slot.state.load(Ordering::Acquire);
        if st == STATE_SHUTDOWN {
            break;
        }
        if st == STATE_READY {
            let fn_raw = slot.job_fn.load(Ordering::Relaxed);
            let deck_ptr = slot.deck_ptr.load(Ordering::Relaxed);
            let bpm = f64::from_bits(slot.bpm_bits.load(Ordering::Relaxed));
            let frames = slot.frames.load(Ordering::Relaxed);
            let xf_gain = f32::from_bits(slot.xf_gain_bits.load(Ordering::Relaxed));
            let taps = slot.needs_stem_taps.load(Ordering::Relaxed);

            if !fn_raw.is_null() && !deck_ptr.is_null() {
                unsafe {
                    let job: DeckJobFn = std::mem::transmute(fn_raw);
                    job(deck_ptr, bpm, frames, xf_gain, taps);
                }
            }
            slot.state.store(STATE_DONE, Ordering::Release);
        }
    }

    #[cfg(target_os = "macos")]
    if !joined_wg.is_null() {
        unsafe {
            mashedup_workgroup_leave(joined_wg, join_token.as_mut_ptr() as *mut c_void);
            mashedup_workgroup_release(joined_wg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vdsp_mix_helpers_match_scalar_reference() {
        let mut dst = vec![1.0_f32, -2.0, 0.5, 4.0];
        let src = vec![0.25_f32, 0.5, -0.5, 1.0];
        mix_add_in_place(&mut dst, &src);
        assert_eq!(dst, vec![1.25, -1.5, 0.0, 5.0]);

        mix_add_scaled(&mut dst, &src, 2.0);
        assert_eq!(dst, vec![1.75, -0.5, -1.0, 7.0]);
    }

    #[test]
    fn rt_pool_executes_four_disjoint_jobs_in_parallel() {
        let pool = RtDeckPool::new(48000, 512, None);
        let mut counters = [0u64; 4];

        unsafe fn bump(ptr: *mut c_void, bpm: f64, frames: usize, xf: f32, _taps: bool) {
            let slot = &mut *(ptr as *mut u64);
            *slot += (frames as u64) + (bpm as u64) + ((xf * 10.0) as u64);
        }

        for _ in 0..20 {
            let jobs = [
                (&mut counters[0] as *mut u64 as *mut c_void, 120.0, 512, 1.0, false),
                (&mut counters[1] as *mut u64 as *mut c_void, 124.0, 512, 0.5, true),
                (&mut counters[2] as *mut u64 as *mut c_void, 128.0, 512, 1.0, false),
                (&mut counters[3] as *mut u64 as *mut c_void, 130.0, 512, 0.0, false),
            ];
            unsafe { pool.run_batch(bump, &jobs) };
        }

        assert_eq!(counters[0], 20 * (512 + 120 + 10));
        assert_eq!(counters[1], 20 * (512 + 124 + 5));
        assert_eq!(counters[2], 20 * (512 + 128 + 10));
        assert_eq!(counters[3], 20 * (512 + 130));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_readonly_device_enumeration_is_fast_and_valid() {
        let t0 = std::time::Instant::now();
        let devices = list_macos_output_devices();
        let elapsed = t0.elapsed();
        for d in &devices {
            assert!(!d.name.is_empty());
            assert!(d.channels > 0);
            assert!(d.default_sample_rate >= 8000);
        }
        eprintln!(
            "list_macos_output_devices() found {} devices in {:?}: {:?}",
            devices.len(),
            elapsed,
            devices
        );
    }
}
