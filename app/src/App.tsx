import { useCallback, useEffect, useMemo, useState } from "react";
import { toast } from "sonner";
import { api, isTauri } from "./api";
import { QuickCreateSamplePackDialog } from "./components/AddToSamplePackMenu";
import { HardwareSettingsView, type SettingsSection } from "./components/HardwareSettingsView";
import { IngestRuntimeBanner } from "./components/IngestRuntimeBanner";
import { LibraryView } from "./components/LibraryView";
import { MasterHeader, type AppView } from "./components/MasterHeader";
import { MidiEditorView, type MidiEditTarget } from "./components/MidiEditorView";
import { PerformanceView } from "./components/PerformanceView";
import { PrepEditorView } from "./components/PrepEditorView";
import { SampleEditorView, type SampleEditTarget } from "./components/SampleEditorView";
import { Toaster } from "./components/ui/sonner";
import { TooltipProvider } from "./components/ui/tooltip";
import { pushLiveMeterFrame, syncMetersFromTelemetry } from "./lib/liveMeters";
import {
  NUM_LANES,
  SLOTS_PER_LANE,
  isVisibleLaneCount,
  type EngineTelemetry,
  type FxUnitSnapshot,
  type HardwareStatusDto,
  type IngestJobDto,
  type IngestRuntimeStatusDto,
  type LaneSnapshot,
  type MashupSetDto,
  type MidiNoteEvent,
  type PluginSlotSnapshot,
  type PrepareProgressEvent,
  type RecorderFormat,
  type RecordingDto,
  type SamplePackDto,
  type SlotPickerTarget,
  type SlotSnapshot,
  type StemSeparatorBackend,
  type TrackDto,
  type VisibleLaneCount,
} from "./types";

const VISIBLE_LANES_STORAGE_KEY = "mashedup.visibleLaneCount";
const RECORDING_FORMAT_STORAGE_KEY = "mashedup.recordingFormat";

function readInitialRecordingFormat(): RecorderFormat {
  try {
    const raw = window.localStorage.getItem(RECORDING_FORMAT_STORAGE_KEY);
    if (raw === "wav" || raw === "flac") return raw;
  } catch {
    // Ignore storage errors in restricted contexts
  }
  return "wav";
}

function readInitialVisibleLaneCount(): VisibleLaneCount {
  try {
    const raw = window.localStorage.getItem(VISIBLE_LANES_STORAGE_KEY);
    if (raw !== null) {
      const parsed = Number(raw);
      if (isVisibleLaneCount(parsed)) return parsed;
    }
  } catch {
    // Ignore storage errors in restricted contexts
  }
  return 8;
}

function createInitialTelemetry(): EngineTelemetry {
  return {
    master_bpm: 124.0,
    master_camelot: "8A",
    quantize: "bar1",
    playing: true,
    beat_phase: 0,
    bar_phase: 0,
    beat_in_bar: 0,
    bar_count: 0,
    master_peak_l: 0,
    master_peak_r: 0,
    master_limiter_gr_db: 0,
    cue_peak_l: 0,
    cue_peak_r: 0,
    cue_mix: 0.25,
    split_cue: false,
    recording: false,
    recording_sec: 0,
    recording_path: null,
    cue_preview_loop_id: null,
    cue_preview_position_sec: 0,
    cue_preview_exiting: false,
    track_preview_track_id: null,
    track_preview_playing: false,
    track_preview_position_sec: 0,
    track_preview_duration_sec: 0,
    audio_running: false,
    active_device: null,
    lanes: Array.from({ length: NUM_LANES }, (_, lane) => ({
      lane,
      label: null,
      mode: "sample",
      instrument_enabled: false,
      instrument: null,
      volume: 0.9,
      filter: 0,
      color_fx: "filter",
      superknob_id: null,
      muted: false,
      cue: false,
      active_slot: null,
      queued_slot: null,
      exiting_slot: null,
      progress: 0,
      peak_level: 0,
      slots: Array.from({ length: SLOTS_PER_LANE }, (_, slot_order) => ({
        slot_order,
        state: "empty",
        loop_id: null,
        track_id: null,
        track_title: null,
        label: null,
        lyrics_text: null,
        active_stems: [],
        available_stems: [],
        bar_count: 0,
        beat_count: 0,
        pickup_ms: 0,
        intro_beats: 0,
        outro_beats: 0,
        energy_score: 0,
        seam_score: 0,
        warp_mode: "beat_lock",
        camelot_key: null,
        semitone_override: 0,
        auto_semitones: 0,
        applied_semitones: 0,
        key_distance_warning: false,
        waveform_peaks: [],
      })),
    })),
    fx_units: [
      {
        unit: 0,
        enabled: false,
        kind: "dub_delay",
        wet: 0.55,
        param: 0.58,
        beat_div: "beat3_4",
        lane_mask: 0,
        master: false,
      },
      {
        unit: 1,
        enabled: false,
        kind: "beat_repeat",
        wet: 1.0,
        param: 0.75,
        beat_div: "beat1_4",
        lane_mask: 0,
        master: false,
      },
      {
        unit: 2,
        enabled: false,
        kind: "reverb",
        wet: 0.55,
        param: 0.62,
        beat_div: "beat1_2",
        lane_mask: 0,
        master: false,
      },
      {
        unit: 3,
        enabled: false,
        kind: "gater",
        wet: 0.85,
        param: 0.5,
        beat_div: "beat1_8",
        lane_mask: 0,
        master: false,
      },
    ],
  };
}

function pluginSlotEqual(
  a: PluginSlotSnapshot | null | undefined,
  b: PluginSlotSnapshot | null | undefined
): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return (
    a.plugin_id === b.plugin_id &&
    a.name === b.name &&
    a.manufacturer === b.manufacturer &&
    a.format === b.format &&
    a.category === b.category &&
    a.editor_open === b.editor_open &&
    a.latency_samples === b.latency_samples
  );
}

function fxUnitEqual(x: FxUnitSnapshot, y: FxUnitSnapshot): boolean {
  return (
    x.enabled === y.enabled &&
    x.kind === y.kind &&
    x.wet === y.wet &&
    x.param === y.param &&
    x.beat_div === y.beat_div &&
    x.lane_mask === y.lane_mask &&
    x.master === y.master &&
    pluginSlotEqual(x.plugin, y.plugin)
  );
}

/** Merge incremental FX units while preserving unchanged per-unit object references for React.memo. */
function mergeFxUnitsStable(
  prev: FxUnitSnapshot[],
  next: FxUnitSnapshot[] | undefined
): { units: FxUnitSnapshot[]; changed: boolean } {
  if (!Array.isArray(next) || next.length === 0) {
    return { units: prev, changed: false };
  }
  let changed = prev.length !== next.length;
  const merged = next.map((u, i) => {
    const prevUnit = prev[i];
    if (prevUnit && fxUnitEqual(prevUnit, u)) {
      return prevUnit;
    }
    changed = true;
    return u;
  });
  return { units: changed ? merged : prev, changed };
}

/** Carry forward cached `waveform_peaks` & `stem_waveform_peaks` when incremental Rust telemetry omits unchanged waveforms. */
function carryForwardLaneWaveforms(
  prevLane: LaneSnapshot | undefined,
  nextLane: LaneSnapshot
): LaneSnapshot {
  if (!prevLane) return nextLane;
  for (let si = 0; si < SLOTS_PER_LANE; si++) {
    const prevSlot = prevLane.slots[si];
    const nextSlot = nextLane.slots[si];
    if (!prevSlot || !nextSlot) continue;
    if (nextSlot.waveform_peaks === undefined) {
      if (nextSlot.state !== "empty" && nextSlot.loop_id === prevSlot.loop_id) {
        nextSlot.waveform_peaks = prevSlot.waveform_peaks;
        if (nextSlot.stem_waveform_peaks === undefined) {
          nextSlot.stem_waveform_peaks = prevSlot.stem_waveform_peaks;
        }
      }
    }
    if (
      nextSlot.midi_notes === undefined &&
      nextSlot.state !== "empty" &&
      nextSlot.slot_kind === "midi" &&
      nextSlot.midi_clip_id &&
      nextSlot.midi_clip_id === prevSlot.midi_clip_id
    ) {
      nextSlot.midi_notes = prevSlot.midi_notes;
    }
  }
  return nextLane;
}

function numberArraysEqual(a: number[] | undefined, b: number[] | undefined): boolean {
  if (a === b) return true;
  if ((a?.length ?? 0) !== (b?.length ?? 0)) return false;
  if (!a || !b) return true;
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

function midiNotesEqual(a: MidiNoteEvent[] | undefined, b: MidiNoteEvent[] | undefined): boolean {
  if (a === b) return true;
  if ((a?.length ?? 0) !== (b?.length ?? 0)) return false;
  if (!a || !b) return true;
  for (let i = 0; i < a.length; i++) {
    const na = a[i];
    const nb = b[i];
    if (
      na.pitch !== nb.pitch ||
      na.start_beat !== nb.start_beat ||
      na.duration_beats !== nb.duration_beats ||
      na.velocity !== nb.velocity
    ) {
      return false;
    }
  }
  return true;
}

/** Structural comparison of one LaneSnapshot (ignoring high-frequency peak/progress fields driven by liveMeters). */
function laneStructurallyEqual(a: LaneSnapshot, b: LaneSnapshot): boolean {
  if (
    a.label !== b.label ||
    (a.mode ?? "sample") !== (b.mode ?? "sample") ||
    Boolean(a.instrument_enabled) !== Boolean(b.instrument_enabled) ||
    !pluginSlotEqual(a.instrument, b.instrument) ||
    a.volume !== b.volume ||
    a.filter !== b.filter ||
    a.color_fx !== b.color_fx ||
    (a.superknob_id ?? null) !== (b.superknob_id ?? null) ||
    a.muted !== b.muted ||
    a.cue !== b.cue ||
    a.active_slot !== b.active_slot ||
    a.queued_slot !== b.queued_slot ||
    (a.exiting_slot ?? null) !== (b.exiting_slot ?? null) ||
    (a.tailing_slot ?? null) !== (b.tailing_slot ?? null)
  ) {
    return false;
  }
  for (let si = 0; si < SLOTS_PER_LANE; si++) {
    const sa = a.slots[si];
    const sb = b.slots[si];
    if (
      sa.state !== sb.state ||
      (sa.slot_kind ?? "audio") !== (sb.slot_kind ?? "audio") ||
      sa.loop_id !== sb.loop_id ||
      (sa.midi_clip_id ?? null) !== (sb.midi_clip_id ?? null) ||
      (sa.midi_instrument_id ?? null) !== (sb.midi_instrument_id ?? null) ||
      (sa.midi_instrument_name ?? null) !== (sb.midi_instrument_name ?? null) ||
      (sa.midi_instrument_format ?? null) !== (sb.midi_instrument_format ?? null) ||
      (sa.midi_sampler_root_note ?? null) !== (sb.midi_sampler_root_note ?? null) ||
      (sa.midi_sampler_pitch_mode ?? null) !== (sb.midi_sampler_pitch_mode ?? null) ||
      Boolean(sa.midi_plugin_editor_open) !== Boolean(sb.midi_plugin_editor_open) ||
      Boolean(sa.midi_is_drum_kit) !== Boolean(sb.midi_is_drum_kit) ||
      sa.track_id !== sb.track_id ||
      sa.track_title !== sb.track_title ||
      sa.label !== sb.label ||
      sa.stem_type !== sb.stem_type ||
      sa.bpm !== sb.bpm ||
      sa.warp_mode !== sb.warp_mode ||
      sa.camelot_key !== sb.camelot_key ||
      sa.semitone_override !== sb.semitone_override ||
      sa.auto_semitones !== sb.auto_semitones ||
      sa.applied_semitones !== sb.applied_semitones ||
      sa.key_distance_warning !== sb.key_distance_warning ||
      sa.key_sync !== sb.key_sync ||
      sa.play_mode !== sb.play_mode ||
      sa.quantize_oneshot !== sb.quantize_oneshot ||
      sa.warp_enabled !== sb.warp_enabled ||
      sa.color !== sb.color ||
      sa.stop_fx !== sb.stop_fx ||
      sa.stop_fx_beats !== sb.stop_fx_beats ||
      sa.stop_fx_decay !== sb.stop_fx_decay ||
      sa.bar_count !== sb.bar_count ||
      sa.beat_count !== sb.beat_count ||
      sa.pickup_ms !== sb.pickup_ms ||
      (sa.intro_beats ?? 0) !== (sb.intro_beats ?? 0) ||
      (sa.outro_beats ?? 0) !== (sb.outro_beats ?? 0) ||
      (sa.active_stems?.join(",") ?? "") !== (sb.active_stems?.join(",") ?? "") ||
      (sa.available_stems?.join(",") ?? "") !== (sb.available_stems?.join(",") ?? "")
    ) {
      return false;
    }
    if (!numberArraysEqual(sa.waveform_peaks, sb.waveform_peaks)) {
      return false;
    }
    if (!midiNotesEqual(sa.midi_notes, sb.midi_notes)) {
      return false;
    }
    if (sa.stem_waveform_peaks !== sb.stem_waveform_peaks) {
      if (
        !numberArraysEqual(sa.stem_waveform_peaks?.drums, sb.stem_waveform_peaks?.drums) ||
        !numberArraysEqual(
          sa.stem_waveform_peaks?.instrumental,
          sb.stem_waveform_peaks?.instrumental
        ) ||
        !numberArraysEqual(sa.stem_waveform_peaks?.vocals, sb.stem_waveform_peaks?.vocals)
      ) {
        return false;
      }
    }
  }
  return true;
}

/** Keep identical object references for unchanged lanes & FX units so React.memo skips untouched components! */
function mergeTelemetryStable(prev: EngineTelemetry, next: EngineTelemetry): EngineTelemetry {
  let lanesChanged = false;
  const lanes = next.lanes.map((lane, i) => {
    const prevLane = prev.lanes[i];
    const hydrated = carryForwardLaneWaveforms(prevLane, lane);
    if (prevLane && laneStructurallyEqual(prevLane, hydrated)) {
      return prevLane;
    }
    lanesChanged = true;
    return hydrated;
  });

  const { units: mergedFxUnits, changed: fxChanged } = mergeFxUnitsStable(
    prev.fx_units,
    next.fx_units
  );

  if (
    !lanesChanged &&
    !fxChanged &&
    prev.master_bpm === next.master_bpm &&
    prev.master_camelot === next.master_camelot &&
    prev.quantize === next.quantize &&
    prev.playing === next.playing &&
    prev.cue_mix === next.cue_mix &&
    prev.split_cue === next.split_cue &&
    prev.recording === next.recording &&
    prev.recording_path === next.recording_path &&
    prev.cue_preview_loop_id === next.cue_preview_loop_id &&
    Boolean(prev.cue_preview_exiting) === Boolean(next.cue_preview_exiting) &&
    prev.track_preview_track_id === next.track_preview_track_id &&
    prev.track_preview_playing === next.track_preview_playing &&
    prev.track_preview_duration_sec === next.track_preview_duration_sec &&
    prev.audio_running === next.audio_running &&
    prev.active_device === next.active_device
  ) {
    return prev;
  }

  return {
    ...next,
    lanes: lanesChanged ? lanes : prev.lanes,
    fx_units: mergedFxUnits,
  };
}

export default function App() {
  const [view, setView] = useState<AppView>("performance");
  const [libraryMounted, setLibraryMounted] = useState(false);
  const [settingsSection, setSettingsSection] = useState<SettingsSection>("audio");
  const [visibleLaneCount, setVisibleLaneCount] = useState<VisibleLaneCount>(
    readInitialVisibleLaneCount
  );
  const [recordingFormat, setRecordingFormat] = useState<RecorderFormat>(
    readInitialRecordingFormat
  );
  const [telemetry, setTelemetry] = useState<EngineTelemetry>(createInitialTelemetry);
  const [tracks, setTracks] = useState<TrackDto[]>([]);
  const [samplePacks, setSamplePacks] = useState<SamplePackDto[]>([]);
  const [recordings, setRecordings] = useState<RecordingDto[]>([]);
  const [requestedLibrarySource, setRequestedLibrarySource] = useState<{
    kind: "recordings";
    seq: number;
  } | null>(null);
  const [dismissPickerSeq, setDismissPickerSeq] = useState(0);
  const [sampleEditTarget, setSampleEditTarget] = useState<SampleEditTarget | null>(null);
  const [midiEditTarget, setMidiEditTarget] = useState<MidiEditTarget | null>(null);
  const [sets, setSets] = useState<MashupSetDto[]>([]);
  const [activeSetId, setActiveSetId] = useState<string | null>(null);
  const [ingestJobs, setIngestJobs] = useState<IngestJobDto[]>([]);
  const [runtimeStatus, setRuntimeStatus] = useState<IngestRuntimeStatusDto | null>(null);
  const [runtimeBannerDismissed, setRuntimeBannerDismissed] = useState(false);
  const [hardware, setHardware] = useState<HardwareStatusDto | null>(null);
  const [prepTrackId, setPrepTrackId] = useState<string | null>(null);
  const [prepareProgress, setPrepareProgress] = useState<PrepareProgressEvent | null>(null);
  const [prepareTargetSlot, setPrepareTargetSlot] = useState<SlotPickerTarget | null>(null);

  const handleChangeVisibleLaneCount = useCallback((next: VisibleLaneCount) => {
    setVisibleLaneCount(next);
    try {
      window.localStorage.setItem(VISIBLE_LANES_STORAGE_KEY, String(next));
    } catch {
      // Ignore storage errors
    }
  }, []);

  const handleChangeRecordingFormat = useCallback(async (next: RecorderFormat) => {
    setRecordingFormat(next);
    try {
      window.localStorage.setItem(RECORDING_FORMAT_STORAGE_KEY, next);
    } catch {
      // Ignore storage errors
    }
    if (isTauri()) {
      try {
        const saved = await api.setRecordingFormat(next);
        setRecordingFormat(saved);
        try {
          window.localStorage.setItem(RECORDING_FORMAT_STORAGE_KEY, saved);
        } catch {
          // Ignore storage errors
        }
        toast(`Recording format set to ${saved.toUpperCase()}`);
      } catch (e) {
        toast.error(`Failed to save recording format: ${String(e)}`);
        const current = await api.getRecordingFormat().catch(() => null);
        if (current) setRecordingFormat(current);
      }
    } else {
      toast(`Recording format set to ${next.toUpperCase()}`);
    }
  }, []);

  const notify = useCallback((msg: string) => {
    toast(msg);
  }, []);

  const handleStartRuntimeInstall = useCallback(async (force = false) => {
    if (!isTauri()) return;
    setRuntimeBannerDismissed(false);
    try {
      const next = await api.installIngestRuntime(force);
      setRuntimeStatus(next);
    } catch (e) {
      toast.error(`Failed to start AI Engine setup: ${String(e)}`);
    }
  }, []);

  const handleCancelRuntimeInstall = useCallback(async () => {
    if (!isTauri()) return;
    try {
      const next = await api.cancelIngestRuntimeInstall();
      setRuntimeStatus(next);
      toast("AI Ingest Engine setup cancelled");
    } catch (e) {
      toast.error(`Failed to cancel setup: ${String(e)}`);
    }
  }, []);

  const refreshRecordings = useCallback(async () => {
    if (!isTauri()) return;
    try {
      const recs = await api.listRecordings();
      setRecordings(recs);
    } catch (e) {
      console.error("Recordings refresh failed:", e);
    }
  }, []);

  const refreshSets = useCallback(async () => {
    if (!isTauri()) return;
    try {
      const st = await api.listMashupSets();
      setSets(st);
    } catch (e) {
      console.error("Sets refresh failed:", e);
    }
  }, []);

  const refreshLibrary = useCallback(async () => {
    if (!isTauri()) return;
    try {
      const [trk, pks, recs, st, jobs, hw] = await Promise.all([
        api.listTracks(),
        api.listSamplePacks(),
        api.listRecordings(),
        api.listMashupSets(),
        api.getIngestJobs(),
        api.getHardwareStatus(),
      ]);
      setTracks(trk);
      setSamplePacks(pks);
      setRecordings(recs);
      setSets(st);
      setIngestJobs(jobs);
      setHardware(hw);
    } catch (e) {
      console.error("Initial refresh failed:", e);
    }
  }, []);

  const IMPORTED_SET_NO_PREP_MSG =
    "Imported Sample Set clips don't include full-song stems for Prepare Mode — open them in Sample Editor instead.";

  const handleChangeView = useCallback((next: AppView) => {
    setSampleEditTarget(null);
    setMidiEditTarget(null);
    if (next === "library") {
      setLibraryMounted(true);
    }
    setDismissPickerSeq((s) => s + 1);
    setView(next);
  }, []);

  const handleOpenSampleFromSlot = useCallback((laneIdx: number, slot: SlotSnapshot) => {
    if (!slot.loop_id) return;
    setDismissPickerSeq((s) => s + 1);
    setMidiEditTarget(null);
    setSampleEditTarget({
      loopId: slot.loop_id,
      trackId: slot.track_id,
      laneIdx,
      slotOrder: slot.slot_order,
      returnTo: "performance",
    });
  }, []);

  const handleOpenSampleFromPrep = useCallback((loopId: string, trackId: string) => {
    setDismissPickerSeq((s) => s + 1);
    setMidiEditTarget(null);
    setSampleEditTarget({
      loopId,
      trackId,
      returnTo: "prep",
    });
  }, []);

  const handleCloseSampleEditor = useCallback(() => {
    setSampleEditTarget((prev) => {
      if (prev?.returnTo === "prep") {
        setLibraryMounted(true);
        setView("library");
      } else {
        setView("performance");
      }
      return null;
    });
  }, []);

  const handleCreateMidiCard = useCallback(
    async (target: SlotPickerTarget) => {
      try {
        const created = await api.createMidiClip({
          label: `MIDI Loop`,
          instrument_id: "builtin:poly_synth",
          instrument_name: "Poly Synth",
          instrument_format: "builtin",
          length_beats: 16,
          camelot_key: telemetry.master_camelot || "8A",
          play_mode: "loop",
          notes: [],
        });
        await api.loadMidiClipToSlot(target.lane, target.slot, created.id);
        setDismissPickerSeq((s) => s + 1);
        setSampleEditTarget(null);
        setMidiEditTarget({
          clipId: created.id,
          laneIdx: target.lane,
          slotOrder: target.slot,
          returnTo: "performance",
        });
      } catch (e) {
        toast.error(`Failed to create MIDI card: ${String(e)}`);
      }
    },
    [telemetry.master_camelot]
  );

  const handleEditMidiCard = useCallback((laneIdx: number, slot: SlotSnapshot) => {
    if (!slot.midi_clip_id) return;
    setDismissPickerSeq((s) => s + 1);
    setSampleEditTarget(null);
    setMidiEditTarget({
      clipId: slot.midi_clip_id,
      laneIdx,
      slotOrder: slot.slot_order,
      returnTo: "performance",
    });
  }, []);

  const handleOpenMidiClipEditor = useCallback(
    (clipId: string, target?: SlotPickerTarget | null) => {
      setDismissPickerSeq((s) => s + 1);
      setSampleEditTarget(null);
      setMidiEditTarget({
        clipId,
        laneIdx: target?.lane,
        slotOrder: target?.slot,
        returnTo: "performance",
      });
    },
    []
  );

  const handleCreateMidiTrackFromLibrary = useCallback(async () => {
    try {
      const created = await api.createMidiClip({
        label: `MIDI Loop`,
        instrument_id: "builtin:poly_synth",
        instrument_name: "Poly Synth",
        instrument_format: "builtin",
        length_beats: 16,
        camelot_key: telemetry.master_camelot || "8A",
        play_mode: "loop",
        notes: [],
      });
      setDismissPickerSeq((s) => s + 1);
      setSampleEditTarget(null);
      setMidiEditTarget({
        clipId: created.id,
        returnTo: "library",
      });
    } catch (e) {
      toast.error(`Failed to create MIDI track: ${String(e)}`);
    }
  }, [telemetry.master_camelot]);

  const handleOpenMidiClipFromLibrary = useCallback((clipId: string) => {
    setDismissPickerSeq((s) => s + 1);
    setSampleEditTarget(null);
    setMidiEditTarget({
      clipId,
      returnTo: "library",
    });
  }, []);

  const handleCloseMidiEditor = useCallback(() => {
    setMidiEditTarget((prev) => {
      if (prev?.returnTo === "library") {
        setLibraryMounted(true);
        setView("library");
      } else {
        setView("performance");
      }
      return null;
    });
  }, []);

  const handleOpenSongForPrepare = useCallback(
    async (
      filePath: string,
      targetSlot?: SlotPickerTarget | null,
      opts?: { forceStems?: boolean; backendOverride?: StemSeparatorBackend | null }
    ) => {
      const existing = tracks.find((t) => t.file_path === filePath);
      if (existing && existing.id.startsWith("set_") && !existing.stems_dir) {
        toast.info(IMPORTED_SET_NO_PREP_MSG);
        return;
      }
      setDismissPickerSeq((s) => s + 1);
      setSampleEditTarget(null);
      setMidiEditTarget(null);
      setLibraryMounted(true);
      setPrepareTargetSlot(targetSlot ?? null);
      setView("library");
      try {
        const res = await api.openTrackForPrepare(filePath, opts);
        setPrepTrackId(res.track_id);
        if (res.separation_started) {
          setPrepareProgress({
            track_id: res.track_id,
            file_path: filePath,
            stage: "starting",
            message: "Detecting BPM/Key and separating stems…",
            ready_stems: [],
            done: false,
            error: null,
          });
        } else {
          setPrepareProgress(null);
        }
        refreshLibrary();
      } catch (e) {
        toast.error(`Failed to open track for prepare: ${e}`);
      }
    },
    [tracks, refreshLibrary]
  );

  const handleOpenPrep = useCallback(
    async (id: string) => {
      const existing = tracks.find((t) => t.id === id);
      if (id.startsWith("set_") && !existing?.stems_dir) {
        toast.info(IMPORTED_SET_NO_PREP_MSG);
        return;
      }
      setDismissPickerSeq((s) => s + 1);
      setSampleEditTarget(null);
      setMidiEditTarget(null);
      setLibraryMounted(true);
      setPrepareTargetSlot(null);
      setPrepTrackId(id);
      setView("library");
      // Re-separate ephemeral full-song Prep stems on demand if missing/pruned or not yet ready
      if (
        existing &&
        existing.file_path &&
        (existing.analysis_status !== "ready" || !existing.stems_dir)
      ) {
        await handleOpenSongForPrepare(existing.file_path, null);
      }
    },
    [tracks, handleOpenSongForPrepare]
  );

  const handleBackToLibrary = useCallback(() => {
    api.cancelPrepare().catch(() => {});
    setPrepareProgress(null);
    setPrepTrackId(null);
    setPrepareTargetSlot(null);
  }, []);

  const handleSampleLoadedToTargetSlot = useCallback(() => {
    api.cancelPrepare().catch(() => {});
    setPrepareProgress(null);
    setPrepareTargetSlot(null);
    setPrepTrackId(null);
    setView("performance");
  }, []);

  const handleEnsurePerformanceView = useCallback(() => {
    setSampleEditTarget(null);
    setMidiEditTarget(null);
    setView("performance");
  }, []);

  const handleOpenHardwareSettings = useCallback(() => {
    setDismissPickerSeq((s) => s + 1);
    setSampleEditTarget(null);
    setMidiEditTarget(null);
    setSettingsSection("controllers");
    setView("hardware");
  }, []);

  const handleOpenRecordings = useCallback(() => {
    setDismissPickerSeq((s) => s + 1);
    setSampleEditTarget(null);
    setMidiEditTarget(null);
    setLibraryMounted(true);
    setPrepTrackId(null);
    setPrepareTargetSlot(null);
    setRequestedLibrarySource((prev) => ({ kind: "recordings", seq: (prev?.seq ?? 0) + 1 }));
    setView("library");
    void refreshRecordings();
  }, [refreshRecordings]);

  useEffect(() => {
    if (!isTauri()) return;

    const applyTelemetry = (next: EngineTelemetry) => {
      syncMetersFromTelemetry(next);
      setTelemetry((prev) => mergeTelemetryStable(prev, next));
    };

    api.getTelemetry().then(applyTelemetry).catch(() => {});
    api.getIngestRuntimeStatus().then(setRuntimeStatus).catch(() => {});
    api
      .getRecordingFormat()
      .then((fmt) => {
        setRecordingFormat(fmt);
        try {
          window.localStorage.setItem(RECORDING_FORMAT_STORAGE_KEY, fmt);
        } catch {
          // Ignore storage errors
        }
      })
      .catch(() => {});
    refreshLibrary();

    const reportedIngestErrors = new Set<string>();
    const unlisteners: Promise<() => void>[] = [
      api.onTelemetry(applyTelemetry),
      api.onMeters(pushLiveMeterFrame),
      api.onPrepareProgress((ev) => {
        setPrepareProgress(ev);
        if (ev.error) {
          toast.error(`Prepare failed: ${ev.error}`);
        }
        if (ev.stage === "meta" || ev.done) {
          refreshLibrary();
        }
      }),
      api.onIngestUpdate((jobs) => {
        for (const j of jobs) {
          if (j.status === "error" && !reportedIngestErrors.has(j.id)) {
            reportedIngestErrors.add(j.id);
            toast.error(`Analysis failed for "${j.file_name}": ${j.message}`);
          }
        }
        setIngestJobs(jobs);
      }),
      api.onIngestRuntimeStatus((next) => {
        setRuntimeStatus((prev) => {
          if (prev?.installing && !next.installing) {
            if (next.ready && !next.error) {
              toast.success("AI Ingest Engine is ready! Drop in any song to separate stems.");
            } else if (next.error) {
              toast.error(`AI Engine setup failed: ${next.error}`);
            }
          }
          return next;
        });
      }),
      api.onLibraryUpdated(() => refreshLibrary()),
      api.onRecordingsUpdated(() => refreshRecordings()),
      api.onMidiLearned((binding) => {
        notify(`MIDI Learned: ${binding.label} (Ch ${binding.channel + 1} #${binding.number})`);
        api.getHardwareStatus().then(setHardware).catch(() => {});
      }),
      api.onHardwareUpdated(() => {
        api.getHardwareStatus().then(setHardware).catch(() => {});
      }),
    ];

    return () => {
      unlisteners.forEach((p) => p.then((u) => u()).catch(() => {}));
    };
  }, [refreshLibrary, refreshRecordings, notify]);

  const trackArtworkById = useMemo(
    () => new Map<string, string | null>(tracks.map((t) => [t.id, t.artwork_key])),
    [tracks]
  );

  const activeIngestCount =
    ingestJobs.filter((j) => j.status === "queued" || j.status === "processing").length +
    (prepareProgress && !prepareProgress.done ? 1 : 0);

  const hasOverlayEditor = Boolean(sampleEditTarget || midiEditTarget);

  return (
    <TooltipProvider delay={250}>
      <div className="skin-hardware flex h-screen flex-col overflow-hidden bg-background text-foreground">
        <MasterHeader
          view={view}
          isLiveView={view === "performance" && !hasOverlayEditor}
          onChangeView={handleChangeView}
          onOpenHardwareSettings={handleOpenHardwareSettings}
          onOpenRecordings={handleOpenRecordings}
          playing={telemetry.playing}
          masterBpm={telemetry.master_bpm}
          masterCamelot={telemetry.master_camelot}
          quantize={telemetry.quantize}
          recording={telemetry.recording}
          recordingFormat={recordingFormat}
          hardware={hardware}
          activeIngestCount={activeIngestCount}
          onNotify={notify}
        />

        <IngestRuntimeBanner
          status={runtimeStatus}
          dismissed={runtimeBannerDismissed}
          onDismiss={() => setRuntimeBannerDismissed(true)}
          onStartInstall={handleStartRuntimeInstall}
          onCancelInstall={handleCancelRuntimeInstall}
        />

        <main className="flex min-h-0 flex-1 flex-col gap-2.5 overflow-auto p-2.5">
          {/* Keep PerformanceView mounted when switching tabs so Sample Bank switches back in < 1 frame! */}
          <div
            className={
              view === "performance" && !hasOverlayEditor
                ? "flex min-h-0 flex-1 flex-col"
                : "hidden"
            }
          >
            <PerformanceView
              isActive={view === "performance" && !hasOverlayEditor}
              lanes={telemetry.lanes}
              fxUnits={telemetry.fx_units}
              f1Units={hardware?.f1_units ?? []}
              onHardwareChanged={setHardware}
              visibleLaneCount={visibleLaneCount}
              onChangeVisibleLaneCount={handleChangeVisibleLaneCount}
              masterBpm={telemetry.master_bpm}
              masterCamelot={telemetry.master_camelot}
              cuePreviewLoopId={telemetry.cue_preview_loop_id}
              trackArtworkById={trackArtworkById}
              sets={sets}
              activeSetId={activeSetId}
              onActiveSetChange={setActiveSetId}
              samplePacks={samplePacks}
              dismissPickerSeq={dismissPickerSeq}
              onSetsChanged={refreshSets}
              onRefreshLibrary={refreshLibrary}
              onEditSample={handleOpenSampleFromSlot}
              onCreateMidiCard={handleCreateMidiCard}
              onEditMidiCard={handleEditMidiCard}
              onOpenMidiClipEditor={handleOpenMidiClipEditor}
              onOpenPrep={handleOpenPrep}
              onPrepareSongForSlot={(filePath, target) =>
                handleOpenSongForPrepare(filePath, target)
              }
              onEnsurePerformanceView={handleEnsurePerformanceView}
              onNotify={notify}
            />
          </div>

          {/* Unified Library & Prepare Workspace */}
          {(libraryMounted || view === "library") && (
            <div
              className={
                view === "library" && !hasOverlayEditor
                  ? "flex min-h-0 flex-1 flex-col"
                  : "hidden"
              }
            >
              <div className={prepTrackId ? "hidden" : "flex min-h-0 flex-1 flex-col"}>
                <LibraryView
                  isActive={view === "library" && !prepTrackId && !hasOverlayEditor}
                  lanes={telemetry.lanes}
                  tracks={tracks}
                  sets={sets}
                  activeSetId={activeSetId}
                  samplePacks={samplePacks}
                  recordings={recordings}
                  recording={telemetry.recording}
                  ingestJobs={ingestJobs}
                  visibleLaneCount={visibleLaneCount}
                  masterBpm={telemetry.master_bpm}
                  masterCamelot={telemetry.master_camelot}
                  cuePreviewLoopId={telemetry.cue_preview_loop_id}
                  trackPreviewTrackId={telemetry.track_preview_track_id}
                  trackPreviewPlaying={telemetry.track_preview_playing}
                  trackPreviewDurationSec={telemetry.track_preview_duration_sec}
                  requestedSource={requestedLibrarySource}
                  onRefreshLibrary={refreshLibrary}
                  onRefreshRecordings={refreshRecordings}
                  onActiveSetChange={setActiveSetId}
                  onSetsChanged={refreshSets}
                  onSwitchToLive={handleEnsurePerformanceView}
                  onEditSample={handleOpenSampleFromPrep}
                  onCreateMidiTrack={handleCreateMidiTrackFromLibrary}
                  onEditMidiClip={handleOpenMidiClipFromLibrary}
                  onOpenPrep={handleOpenPrep}
                  onOpenSongForPrepare={(filePath) => handleOpenSongForPrepare(filePath, null)}
                  onNotify={notify}
                />
              </div>
              {prepTrackId && (
                <PrepEditorView
                  isActive={view === "library" && !hasOverlayEditor}
                  tracks={tracks}
                  samplePacks={samplePacks}
                  ingestJobs={ingestJobs}
                  selectedTrackId={prepTrackId}
                  masterBpm={telemetry.master_bpm}
                  cuePreviewLoopId={telemetry.cue_preview_loop_id}
                  cuePreviewExiting={Boolean(telemetry.cue_preview_exiting)}
                  trackPreviewTrackId={telemetry.track_preview_track_id}
                  trackPreviewPlaying={telemetry.track_preview_playing}
                  trackPreviewDurationSec={telemetry.track_preview_duration_sec}
                  prepareProgress={prepareProgress}
                  targetSlot={prepareTargetSlot}
                  onSelectTrack={(id) => {
                    const trk = tracks.find((t) => t.id === id);
                    if (id.startsWith("set_") && !trk?.stems_dir) {
                      toast.info(IMPORTED_SET_NO_PREP_MSG);
                      return;
                    }
                    if (trk?.file_path) {
                      handleOpenSongForPrepare(trk.file_path, prepareTargetSlot);
                    } else {
                      setPrepTrackId(id);
                    }
                  }}
                  onUpgradeStems={(filePath, backendOverride) =>
                    handleOpenSongForPrepare(filePath, prepareTargetSlot, {
                      forceStems: true,
                      backendOverride: backendOverride as StemSeparatorBackend,
                    })
                  }
                  onBackToLibrary={handleBackToLibrary}
                  onEditSample={handleOpenSampleFromPrep}
                  onSampleLoadedToTargetSlot={handleSampleLoadedToTargetSlot}
                  onRefreshLibrary={refreshLibrary}
                  onNotify={notify}
                />
              )}
            </div>
          )}

          {view === "hardware" && !hasOverlayEditor && (
            <HardwareSettingsView
              audioRunning={telemetry.audio_running}
              activeDevice={telemetry.active_device}
              recording={telemetry.recording}
              recordingFormat={recordingFormat}
              onChangeRecordingFormat={handleChangeRecordingFormat}
              hardware={hardware}
              runtimeStatus={runtimeStatus}
              onStartRuntimeInstall={handleStartRuntimeInstall}
              onCancelRuntimeInstall={handleCancelRuntimeInstall}
              section={settingsSection}
              onChangeSection={setSettingsSection}
              onHardwareChanged={setHardware}
              onNotify={notify}
            />
          )}

          {sampleEditTarget && (
            <SampleEditorView
              target={sampleEditTarget}
              lanes={telemetry.lanes}
              tracks={tracks}
              masterBpm={telemetry.master_bpm}
              masterCamelot={telemetry.master_camelot}
              cuePreviewLoopId={telemetry.cue_preview_loop_id}
              cuePreviewExiting={Boolean(telemetry.cue_preview_exiting)}
              onClose={handleCloseSampleEditor}
              onSelectTarget={setSampleEditTarget}
              onOpenPrep={handleOpenPrep}
              onRefreshLibrary={refreshLibrary}
              onNotify={notify}
            />
          )}

          {midiEditTarget && (
            <MidiEditorView
              target={midiEditTarget}
              lanes={telemetry.lanes}
              masterBpm={telemetry.master_bpm}
              masterCamelot={telemetry.master_camelot}
              cuePreviewLoopId={telemetry.cue_preview_loop_id}
              onClose={handleCloseMidiEditor}
              onNotify={notify}
            />
          )}
        </main>

        <QuickCreateSamplePackDialog
          onRefreshLibrary={refreshLibrary}
          onNotify={notify}
        />

        <Toaster position="bottom-right" richColors />
      </div>
    </TooltipProvider>
  );
}
