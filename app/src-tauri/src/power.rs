//! macOS display-sleep & screensaver prevention for live DJ performance and hardware controllers.
//!
//! macOS only resets its screensaver / display-sleep idle timer on keyboard, mouse, and trackpad
//! events — CoreMIDI (Pioneer DDJ-FLX10) and custom USB HID (NI Traktor Kontrol F1) input do not
//! count as user activity.
//!
//! `DisplayAwakeManager` prevents the screensaver and display sleep using macOS IOKit Power
//! Management (`IOPMLib`) in two complementary ways:
//!
//! 1. **Hardware controller activity** (`notify_hardware_activity`):
//!    - Wait-free single atomic store on the hot MIDI / F1 HID input path (zero latency impact).
//!    - Declares local user activity via `IOPMAssertionDeclareUserActivity(kIOPMUserActiveLocal)`
//!      (throttled to at most once every 5s), which resets macOS's idle timer and wakes a dimmed
//!      display immediately.
//!    - Holds `kIOPMAssertionTypePreventUserIdleDisplaySleep` for a 90-second sliding grace window
//!      after each hardware interaction so macOS Lock Screen / screensaver timers never trigger
//!      while tweaking knobs, browsing, or MIDI-learning.
//! 2. **Active audio playback / recording / previews** (`set_audio_active`):
//!    - Holds `kIOPMAssertionTypePreventUserIdleDisplaySleep` continuously while any deck/slot is
//!      active, queued, exiting/tailing, recording, or previewing audio.
//!    - Releases the assertion cleanly once playback stops and the hardware grace window expires,
//!      allowing normal macOS sleep & screensaver behavior when idle.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use mashedup_audio_engine::types::EngineTelemetry;

/// Minimum interval between `IOPMAssertionDeclareUserActivity` IPC calls during continuous
/// fader/knob/jog-wheel motion.
pub const USER_ACTIVITY_THROTTLE: Duration = Duration::from_secs(5);

/// How long to keep `PreventUserIdleDisplaySleep` held after the last hardware controller
/// event when no audio is playing.
pub const HARDWARE_ACTIVITY_HOLD: Duration = Duration::from_secs(90);

const DISPLAY_SLEEP_REASON: &str = "MashedUp live playback / hardware controller session";
const USER_ACTIVITY_REASON: &str = "MashedUp hardware controller activity";

/// Abstraction over OS power-management assertions so policy transitions can be unit-tested
/// deterministically without touching system power state.
pub trait PowerBackend: Send {
    /// Acquire a continuous display-sleep / screensaver prevention assertion.
    /// Returns `true` if the assertion is now active.
    fn acquire_display_sleep_assertion(&mut self, reason: &str) -> bool;

    /// Release the previously acquired display-sleep assertion, if held.
    fn release_display_sleep_assertion(&mut self);

    /// Declare local user activity (resets idle countdown and wakes a dimmed display).
    fn declare_user_activity(&mut self, reason: &str) -> bool;
}

/// Returns `true` if MashedUp is currently playing audio, recording, or previewing tracks/cues.
///
/// Note: `telemetry.playing` defaults to `true` so the master beat clock runs for quantized
/// triggers; we only treat deck playback as active when at least one lane actually has an active,
/// queued, exiting, or FX-tailing slot.
pub fn telemetry_requires_display_awake(telemetry: &EngineTelemetry) -> bool {
    let has_active_deck = telemetry.playing
        && telemetry.lanes.iter().any(|l| {
            l.active_slot.is_some()
                || l.queued_slot.is_some()
                || l.exiting_slot.is_some()
                || l.tailing_slot.is_some()
        });

    has_active_deck
        || telemetry.recording
        || telemetry.track_preview_playing
        || telemetry.cue_preview_loop_id.is_some()
}

struct Inner<B: PowerBackend> {
    backend: B,
    display_sleep_prevented: bool,
    last_hardware_activity: Option<Instant>,
    last_user_activity_ping: Option<Instant>,
}

/// Thread-safe coordinator for macOS display wake & screensaver prevention.
///
/// Call `notify_hardware_activity()` from any hardware input thread (wait-free atomic store) and
/// `set_audio_active()` on structural engine updates. Periodically invoke `sync()` from a
/// non-realtime background loop (e.g. `mashedup-telemetry-ui`) to perform the actual IOKit IPC.
pub struct DisplayAwakeManager<B: PowerBackend = PlatformPowerBackend> {
    hardware_activity_pending: AtomicBool,
    audio_active: AtomicBool,
    inner: Mutex<Inner<B>>,
}

impl DisplayAwakeManager<PlatformPowerBackend> {
    pub fn new() -> Self {
        Self::with_backend(PlatformPowerBackend::default())
    }
}

impl Default for DisplayAwakeManager<PlatformPowerBackend> {
    fn default() -> Self {
        Self::new()
    }
}

impl<B: PowerBackend> DisplayAwakeManager<B> {
    pub fn with_backend(backend: B) -> Self {
        Self {
            hardware_activity_pending: AtomicBool::new(false),
            audio_active: AtomicBool::new(false),
            inner: Mutex::new(Inner {
                backend,
                display_sleep_prevented: false,
                last_hardware_activity: None,
                last_user_activity_ping: None,
            }),
        }
    }

    /// Record physical hardware controller input (DDJ-FLX10 MIDI, Kontrol F1 HID, etc.).
    ///
    /// Lock-free, wait-free, allocation-free: safe to call at high frequency without delaying
    /// MIDI or HID dispatch.
    #[inline]
    pub fn notify_hardware_activity(&self) {
        self.hardware_activity_pending.store(true, Ordering::Release);
    }

    /// Returns `true` if new hardware input arrived since the last `sync()`.
    #[inline]
    pub fn has_pending_hardware_activity(&self) -> bool {
        self.hardware_activity_pending.load(Ordering::Acquire)
    }

    /// Update whether MashedUp has active audio playback, recording, or previews.
    #[inline]
    pub fn set_audio_active(&self, active: bool) {
        self.audio_active.store(active, Ordering::Release);
    }

    /// Reconcile OS power assertions with current audio & hardware activity state.
    pub fn sync(&self) {
        self.sync_at(Instant::now());
    }

    /// Deterministic time-parameterized version of `sync()` for unit testing.
    pub fn sync_at(&self, now: Instant) {
        let hw_event = self.hardware_activity_pending.swap(false, Ordering::AcqRel);
        let audio_active = self.audio_active.load(Ordering::Acquire);

        let Ok(mut inner) = self.inner.lock() else {
            return;
        };

        if hw_event {
            inner.last_hardware_activity = Some(now);
            let should_ping = inner
                .last_user_activity_ping
                .map_or(true, |last| now.saturating_duration_since(last) >= USER_ACTIVITY_THROTTLE);
            if should_ping {
                let _ = inner.backend.declare_user_activity(USER_ACTIVITY_REASON);
                inner.last_user_activity_ping = Some(now);
            }
        }

        let hw_recent = inner
            .last_hardware_activity
            .is_some_and(|last| now.saturating_duration_since(last) < HARDWARE_ACTIVITY_HOLD);
        let should_prevent_sleep = audio_active || hw_recent;

        if should_prevent_sleep && !inner.display_sleep_prevented {
            if inner
                .backend
                .acquire_display_sleep_assertion(DISPLAY_SLEEP_REASON)
            {
                inner.display_sleep_prevented = true;
            }
        } else if !should_prevent_sleep && inner.display_sleep_prevented {
            inner.backend.release_display_sleep_assertion();
            inner.display_sleep_prevented = false;
        }
    }

    /// Explicitly release any active display-sleep assertion (also executed on `Drop`).
    pub fn release(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            if inner.display_sleep_prevented {
                inner.backend.release_display_sleep_assertion();
                inner.display_sleep_prevented = false;
            }
        }
    }
}

impl<B: PowerBackend> Drop for DisplayAwakeManager<B> {
    fn drop(&mut self) {
        if let Ok(inner) = self.inner.get_mut() {
            if inner.display_sleep_prevented {
                inner.backend.release_display_sleep_assertion();
                inner.display_sleep_prevented = false;
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::c_void;
    use std::ptr;

    use super::PowerBackend;

    type CFStringRef = *const c_void;
    type IOPMAssertionID = u32;
    type IOPMAssertionLevel = u32;
    type IOPMUserActiveType = u32;
    type IOReturn = i32;

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_IO_RETURN_SUCCESS: IOReturn = 0;
    const K_IOPM_NULL_ASSERTION_ID: IOPMAssertionID = 0;
    const K_IOPM_ASSERTION_LEVEL_ON: IOPMAssertionLevel = 255;
    const K_IOPM_USER_ACTIVE_LOCAL: IOPMUserActiveType = 0;

    /// Matches Apple's `kIOPMAssertionTypePreventUserIdleDisplaySleep`.
    const PREVENT_USER_IDLE_DISPLAY_SLEEP: &str = "PreventUserIdleDisplaySleep";

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithBytes(
            alloc: *const c_void,
            bytes: *const u8,
            num_bytes: isize,
            encoding: u32,
            is_external_representation: u8,
        ) -> CFStringRef;
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOPMAssertionCreateWithName(
            assertion_type: CFStringRef,
            assertion_level: IOPMAssertionLevel,
            assertion_name: CFStringRef,
            assertion_id: *mut IOPMAssertionID,
        ) -> IOReturn;

        fn IOPMAssertionDeclareUserActivity(
            assertion_name: CFStringRef,
            user_type: IOPMUserActiveType,
            assertion_id: *mut IOPMAssertionID,
        ) -> IOReturn;

        fn IOPMAssertionRelease(assertion_id: IOPMAssertionID) -> IOReturn;
    }

    /// RAII wrapper around an owned `CFStringRef` to guarantee `CFRelease` on every exit path.
    struct OwnedCfString(CFStringRef);

    impl OwnedCfString {
        fn from_str(s: &str) -> Option<Self> {
            let bytes = s.as_bytes();
            let cf = unsafe {
                CFStringCreateWithBytes(
                    ptr::null(),
                    bytes.as_ptr(),
                    bytes.len() as isize,
                    K_CF_STRING_ENCODING_UTF8,
                    0,
                )
            };
            if cf.is_null() {
                None
            } else {
                Some(Self(cf))
            }
        }

        fn as_ptr(&self) -> CFStringRef {
            self.0
        }
    }

    impl Drop for OwnedCfString {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    /// macOS IOKit Power Management backend (`IOPMLib`).
    #[derive(Default)]
    pub struct PlatformPowerBackend {
        display_assertion_id: IOPMAssertionID,
        user_activity_assertion_id: IOPMAssertionID,
    }

    impl PowerBackend for PlatformPowerBackend {
        fn acquire_display_sleep_assertion(&mut self, reason: &str) -> bool {
            if self.display_assertion_id != K_IOPM_NULL_ASSERTION_ID {
                return true;
            }
            let Some(cf_type) = OwnedCfString::from_str(PREVENT_USER_IDLE_DISPLAY_SLEEP) else {
                return false;
            };
            let Some(cf_reason) = OwnedCfString::from_str(reason) else {
                return false;
            };
            let mut id: IOPMAssertionID = K_IOPM_NULL_ASSERTION_ID;
            let status = unsafe {
                IOPMAssertionCreateWithName(
                    cf_type.as_ptr(),
                    K_IOPM_ASSERTION_LEVEL_ON,
                    cf_reason.as_ptr(),
                    &mut id,
                )
            };
            if status == K_IO_RETURN_SUCCESS && id != K_IOPM_NULL_ASSERTION_ID {
                self.display_assertion_id = id;
                true
            } else {
                false
            }
        }

        fn release_display_sleep_assertion(&mut self) {
            if self.display_assertion_id != K_IOPM_NULL_ASSERTION_ID {
                let id = self.display_assertion_id;
                self.display_assertion_id = K_IOPM_NULL_ASSERTION_ID;
                unsafe {
                    let _ = IOPMAssertionRelease(id);
                }
            }
        }

        fn declare_user_activity(&mut self, reason: &str) -> bool {
            let Some(cf_reason) = OwnedCfString::from_str(reason) else {
                return false;
            };
            // Apple docs: pass the previous AssertionID back in on subsequent calls so IOKit
            // renews/tracks user activity without leaking assertions.
            let status = unsafe {
                IOPMAssertionDeclareUserActivity(
                    cf_reason.as_ptr(),
                    K_IOPM_USER_ACTIVE_LOCAL,
                    &mut self.user_activity_assertion_id,
                )
            };
            status == K_IO_RETURN_SUCCESS
        }
    }

    impl Drop for PlatformPowerBackend {
        fn drop(&mut self) {
            self.release_display_sleep_assertion();
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod fallback {
    use super::PowerBackend;

    #[derive(Default)]
    pub struct PlatformPowerBackend;

    impl PowerBackend for PlatformPowerBackend {
        fn acquire_display_sleep_assertion(&mut self, _reason: &str) -> bool {
            false
        }
        fn release_display_sleep_assertion(&mut self) {}
        fn declare_user_activity(&mut self, _reason: &str) -> bool {
            false
        }
    }
}

#[cfg(target_os = "macos")]
pub use macos::PlatformPowerBackend;
#[cfg(not(target_os = "macos"))]
pub use fallback::PlatformPowerBackend;

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Default, Debug)]
    struct MockLog {
        acquires: usize,
        releases: usize,
        user_activity_pings: usize,
        currently_held: bool,
    }

    #[derive(Clone, Default)]
    struct MockPowerBackend {
        log: Arc<Mutex<MockLog>>,
    }

    impl PowerBackend for MockPowerBackend {
        fn acquire_display_sleep_assertion(&mut self, _reason: &str) -> bool {
            let mut log = self.log.lock().unwrap();
            log.acquires += 1;
            log.currently_held = true;
            true
        }

        fn release_display_sleep_assertion(&mut self) {
            let mut log = self.log.lock().unwrap();
            log.releases += 1;
            log.currently_held = false;
        }

        fn declare_user_activity(&mut self, _reason: &str) -> bool {
            let mut log = self.log.lock().unwrap();
            log.user_activity_pings += 1;
            true
        }
    }

    #[test]
    fn idle_app_does_not_acquire_display_assertion() {
        let backend = MockPowerBackend::default();
        let log = Arc::clone(&backend.log);
        let mgr = DisplayAwakeManager::with_backend(backend);
        let t0 = Instant::now();

        mgr.sync_at(t0);
        mgr.sync_at(t0 + Duration::from_secs(30));

        let s = log.lock().unwrap();
        assert_eq!(s.acquires, 0);
        assert_eq!(s.releases, 0);
        assert_eq!(s.user_activity_pings, 0);
        assert!(!s.currently_held);
    }

    #[test]
    fn hardware_activity_throttles_user_pings_and_releases_after_grace_window() {
        let backend = MockPowerBackend::default();
        let log = Arc::clone(&backend.log);
        let mgr = DisplayAwakeManager::with_backend(backend);
        let t0 = Instant::now();

        // First FLX10 touch acquires display assertion and pings user activity.
        mgr.notify_hardware_activity();
        mgr.sync_at(t0);
        {
            let s = log.lock().unwrap();
            assert_eq!(s.acquires, 1);
            assert_eq!(s.user_activity_pings, 1);
            assert!(s.currently_held);
        }

        // Rapid fader moves within 5s throttle window do NOT spam IOKit.
        mgr.notify_hardware_activity();
        mgr.sync_at(t0 + Duration::from_secs(2));
        {
            let s = log.lock().unwrap();
            assert_eq!(s.acquires, 1);
            assert_eq!(s.user_activity_pings, 1);
            assert!(s.currently_held);
        }

        // Touch after throttle window refreshes user activity without re-acquiring display assertion.
        let t_refresh = t0 + USER_ACTIVITY_THROTTLE + Duration::from_secs(1);
        mgr.notify_hardware_activity();
        mgr.sync_at(t_refresh);
        {
            let s = log.lock().unwrap();
            assert_eq!(s.acquires, 1);
            assert_eq!(s.user_activity_pings, 2);
            assert!(s.currently_held);
        }

        // Still held just before grace window expires.
        mgr.sync_at(t_refresh + HARDWARE_ACTIVITY_HOLD - Duration::from_secs(1));
        assert!(log.lock().unwrap().currently_held);

        // Released once grace window elapses with no further input.
        mgr.sync_at(t_refresh + HARDWARE_ACTIVITY_HOLD);
        {
            let s = log.lock().unwrap();
            assert_eq!(s.releases, 1);
            assert!(!s.currently_held);
        }
    }

    #[test]
    fn audio_playback_keeps_display_awake_until_stopped_and_dropped() {
        let backend = MockPowerBackend::default();
        let log = Arc::clone(&backend.log);
        let t0 = Instant::now();

        {
            let mgr = DisplayAwakeManager::with_backend(backend);
            mgr.set_audio_active(true);
            mgr.sync_at(t0);
            assert!(log.lock().unwrap().currently_held);

            // Even hours later with zero controller input, playback keeps display awake.
            mgr.sync_at(t0 + Duration::from_secs(3600));
            assert!(log.lock().unwrap().currently_held);
            assert_eq!(log.lock().unwrap().acquires, 1);
            assert_eq!(log.lock().unwrap().releases, 0);

            // Stopping playback releases immediately when no recent hardware activity.
            mgr.set_audio_active(false);
            mgr.sync_at(t0 + Duration::from_secs(3601));
            assert!(!log.lock().unwrap().currently_held);
            assert_eq!(log.lock().unwrap().releases, 1);

            // Re-acquiring and dropping releases automatically on Drop.
            mgr.set_audio_active(true);
            mgr.sync_at(t0 + Duration::from_secs(3602));
            assert!(log.lock().unwrap().currently_held);
        }

        let s = log.lock().unwrap();
        assert!(!s.currently_held);
        assert_eq!(s.acquires, 2);
        assert_eq!(s.releases, 2);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_iokit_assertions_succeed_and_release_cleanly() {
        let mut backend = PlatformPowerBackend::default();
        assert!(backend.acquire_display_sleep_assertion("MashedUp unit test display assertion"));
        assert!(backend.declare_user_activity("MashedUp unit test user activity"));
        backend.release_display_sleep_assertion();
    }
}
