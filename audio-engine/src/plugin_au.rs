//! Safe Rust wrapper around the native macOS Audio Unit (AUv2/AUv3) Objective-C host
//! (`native/macos_au_host.m`) + shared macOS main-thread / floating `NSWindow` FFI helpers.

use std::ffi::{c_char, c_void, CStr, CString};

use anyhow::{anyhow, Result};

use crate::plugin::{
    PluginCategory, PluginDescriptor, PluginFormat, PluginMidiEvent, PluginParamInfo,
    PluginTransportInfo,
};

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Clone, Copy)]
struct MashedupAuDescriptorRaw {
    au_type: u32,
    au_subtype: u32,
    au_manufacturer: u32,
    is_instrument: u8,
    has_custom_ui: u8,
    _pad: [u8; 2],
    name: [c_char; 128],
    manufacturer: [c_char; 128],
    version: [c_char; 32],
}

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Clone, Copy)]
struct MashedupAuParamInfoRaw {
    address: u64,
    min_value: f32,
    max_value: f32,
    value: f32,
    name: [c_char; 128],
    unit: [c_char; 32],
}

#[cfg(target_os = "macos")]
pub type WindowCloseCallback = extern "C" fn(*mut c_void);

#[cfg(target_os = "macos")]
pub type MainThreadCallback = extern "C" fn(*mut c_void);

#[cfg(target_os = "macos")]
extern "C" {
    fn mashedup_au_scan(out_list: *mut MashedupAuDescriptorRaw, max_count: u32) -> u32;

    fn mashedup_au_create(
        au_type: u32,
        au_subtype: u32,
        au_manufacturer: u32,
        sample_rate: f64,
        max_frames: u32,
        err_buf: *mut c_char,
        err_len: usize,
    ) -> *mut c_void;

    fn mashedup_au_process(
        inst_ptr: *mut c_void,
        in_l: *const f32,
        in_r: *const f32,
        out_l: *mut f32,
        out_r: *mut f32,
        frames: u32,
        transport: *const PluginTransportInfo,
        midi_events: *const PluginMidiEvent,
        midi_count: u32,
    ) -> i32;

    fn mashedup_au_reset(inst_ptr: *mut c_void);
    fn mashedup_au_get_latency_samples(inst_ptr: *mut c_void) -> u32;
    fn mashedup_au_open_editor(inst_ptr: *mut c_void, title_utf8: *const c_char) -> i32;
    fn mashedup_au_close_editor(inst_ptr: *mut c_void);
    fn mashedup_au_is_editor_open(inst_ptr: *mut c_void) -> u8;
    fn mashedup_au_get_state(inst_ptr: *mut c_void, out_len: *mut usize) -> *mut u8;
    fn mashedup_au_free_bytes(ptr: *mut u8);
    fn mashedup_au_set_state(inst_ptr: *mut c_void, bytes: *const u8, len: usize) -> i32;
    fn mashedup_au_get_params(
        inst_ptr: *mut c_void,
        out_list: *mut MashedupAuParamInfoRaw,
        max_count: u32,
    ) -> u32;
    fn mashedup_au_set_param(inst_ptr: *mut c_void, address: u64, value: f32) -> i32;
    fn mashedup_au_destroy(inst_ptr: *mut c_void);

    // Shared macOS main-thread / floating NSWindow / CFBundle helpers used by plugin_vst3.rs
    pub(crate) fn mashedup_run_on_main_sync(func: MainThreadCallback, ctx: *mut c_void);
    pub(crate) fn mashedup_vst3_window_open(
        title_utf8: *const c_char,
        width: i32,
        height: i32,
        on_close: Option<WindowCloseCallback>,
        close_ctx: *mut c_void,
        out_ns_view: *mut *mut c_void,
    ) -> *mut c_void;
    pub(crate) fn mashedup_vst3_window_resize(win_ptr: *mut c_void, width: i32, height: i32);
    pub(crate) fn mashedup_vst3_window_bring_to_front(win_ptr: *mut c_void);
    pub(crate) fn mashedup_vst3_window_is_open(win_ptr: *mut c_void) -> u8;
    pub(crate) fn mashedup_vst3_window_close(win_ptr: *mut c_void);
    pub(crate) fn mashedup_vst3_load_bundle(
        path_utf8: *const c_char,
        out_get_factory: *mut *mut c_void,
        err_buf: *mut c_char,
        err_len: usize,
    ) -> *mut c_void;
}

fn fourcc_to_hex(v: u32) -> String {
    format!("{v:08x}")
}

fn cbuf_to_string(buf: &[c_char]) -> String {
    unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .trim()
        .to_string()
}

/// Discover all installed macOS Audio Unit Effects (`aufx`, `aumf`) and Instruments (`aumu`).
#[cfg(target_os = "macos")]
pub fn scan_au_plugins() -> Vec<PluginDescriptor> {
    let mut raw = vec![
        MashedupAuDescriptorRaw {
            au_type: 0,
            au_subtype: 0,
            au_manufacturer: 0,
            is_instrument: 0,
            has_custom_ui: 0,
            _pad: [0; 2],
            name: [0; 128],
            manufacturer: [0; 128],
            version: [0; 32],
        };
        1024
    ];

    let count = unsafe { mashedup_au_scan(raw.as_mut_ptr(), raw.len() as u32) } as usize;
    let mut out = Vec::with_capacity(count);
    for item in raw.iter().take(count.min(raw.len())) {
        let name = cbuf_to_string(&item.name);
        if name.is_empty() {
            continue;
        }
        let manufacturer = cbuf_to_string(&item.manufacturer);
        let version = cbuf_to_string(&item.version);
        let id = format!(
            "au:{}:{}:{}",
            fourcc_to_hex(item.au_type),
            fourcc_to_hex(item.au_subtype),
            fourcc_to_hex(item.au_manufacturer)
        );
        out.push(PluginDescriptor {
            id,
            format: PluginFormat::Au,
            category: if item.is_instrument != 0 {
                PluginCategory::Instrument
            } else {
                PluginCategory::Effect
            },
            name,
            manufacturer,
            version,
            path: None,
            au_type: item.au_type,
            au_subtype: item.au_subtype,
            au_manufacturer: item.au_manufacturer,
            vst3_cid: None,
            has_custom_ui: item.has_custom_ui != 0,
        });
    }
    out
}

#[cfg(not(target_os = "macos"))]
pub fn scan_au_plugins() -> Vec<PluginDescriptor> {
    Vec::new()
}

/// Live hosted macOS Audio Unit (`AUAudioUnit`) instance.
pub struct AuPluginInstance {
    #[cfg(target_os = "macos")]
    ptr: *mut c_void,
}

unsafe impl Send for AuPluginInstance {}
unsafe impl Sync for AuPluginInstance {}

impl AuPluginInstance {
    #[cfg(target_os = "macos")]
    pub fn create(
        au_type: u32,
        au_subtype: u32,
        au_manufacturer: u32,
        sample_rate: f64,
        max_frames: u32,
    ) -> Result<Self> {
        let mut err_buf = [0 as c_char; 512];
        let ptr = unsafe {
            mashedup_au_create(
                au_type,
                au_subtype,
                au_manufacturer,
                sample_rate,
                max_frames,
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        if ptr.is_null() {
            let msg = cbuf_to_string(&err_buf);
            return Err(anyhow!(
                "Failed to instantiate Audio Unit: {}",
                if msg.is_empty() { "unknown error" } else { &msg }
            ));
        }
        Ok(Self { ptr })
    }

    #[cfg(not(target_os = "macos"))]
    pub fn create(
        _au_type: u32,
        _au_subtype: u32,
        _au_manufacturer: u32,
        _sample_rate: f64,
        _max_frames: u32,
    ) -> Result<Self> {
        Err(anyhow!("Audio Units are only supported on macOS"))
    }

    #[inline]
    pub fn process_rt(
        &self,
        in_l: &[f32],
        in_r: &[f32],
        out_l: &mut [f32],
        out_r: &mut [f32],
        frames: usize,
        transport: &PluginTransportInfo,
        midi: &[PluginMidiEvent],
    ) {
        #[cfg(target_os = "macos")]
        {
            let in_l_ptr = if in_l.len() >= frames {
                in_l.as_ptr()
            } else {
                std::ptr::null()
            };
            let in_r_ptr = if in_r.len() >= frames {
                in_r.as_ptr()
            } else {
                std::ptr::null()
            };
            let midi_ptr = if midi.is_empty() {
                std::ptr::null()
            } else {
                midi.as_ptr()
            };
            unsafe {
                let _ = mashedup_au_process(
                    self.ptr,
                    in_l_ptr,
                    in_r_ptr,
                    out_l.as_mut_ptr(),
                    out_r.as_mut_ptr(),
                    frames as u32,
                    transport as *const PluginTransportInfo,
                    midi_ptr,
                    midi.len() as u32,
                );
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (in_l, in_r, transport, midi);
            out_l[..frames].fill(0.0);
            out_r[..frames].fill(0.0);
        }
    }

    pub fn open_editor(&self, title: &str) -> Result<()> {
        #[cfg(target_os = "macos")]
        {
            let c_title = CString::new(title).unwrap_or_else(|_| CString::new("Audio Unit").unwrap());
            let rc = unsafe { mashedup_au_open_editor(self.ptr, c_title.as_ptr()) };
            if rc != 0 {
                return Err(anyhow!("Failed to open Audio Unit editor (rc={rc})"));
            }
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = title;
            Err(anyhow!("Audio Units are only supported on macOS"))
        }
    }

    pub fn close_editor(&self) {
        #[cfg(target_os = "macos")]
        unsafe {
            mashedup_au_close_editor(self.ptr);
        }
    }

    pub fn is_editor_open(&self) -> bool {
        #[cfg(target_os = "macos")]
        unsafe {
            mashedup_au_is_editor_open(self.ptr) != 0
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    pub fn latency_samples(&self) -> u32 {
        #[cfg(target_os = "macos")]
        unsafe {
            mashedup_au_get_latency_samples(self.ptr)
        }
        #[cfg(not(target_os = "macos"))]
        {
            0
        }
    }

    pub fn reset(&self) {
        #[cfg(target_os = "macos")]
        unsafe {
            mashedup_au_reset(self.ptr);
        }
    }

    pub fn get_state_bytes(&self) -> Result<Vec<u8>> {
        #[cfg(target_os = "macos")]
        unsafe {
            let mut len: usize = 0;
            let ptr = mashedup_au_get_state(self.ptr, &mut len);
            if ptr.is_null() || len == 0 {
                return Ok(Vec::new());
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let out = slice.to_vec();
            mashedup_au_free_bytes(ptr);
            Ok(out)
        }
        #[cfg(not(target_os = "macos"))]
        {
            Ok(Vec::new())
        }
    }

    pub fn set_state_bytes(&self, bytes: &[u8]) -> Result<()> {
        #[cfg(target_os = "macos")]
        {
            if bytes.is_empty() {
                return Ok(());
            }
            let rc = unsafe { mashedup_au_set_state(self.ptr, bytes.as_ptr(), bytes.len()) };
            if rc != 0 {
                return Err(anyhow!("Failed to restore Audio Unit state (rc={rc})"));
            }
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = bytes;
            Ok(())
        }
    }

    pub fn list_parameters(&self) -> Vec<PluginParamInfo> {
        #[cfg(target_os = "macos")]
        {
            let mut raw = vec![
                MashedupAuParamInfoRaw {
                    address: 0,
                    min_value: 0.0,
                    max_value: 1.0,
                    value: 0.0,
                    name: [0; 128],
                    unit: [0; 32],
                };
                512
            ];
            let count = unsafe { mashedup_au_get_params(self.ptr, raw.as_mut_ptr(), raw.len() as u32) } as usize;
            let mut out = Vec::with_capacity(count);
            for p in raw.iter().take(count.min(raw.len())) {
                out.push(PluginParamInfo {
                    id: p.address,
                    name: cbuf_to_string(&p.name),
                    unit: cbuf_to_string(&p.unit),
                    min: p.min_value,
                    max: p.max_value,
                    value: p.value,
                });
            }
            out
        }
        #[cfg(not(target_os = "macos"))]
        {
            Vec::new()
        }
    }

    pub fn set_parameter(&self, id: u64, value: f32) -> Result<()> {
        #[cfg(target_os = "macos")]
        {
            let rc = unsafe { mashedup_au_set_param(self.ptr, id, value) };
            if rc != 0 {
                return Err(anyhow!("Failed to set AU parameter {id} (rc={rc})"));
            }
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (id, value);
            Ok(())
        }
    }
}

impl Drop for AuPluginInstance {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        if !self.ptr.is_null() {
            unsafe {
                mashedup_au_destroy(self.ptr);
            }
            self.ptr = std::ptr::null_mut();
        }
    }
}
