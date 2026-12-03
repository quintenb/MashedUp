import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowLeft,
  AudioWaveform,
  CopyPlus,
  Drum,
  ExternalLink,
  Headphones,
  Music2,
  Piano,
  Play,
  Redo2,
  Save,
  SlidersHorizontal,
  Sparkles,
  Square,
  Trash2,
  Undo2,
  ZoomIn,
  ZoomOut,
} from "lucide-react";
import { api } from "@/api";
import {
  InstrumentPickerModal,
  type SelectedInstrumentChoice,
} from "@/components/InstrumentPickerModal";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { hasOpenOverlay, isTextEntryTarget } from "@/lib/keyboardShortcuts";
import { liveMeters } from "@/lib/liveMeters";
import { cn } from "@/lib/utils";
import {
  CAMELOT_COLORS,
  CAMELOT_KEYS,
  STOP_FX_LIST,
  STOP_FX_META,
  TRACK_COLOR_PALETTE,
  formatMidiPitchName,
  resolveSampleAccentColor,
  type LaneSnapshot,
  type MidiClipDto,
  type MidiNoteEvent,
  type SamplePlayMode,
  type SamplerPitchMode,
  type StopFxKind,
} from "@/types";

export interface MidiEditTarget {
  clipId: string;
  laneIdx?: number;
  slotOrder?: number;
  returnTo: "performance" | "library";
}

interface MidiEditorViewProps {
  target: MidiEditTarget;
  lanes: LaneSnapshot[];
  masterBpm: number;
  masterCamelot: string;
  cuePreviewLoopId: string | null;
  onClose: () => void;
  onNotify: (msg: string) => void;
}

interface EditorNote extends MidiNoteEvent {
  uid: string;
}

interface PianoRow {
  pitch: number;
  label: string;
  isBlack: boolean;
  isC: boolean;
}

const NOTE_NAMES = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"] as const;
const BLACK_PITCH_CLASSES = new Set([1, 3, 6, 8, 10]);

const DRUM_ROWS: PianoRow[] = [
  { pitch: 56, label: "Cowbell", isBlack: false, isC: false },
  { pitch: 51, label: "Ride", isBlack: false, isC: false },
  { pitch: 49, label: "Crash", isBlack: true, isC: false },
  { pitch: 48, label: "Hi Tom", isBlack: false, isC: true },
  { pitch: 46, label: "Open Hat", isBlack: true, isC: false },
  { pitch: 45, label: "Mid Tom", isBlack: false, isC: false },
  { pitch: 44, label: "Pedal Hat", isBlack: true, isC: false },
  { pitch: 42, label: "Closed Hat", isBlack: true, isC: false },
  { pitch: 41, label: "Low Tom", isBlack: false, isC: false },
  { pitch: 39, label: "Clap", isBlack: true, isC: false },
  { pitch: 38, label: "Snare", isBlack: false, isC: false },
  { pitch: 37, label: "Rimshot", isBlack: true, isC: false },
  { pitch: 36, label: "Kick", isBlack: false, isC: true },
];

const MELODIC_MIN_PITCH = 24; // C1
const MELODIC_MAX_PITCH = 84; // C6

const MELODIC_ROWS: PianoRow[] = Array.from(
  { length: MELODIC_MAX_PITCH - MELODIC_MIN_PITCH + 1 },
  (_, idx) => {
    const pitch = MELODIC_MAX_PITCH - idx;
    const pc = ((pitch % 12) + 12) % 12;
    const oct = Math.floor(pitch / 12) - 1;
    return {
      pitch,
      label: `${NOTE_NAMES[pc]}${oct}`,
      isBlack: BLACK_PITCH_CLASSES.has(pc),
      isC: pc === 0,
    };
  }
);

const SNAP_OPTIONS: { value: number; label: string }[] = [
  { value: 1, label: "1/4" },
  { value: 0.5, label: "1/8" },
  { value: 0.25, label: "1/16" },
  { value: 0.125, label: "1/32" },
  { value: 1 / 3, label: "1/8T" },
];

const LENGTH_BAR_OPTIONS = [1, 2, 4, 8, 16] as const;

const CAMELOT_PITCH_CLASS: Record<number, number> = {
  1: 11,
  2: 6,
  3: 1,
  4: 8,
  5: 3,
  6: 10,
  7: 5,
  8: 0,
  9: 7,
  10: 2,
  11: 9,
  12: 4,
};

function getCamelotScalePitchClasses(camelot: string | null | undefined): Set<number> | null {
  if (!camelot) return null;
  const m = /^(\d{1,2})([AB])$/i.exec(camelot.trim());
  if (!m) return null;
  const hour = Number(m[1]);
  const mode = m[2].toUpperCase();
  const majorRootPc = CAMELOT_PITCH_CLASS[hour];
  if (majorRootPc === undefined) return null;
  // Relative minor (A) shares the exact same 7 pitch classes as its relative major (B)!
  const root = mode === "A" ? (majorRootPc + 9) % 12 : majorRootPc;
  const intervals = mode === "A" ? [0, 2, 3, 5, 7, 8, 10] : [0, 2, 4, 5, 7, 9, 11];
  return new Set(intervals.map((i) => (root + i) % 12));
}

function getCamelotRootPitchClass(camelot: string | null | undefined): number | null {
  if (!camelot) return null;
  const m = /^(\d{1,2})([AB])$/i.exec(camelot.trim());
  if (!m) return null;
  const hour = Number(m[1]);
  const mode = m[2].toUpperCase();
  const majorRootPc = CAMELOT_PITCH_CLASS[hour];
  if (majorRootPc === undefined) return null;
  return mode === "A" ? (majorRootPc + 9) % 12 : majorRootPc;
}

let uidCounter = 1;
function makeNoteUid(): string {
  uidCounter += 1;
  return `n_${uidCounter}_${Math.random().toString(36).slice(2, 6)}`;
}

function toEditorNotes(notes: readonly MidiNoteEvent[]): EditorNote[] {
  return notes.map((n) => ({
    uid: makeNoteUid(),
    pitch: n.pitch,
    start_beat: n.start_beat,
    duration_beats: n.duration_beats,
    velocity: n.velocity,
  }));
}

function stripNoteUids(notes: readonly EditorNote[]): MidiNoteEvent[] {
  return notes
    .map((n) => ({
      pitch: Math.max(0, Math.min(127, Math.round(n.pitch))),
      start_beat: Math.max(0, Number(n.start_beat.toFixed(5))),
      duration_beats: Math.max(0.0625, Number(n.duration_beats.toFixed(5))),
      velocity: Math.max(1, Math.min(127, Math.round(n.velocity))),
    }))
    .sort((a, b) => a.start_beat - b.start_beat || a.pitch - b.pitch);
}

function snapValue(v: number, step: number): number {
  if (step <= 0) return v;
  return Math.round(v / step) * step;
}

function snapFloor(v: number, step: number): number {
  if (step <= 0) return v;
  return Math.floor((v + 1e-7) / step) * step;
}

const KEYBOARD_WIDTH = 78;
const RULER_HEIGHT = 26;
const VELOCITY_HEIGHT = 64;

interface DragSession {
  kind: "create" | "move" | "resize";
  anchorUid: string;
  startClientX: number;
  startClientY: number;
  origNotes: EditorNote[];
  selectedUids: Set<string>;
  duplicate: boolean;
  lastAuditionPitch: number;
  hasMoved: boolean;
  preSnapshot: EditorNote[];
}

export const MidiEditorView: React.FC<MidiEditorViewProps> = ({
  target,
  lanes,
  masterBpm,
  masterCamelot,
  cuePreviewLoopId,
  onClose,
  onNotify,
}) => {
  const [clip, setClip] = useState<MidiClipDto | null>(null);
  const [loading, setLoading] = useState(true);
  const [labelDraft, setLabelDraft] = useState("");
  const [notes, setNotes] = useState<EditorNote[]>([]);
  const [past, setPast] = useState<EditorNote[][]>([]);
  const [future, setFuture] = useState<EditorNote[][]>([]);
  const [selectedUids, setSelectedUids] = useState<Set<string>>(() => new Set());
  const [snapBeats, setSnapBeats] = useState<number>(0.25); // 1/16 default
  const [lastDuration, setLastDuration] = useState<number>(0.5);
  const [zoomX, setZoomX] = useState<number>(1);
  const [rowHeight, setRowHeight] = useState<number>(20);
  const [scaleHighlight, setScaleHighlight] = useState<boolean>(true);
  const [instrumentPickerOpen, setInstrumentPickerOpen] = useState<boolean>(false);
  const [savingPatch, setSavingPatch] = useState<boolean>(false);
  const [heldKeyPitch, setHeldKeyPitch] = useState<number | null>(null);
  const [viewportWidth, setViewportWidth] = useState<number>(920);

  const notesRef = useRef<EditorNote[]>(notes);
  notesRef.current = notes;
  const clipRef = useRef<MidiClipDto | null>(clip);
  clipRef.current = clip;
  const saveTimerRef = useRef<number | null>(null);
  const dragRef = useRef<DragSession | null>(null);
  const rollScrollRef = useRef<HTMLDivElement | null>(null);
  const velocityScrollRef = useRef<HTMLDivElement | null>(null);
  const gridRef = useRef<HTMLDivElement | null>(null);
  const playheadRef = useRef<HTMLDivElement | null>(null);
  const rulerPlayheadRef = useRef<HTMLDivElement | null>(null);
  const activeAuditionTimersRef = useRef<Map<number, number>>(new Map());
  const didInitialScrollRef = useRef<boolean>(false);

  // Resolve live bank slot if this MIDI clip is loaded in Sample Bank
  const liveSlotRef = useMemo<{ laneIdx: number; slotOrder: number; playing: boolean; queued: boolean; pluginOpen: boolean } | null>(() => {
    if (typeof target.laneIdx === "number" && typeof target.slotOrder === "number") {
      const s = lanes[target.laneIdx]?.slots.find((x) => x.slot_order === target.slotOrder);
      if (s && s.state !== "empty" && s.slot_kind === "midi" && s.midi_clip_id === target.clipId) {
        return {
          laneIdx: target.laneIdx,
          slotOrder: s.slot_order,
          playing: s.state === "playing",
          queued: s.state === "queued",
          pluginOpen: Boolean(s.midi_plugin_editor_open),
        };
      }
    }
    for (const l of lanes) {
      for (const s of l.slots) {
        if (s.state !== "empty" && s.slot_kind === "midi" && s.midi_clip_id === target.clipId) {
          return {
            laneIdx: l.lane,
            slotOrder: s.slot_order,
            playing: s.state === "playing",
            queued: s.state === "queued",
            pluginOpen: Boolean(s.midi_plugin_editor_open),
          };
        }
      }
    }
    return null;
  }, [lanes, target.clipId, target.laneIdx, target.slotOrder]);

  const liveSlotRefLatest = useRef(liveSlotRef);
  liveSlotRefLatest.current = liveSlotRef;

  const isPreviewingCue = cuePreviewLoopId === target.clipId;
  const isBankPlaying = Boolean(liveSlotRef?.playing);

  // Load MIDI clip from SQLite on mount / target change
  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    didInitialScrollRef.current = false;
    void api
      .getMidiClip(target.clipId)
      .then((loaded) => {
        if (cancelled) return;
        if (!loaded) {
          onNotify("MIDI card not found");
          onClose();
          return;
        }
        setClip(loaded);
        setLabelDraft(loaded.label);
        setNotes(toEditorNotes(loaded.notes));
        setPast([]);
        setFuture([]);
        setSelectedUids(new Set());
        setRowHeight(loaded.is_drum_kit ? 28 : 20);
      })
      .catch((err) => {
        if (!cancelled) {
          onNotify(`Failed to open MIDI card: ${String(err)}`);
          onClose();
        }
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [target.clipId, onClose, onNotify]);

  // Auto-save AU/VST3 plugin state & stop solo preview on unmount
  useEffect(() => {
    return () => {
      if (saveTimerRef.current !== null) {
        window.clearTimeout(saveTimerRef.current);
      }
      for (const t of activeAuditionTimersRef.current.values()) {
        window.clearTimeout(t);
      }
      activeAuditionTimersRef.current.clear();
      const curClip = clipRef.current;
      const curSlot = liveSlotRefLatest.current;
      if (
        curClip &&
        curSlot &&
        (curClip.instrument_format === "au" || curClip.instrument_format === "vst3")
      ) {
        void api
          .saveSlotMidiPluginState(curSlot.laneIdx, curSlot.slotOrder, curClip.id)
          .catch(() => {});
      }
      if (cuePreviewLoopId === target.clipId) {
        void api.stopMidiPreview().catch(() => {});
      }
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [target.clipId]);

  // Measure horizontal roll viewport width
  useEffect(() => {
    const el = rollScrollRef.current;
    if (!el) return;
    const measure = () => {
      const w = Math.max(360, el.clientWidth - KEYBOARD_WIDTH);
      setViewportWidth(w);
    };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [loading]);

  const rows: PianoRow[] = useMemo(
    () => (clip?.is_drum_kit ? DRUM_ROWS : MELODIC_ROWS),
    [clip?.is_drum_kit]
  );

  // Center vertical scroll around existing notes or C4 (MIDI 60) once loaded
  useEffect(() => {
    if (loading || !clip || didInitialScrollRef.current) return;
    const el = rollScrollRef.current;
    if (!el) return;
    didInitialScrollRef.current = true;
    if (clip.is_drum_kit) {
      el.scrollTop = 0;
      return;
    }
    let centerPitch = 60; // C4
    if (notes.length > 0) {
      let minP = 127;
      let maxP = 0;
      for (const n of notes) {
        if (n.pitch < minP) minP = n.pitch;
        if (n.pitch > maxP) maxP = n.pitch;
      }
      centerPitch = Math.round((minP + maxP) / 2);
    }
    const rowIdx = Math.max(0, rows.findIndex((r) => r.pitch === centerPitch));
    const targetScroll = Math.max(0, rowIdx * rowHeight - el.clientHeight * 0.42);
    el.scrollTop = targetScroll;
  }, [loading, clip, notes, rows, rowHeight]);

  // Debounced live save + engine hot-swap
  const persistNotesNow = useCallback(
    (nextNotes: EditorNote[], overrideLengthBeats?: number) => {
      const cur = clipRef.current;
      if (!cur) return;
      if (saveTimerRef.current !== null) {
        window.clearTimeout(saveTimerRef.current);
      }
      const len = overrideLengthBeats ?? cur.length_beats;
      saveTimerRef.current = window.setTimeout(() => {
        saveTimerRef.current = null;
        void api
          .updateMidiClip({
            id: cur.id,
            length_beats: len,
            notes: stripNoteUids(nextNotes),
          })
          .then((saved) => {
            setClip((prev) => (prev && prev.id === saved.id ? saved : prev));
          })
          .catch((err) => onNotify(`Failed to save MIDI edits: ${String(err)}`));
      }, 65);
    },
    [onNotify]
  );

  const commitNotes = useCallback(
    (nextNotes: EditorNote[], preSnapshot?: EditorNote[]) => {
      const snap = preSnapshot ?? notesRef.current;
      setPast((p) => [...p.slice(-49), snap]);
      setFuture([]);
      setNotes(nextNotes);
      persistNotesNow(nextNotes);
    },
    [persistNotesNow]
  );

  const handleUndo = useCallback(() => {
    setPast((p) => {
      if (p.length === 0) return p;
      const previous = p[p.length - 1];
      setFuture((f) => [notesRef.current, ...f.slice(0, 49)]);
      setNotes(previous);
      setSelectedUids(new Set());
      persistNotesNow(previous);
      return p.slice(0, -1);
    });
  }, [persistNotesNow]);

  const handleRedo = useCallback(() => {
    setFuture((f) => {
      if (f.length === 0) return f;
      const next = f[0];
      setPast((p) => [...p.slice(-49), notesRef.current]);
      setNotes(next);
      setSelectedUids(new Set());
      persistNotesNow(next);
      return f.slice(1);
    });
  }, [persistNotesNow]);

  // Quick single-note audition helper
  const auditionPitchBrief = useCallback((pitch: number, velocity = 104, durMs = 220) => {
    const cur = clipRef.current;
    if (!cur) return;
    const slot = liveSlotRefLatest.current;
    const existingTimer = activeAuditionTimersRef.current.get(pitch);
    if (existingTimer !== undefined) {
      window.clearTimeout(existingTimer);
    }
    void api.auditionMidiNote({
      instrumentId: cur.instrument_id,
      pitch,
      velocity,
      noteOn: true,
      lane: slot?.laneIdx ?? null,
      slot: slot?.slotOrder ?? null,
      samplerRootNote: cur.sampler_root_note,
      samplerPitchMode: cur.sampler_pitch_mode,
      samplerPreserveFormants: cur.sampler_preserve_formants,
      samplerOneShot: cur.sampler_one_shot,
    });
    const timer = window.setTimeout(() => {
      activeAuditionTimersRef.current.delete(pitch);
      const latestClip = clipRef.current;
      const latestSlot = liveSlotRefLatest.current;
      if (!latestClip) return;
      void api.auditionMidiNote({
        instrumentId: latestClip.instrument_id,
        pitch,
        velocity: 0,
        noteOn: false,
        lane: latestSlot?.laneIdx ?? null,
        slot: latestSlot?.slotOrder ?? null,
        samplerRootNote: latestClip.sampler_root_note,
        samplerPitchMode: latestClip.sampler_pitch_mode,
        samplerPreserveFormants: latestClip.sampler_preserve_formants,
        samplerOneShot: latestClip.sampler_one_shot,
      });
    }, durMs);
    activeAuditionTimersRef.current.set(pitch, timer);
  }, []);

  const handleKeyDownAudition = useCallback((pitch: number) => {
    const cur = clipRef.current;
    if (!cur) return;
    const slot = liveSlotRefLatest.current;
    setHeldKeyPitch(pitch);
    void api.auditionMidiNote({
      instrumentId: cur.instrument_id,
      pitch,
      velocity: 112,
      noteOn: true,
      lane: slot?.laneIdx ?? null,
      slot: slot?.slotOrder ?? null,
      samplerRootNote: cur.sampler_root_note,
      samplerPitchMode: cur.sampler_pitch_mode,
      samplerPreserveFormants: cur.sampler_preserve_formants,
      samplerOneShot: cur.sampler_one_shot,
    });
  }, []);

  const handleKeyUpAudition = useCallback((pitch: number) => {
    const cur = clipRef.current;
    setHeldKeyPitch((prev) => (prev === pitch ? null : prev));
    if (!cur) return;
    const slot = liveSlotRefLatest.current;
    void api.auditionMidiNote({
      instrumentId: cur.instrument_id,
      pitch,
      velocity: 0,
      noteOn: false,
      lane: slot?.laneIdx ?? null,
      slot: slot?.slotOrder ?? null,
      samplerRootNote: cur.sampler_root_note,
      samplerPitchMode: cur.sampler_pitch_mode,
      samplerPreserveFormants: cur.sampler_preserve_formants,
      samplerOneShot: cur.sampler_one_shot,
    });
  }, []);

  // Playback toggles
  const handleToggleBankPlay = useCallback(() => {
    if (!liveSlotRef) return;
    if (isPreviewingCue) {
      void api.stopMidiPreview().catch(() => {});
    }
    api.toggleSlot(liveSlotRef.laneIdx, liveSlotRef.slotOrder, true);
  }, [liveSlotRef, isPreviewingCue]);

  const handleToggleCuePreview = useCallback(() => {
    if (!clip) return;
    if (isPreviewingCue) {
      void api.stopMidiPreview().catch(() => {});
    } else {
      void api
        .startMidiPreview(
          clip.id,
          liveSlotRef ? { lane: liveSlotRef.laneIdx, slot: liveSlotRef.slotOrder } : null
        )
        .catch((err) => onNotify(`MIDI preview failed: ${String(err)}`));
    }
  }, [clip, isPreviewingCue, liveSlotRef, onNotify]);

  // Live 60fps sweeping playhead
  useEffect(() => {
    const lenBeats = clip?.length_beats ?? 16;
    const setPlayheadPct = (pct: number | null) => {
      const display = pct === null ? "0" : "1";
      const left = pct === null ? "0%" : `${(Math.max(0, Math.min(1, pct)) * 100).toFixed(3)}%`;
      if (playheadRef.current) {
        playheadRef.current.style.opacity = display;
        playheadRef.current.style.left = left;
      }
      if (rulerPlayheadRef.current) {
        rulerPlayheadRef.current.style.opacity = display;
        rulerPlayheadRef.current.style.left = left;
      }
    };

    if (isBankPlaying && liveSlotRef) {
      setPlayheadPct(liveMeters.getLaneProgress(liveSlotRef.laneIdx));
      return liveMeters.subscribeLaneProgress(liveSlotRef.laneIdx, (prog) => {
        setPlayheadPct(prog);
      });
    }
    if (isPreviewingCue) {
      return liveMeters.subscribePlayhead((snap) => {
        const beatPos = snap.cue_preview_position_sec;
        setPlayheadPct(lenBeats > 0 ? (beatPos % lenBeats) / lenBeats : 0);
      });
    }
    setPlayheadPct(null);
    return undefined;
  }, [isBankPlaying, isPreviewingCue, liveSlotRef, clip?.length_beats]);

  // Metadata / settings updates
  const updateClipMeta = useCallback(
    async (patch: Parameters<typeof api.updateMidiClip>[0]) => {
      try {
        const saved = await api.updateMidiClip(patch);
        setClip(saved);
        return saved;
      } catch (err) {
        onNotify(`Failed to update MIDI card: ${String(err)}`);
        return null;
      }
    },
    [onNotify]
  );

  const handleCommitLabel = useCallback(() => {
    if (!clip) return;
    const trimmed = labelDraft.trim();
    if (!trimmed) {
      setLabelDraft(clip.label);
      return;
    }
    if (trimmed !== clip.label) {
      void updateClipMeta({ id: clip.id, label: trimmed });
    }
  }, [clip, labelDraft, updateClipMeta]);

  const handleSelectInstrument = useCallback(
    async (choice: SelectedInstrumentChoice) => {
      if (!clip) return;
      const saved = await api.setMidiClipInstrument({
        clipId: clip.id,
        instrumentId: choice.instrumentId,
        instrumentName: choice.instrumentName,
        instrumentFormat: choice.instrumentFormat,
        isDrumKit: choice.isDrumKit,
        samplerRootNote: choice.samplerRootNote ?? null,
        samplerPreserveFormants: choice.samplerPreserveFormants ?? null,
        targetLane: liveSlotRef?.laneIdx ?? null,
        targetSlot: liveSlotRef?.slotOrder ?? null,
        openEditor: choice.instrumentFormat === "au" || choice.instrumentFormat === "vst3",
      });
      setClip(saved);
      setRowHeight(saved.is_drum_kit ? 28 : 20);
      if (saved.instrument_format === "sampler") {
        onNotify(
          `Sampler loaded “${choice.instrumentName}” (Root ${formatMidiPitchName(saved.sampler_root_note)})`
        );
      } else {
        onNotify(`Instrument set to “${choice.instrumentName}”`);
      }
    },
    [clip, liveSlotRef, onNotify]
  );

  const handleTogglePluginUi = useCallback(async () => {
    if (!liveSlotRef) {
      onNotify("Load this MIDI card into a Sample Bank slot to open its plugin UI");
      return;
    }
    try {
      if (liveSlotRef.pluginOpen) {
        await api.closeSlotMidiPluginEditor(liveSlotRef.laneIdx, liveSlotRef.slotOrder);
      } else {
        await api.openSlotMidiPluginEditor(liveSlotRef.laneIdx, liveSlotRef.slotOrder);
      }
    } catch (err) {
      onNotify(`Could not open plugin UI: ${String(err)}`);
    }
  }, [liveSlotRef, onNotify]);

  const handleSavePluginPatch = useCallback(async () => {
    if (!clip || !liveSlotRef) return;
    setSavingPatch(true);
    try {
      const ok = await api.saveSlotMidiPluginState(
        liveSlotRef.laneIdx,
        liveSlotRef.slotOrder,
        clip.id
      );
      onNotify(ok ? `Saved ${clip.instrument_name} patch state` : "No plugin state to save");
    } catch (err) {
      onNotify(`Failed to save plugin patch: ${String(err)}`);
    } finally {
      setSavingPatch(false);
    }
  }, [clip, liveSlotRef, onNotify]);

  const handleChangeLengthBars = useCallback(
    (bars: number) => {
      if (!clip) return;
      const nextBeats = Math.max(4, bars * 4);
      const clipped = notesRef.current.filter((n) => n.start_beat < nextBeats - 1e-5);
      setClip({ ...clip, length_beats: nextBeats });
      setNotes(clipped);
      persistNotesNow(clipped, nextBeats);
    },
    [clip, persistNotesNow]
  );

  const handleDuplicateLoop = useCallback(() => {
    if (!clip) return;
    const curLen = clip.length_beats;
    if (curLen * 2 > 64) {
      onNotify("Maximum loop length is 16 bars (64 beats)");
      return;
    }
    const nextLen = curLen * 2;
    const pre = notesRef.current;
    const duplicated: EditorNote[] = [
      ...pre,
      ...pre.map((n) => ({
        ...n,
        uid: makeNoteUid(),
        start_beat: n.start_beat + curLen,
      })),
    ];
    setClip({ ...clip, length_beats: nextLen });
    setPast((p) => [...p.slice(-49), pre]);
    setFuture([]);
    setNotes(duplicated);
    persistNotesNow(duplicated, nextLen);
    onNotify(`Doubled loop to ${nextLen / 4} bars`);
  }, [clip, persistNotesNow, onNotify]);

  const handleTranspose = useCallback(
    (delta: number) => {
      if (notesRef.current.length === 0) return;
      const targetAll = selectedUids.size === 0;
      const next = notesRef.current.map((n) => {
        if (!targetAll && !selectedUids.has(n.uid)) return n;
        return { ...n, pitch: Math.max(0, Math.min(127, n.pitch + delta)) };
      });
      commitNotes(next);
    },
    [selectedUids, commitNotes]
  );

  const handleDeleteSelected = useCallback(() => {
    if (selectedUids.size === 0) return;
    const next = notesRef.current.filter((n) => !selectedUids.has(n.uid));
    setSelectedUids(new Set());
    commitNotes(next);
  }, [selectedUids, commitNotes]);

  const handleClearNotes = useCallback(() => {
    if (notesRef.current.length === 0) return;
    setSelectedUids(new Set());
    commitNotes([]);
  }, [commitNotes]);

  const handleDeleteClip = useCallback(async () => {
    if (!clip) return;
    try {
      await api.deleteMidiClip(clip.id);
      onNotify(`Deleted MIDI card “${clip.label}”`);
      onClose();
    } catch (err) {
      onNotify(`Failed to delete MIDI card: ${String(err)}`);
    }
  }, [clip, onNotify, onClose]);

  // Global keyboard shortcuts inside MIDI Editor
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (instrumentPickerOpen || hasOpenOverlay()) return;
      if (isTextEntryTarget(e.target)) return;

      const meta = e.metaKey || e.ctrlKey;
      if (e.key === "Escape") {
        e.preventDefault();
        if (selectedUids.size > 0) {
          setSelectedUids(new Set());
        } else {
          onClose();
        }
        return;
      }
      if (e.key === " ") {
        e.preventDefault();
        if (liveSlotRef) handleToggleBankPlay();
        else handleToggleCuePreview();
        return;
      }
      if (meta && e.key.toLowerCase() === "z") {
        e.preventDefault();
        if (e.shiftKey) handleRedo();
        else handleUndo();
        return;
      }
      if (meta && e.key.toLowerCase() === "a") {
        e.preventDefault();
        setSelectedUids(new Set(notesRef.current.map((n) => n.uid)));
        return;
      }
      if (meta && e.key.toLowerCase() === "d") {
        e.preventDefault();
        const cur = notesRef.current;
        const sel = cur.filter((n) => selectedUids.has(n.uid));
        if (sel.length === 0 || !clipRef.current) return;
        const minS = Math.min(...sel.map((n) => n.start_beat));
        const maxE = Math.max(...sel.map((n) => n.start_beat + n.duration_beats));
        const shift = Math.max(snapBeats, maxE - minS);
        const maxLen = clipRef.current.length_beats;
        const copies = sel
          .filter((n) => n.start_beat + shift < maxLen - 1e-5)
          .map((n) => ({
            ...n,
            uid: makeNoteUid(),
            start_beat: n.start_beat + shift,
          }));
        if (copies.length > 0) {
          setSelectedUids(new Set(copies.map((c) => c.uid)));
          commitNotes([...cur, ...copies]);
        }
        return;
      }
      if (e.key === "Backspace" || e.key === "Delete") {
        if (selectedUids.size > 0) {
          e.preventDefault();
          handleDeleteSelected();
        }
        return;
      }
      if ((e.key === "ArrowUp" || e.key === "ArrowDown") && selectedUids.size > 0) {
        e.preventDefault();
        const step = e.shiftKey ? 12 : 1;
        handleTranspose(e.key === "ArrowUp" ? step : -step);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    instrumentPickerOpen,
    selectedUids,
    liveSlotRef,
    snapBeats,
    onClose,
    handleToggleBankPlay,
    handleToggleCuePreview,
    handleUndo,
    handleRedo,
    handleDeleteSelected,
    handleTranspose,
    commitNotes,
  ]);

  const totalBeats = clip?.length_beats ?? 16;
  const gridWidthPx = Math.max(viewportWidth, Math.round(viewportWidth * zoomX));
  const pxPerBeat = gridWidthPx / Math.max(1, totalBeats);
  const gridHeightPx = rows.length * rowHeight;

  const accent = resolveSampleAccentColor(
    clip?.is_drum_kit ? "drums" : "vocals",
    clip?.color ?? (clip?.is_drum_kit ? "#06b6d4" : "#a855f7")
  );

  const activeScaleKey = clip?.camelot_key || masterCamelot;
  const scalePitchClasses = useMemo(
    () => (scaleHighlight && !clip?.is_drum_kit ? getCamelotScalePitchClasses(activeScaleKey) : null),
    [scaleHighlight, clip?.is_drum_kit, activeScaleKey]
  );
  const scaleRootPc = useMemo(
    () => (scaleHighlight && !clip?.is_drum_kit ? getCamelotRootPitchClass(activeScaleKey) : null),
    [scaleHighlight, clip?.is_drum_kit, activeScaleKey]
  );

  // Pointer drag handlers for Creating, Moving, and Resizing notes
  useEffect(() => {
    const onPointerMove = (e: PointerEvent) => {
      const drag = dragRef.current;
      const curClip = clipRef.current;
      if (!drag || !curClip) return;

      const dx = e.clientX - drag.startClientX;
      const dy = e.clientY - drag.startClientY;
      if (!drag.hasMoved && Math.abs(dx) < 3 && Math.abs(dy) < 3) return;
      drag.hasMoved = true;

      const curPxPerBeat = gridWidthPx / Math.max(1, curClip.length_beats);
      const deltaBeatsRaw = dx / curPxPerBeat;
      const deltaRows = Math.round(dy / rowHeight);

      if (drag.kind === "create" || drag.kind === "resize") {
        const next = drag.origNotes.map((n) => {
          if (!drag.selectedUids.has(n.uid)) return n;
          const rawDur = n.duration_beats + deltaBeatsRaw;
          const snappedDur = Math.max(snapBeats, snapValue(rawDur, snapBeats));
          const clampedDur = Math.min(curClip.length_beats - n.start_beat, snappedDur);
          if (n.uid === drag.anchorUid) {
            setLastDuration(clampedDur);
          }
          return { ...n, duration_beats: clampedDur };
        });
        setNotes(next);
        return;
      }

      if (drag.kind === "move") {
        const snappedBeatDelta = snapValue(deltaBeatsRaw, snapBeats);
        let nextAuditionPitch = drag.lastAuditionPitch;

        const next = drag.origNotes.map((n) => {
          if (!drag.selectedUids.has(n.uid)) return n;
          const origRowIdx = rows.findIndex((r) => r.pitch === n.pitch);
          let nextPitch = n.pitch;
          if (origRowIdx >= 0) {
            const nextRowIdx = Math.max(0, Math.min(rows.length - 1, origRowIdx + deltaRows));
            nextPitch = rows[nextRowIdx].pitch;
          } else {
            nextPitch = Math.max(0, Math.min(127, n.pitch - deltaRows));
          }
          const nextStart = Math.max(
            0,
            Math.min(
              Math.max(0, curClip.length_beats - snapBeats),
              snapValue(n.start_beat + snappedBeatDelta, snapBeats)
            )
          );
          if (n.uid === drag.anchorUid && nextPitch !== drag.lastAuditionPitch) {
            nextAuditionPitch = nextPitch;
          }
          return {
            ...n,
            start_beat: nextStart,
            pitch: nextPitch,
          };
        });
        if (nextAuditionPitch !== drag.lastAuditionPitch) {
          drag.lastAuditionPitch = nextAuditionPitch;
          auditionPitchBrief(nextAuditionPitch, 100, 180);
        }
        setNotes(next);
      }
    };

    const onPointerUp = () => {
      const drag = dragRef.current;
      if (!drag) return;
      dragRef.current = null;
      if (drag.hasMoved || drag.kind === "create") {
        setPast((p) => [...p.slice(-49), drag.preSnapshot]);
        setFuture([]);
        persistNotesNow(notesRef.current);
      }
    };

    window.addEventListener("pointermove", onPointerMove);
    window.addEventListener("pointerup", onPointerUp);
    window.addEventListener("pointercancel", onPointerUp);
    return () => {
      window.removeEventListener("pointermove", onPointerMove);
      window.removeEventListener("pointerup", onPointerUp);
      window.removeEventListener("pointercancel", onPointerUp);
    };
  }, [gridWidthPx, rowHeight, rows, snapBeats, auditionPitchBrief, persistNotesNow]);

  const handleGridPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0 || !clip || !gridRef.current) return;
    if ((e.target as HTMLElement).closest("[data-midi-note='true']")) return;

    const rect = gridRef.current.getBoundingClientRect();
    const relX = e.clientX - rect.left;
    const relY = e.clientY - rect.top;
    const rowIdx = Math.max(0, Math.min(rows.length - 1, Math.floor(relY / rowHeight)));
    const pitch = rows[rowIdx].pitch;
    const rawBeat = relX / pxPerBeat;
    const startBeat = Math.max(
      0,
      Math.min(clip.length_beats - snapBeats, snapFloor(rawBeat, snapBeats))
    );
    const dur = Math.min(clip.length_beats - startBeat, Math.max(snapBeats, lastDuration));

    const pre = notesRef.current;
    const created: EditorNote = {
      uid: makeNoteUid(),
      pitch,
      start_beat: startBeat,
      duration_beats: dur,
      velocity: 105,
    };
    const nextNotes = [...pre, created];
    const nextSel = new Set([created.uid]);
    setNotes(nextNotes);
    setSelectedUids(nextSel);
    auditionPitchBrief(pitch, 108, 220);

    dragRef.current = {
      kind: "create",
      anchorUid: created.uid,
      startClientX: e.clientX,
      startClientY: e.clientY,
      origNotes: nextNotes,
      selectedUids: nextSel,
      duplicate: false,
      lastAuditionPitch: pitch,
      hasMoved: false,
      preSnapshot: pre,
    };
  };

  const handleNotePointerDown = (
    note: EditorNote,
    kind: "move" | "resize",
    e: React.PointerEvent
  ) => {
    if (e.button !== 0) return;
    e.stopPropagation();

    const pre = notesRef.current;
    let nextSel: Set<string>;
    if (e.shiftKey) {
      nextSel = new Set(selectedUids);
      if (nextSel.has(note.uid)) nextSel.delete(note.uid);
      else nextSel.add(note.uid);
    } else if (selectedUids.has(note.uid)) {
      nextSel = new Set(selectedUids);
    } else {
      nextSel = new Set([note.uid]);
    }
    setSelectedUids(nextSel);

    let workingNotes = pre;
    let anchorUid = note.uid;

    if (kind === "move" && e.altKey) {
      const copiedSel = new Set<string>();
      const copies: EditorNote[] = [];
      for (const n of pre) {
        if (nextSel.has(n.uid)) {
          const uid = makeNoteUid();
          if (n.uid === note.uid) anchorUid = uid;
          copiedSel.add(uid);
          copies.push({ ...n, uid });
        }
      }
      workingNotes = [...pre, ...copies];
      nextSel = copiedSel;
      setNotes(workingNotes);
      setSelectedUids(nextSel);
    }

    if (kind === "move") {
      auditionPitchBrief(note.pitch, note.velocity, 180);
    }

    dragRef.current = {
      kind,
      anchorUid,
      startClientX: e.clientX,
      startClientY: e.clientY,
      origNotes: workingNotes,
      selectedUids: nextSel,
      duplicate: kind === "move" && e.altKey,
      lastAuditionPitch: note.pitch,
      hasMoved: false,
      preSnapshot: pre,
    };
  };

  const handleDeleteSingleNote = (uid: string, e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    const next = notesRef.current.filter((n) => n.uid !== uid);
    setSelectedUids((prev) => {
      if (!prev.has(uid)) return prev;
      const copy = new Set(prev);
      copy.delete(uid);
      return copy;
    });
    commitNotes(next);
  };

  // Velocity drag interaction
  const handleVelocityPointerDown = (note: EditorNote, e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.stopPropagation();
    const barTrack = e.currentTarget;
    const pre = notesRef.current;

    const applyClientY = (clientY: number) => {
      const rect = barTrack.getBoundingClientRect();
      const frac = Math.max(0.05, Math.min(1, 1 - (clientY - rect.top) / Math.max(1, rect.height)));
      const nextVel = Math.max(1, Math.min(127, Math.round(frac * 127)));
      setNotes((cur) => cur.map((n) => (n.uid === note.uid ? { ...n, velocity: nextVel } : n)));
    };
    applyClientY(e.clientY);

    const onMove = (ev: PointerEvent) => applyClientY(ev.clientY);
    const onUp = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      setPast((p) => [...p.slice(-49), pre]);
      setFuture([]);
      persistNotesNow(notesRef.current);
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
  };

  // Keep velocity horizontal scroll in sync with piano roll horizontal scroll
  const handleRollScroll = () => {
    if (rollScrollRef.current && velocityScrollRef.current) {
      velocityScrollRef.current.scrollLeft = rollScrollRef.current.scrollLeft;
    }
  };

  if (loading || !clip) {
    return (
      <div className="flex min-h-0 flex-1 items-center justify-center rounded-xl border border-white/[0.08] bg-[#101521] text-xs text-muted-foreground">
        Loading MIDI Card…
      </div>
    );
  }

  const isPluginInstrument =
    clip.instrument_format === "au" || clip.instrument_format === "vst3";
  const isSamplerInstrument = clip.instrument_format === "sampler";
  const samplerPitchMode: SamplerPitchMode =
    clip.sampler_pitch_mode === "warp" ? "warp" : "repitch";
  const samplerRootNote =
    typeof clip.sampler_root_note === "number" ? clip.sampler_root_note : 60;
  const currentBars = Math.max(1, Math.round(clip.length_beats / 4));
  const stopFxKind = (clip.stop_fx as StopFxKind) || "none";
  const beatLines = Array.from(
    { length: Math.ceil(totalBeats / snapBeats) + 1 },
    (_, i) => i * snapBeats
  ).filter((b) => b <= totalBeats + 1e-6);

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-2 overflow-hidden">
      {/* Top Editor Header */}
      <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-white/[0.09] bg-[#131926] px-3 py-2">
        <div className="flex min-w-0 items-center gap-2">
          <Button
            size="sm"
            variant="outline"
            onClick={onClose}
            className="h-7 gap-1 border-white/[0.12] bg-white/[0.04] px-2 text-xs"
          >
            <ArrowLeft className="size-3.5" />
            <span>Back</span>
          </Button>

          <div
            className="flex size-7 shrink-0 items-center justify-center rounded-md border text-white"
            style={{
              background: `radial-gradient(circle at 38% 30%, color-mix(in srgb, ${accent.color} 62%, #ffffff) 0%, ${accent.color} 50%, color-mix(in srgb, ${accent.color} 35%, #0c1220) 100%)`,
              borderColor: accent.border,
            }}
          >
            {clip.is_drum_kit ? (
              <Drum className="size-3.5" />
            ) : isSamplerInstrument ? (
              <AudioWaveform className="size-3.5" />
            ) : (
              <Piano className="size-3.5" />
            )}
          </div>

          <Input
            value={labelDraft}
            onChange={(e) => setLabelDraft(e.target.value)}
            onBlur={handleCommitLabel}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.currentTarget.blur();
              }
            }}
            aria-label="MIDI Card Name"
            className="h-7 w-44 border-white/[0.12] bg-black/30 px-2 text-xs font-bold text-foreground sm:w-52"
          />

          {liveSlotRef && (
            <span className="hidden rounded border border-white/[0.12] bg-white/[0.05] px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground sm:inline-flex">
              Lane {liveSlotRef.laneIdx + 1} · Slot #{liveSlotRef.slotOrder + 1}
            </span>
          )}
        </div>

        {/* Center: Instrument Selector, Sampler Controls & Plugin UI Controls */}
        <div className="flex flex-wrap items-center gap-1.5">
          <button
            type="button"
            onClick={() => setInstrumentPickerOpen(true)}
            className={cn(
              "inline-flex h-7 cursor-pointer items-center gap-1.5 rounded-md border px-2.5 text-xs font-semibold transition-colors",
              isSamplerInstrument
                ? "border-emerald-400/50 bg-emerald-500/18 text-emerald-100 hover:border-emerald-300/80 hover:bg-emerald-500/28"
                : "border-violet-400/50 bg-violet-500/18 text-violet-100 hover:border-violet-300/80 hover:bg-violet-500/28"
            )}
            title="Choose Built-in Synth, a Sample Library chop, or any installed AU / VST3 Instrument"
          >
            <span
              className={cn(
                "rounded border px-1 py-[1px] font-mono text-[8.5px] font-bold uppercase leading-none",
                clip.instrument_format === "vst3"
                  ? "border-amber-400/50 bg-amber-500/20 text-amber-200"
                  : clip.instrument_format === "au"
                    ? "border-sky-400/50 bg-sky-500/20 text-sky-200"
                    : isSamplerInstrument
                      ? "border-emerald-300/50 bg-emerald-400/20 text-emerald-100"
                      : "border-violet-300/50 bg-violet-400/20 text-violet-100"
              )}
            >
              {clip.instrument_format === "builtin"
                ? "SYNTH"
                : isSamplerInstrument
                  ? "SAMPLER"
                  : clip.instrument_format}
            </span>
            <span className="max-w-[160px] truncate">{clip.instrument_name}</span>
            <SlidersHorizontal className="size-3 opacity-80" />
          </button>

          {isSamplerInstrument && (
            <div className="flex flex-wrap items-center gap-1.5 font-mono text-[10px]">
              {/* Repitch vs Warp Toggle */}
              <div
                className="flex items-center rounded-md border border-white/[0.12] bg-black/35 p-0.5"
                title="REPITCH: Classic sampler resampling (0 ms, higher notes play faster) · WARP: Time-preserving pitch shift via Signalsmith Stretch"
              >
                {(
                  [
                    { id: "repitch", label: "REPITCH" },
                    { id: "warp", label: "WARP" },
                  ] as const
                ).map((mode) => (
                  <button
                    key={mode.id}
                    type="button"
                    onClick={() =>
                      void updateClipMeta({
                        id: clip.id,
                        sampler_pitch_mode: mode.id,
                      })
                    }
                    className={cn(
                      "cursor-pointer rounded px-1.5 py-0.5 text-[9.5px] font-bold transition-colors",
                      samplerPitchMode === mode.id
                        ? mode.id === "warp"
                          ? "bg-emerald-500/30 text-emerald-200"
                          : "bg-white/[0.16] text-foreground"
                        : "text-muted-foreground hover:text-foreground"
                    )}
                  >
                    {mode.label}
                  </button>
                ))}
              </div>

              {/* Formant Preservation Toggle (only when Warp is active) */}
              {samplerPitchMode === "warp" && (
                <button
                  type="button"
                  onClick={() =>
                    void updateClipMeta({
                      id: clip.id,
                      sampler_preserve_formants: !clip.sampler_preserve_formants,
                    })
                  }
                  title="Preserve vocal & harmonic formants when pitch-shifting in Warp mode"
                  className={cn(
                    "h-6 cursor-pointer rounded border px-1.5 text-[9.5px] font-bold transition-colors",
                    clip.sampler_preserve_formants
                      ? "border-sky-400/55 bg-sky-500/20 text-sky-200"
                      : "border-white/[0.12] bg-white/[0.04] text-muted-foreground hover:text-foreground"
                  )}
                >
                  FMT {clip.sampler_preserve_formants ? "ON" : "OFF"}
                </button>
              )}

              {/* Root Note Selector (auto-mapped from sample's Camelot key) */}
              <div className="flex items-center gap-0.5">
                <button
                  type="button"
                  onClick={() =>
                    void updateClipMeta({
                      id: clip.id,
                      sampler_root_note: Math.max(12, samplerRootNote - 12),
                    })
                  }
                  disabled={samplerRootNote <= 12}
                  title="Lower sample root note by 1 octave (pitches playback up 1 octave)"
                  className="h-6 cursor-pointer rounded border border-white/[0.12] bg-white/[0.04] px-1 text-[9.5px] font-bold text-muted-foreground hover:text-foreground disabled:opacity-35"
                >
                  -8ve
                </button>
                <select
                  aria-label="Sampler Root Note"
                  value={samplerRootNote}
                  onChange={(e) =>
                    void updateClipMeta({
                      id: clip.id,
                      sampler_root_note: Number(e.target.value),
                    })
                  }
                  title="Sample native root pitch (auto-set from the sample's Camelot key so piano roll notes match concert pitch)"
                  className="h-6 cursor-pointer rounded border border-emerald-400/40 bg-black/40 px-1.5 text-[10px] font-bold text-emerald-200 outline-none"
                >
                  {Array.from({ length: 73 }, (_, i) => 24 + i).map((p) => (
                    <option key={p} value={p}>
                      Root: {formatMidiPitchName(p)}
                    </option>
                  ))}
                </select>
                <button
                  type="button"
                  onClick={() =>
                    void updateClipMeta({
                      id: clip.id,
                      sampler_root_note: Math.min(96, samplerRootNote + 12),
                    })
                  }
                  disabled={samplerRootNote >= 96}
                  title="Raise sample root note by 1 octave (pitches playback down 1 octave)"
                  className="h-6 cursor-pointer rounded border border-white/[0.12] bg-white/[0.04] px-1 text-[9.5px] font-bold text-muted-foreground hover:text-foreground disabled:opacity-35"
                >
                  +8ve
                </button>
              </div>

              {/* Gate vs 1-Shot Sample Trigger */}
              <div
                className="flex items-center rounded-md border border-white/[0.12] bg-black/35 p-0.5"
                title="GATE: Sample follows MIDI note length · 1-SHOT: Plays full sample on trigger"
              >
                {(
                  [
                    { val: false, label: "GATE" },
                    { val: true, label: "1-SHOT" },
                  ] as const
                ).map((m) => (
                  <button
                    key={m.label}
                    type="button"
                    onClick={() =>
                      void updateClipMeta({
                        id: clip.id,
                        sampler_one_shot: m.val,
                      })
                    }
                    className={cn(
                      "cursor-pointer rounded px-1.5 py-0.5 text-[9.5px] font-bold transition-colors",
                      Boolean(clip.sampler_one_shot) === m.val
                        ? m.val
                          ? "bg-amber-500/25 text-amber-200"
                          : "bg-white/[0.16] text-foreground"
                        : "text-muted-foreground hover:text-foreground"
                    )}
                  >
                    {m.label}
                  </button>
                ))}
              </div>
            </div>
          )}

          {isPluginInstrument && (
            <>
              <Button
                size="sm"
                variant="outline"
                onClick={() => void handleTogglePluginUi()}
                className={cn(
                  "h-7 gap-1 px-2 text-[11px]",
                  liveSlotRef?.pluginOpen
                    ? "border-emerald-400/70 bg-emerald-500/20 text-emerald-200"
                    : "border-white/[0.14] bg-white/[0.05]"
                )}
              >
                <ExternalLink className="size-3" />
                <span>{liveSlotRef?.pluginOpen ? "UI Open" : "Open UI"}</span>
              </Button>
              {liveSlotRef && (
                <Button
                  size="sm"
                  variant="outline"
                  disabled={savingPatch}
                  onClick={() => void handleSavePluginPatch()}
                  className="h-7 gap-1 border-white/[0.14] bg-white/[0.05] px-2 text-[11px]"
                  title="Save current plugin knobs & preset state onto this MIDI Card"
                >
                  <Save className="size-3" />
                  <span>{savingPatch ? "Saving…" : "Save Patch"}</span>
                </Button>
              )}
            </>
          )}
        </div>

        {/* Right: Playback & Delete */}
        <div className="flex items-center gap-1.5">
          {liveSlotRef && (
            <Button
              size="sm"
              onClick={handleToggleBankPlay}
              className={cn(
                "h-7 gap-1.5 px-3 text-xs font-bold",
                isBankPlaying
                  ? "bg-emerald-500 text-slate-950 hover:bg-emerald-400"
                  : "bg-primary text-primary-foreground hover:bg-primary/90"
              )}
              title="Play/Stop this MIDI card live in the Sample Bank (Space)"
            >
              {isBankPlaying ? (
                <Square className="size-3 fill-current" />
              ) : (
                <Play className="size-3 fill-current" />
              )}
              <span>{isBankPlaying ? "Stop Live" : "Play Live"}</span>
            </Button>
          )}

          <Button
            size="sm"
            variant="outline"
            onClick={handleToggleCuePreview}
            className={cn(
              "h-7 gap-1.5 px-2.5 text-xs",
              isPreviewingCue
                ? "border-sky-400/75 bg-sky-500/25 text-sky-200"
                : "border-white/[0.14] bg-white/[0.05]"
            )}
            title="Audition this MIDI loop solo in Headphone Cue"
          >
            {isPreviewingCue ? (
              <Square className="size-3 fill-current" />
            ) : (
              <Headphones className="size-3.5" />
            )}
            <span>{isPreviewingCue ? "Stop Cue" : "Cue"}</span>
          </Button>

          <Button
            size="icon-xs"
            variant="ghost"
            onClick={() => void handleDeleteClip()}
            title="Delete this MIDI Card permanently"
            className="size-7 text-muted-foreground hover:bg-destructive/15 hover:text-destructive"
          >
            <Trash2 className="size-3.5" />
          </Button>
        </div>
      </div>

      {/* Toolbar: Length, Snap, Scale, Transpose, Mode, Color, Stop FX, Undo/Redo, Zoom */}
      <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-white/[0.07] bg-[#101521] px-3 py-1.5 font-mono text-[11px]">
        <div className="flex flex-wrap items-center gap-2">
          {/* Bars Length */}
          <div className="flex items-center gap-1">
            <span className="text-[10px] text-muted-foreground uppercase">Bars</span>
            <div className="flex items-center rounded-md border border-white/[0.10] bg-black/35 p-0.5">
              {LENGTH_BAR_OPTIONS.map((b) => (
                <button
                  key={b}
                  type="button"
                  onClick={() => handleChangeLengthBars(b)}
                  className={cn(
                    "cursor-pointer rounded px-1.5 py-0.5 text-[10px] font-bold transition-colors",
                    currentBars === b
                      ? "bg-white/[0.16] text-foreground"
                      : "text-muted-foreground hover:text-foreground"
                  )}
                >
                  {b}
                </button>
              ))}
            </div>
            <button
              type="button"
              onClick={handleDuplicateLoop}
              disabled={clip.length_beats * 2 > 64}
              title="Double loop length and duplicate all notes (×2)"
              className="inline-flex h-6 cursor-pointer items-center gap-0.5 rounded border border-white/[0.12] bg-white/[0.04] px-1.5 text-[10px] font-semibold text-muted-foreground hover:text-foreground disabled:opacity-35"
            >
              <CopyPlus className="size-3" />
              <span>×2</span>
            </button>
          </div>

          <div className="h-4 w-px bg-white/[0.10]" />

          {/* Grid Snap */}
          <div className="flex items-center gap-1">
            <span className="text-[10px] text-muted-foreground uppercase">Grid</span>
            <div className="flex items-center rounded-md border border-white/[0.10] bg-black/35 p-0.5">
              {SNAP_OPTIONS.map((opt) => (
                <button
                  key={opt.label}
                  type="button"
                  onClick={() => setSnapBeats(opt.value)}
                  className={cn(
                    "cursor-pointer rounded px-1.5 py-0.5 text-[10px] font-bold transition-colors",
                    Math.abs(snapBeats - opt.value) < 1e-4
                      ? "bg-white/[0.16] text-foreground"
                      : "text-muted-foreground hover:text-foreground"
                  )}
                >
                  {opt.label}
                </button>
              ))}
            </div>
          </div>

          <div className="h-4 w-px bg-white/[0.10]" />

          {/* Loop vs One-Shot */}
          <div className="flex items-center rounded-md border border-white/[0.10] bg-black/35 p-0.5">
            {(
              [
                { id: "loop", label: "LOOP" },
                { id: "one_shot", label: "1-SHOT" },
              ] as const
            ).map((m) => (
              <button
                key={m.id}
                type="button"
                onClick={() => {
                  if (liveSlotRef) {
                    api.setSlotPlayMode(liveSlotRef.laneIdx, liveSlotRef.slotOrder, m.id as SamplePlayMode);
                  }
                  void updateClipMeta({ id: clip.id, play_mode: m.id });
                }}
                className={cn(
                  "cursor-pointer rounded px-1.5 py-0.5 text-[10px] font-bold transition-colors",
                  clip.play_mode === m.id
                    ? m.id === "one_shot"
                      ? "bg-amber-500/25 text-amber-200"
                      : "bg-white/[0.16] text-foreground"
                    : "text-muted-foreground hover:text-foreground"
                )}
              >
                {m.label}
              </button>
            ))}
          </div>

          {/* Key & Scale Highlight (for melodic instruments) */}
          {!clip.is_drum_kit && (
            <>
              <div className="h-4 w-px bg-white/[0.10]" />
              <div className="flex items-center gap-1">
                <select
                  aria-label="MIDI Card Camelot Key"
                  value={clip.camelot_key ?? ""}
                  onChange={(e) => {
                    const val = e.target.value;
                    void updateClipMeta(
                      val
                        ? { id: clip.id, camelot_key: val }
                        : { id: clip.id, clear_camelot_key: true }
                    );
                  }}
                  className="h-6 cursor-pointer rounded border border-white/[0.12] bg-black/40 px-1.5 text-[10px] font-bold text-foreground outline-none"
                  style={
                    clip.camelot_key
                      ? { color: CAMELOT_COLORS[clip.camelot_key] ?? undefined }
                      : undefined
                  }
                >
                  <option value="">Key: Master ({masterCamelot})</option>
                  {CAMELOT_KEYS.map((k) => (
                    <option key={k.code} value={k.code}>
                      {k.code} · {k.name}
                    </option>
                  ))}
                </select>

                <button
                  type="button"
                  onClick={() => setScaleHighlight((v) => !v)}
                  title={`Highlight notes in ${activeScaleKey} scale on the Piano Roll`}
                  className={cn(
                    "inline-flex h-6 cursor-pointer items-center gap-1 rounded border px-1.5 text-[10px] font-bold transition-colors",
                    scaleHighlight
                      ? "border-emerald-400/55 bg-emerald-500/18 text-emerald-200"
                      : "border-white/[0.12] bg-white/[0.04] text-muted-foreground hover:text-foreground"
                  )}
                >
                  <Sparkles className="size-2.5" />
                  <span>Scale {activeScaleKey}</span>
                </button>
              </div>
            </>
          )}

          {/* Transpose */}
          {!clip.is_drum_kit && (
            <div className="flex items-center gap-0.5">
              {(
                [
                  { d: -12, label: "-Oct" },
                  { d: -1, label: "-1" },
                  { d: 1, label: "+1" },
                  { d: 12, label: "+Oct" },
                ] as const
              ).map((t) => (
                <button
                  key={t.label}
                  type="button"
                  onClick={() => handleTranspose(t.d)}
                  disabled={notes.length === 0}
                  title={`Transpose ${selectedUids.size > 0 ? "selected" : "all"} notes by ${t.d} semitones`}
                  className="h-6 cursor-pointer rounded border border-white/[0.10] bg-white/[0.04] px-1.5 text-[10px] font-semibold text-muted-foreground hover:border-white/25 hover:text-foreground disabled:opacity-35"
                >
                  {t.label}
                </button>
              ))}
            </div>
          )}
        </div>

        {/* Right Toolbar Cluster: Color, Stop FX, Undo/Redo, Clear, Zoom */}
        <div className="flex flex-wrap items-center gap-2">
          {/* Card Color Swatches */}
          <div className="flex items-center gap-1">
            {TRACK_COLOR_PALETTE.map((c) => {
              const active = clip.color === c.id;
              return (
                <button
                  key={c.id}
                  type="button"
                  title={`Card color: ${c.label}`}
                  onClick={() =>
                    void updateClipMeta(
                      active
                        ? { id: clip.id, clear_color: true }
                        : { id: clip.id, color: c.id }
                    )
                  }
                  className={cn(
                    "size-3.5 cursor-pointer rounded-full transition-transform hover:scale-120",
                    active && "ring-2 ring-white ring-offset-1 ring-offset-[#101521]"
                  )}
                  style={{ backgroundColor: c.hex }}
                />
              );
            })}
          </div>

          {/* Stop FX */}
          <select
            aria-label="MIDI Card Stop FX"
            value={stopFxKind}
            onChange={(e) => {
              const kind = e.target.value as StopFxKind;
              const meta = STOP_FX_META[kind];
              if (liveSlotRef) {
                api.setSlotStopFx(
                  liveSlotRef.laneIdx,
                  liveSlotRef.slotOrder,
                  kind,
                  meta.defaultBeats,
                  meta.defaultDecay
                );
              }
              void updateClipMeta({
                id: clip.id,
                stop_fx: kind,
                stop_fx_beats: meta.defaultBeats,
                stop_fx_decay: meta.defaultDecay,
              });
            }}
            className="h-6 cursor-pointer rounded border border-white/[0.12] bg-black/40 px-1.5 text-[10px] font-semibold text-foreground outline-none"
          >
            {STOP_FX_LIST.map((k) => (
              <option key={k} value={k}>
                Stop: {STOP_FX_META[k].label}
              </option>
            ))}
          </select>

          <div className="flex items-center gap-0.5">
            <button
              type="button"
              disabled={past.length === 0}
              onClick={handleUndo}
              title="Undo (⌘Z)"
              className="inline-flex size-6 cursor-pointer items-center justify-center rounded border border-white/[0.12] bg-white/[0.04] text-muted-foreground hover:text-foreground disabled:opacity-35"
            >
              <Undo2 className="size-3" />
            </button>
            <button
              type="button"
              disabled={future.length === 0}
              onClick={handleRedo}
              title="Redo (⌘⇧Z)"
              className="inline-flex size-6 cursor-pointer items-center justify-center rounded border border-white/[0.12] bg-white/[0.04] text-muted-foreground hover:text-foreground disabled:opacity-35"
            >
              <Redo2 className="size-3" />
            </button>
            <button
              type="button"
              disabled={notes.length === 0}
              onClick={handleClearNotes}
              title="Clear all notes"
              className="inline-flex h-6 cursor-pointer items-center rounded border border-white/[0.12] bg-white/[0.04] px-1.5 text-[10px] text-muted-foreground hover:border-destructive/50 hover:text-destructive disabled:opacity-35"
            >
              Clear
            </button>
          </div>

          <div className="flex items-center gap-0.5">
            <button
              type="button"
              onClick={() => setZoomX((z) => Math.max(1, Number((z / 1.35).toFixed(2))))}
              title="Zoom out"
              className="inline-flex size-6 cursor-pointer items-center justify-center rounded border border-white/[0.12] bg-white/[0.04] text-muted-foreground hover:text-foreground"
            >
              <ZoomOut className="size-3" />
            </button>
            <button
              type="button"
              onClick={() => setZoomX((z) => Math.min(4, Number((z * 1.35).toFixed(2))))}
              title="Zoom in"
              className="inline-flex size-6 cursor-pointer items-center justify-center rounded border border-white/[0.12] bg-white/[0.04] text-muted-foreground hover:text-foreground"
            >
              <ZoomIn className="size-3" />
            </button>
          </div>
        </div>
      </div>

      {/* Main Piano Roll Canvas + Velocity Lane */}
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl border border-white/[0.09] bg-[#0b0f18]">
        {/* Scrollable Piano Keyboard + Beat Ruler + Note Grid */}
        <div
          ref={rollScrollRef}
          onScroll={handleRollScroll}
          className="relative min-h-0 flex-1 overflow-auto [scrollbar-width:thin]"
        >
          <div
            className="relative"
            style={{ width: KEYBOARD_WIDTH + gridWidthPx, height: RULER_HEIGHT + gridHeightPx }}
          >
            {/* Sticky Top-Left Corner */}
            <div
              className="sticky top-0 left-0 z-30 flex items-center justify-between border-r border-b border-white/[0.10] bg-[#131926] px-2 font-mono text-[9.5px] font-bold text-muted-foreground"
              style={{ width: KEYBOARD_WIDTH, height: RULER_HEIGHT }}
            >
              <span>{Math.round(masterBpm)} BPM</span>
              <Music2 className="size-3 opacity-60" />
            </div>

            {/* Sticky Top Bar/Beat Ruler */}
            <div
              className="sticky top-0 z-20 border-b border-white/[0.10] bg-[#121825] select-none"
              style={{
                marginLeft: KEYBOARD_WIDTH,
                marginTop: -RULER_HEIGHT,
                width: gridWidthPx,
                height: RULER_HEIGHT,
              }}
            >
              {Array.from({ length: Math.ceil(totalBeats) }, (_, b) => {
                const isBar = b % 4 === 0;
                const x = b * pxPerBeat;
                return (
                  <div
                    key={b}
                    className="pointer-events-none absolute inset-y-0 border-l"
                    style={{
                      left: x,
                      borderColor: isBar ? "rgba(255,255,255,0.20)" : "rgba(255,255,255,0.06)",
                    }}
                  >
                    {isBar ? (
                      <span className="ml-1 font-mono text-[10px] font-bold text-foreground/90">
                        {Math.floor(b / 4) + 1}
                      </span>
                    ) : pxPerBeat >= 34 ? (
                      <span className="ml-1 font-mono text-[9px] text-muted-foreground/60">
                        {Math.floor(b / 4) + 1}.{(b % 4) + 1}
                      </span>
                    ) : null}
                  </div>
                );
              })}
              <div
                ref={rulerPlayheadRef}
                className="pointer-events-none absolute inset-y-0 z-10 w-[2px] -translate-x-1/2 bg-white"
                style={{ opacity: 0, boxShadow: `0 0 8px ${accent.color}` }}
              />
            </div>

            {/* Body Row: Sticky Left Keyboard + Interactive Note Grid */}
            <div className="relative flex" style={{ height: gridHeightPx }}>
              {/* Sticky Left Piano Keyboard / Drum Pad Strip */}
              <div
                className="sticky left-0 z-20 shrink-0 border-r border-white/[0.12] bg-[#111623] select-none"
                style={{ width: KEYBOARD_WIDTH, height: gridHeightPx }}
              >
                {rows.map((row) => {
                  const pc = ((row.pitch % 12) + 12) % 12;
                  const inScale = scalePitchClasses ? scalePitchClasses.has(pc) : false;
                  const isRoot = scaleRootPc !== null && pc === scaleRootPc;
                  const isSamplerRoot = isSamplerInstrument && row.pitch === samplerRootNote;
                  const isHeld = heldKeyPitch === row.pitch;
                  return (
                    <button
                      key={row.pitch}
                      type="button"
                      onPointerDown={(e) => {
                        if (e.button !== 0) return;
                        e.currentTarget.setPointerCapture(e.pointerId);
                        handleKeyDownAudition(row.pitch);
                      }}
                      onPointerUp={() => handleKeyUpAudition(row.pitch)}
                      onPointerCancel={() => handleKeyUpAudition(row.pitch)}
                      onLostPointerCapture={() => handleKeyUpAudition(row.pitch)}
                      title={
                        isSamplerRoot
                          ? `${row.label} — Sample native root pitch (0 st shift)`
                          : undefined
                      }
                      className={cn(
                        "flex w-full cursor-pointer items-center justify-between border-b px-1.5 font-mono text-[9.5px] transition-colors outline-none",
                        row.isC ? "border-white/[0.16]" : "border-white/[0.06]",
                        isHeld
                          ? "bg-violet-400 font-extrabold text-slate-950"
                          : isSamplerRoot
                            ? "bg-emerald-500/25 text-emerald-100 hover:bg-emerald-500/35"
                            : clip.is_drum_kit
                              ? "bg-[#171e2d] text-foreground/90 hover:bg-white/[0.08]"
                              : row.isBlack
                                ? "bg-[#0d111a] text-muted-foreground/80 hover:bg-white/[0.07]"
                                : "bg-[#1d2434] text-foreground/90 hover:bg-white/[0.10]"
                      )}
                      style={{ height: rowHeight }}
                    >
                      <span className="truncate font-semibold">{row.label}</span>
                      {isSamplerRoot ? (
                        <span className="shrink-0 rounded bg-emerald-400/25 px-1 py-[0.5px] text-[7.5px] font-extrabold text-emerald-200">
                          ROOT
                        </span>
                      ) : (
                        !clip.is_drum_kit &&
                        inScale && (
                          <span
                            className={cn(
                              "size-1.5 shrink-0 rounded-full",
                              isRoot ? "bg-emerald-400" : "bg-emerald-400/35"
                            )}
                          />
                        )
                      )}
                    </button>
                  );
                })}
              </div>

              {/* Interactive Note Grid */}
              <div
                ref={gridRef}
                onPointerDown={handleGridPointerDown}
                onContextMenu={(e) => e.preventDefault()}
                className="relative shrink-0 cursor-crosshair select-none"
                style={{ width: gridWidthPx, height: gridHeightPx }}
              >
                {/* Row Stripes */}
                {rows.map((row, idx) => {
                  const pc = ((row.pitch % 12) + 12) % 12;
                  const inScale = scalePitchClasses ? scalePitchClasses.has(pc) : true;
                  const isRoot = scaleRootPc !== null && pc === scaleRootPc;
                  return (
                    <div
                      key={row.pitch}
                      className="pointer-events-none absolute right-0 left-0 border-b"
                      style={{
                        top: idx * rowHeight,
                        height: rowHeight,
                        borderColor: row.isC
                          ? "rgba(255, 255, 255, 0.14)"
                          : "rgba(255, 255, 255, 0.045)",
                        backgroundColor: clip.is_drum_kit
                          ? idx % 2 === 0
                            ? "rgba(255,255,255,0.025)"
                            : "transparent"
                          : isRoot
                            ? "rgba(52, 211, 153, 0.09)"
                            : scalePitchClasses && !inScale
                              ? "rgba(0, 0, 0, 0.34)"
                              : row.isBlack
                                ? "rgba(0, 0, 0, 0.18)"
                                : "rgba(255, 255, 255, 0.015)",
                      }}
                    />
                  );
                })}

                {/* Vertical Snap / Beat / Bar Lines */}
                {beatLines.map((b, idx) => {
                  const isBar = Math.abs(b % 4) < 1e-4;
                  const isBeat = Math.abs(b % 1) < 1e-4;
                  return (
                    <div
                      key={idx}
                      className="pointer-events-none absolute inset-y-0 border-l"
                      style={{
                        left: b * pxPerBeat,
                        borderColor: isBar
                          ? "rgba(255, 255, 255, 0.19)"
                          : isBeat
                            ? "rgba(255, 255, 255, 0.09)"
                            : "rgba(255, 255, 255, 0.035)",
                      }}
                    />
                  );
                })}

                {/* MIDI Notes */}
                {notes.map((note) => {
                  const rowIdx = rows.findIndex((r) => r.pitch === note.pitch);
                  if (rowIdx < 0) return null;
                  const left = note.start_beat * pxPerBeat;
                  const width = Math.max(8, note.duration_beats * pxPerBeat - 1);
                  const top = rowIdx * rowHeight + 1.5;
                  const height = Math.max(8, rowHeight - 3);
                  const isSelected = selectedUids.has(note.uid);
                  const velOpacity = 0.55 + 0.45 * (note.velocity / 127);

                  return (
                    <div
                      key={note.uid}
                      data-midi-note="true"
                      onPointerDown={(e) => handleNotePointerDown(note, "move", e)}
                      onDoubleClick={(e) => handleDeleteSingleNote(note.uid, e)}
                      onContextMenu={(e) => handleDeleteSingleNote(note.uid, e)}
                      className={cn(
                        "group/note absolute flex cursor-grab items-center overflow-hidden rounded-[4px] border active:cursor-grabbing",
                        isSelected
                          ? "z-10 border-white ring-1 ring-white/70"
                          : "border-white/30 hover:border-white/70"
                      )}
                      style={{
                        left,
                        top,
                        width,
                        height,
                        backgroundColor: `color-mix(in srgb, ${accent.color} ${Math.round(velOpacity * 90)}%, #1e293b)`,
                        boxShadow: isSelected
                          ? `0 0 10px ${accent.color}`
                          : "inset 0 1px 0 rgba(255,255,255,0.28)",
                      }}
                      title={`${rows[rowIdx].label} · Beat ${(note.start_beat + 1).toFixed(2)} · Len ${note.duration_beats.toFixed(2)}b · Vel ${note.velocity}\nDrag: move · Alt+Drag: copy · Right-click / Double-click: delete`}
                    >
                      <span className="pointer-events-none truncate px-1 font-mono text-[8.5px] font-bold text-white drop-shadow">
                        {width >= 28 ? rows[rowIdx].label : ""}
                      </span>

                      {/* Right Resize Handle */}
                      <div
                        data-midi-note="true"
                        onPointerDown={(e) => handleNotePointerDown(note, "resize", e)}
                        className="absolute inset-y-0 right-0 w-2 cursor-ew-resize bg-white/0 transition-colors group-hover/note:bg-white/25"
                      />
                    </div>
                  );
                })}

                {/* Live Sweeping Playhead */}
                <div
                  ref={playheadRef}
                  className="pointer-events-none absolute inset-y-0 z-20 w-[2px] -translate-x-1/2 bg-white"
                  style={{
                    opacity: 0,
                    boxShadow: `0 0 10px ${accent.color}, 0 0 3px #ffffff`,
                  }}
                />
              </div>
            </div>
          </div>
        </div>

        {/* Bottom Velocity Lane (aligned 1:1 with the Piano Roll horizontal scroll!) */}
        <div
          className="flex shrink-0 border-t border-white/[0.10] bg-[#0e1320]"
          style={{ height: VELOCITY_HEIGHT }}
        >
          <div
            className="flex shrink-0 flex-col items-start justify-between border-r border-white/[0.12] bg-[#121826] px-2 py-1.5 font-mono text-[9px] text-muted-foreground select-none"
            style={{ width: KEYBOARD_WIDTH }}
          >
            <span className="font-bold uppercase">Velocity</span>
            <span className="text-[8.5px] opacity-70">{notes.length} notes</span>
          </div>
          <div
            ref={velocityScrollRef}
            className="relative flex-1 overflow-hidden"
          >
            <div className="relative h-full" style={{ width: gridWidthPx }}>
              {Array.from({ length: Math.ceil(totalBeats) }, (_, b) => (
                <div
                  key={b}
                  className="pointer-events-none absolute inset-y-0 border-l"
                  style={{
                    left: b * pxPerBeat,
                    borderColor:
                      b % 4 === 0 ? "rgba(255,255,255,0.12)" : "rgba(255,255,255,0.04)",
                  }}
                />
              ))}
              {notes.map((note) => {
                const left = note.start_beat * pxPerBeat;
                const pct = Math.max(6, Math.round((note.velocity / 127) * 100));
                const isSelected = selectedUids.has(note.uid);
                return (
                  <div
                    key={note.uid}
                    onPointerDown={(e) => handleVelocityPointerDown(note, e)}
                    title={`Velocity ${note.velocity} — drag up/down to edit`}
                    className="group/vel absolute inset-y-0 flex w-3 -translate-x-1 cursor-ns-resize items-end justify-center pt-1.5 pb-1"
                    style={{ left }}
                  >
                    <div
                      className={cn(
                        "w-[4px] rounded-t-full transition-colors",
                        isSelected ? "bg-white" : "opacity-85 group-hover/vel:opacity-100"
                      )}
                      style={{
                        height: `${pct}%`,
                        backgroundColor: isSelected ? "#ffffff" : accent.color,
                      }}
                    />
                  </div>
                );
              })}
            </div>
          </div>
        </div>
      </div>

      {/* Footer Tip Bar */}
      <div className="flex flex-wrap items-center justify-between gap-2 px-1 font-mono text-[10px] text-muted-foreground/80">
        <span>
          Click grid: add note · Drag: move · Right edge: resize · Alt+Drag: copy · Right-click /
          Double-click: delete · Space: play/stop
        </span>
        <span>Auto-saved live to Sample Bank</span>
      </div>

      <InstrumentPickerModal
        open={instrumentPickerOpen}
        title={`Select Instrument · ${clip.label}`}
        currentInstrumentId={clip.instrument_id}
        onClose={() => setInstrumentPickerOpen(false)}
        onSelect={handleSelectInstrument}
      />
    </div>
  );
};
