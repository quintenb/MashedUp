//! Phase 4 Hardware Coordinator:
//! - **2× NI Traktor Kontrol F1** (Native USB HID via `hidapi`, serial-based Deck A/C & B/D pairing,
//!   live RGB pad feedback, queued blink, 7-segment display sync)
//! - **Pioneer DDJ-FLX10 + Generic MIDI-Learn** (CoreMIDI via `midir`, bundled FLX10 preset,
//!   interactive MIDI-Learn capture persisted to SQLite)

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use mashedup_audio_engine::engine::AudioEngine;
use mashedup_audio_engine::kontrol_f1::{
    build_f1_led_report, discover_kontrol_f1_serials, F1DeckPair, F1Event, F1InputDecoder,
    KontrolF1UnitState, KONTROL_F1_PRODUCT_ID, NI_VENDOR_ID,
};
use mashedup_audio_engine::midi::{
    ddj_flx10_default_preset, list_midi_input_ports, MidiBinding, MidiDispatch, MidiLearnMapper,
    MidiTarget,
};
use mashedup_audio_engine::types::{EngineTelemetry, QuantizeMode};
use midir::{Ignore, MidiInput, MidiInputConnection};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::db::{LibraryStore, MashupSceneDto};

const SETTINGS_MIDI_KEY: &str = "midi_bindings_v1";
const SETTINGS_F1_PAIRS_KEY: &str = "f1_serial_pairs_v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareStatusDto {
    pub f1_units: Vec<KontrolF1UnitState>,
    pub midi_ports: Vec<String>,
    pub connected_midi_port: Option<String>,
    pub midi_bindings: Vec<MidiBinding>,
    pub learning_label: Option<String>,
}

pub struct HardwareManager {
    f1_units: Arc<Mutex<Vec<KontrolF1UnitState>>>,
    midi_mapper: Arc<Mutex<MidiLearnMapper>>,
    midi_conn: Mutex<Option<(String, MidiInputConnection<()>)>>,
    f1_thread_running: Arc<AtomicBool>,
    store: Arc<LibraryStore>,
    engine: Arc<AudioEngine>,
    scenes: Arc<Mutex<Vec<MashupSceneDto>>>,
}

impl HardwareManager {
    pub fn new(
        store: Arc<LibraryStore>,
        engine: Arc<AudioEngine>,
        scenes: Arc<Mutex<Vec<MashupSceneDto>>>,
    ) -> Self {
        // Restore saved MIDI-Learn bindings or default to the bundled Pioneer DDJ-FLX10 preset
        let mut mapper = MidiLearnMapper::default();
        if let Some(raw) = store.get_setting(SETTINGS_MIDI_KEY) {
            if let Ok(saved) = serde_json::from_str::<Vec<MidiBinding>>(&raw) {
                if !saved.is_empty() {
                    mapper.bindings = saved;
                }
            }
        }

        let mgr = Self {
            f1_units: Arc::new(Mutex::new(Vec::new())),
            midi_mapper: Arc::new(Mutex::new(mapper)),
            midi_conn: Mutex::new(None),
            f1_thread_running: Arc::new(AtomicBool::new(false)),
            store,
            engine,
            scenes,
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

    /// Scan USB HID for up to 2× NI Traktor Kontrol F1 units and assign Deck A/C vs B/D by serial.
    pub fn rescan_f1_units(&self) -> Vec<KontrolF1UnitState> {
        let serials = discover_kontrol_f1_serials();
        let saved_map: std::collections::HashMap<String, F1DeckPair> = self
            .store
            .get_setting(SETTINGS_F1_PAIRS_KEY)
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        let existing_units = self.f1_units.lock().unwrap().clone();
        let mut units = Vec::new();
        let mut ac_taken = false;
        for (i, serial) in serials.into_iter().take(2).enumerate() {
            let pair = if let Some(&saved) = saved_map.get(&serial) {
                if saved == F1DeckPair::AC {
                    ac_taken = true;
                }
                saved
            } else if !ac_taken && i == 0 {
                ac_taken = true;
                F1DeckPair::AC
            } else {
                F1DeckPair::BD
            };
            let mut unit = KontrolF1UnitState::new(serial.clone(), pair);
            if let Some(prev) = existing_units.iter().find(|u| u.serial == serial) {
                unit.secondary_active = prev.secondary_active;
                unit.bank = prev.bank;
            }
            units.push(unit);
        }

        *self.f1_units.lock().unwrap() = units.clone();
        units
    }

    /// Swap Deck A/C <-> B/D assignment between the two Kontrol F1 units and persist by USB serial.
    pub fn swap_f1_deck_pairs(&self) -> Vec<KontrolF1UnitState> {
        let mut units = self.f1_units.lock().unwrap();
        for u in units.iter_mut() {
            u.pair = match u.pair {
                F1DeckPair::AC => F1DeckPair::BD,
                F1DeckPair::BD => F1DeckPair::AC,
            };
        }
        let map: std::collections::HashMap<String, F1DeckPair> = units
            .iter()
            .map(|u| (u.serial.clone(), u.pair))
            .collect();
        if let Ok(json) = serde_json::to_string(&map) {
            let _ = self.store.set_setting(SETTINGS_F1_PAIRS_KEY, &json);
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
                    // ~2 Hz queued pad blink (250 Hz loop -> toggle every 62 ticks = ~248 ms)
                    let blink_on = (tick / 62) % 2 == 0;
                    let force_led_keepalive = tick % 250 == 0;

                    let serials: Vec<(String, F1DeckPair)> = {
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

                    // Drop devices/caches that are no longer in the active serial list
                    open_devices.retain(|s, _| serials.iter().any(|(cur, _)| cur == s));
                    decoders.retain(|s, _| serials.iter().any(|(cur, _)| cur == s));
                    last_led_reports.retain(|s, _| serials.iter().any(|(cur, _)| cur == s));

                    if hid_api.is_none() {
                        hid_api = hidapi::HidApi::new().ok();
                    }

                    if let Some(api) = hid_api.as_ref() {
                        let mut any_input_dispatched = false;

                        // 1. Drain ALL queued HID input reports from every connected F1 immediately
                        // so faders, knobs, pads, and mute buttons have zero queue backlog!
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
                                        if let Some(u) =
                                            guard.iter_mut().find(|u| &u.serial == serial)
                                        {
                                            batch_events.extend(dec.decode(&buf[..n], u));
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
                                // Coalesce rapid analog knob/fader updates within this drained batch
                                // to the latest value per (deck, stem) while preserving all button events!
                                let mut latest_vol: [[Option<f32>; 4]; 4] = [[None; 4]; 4];
                                let mut latest_flt: [[Option<f32>; 4]; 4] = [[None; 4]; 4];
                                for ev in batch_events {
                                    match ev {
                                        F1Event::ColumnVolume { deck, stem, value } => {
                                            latest_vol[deck.index()][stem.index()] = Some(value);
                                        }
                                        F1Event::ColumnFilter { deck, stem, value } => {
                                            latest_flt[deck.index()][stem.index()] = Some(value);
                                        }
                                        other => {
                                            dispatch_f1_event(&engine, &scenes, &app, other);
                                            any_input_dispatched = true;
                                        }
                                    }
                                }
                                for (di, deck) in
                                    mashedup_audio_engine::types::DeckId::ALL.into_iter().enumerate()
                                {
                                    for (si, stem) in
                                        mashedup_audio_engine::types::StemType::ALL
                                            .into_iter()
                                            .enumerate()
                                    {
                                        if let Some(v) = latest_vol[di][si] {
                                            engine.set_column_volume(deck, stem, v);
                                            any_input_dispatched = true;
                                        }
                                        if let Some(f) = latest_flt[di][si] {
                                            engine.set_column_filter(deck, stem, f);
                                            any_input_dispatched = true;
                                        }
                                    }
                                }
                            }
                        }

                        // 2. Push lightweight telemetry (without 128-slot waveforms) to UI at <=30 Hz
                        //    during rapid fader/knob sweeps (audio engine already received commands at 250 Hz!),
                        //    and update F1 LEDs whenever visual state changed!
                        let should_check_leds = any_input_dispatched || tick % 6 == 0 || force_led_keepalive;
                        if should_check_leds {
                            let telemetry: EngineTelemetry = engine.telemetry_light();
                            if any_input_dispatched && last_ui_emit.elapsed() >= Duration::from_millis(32) {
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
                                    let deck_snap = &telemetry.decks[unit.active_deck().index()];
                                    let quant_on = telemetry.quantize != QuantizeMode::Off;
                                    let report = build_f1_led_report(
                                        &unit,
                                        deck_snap,
                                        &telemetry.fx_units,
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

                    thread::sleep(Duration::from_millis(4)); // 250 Hz low-latency HID loop
                }
            })
            .ok();
    }

    /// Connect to a CoreMIDI input port (e.g. Pioneer DDJ-FLX10) for real-time MIDI control & MIDI-Learn.
    pub fn connect_midi_port(&self, port_name: &str, app: AppHandle) -> Result<()> {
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

        let conn = midi_in
            .connect(
                &port,
                "mashedup-input",
                move |_stamp, message, _| {
                    let dispatch = mapper.lock().unwrap().handle_bytes(message);
                    handle_midi_dispatch(&engine, &scenes, &store, &mapper, &app, dispatch);
                },
                (),
            )
            .map_err(|e| anyhow!("Failed to open MIDI port {port_name}: {e}"))?;

        *self.midi_conn.lock().unwrap() = Some((port_name.to_string(), conn));
        Ok(())
    }

    pub fn disconnect_midi(&self) {
        self.midi_conn.lock().unwrap().take();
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

    /// Inject raw MIDI bytes (useful for testing MIDI-Learn & FLX10 mappings directly from UI/tests).
    pub fn inject_midi_bytes(&self, bytes: &[u8], app: &AppHandle) -> String {
        let dispatch = self.midi_mapper.lock().unwrap().handle_bytes(bytes);
        let label = format!("{:?}", dispatch);
        handle_midi_dispatch(
            &self.engine,
            &self.scenes,
            &self.store,
            &self.midi_mapper,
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
    ev: F1Event,
) {
    match ev {
        F1Event::PadPressed {
            deck,
            stem,
            slot,
            immediate,
        } => engine.toggle_slot(deck, stem, slot, immediate),
        F1Event::ColumnMuteToggle { deck, stem } => {
            engine.toggle_column_mute(deck, stem);
        }
        F1Event::ColumnCycleColorFx { deck, stem } => {
            let next = engine.telemetry_light().decks[deck.index()].columns[stem.index()]
                .color_fx
                .next();
            engine.set_column_color_fx(deck, stem, next);
        }
        F1Event::ColumnVolume { deck, stem, value } => {
            engine.set_column_volume(deck, stem, value)
        }
        F1Event::ColumnFilter { deck, stem, value } => {
            engine.set_column_filter(deck, stem, value)
        }
        F1Event::QuantToggle => {
            let next = engine.telemetry_light().quantize.next();
            engine.set_quantize(next);
        }
        F1Event::SyncToggle { deck } => {
            let cur = engine.telemetry_light().decks[deck.index()].sync;
            engine.set_deck_sync(deck, !cur);
        }
        F1Event::SetMasterDeck { deck } => {
            engine.set_master_deck(deck);
        }
        F1Event::CycleColorFx { deck, columns } => {
            let tel = engine.telemetry_light();
            if columns {
                let next = tel.decks[deck.index()].columns[0].color_fx.next();
                for stem in mashedup_audio_engine::types::StemType::ALL {
                    engine.set_column_color_fx(deck, stem, next);
                }
            } else {
                let next = tel.decks[deck.index()].color_fx.next();
                engine.set_deck_color_fx(deck, next);
            }
        }
        F1Event::CycleFxBeatDiv { unit } => {
            let tel = engine.telemetry_light();
            if let Some(u) = tel.fx_units.get(unit) {
                engine.set_fx_unit_beat_div(unit, u.beat_div.next());
            }
        }
        F1Event::ToggleFxUnit { unit } => {
            let tel = engine.telemetry_light();
            if let Some(u) = tel.fx_units.get(unit) {
                engine.set_fx_unit_enabled(unit, !u.enabled);
            }
        }
        F1Event::CaptureScene => {
            let active = engine.capture_active_scene();
            let mut guard = scenes.lock().unwrap();
            // Capture into the first empty scene slot or Scene 1
            let target_idx = guard
                .iter()
                .position(|s| s.active_slots.iter().flatten().all(|x| x.is_none()))
                .unwrap_or(0);
            if let Some(sc) = guard.get_mut(target_idx) {
                sc.active_slots = active;
            }
            let _ = app.emit("mashedup://scenes-updated", guard.clone());
        }
        F1Event::DeckToggled { .. } | F1Event::BankChanged { .. } => {
            let _ = app.emit("mashedup://hardware-updated", true);
        }
    }
}

fn handle_midi_dispatch(
    engine: &AudioEngine,
    scenes: &Mutex<Vec<MashupSceneDto>>,
    store: &LibraryStore,
    mapper: &Mutex<MidiLearnMapper>,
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
            MidiTarget::DeckVolume { deck } => engine.set_deck_volume(deck, value),
            MidiTarget::DeckTrim { deck } => engine.set_deck_trim(deck, value),
            MidiTarget::DeckEqLow { deck } => {
                let d = &engine.telemetry_light().decks[deck.index()];
                engine.set_deck_eq(deck, value, d.eq_mid, d.eq_high);
            }
            MidiTarget::DeckEqMid { deck } => {
                let d = &engine.telemetry_light().decks[deck.index()];
                engine.set_deck_eq(deck, d.eq_low, value, d.eq_high);
            }
            MidiTarget::DeckEqHigh { deck } => {
                let d = &engine.telemetry_light().decks[deck.index()];
                engine.set_deck_eq(deck, d.eq_low, d.eq_mid, value);
            }
            MidiTarget::DeckFilter { deck } => {
                engine.set_deck_filter(deck, value * 2.0 - 1.0);
            }
            MidiTarget::DeckColorFxNext { deck } => {
                if value > 0.0 {
                    let next = engine.telemetry_light().decks[deck.index()].color_fx.next();
                    engine.set_deck_color_fx(deck, next);
                }
            }
            MidiTarget::DeckCue { deck } => {
                if value > 0.0 {
                    engine.toggle_deck_cue(deck);
                }
            }
            MidiTarget::DeckMaster { deck } => {
                if value > 0.0 {
                    engine.set_master_deck(deck);
                }
            }
            MidiTarget::DeckTempo { deck } => {
                // Map 0..1 -> 85..165 BPM
                engine.set_deck_bpm(deck, 85.0 + (value as f64) * 80.0);
            }
            MidiTarget::DeckSync { deck } => {
                if value > 0.0 {
                    let cur = engine.telemetry_light().decks[deck.index()].sync;
                    engine.set_deck_sync(deck, !cur);
                }
            }
            MidiTarget::DeckKeySync { deck } => {
                if value > 0.0 {
                    let cur = engine.telemetry_light().decks[deck.index()].key_sync;
                    engine.set_deck_key_sync(deck, !cur);
                }
            }
            MidiTarget::ColumnVolume { deck, stem } => engine.set_column_volume(deck, stem, value),
            MidiTarget::ColumnFilter { deck, stem } => {
                engine.set_column_filter(deck, stem, value * 2.0 - 1.0)
            }
            MidiTarget::ColumnMute { deck, stem } => {
                if value > 0.0 {
                    engine.toggle_column_mute(deck, stem);
                }
            }
            MidiTarget::FxUnitToggle { unit } => {
                if value > 0.0 {
                    if let Some(u) = engine.telemetry_light().fx_units.get(unit) {
                        engine.set_fx_unit_enabled(unit, !u.enabled);
                    }
                }
            }
            MidiTarget::FxUnitWet { unit } => {
                engine.set_fx_unit_wet(unit, value);
            }
            MidiTarget::FxUnitParam { unit } => {
                engine.set_fx_unit_param(unit, value);
            }
            MidiTarget::FxUnitKindNext { unit } => {
                if value > 0.0 {
                    if let Some(u) = engine.telemetry_light().fx_units.get(unit) {
                        engine.set_fx_unit_kind(unit, u.kind.next());
                    }
                }
            }
            MidiTarget::FxUnitBeatDivNext { unit } => {
                if value > 0.0 {
                    if let Some(u) = engine.telemetry_light().fx_units.get(unit) {
                        engine.set_fx_unit_beat_div(unit, u.beat_div.next());
                    }
                }
            }
            MidiTarget::MasterTempo => {
                // Map 0..1 -> 85..165 BPM
                engine.set_master_bpm(85.0 + (value as f64) * 80.0);
            }
            MidiTarget::Crossfader => engine.set_crossfader(value * 2.0 - 1.0),
            MidiTarget::CueMix => {
                let mut r = engine.routing_config();
                r.cue_mix = value;
                let _ = engine.set_routing(r);
            }
            MidiTarget::TriggerScene { scene_index } => {
                if value > 0.0 {
                    let guard = scenes.lock().unwrap();
                    if let Some(sc) = guard.get(scene_index) {
                        engine.trigger_scene(&sc.active_slots);
                    }
                }
            }
            MidiTarget::RecordToggle => {}
        },
        MidiDispatch::Ignored => {}
    }
}
