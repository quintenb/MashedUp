//! Native macOS VST3 real-time plugin scanner & COM host built on the MIT/Apache `vst3` crate.
//!
//! Supports:
//! - Recursive discovery of `.vst3` bundles in `/Library/Audio/Plug-Ins/VST3` and
//!   `~/Library/Audio/Plug-Ins/VST3` (fast-path `moduleinfo.json` + fallback `CFBundle` +
//!   `GetPluginFactory` / `IPluginFactory2`).
//! - Single-component & split-component VST3 plugins (`IComponent`, `IAudioProcessor`,
//!   `IEditController`, `IConnectionPoint`, `IComponentHandler`).
//! - Strict zero-allocation real-time `IAudioProcessor::process` with live `ProcessContext`
//!   (tempo, musical beat/bar position, time signature, playing flag), MIDI NoteOn/NoteOff/CC
//!   events (`IEventList`), and lock-free UI->RT parameter updates (`IParameterChanges`).
//! - Native floating macOS `NSWindow` plugin editor hosting (`IPlugView::attached(ns_view, "NSView")`
//!   + `IPlugFrame::resizeView`).
//! - Binary `IBStream` component + controller state save/restore.

use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use anyhow::{anyhow, Result};
use rtrb::{Consumer, Producer, RingBuffer};
use vst3::Steinberg::Vst::{
    AudioBusBuffers, AudioBusBuffers__type0, BusDirections_, Event, Event_, Event__type0,
    IComponent, IComponentHandler, IComponentHandlerTrait, IComponentTrait, IConnectionPoint,
    IConnectionPointTrait, IEditController, IEditControllerTrait, IEventList, IEventListTrait,
    IHostApplication, IHostApplicationTrait, IParamValueQueue, IParamValueQueueTrait,
    IParameterChanges, IParameterChangesTrait, MediaTypes_, NoteOffEvent, NoteOnEvent, ParamID,
    ParamValue, ParameterInfo, ProcessContext, ProcessContext_, ProcessData, ProcessModes_,
    ProcessSetup, SymbolicSampleSizes_, IAudioProcessor, IAudioProcessorTrait,
};
use vst3::Steinberg::{
    int32, int64, kInvalidArgument, kNotImplemented, kResultOk, tresult, FUnknown, IBStream,
    IBStreamTrait, IPlugFrame, IPlugFrameTrait, IPlugView, IPlugViewTrait, IPluginBaseTrait,
    IPluginFactory, IPluginFactory2, IPluginFactory2Trait, IPluginFactoryTrait, PClassInfo,
    PClassInfo2, PFactoryInfo, TUID, ViewRect,
};
use vst3::{Class, ComPtr, ComWrapper, Interface};

use crate::plugin::{
    PluginCategory, PluginDescriptor, PluginFormat, PluginMidiEvent, PluginParamInfo,
    PluginTransportInfo,
};

#[cfg(target_os = "macos")]
use crate::plugin_au::{
    mashedup_run_on_main_sync, mashedup_vst3_load_bundle, mashedup_vst3_window_bring_to_front,
    mashedup_vst3_window_close, mashedup_vst3_window_is_open, mashedup_vst3_window_open,
    mashedup_vst3_window_resize,
};

const MAX_RT_MIDI_EVENTS: usize = 128;
const MAX_RT_PARAM_QUEUES: usize = 64;

// -----------------------------------------------------------------------------
// Global loaded `.vst3` CFBundle cache (keeps bundles loaded & bundleEntry called once)
// -----------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct LoadedBundleEntry {
    _bundle_ref: *mut c_void,
    get_factory_fn: unsafe extern "C" fn() -> *mut IPluginFactory,
}
unsafe impl Send for LoadedBundleEntry {}
unsafe impl Sync for LoadedBundleEntry {}

fn bundle_cache() -> &'static Mutex<HashMap<PathBuf, LoadedBundleEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, LoadedBundleEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(target_os = "macos")]
fn get_or_load_factory(bundle_path: &Path) -> Result<ComPtr<IPluginFactory>> {
    let canonical = std::fs::canonicalize(bundle_path).unwrap_or_else(|_| bundle_path.to_path_buf());
    let entry = {
        let mut guard = bundle_cache().lock().unwrap();
        if let Some(&existing) = guard.get(&canonical) {
            existing
        } else {
            let path_str = canonical
                .to_str()
                .ok_or_else(|| anyhow!("Non-UTF8 VST3 bundle path"))?;
            let c_path = CString::new(path_str)?;
            let mut raw_fn: *mut c_void = std::ptr::null_mut();
            let mut err_buf = [0 as c_char; 512];
            let bundle_ref = unsafe {
                mashedup_vst3_load_bundle(
                    c_path.as_ptr(),
                    &mut raw_fn,
                    err_buf.as_mut_ptr(),
                    err_buf.len(),
                )
            };
            if bundle_ref.is_null() || raw_fn.is_null() {
                let detail = unsafe { std::ffi::CStr::from_ptr(err_buf.as_ptr()) }
                    .to_string_lossy()
                    .trim()
                    .to_string();
                return Err(if detail.is_empty() {
                    anyhow!("Failed to load VST3 bundle: {}", canonical.display())
                } else {
                    anyhow!(
                        "Failed to load VST3 bundle {}: {}",
                        canonical.display(),
                        detail
                    )
                });
            }
            let get_factory_fn: unsafe extern "C" fn() -> *mut IPluginFactory =
                unsafe { std::mem::transmute(raw_fn) };
            let loaded = LoadedBundleEntry {
                _bundle_ref: bundle_ref,
                get_factory_fn,
            };
            guard.insert(canonical.clone(), loaded);
            loaded
        }
    };

    let raw_factory = unsafe { (entry.get_factory_fn)() };
    if raw_factory.is_null() {
        return Err(anyhow!(
            "VST3 GetPluginFactory returned null for {}",
            bundle_path.display()
        ));
    }
    let factory = unsafe { ComPtr::from_raw(raw_factory) }
        .ok_or_else(|| anyhow!("Invalid VST3 IPluginFactory pointer"))?;
    Ok(factory)
}

#[cfg(not(target_os = "macos"))]
fn get_or_load_factory(_bundle_path: &Path) -> Result<ComPtr<IPluginFactory>> {
    Err(anyhow!("VST3 bundle loading is only configured for macOS"))
}

// -----------------------------------------------------------------------------
// TUID / String helpers
// -----------------------------------------------------------------------------

fn tuid_to_hex(cid: &TUID) -> String {
    let mut s = String::with_capacity(32);
    for &b in cid.iter() {
        s.push_str(&format!("{:02x}", b as u8));
    }
    s
}

fn hex_to_tuid(hex: &str) -> Result<TUID> {
    let clean: String = hex.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if clean.len() != 32 {
        return Err(anyhow!("Invalid VST3 CID hex length: {}", clean.len()));
    }
    let mut out: TUID = [0; 16];
    for i in 0..16 {
        let byte = u8::from_str_radix(&clean[i * 2..i * 2 + 2], 16)
            .map_err(|e| anyhow!("Invalid VST3 CID hex: {e}"))?;
        out[i] = byte as c_char;
    }
    Ok(out)
}

fn c_array_to_string(buf: &[c_char]) -> String {
    let bytes: Vec<u8> = buf
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).trim().to_string()
}

fn utf16_array_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len]).trim().to_string()
}

fn classify_vst3_subcategories(subcats: &str) -> Option<PluginCategory> {
    let lower = subcats.to_ascii_lowercase();
    if lower.contains("instrument") || lower.contains("synth") || lower.contains("sampler") {
        Some(PluginCategory::Instrument)
    } else if lower.contains("fx")
        || lower.contains("effect")
        || lower.contains("filter")
        || lower.contains("dynamics")
        || lower.contains("delay")
        || lower.contains("reverb")
        || lower.contains("modulation")
        || lower.contains("distortion")
        || lower.contains("eq")
        || lower.contains("mastering")
        || lower.contains("spatial")
        || lower.contains("pitch")
        || lower.contains("restoration")
        || lower.contains("tools")
        || lower.contains("analyzer")
    {
        Some(PluginCategory::Effect)
    } else {
        None
    }
}

// -----------------------------------------------------------------------------
// VST3 Bundle Discovery
// -----------------------------------------------------------------------------

fn collect_vst3_bundles(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let is_vst3 = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("vst3"))
            .unwrap_or(false);
        if is_vst3 {
            out.push(path);
        } else {
            // Recurse into vendor subfolders (e.g., /Library/Audio/Plug-Ins/VST3/Lunacy/)
            collect_vst3_bundles(&path, out);
        }
    }
}

fn try_scan_moduleinfo_json(bundle_path: &Path) -> Option<Vec<PluginDescriptor>> {
    let json_path = bundle_path.join("Contents/Resources/moduleinfo.json");
    let raw = std::fs::read_to_string(&json_path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;

    let factory_vendor = val
        .get("Factory Info")
        .and_then(|f| f.get("Vendor"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let classes = val.get("Classes")?.as_array()?;
    let mut results = Vec::new();
    let path_str = bundle_path.to_string_lossy().to_string();

    for cls in classes {
        let category_str = cls.get("Category").and_then(|v| v.as_str()).unwrap_or("");
        if category_str != "Audio Module Class" {
            continue;
        }
        let Some(cid_raw) = cls.get("CID").and_then(|v| v.as_str()) else {
            continue;
        };
        let cid_clean: String = cid_raw
            .chars()
            .filter(|c| c.is_ascii_hexdigit())
            .collect::<String>()
            .to_ascii_lowercase();
        if cid_clean.len() != 32 {
            continue;
        }

        let name = cls
            .get("Name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if name.is_empty() {
            continue;
        }
        let vendor = cls
            .get("Vendor")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&factory_vendor)
            .trim()
            .to_string();
        let version = cls
            .get("Version")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();

        let subcats: String = match cls.get("Sub Categories") {
            Some(serde_json::Value::Array(arr)) => arr
                .iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join("|"),
            Some(serde_json::Value::String(s)) => s.clone(),
            _ => String::new(),
        };

        let category = classify_vst3_subcategories(&subcats).unwrap_or(PluginCategory::Effect);

        results.push(PluginDescriptor {
            id: format!("vst3:{cid_clean}"),
            format: PluginFormat::Vst3,
            category,
            name,
            manufacturer: vendor,
            version,
            path: Some(path_str.clone()),
            au_type: 0,
            au_subtype: 0,
            au_manufacturer: 0,
            vst3_cid: Some(cid_clean),
            has_custom_ui: true,
        });
    }

    if results.is_empty() {
        None
    } else {
        Some(results)
    }
}

fn scan_bundle_via_factory(bundle_path: &Path) -> Vec<PluginDescriptor> {
    let factory = match get_or_load_factory(bundle_path) {
        Ok(f) => f,
        Err(err) => {
            eprintln!("[vst3] skipping {}: {err}", bundle_path.display());
            return Vec::new();
        }
    };
    let mut results = Vec::new();
    let path_str = bundle_path.to_string_lossy().to_string();

    let mut factory_vendor = String::new();
    let mut f_info: PFactoryInfo = unsafe { std::mem::zeroed() };
    if unsafe { factory.getFactoryInfo(&mut f_info) } == kResultOk {
        factory_vendor = c_array_to_string(&f_info.vendor);
    }

    let factory2 = factory.cast::<IPluginFactory2>();
    let count = unsafe { factory.countClasses() };
    for idx in 0..count {
        if let Some(ref f2) = factory2 {
            let mut info2: PClassInfo2 = unsafe { std::mem::zeroed() };
            if unsafe { f2.getClassInfo2(idx, &mut info2) } == kResultOk {
                let cat = c_array_to_string(&info2.category);
                if cat != "Audio Module Class" {
                    continue;
                }
                let name = c_array_to_string(&info2.name);
                if name.is_empty() {
                    continue;
                }
                let vendor = {
                    let v = c_array_to_string(&info2.vendor);
                    if v.is_empty() {
                        factory_vendor.clone()
                    } else {
                        v
                    }
                };
                let version = c_array_to_string(&info2.version);
                let subcats = c_array_to_string(&info2.subCategories);
                let category =
                    classify_vst3_subcategories(&subcats).unwrap_or(PluginCategory::Effect);
                let cid_hex = tuid_to_hex(&info2.cid);
                results.push(PluginDescriptor {
                    id: format!("vst3:{cid_hex}"),
                    format: PluginFormat::Vst3,
                    category,
                    name,
                    manufacturer: vendor,
                    version,
                    path: Some(path_str.clone()),
                    au_type: 0,
                    au_subtype: 0,
                    au_manufacturer: 0,
                    vst3_cid: Some(cid_hex),
                    has_custom_ui: true,
                });
                continue;
            }
        }

        let mut info: PClassInfo = unsafe { std::mem::zeroed() };
        if unsafe { factory.getClassInfo(idx, &mut info) } == kResultOk {
            let cat = c_array_to_string(&info.category);
            if cat != "Audio Module Class" {
                continue;
            }
            let name = c_array_to_string(&info.name);
            if name.is_empty() {
                continue;
            }
            let cid_hex = tuid_to_hex(&info.cid);
            results.push(PluginDescriptor {
                id: format!("vst3:{cid_hex}"),
                format: PluginFormat::Vst3,
                category: PluginCategory::Effect,
                name,
                manufacturer: factory_vendor.clone(),
                version: String::new(),
                path: Some(path_str.clone()),
                au_type: 0,
                au_subtype: 0,
                au_manufacturer: 0,
                vst3_cid: Some(cid_hex),
                has_custom_ui: true,
            });
        }
    }

    results
}

/// Scan macOS system and user VST3 plugin directories.
pub fn scan_vst3_plugins() -> Vec<PluginDescriptor> {
    let mut dirs = vec![PathBuf::from("/Library/Audio/Plug-Ins/VST3")];
    if let Ok(home) = std::env::var("HOME") {
        dirs.push(PathBuf::from(home).join("Library/Audio/Plug-Ins/VST3"));
    }

    let mut bundles = Vec::new();
    for dir in dirs {
        collect_vst3_bundles(&dir, &mut bundles);
    }

    let mut out = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    for bundle in bundles {
        let items = try_scan_moduleinfo_json(&bundle)
            .unwrap_or_else(|| scan_bundle_via_factory(&bundle));
        for desc in items {
            if seen_ids.insert(desc.id.clone()) {
                out.push(desc);
            }
        }
    }
    out
}

// -----------------------------------------------------------------------------
// Host COM implementations (IHostApplication, IComponentHandler, IBStream,
// zero-alloc IEventList, zero-alloc IParameterChanges, IPlugFrame)
// -----------------------------------------------------------------------------

struct MashedupHostApp;
impl Class for MashedupHostApp {
    type Interfaces = (IHostApplication,);
}
impl IHostApplicationTrait for MashedupHostApp {
    unsafe fn getName(&self, name: *mut [u16; 128]) -> tresult {
        if name.is_null() {
            return kInvalidArgument;
        }
        let dst = &mut *name;
        dst.fill(0);
        for (i, u) in "MashedUp".encode_utf16().enumerate().take(127) {
            dst[i] = u;
        }
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        _cid: *mut TUID,
        _iid: *mut TUID,
        obj: *mut *mut c_void,
    ) -> tresult {
        if !obj.is_null() {
            *obj = std::ptr::null_mut();
        }
        kNotImplemented
    }
}

struct MashedupComponentHandler {
    param_tx: Mutex<Producer<(ParamID, ParamValue)>>,
}
impl Class for MashedupComponentHandler {
    type Interfaces = (IComponentHandler,);
}
impl IComponentHandlerTrait for MashedupComponentHandler {
    unsafe fn beginEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }
    unsafe fn performEdit(&self, id: ParamID, value_normalized: ParamValue) -> tresult {
        if let Ok(mut tx) = self.param_tx.lock() {
            let _ = tx.push((id, value_normalized));
        }
        kResultOk
    }
    unsafe fn endEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }
    unsafe fn restartComponent(&self, _flags: int32) -> tresult {
        kResultOk
    }
}

struct MemoryBStream {
    inner: Mutex<(Vec<u8>, usize)>,
}
impl MemoryBStream {
    fn new(data: Vec<u8>) -> Self {
        Self {
            inner: Mutex::new((data, 0)),
        }
    }
    fn into_bytes(&self) -> Vec<u8> {
        self.inner.lock().unwrap().0.clone()
    }
}
impl Class for MemoryBStream {
    type Interfaces = (IBStream,);
}
impl IBStreamTrait for MemoryBStream {
    unsafe fn read(
        &self,
        buffer: *mut c_void,
        num_bytes: int32,
        num_bytes_read: *mut int32,
    ) -> tresult {
        if buffer.is_null() || num_bytes < 0 {
            return kInvalidArgument;
        }
        let mut guard = self.inner.lock().unwrap();
        let avail = guard.0.len().saturating_sub(guard.1);
        let to_read = (num_bytes as usize).min(avail);
        if to_read > 0 {
            let src = &guard.0[guard.1..guard.1 + to_read];
            std::ptr::copy_nonoverlapping(src.as_ptr(), buffer as *mut u8, to_read);
            guard.1 += to_read;
        }
        if !num_bytes_read.is_null() {
            *num_bytes_read = to_read as int32;
        }
        kResultOk
    }

    unsafe fn write(
        &self,
        buffer: *mut c_void,
        num_bytes: int32,
        num_bytes_written: *mut int32,
    ) -> tresult {
        if buffer.is_null() || num_bytes < 0 {
            return kInvalidArgument;
        }
        let n = num_bytes as usize;
        let slice = std::slice::from_raw_parts(buffer as *const u8, n);
        let mut guard = self.inner.lock().unwrap();
        let pos = guard.1;
        if pos + n > guard.0.len() {
            guard.0.resize(pos + n, 0);
        }
        guard.0[pos..pos + n].copy_from_slice(slice);
        guard.1 = pos + n;
        if !num_bytes_written.is_null() {
            *num_bytes_written = num_bytes;
        }
        kResultOk
    }

    unsafe fn seek(&self, pos: int64, mode: int32, result: *mut int64) -> tresult {
        let mut guard = self.inner.lock().unwrap();
        let len = guard.0.len() as i64;
        let cur = guard.1 as i64;
        let next = match mode {
            0 => pos,        // kIBSeekSet
            1 => cur + pos,  // kIBSeekCur
            2 => len + pos,  // kIBSeekEnd
            _ => return kInvalidArgument,
        };
        let clamped = next.clamp(0, len) as usize;
        guard.1 = clamped;
        if !result.is_null() {
            *result = clamped as int64;
        }
        kResultOk
    }

    unsafe fn tell(&self, pos: *mut int64) -> tresult {
        if pos.is_null() {
            return kInvalidArgument;
        }
        let guard = self.inner.lock().unwrap();
        *pos = guard.1 as int64;
        kResultOk
    }
}

// Zero-allocation RT EventList
struct RtEventList {
    events: UnsafeCell<[Event; MAX_RT_MIDI_EVENTS]>,
    count: UnsafeCell<usize>,
}
unsafe impl Send for RtEventList {}
unsafe impl Sync for RtEventList {}
impl RtEventList {
    fn new() -> Self {
        Self {
            events: UnsafeCell::new([unsafe { std::mem::zeroed() }; MAX_RT_MIDI_EVENTS]),
            count: UnsafeCell::new(0),
        }
    }
    #[inline]
    unsafe fn clear(&self) {
        *self.count.get() = 0;
    }
    #[inline]
    unsafe fn push_event(&self, ev: Event) {
        let cnt = &mut *self.count.get();
        if *cnt < MAX_RT_MIDI_EVENTS {
            (*self.events.get())[*cnt] = ev;
            *cnt += 1;
        }
    }
}
impl Class for RtEventList {
    type Interfaces = (IEventList,);
}
impl IEventListTrait for RtEventList {
    unsafe fn getEventCount(&self) -> int32 {
        (*self.count.get()) as int32
    }
    unsafe fn getEvent(&self, index: int32, e: *mut Event) -> tresult {
        let cnt = *self.count.get();
        if index < 0 || (index as usize) >= cnt || e.is_null() {
            return kInvalidArgument;
        }
        *e = (*self.events.get())[index as usize];
        kResultOk
    }
    unsafe fn addEvent(&self, e: *mut Event) -> tresult {
        if e.is_null() {
            return kInvalidArgument;
        }
        self.push_event(*e);
        kResultOk
    }
}

// Zero-allocation RT ParameterChanges
struct RtParamQueue {
    param_id: UnsafeCell<ParamID>,
    sample_offset: UnsafeCell<int32>,
    value: UnsafeCell<ParamValue>,
    has_point: UnsafeCell<bool>,
}
unsafe impl Send for RtParamQueue {}
unsafe impl Sync for RtParamQueue {}
impl RtParamQueue {
    fn new() -> Self {
        Self {
            param_id: UnsafeCell::new(0),
            sample_offset: UnsafeCell::new(0),
            value: UnsafeCell::new(0.0),
            has_point: UnsafeCell::new(false),
        }
    }
    #[inline]
    unsafe fn set(&self, id: ParamID, offset: int32, val: ParamValue) {
        *self.param_id.get() = id;
        *self.sample_offset.get() = offset;
        *self.value.get() = val;
        *self.has_point.get() = true;
    }
}
impl Class for RtParamQueue {
    type Interfaces = (IParamValueQueue,);
}
impl IParamValueQueueTrait for RtParamQueue {
    unsafe fn getParameterId(&self) -> ParamID {
        *self.param_id.get()
    }
    unsafe fn getPointCount(&self) -> int32 {
        if *self.has_point.get() { 1 } else { 0 }
    }
    unsafe fn getPoint(
        &self,
        index: int32,
        sample_offset: *mut int32,
        value: *mut ParamValue,
    ) -> tresult {
        if index != 0 || !*self.has_point.get() {
            return kInvalidArgument;
        }
        if !sample_offset.is_null() {
            *sample_offset = *self.sample_offset.get();
        }
        if !value.is_null() {
            *value = *self.value.get();
        }
        kResultOk
    }
    unsafe fn addPoint(
        &self,
        sample_offset: int32,
        value: ParamValue,
        index: *mut int32,
    ) -> tresult {
        *self.sample_offset.get() = sample_offset;
        *self.value.get() = value;
        *self.has_point.get() = true;
        if !index.is_null() {
            *index = 0;
        }
        kResultOk
    }
}

struct RtParamChanges {
    queues: [ComWrapper<RtParamQueue>; MAX_RT_PARAM_QUEUES],
    count: UnsafeCell<usize>,
}
unsafe impl Send for RtParamChanges {}
unsafe impl Sync for RtParamChanges {}
impl RtParamChanges {
    fn new() -> Self {
        Self {
            queues: std::array::from_fn(|_| ComWrapper::new(RtParamQueue::new())),
            count: UnsafeCell::new(0),
        }
    }
    #[inline]
    unsafe fn clear(&self) {
        *self.count.get() = 0;
    }
    #[inline]
    unsafe fn push_change(&self, id: ParamID, value: ParamValue) {
        let cnt = &mut *self.count.get();
        // Coalesce repeated edits to the same parameter within one block
        for i in 0..*cnt {
            if *self.queues[i].param_id.get() == id {
                self.queues[i].set(id, 0, value);
                return;
            }
        }
        if *cnt < MAX_RT_PARAM_QUEUES {
            self.queues[*cnt].set(id, 0, value);
            *cnt += 1;
        }
    }
}
impl Class for RtParamChanges {
    type Interfaces = (IParameterChanges,);
}
impl IParameterChangesTrait for RtParamChanges {
    unsafe fn getParameterCount(&self) -> int32 {
        (*self.count.get()) as int32
    }
    unsafe fn getParameterData(&self, index: int32) -> *mut IParamValueQueue {
        let cnt = *self.count.get();
        if index < 0 || (index as usize) >= cnt {
            return std::ptr::null_mut();
        }
        self.queues[index as usize]
            .as_com_ref::<IParamValueQueue>()
            .map(|r| r.as_ptr())
            .unwrap_or(std::ptr::null_mut())
    }
    unsafe fn addParameterData(&self, id: *const ParamID, index: *mut int32) -> *mut IParamValueQueue {
        if id.is_null() {
            return std::ptr::null_mut();
        }
        let cnt = &mut *self.count.get();
        if *cnt >= MAX_RT_PARAM_QUEUES {
            return std::ptr::null_mut();
        }
        let i = *cnt;
        *cnt += 1;
        self.queues[i].set(*id, 0, 0.0);
        if !index.is_null() {
            *index = i as int32;
        }
        self.queues[i]
            .as_com_ref::<IParamValueQueue>()
            .map(|r| r.as_ptr())
            .unwrap_or(std::ptr::null_mut())
    }
}

struct MashedupPlugFrame {
    window_ptr: *mut c_void,
}
unsafe impl Send for MashedupPlugFrame {}
unsafe impl Sync for MashedupPlugFrame {}
impl Class for MashedupPlugFrame {
    type Interfaces = (IPlugFrame,);
}
impl IPlugFrameTrait for MashedupPlugFrame {
    unsafe fn resizeView(&self, view: *mut IPlugView, new_size: *mut ViewRect) -> tresult {
        if new_size.is_null() {
            return kInvalidArgument;
        }
        let rect = *new_size;
        let w = (rect.right - rect.left).max(100);
        let h = (rect.bottom - rect.top).max(80);
        #[cfg(target_os = "macos")]
        mashedup_vst3_window_resize(self.window_ptr, w, h);
        if !view.is_null() {
            let _ = ((*(*view).vtbl).onSize)(view, new_size);
        }
        kResultOk
    }
}

// -----------------------------------------------------------------------------
// Live Hosted VST3 Plugin Instance
// -----------------------------------------------------------------------------

struct Vst3EditorState {
    window_ptr: *mut c_void,
    plug_view: Option<ComPtr<IPlugView>>,
    _plug_frame: Option<ComWrapper<MashedupPlugFrame>>,
}
unsafe impl Send for Vst3EditorState {}

/// Exclusive single-audio-thread state used inside `process_rt` (zero locks, zero allocs).
struct Vst3RtState {
    param_rx: Consumer<(ParamID, ParamValue)>,
    in_events: ComWrapper<RtEventList>,
    out_events: ComWrapper<RtEventList>,
    in_params: ComWrapper<RtParamChanges>,
    out_params: ComWrapper<RtParamChanges>,
    silent_l: Vec<f32>,
    silent_r: Vec<f32>,
}

pub struct Vst3PluginInstance {
    _host_app: ComWrapper<MashedupHostApp>,
    component: ComPtr<IComponent>,
    processor: ComPtr<IAudioProcessor>,
    controller: Option<ComPtr<IEditController>>,
    split_controller: bool,
    component_handler: ComWrapper<MashedupComponentHandler>,
    has_audio_input: bool,
    sample_rate: f64,
    max_frames: usize,
    rt: UnsafeCell<Vst3RtState>,
    editor: Mutex<Option<Vst3EditorState>>,
    destroyed: AtomicBool,
}

unsafe impl Send for Vst3PluginInstance {}
unsafe impl Sync for Vst3PluginInstance {}

impl Vst3PluginInstance {
    pub fn create(
        descriptor: &PluginDescriptor,
        sample_rate: f64,
        max_frames: usize,
    ) -> Result<Self> {
        let bundle_path = descriptor
            .path
            .as_deref()
            .ok_or_else(|| anyhow!("VST3 descriptor missing bundle path"))?;
        let cid_hex = descriptor
            .vst3_cid
            .as_deref()
            .ok_or_else(|| anyhow!("VST3 descriptor missing CID"))?;
        let cid = hex_to_tuid(cid_hex)?;
        let factory = get_or_load_factory(Path::new(bundle_path))?;

        let host_app = ComWrapper::new(MashedupHostApp);
        let host_unknown = host_app
            .as_com_ref::<FUnknown>()
            .ok_or_else(|| anyhow!("Failed to cast IHostApplication to FUnknown"))?;

        let mut comp_raw: *mut c_void = std::ptr::null_mut();
        let rc = unsafe {
            factory.createInstance(
                cid.as_ptr(),
                IComponent::IID.as_ptr() as *const c_char,
                &mut comp_raw,
            )
        };
        if rc != kResultOk || comp_raw.is_null() {
            return Err(anyhow!(
                "VST3 factory.createInstance failed for '{}' (rc={rc})",
                descriptor.name
            ));
        }
        let component = unsafe { ComPtr::<IComponent>::from_raw(comp_raw as *mut IComponent) }
            .ok_or_else(|| anyhow!("Invalid VST3 IComponent pointer"))?;

        let init_rc = unsafe { component.initialize(host_unknown.as_ptr()) };
        if init_rc != kResultOk {
            return Err(anyhow!(
                "VST3 IComponent::initialize failed for '{}' (rc={init_rc})",
                descriptor.name
            ));
        }

        let processor = component
            .cast::<IAudioProcessor>()
            .ok_or_else(|| anyhow!("VST3 '{}' does not implement IAudioProcessor", descriptor.name))?;

        // Single-component vs split-component EditController
        let (controller, split_controller) = if let Some(ctrl) = component.cast::<IEditController>()
        {
            (Some(ctrl), false)
        } else {
            let mut ctrl_cid: TUID = [0; 16];
            if unsafe { component.getControllerClassId(&mut ctrl_cid) } == kResultOk {
                let mut ctrl_raw: *mut c_void = std::ptr::null_mut();
                let c_rc = unsafe {
                    factory.createInstance(
                        ctrl_cid.as_ptr(),
                        IEditController::IID.as_ptr() as *const c_char,
                        &mut ctrl_raw,
                    )
                };
                if c_rc == kResultOk && !ctrl_raw.is_null() {
                    if let Some(ctrl) =
                        unsafe { ComPtr::<IEditController>::from_raw(ctrl_raw as *mut IEditController) }
                    {
                        let _ = unsafe { ctrl.initialize(host_unknown.as_ptr()) };
                        (Some(ctrl), true)
                    } else {
                        (None, false)
                    }
                } else {
                    (None, false)
                }
            } else {
                (None, false)
            }
        };

        let (param_tx, param_rx) = RingBuffer::<(ParamID, ParamValue)>::new(512);
        let component_handler = ComWrapper::new(MashedupComponentHandler {
            param_tx: Mutex::new(param_tx),
        });

        if let Some(ref ctrl) = controller {
            if let Some(handler_ref) = component_handler.as_com_ref::<IComponentHandler>() {
                let _ = unsafe { ctrl.setComponentHandler(handler_ref.as_ptr()) };
            }
            // Connect split component <-> controller if both implement IConnectionPoint
            if split_controller {
                if let (Some(cp_comp), Some(cp_ctrl)) = (
                    component.cast::<IConnectionPoint>(),
                    ctrl.cast::<IConnectionPoint>(),
                ) {
                    let _ = unsafe { cp_comp.connect(cp_ctrl.as_ptr()) };
                    let _ = unsafe { cp_ctrl.connect(cp_comp.as_ptr()) };
                }
                // Sync initial component state to controller
                let stream = ComWrapper::new(MemoryBStream::new(Vec::new()));
                if let Some(s_ref) = stream.as_com_ref::<IBStream>() {
                    if unsafe { component.getState(s_ref.as_ptr()) } == kResultOk {
                        let _ = unsafe { s_ref.seek(0, 0, std::ptr::null_mut()) };
                        let _ = unsafe { ctrl.setComponentState(s_ref.as_ptr()) };
                    }
                }
            }
        }

        // Activate stereo audio & MIDI buses
        let num_audio_in = unsafe {
            component.getBusCount(MediaTypes_::kAudio as int32, BusDirections_::kInput as int32)
        };
        let num_audio_out = unsafe {
            component.getBusCount(MediaTypes_::kAudio as int32, BusDirections_::kOutput as int32)
        };
        let num_event_in = unsafe {
            component.getBusCount(MediaTypes_::kEvent as int32, BusDirections_::kInput as int32)
        };

        let has_audio_input = num_audio_in > 0 && descriptor.category == PluginCategory::Effect;
        if has_audio_input {
            let _ = unsafe {
                component.activateBus(
                    MediaTypes_::kAudio as int32,
                    BusDirections_::kInput as int32,
                    0,
                    1,
                )
            };
        }
        if num_audio_out > 0 {
            let _ = unsafe {
                component.activateBus(
                    MediaTypes_::kAudio as int32,
                    BusDirections_::kOutput as int32,
                    0,
                    1,
                )
            };
        }
        if num_event_in > 0 {
            let _ = unsafe {
                component.activateBus(
                    MediaTypes_::kEvent as int32,
                    BusDirections_::kInput as int32,
                    0,
                    1,
                )
            };
        }

        let mf = max_frames.clamp(64, 4096);
        let mut setup = ProcessSetup {
            processMode: ProcessModes_::kRealtime as int32,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as int32,
            maxSamplesPerBlock: mf as int32,
            sampleRate: sample_rate.max(8000.0),
        };
        let setup_rc = unsafe { processor.setupProcessing(&mut setup) };
        if setup_rc != kResultOk && setup_rc != kNotImplemented {
            return Err(anyhow!(
                "VST3 setupProcessing failed for '{}' (rc={setup_rc})",
                descriptor.name
            ));
        }

        let _ = unsafe { component.setActive(1) };
        let _ = unsafe { processor.setProcessing(1) };

        let rt = Vst3RtState {
            param_rx,
            in_events: ComWrapper::new(RtEventList::new()),
            out_events: ComWrapper::new(RtEventList::new()),
            in_params: ComWrapper::new(RtParamChanges::new()),
            out_params: ComWrapper::new(RtParamChanges::new()),
            silent_l: vec![0.0; mf],
            silent_r: vec![0.0; mf],
        };

        Ok(Self {
            _host_app: host_app,
            component,
            processor,
            controller,
            split_controller,
            component_handler,
            has_audio_input,
            sample_rate: sample_rate.max(8000.0),
            max_frames: mf,
            rt: UnsafeCell::new(rt),
            editor: Mutex::new(None),
            destroyed: AtomicBool::new(false),
        })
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
        if self.destroyed.load(Ordering::Acquire) || frames == 0 {
            out_l[..frames].fill(0.0);
            out_r[..frames].fill(0.0);
            return;
        }
        let n = frames.min(self.max_frames).min(out_l.len()).min(out_r.len());
        out_l[..n].fill(0.0);
        out_r[..n].fill(0.0);

        // SAFETY: Only the single CoreAudio render thread calls `process_rt`.
        let rt = unsafe { &mut *self.rt.get() };

        unsafe {
            rt.in_events.clear();
            rt.out_events.clear();
            rt.in_params.clear();
            rt.out_params.clear();

            // Drain lock-free parameter edits from UI/API
            while let Ok((pid, val)) = rt.param_rx.pop() {
                rt.in_params.push_change(pid, val);
            }

            // Convert MIDI events into VST3 EventList
            for &m in midi {
                let kind = m.status & 0xF0;
                let ch = (m.status & 0x0F) as i16;
                if kind == 0x90 && m.data2 > 0 {
                    let ev = Event {
                        busIndex: 0,
                        sampleOffset: (m.sample_offset as i32).min(n.saturating_sub(1) as i32),
                        ppqPosition: transport.beat_position,
                        flags: Event_::EventFlags_::kIsLive as u16,
                        r#type: Event_::EventTypes_::kNoteOnEvent as u16,
                        __field0: Event__type0 {
                            noteOn: NoteOnEvent {
                                channel: ch,
                                pitch: m.data1 as i16,
                                tuning: 0.0,
                                velocity: (m.data2 as f32) / 127.0,
                                length: 0,
                                noteId: m.data1 as i32,
                            },
                        },
                    };
                    rt.in_events.push_event(ev);
                } else if kind == 0x80 || (kind == 0x90 && m.data2 == 0) {
                    let ev = Event {
                        busIndex: 0,
                        sampleOffset: (m.sample_offset as i32).min(n.saturating_sub(1) as i32),
                        ppqPosition: transport.beat_position,
                        flags: Event_::EventFlags_::kIsLive as u16,
                        r#type: Event_::EventTypes_::kNoteOffEvent as u16,
                        __field0: Event__type0 {
                            noteOff: NoteOffEvent {
                                channel: ch,
                                pitch: m.data1 as i16,
                                velocity: (m.data2 as f32) / 127.0,
                                noteId: m.data1 as i32,
                                tuning: 0.0,
                            },
                        },
                    };
                    rt.in_events.push_event(ev);
                }
            }

            let mut in_ptrs: [*mut f32; 2] = if self.has_audio_input && in_l.len() >= n && in_r.len() >= n {
                [in_l.as_ptr() as *mut f32, in_r.as_ptr() as *mut f32]
            } else {
                [rt.silent_l.as_mut_ptr(), rt.silent_r.as_mut_ptr()]
            };
            let mut out_ptrs: [*mut f32; 2] = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];

            let mut in_bus = AudioBusBuffers {
                numChannels: 2,
                silenceFlags: 0,
                __field0: AudioBusBuffers__type0 {
                    channelBuffers32: in_ptrs.as_mut_ptr(),
                },
            };
            let mut out_bus = AudioBusBuffers {
                numChannels: 2,
                silenceFlags: 0,
                __field0: AudioBusBuffers__type0 {
                    channelBuffers32: out_ptrs.as_mut_ptr(),
                },
            };

            let mut state_flags = ProcessContext_::StatesAndFlags_::kTempoValid
                | ProcessContext_::StatesAndFlags_::kProjectTimeMusicValid
                | ProcessContext_::StatesAndFlags_::kBarPositionValid
                | ProcessContext_::StatesAndFlags_::kTimeSigValid;
            if transport.playing != 0 {
                state_flags |= ProcessContext_::StatesAndFlags_::kPlaying;
            }

            let mut ctx: ProcessContext = std::mem::zeroed();
            ctx.state = state_flags as u32;
            ctx.sampleRate = if transport.sample_rate > 1.0 {
                transport.sample_rate
            } else {
                self.sample_rate
            };
            ctx.projectTimeSamples = transport.sample_time;
            ctx.continousTimeSamples = transport.sample_time;
            ctx.projectTimeMusic = transport.beat_position;
            ctx.barPositionMusic = transport.bar_position;
            ctx.tempo = if transport.bpm > 1.0 {
                transport.bpm
            } else {
                124.0
            };
            ctx.timeSigNumerator = 4;
            ctx.timeSigDenominator = 4;

            let mut data = ProcessData {
                processMode: ProcessModes_::kRealtime as int32,
                symbolicSampleSize: SymbolicSampleSizes_::kSample32 as int32,
                numSamples: n as int32,
                numInputs: if self.has_audio_input { 1 } else { 0 },
                numOutputs: 1,
                inputs: if self.has_audio_input {
                    &mut in_bus
                } else {
                    std::ptr::null_mut()
                },
                outputs: &mut out_bus,
                inputParameterChanges: rt
                    .in_params
                    .as_com_ref::<IParameterChanges>()
                    .map(|r| r.as_ptr())
                    .unwrap_or(std::ptr::null_mut()),
                outputParameterChanges: rt
                    .out_params
                    .as_com_ref::<IParameterChanges>()
                    .map(|r| r.as_ptr())
                    .unwrap_or(std::ptr::null_mut()),
                inputEvents: rt
                    .in_events
                    .as_com_ref::<IEventList>()
                    .map(|r| r.as_ptr())
                    .unwrap_or(std::ptr::null_mut()),
                outputEvents: rt
                    .out_events
                    .as_com_ref::<IEventList>()
                    .map(|r| r.as_ptr())
                    .unwrap_or(std::ptr::null_mut()),
                processContext: &mut ctx,
            };

            let _ = self.processor.process(&mut data);
        }
    }

    pub fn open_editor(&self, title: &str) -> Result<()> {
        #[cfg(target_os = "macos")]
        {
            let mut guard = self.editor.lock().unwrap();
            if let Some(ref ed) = *guard {
                if unsafe { mashedup_vst3_window_is_open(ed.window_ptr) } != 0 {
                    unsafe { mashedup_vst3_window_bring_to_front(ed.window_ptr) };
                    return Ok(());
                } else {
                    // Window was closed by user — clean up old view before re-opening
                    Self::teardown_editor_locked(&mut guard);
                }
            }

            let Some(ref ctrl) = self.controller else {
                return Err(anyhow!("This VST3 plugin does not provide an EditController UI"));
            };

            struct OpenCtx {
                ctrl_ptr: *mut IEditController,
                title: CString,
                result: Option<Result<Vst3EditorState>>,
            }

            extern "C" fn open_on_main(raw: *mut c_void) {
                let ctx = unsafe { &mut *(raw as *mut OpenCtx) };
                let editor_name = b"editor\0".as_ptr() as *const c_char;
                let view_raw = unsafe { ((*(*ctx.ctrl_ptr).vtbl).createView)(ctx.ctrl_ptr, editor_name) };
                if view_raw.is_null() {
                    ctx.result = Some(Err(anyhow!("VST3 plugin returned no custom editor view")));
                    return;
                }
                let Some(plug_view) = (unsafe { ComPtr::<IPlugView>::from_raw(view_raw) }) else {
                    ctx.result = Some(Err(anyhow!("Invalid VST3 IPlugView pointer")));
                    return;
                };

                let mut rect = ViewRect {
                    left: 0,
                    top: 0,
                    right: 820,
                    bottom: 540,
                };
                let _ = unsafe { plug_view.getSize(&mut rect) };
                let w = (rect.right - rect.left).max(160);
                let h = (rect.bottom - rect.top).max(120);

                let mut ns_view: *mut c_void = std::ptr::null_mut();
                let win_ptr = unsafe {
                    mashedup_vst3_window_open(
                        ctx.title.as_ptr(),
                        w,
                        h,
                        None,
                        std::ptr::null_mut(),
                        &mut ns_view,
                    )
                };
                if win_ptr.is_null() || ns_view.is_null() {
                    ctx.result = Some(Err(anyhow!("Failed to create macOS NSWindow for VST3 editor")));
                    return;
                }

                let frame = ComWrapper::new(MashedupPlugFrame { window_ptr: win_ptr });
                if let Some(frame_ref) = frame.as_com_ref::<IPlugFrame>() {
                    let _ = unsafe { plug_view.setFrame(frame_ref.as_ptr()) };
                }

                let platform_nsview = b"NSView\0".as_ptr() as *const c_char;
                let attach_rc = unsafe { plug_view.attached(ns_view, platform_nsview) };
                if attach_rc != kResultOk {
                    let _ = unsafe { plug_view.setFrame(std::ptr::null_mut()) };
                    unsafe { mashedup_vst3_window_close(win_ptr) };
                    ctx.result = Some(Err(anyhow!(
                        "VST3 IPlugView::attached(NSView) failed (rc={attach_rc})"
                    )));
                    return;
                }

                ctx.result = Some(Ok(Vst3EditorState {
                    window_ptr: win_ptr,
                    plug_view: Some(plug_view),
                    _plug_frame: Some(frame),
                }));
            }

            let mut ctx = OpenCtx {
                ctrl_ptr: ctrl.as_ptr(),
                title: CString::new(title).unwrap_or_else(|_| CString::new("VST3 Plugin").unwrap()),
                result: None,
            };
            unsafe {
                mashedup_run_on_main_sync(open_on_main, (&mut ctx as *mut OpenCtx) as *mut c_void);
            }
            let state = ctx
                .result
                .unwrap_or_else(|| Err(anyhow!("Main-thread VST3 editor open did not complete")))?;
            *guard = Some(state);
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = title;
            Err(anyhow!("VST3 editor hosting is only configured on macOS"))
        }
    }

    #[cfg(target_os = "macos")]
    fn teardown_editor_locked(slot: &mut Option<Vst3EditorState>) {
        if let Some(mut ed) = slot.take() {
            struct CloseCtx {
                plug_view: Option<ComPtr<IPlugView>>,
                window_ptr: *mut c_void,
            }
            extern "C" fn close_on_main(raw: *mut c_void) {
                let ctx = unsafe { &mut *(raw as *mut CloseCtx) };
                if let Some(pv) = ctx.plug_view.take() {
                    let _ = unsafe { pv.removed() };
                    let _ = unsafe { pv.setFrame(std::ptr::null_mut()) };
                    drop(pv);
                }
                if !ctx.window_ptr.is_null() {
                    unsafe { mashedup_vst3_window_close(ctx.window_ptr) };
                    ctx.window_ptr = std::ptr::null_mut();
                }
            }
            let mut ctx = CloseCtx {
                plug_view: ed.plug_view.take(),
                window_ptr: ed.window_ptr,
            };
            unsafe {
                mashedup_run_on_main_sync(close_on_main, (&mut ctx as *mut CloseCtx) as *mut c_void);
            }
        }
    }

    pub fn close_editor(&self) {
        #[cfg(target_os = "macos")]
        {
            let mut guard = self.editor.lock().unwrap();
            Self::teardown_editor_locked(&mut guard);
        }
    }

    pub fn is_editor_open(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            let guard = self.editor.lock().unwrap();
            if let Some(ref ed) = *guard {
                unsafe { mashedup_vst3_window_is_open(ed.window_ptr) != 0 }
            } else {
                false
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    pub fn latency_samples(&self) -> u32 {
        unsafe { self.processor.getLatencySamples() }
    }

    pub fn reset(&self) {
        let _ = unsafe { self.processor.setProcessing(0) };
        let _ = unsafe { self.processor.setProcessing(1) };
    }

    pub fn get_state_bytes(&self) -> Result<Vec<u8>> {
        let comp_stream = ComWrapper::new(MemoryBStream::new(Vec::new()));
        let comp_bytes = if let Some(s_ref) = comp_stream.as_com_ref::<IBStream>() {
            if unsafe { self.component.getState(s_ref.as_ptr()) } == kResultOk {
                comp_stream.into_bytes()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };

        let ctrl_bytes = if let Some(ref ctrl) = self.controller {
            let ctrl_stream = ComWrapper::new(MemoryBStream::new(Vec::new()));
            if let Some(s_ref) = ctrl_stream.as_com_ref::<IBStream>() {
                if unsafe { ctrl.getState(s_ref.as_ptr()) } == kResultOk {
                    ctrl_stream.into_bytes()
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };

        // Pack [u32 comp_len][comp_bytes][u32 ctrl_len][ctrl_bytes]
        let mut out = Vec::with_capacity(8 + comp_bytes.len() + ctrl_bytes.len());
        out.extend_from_slice(&(comp_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&comp_bytes);
        out.extend_from_slice(&(ctrl_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&ctrl_bytes);
        Ok(out)
    }

    pub fn set_state_bytes(&self, bytes: &[u8]) -> Result<()> {
        if bytes.len() < 8 {
            return Ok(());
        }
        let comp_len = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        if 4 + comp_len + 4 > bytes.len() {
            return Err(anyhow!("Corrupt VST3 state blob"));
        }
        let comp_slice = &bytes[4..4 + comp_len];
        let ctrl_offset = 4 + comp_len;
        let ctrl_len = u32::from_le_bytes(bytes[ctrl_offset..ctrl_offset + 4].try_into().unwrap()) as usize;
        if ctrl_offset + 4 + ctrl_len > bytes.len() {
            return Err(anyhow!("Corrupt VST3 controller state blob"));
        }
        let ctrl_slice = &bytes[ctrl_offset + 4..ctrl_offset + 4 + ctrl_len];

        if !comp_slice.is_empty() {
            let stream = ComWrapper::new(MemoryBStream::new(comp_slice.to_vec()));
            if let Some(s_ref) = stream.as_com_ref::<IBStream>() {
                let _ = unsafe { self.component.setState(s_ref.as_ptr()) };
                if let Some(ref ctrl) = self.controller {
                    let _ = unsafe { s_ref.seek(0, 0, std::ptr::null_mut()) };
                    let _ = unsafe { ctrl.setComponentState(s_ref.as_ptr()) };
                }
            }
        }
        if !ctrl_slice.is_empty() {
            if let Some(ref ctrl) = self.controller {
                let stream = ComWrapper::new(MemoryBStream::new(ctrl_slice.to_vec()));
                if let Some(s_ref) = stream.as_com_ref::<IBStream>() {
                    let _ = unsafe { ctrl.setState(s_ref.as_ptr()) };
                }
            }
        }
        Ok(())
    }

    pub fn list_parameters(&self) -> Vec<PluginParamInfo> {
        let Some(ref ctrl) = self.controller else {
            return Vec::new();
        };
        let count = unsafe { ctrl.getParameterCount() }.clamp(0, 512);
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            let mut info: ParameterInfo = unsafe { std::mem::zeroed() };
            if unsafe { ctrl.getParameterInfo(i, &mut info) } == kResultOk {
                let val = unsafe { ctrl.getParamNormalized(info.id) } as f32;
                out.push(PluginParamInfo {
                    id: info.id as u64,
                    name: utf16_array_to_string(&info.title),
                    unit: utf16_array_to_string(&info.units),
                    min: 0.0,
                    max: 1.0,
                    value: val,
                });
            }
        }
        out
    }

    pub fn set_parameter(&self, id: u64, value: f32) -> Result<()> {
        let pid = id as ParamID;
        let norm = (value as ParamValue).clamp(0.0, 1.0);
        if let Some(ref ctrl) = self.controller {
            let _ = unsafe { ctrl.setParamNormalized(pid, norm) };
        }
        if let Ok(mut tx) = self.component_handler.param_tx.lock() {
            let _ = tx.push((pid, norm));
        }
        Ok(())
    }
}

impl Drop for Vst3PluginInstance {
    fn drop(&mut self) {
        self.destroyed.store(true, Ordering::Release);
        self.close_editor();
        let _ = unsafe { self.processor.setProcessing(0) };
        let _ = unsafe { self.component.setActive(0) };
        if self.split_controller {
            if let Some(ref ctrl) = self.controller {
                let _ = unsafe { ctrl.setComponentHandler(std::ptr::null_mut()) };
                let _ = unsafe { ctrl.terminate() };
            }
        }
        let _ = unsafe { self.component.terminate() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vst3_moduleinfo_json_for_instruments_and_effects() {
        let tmp = std::env::temp_dir().join(format!(
            "mashedup_vst3_scan_test_{}",
            std::process::id()
        ));
        let bundle = tmp.join("Superslicer.vst3");
        let res_dir = bundle.join("Contents/Resources");
        std::fs::create_dir_all(&res_dir).unwrap();

        let json = r#"{
            "Name": "Superslicer",
            "Version": "1.0.2",
            "Factory Info": {
                "Vendor": "Lunacy Audio"
            },
            "Classes": [
                {
                    "CID": "A1B2C3D4E5F60718293A4B5C6D7E8F90",
                    "Category": "Audio Module Class",
                    "Name": "Virtual Riot Superslicer",
                    "Vendor": "Lunacy Audio",
                    "Version": "1.0.2",
                    "Sub Categories": ["Instrument", "Sampler"]
                },
                {
                    "CID": "11223344556677889900AABBCCDDEEFF",
                    "Category": "Audio Module Class",
                    "Name": "BEAM FX",
                    "Version": "2.1.0",
                    "Sub Categories": ["Fx", "Delay"]
                },
                {
                    "CID": "00000000000000000000000000000001",
                    "Category": "Component Controller Class",
                    "Name": "Ignored Controller"
                }
            ]
        }"#;
        std::fs::write(res_dir.join("moduleinfo.json"), json).unwrap();

        let parsed = try_scan_moduleinfo_json(&bundle).expect("Should parse moduleinfo.json");
        assert_eq!(parsed.len(), 2);

        let inst = &parsed[0];
        assert_eq!(inst.id, "vst3:a1b2c3d4e5f60718293a4b5c6d7e8f90");
        assert_eq!(inst.format, PluginFormat::Vst3);
        assert_eq!(inst.category, PluginCategory::Instrument);
        assert_eq!(inst.name, "Virtual Riot Superslicer");
        assert_eq!(inst.manufacturer, "Lunacy Audio");
        assert_eq!(inst.version, "1.0.2");

        // Verify CID hex <-> TUID round-trip
        let tuid = hex_to_tuid(inst.vst3_cid.as_deref().unwrap()).unwrap();
        assert_eq!(tuid_to_hex(&tuid), "a1b2c3d4e5f60718293a4b5c6d7e8f90");

        let fx = &parsed[1];
        assert_eq!(fx.category, PluginCategory::Effect);
        assert_eq!(fx.name, "BEAM FX");
        assert_eq!(fx.manufacturer, "Lunacy Audio");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn loads_and_processes_installed_macos_vst3_plugins_if_present() {
        use crate::plugin::PluginHandle;

        let discovered = scan_vst3_plugins();
        println!("Discovered {} VST3 plugins:", discovered.len());
        for p in &discovered {
            println!("  [{:?}] {} ({}) id={}", p.category, p.name, p.manufacturer, p.id);
        }

        // Test Surge XT Instrument VST3 if installed
        if let Some(inst_desc) = discovered
            .iter()
            .find(|p| p.category == PluginCategory::Instrument && p.name.contains("Surge XT"))
            .cloned()
        {
            let inst = PluginHandle::instantiate(inst_desc.clone(), 44100, 512)
                .expect("Failed to instantiate Surge XT VST3 Instrument");
            let params = inst.list_parameters();
            assert!(!params.is_empty(), "Expected Surge XT VST3 to expose parameters");
            let state = inst.get_state_base64().expect("VST3 get_state_base64 failed");
            inst.set_state_base64(&state).expect("VST3 set_state_base64 failed");

            let frames = 256;
            let zero = vec![0.0f32; frames];
            let mut out_l = vec![0.0f32; frames];
            let mut out_r = vec![0.0f32; frames];
            let note_on = [PluginMidiEvent::note_on(0, 60, 120)];
            let mut peak = 0.0f32;
            for blk in 0..10 {
                let t = PluginTransportInfo {
                    sample_rate: 44100.0,
                    bpm: 128.0,
                    beat_position: blk as f64 * 0.1,
                    bar_position: 0.0,
                    sample_time: (blk * frames) as i64,
                    playing: 1,
                    _pad: [0; 7],
                };
                let midi = if blk == 0 { &note_on[..] } else { &[] };
                inst.process_rt(&zero, &zero, &mut out_l, &mut out_r, frames, &t, midi);
                for &s in out_l.iter().chain(out_r.iter()) {
                    assert!(s.is_finite());
                    peak = peak.max(s.abs());
                }
            }
            println!("Surge XT VST3 Instrument peak={peak:.4}, params={}", params.len());
            assert!(
                peak > 0.001,
                "Expected Surge XT VST3 Instrument to synthesize audible note, got peak={peak}"
            );
        }

        // Test Surge XT Effects VST3 if installed
        if let Some(fx_desc) = discovered
            .iter()
            .find(|p| p.category == PluginCategory::Effect && p.name.contains("Surge XT"))
            .cloned()
        {
            let fx = PluginHandle::instantiate(fx_desc.clone(), 44100, 512)
                .expect("Failed to instantiate Surge XT Effects VST3");
            let frames = 256;
            let mut in_l = vec![0.0f32; frames];
            let mut in_r = vec![0.0f32; frames];
            for i in 0..frames {
                in_l[i] = (i as f32 * 0.1).sin() * 0.5;
                in_r[i] = (i as f32 * 0.11).cos() * 0.5;
            }
            let mut out_l = vec![0.0f32; frames];
            let mut out_r = vec![0.0f32; frames];
            let t = PluginTransportInfo {
                sample_rate: 44100.0,
                bpm: 128.0,
                beat_position: 0.0,
                bar_position: 0.0,
                sample_time: 0,
                playing: 1,
                _pad: [0; 7],
            };
            fx.process_rt(&in_l, &in_r, &mut out_l, &mut out_r, frames, &t, &[]);
            let peak = out_l
                .iter()
                .chain(out_r.iter())
                .fold(0.0f32, |m, &s| m.max(s.abs()));
            println!("Surge XT Effects VST3 peak={peak:.4}");
            assert!(
                peak > 0.01 && peak.is_finite(),
                "Expected Surge XT Effects VST3 audible output, got peak={peak}"
            );
        }
    }
}
