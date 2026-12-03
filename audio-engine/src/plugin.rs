//! Unified macOS Audio Unit (AUv2/AUv3) & VST3 real-time plugin hosting abstraction.
//!
//! Real-time architecture invariants:
//! - Live plugin instances are held inside `Arc<PluginHandle>`.
//! - The CoreAudio callback thread ONLY calls `PluginHandle::process_rt`, which performs ZERO
//!   heap allocations, ZERO mutex locks, and ZERO Objective-C runtime dispatches.
//! - Unloading/swapping a plugin pushes the old `Arc<PluginHandle>` onto the engine's lock-free
//!   `DeferredDrop` ring buffer so teardown & NSWindow closure ALWAYS happen off the audio thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};

use crate::plugin_au::AuPluginInstance;
use crate::plugin_vst3::Vst3PluginInstance;

/// Supported audio plugin formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginFormat {
    Au,
    Vst3,
}

impl PluginFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            PluginFormat::Au => "au",
            PluginFormat::Vst3 => "vst3",
        }
    }
}

/// Functional category of a plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginCategory {
    Effect,
    Instrument,
}

/// Discovered Audio Unit or VST3 plugin descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginDescriptor {
    /// Stable unique identifier: `"au:<type>:<subtype>:<mfr>"` or `"vst3:<32-hex-cid>"`.
    pub id: String,
    pub format: PluginFormat,
    pub category: PluginCategory,
    pub name: String,
    pub manufacturer: String,
    pub version: String,
    /// Path to `.vst3` bundle (for VST3 plugins); `None` for Audio Units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default)]
    pub au_type: u32,
    #[serde(default)]
    pub au_subtype: u32,
    #[serde(default)]
    pub au_manufacturer: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vst3_cid: Option<String>,
    #[serde(default)]
    pub has_custom_ui: bool,
}

/// Exposed automatable plugin parameter metadata + current value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginParamInfo {
    pub id: u64,
    pub name: String,
    pub unit: String,
    pub min: f32,
    pub max: f32,
    pub value: f32,
}

/// Telemetry snapshot of a plugin currently loaded in an FX Rack unit or Instrument Lane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSlotSnapshot {
    pub plugin_id: String,
    pub name: String,
    pub manufacturer: String,
    pub format: PluginFormat,
    pub category: PluginCategory,
    pub editor_open: bool,
    pub latency_samples: u32,
}

/// Pure `Copy` musical transport state passed into `process_rt` on every audio callback block.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct PluginTransportInfo {
    pub sample_rate: f64,
    pub bpm: f64,
    pub beat_position: f64,
    pub bar_position: f64,
    pub sample_time: i64,
    pub playing: u8,
    pub _pad: [u8; 7],
}

/// Pure `Copy` 3-byte MIDI event delivered sample-accurately into a hosted plugin.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct PluginMidiEvent {
    pub sample_offset: u32,
    pub status: u8,
    pub data1: u8,
    pub data2: u8,
    pub _pad: u8,
}

impl PluginMidiEvent {
    #[inline]
    pub const fn new(sample_offset: u32, status: u8, data1: u8, data2: u8) -> Self {
        Self {
            sample_offset,
            status,
            data1,
            data2,
            _pad: 0,
        }
    }

    #[inline]
    pub const fn note_on(channel: u8, note: u8, velocity: u8) -> Self {
        Self::new(0, 0x90 | (channel & 0x0F), note & 0x7F, velocity & 0x7F)
    }

    #[inline]
    pub const fn note_off(channel: u8, note: u8) -> Self {
        Self::new(0, 0x80 | (channel & 0x0F), note & 0x7F, 0)
    }

    #[inline]
    pub const fn cc(channel: u8, cc: u8, value: u8) -> Self {
        Self::new(0, 0xB0 | (channel & 0x0F), cc & 0x7F, value & 0x7F)
    }

    #[inline]
    pub const fn all_notes_off(channel: u8) -> Self {
        Self::cc(channel, 123, 0)
    }
}

enum PluginBackend {
    Au(AuPluginInstance),
    Vst3(Vst3PluginInstance),
}

/// Thread-safe handle to a live hosted Audio Unit or VST3 plugin instance.
pub struct PluginHandle {
    pub descriptor: PluginDescriptor,
    backend: PluginBackend,
    sample_rate: u32,
    bypassed: AtomicBool,
}

unsafe impl Send for PluginHandle {}
unsafe impl Sync for PluginHandle {}

impl PluginHandle {
    /// Instantiate a discovered AU or VST3 plugin ready for real-time audio processing.
    pub fn instantiate(
        descriptor: PluginDescriptor,
        sample_rate: u32,
        max_frames: u32,
    ) -> Result<Arc<Self>> {
        let sr = sample_rate.max(8000);
        let mf = max_frames.clamp(64, 4096);
        let backend = match descriptor.format {
            PluginFormat::Au => PluginBackend::Au(AuPluginInstance::create(
                descriptor.au_type,
                descriptor.au_subtype,
                descriptor.au_manufacturer,
                sr as f64,
                mf,
            )?),
            PluginFormat::Vst3 => PluginBackend::Vst3(Vst3PluginInstance::create(
                &descriptor,
                sr as f64,
                mf as usize,
            )?),
        };
        Ok(Arc::new(Self {
            descriptor,
            backend,
            sample_rate: sr,
            bypassed: AtomicBool::new(false),
        }))
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn set_bypassed(&self, bypassed: bool) {
        self.bypassed.store(bypassed, Ordering::Release);
    }

    pub fn is_bypassed(&self) -> bool {
        self.bypassed.load(Ordering::Acquire)
    }

    /// Real-time safe stereo planar audio render.
    ///
    /// # Safety contract
    /// Must only be invoked by one audio render thread at a time for a given `PluginHandle`.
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
        let n = frames.min(out_l.len()).min(out_r.len());
        if n == 0 {
            return;
        }
        if self.bypassed.load(Ordering::Acquire) {
            if self.descriptor.category == PluginCategory::Effect
                && in_l.len() >= n
                && in_r.len() >= n
            {
                out_l[..n].copy_from_slice(&in_l[..n]);
                out_r[..n].copy_from_slice(&in_r[..n]);
            } else {
                out_l[..n].fill(0.0);
                out_r[..n].fill(0.0);
            }
            return;
        }
        match &self.backend {
            PluginBackend::Au(au) => au.process_rt(in_l, in_r, out_l, out_r, n, transport, midi),
            PluginBackend::Vst3(v3) => v3.process_rt(in_l, in_r, out_l, out_r, n, transport, midi),
        }
    }

    pub fn open_editor(&self, title: &str) -> Result<()> {
        match &self.backend {
            PluginBackend::Au(au) => au.open_editor(title),
            PluginBackend::Vst3(v3) => v3.open_editor(title),
        }
    }

    pub fn close_editor(&self) {
        match &self.backend {
            PluginBackend::Au(au) => au.close_editor(),
            PluginBackend::Vst3(v3) => v3.close_editor(),
        }
    }

    pub fn is_editor_open(&self) -> bool {
        match &self.backend {
            PluginBackend::Au(au) => au.is_editor_open(),
            PluginBackend::Vst3(v3) => v3.is_editor_open(),
        }
    }

    pub fn latency_samples(&self) -> u32 {
        match &self.backend {
            PluginBackend::Au(au) => au.latency_samples(),
            PluginBackend::Vst3(v3) => v3.latency_samples(),
        }
    }

    pub fn reset(&self) {
        match &self.backend {
            PluginBackend::Au(au) => au.reset(),
            PluginBackend::Vst3(v3) => v3.reset(),
        }
    }

    pub fn get_state_base64(&self) -> Result<String> {
        use base64::Engine;
        let bytes = match &self.backend {
            PluginBackend::Au(au) => au.get_state_bytes()?,
            PluginBackend::Vst3(v3) => v3.get_state_bytes()?,
        };
        Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
    }

    pub fn set_state_base64(&self, b64: &str) -> Result<()> {
        use base64::Engine;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .map_err(|e| anyhow!("Invalid base64 plugin state: {e}"))?;
        match &self.backend {
            PluginBackend::Au(au) => au.set_state_bytes(&bytes),
            PluginBackend::Vst3(v3) => v3.set_state_bytes(&bytes),
        }
    }

    pub fn list_parameters(&self) -> Vec<PluginParamInfo> {
        match &self.backend {
            PluginBackend::Au(au) => au.list_parameters(),
            PluginBackend::Vst3(v3) => v3.list_parameters(),
        }
    }

    pub fn set_parameter(&self, id: u64, value: f32) -> Result<()> {
        match &self.backend {
            PluginBackend::Au(au) => au.set_parameter(id, value),
            PluginBackend::Vst3(v3) => v3.set_parameter(id, value),
        }
    }

    pub fn snapshot(&self) -> PluginSlotSnapshot {
        PluginSlotSnapshot {
            plugin_id: self.descriptor.id.clone(),
            name: self.descriptor.name.clone(),
            manufacturer: self.descriptor.manufacturer.clone(),
            format: self.descriptor.format,
            category: self.descriptor.category,
            editor_open: self.is_editor_open(),
            latency_samples: self.latency_samples(),
        }
    }
}

/// Scan all installed Audio Unit (AUv2/AUv3) and VST3 plugins on this system.
pub fn scan_all_plugins() -> Vec<PluginDescriptor> {
    let mut out = crate::plugin_au::scan_au_plugins();
    out.extend(crate::plugin_vst3::scan_vst3_plugins());
    out.sort_by(|a, b| {
        // Put third-party plugins first, then Apple built-ins, sorted alphabetically
        let a_apple = a.manufacturer.eq_ignore_ascii_case("Apple");
        let b_apple = b.manufacturer.eq_ignore_ascii_case("Apple");
        a_apple
            .cmp(&b_apple)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.format.as_str().cmp(b.format.as_str()))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn scans_and_processes_real_macos_au_effect_and_instrument() {
        let plugins = scan_all_plugins();
        assert!(
            !plugins.is_empty(),
            "Expected built-in macOS Audio Units to be discovered"
        );

        // 1. Test real-time AU Effect (AUDelay or first available Apple AU effect)
        let fx_desc = plugins
            .iter()
            .find(|p| p.format == PluginFormat::Au && p.category == PluginCategory::Effect && p.name.contains("AUDelay"))
            .or_else(|| plugins.iter().find(|p| p.format == PluginFormat::Au && p.category == PluginCategory::Effect))
            .expect("Expected at least one macOS AU Effect")
            .clone();

        let fx = PluginHandle::instantiate(fx_desc.clone(), 44100, 512)
            .expect("Failed to instantiate macOS AU Effect");

        let frames = 256;
        let mut in_l = vec![0.0f32; frames];
        let mut in_r = vec![0.0f32; frames];
        for i in 0..frames {
            let phase = (i as f32) * 0.08;
            in_l[i] = phase.sin() * 0.5;
            in_r[i] = (phase * 1.1).cos() * 0.5;
        }
        let mut out_l = vec![0.0f32; frames];
        let mut out_r = vec![0.0f32; frames];
        let transport = PluginTransportInfo {
            sample_rate: 44100.0,
            bpm: 128.0,
            beat_position: 4.0,
            bar_position: 4.0,
            sample_time: 0,
            playing: 1,
            _pad: [0; 7],
        };

        fx.process_rt(&in_l, &in_r, &mut out_l, &mut out_r, frames, &transport, &[]);
        let peak = out_l
            .iter()
            .chain(out_r.iter())
            .fold(0.0f32, |m, &v| m.max(v.abs()));
        assert!(
            peak > 0.01 && peak.is_finite(),
            "AU Effect '{}' produced unexpected peak={peak}",
            fx_desc.name
        );

        // Verify parameter enumeration & binary plist state round-trip
        let params = fx.list_parameters();
        assert!(!params.is_empty(), "Expected AU Effect to expose parameters");
        let state_b64 = fx.get_state_base64().expect("get_state_base64 failed");
        assert!(!state_b64.is_empty(), "Expected non-empty AU state");
        fx.set_state_base64(&state_b64)
            .expect("set_state_base64 round-trip failed");

        // 2. Test real-time AU Instrument (DLSMusicDevice) with MIDI NoteOn
        if let Some(inst_desc) = plugins
            .iter()
            .find(|p| p.format == PluginFormat::Au && p.category == PluginCategory::Instrument && p.name.contains("DLSMusicDevice"))
            .cloned()
        {
            let inst = PluginHandle::instantiate(inst_desc.clone(), 44100, 512)
                .expect("Failed to instantiate DLSMusicDevice");
            let zero = vec![0.0f32; frames];
            let mut inst_l = vec![0.0f32; frames];
            let mut inst_r = vec![0.0f32; frames];
            let note_on = [PluginMidiEvent::note_on(0, 60, 110)];

            let mut max_peak = 0.0f32;
            for blk in 0..8 {
                let t = PluginTransportInfo {
                    sample_rate: 44100.0,
                    bpm: 124.0,
                    beat_position: blk as f64 * 0.1,
                    bar_position: 0.0,
                    sample_time: (blk * frames) as i64,
                    playing: 1,
                    _pad: [0; 7],
                };
                let midi = if blk == 0 { &note_on[..] } else { &[] };
                inst.process_rt(&zero, &zero, &mut inst_l, &mut inst_r, frames, &t, midi);
                for &v in inst_l.iter().chain(inst_r.iter()) {
                    assert!(v.is_finite());
                    max_peak = max_peak.max(v.abs());
                }
            }
            assert!(
                max_peak > 0.001,
                "Expected DLSMusicDevice to synthesize audible note output, got peak={max_peak}"
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn engine_kernel_routes_live_instrument_lane_through_live_au_fx_unit() {
        use crate::engine::{AudioCommand, AudioKernel, DeferredDrop};
        use crate::types::{AudioRoutingConfig, LaneMode};
        use rtrb::RingBuffer;

        let plugins = scan_all_plugins();
        let Some(inst_desc) = plugins
            .iter()
            .find(|p| p.format == PluginFormat::Au && p.category == PluginCategory::Instrument && p.name.contains("DLSMusicDevice"))
            .cloned()
        else {
            return;
        };
        let fx_desc = plugins
            .iter()
            .find(|p| p.format == PluginFormat::Au && p.category == PluginCategory::Effect && p.name.contains("AUDelay"))
            .expect("AUDelay missing")
            .clone();

        let inst = PluginHandle::instantiate(inst_desc, 44100, 512).unwrap();
        let fx = PluginHandle::instantiate(fx_desc, 44100, 512).unwrap();

        let (mut cmd_tx, cmd_rx) = RingBuffer::new(64);
        let (tel_tx, _tel_rx) = RingBuffer::new(16);
        let (garb_tx, mut garb_rx) = RingBuffer::new(32);
        let routing = AudioRoutingConfig {
            master_channels: [0, 1],
            cue_channels: [2, 3],
            ..Default::default()
        };
        let mut kernel = AudioKernel::new(44100, &routing, cmd_rx, tel_tx, garb_tx);

        // Route Lane 0 as an Instrument Lane, route FX A (unit 0) to Lane 0
        let _ = cmd_tx.push(AudioCommand::SetLaneMode {
            lane: 0,
            mode: LaneMode::Instrument,
        });
        let _ = cmd_tx.push(AudioCommand::SetLaneInstrument {
            lane: 0,
            plugin: Some(inst),
        });
        let _ = cmd_tx.push(AudioCommand::SetFxPlugin {
            unit: 0,
            plugin: Some(fx),
        });
        let _ = cmd_tx.push(AudioCommand::SetFxUnitRouting {
            unit: 0,
            lane_mask: 1 << 0,
            master: false,
        });
        let _ = cmd_tx.push(AudioCommand::SetFxUnitWet { unit: 0, wet: 0.75 });
        let _ = cmd_tx.push(AudioCommand::SetFxUnitEnabled {
            unit: 0,
            enabled: true,
        });
        let _ = cmd_tx.push(AudioCommand::SendLaneMidi {
            lane: 0,
            event: PluginMidiEvent::note_on(0, 64, 120),
        });

        let mut out = vec![0.0f32; 256 * 4];
        let mut peak = 0.0f32;
        for _ in 0..10 {
            out.fill(0.0);
            kernel.process_output(&mut out, 4);
            for frame in out.chunks_exact(4) {
                peak = peak.max(frame[0].abs()).max(frame[1].abs());
            }
        }
        assert!(
            peak > 0.001 && peak.is_finite(),
            "Expected live Instrument Lane + AU FX output on Master bus, got peak={peak}"
        );

        // Unload both plugins and verify they arrive on DeferredDrop (never dropped on audio thread!)
        let _ = cmd_tx.push(AudioCommand::SetLaneInstrument {
            lane: 0,
            plugin: None,
        });
        let _ = cmd_tx.push(AudioCommand::SetFxPlugin {
            unit: 0,
            plugin: None,
        });
        kernel.process_output(&mut out, 4);

        let mut dropped_plugins = 0;
        while let Ok(item) = garb_rx.pop() {
            if matches!(item, DeferredDrop::Plugin(_)) {
                dropped_plugins += 1;
            }
        }
        assert_eq!(dropped_plugins, 2, "Expected both plugins to be deferred-dropped off-thread");
    }
}
