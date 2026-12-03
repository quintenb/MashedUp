//! Phase 4 Hardware Coordinator:
//! - **2× NI Traktor Kontrol F1** (Native USB HID via `hidapi`, serial-based 4-lane focus blocks
//!   `Lanes 1–4 / 9–12` & `Lanes 5–8 / 13–16`, live RGB pad feedback, queued blink, 7-segment display sync)
//! - **Pioneer DDJ-FLX10 + Generic MIDI-Learn** (CoreMIDI via `midir`, bundled FLX10 preset,
//!   interactive MIDI-Learn capture persisted to SQLite)

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use chrono::Utc;
use mashedup_audio_engine::engine::AudioEngine;
use mashedup_audio_engine::kontrol_f1::{
    build_f1_led_report, discover_kontrol_f1_serials, F1Event, F1InputDecoder, F1LanePair,
    KontrolF1UnitState, KONTROL_F1_PRODUCT_ID, NI_VENDOR_ID,
};
use mashedup_audio_engine::midi::{
    build_ddj_flx10_led_messages, ddj_flx10_default_preset, is_ddj_flx10_port,
    list_midi_input_ports, MidiBinding, MidiDispatch, MidiLearnMapper, MidiTarget,
};
use mashedup_audio_engine::types::{
    EngineTelemetry, QuantizeMode, RecorderFormat, StemType, NUM_LANES,
};
use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::db::{LibraryStore, MashupSceneDto};
use crate::power::DisplayAwakeManager;

const SETTINGS_MIDI_KEY: &str = "midi_bindings_v4";
const SETTINGS_MIDI_LEGACY_KEYS: &[&str] = &["midi_bindings_v3", "midi_bindings_v2"];
const SETTINGS_MIDI_PORT_KEY: &str = "midi_port_v1";
const SETTINGS_F1_PAIRS_KEY: &str = "f1_serial_pairs_v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareStatusDto {
    pub f1_units: Vec<KontrolF1UnitState>,
    pub midi_ports: Vec<String>,
    pub connected_midi_port: Option<String>,
    pub midi_bindings: Vec<MidiBinding>,
    pub learning_label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum F1BrowseEventDto {
    ModeToggled {
        serial: String,
        active: bool,
        lane_offset: usize,
        bank: u8,
    },
    EncoderTurn {
        serial: String,
        delta: i8,
        lane_offset: usize,
    },
    EncoderPush {
        serial: String,
        shift: bool,
    },
    StemToggle {
        serial: String,
        stem: StemType,
    },
    FullMix {
        serial: String,
    },
}

pub struct HardwareManager {
    f1_units: Arc<Mutex<Vec<KontrolF1UnitState>>>,
    midi_mapper: Arc<Mutex<MidiLearnMapper>>,
    midi_conn: Mutex<Option<(String, MidiInputConnection<()>)>>,
    flx10_led_stop: Mutex<Option<Arc<AtomicBool>>>,
    f1_thread_running: Arc<AtomicBool>,
    store: Arc<LibraryStore>,
    engine: Arc<AudioEngine>,
    scenes: Arc<Mutex<Vec<MashupSceneDto>>>,
    recordings_dir: PathBuf,
    display_awake: Arc<DisplayAwakeManager>,
}

impl HardwareManager {
    pub fn new(
        store: Arc<LibraryStore>,
        engine: Arc<AudioEngine>,
        scenes: Arc<Mutex<Vec<MashupSceneDto>>>,
        recordings_dir: PathBuf,
        display_awake: Arc<DisplayAwakeManager>,
    ) -> Self {
        let mut mapper = MidiLearnMapper::default();
        if let Some(raw) = store.get_setting(SETTINGS_MIDI_KEY) {
            if let Ok(saved) = serde_json::from_str::<Vec<MidiBinding>>(&raw) {
                if !saved.is_empty() {
                    mapper.bindings = saved;
                }
            }
        } else {
            // Upgrade from legacy v3/v2 preset to vertical DDJ-FLX10 v4 preset while preserving
            // any user-created MIDI-Learn bindings (`learn_*`).
            for &legacy_key in SETTINGS_MIDI_LEGACY_KEYS {
                if let Some(legacy_raw) = store.get_setting(legacy_key) {
                    if let Ok(legacy) = serde_json::from_str::<Vec<MidiBinding>>(&legacy_raw) {
                        for custom in legacy.into_iter().filter(|b| b.id.starts_with("learn_")) {
                            mapper.bindings.retain(|b| {
                                b.target != custom.target
                                    && !(b.channel == custom.channel
                                        && b.kind == custom.kind
                                        && b.number == custom.number)
                            });
                            mapper.bindings.push(custom);
                        }
                    }
                    break;
                }
            }
            if let Ok(json) = serde_json::to_string(&mapper.bindings) {
                let _ = store.set_setting(SETTINGS_MIDI_KEY, &json);
            }
        }

        let mgr = Self {
            f1_units: Arc::new(Mutex::new(Vec::new())),
            midi_mapper: Arc::new(Mutex::new(mapper)),
            midi_conn: Mutex::new(None),
            flx10_led_stop: Mutex::new(None),
            f1_thread_running: Arc::new(AtomicBool::new(false)),
            store,
            engine,
            scenes,
            recordings_dir,
            display_awake,
        };
        mgr.rescan_f1_units();
        mgr
    }

    pub fn status(&self) -> HardwareStatusDto {
        let f1_units = self.f1_units.lock().unwrap().clone();
        let midi_ports = list_midi_input_ports();
        let connected_midi_port = self
            .midi_conn
            .lock()
            .unwrap()
            .as_ref()
            .map(|(name, _)| name.clone());
        let mapper = self.midi_mapper.lock().unwrap();
        HardwareStatusDto {
            f1_units,
            midi_ports,
            connected_midi_port,
            midi_bindings: mapper.bindings.clone(),
            learning_label: mapper.learning_target.as_ref().map(|(_, l)| l.clone()),
        }
    }

    /// Scan USB HID for up to 2× NI Traktor Kontrol F1 units and assign Lanes 1–4/9–12 vs 5–8/13–16 by serial.
    pub fn rescan_f1_units(&self) -> Vec<KontrolF1UnitState> {
        let serials = discover_kontrol_f1_serials();
        let saved_map: std::collections::HashMap<String, F1LanePair> = self
            .store
            .get_setting(SETTINGS_F1_PAIRS_KEY)
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        let existing_units = self.f1_units.lock().unwrap().clone();
        let mut units = Vec::new();
        let mut primary_taken = false;
        for (i, serial) in serials.into_iter().take(2).enumerate() {
            let pair = if let Some(&saved) = saved_map.get(&serial) {
                if saved == F1LanePair::L1_4 {
                    primary_taken = true;
                }
                saved
            } else if !primary_taken && i == 0 {
                primary_taken = true;
                F1LanePair::L1_4
            } else {
                F1LanePair::L5_8
            };
            let mut unit = KontrolF1UnitState::new(serial.clone(), pair);
            if let Some(prev) = existing_units.iter().find(|u| u.serial == serial) {
                unit.secondary_active = prev.secondary_active;
                unit.bank = prev.bank;
                unit.browse_mode = prev.browse_mode;
                unit.browse_cursor = prev.browse_cursor;
            }
            units.push(unit);
        }

        *self.f1_units.lock().unwrap() = units.clone();
        units
    }

    /// Swap Lanes 1–4/9–12 <-> Lanes 5–8/13–16 assignment between the two Kontrol F1 units and persist by USB serial.
    pub fn swap_f1_lane_pairs(&self) -> Vec<KontrolF1UnitState> {
        let mut units = self.f1_units.lock().unwrap();
        for u in units.iter_mut() {
            u.pair = match u.pair {
                F1LanePair::L1_4 => F1LanePair::L5_8,
                F1LanePair::L5_8 => F1LanePair::L1_4,
            };
            if u.browse_mode && u.browse_cursor.is_some() {
                u.browse_cursor = Some((u.active_lane_offset(), (u.bank as usize) * 4));
            }
        }
        let map: std::collections::HashMap<String, F1LanePair> = units
            .iter()
            .map(|u| (u.serial.clone(), u.pair))
            .collect();
        if let Ok(json) = serde_json::to_string(&map) {
            let _ = self.store.set_setting(SETTINGS_F1_PAIRS_KEY, &json);
        }
        units.clone()
    }

    /// Set the active pad page (`0` = Slots 1–4, `1` = Slots 5–8) for connected Kontrol F1 units.
    /// If `block` is `Some(0..=3)`, only updates units currently focused on that 4-lane block;
    /// if `None`, updates all connected F1 units.
    pub fn set_f1_bank(&self, block: Option<usize>, bank: u8) -> Vec<KontrolF1UnitState> {
        let mut units = self.f1_units.lock().unwrap();
        let clamped = bank.min(1);
        for u in units.iter_mut() {
            if block.map_or(true, |b| u.active_block_index() == b) {
                u.set_bank(clamped);
            }
        }
        units.clone()
    }

    /// Sync Browse Mode active state and/or highlighted `(lane, slot)` cursor from UI back to Kontrol F1 units
    /// so hardware Browse LED and RGB pad cursor stay in lockstep with the Sample Bank.
    pub fn set_f1_browse_state(
        &self,
        serial: Option<&str>,
        browse_mode: Option<bool>,
        cursor: Option<(usize, usize)>,
        clear_cursor: bool,
    ) -> Vec<KontrolF1UnitState> {
        let mut units = self.f1_units.lock().unwrap();
        if browse_mode == Some(true) {
            if let Some(target_serial) = serial {
                for u in units.iter_mut() {
                    if u.serial != target_serial {
                        u.set_browse_mode(false);
                    }
                }
            }
        }
        for u in units.iter_mut() {
            let matches = serial.map_or(true, |s| u.serial == s);
            if !matches {
                continue;
            }
            if let Some(mode) = browse_mode {
                u.set_browse_mode(mode);
            }
            if clear_cursor {
                u.set_browse_cursor(None);
            } else if let Some(pos) = cursor {
                if u.browse_mode {
                    u.set_browse_cursor(Some(pos));
                }
            }
        }
        units.clone()
    }

    /// Spawn the low-latency Kontrol F1 HID polling (250 Hz full queue drain) + change-driven RGB LED thread.
    pub fn start_f1_background_loop(&self, app: AppHandle) {
        if self.f1_thread_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let units_ref = Arc::clone(&self.f1_units);
        let engine = Arc::clone(&self.engine);
        let scenes = Arc::clone(&self.scenes);
        let display_awake = Arc::clone(&self.display_awake);

        thread::Builder::new()
            .name("mashedup-kontrol-f1-hid".into())
            .spawn(move || {
                let mut decoders: std::collections::HashMap<String, F1InputDecoder> =
                    std::collections::HashMap::new();
                let mut open_devices: std::collections::HashMap<String, hidapi::HidDevice> =
                    std::collections::HashMap::new();
                let mut last_led_reports: std::collections::HashMap<String, [u8; 81]> =
                    std::collections::HashMap::new();
                let mut hid_api: Option<hidapi::HidApi> = None;
                let mut tick = 0u64;
                let mut last_ui_emit = Instant::now() - Duration::from_millis(50);

                loop {
                    tick = tick.wrapping_add(1);
                    let blink_on = (tick / 62) % 2 == 0;
                    let force_led_keepalive = tick % 250 == 0;

                    let serials: Vec<(String, F1LanePair)> = {
                        units_ref
                            .lock()
                            .unwrap()
                            .iter()
                            .map(|u| (u.serial.clone(), u.pair))
                            .collect()
                    };

                    if serials.is_empty() {
                        open_devices.clear();
                        decoders.clear();
                        last_led_reports.clear();
                        hid_api = None;
                        thread::sleep(Duration::from_millis(250));
                        continue;
                    }

                    open_devices.retain(|s, _| serials.iter().any(|(cur, _)| cur == s));
                    decoders.retain(|s, _| serials.iter().any(|(cur, _)| cur == s));
                    last_led_reports.retain(|s, _| serials.iter().any(|(cur, _)| cur == s));

                    if hid_api.is_none() {
                        hid_api = hidapi::HidApi::new().ok();
                    }

                    if let Some(api) = hid_api.as_ref() {
                        let mut any_input_dispatched = false;

                        for (serial, _) in &serials {
                            if !open_devices.contains_key(serial) {
                                if let Ok(dev) =
                                    api.open_serial(NI_VENDOR_ID, KONTROL_F1_PRODUCT_ID, serial)
                                {
                                    let _ = dev.set_blocking_mode(false);
                                    open_devices.insert(serial.clone(), dev);
                                    decoders.remove(serial);
                                    last_led_reports.remove(serial);
                                }
                            }
                            let Some(dev) = open_devices.get(serial) else {
                                continue;
                            };

                            let mut buf = [0u8; 64];
                            let mut batch_events: Vec<F1Event> = Vec::new();
                            let mut read_err = false;
                            for _ in 0..64 {
                                match dev.read(&mut buf) {
                                    Ok(0) => break,
                                    Ok(n) if n >= 22 => {
                                        let dec = decoders.entry(serial.clone()).or_default();
                                        let mut guard = units_ref.lock().unwrap();
                                        let mut activated_browse = false;
                                        if let Some(u) =
                                            guard.iter_mut().find(|u| &u.serial == serial)
                                        {
                                            let decoded = dec.decode(&buf[..n], u);
                                            if decoded.iter().any(|ev| {
                                                matches!(
                                                    ev,
                                                    F1Event::BrowseModeToggled { active: true, .. }
                                                )
                                            }) {
                                                activated_browse = true;
                                            }
                                            batch_events.extend(decoded);
                                        }
                                        if activated_browse {
                                            for other in guard.iter_mut() {
                                                if &other.serial != serial {
                                                    other.set_browse_mode(false);
                                                }
                                            }
                                        }
                                    }
                                    Ok(_) => continue,
                                    Err(_) => {
                                        read_err = true;
                                        break;
                                    }
                                }
                            }

                            if read_err {
                                open_devices.remove(serial);
                                decoders.remove(serial);
                                last_led_reports.remove(serial);
                                continue;
                            }

                            if !batch_events.is_empty() {
                                let mut latest_vol: [Option<f32>; NUM_LANES] = [None; NUM_LANES];
                                let mut latest_flt: [Option<f32>; NUM_LANES] = [None; NUM_LANES];
                                for ev in batch_events {
                                    match ev {
                                        F1Event::LaneVolume { lane, value } if lane < NUM_LANES => {
                                            latest_vol[lane] = Some(value);
                                        }
                                        F1Event::LaneFilter { lane, value } if lane < NUM_LANES => {
                                            latest_flt[lane] = Some(value);
                                        }
                                        other => {
                                            dispatch_f1_event(
                                                &engine,
                                                &scenes,
                                                &app,
                                                serial,
                                                other,
                                            );
                                            any_input_dispatched = true;
                                        }
                                    }
                                }
                                for lane in 0..NUM_LANES {
                                    if let Some(v) = latest_vol[lane] {
                                        engine.set_lane_volume(lane, v);
                                        any_input_dispatched = true;
                                    }
                                    if let Some(f) = latest_flt[lane] {
                                        engine.set_lane_filter(lane, f);
                                        any_input_dispatched = true;
                                    }
                                }
                            }
                        }

                        if any_input_dispatched {
                            display_awake.notify_hardware_activity();
                        }

                        let should_check_leds =
                            any_input_dispatched || tick % 6 == 0 || force_led_keepalive;
                        if should_check_leds {
                            let telemetry: EngineTelemetry = engine.telemetry_light();
                            if any_input_dispatched
                                && last_ui_emit.elapsed() >= Duration::from_millis(32)
                            {
                                last_ui_emit = Instant::now();
                                let _ = app.emit("mashedup://telemetry", &telemetry);
                            }
                            for (serial, _) in &serials {
                                let Some(dev) = open_devices.get(serial) else {
                                    continue;
                                };
                                let unit_snap = {
                                    units_ref
                                        .lock()
                                        .unwrap()
                                        .iter()
                                        .find(|u| &u.serial == serial)
                                        .cloned()
                                };
                                if let Some(unit) = unit_snap {
                                    let quant_on = telemetry.quantize != QuantizeMode::Off;
                                    let report = build_f1_led_report(
                                        &unit,
                                        &telemetry.lanes,
                                        &telemetry.fx_units,
                                        telemetry.playing,
                                        quant_on,
                                        blink_on,
                                    );
                                    let changed = last_led_reports
                                        .get(serial)
                                        .map(|prev| prev != &report)
                                        .unwrap_or(true);
                                    if changed || force_led_keepalive {
                                        if dev.write(&report).is_err() {
                                            open_devices.remove(serial);
                                            decoders.remove(serial);
                                            last_led_reports.remove(serial);
                                        } else {
                                            last_led_reports.insert(serial.clone(), report);
                                        }
                                    }
                                }
                            }
                        }
                    }

                    thread::sleep(Duration::from_millis(4));
                }
            })
            .ok();
    }

    /// Connect to a CoreMIDI input port (e.g. Pioneer DDJ-FLX10) for real-time MIDI control & MIDI-Learn.
    /// When connecting a Pioneer DDJ-FLX10, also opens CoreMIDI output for live LED & Channel VU feedback.
    pub fn connect_midi_port(&self, port_name: &str, app: AppHandle) -> Result<()> {
        self.stop_flx10_led_loop();
        // Drop any existing input connection before re-opening
        self.midi_conn.lock().unwrap().take();

        let mut midi_in = MidiInput::new("MashedUp-MIDI")?;
        midi_in.ignore(Ignore::None);

        let port = midi_in
            .ports()
            .into_iter()
            .find(|p| midi_in.port_name(p).ok().as_deref() == Some(port_name))
            .ok_or_else(|| anyhow!("MIDI port not found: {port_name}"))?;

        let mapper = Arc::clone(&self.midi_mapper);
        let engine = Arc::clone(&self.engine);
        let scenes = Arc::clone(&self.scenes);
        let store = Arc::clone(&self.store);
        let recordings_dir = self.recordings_dir.clone();
        let display_awake = Arc::clone(&self.display_awake);

        let (tx, rx) = std::sync::mpsc::sync_channel::<[u8; 3]>(1024);

        let conn = midi_in
            .connect(
                &port,
                "mashedup-input",
                move |_stamp, message, _| {
                    // Keep CoreMIDI's real-time MIDIInPortThread lock-free, allocation-free, and
                    // minimal-stack: forward only Channel Voice CC / NoteOn messages to our worker.
                    if !message.is_empty() {
                        let status = message[0] & 0xF0;
                        // Any Channel Voice message (NoteOff/NoteOn/Aftertouch/CC/Program/PitchBend)
                        // counts as physical controller activity for display wake (ignoring Clock/SysEx).
                        if (0x80..=0xEF).contains(&status) {
                            display_awake.notify_hardware_activity();
                        }
                        if message.len() >= 3
                            && (status == 0xB0 || status == 0x90 || status == 0x80)
                        {
                            let _ = tx.try_send([message[0], message[1], message[2]]);
                        }
                    }
                },
                (),
            )
            .map_err(|e| anyhow!("Failed to open MIDI port {port_name}: {e}"))?;

        thread::Builder::new()
            .name("mashedup-midi-dispatch".into())
            .spawn(move || {
                while let Ok(msg) = rx.recv() {
                    let status = msg[0] & 0xF0;
                    let is_control_candidate =
                        status == 0xB0 || (status == 0x90 && (msg[2] & 0x7F) > 0);
                    if is_control_candidate {
                        let dispatch = mapper.lock().unwrap().handle_bytes(&msg);
                        if matches!(dispatch, MidiDispatch::Ignored) {
                            engine.broadcast_midi_to_instrument_lanes(msg[0], msg[1], msg[2]);
                        } else {
                            handle_midi_dispatch(
                                &engine,
                                &scenes,
                                &store,
                                &mapper,
                                &recordings_dir,
                                &app,
                                dispatch,
                            );
                        }
                    } else {
                        // NoteOff / NoteOn-vel-0 always forwards straight to armed Instrument Lanes
                        engine.broadcast_midi_to_instrument_lanes(msg[0], msg[1], msg[2]);
                    }
                }
            })
            .map_err(|e| anyhow!("Failed to spawn MIDI dispatch thread: {e}"))?;

        *self.midi_conn.lock().unwrap() = Some((port_name.to_string(), conn));
        let _ = self.store.set_setting(SETTINGS_MIDI_PORT_KEY, port_name);

        if is_ddj_flx10_port(port_name) {
            self.start_flx10_led_loop(port_name.to_string());
        }
        Ok(())
    }

    /// Auto-connect the saved MIDI port (or an attached Pioneer DDJ-FLX10) unless the user
    /// explicitly disconnected MIDI. Returns the connected port name if connected.
    pub fn auto_connect_midi(&self, app: AppHandle) -> Option<String> {
        if let Some((existing, _)) = self.midi_conn.lock().unwrap().as_ref() {
            return Some(existing.clone());
        }
        let ports = list_midi_input_ports();
        if ports.is_empty() {
            return None;
        }
        let saved = self.store.get_setting(SETTINGS_MIDI_PORT_KEY);
        let candidate = match saved.as_deref() {
            Some("") => None, // Respect explicit user disconnect
            Some(name) if ports.iter().any(|p| p == name) => Some(name.to_string()),
            _ => ports.into_iter().find(|p| is_ddj_flx10_port(p)),
        };
        if let Some(port_name) = candidate {
            if self.connect_midi_port(&port_name, app).is_ok() {
                return Some(port_name);
            }
        }
        None
    }

    fn stop_flx10_led_loop(&self) {
        if let Some(stop) = self.flx10_led_stop.lock().unwrap().take() {
            stop.store(true, Ordering::SeqCst);
        }
    }

    /// Spawn a lightweight (~25 Hz) change-driven CoreMIDI output loop to drive DDJ-FLX10
    /// Transport, Cue, Mute, Color FX, Beat FX, Channel VU meter, and RGB Performance Pad LEDs.
    fn start_flx10_led_loop(&self, port_name: String) {
        let stop = Arc::new(AtomicBool::new(false));
        *self.flx10_led_stop.lock().unwrap() = Some(Arc::clone(&stop));

        let engine = Arc::clone(&self.engine);
        let scenes = Arc::clone(&self.scenes);

        thread::Builder::new()
            .name("mashedup-flx10-led".into())
            .spawn(move || {
                let Ok(midi_out) = MidiOutput::new("MashedUp-FLX10-LED") else {
                    return;
                };
                let port = midi_out
                    .ports()
                    .into_iter()
                    .find(|p| midi_out.port_name(p).ok().as_deref() == Some(port_name.as_str()))
                    .or_else(|| {
                        midi_out.ports().into_iter().find(|p| {
                            midi_out
                                .port_name(p)
                                .ok()
                                .map(|n| is_ddj_flx10_port(&n))
                                .unwrap_or(false)
                        })
                    });
                let Some(port) = port else {
                    return;
                };
                let Ok(mut conn) = midi_out.connect(&port, "mashedup-flx10-out") else {
                    return;
                };

                let mut last_state: HashMap<(u8, u8), u8> = HashMap::new();
                let mut tick = 0u64;

                while !stop.load(Ordering::Relaxed) {
                    tick = tick.wrapping_add(1);
                    let blink_on = (tick / 6) % 2 == 0; // ~2 Hz queued pad blink
                    let force_refresh = tick == 1 || tick % 75 == 0; // periodic sync every ~3s

                    let tel = engine.telemetry_light();
                    let scenes_pop: Vec<bool> = {
                        scenes
                            .lock()
                            .unwrap()
                            .iter()
                            .map(|s| s.active_slots.iter().any(|x| x.is_some()))
                            .collect()
                    };

                    let msgs = build_ddj_flx10_led_messages(
                        &tel.lanes,
                        &tel.fx_units,
                        tel.playing,
                        tel.quantize,
                        &scenes_pop,
                        blink_on,
                    );

                    for msg in msgs {
                        let key = (msg[0], msg[1]);
                        let prev = last_state.get(&key).copied();
                        let is_pad_led = matches!(msg[0], 0x97..=0x9E);

                        if is_pad_led && msg[2] == 0x00 {
                            // On Pioneer DDJ-FLX10, NoteOn 0x9p <note> 0x00 enters Pioneer's
                            // dimmer state (low purple in Hot Cue mode). Leave untouched empty
                            // pads unaddressed so they stay completely off, and only send 0x00
                            // when clearing a pad that was previously lit.
                            if prev.unwrap_or(0) > 0 {
                                if conn.send(&msg).is_err() {
                                    return;
                                }
                                last_state.insert(key, 0x00);
                            }
                            continue;
                        }

                        let changed = prev != Some(msg[2]);
                        if changed || force_refresh {
                            if conn.send(&msg).is_err() {
                                return;
                            }
                            last_state.insert(key, msg[2]);
                        }
                    }

                    thread::sleep(Duration::from_millis(40));
                }

                // Cleanly turn off mapped LEDs/VU meters on disconnect
                for ((status, data1), val) in last_state {
                    if val != 0 {
                        let _ = conn.send(&[status, data1, 0x00]);
                    }
                }
            })
            .ok();
    }

    pub fn disconnect_midi(&self) {
        self.stop_flx10_led_loop();
        self.midi_conn.lock().unwrap().take();
        let _ = self.store.set_setting(SETTINGS_MIDI_PORT_KEY, "");
    }

    pub fn arm_midi_learn(&self, target: MidiTarget, label: String) {
        self.midi_mapper.lock().unwrap().arm_learn(target, label);
    }

    pub fn cancel_midi_learn(&self) {
        self.midi_mapper.lock().unwrap().cancel_learn();
    }

    pub fn remove_midi_binding(&self, id: &str) {
        let mut mapper = self.midi_mapper.lock().unwrap();
        mapper.remove_binding(id);
        if let Ok(json) = serde_json::to_string(&mapper.bindings) {
            let _ = self.store.set_setting(SETTINGS_MIDI_KEY, &json);
        }
    }

    pub fn reset_ddj_flx10_preset(&self) -> Vec<MidiBinding> {
        let mut mapper = self.midi_mapper.lock().unwrap();
        mapper.bindings = ddj_flx10_default_preset();
        mapper.learning_target = None;
        if let Ok(json) = serde_json::to_string(&mapper.bindings) {
            let _ = self.store.set_setting(SETTINGS_MIDI_KEY, &json);
        }
        mapper.bindings.clone()
    }

    pub fn inject_midi_bytes(&self, bytes: &[u8], app: &AppHandle) -> String {
        let dispatch = self.midi_mapper.lock().unwrap().handle_bytes(bytes);
        let label = format!("{:?}", dispatch);
        handle_midi_dispatch(
            &self.engine,
            &self.scenes,
            &self.store,
            &self.midi_mapper,
            &self.recordings_dir,
            app,
            dispatch,
        );
        label
    }
}

fn dispatch_f1_event(
    engine: &AudioEngine,
    scenes: &Mutex<Vec<MashupSceneDto>>,
    app: &AppHandle,
    serial: &str,
    ev: F1Event,
) {
    match ev {
        F1Event::PadPressed {
            lane,
            slot,
            immediate,
        } => engine.toggle_slot(lane, slot, immediate),
        F1Event::LaneMuteToggle { lane } => {
            engine.toggle_lane_mute(lane);
        }
        F1Event::LaneCycleColorFx { lane } => {
            engine.cycle_lane_color_fx(lane);
        }
        F1Event::LaneVolume { lane, value } => engine.set_lane_volume(lane, value),
        F1Event::LaneFilter { lane, value } => engine.set_lane_filter(lane, value),
        F1Event::QuantToggle => {
            engine.cycle_quantize();
        }
        F1Event::TogglePlay => {
            engine.toggle_playing();
        }
        F1Event::StopLaneGroup { lane_offset } => {
            engine.stop_lane_group(lane_offset);
        }
        F1Event::CycleGroupColorFx { lane_offset } => {
            engine.cycle_lane_group_color_fx(lane_offset);
        }
        F1Event::CycleFxBeatDiv { unit } => {
            engine.next_fx_unit_beat_div(unit);
        }
        F1Event::ToggleFxUnit { unit } => {
            engine.toggle_fx_unit_enabled(unit);
        }
        F1Event::CaptureScene => {
            let active = engine.capture_active_scene();
            let mut guard = scenes.lock().unwrap();
            let target_idx = guard
                .iter()
                .position(|s| s.active_slots.iter().all(|x| x.is_none()))
                .unwrap_or(0);
            if let Some(sc) = guard.get_mut(target_idx) {
                sc.active_slots = active;
            }
            let _ = app.emit("mashedup://scenes-updated", guard.clone());
        }
        F1Event::BlockToggled { .. } | F1Event::BankChanged { .. } => {
            let _ = app.emit("mashedup://hardware-updated", true);
        }
        F1Event::BrowseModeToggled {
            active,
            lane_offset,
            bank,
        } => {
            let _ = app.emit(
                "mashedup://f1-browse",
                F1BrowseEventDto::ModeToggled {
                    serial: serial.to_string(),
                    active,
                    lane_offset,
                    bank,
                },
            );
            let _ = app.emit("mashedup://hardware-updated", true);
        }
        F1Event::BrowseEncoderTurn { delta, lane_offset } => {
            let _ = app.emit(
                "mashedup://f1-browse",
                F1BrowseEventDto::EncoderTurn {
                    serial: serial.to_string(),
                    delta,
                    lane_offset,
                },
            );
        }
        F1Event::BrowseEncoderPush { shift } => {
            let _ = app.emit(
                "mashedup://f1-browse",
                F1BrowseEventDto::EncoderPush {
                    serial: serial.to_string(),
                    shift,
                },
            );
        }
        F1Event::BrowseStemToggle { stem } => {
            let _ = app.emit(
                "mashedup://f1-browse",
                F1BrowseEventDto::StemToggle {
                    serial: serial.to_string(),
                    stem,
                },
            );
        }
        F1Event::BrowseFullMix => {
            let _ = app.emit(
                "mashedup://f1-browse",
                F1BrowseEventDto::FullMix {
                    serial: serial.to_string(),
                },
            );
        }
    }
}

fn handle_midi_dispatch(
    engine: &AudioEngine,
    scenes: &Mutex<Vec<MashupSceneDto>>,
    store: &LibraryStore,
    mapper: &Mutex<MidiLearnMapper>,
    recordings_dir: &PathBuf,
    app: &AppHandle,
    dispatch: MidiDispatch,
) {
    match dispatch {
        MidiDispatch::Learned(binding) => {
            if let Ok(json) = serde_json::to_string(&mapper.lock().unwrap().bindings) {
                let _ = store.set_setting(SETTINGS_MIDI_KEY, &json);
            }
            let _ = app.emit("mashedup://midi-learned", binding);
        }
        MidiDispatch::Control { target, value } => match target {
            MidiTarget::LaneVolume { lane } => engine.set_lane_volume(lane, value),
            MidiTarget::LaneFilter { lane } => engine.set_lane_filter(lane, value * 2.0 - 1.0),
            MidiTarget::LaneColorFxNext { lane } => {
                if value > 0.0 {
                    engine.cycle_lane_color_fx(lane);
                }
            }
            MidiTarget::ColorFxSelect { kind, lane_offset } => {
                if value > 0.0 {
                    for offset in 0..4usize {
                        if let Some(lane) = lane_offset.checked_add(offset) {
                            if lane < NUM_LANES {
                                engine.set_lane_color_fx(lane, kind);
                            }
                        }
                    }
                }
            }
            MidiTarget::LaneMute { lane } => {
                if value > 0.0 {
                    engine.toggle_lane_mute(lane);
                }
            }
            MidiTarget::LaneCue { lane } => {
                if value > 0.0 {
                    engine.toggle_lane_cue(lane);
                }
            }
            MidiTarget::LaneStop { lane } => {
                if value > 0.0 {
                    engine.stop_lane(lane, false);
                }
            }
            MidiTarget::SlotToggle {
                lane,
                slot,
                immediate,
            } => {
                if value > 0.0 {
                    engine.toggle_slot(lane, slot, immediate);
                }
            }
            MidiTarget::FxUnitToggle { unit } => {
                if value > 0.0 {
                    engine.toggle_fx_unit_enabled(unit);
                }
            }
            MidiTarget::FxUnitWet { unit } => engine.set_fx_unit_wet(unit, value),
            MidiTarget::FxUnitParam { unit } => engine.set_fx_unit_param(unit, value),
            MidiTarget::FxUnitKindNext { unit } => {
                if value > 0.0 {
                    engine.cycle_fx_unit_kind(unit);
                }
            }
            MidiTarget::FxUnitKindSet { unit, kind } => {
                if value > 0.0 {
                    engine.set_fx_unit_kind(unit, kind);
                }
            }
            MidiTarget::FxUnitBeatDivNext { unit } => {
                if value > 0.0 {
                    engine.next_fx_unit_beat_div(unit);
                }
            }
            MidiTarget::FxUnitBeatDivPrev { unit } => {
                if value > 0.0 {
                    engine.prev_fx_unit_beat_div(unit);
                }
            }
            MidiTarget::FxUnitRoutingSet {
                unit,
                lane_mask,
                master,
            } => {
                if value > 0.0 {
                    engine.set_fx_unit_routing(unit, lane_mask, master);
                }
            }
            MidiTarget::MasterTempo => {
                let bpm = ((85.0 + (value as f64) * 80.0) * 10.0).round() / 10.0;
                engine.set_master_bpm(bpm);
            }
            MidiTarget::CueMix => {
                engine.set_cue_mix(value);
            }
            MidiTarget::PlayPause => {
                if value > 0.0 {
                    engine.toggle_playing();
                }
            }
            MidiTarget::StopAll => {
                if value > 0.0 {
                    engine.stop_all();
                }
            }
            MidiTarget::QuantizeNext => {
                if value > 0.0 {
                    engine.cycle_quantize();
                }
            }
            MidiTarget::TriggerScene { scene_index } => {
                if value > 0.0 {
                    let guard = scenes.lock().unwrap();
                    if let Some(sc) = guard.get(scene_index) {
                        engine.trigger_scene(&sc.active_slots);
                    }
                }
            }
            MidiTarget::CaptureScene { scene_index } => {
                if value > 0.0 {
                    let active = engine.capture_active_scene();
                    let mut guard = scenes.lock().unwrap();
                    if let Some(sc) = guard.get_mut(scene_index) {
                        sc.active_slots = active;
                    }
                    let _ = app.emit("mashedup://scenes-updated", guard.clone());
                }
            }
            MidiTarget::RecordToggle => {
                if value > 0.0 {
                    if engine.is_recording() {
                        if engine.stop_recording().is_ok() {
                            let _ = app.emit("mashedup://recordings-updated", true);
                        }
                    } else {
                        let format = crate::commands::load_recorder_format(store);
                        let ext = match format {
                            RecorderFormat::Wav => "wav",
                            RecorderFormat::Flac => "flac",
                        };
                        let stamp = Utc::now().format("%Y%m%d_%H%M%S");
                        let out_path = recordings_dir.join(format!("mashedup_set_{stamp}.{ext}"));
                        if engine.start_recording(out_path, format).is_ok() {
                            let _ = app.emit("mashedup://recordings-updated", true);
                        }
                    }
                }
            }
        },
        MidiDispatch::Ignored => {}
    }
}
