import React, { useCallback, useEffect, useMemo, useReducer, useRef, useState } from "react";
import {
  ArrowLeftRight,
  Copy,
  CopyPlus,
  Layers,
  MousePointer2,
  Play,
  Plus,
  Redo2,
  RotateCcw,
  Save,
  Scissors,
  SlidersHorizontal,
  Sparkles,
  Square,
  Trash2,
  Undo2,
  Volume2,
  VolumeX,
  ZoomIn,
  ZoomOut,
} from "lucide-react";
import { api, isTauri } from "@/api";
import { DawPieceBrowserModal } from "@/components/DawPieceBrowserModal";
import { Led } from "@/components/audio-ui/led";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { hasOpenOverlay, isTextEntryTarget } from "@/lib/keyboardShortcuts";
import { liveMeters } from "@/lib/liveMeters";
import {
  DAW_LANE_COUNT,
  DAW_LENGTH_OPTIONS,
  DAW_SNAP_OPTIONS,
  buildInitialArrangement,
  createDawClipId,
  dawSourceKey,
  formatBarBeat,
  gainToDbString,
  snapBeat,
  splitClipAtBeat,
  splitStemsToLanes,
} from "@/lib/sampleDaw";
import { cn } from "@/lib/utils";
import {
  STEM_META,
  STEM_TYPES,
  canonicalizeActiveStems,
  resolveSampleAccentColor,
  type DawClip,
  type DawSourceWaveformResult,
  type LoopDto,
  type SampleArrangement,
  type SlotSnapshot,
  type StemType,
  type TrackDetailDto,
} from "@/types";

interface SampleMiniDawProps {
  loopId: string;
  trackId: string | null;
  dbLoop: LoopDto | null;
  slot: SlotSnapshot | null;
  trackDetail: TrackDetailDto | null;
  sampleLabel: string;
  beatCount: number;
  effectiveNativeBpm: number | null;
  masterBpm: number;
  masterCamelot: string;
  activeStems: StemType[];
  availableStems: StemType[];
  cuePreviewLoopId: string | null;
  trackPreviewPlaying?: boolean;
  isVisible?: boolean;
  onDirtyChange?: (dirty: boolean) => void;
  onBaked: (result: { loopId: string; isNew: boolean }) => void;
  onResetComplete: () => void;
  onNotify: (msg: string) => void;
}

type DawToolMode = "select" | "razor";

interface DawHistoryState {
  arrangement: SampleArrangement;
  past: SampleArrangement[];
  future: SampleArrangement[];
  dirty: boolean;
  rev: number;
}

type DawHistoryAction =
  | { type: "init"; arrangement: SampleArrangement }
  | { type: "sync_origin"; origin: SampleArrangement["origin"] }
  | { type: "commit"; updater: (prev: SampleArrangement) => SampleArrangement }
  | { type: "live"; updater: (prev: SampleArrangement) => SampleArrangement }
  | { type: "set_snap"; snapBeats: number }
  | { type: "push_history"; snapshot: SampleArrangement }
  | { type: "undo" }
  | { type: "redo" }
  | { type: "mark_clean" };

function dawHistoryReducer(state: DawHistoryState, action: DawHistoryAction): DawHistoryState {
  switch (action.type) {
    case "init":
      return {
        arrangement: action.arrangement,
        past: [],
        future: [],
        dirty: false,
        rev: state.rev + 1,
      };
    case "sync_origin":
      if (state.arrangement.origin === action.origin) return state;
      return {
        ...state,
        arrangement: { ...state.arrangement, origin: action.origin },
      };
    case "commit": {
      const next = action.updater(state.arrangement);
      if (next === state.arrangement) return state;
      return {
        arrangement: next,
        past: [...state.past.slice(-39), state.arrangement],
        future: [],
        dirty: true,
        rev: state.rev + 1,
      };
    }
    case "live": {
      const next = action.updater(state.arrangement);
      if (next === state.arrangement) return state;
      return {
        ...state,
        arrangement: next,
        dirty: true,
        rev: state.rev + 1,
      };
    }
    case "set_snap":
      if (state.arrangement.snap_beats === action.snapBeats) return state;
      return {
        ...state,
        arrangement: { ...state.arrangement, snap_beats: action.snapBeats },
      };
    case "push_history":
      if (action.snapshot === state.arrangement) return state;
      return {
        ...state,
        past: [...state.past.slice(-39), action.snapshot],
        future: [],
      };
    case "undo": {
      if (state.past.length === 0) return state;
      const previous = state.past[state.past.length - 1];
      return {
        arrangement: previous,
        past: state.past.slice(0, -1),
        future: [state.arrangement, ...state.future.slice(0, 39)],
        dirty: true,
        rev: state.rev + 1,
      };
    }
    case "redo": {
      if (state.future.length === 0) return state;
      const next = state.future[0];
      return {
        arrangement: next,
        past: [...state.past.slice(-39), state.arrangement],
        future: state.future.slice(1),
        dirty: true,
        rev: state.rev + 1,
      };
    }
    case "mark_clean":
      return state.dirty ? { ...state, dirty: false } : state;
    default:
      return state;
  }
}

interface DragState {
  mode: "move" | "trim-left" | "trim-right" | "fade-in" | "fade-out";
  clipId: string;
  startClientX: number;
  startClientY: number;
  origClip: DawClip;
  duplicateOnDrag: boolean;
  duplicatedClipId: string | null;
  hasMoved: boolean;
  timelineWidthPx: number;
  lanesRectTop: number;
  laneHeightPx: number;
}

const LANE_HEADER_WIDTH = 158;
const LANE_ROW_HEIGHT = 72;
const FADE_PRESETS = [0, 0.0625, 0.25, 0.5, 1, 2] as const;

function parseHexRgb(hex: string): [number, number, number] {
  const m = /^#?([0-9a-f]{6})$/i.exec(hex.trim());
  if (!m) return [56, 189, 248];
  const n = parseInt(m[1], 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}

const STEM_RGB: Record<StemType, [number, number, number]> = {
  drums: parseHexRgb(STEM_META.drums.color),
  instrumental: parseHexRgb(STEM_META.instrumental.color),
  vocals: parseHexRgb(STEM_META.vocals.color),
};

/** HiDPI stem-colored waveform canvas rendered inside a single Mini DAW clip block. */
const DawClipWaveformCanvas: React.FC<{
  clip: DawClip;
  sourceWave: DawSourceWaveformResult | undefined;
  widthPx: number;
  heightPx: number;
  fallbackColor: string;
}> = React.memo(({ clip, sourceWave, widthPx, heightPx, fallbackColor }) => {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || widthPx <= 2 || heightPx <= 2) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const dpr = window.devicePixelRatio || 1;
    const pxW = Math.max(1, Math.round(widthPx * dpr));
    const pxH = Math.max(1, Math.round(heightPx * dpr));
    if (canvas.width !== pxW || canvas.height !== pxH) {
      canvas.width = pxW;
      canvas.height = pxH;
    }

    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, widthPx, heightPx);

    const midY = heightPx / 2;
    const maxAmp = Math.max(4, heightPx * 0.44);
    const totalSrcBeats = Math.max(
      0.25,
      sourceWave?.total_beats ?? clip.source_total_beats ?? clip.duration_beats
    );

    const activeSet = new Set(clip.active_stems);
    const stemArrays: { stem: StemType; arr: number[] }[] = [];
    if (sourceWave?.stems) {
      for (const st of STEM_TYPES) {
        if (!activeSet.has(st)) continue;
        const arr = sourceWave.stems[st];
        if (Array.isArray(arr) && arr.length > 0) {
          stemArrays.push({ stem: st, arr });
        }
      }
    }
    const fallbackArr = sourceWave?.peaks ?? [];
    const hasStemData = stemArrays.length > 0;
    const hasFallback = fallbackArr.length > 0;

    // Draw subtle center line
    ctx.fillStyle = "rgba(255,255,255,0.12)";
    ctx.fillRect(0, Math.round(midY) - 0.5, widthPx, 1);

    if (!hasStemData && !hasFallback) {
      // Lightweight placeholder wave while HD source waveform is loading
      ctx.fillStyle = `${fallbackColor}44`;
      const cols = Math.max(8, Math.floor(widthPx / 3));
      for (let i = 0; i < cols; i++) {
        const x = (i / cols) * widthPx;
        const h = (0.2 + 0.35 * Math.abs(Math.sin(i * 0.65))) * maxAmp;
        ctx.fillRect(x, midY - h, 2, h * 2);
      }
      return;
    }

    const cols = Math.max(4, Math.min(Math.floor(widthPx), 600));
    const colW = widthPx / cols;
    const gainScale = Math.min(1.35, Math.max(0.2, clip.gain));
    const singleFallbackRgb =
      clip.active_stems.length === 1
        ? STEM_RGB[clip.active_stems[0]]
        : parseHexRgb(fallbackColor);

    for (let col = 0; col < cols; col++) {
      const u0 = col / cols;
      const u1 = (col + 1) / cols;
      const effU0 = clip.reverse ? 1 - u1 : u0;
      const effU1 = clip.reverse ? 1 - u0 : u1;

      const b0 = clip.source_start_beat + effU0 * clip.duration_beats;
      const b1 = clip.source_start_beat + effU1 * clip.duration_beats;
      const frac0 = Math.max(0, Math.min(1, b0 / totalSrcBeats));
      const frac1 = Math.max(frac0, Math.min(1, b1 / totalSrcBeats));

      let amp = 0;
      let r = singleFallbackRgb[0];
      let g = singleFallbackRgb[1];
      let b = singleFallbackRgb[2];

      if (hasStemData) {
        let weightSum = 0;
        let wr = 0;
        let wg = 0;
        let wb = 0;
        for (const { stem, arr } of stemArrays) {
          const n = arr.length;
          const i0 = Math.max(0, Math.min(n - 1, Math.floor(frac0 * n)));
          const i1 = Math.max(i0 + 1, Math.min(n, Math.ceil(frac1 * n)));
          let pk = 0;
          for (let k = i0; k < i1; k++) {
            if (arr[k] > pk) pk = arr[k];
          }
          const v = pk / 255;
          if (v > amp) amp = v;
          const rgb = STEM_RGB[stem];
          const w = v * v + 1e-4;
          wr += rgb[0] * w;
          wg += rgb[1] * w;
          wb += rgb[2] * w;
          weightSum += w;
        }
        if (weightSum > 0) {
          r = Math.round(wr / weightSum);
          g = Math.round(wg / weightSum);
          b = Math.round(wb / weightSum);
        }
      } else {
        const n = fallbackArr.length;
        const i0 = Math.max(0, Math.min(n - 1, Math.floor(frac0 * n)));
        const i1 = Math.max(i0 + 1, Math.min(n, Math.ceil(frac1 * n)));
        let pk = 0;
        for (let k = i0; k < i1; k++) {
          if (fallbackArr[k] > pk) pk = fallbackArr[k];
        }
        amp = pk / 255;
      }

      // Apply visual fade envelope preview
      const colBeat = ((col + 0.5) / cols) * clip.duration_beats;
      let fadeEnv = 1;
      if (clip.fade_in_beats > 1e-4 && colBeat < clip.fade_in_beats) {
        fadeEnv *= Math.sin((colBeat / clip.fade_in_beats) * (Math.PI / 2));
      }
      if (
        clip.fade_out_beats > 1e-4 &&
        clip.duration_beats - colBeat < clip.fade_out_beats
      ) {
        fadeEnv *= Math.sin(
          ((clip.duration_beats - colBeat) / clip.fade_out_beats) * (Math.PI / 2)
        );
      }

      const h = Math.max(1, Math.min(maxAmp, amp * gainScale * fadeEnv * maxAmp));
      ctx.fillStyle = `rgba(${r}, ${g}, ${b}, 0.88)`;
      ctx.fillRect(col * colW, midY - h, Math.max(1, colW - 0.35), h * 2);
      if (h > 4) {
        ctx.fillStyle = `rgba(255, 255, 255, 0.28)`;
        ctx.fillRect(col * colW, midY - h * 0.35, Math.max(1, colW - 0.35), h * 0.7);
      }
    }
  }, [
    clip.active_stems,
    clip.duration_beats,
    clip.fade_in_beats,
    clip.fade_out_beats,
    clip.gain,
    clip.reverse,
    clip.source_start_beat,
    clip.source_total_beats,
    fallbackColor,
    heightPx,
    sourceWave,
    widthPx,
  ]);

  return (
    <canvas
      ref={canvasRef}
      className="pointer-events-none block size-full"
      style={{ width: widthPx, height: heightPx }}
    />
  );
});

export const SampleMiniDaw: React.FC<SampleMiniDawProps> = ({
  loopId,
  trackId,
  dbLoop,
  slot,
  trackDetail,
  sampleLabel,
  beatCount,
  effectiveNativeBpm,
  masterBpm,
  masterCamelot,
  activeStems,
  availableStems,
  cuePreviewLoopId,
  trackPreviewPlaying,
  isVisible = true,
  onDirtyChange,
  onBaked,
  onResetComplete,
  onNotify,
}) => {
  const initialArrangement = useMemo(
    () =>
      buildInitialArrangement({
        loopId,
        trackId,
        dbLoop,
        slot,
        fallbackBpm: effectiveNativeBpm ?? masterBpm,
        beatCount,
        activeStems,
        label: sampleLabel,
      }),
    // Re-initialize only when the target loop or its persisted arrangement_json changes
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [loopId, dbLoop?.id, dbLoop?.arrangement_json]
  );

  const [historyState, dispatchHistory] = useReducer(
    dawHistoryReducer,
    initialArrangement,
    (init): DawHistoryState => ({
      arrangement: init,
      past: [],
      future: [],
      dirty: false,
      rev: 0,
    })
  );
  const {
    arrangement,
    past: historyPast,
    future: historyFuture,
    dirty,
    rev: arrangementRev,
  } = historyState;

  const arrangementRef = useRef<SampleArrangement>(arrangement);
  arrangementRef.current = arrangement;
  const arrangementRevRef = useRef<number>(arrangementRev);
  arrangementRevRef.current = arrangementRev;
  const dirtyRef = useRef<boolean>(dirty);
  dirtyRef.current = dirty;
  const historyPastLenRef = useRef<number>(historyPast.length);
  historyPastLenRef.current = historyPast.length;

  useEffect(() => {
    onDirtyChange?.(dirty);
  }, [dirty, onDirtyChange]);

  const [selectedClipId, setSelectedClipId] = useState<string | null>(
    () => initialArrangement.clips[0]?.id ?? null
  );
  const [selectedLaneIdx, setSelectedLaneIdx] = useState<number>(0);
  const [toolMode, setToolMode] = useState<DawToolMode>("select");
  const [zoom, setZoom] = useState<number>(1);
  const [browserOpen, setBrowserOpen] = useState(false);
  const [saveAsNewOpen, setSaveAsNewOpen] = useState(false);
  const [newSampleName, setNewSampleName] = useState("");
  const [baking, setBaking] = useState(false);
  const [resetting, setResetting] = useState(false);
  const [editingLaneName, setEditingLaneName] = useState<number | null>(null);
  const [laneNameDraft, setLaneNameDraft] = useState<string>("");
  const laneRenameCancelledRef = useRef<boolean>(false);

  // Playback state & async cancellation guards
  const [isDawPlaying, setIsDawPlaying] = useState(false);
  const [previewRendering, setPreviewRendering] = useState(false);
  const [playheadBeat, setPlayheadBeat] = useState<number>(0);
  const playheadBeatRef = useRef<number>(0);
  const previewLoadedRef = useRef<boolean>(false);
  const lastPreviewedRevRef = useRef<number>(-1);
  const mountedRef = useRef<boolean>(true);
  const previewReqIdRef = useRef<number>(0);
  const engineObservedPlayingRef = useRef<boolean>(false);
  const isDawPlayingRef = useRef<boolean>(isDawPlaying);
  isDawPlayingRef.current = isDawPlaying;
  const previewRenderingRef = useRef<boolean>(previewRendering);
  previewRenderingRef.current = previewRendering;

  // Track loop identity & self-triggered bake refreshes so Bake never wipes undo history
  const prevLoopIdRef = useRef<string>(loopId);
  const prevArrangementJsonRef = useRef<string | null>(dbLoop?.arrangement_json ?? null);
  const selfBakePendingLoopIdRef = useRef<string | null>(null);
  const forceResetLoopIdRef = useRef<string | null>(null);

  // Hover razor guide & copy-drag modifier indicator (Shift or Option/Alt)
  const [razorHover, setRazorHover] = useState<{ lane: number; beat: number } | null>(null);
  const [copyModHeld, setCopyModHeld] = useState(false);

  // Source waveform cache keyed by `dawSourceKey(...)`
  const [sourceWaveforms, setSourceWaveforms] = useState<
    Record<string, DawSourceWaveformResult>
  >({});
  const inflightWaveKeysRef = useRef<Set<string>>(new Set());

  // Layout refs
  const timelineScrollRef = useRef<HTMLDivElement | null>(null);
  const timelineGridRef = useRef<HTMLDivElement | null>(null);
  const lanesAreaRef = useRef<HTMLDivElement | null>(null);
  const playheadNeedleRef = useRef<HTMLDivElement | null>(null);
  const playheadReadoutRef = useRef<HTMLSpanElement | null>(null);
  const [gridViewportWidth, setGridViewportWidth] = useState<number>(800);

  // Drag, scrub & slider interaction refs
  const dragRef = useRef<DragState | null>(null);
  const dragPreSnapshotRef = useRef<SampleArrangement | null>(null);
  const suppressLaneClickUntilRef = useRef<number>(0);
  const rulerCleanupRef = useRef<(() => void) | null>(null);
  const clipGainPreSnapRef = useRef<{
    clipId: string;
    snapshot: SampleArrangement;
    initialGain: number;
  } | null>(null);
  const laneVolPreSnapRef = useRef<{
    laneIndex: number;
    snapshot: SampleArrangement;
    initialVolume: number;
  } | null>(null);

  // Sync when switching edited sample or when persisted arrangement_json changes externally
  useEffect(() => {
    const loopChanged = loopId !== prevLoopIdRef.current;
    const nextJson = dbLoop?.arrangement_json ?? null;
    const jsonChanged = nextJson !== prevArrangementJsonRef.current;

    if (!loopChanged && !jsonChanged) {
      return;
    }

    prevLoopIdRef.current = loopId;
    prevArrangementJsonRef.current = nextJson;

    // Self-triggered refresh right after Bake: preserve undo/redo stack & active playback!
    if (!loopChanged && selfBakePendingLoopIdRef.current === loopId) {
      selfBakePendingLoopIdRef.current = null;
      if (initialArrangement.origin && !arrangementRef.current.origin) {
        dispatchHistory({ type: "sync_origin", origin: initialArrangement.origin });
      }
      return;
    }

    const isForcedReset = !loopChanged && forceResetLoopIdRef.current === loopId;
    forceResetLoopIdRef.current = null;
    selfBakePendingLoopIdRef.current = null;

    // If same loop and user already has local edits (and not an explicit Reset), don't clobber edits
    if (!loopChanged && !isForcedReset && (dirtyRef.current || historyPastLenRef.current > 0)) {
      return;
    }

    dispatchHistory({ type: "init", arrangement: initialArrangement });
    setSelectedClipId(initialArrangement.clips[0]?.id ?? null);
    setPlayheadBeat(0);
    playheadBeatRef.current = 0;
    previewLoadedRef.current = false;
    lastPreviewedRevRef.current = -1;
    engineObservedPlayingRef.current = false;
    previewReqIdRef.current += 1;
    setPreviewRendering(false);
    setIsDawPlaying(false);
    // Always cancel any in-flight render or playback on the backend when switching samples / resetting
    if (loopChanged || isForcedReset) {
      void api.stopTrackPreview().catch(() => {});
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [loopId, dbLoop?.arrangement_json]);

  // Always cancel any in-flight DAW preview render & listeners on unmount
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      previewReqIdRef.current += 1;
      previewLoadedRef.current = false;
      engineObservedPlayingRef.current = false;
      rulerCleanupRef.current?.();
      rulerCleanupRef.current = null;
      void api.stopTrackPreview().catch(() => {});
    };
  }, []);

  // Pause/stop DAW preview cleanly when switching away from Mini DAW to Waveform view
  useEffect(() => {
    if (isVisible) return;
    if (isDawPlayingRef.current || previewRenderingRef.current) {
      previewReqIdRef.current += 1;
      setPreviewRendering(false);
      setPlayheadBeat(playheadBeatRef.current);
      setIsDawPlaying(false);
      engineObservedPlayingRef.current = false;
      previewLoadedRef.current = false;
      void api.stopTrackPreview().catch(() => {});
    }
  }, [isVisible]);

  // Sync isDawPlaying to false whenever Headphone Cue Preview starts
  const prevCueLoopIdRef = useRef<string | null>(cuePreviewLoopId);
  useEffect(() => {
    const prev = prevCueLoopIdRef.current;
    prevCueLoopIdRef.current = cuePreviewLoopId;
    if (cuePreviewLoopId !== null && cuePreviewLoopId !== prev) {
      if (isDawPlayingRef.current || previewRenderingRef.current) {
        previewReqIdRef.current += 1;
        setPreviewRendering(false);
        setPlayheadBeat(playheadBeatRef.current);
        setIsDawPlaying(false);
        engineObservedPlayingRef.current = false;
        previewLoadedRef.current = false;
      }
    }
  }, [cuePreviewLoopId]);

  // Sync isDawPlaying when the engine reports track_preview_playing === false after playing
  useEffect(() => {
    const syncEnginePlaying = (playing: boolean) => {
      if (!isDawPlayingRef.current) {
        engineObservedPlayingRef.current = false;
        return;
      }
      if (playing) {
        engineObservedPlayingRef.current = true;
      } else if (engineObservedPlayingRef.current) {
        engineObservedPlayingRef.current = false;
        previewLoadedRef.current = false;
        previewReqIdRef.current += 1;
        setPreviewRendering(false);
        setPlayheadBeat(playheadBeatRef.current);
        setIsDawPlaying(false);
      }
    };
    if (typeof trackPreviewPlaying === "boolean") {
      syncEnginePlaying(trackPreviewPlaying);
    }
    return liveMeters.subscribePlayhead((snap) => {
      syncEnginePlaying(snap.track_preview_playing);
    });
  }, [trackPreviewPlaying]);

  // Measure timeline viewport width so zoom=1 fits edge-to-edge cleanly
  useEffect(() => {
    const el = timelineScrollRef.current;
    if (!el || !isVisible) return;
    const measure = () => {
      if (el.clientWidth <= 0) return;
      const w = Math.max(320, Math.round(el.clientWidth));
      setGridViewportWidth((prev) => (Math.abs(prev - w) <= 1 ? prev : w));
    };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [isVisible]);

  const timelineWidthPx = useMemo(
    () => Math.max(gridViewportWidth, Math.round(gridViewportWidth * zoom)),
    [gridViewportWidth, zoom]
  );

  // StrictMode-safe pure arrangement edit helpers (single atomic reducer, zero nested setState)
  const commitArrangement = useCallback(
    (updater: (prev: SampleArrangement) => SampleArrangement) => {
      dispatchHistory({ type: "commit", updater });
    },
    []
  );

  const updateArrangementLive = useCallback(
    (updater: (prev: SampleArrangement) => SampleArrangement) => {
      dispatchHistory({ type: "live", updater });
    },
    []
  );

  const pushHistorySnapshot = useCallback((snapshot: SampleArrangement) => {
    dispatchHistory({ type: "push_history", snapshot });
  }, []);

  const handleUndo = useCallback(() => {
    dispatchHistory({ type: "undo" });
  }, []);

  const handleRedo = useCallback(() => {
    dispatchHistory({ type: "redo" });
  }, []);

  // Fetch HD per-stem source waveforms for every unique source referenced in `arrangement.clips`
  useEffect(() => {
    if (!isTauri()) return;
    for (const clip of arrangement.clips) {
      const key = dawSourceKey(
        clip.source_kind,
        loopId,
        clip.source_loop_id,
        clip.source_track_id
      );
      if (sourceWaveforms[key] || inflightWaveKeysRef.current.has(key)) continue;
      inflightWaveKeysRef.current.add(key);
      void api
        .getDawSourceWaveform({
          sourceKind: clip.source_kind,
          targetLoopId: loopId,
          sourceLoopId: clip.source_loop_id ?? null,
          sourceTrackId: clip.source_track_id ?? null,
          bins: clip.source_kind === "track_region" ? 1536 : 512,
        })
        .then((wf) => {
          setSourceWaveforms((prev) => ({ ...prev, [key]: wf }));
        })
        .catch((err) => {
          console.error("Failed to fetch DAW source waveform:", key, err);
        })
        .finally(() => {
          inflightWaveKeysRef.current.delete(key);
        });
    }
  }, [arrangement.clips, loopId, sourceWaveforms]);

  // Render & play or hot-swap preview audio with request-generation + mount guards
  const triggerDawPreview = useCallback(
    async (arr: SampleArrangement, opts: { startBeat?: number | null; autoplay: boolean }) => {
      if (!isTauri()) return;
      const reqId = ++previewReqIdRef.current;
      const rev = arrangementRevRef.current;
      setPreviewRendering(true);
      try {
        await api.previewSampleArrangement(loopId, arr, {
          startBeat: opts.startBeat ?? null,
          autoplay: opts.autoplay,
        });
        if (!mountedRef.current || reqId !== previewReqIdRef.current) {
          return;
        }
        previewLoadedRef.current = true;
        lastPreviewedRevRef.current = rev;
        if (opts.autoplay) {
          engineObservedPlayingRef.current = false;
          setIsDawPlaying(true);
        }
      } catch (err) {
        if (!mountedRef.current || reqId !== previewReqIdRef.current) {
          return;
        }
        onNotify(`DAW preview failed: ${String(err)}`);
        setIsDawPlaying(false);
      } finally {
        if (mountedRef.current && reqId === previewReqIdRef.current) {
          setPreviewRendering(false);
        }
      }
    },
    [loopId, onNotify]
  );

  // Hot-swap preview audio smoothly when editing while DAW is playing
  useEffect(() => {
    if (!isDawPlaying || !isVisible) return;
    if (arrangementRev === lastPreviewedRevRef.current) return;
    const timer = window.setTimeout(() => {
      void triggerDawPreview(arrangementRef.current, {
        startBeat: null, // preserve current playhead position modulo duration
        autoplay: true,
      });
    }, 150);
    return () => window.clearTimeout(timer);
  }, [arrangementRev, isDawPlaying, isVisible, triggerDawPreview]);

  const handleToggleDawPlay = useCallback(async () => {
    if (isDawPlaying) {
      previewReqIdRef.current += 1;
      setPreviewRendering(false);
      engineObservedPlayingRef.current = false;
      const pausedBeat = playheadBeatRef.current;
      setPlayheadBeat(pausedBeat);
      setIsDawPlaying(false);
      try {
        await api.pauseTrackPreview();
      } catch {
        // Ignore
      }
      return;
    }
    // Start or resume at current playheadBeat
    await triggerDawPreview(arrangementRef.current, {
      startBeat: playheadBeatRef.current,
      autoplay: true,
    });
  }, [isDawPlaying, triggerDawPreview]);

  const handleStopAndRewind = useCallback(async () => {
    previewReqIdRef.current += 1;
    setPreviewRendering(false);
    engineObservedPlayingRef.current = false;
    previewLoadedRef.current = false;
    setIsDawPlaying(false);
    setPlayheadBeat(0);
    playheadBeatRef.current = 0;
    if (playheadNeedleRef.current) {
      playheadNeedleRef.current.style.left = "0px";
    }
    if (playheadReadoutRef.current) {
      playheadReadoutRef.current.textContent = formatBarBeat(0);
    }
    try {
      await api.stopTrackPreview();
    } catch {
      // Ignore
    }
  }, []);

  const handleModalCueAuditionStart = useCallback(() => {
    if (isDawPlayingRef.current || previewRenderingRef.current) {
      previewReqIdRef.current += 1;
      setPreviewRendering(false);
      setPlayheadBeat(playheadBeatRef.current);
      setIsDawPlaying(false);
      engineObservedPlayingRef.current = false;
      previewLoadedRef.current = false;
      void api.stopTrackPreview().catch(() => {});
    }
  }, []);

  const handleSeekBeat = useCallback(
    (beat: number) => {
      const clamped = Math.max(0, Math.min(arrangement.length_beats, beat));
      setPlayheadBeat(clamped);
      playheadBeatRef.current = clamped;
      if (playheadNeedleRef.current) {
        const px = (clamped / Math.max(1, arrangement.length_beats)) * timelineWidthPx;
        playheadNeedleRef.current.style.left = `${px}px`;
      }
      if (playheadReadoutRef.current) {
        playheadReadoutRef.current.textContent = formatBarBeat(clamped);
      }
      if (previewLoadedRef.current) {
        const sec = clamped * (60 / Math.max(40, arrangement.bpm));
        liveMeters.setTrackPlayheadPosition(sec);
        void api.seekDawPreview(sec).catch(() => {});
      }
    },
    [arrangement.bpm, arrangement.length_beats, timelineWidthPx]
  );

  // Smooth 60fps playhead needle animation via liveMeters (zero React renders!)
  useEffect(() => {
    const updateNeedle = (beat: number) => {
      const safe =
        arrangement.length_beats > 0
          ? ((beat % arrangement.length_beats) + arrangement.length_beats) %
            arrangement.length_beats
          : 0;
      playheadBeatRef.current = safe;
      if (playheadNeedleRef.current) {
        const px = (safe / Math.max(1, arrangement.length_beats)) * timelineWidthPx;
        playheadNeedleRef.current.style.left = `${px}px`;
      }
      if (playheadReadoutRef.current) {
        playheadReadoutRef.current.textContent = formatBarBeat(safe);
      }
    };

    if (!isDawPlaying) {
      updateNeedle(playheadBeat);
      return;
    }

    const totalSec = arrangement.length_beats * (60 / Math.max(40, arrangement.bpm));
    const unsub = liveMeters.subscribeAnimationTick((now) => {
      const snap = liveMeters.getPlayheadSnapshot();
      const elapsedSec =
        snap.track_preview_playing && snap.atMs > 0
          ? Math.max(0, (now - snap.atMs) / 1000)
          : 0;
      const estSec = totalSec > 0 ? (snap.track_preview_position_sec + elapsedSec) % totalSec : 0;
      const beat = estSec * (Math.max(40, arrangement.bpm) / 60);
      updateNeedle(beat);
    });
    return unsub;
  }, [isDawPlaying, playheadBeat, arrangement.bpm, arrangement.length_beats, timelineWidthPx]);

  // Selected clip object
  const selectedClip = useMemo(
    () => arrangement.clips.find((c) => c.id === selectedClipId) ?? null,
    [arrangement.clips, selectedClipId]
  );

  // Clip actions
  const handleUpdateSelectedClip = useCallback(
    (patch: Partial<DawClip>, pushHistory = true) => {
      if (!selectedClipId) return;
      const fn = pushHistory ? commitArrangement : updateArrangementLive;
      fn((prev) => ({
        ...prev,
        clips: prev.clips.map((c) => (c.id === selectedClipId ? { ...c, ...patch } : c)),
      }));
    },
    [selectedClipId, commitArrangement, updateArrangementLive]
  );

  const handleSplitAtBeat = useCallback(
    (clipId: string, rawBeat: number) => {
      const curr = arrangementRef.current;
      const target = curr.clips.find((c) => c.id === clipId);
      if (!target) return;
      const cutBeat = snapBeat(rawBeat, curr.snap_beats);
      const pair = splitClipAtBeat(target, cutBeat);
      if (!pair) return;
      suppressLaneClickUntilRef.current = performance.now() + 200;
      commitArrangement((prev) => ({
        ...prev,
        clips: prev.clips.flatMap((c) => (c.id === clipId ? [pair[0], pair[1]] : [c])),
      }));
      setSelectedClipId(pair[1].id);
    },
    [commitArrangement]
  );

  const handleDuplicateSelected = useCallback(() => {
    if (!selectedClip) return;
    const afterEnd = selectedClip.timeline_start_beat + selectedClip.duration_beats;
    const nextStart =
      afterEnd + 0.25 <= arrangement.length_beats
        ? afterEnd
        : Math.min(
            Math.max(0, arrangement.length_beats - selectedClip.duration_beats),
            selectedClip.timeline_start_beat + Math.max(0.5, arrangement.snap_beats || 1)
          );
    const nextLane =
      afterEnd + 0.25 <= arrangement.length_beats
        ? selectedClip.lane
        : (selectedClip.lane + 1) % DAW_LANE_COUNT;
    const copy: DawClip = {
      ...selectedClip,
      id: createDawClipId(),
      lane: nextLane,
      timeline_start_beat: nextStart,
      duration_beats: Math.min(
        selectedClip.duration_beats,
        Math.max(0.25, arrangement.length_beats - nextStart)
      ),
    };
    commitArrangement((prev) => ({ ...prev, clips: [...prev.clips, copy] }));
    setSelectedClipId(copy.id);
    setSelectedLaneIdx(copy.lane);
  }, [selectedClip, arrangement.length_beats, arrangement.snap_beats, commitArrangement]);

  const handleDeleteSelected = useCallback(() => {
    if (!selectedClipId) return;
    const curr = arrangementRef.current;
    const remaining = curr.clips.filter((c) => c.id !== selectedClipId);
    if (remaining.length === curr.clips.length) return;
    commitArrangement((prev) => ({
      ...prev,
      clips: prev.clips.filter((c) => c.id !== selectedClipId),
    }));
    setSelectedClipId(remaining[0]?.id ?? null);
  }, [selectedClipId, commitArrangement]);

  const handleSplitStemsToLanes = useCallback(() => {
    const next = splitStemsToLanes(arrangement, selectedClipId, availableStems);
    if (!next) {
      onNotify("Selected clip already has a single stem (select a multi-stem clip to split)");
      return;
    }
    commitArrangement(() => next);
    onNotify("Split active stems across lanes (Lane 4 free)");
  }, [arrangement, selectedClipId, availableStems, commitArrangement, onNotify]);

  // Bake / Save as New / Reset
  const handleBake = useCallback(
    async (saveAsNew = false, customName?: string) => {
      if (!isTauri() || baking) return;
      setBaking(true);
      try {
        const res = await api.bakeSampleArrangement(loopId, arrangementRef.current, {
          saveAsNew,
          newLabel: customName ?? null,
        });
        if (!res.is_new) {
          selfBakePendingLoopIdRef.current = loopId;
        }
        dispatchHistory({ type: "mark_clean" });
        onNotify(
          res.is_new
            ? `Saved new sample (${res.bar_count} bars)`
            : `Baked 4-lane arrangement into "${sampleLabel}"`
        );
        onBaked({ loopId: res.loop_id, isNew: res.is_new });
      } catch (err) {
        onNotify(`Bake failed: ${String(err)}`);
      } finally {
        if (mountedRef.current) {
          setBaking(false);
        }
      }
    },
    [loopId, baking, sampleLabel, onBaked, onNotify]
  );

  const handleResetToOriginal = useCallback(async () => {
    if (!isTauri() || resetting) return;
    setResetting(true);
    try {
      previewReqIdRef.current += 1;
      setPreviewRendering(false);
      engineObservedPlayingRef.current = false;
      previewLoadedRef.current = false;
      await api.stopTrackPreview().catch(() => {});
      setIsDawPlaying(false);
      forceResetLoopIdRef.current = loopId;
      selfBakePendingLoopIdRef.current = null;
      await api.resetSampleArrangement(loopId);
      dispatchHistory({ type: "mark_clean" });
      onNotify("Restored original unedited sample");
      onResetComplete();
    } catch (err) {
      forceResetLoopIdRef.current = null;
      onNotify(`Reset failed: ${String(err)}`);
    } finally {
      if (mountedRef.current) {
        setResetting(false);
      }
    }
  }, [loopId, resetting, onResetComplete, onNotify]);

  // Keyboard shortcuts for Mini DAW (only active when Mini DAW stage is visible)
  useEffect(() => {
    if (!isVisible) return;
    let spaceHandled = false;

    const onKeyDown = (e: KeyboardEvent) => {
      if (isTextEntryTarget(e.target)) return;
      if (hasOpenOverlay()) return;

      const mod = e.metaKey || e.ctrlKey;
      if (mod && e.key.toLowerCase() === "z") {
        e.preventDefault();
        if (e.shiftKey) handleRedo();
        else handleUndo();
        return;
      }
      if (mod && e.key.toLowerCase() === "s") {
        e.preventDefault();
        void handleBake(false);
        return;
      }
      if (mod && e.key.toLowerCase() === "d") {
        e.preventDefault();
        handleDuplicateSelected();
        return;
      }
      if (mod || e.altKey) return;

      if (e.code === "Space") {
        e.preventDefault();
        e.stopPropagation();
        spaceHandled = true;
        if (!e.repeat) void handleToggleDawPlay();
        return;
      }
      if (e.key === "v" || e.key === "V") {
        setToolMode("select");
        return;
      }
      if (e.key === "c" || e.key === "C") {
        setToolMode("razor");
        return;
      }
      if (e.key === "Backspace" || e.key === "Delete") {
        if (selectedClipId) {
          e.preventDefault();
          handleDeleteSelected();
        }
      }
    };

    const onKeyUp = (e: KeyboardEvent) => {
      if (e.code !== "Space" || !spaceHandled) return;
      spaceHandled = false;
      e.preventDefault();
      e.stopPropagation();
    };

    const onBlur = () => {
      spaceHandled = false;
    };

    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("keyup", onKeyUp, true);
    window.addEventListener("blur", onBlur);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("keyup", onKeyUp, true);
      window.removeEventListener("blur", onBlur);
    };
  }, [
    isVisible,
    handleUndo,
    handleRedo,
    handleBake,
    handleDuplicateSelected,
    handleToggleDawPlay,
    handleDeleteSelected,
    selectedClipId,
  ]);

  // Track Shift / Option modifier state for live copy-drag cursor feedback
  useEffect(() => {
    const syncCopyMod = (e: KeyboardEvent) => {
      setCopyModHeld(e.shiftKey || e.altKey);
    };
    const clearCopyMod = () => setCopyModHeld(false);
    window.addEventListener("keydown", syncCopyMod);
    window.addEventListener("keyup", syncCopyMod);
    window.addEventListener("blur", clearCopyMod);
    return () => {
      window.removeEventListener("keydown", syncCopyMod);
      window.removeEventListener("keyup", syncCopyMod);
      window.removeEventListener("blur", clearCopyMod);
    };
  }, []);

  // Pointer drag handling for move / copy-drag / trim / fade handles
  useEffect(() => {
    const onPointerMove = (e: PointerEvent) => {
      const drag = dragRef.current;
      if (!drag) return;
      const dx = e.clientX - drag.startClientX;
      const dy = e.clientY - drag.startClientY;
      if (!drag.hasMoved && Math.abs(dx) <= 3 && Math.abs(dy) <= 3) {
        return;
      }
      drag.hasMoved = true;

      const beatsPerPx = arrangement.length_beats / Math.max(1, drag.timelineWidthPx);
      const rawDeltaBeats = dx * beatsPerPx;
      // Hold Cmd/Ctrl to temporarily bypass grid snap; Shift or Option/Alt copies the clip!
      const snap = e.metaKey || e.ctrlKey ? 0 : arrangement.snap_beats;
      const minDur = 0.0625;

      if (drag.mode === "move") {
        const nextStart = Math.max(
          0,
          Math.min(
            Math.max(0, arrangement.length_beats - drag.origClip.duration_beats),
            snapBeat(drag.origClip.timeline_start_beat + rawDeltaBeats, snap)
          )
        );
        const relY = e.clientY - drag.lanesRectTop;
        const laneDelta = Math.round(dy / Math.max(24, drag.laneHeightPx));
        const nextLane = Number.isFinite(relY)
          ? Math.max(0, Math.min(DAW_LANE_COUNT - 1, Math.floor(relY / drag.laneHeightPx)))
          : Math.max(0, Math.min(DAW_LANE_COUNT - 1, drag.origClip.lane + laneDelta));

        const wantsCopy = drag.duplicateOnDrag || e.shiftKey || e.altKey;
        if (wantsCopy && !drag.duplicatedClipId) {
          const newId = createDawClipId();
          drag.duplicateOnDrag = true;
          drag.duplicatedClipId = newId;
          setSelectedClipId(newId);
          setSelectedLaneIdx(nextLane);
          updateArrangementLive((prev) => ({
            ...prev,
            clips: [
              // Restore the original clip back to its starting spot in case Shift was pressed mid-drag
              ...prev.clips.map((c) => (c.id === drag.clipId ? { ...drag.origClip } : c)),
              {
                ...drag.origClip,
                id: newId,
                lane: nextLane,
                timeline_start_beat: nextStart,
              },
            ],
          }));
          return;
        }

        const activeId = drag.duplicatedClipId ?? drag.clipId;
        setSelectedLaneIdx(nextLane);
        updateArrangementLive((prev) => ({
          ...prev,
          clips: prev.clips.map((c) =>
            c.id === activeId
              ? { ...c, lane: nextLane, timeline_start_beat: nextStart }
              : c
          ),
        }));
        return;
      }

      if (drag.mode === "trim-left") {
        const orig = drag.origClip;
        const origEnd = orig.timeline_start_beat + orig.duration_beats;
        let nextStart = snapBeat(orig.timeline_start_beat + rawDeltaBeats, snap);
        // Clamp so start >= 0, duration >= minDur, and source_start_beat >= 0
        const minStartBySource = orig.reverse
          ? origEnd - (orig.source_total_beats - orig.source_start_beat)
          : orig.timeline_start_beat - orig.source_start_beat;
        nextStart = Math.max(0, minStartBySource, Math.min(origEnd - minDur, nextStart));
        const delta = nextStart - orig.timeline_start_beat;
        const nextDur = orig.duration_beats - delta;
        const nextSrcStart = orig.reverse
          ? orig.source_start_beat
          : Math.max(0, orig.source_start_beat + delta);

        updateArrangementLive((prev) => ({
          ...prev,
          clips: prev.clips.map((c) =>
            c.id === drag.clipId
              ? {
                  ...c,
                  timeline_start_beat: nextStart,
                  duration_beats: nextDur,
                  source_start_beat: nextSrcStart,
                  fade_in_beats: Math.min(c.fade_in_beats, nextDur * 0.5),
                  fade_out_beats: Math.min(c.fade_out_beats, nextDur * 0.5),
                }
              : c
          ),
        }));
        return;
      }

      if (drag.mode === "trim-right") {
        const orig = drag.origClip;
        const maxDurBySource = orig.reverse
          ? orig.source_start_beat + orig.duration_beats
          : Math.max(minDur, orig.source_total_beats - orig.source_start_beat);
        // Guard clips whose start sits at or past a shrunk loop length so they never collapse to minDur
        const maxDurByTimeline =
          orig.timeline_start_beat < arrangement.length_beats
            ? Math.max(minDur, arrangement.length_beats - orig.timeline_start_beat)
            : maxDurBySource;
        const maxDur = Math.max(minDur, Math.min(maxDurByTimeline, maxDurBySource));
        const snappedEnd = snapBeat(
          orig.timeline_start_beat + orig.duration_beats + rawDeltaBeats,
          snap
        );
        const nextDur = Math.max(minDur, Math.min(maxDur, snappedEnd - orig.timeline_start_beat));
        const deltaDur = nextDur - orig.duration_beats;
        const nextSrcStart = orig.reverse
          ? Math.max(0, orig.source_start_beat - deltaDur)
          : orig.source_start_beat;

        updateArrangementLive((prev) => ({
          ...prev,
          clips: prev.clips.map((c) =>
            c.id === drag.clipId
              ? {
                  ...c,
                  duration_beats: nextDur,
                  source_start_beat: nextSrcStart,
                  fade_in_beats: Math.min(c.fade_in_beats, nextDur * 0.5),
                  fade_out_beats: Math.min(c.fade_out_beats, nextDur * 0.5),
                }
              : c
          ),
        }));
        return;
      }

      if (drag.mode === "fade-in") {
        const maxFade = drag.origClip.duration_beats * 0.5;
        const nextFade = Math.max(
          0,
          Math.min(maxFade, snapBeat(drag.origClip.fade_in_beats + rawDeltaBeats, 0.0625))
        );
        updateArrangementLive((prev) => ({
          ...prev,
          clips: prev.clips.map((c) =>
            c.id === drag.clipId ? { ...c, fade_in_beats: nextFade } : c
          ),
        }));
        return;
      }

      if (drag.mode === "fade-out") {
        const maxFade = drag.origClip.duration_beats * 0.5;
        const nextFade = Math.max(
          0,
          Math.min(maxFade, snapBeat(drag.origClip.fade_out_beats - rawDeltaBeats, 0.0625))
        );
        updateArrangementLive((prev) => ({
          ...prev,
          clips: prev.clips.map((c) =>
            c.id === drag.clipId ? { ...c, fade_out_beats: nextFade } : c
          ),
        }));
      }
    };

    const onPointerUp = () => {
      const drag = dragRef.current;
      if (!drag) return;
      const pre = dragPreSnapshotRef.current;
      dragRef.current = null;
      dragPreSnapshotRef.current = null;
      if (drag.hasMoved) {
        suppressLaneClickUntilRef.current = performance.now() + 200;
        if (pre) {
          pushHistorySnapshot(pre);
        }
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
  }, [arrangement.length_beats, arrangement.snap_beats, updateArrangementLive, pushHistorySnapshot]);

  const startClipDrag = (
    e: React.PointerEvent,
    clip: DawClip,
    mode: DragState["mode"]
  ) => {
    e.stopPropagation();
    if (e.button !== 0) return;

    const wantsCopyDrag = mode === "move" && (e.shiftKey || e.altKey);

    // In Razor mode, clicking slices the clip — unless Shift/Option is held, which lets you
    // immediately copy-drag any piece you just cut out without switching tools!
    if (toolMode === "razor" && mode === "move" && !wantsCopyDrag) {
      const rect = timelineGridRef.current?.getBoundingClientRect();
      if (rect && rect.width > 0) {
        const beat = ((e.clientX - rect.left) / rect.width) * arrangement.length_beats;
        handleSplitAtBeat(clip.id, beat);
      }
      return;
    }

    setSelectedClipId(clip.id);
    setSelectedLaneIdx(clip.lane);
    dragPreSnapshotRef.current = arrangement;
    const lanesRect = lanesAreaRef.current?.getBoundingClientRect();
    dragRef.current = {
      mode,
      clipId: clip.id,
      startClientX: e.clientX,
      startClientY: e.clientY,
      origClip: { ...clip },
      duplicateOnDrag: wantsCopyDrag,
      duplicatedClipId: null,
      hasMoved: false,
      timelineWidthPx,
      lanesRectTop: lanesRect?.top ?? 0,
      laneHeightPx: LANE_ROW_HEIGHT,
    };
  };

  // Beat ruler scrubbing (respects Snap "Off", reads live shiftKey, cleans up on pointercancel & unmount)
  const handleRulerPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    rulerCleanupRef.current?.();
    const el = e.currentTarget;
    const seekFromClientX = (clientX: number, shiftKey: boolean) => {
      const rect = el.getBoundingClientRect();
      if (rect.width <= 0) return;
      const curr = arrangementRef.current;
      const frac = Math.max(0, Math.min(1, (clientX - rect.left) / rect.width));
      const rawBeat = frac * curr.length_beats;
      const snapGrid = curr.snap_beats > 0 ? curr.snap_beats : 0;
      const snapped = shiftKey ? rawBeat : snapBeat(rawBeat, snapGrid);
      handleSeekBeat(snapped);
    };
    seekFromClientX(e.clientX, e.shiftKey);

    const onMove = (ev: PointerEvent) => seekFromClientX(ev.clientX, ev.shiftKey);
    const cleanup = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", cleanup);
      window.removeEventListener("pointercancel", cleanup);
      if (rulerCleanupRef.current === cleanup) {
        rulerCleanupRef.current = null;
      }
    };
    rulerCleanupRef.current = cleanup;
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", cleanup);
    window.addEventListener("pointercancel", cleanup);
  };

  // Ruler grid ticks
  const rulerTicks = useMemo(() => {
    const total = arrangement.length_beats;
    const pxPerBeat = timelineWidthPx / Math.max(1, total);
    const step = pxPerBeat >= 22 ? 1 : pxPerBeat >= 8 ? 2 : 4;
    const items: { beat: number; isBar: boolean; isPhrase: boolean; label: string }[] = [];
    for (let b = 0; b <= total + 1e-4; b += step) {
      const isBar = Math.abs(b % 4) < 1e-4;
      const isPhrase = Math.abs(b % 16) < 1e-4;
      const barNum = Math.floor(b / 4) + 1;
      const beatInBar = Math.floor(b % 4) + 1;
      items.push({
        beat: b,
        isBar,
        isPhrase,
        label: isBar ? `${barNum}` : pxPerBeat >= 44 ? `${barNum}.${beatInBar}` : "",
      });
    }
    return items;
  }, [arrangement.length_beats, timelineWidthPx]);

  const anyLaneSolo = useMemo(
    () => arrangement.lanes.some((l) => l.solo),
    [arrangement.lanes]
  );

  const hasPersistedArrangement = Boolean(dbLoop?.arrangement_json);

  // Determine which separated stems are actually available on the selected clip's audio source
  const selectedClipAvailableStems = useMemo<StemType[]>(() => {
    if (!selectedClip) return [];
    const srcKey = dawSourceKey(
      selectedClip.source_kind,
      loopId,
      selectedClip.source_loop_id,
      selectedClip.source_track_id
    );
    const srcWave = sourceWaveforms[srcKey];
    if (srcWave) {
      const waveStems = STEM_TYPES.filter(
        (st) => Array.isArray(srcWave.stems?.[st]) && srcWave.stems[st]!.length > 0
      );
      if (waveStems.length > 0) {
        if (selectedClip.source_kind === "self" && availableStems.length > 0) {
          const allowed = waveStems.filter((st) => availableStems.includes(st));
          return allowed.length > 0 ? allowed : waveStems;
        }
        return waveStems;
      }
      // Waveform loaded without separated stem tracks -> single-file / unseparated audio
      return [];
    }
    if (selectedClip.source_kind === "self") {
      return availableStems;
    }
    if (selectedClip.source_kind === "track_region") {
      return trackDetail?.track.stems_dir ? [...STEM_TYPES] : [];
    }
    return [...STEM_TYPES];
  }, [selectedClip, sourceWaveforms, loopId, availableStems, trackDetail?.track.stems_dir]);

  // Selected clip stem toggle
  const toggleSelectedClipStem = (st: StemType, solo = false) => {
    if (!selectedClip) return;
    if (!selectedClipAvailableStems.includes(st)) return;
    const isOn = selectedClip.active_stems.includes(st);
    let next: StemType[];
    if (solo) {
      if (
        selectedClip.active_stems.length === 1 &&
        selectedClip.active_stems[0] === st &&
        selectedClipAvailableStems.length > 1
      ) {
        next = [...selectedClipAvailableStems];
      } else {
        next = [st];
      }
    } else if (isOn) {
      if (selectedClip.active_stems.length <= 1) {
        onNotify("Keep at least one stem active (or mute the clip)");
        return;
      }
      next = selectedClip.active_stems.filter((x) => x !== st);
    } else {
      next = canonicalizeActiveStems(st, [...selectedClip.active_stems, st]);
    }
    handleUpdateSelectedClip({ active_stems: next }, true);
  };

  // Pre-drag Undo snapshot helpers for continuous sliders (Clip Gain & Lane Volume)
  const captureClipGainSnapshot = () => {
    if (!selectedClip || clipGainPreSnapRef.current) return;
    clipGainPreSnapRef.current = {
      clipId: selectedClip.id,
      snapshot: arrangementRef.current,
      initialGain: selectedClip.gain,
    };
  };

  const commitClipGainSnapshot = () => {
    const pre = clipGainPreSnapRef.current;
    clipGainPreSnapRef.current = null;
    if (!pre) return;
    const currClip = arrangementRef.current.clips.find((c) => c.id === pre.clipId);
    if (currClip && Math.abs(currClip.gain - pre.initialGain) > 1e-5) {
      pushHistorySnapshot(pre.snapshot);
    }
  };

  const captureLaneVolSnapshot = (laneIndex: number, initialVolume: number) => {
    if (laneVolPreSnapRef.current && laneVolPreSnapRef.current.laneIndex === laneIndex) return;
    laneVolPreSnapRef.current = {
      laneIndex,
      snapshot: arrangementRef.current,
      initialVolume,
    };
  };

  const commitLaneVolSnapshot = () => {
    const pre = laneVolPreSnapRef.current;
    laneVolPreSnapRef.current = null;
    if (!pre) return;
    const currLane = arrangementRef.current.lanes.find((l) => l.index === pre.laneIndex);
    if (currLane && Math.abs(currLane.volume - pre.initialVolume) > 1e-5) {
      pushHistorySnapshot(pre.snapshot);
    }
  };

  return (
    <div className="audio-body flex w-full shrink-0 flex-col overflow-hidden rounded-xl border border-border/90">
      {/* 1. Mini DAW Transport, Tooling & Bake Bar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-white/[0.07] bg-[#0b101b] px-3 py-2">
        {/* Left: Transport + Playhead Readout + Tools */}
        <div className="flex flex-wrap items-center gap-1.5">
          <div className="inline-flex items-center gap-1">
            <Button
              size="xs"
              variant={isDawPlaying ? "destructive" : "default"}
              onClick={() => void handleToggleDawPlay()}
              className="h-7 w-[72px] gap-1.5 px-2.5 font-mono text-[11px] font-bold"
              title="Play / Pause 4-lane Mini DAW timeline (Space)"
            >
              {isDawPlaying ? (
                <>
                  <Square className="size-3 fill-current" />
                  Stop
                </>
              ) : (
                <>
                  <Play className="size-3 fill-current" />
                  Play
                </>
              )}
            </Button>
            <Button
              size="icon-xs"
              variant="outline"
              className="h-7 w-7"
              onClick={() => void handleStopAndRewind()}
              title="Stop & rewind playhead to Bar 1"
            >
              <RotateCcw className="size-3" />
            </Button>
          </div>

          <div
            className="audio-screen flex h-7 items-center gap-1.5 rounded-md px-2 font-mono text-[11px] ring-1 ring-border/70"
            title={previewRendering ? "Rendering preview…" : undefined}
          >
            <Led
              size="sm"
              on={isDawPlaying || previewRendering}
              blink={previewRendering}
              label={previewRendering ? "Rendering preview" : "Transport"}
              className={
                previewRendering
                  ? "text-sky-400"
                  : isDawPlaying
                    ? "text-emerald-400"
                    : "text-zinc-500"
              }
            />
            <span
              ref={playheadReadoutRef}
              className="min-w-[42px] font-bold text-foreground tabular-nums"
            >
              {formatBarBeat(playheadBeat)}
            </span>
            <span className="text-white/20">·</span>
            <span className="text-[10px] text-muted-foreground tabular-nums">
              {Math.round(arrangement.bpm * 10) / 10} BPM
            </span>
          </div>

          <div className="h-5 w-px bg-white/[0.08]" aria-hidden="true" />

          {/* Select / Razor Tool Toggle */}
          <div
            className="inline-flex items-center rounded-md border border-border/80 bg-background/70 p-0.5"
            role="group"
            aria-label="DAW Edit Tool"
          >
            <button
              type="button"
              onClick={() => setToolMode("select")}
              title="Select, Move & Trim Tool (V · Shift+Drag to copy · Cmd+Drag for free snap)"
              className={cn(
                "inline-flex h-6 cursor-pointer items-center gap-1 rounded px-2 font-mono text-[10px] font-bold transition-colors",
                toolMode === "select"
                  ? "bg-primary/20 text-primary"
                  : "text-muted-foreground hover:text-foreground"
              )}
            >
              <MousePointer2 className="size-3" />
              Move
              <kbd className="rounded bg-white/10 px-1 py-px font-mono text-[9px] font-semibold opacity-75">
                V
              </kbd>
            </button>
            <button
              type="button"
              onClick={() => setToolMode("razor")}
              title="Razor Slice Tool (C · click any clip to chop · Shift+Drag to copy a piece)"
              className={cn(
                "inline-flex h-6 cursor-pointer items-center gap-1 rounded px-2 font-mono text-[10px] font-bold transition-colors",
                toolMode === "razor"
                  ? "bg-amber-500/25 text-amber-200"
                  : "text-muted-foreground hover:text-foreground"
              )}
            >
              <Scissors className="size-3" />
              Slice
              <kbd className="rounded bg-white/10 px-1 py-px font-mono text-[9px] font-semibold opacity-75">
                C
              </kbd>
            </button>
          </div>

          {/* Snap Grid */}
          <div className="flex items-center gap-1">
            <span className="hidden font-mono text-[9.5px] font-semibold text-muted-foreground uppercase xl:inline">
              Snap
            </span>
            <Select
              value={String(arrangement.snap_beats)}
              onValueChange={(v) => {
                const n = Number(v);
                if (Number.isFinite(n)) {
                  dispatchHistory({ type: "set_snap", snapBeats: n });
                }
              }}
            >
              <SelectTrigger
                size="sm"
                className="h-7 w-[74px] bg-background/70 px-2 font-mono text-[10.5px]"
                aria-label="Grid Snap"
              >
                <SelectValue>
                  {DAW_SNAP_OPTIONS.find((o) => o.value === arrangement.snap_beats)?.label ??
                    `${arrangement.snap_beats}b`}
                </SelectValue>
              </SelectTrigger>
              <SelectContent>
                {DAW_SNAP_OPTIONS.map((opt) => (
                  <SelectItem key={opt.value} value={String(opt.value)} className="font-mono text-xs">
                    {opt.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>

          {/* Arrangement Length */}
          <div className="flex items-center gap-1">
            <span className="hidden font-mono text-[9.5px] font-semibold text-muted-foreground uppercase xl:inline">
              Loop
            </span>
            <Select
              value={String(arrangement.length_beats)}
              onValueChange={(v) => {
                const nextLen = Number(v);
                if (Number.isFinite(nextLen) && nextLen >= 1) {
                  commitArrangement((prev) => ({ ...prev, length_beats: nextLen }));
                  const clamped = Math.max(0, Math.min(nextLen, playheadBeatRef.current));
                  if (clamped !== playheadBeatRef.current || playheadBeat > nextLen) {
                    setPlayheadBeat(clamped);
                    playheadBeatRef.current = clamped;
                    if (playheadNeedleRef.current) {
                      const px = (clamped / Math.max(1, nextLen)) * timelineWidthPx;
                      playheadNeedleRef.current.style.left = `${px}px`;
                    }
                    if (playheadReadoutRef.current) {
                      playheadReadoutRef.current.textContent = formatBarBeat(clamped);
                    }
                    if (previewLoadedRef.current) {
                      const sec = clamped * (60 / Math.max(40, arrangementRef.current.bpm));
                      liveMeters.setTrackPlayheadPosition(sec);
                      void api.seekDawPreview(sec).catch(() => {});
                    }
                  }
                }
              }}
            >
              <SelectTrigger
                size="sm"
                className="h-7 w-[82px] bg-background/70 px-2 font-mono text-[10.5px]"
                aria-label="Timeline Length"
              >
                <SelectValue>
                  {arrangement.length_beats % 4 === 0
                    ? `${arrangement.length_beats / 4} Bar${arrangement.length_beats > 4 ? "s" : ""}`
                    : `${arrangement.length_beats} bt`}
                </SelectValue>
              </SelectTrigger>
              <SelectContent>
                {!DAW_LENGTH_OPTIONS.some((o) => o.beats === arrangement.length_beats) && (
                  <SelectItem value={String(arrangement.length_beats)} className="font-mono text-xs">
                    {arrangement.length_beats} beats
                  </SelectItem>
                )}
                {DAW_LENGTH_OPTIONS.map((opt) => (
                  <SelectItem key={opt.beats} value={String(opt.beats)} className="font-mono text-xs">
                    {opt.label} ({opt.beats}b)
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>

          {/* Zoom Controls */}
          <div className="hidden items-center gap-0.5 rounded-md border border-border/80 bg-background/60 p-0.5 sm:inline-flex">
            <Button
              size="icon-xs"
              variant="ghost"
              className="h-6 w-6"
              disabled={zoom <= 1}
              onClick={() => setZoom((z) => Math.max(1, Math.round((z / 1.5) * 10) / 10))}
              title="Zoom out"
            >
              <ZoomOut className="size-3" />
            </Button>
            <button
              type="button"
              onClick={() => setZoom(1)}
              className="cursor-pointer px-1 font-mono text-[9.5px] text-muted-foreground hover:text-foreground"
              title="Fit full loop"
            >
              {zoom <= 1.01 ? "Fit" : `${zoom.toFixed(1)}×`}
            </button>
            <Button
              size="icon-xs"
              variant="ghost"
              className="h-6 w-6"
              disabled={zoom >= 6}
              onClick={() => setZoom((z) => Math.min(6, Math.round(z * 1.5 * 10) / 10))}
              title="Zoom in"
            >
              <ZoomIn className="size-3" />
            </Button>
          </div>
        </div>

        {/* Right: Split Stems, Add Piece, Undo/Redo, Reset, Bake & Save as New */}
        <div className="flex flex-wrap items-center gap-1.5">
          {availableStems.length > 1 && (
            <Button
              size="xs"
              variant="outline"
              onClick={handleSplitStemsToLanes}
              className="h-7 gap-1 border-purple-500/40 bg-purple-500/10 px-2 font-mono text-[10px] font-semibold text-purple-200 hover:bg-purple-500/20"
              title="Split active stems (Drums, Instrumental, Vocals) onto Lanes 1–3, leaving Lane 4 free"
            >
              <Layers className="size-3 text-purple-400" />
              Split Stems
            </Button>
          )}

          <Button
            size="xs"
            variant="outline"
            onClick={() => setBrowserOpen(true)}
            className="h-7 gap-1 border-sky-500/45 bg-sky-500/15 px-2.5 font-mono text-[10.5px] font-bold text-sky-200 hover:bg-sky-500/25"
            title="Add pieces from this sample, the same song, or anywhere in your library"
          >
            <Plus className="size-3.5" />
            Add Piece
          </Button>

          <div className="inline-flex items-center gap-0.5 rounded-md border border-border/80 bg-background/60 p-0.5">
            <Button
              size="icon-xs"
              variant="ghost"
              className="h-6 w-6"
              disabled={historyPast.length === 0}
              onClick={handleUndo}
              title="Undo (Cmd+Z)"
            >
              <Undo2 className="size-3" />
            </Button>
            <Button
              size="icon-xs"
              variant="ghost"
              className="h-6 w-6"
              disabled={historyFuture.length === 0}
              onClick={handleRedo}
              title="Redo (Cmd+Shift+Z)"
            >
              <Redo2 className="size-3" />
            </Button>
          </div>

          {hasPersistedArrangement && (
            <Button
              size="xs"
              variant="ghost"
              disabled={resetting}
              onClick={() => void handleResetToOriginal()}
              className="h-7 px-2 font-mono text-[10px] text-muted-foreground hover:text-destructive"
              title="Revert this sample back to its original unedited audio clip"
            >
              {resetting ? "Resetting…" : "Reset"}
            </Button>
          )}

          <div className="h-5 w-px bg-white/[0.08]" aria-hidden="true" />

          <Button
            size="xs"
            variant="outline"
            disabled={baking}
            onClick={() => {
              setNewSampleName(`${sampleLabel} (Edit)`);
              setSaveAsNewOpen(true);
            }}
            className="h-7 gap-1 px-2 font-mono text-[10.5px]"
            title="Bake this 4-lane arrangement into a brand-new sample (leaves the original untouched)"
          >
            <CopyPlus className="size-3 text-emerald-400" />
            Save New
          </Button>

          <Button
            size="xs"
            variant="default"
            disabled={baking}
            onClick={() => void handleBake(false)}
            className={cn(
              "h-7 gap-1.5 px-2.5 font-mono text-[10.5px] font-bold",
              dirty && "ring-1 ring-amber-400/70"
            )}
            title="Bake this 4-lane arrangement directly into this sample & live bank slot (Cmd+S)"
          >
            <Save className="size-3" />
            {baking ? "Baking…" : dirty ? "Bake *" : "Bake"}
          </Button>
        </div>
      </div>

      {/* 2. Main 4-Lane DAW Stage */}
      <div className="flex w-full bg-[#070a11]">
        {/* Left Sticky 4-Lane Track Headers */}
        <div
          className="flex shrink-0 flex-col border-r border-white/[0.1] bg-[#0a0f1a]"
          style={{ width: LANE_HEADER_WIDTH }}
        >
          {/* Ruler corner */}
          <div className="flex h-7 items-center justify-between border-b border-white/[0.08] px-2.5">
            <span className="font-mono text-[9.5px] font-bold tracking-wider text-muted-foreground uppercase">
              4 Lanes
            </span>
            <Badge variant="outline" className="h-4 px-1 font-mono text-[9px] text-muted-foreground">
              {arrangement.clips.length} {arrangement.clips.length === 1 ? "clip" : "clips"}
            </Badge>
          </div>

          {/* 4 Lane Mixer Strips */}
          {arrangement.lanes.map((lane) => {
            const isSelected = selectedLaneIdx === lane.index;
            const isEffectiveMuted = anyLaneSolo ? !lane.solo : lane.muted;
            const laneColor = lane.color ?? "#38bdf8";
            return (
              <div
                key={lane.index}
                onClick={() => setSelectedLaneIdx(lane.index)}
                className={cn(
                  "relative flex flex-col justify-center gap-1.5 border-b border-white/[0.06] px-2.5 transition-colors last:border-b-0",
                  isSelected ? "bg-[#11192b]" : "bg-[#0a0f1a] hover:bg-[#0d1422]",
                  isEffectiveMuted && "opacity-60"
                )}
                style={{ height: LANE_ROW_HEIGHT }}
              >
                {/* Lane accent rail */}
                <span
                  className="absolute inset-y-0 left-0 w-[3px]"
                  style={{
                    backgroundColor: laneColor,
                    opacity: isEffectiveMuted ? 0.25 : 1,
                  }}
                />

                {/* Top row: lane number + name + quick add */}
                <div className="flex items-center justify-between gap-1">
                  {editingLaneName === lane.index ? (
                    <Input
                      autoFocus
                      value={laneNameDraft}
                      onChange={(e) => setLaneNameDraft(e.target.value)}
                      onBlur={() => {
                        if (laneRenameCancelledRef.current) {
                          laneRenameCancelledRef.current = false;
                          return;
                        }
                        const val = laneNameDraft.trim() || `Lane ${lane.index + 1}`;
                        if (val !== lane.name) {
                          commitArrangement((prev) => ({
                            ...prev,
                            lanes: prev.lanes.map((l) =>
                              l.index === lane.index ? { ...l, name: val } : l
                            ),
                          }));
                        }
                        setEditingLaneName(null);
                      }}
                      onKeyDown={(e) => {
                        if (e.key === "Escape") {
                          e.preventDefault();
                          e.stopPropagation();
                          laneRenameCancelledRef.current = true;
                          setLaneNameDraft(lane.name);
                          setEditingLaneName(null);
                          return;
                        }
                        if (e.key === "Enter") {
                          e.preventDefault();
                          e.currentTarget.blur();
                        }
                      }}
                      className="h-5 px-1.5 font-mono text-[10.5px]"
                    />
                  ) : (
                    <button
                      type="button"
                      onDoubleClick={() => {
                        laneRenameCancelledRef.current = false;
                        setLaneNameDraft(lane.name);
                        setEditingLaneName(lane.index);
                      }}
                      title="Double-click to rename lane"
                      className="flex min-w-0 flex-1 cursor-pointer items-center gap-1.5 text-left"
                    >
                      <span
                        className="font-mono text-[9.5px] font-extrabold"
                        style={{ color: laneColor }}
                      >
                        {lane.index + 1}
                      </span>
                      <span className="truncate text-[11px] font-semibold text-foreground">
                        {lane.name}
                      </span>
                    </button>
                  )}

                  <button
                    type="button"
                    onClick={(e) => {
                      e.stopPropagation();
                      setSelectedLaneIdx(lane.index);
                      setBrowserOpen(true);
                    }}
                    title={`Add piece to ${lane.name}`}
                    className="flex size-5 shrink-0 cursor-pointer items-center justify-center rounded border border-white/[0.08] bg-white/[0.03] text-muted-foreground hover:border-sky-400/50 hover:text-sky-300"
                  >
                    <Plus className="size-3" />
                  </button>
                </div>

                {/* Bottom row: M / S / Volume mini-slider */}
                <div className="flex items-center gap-1">
                  <button
                    type="button"
                    aria-pressed={lane.muted}
                    onClick={(e) => {
                      e.stopPropagation();
                      commitArrangement((prev) => ({
                        ...prev,
                        lanes: prev.lanes.map((l) =>
                          l.index === lane.index ? { ...l, muted: !l.muted } : l
                        ),
                      }));
                    }}
                    title={lane.muted ? "Unmute lane" : "Mute lane"}
                    className={cn(
                      "flex h-5 w-5 shrink-0 cursor-pointer items-center justify-center rounded border font-mono text-[9.5px] font-extrabold transition-colors",
                      lane.muted
                        ? "border-rose-500/70 bg-rose-500/25 text-rose-200"
                        : "border-white/[0.08] bg-white/[0.03] text-muted-foreground hover:text-foreground"
                    )}
                  >
                    M
                  </button>
                  <button
                    type="button"
                    aria-pressed={lane.solo}
                    onClick={(e) => {
                      e.stopPropagation();
                      commitArrangement((prev) => ({
                        ...prev,
                        lanes: prev.lanes.map((l) =>
                          l.index === lane.index ? { ...l, solo: !l.solo } : l
                        ),
                      }));
                    }}
                    title={lane.solo ? "Un-solo lane" : "Solo lane"}
                    className={cn(
                      "flex h-5 w-5 shrink-0 cursor-pointer items-center justify-center rounded border font-mono text-[9.5px] font-extrabold transition-colors",
                      lane.solo
                        ? "border-amber-400/75 bg-amber-500/25 text-amber-200"
                        : "border-white/[0.08] bg-white/[0.03] text-muted-foreground hover:text-foreground"
                    )}
                  >
                    S
                  </button>
                  <input
                    type="range"
                    aria-label={`${lane.name} volume`}
                    min={0}
                    max={1.5}
                    step={0.02}
                    value={lane.volume}
                    onClick={(e) => e.stopPropagation()}
                    onPointerDown={(e) => {
                      e.stopPropagation();
                      captureLaneVolSnapshot(lane.index, lane.volume);
                    }}
                    onFocus={() => captureLaneVolSnapshot(lane.index, lane.volume)}
                    onPointerUp={commitLaneVolSnapshot}
                    onPointerCancel={commitLaneVolSnapshot}
                    onBlur={commitLaneVolSnapshot}
                    onDoubleClick={(e) => {
                      e.stopPropagation();
                      laneVolPreSnapRef.current = null;
                      commitArrangement((prev) => ({
                        ...prev,
                        lanes: prev.lanes.map((l) =>
                          l.index === lane.index ? { ...l, volume: 1.0 } : l
                        ),
                      }));
                    }}
                    onChange={(e) => {
                      captureLaneVolSnapshot(lane.index, lane.volume);
                      const vol = Number(e.target.value);
                      updateArrangementLive((prev) => ({
                        ...prev,
                        lanes: prev.lanes.map((l) =>
                          l.index === lane.index ? { ...l, volume: vol } : l
                        ),
                      }));
                    }}
                    title={`Volume: ${Math.round(lane.volume * 100)}% (double-click to reset)`}
                    className="h-1.5 min-w-0 flex-1 cursor-pointer accent-sky-400"
                  />
                </div>
              </div>
            );
          })}
        </div>

        {/* Right Scrollable Multi-Lane Arrangement Canvas */}
        <div
          ref={timelineScrollRef}
          className="relative min-w-0 flex-1 overflow-x-auto overflow-y-hidden select-none [scrollbar-width:thin]"
        >
          <div
            ref={timelineGridRef}
            className="relative flex flex-col"
            style={{ width: timelineWidthPx }}
          >
            {/* Interactive Beat / Bar Ruler */}
            <div
              onPointerDown={handleRulerPointerDown}
              className="relative h-7 w-full cursor-ew-resize border-b border-white/[0.1] bg-[#0c1220]"
              title="Click or drag to move playhead"
            >
              {rulerTicks.map((t) => {
                const leftPx = (t.beat / Math.max(1, arrangement.length_beats)) * timelineWidthPx;
                return (
                  <div
                    key={t.beat}
                    className="pointer-events-none absolute inset-y-0"
                    style={{ left: leftPx }}
                  >
                    <div
                      className={cn(
                        "absolute bottom-0 w-px",
                        t.isPhrase
                          ? "h-4 bg-sky-400/75"
                          : t.isBar
                            ? "h-3 bg-white/40"
                            : "h-1.5 bg-white/20"
                      )}
                    />
                    {t.label && (
                      <span
                        className={cn(
                          "absolute top-1 left-1 font-mono text-[9.5px] leading-none",
                          t.isBar ? "font-bold text-foreground/85" : "text-muted-foreground/70"
                        )}
                      >
                        {t.label}
                      </span>
                    )}
                  </div>
                );
              })}
            </div>

            {/* 4 Stacked Lane Rows */}
            <div ref={lanesAreaRef} className="relative flex flex-col">
              {/* Background Alternating Bar Shading + Vertical Grid Lines */}
              <div className="pointer-events-none absolute inset-0 overflow-hidden">
                {Array.from(
                  { length: Math.ceil(arrangement.length_beats / 4) },
                  (_, barIdx) => {
                    if (barIdx % 2 === 0) return null;
                    const x0 = ((barIdx * 4) / arrangement.length_beats) * timelineWidthPx;
                    const x1 =
                      (Math.min((barIdx + 1) * 4, arrangement.length_beats) /
                        arrangement.length_beats) *
                      timelineWidthPx;
                    return (
                      <div
                        key={barIdx}
                        className="absolute inset-y-0 bg-white/[0.025]"
                        style={{ left: x0, width: Math.max(0, x1 - x0) }}
                      />
                    );
                  }
                )}
                {rulerTicks.map((t) => {
                  if (t.beat === 0) return null;
                  const x = (t.beat / Math.max(1, arrangement.length_beats)) * timelineWidthPx;
                  return (
                    <div
                      key={t.beat}
                      className={cn(
                        "absolute inset-y-0 w-px",
                        t.isPhrase
                          ? "bg-sky-400/20"
                          : t.isBar
                            ? "bg-white/[0.11]"
                            : "bg-white/[0.045]"
                      )}
                      style={{ left: x }}
                    />
                  );
                })}
              </div>

              {arrangement.lanes.map((lane) => {
                const laneClips = arrangement.clips.filter((c) => c.lane === lane.index);
                const isEffectiveMuted = anyLaneSolo ? !lane.solo : lane.muted;
                const isSelectedLane = selectedLaneIdx === lane.index;
                return (
                  <div
                    key={lane.index}
                    onClick={(e) => {
                      if (e.target !== e.currentTarget) return;
                      if (performance.now() < suppressLaneClickUntilRef.current) return;
                      setSelectedLaneIdx(lane.index);
                      setSelectedClipId(null);
                    }}
                    onDoubleClick={(e) => {
                      if (e.target !== e.currentTarget) return;
                      const rect = timelineGridRef.current?.getBoundingClientRect();
                      if (rect && rect.width > 0) {
                        const b =
                          ((e.clientX - rect.left) / rect.width) * arrangement.length_beats;
                        const snapGrid = arrangement.snap_beats > 0 ? arrangement.snap_beats : 0;
                        handleSeekBeat(snapBeat(b, snapGrid));
                      }
                      setSelectedLaneIdx(lane.index);
                      setBrowserOpen(true);
                    }}
                    onPointerMove={(e) => {
                      if (toolMode !== "razor") {
                        if (razorHover) setRazorHover(null);
                        return;
                      }
                      const rect = timelineGridRef.current?.getBoundingClientRect();
                      if (!rect || rect.width <= 0) return;
                      const rawBeat =
                        ((e.clientX - rect.left) / rect.width) * arrangement.length_beats;
                      const snapped = snapBeat(rawBeat, arrangement.snap_beats);
                      setRazorHover({ lane: lane.index, beat: snapped });
                    }}
                    onPointerLeave={() => {
                      if (razorHover?.lane === lane.index) setRazorHover(null);
                    }}
                    className={cn(
                      "relative w-full border-b border-white/[0.07] last:border-b-0",
                      isSelectedLane && "bg-sky-500/[0.025]",
                      toolMode === "razor" && "cursor-crosshair"
                    )}
                    style={{ height: LANE_ROW_HEIGHT }}
                  >
                    {laneClips.length === 0 && (
                      <div className="pointer-events-none flex size-full items-center justify-center font-mono text-[10px] text-white/15">
                        Double-click or press + Add Piece to place audio on {lane.name}
                      </div>
                    )}

                    {laneClips.map((clip) => {
                      const isClipSelected = selectedClipId === clip.id;
                      const leftPx =
                        (clip.timeline_start_beat / Math.max(1, arrangement.length_beats)) *
                        timelineWidthPx;
                      const widthPx = Math.max(
                        14,
                        (clip.duration_beats / Math.max(1, arrangement.length_beats)) *
                          timelineWidthPx
                      );
                      const primaryStem = clip.active_stems[0] ?? "instrumental";
                      const accent = resolveSampleAccentColor(primaryStem, clip.color);
                      const srcKey = dawSourceKey(
                        clip.source_kind,
                        loopId,
                        clip.source_loop_id,
                        clip.source_track_id
                      );
                      const srcWave = sourceWaveforms[srcKey];
                      const fadeInPx =
                        (clip.fade_in_beats / Math.max(0.0625, clip.duration_beats)) * widthPx;
                      const fadeOutPx =
                        (clip.fade_out_beats / Math.max(0.0625, clip.duration_beats)) * widthPx;
                      const clipMuted = clip.muted || isEffectiveMuted;

                      return (
                        <div
                          key={clip.id}
                          onPointerDown={(e) => startClipDrag(e, clip, "move")}
                          onDoubleClick={(e) => e.stopPropagation()}
                          onClick={(e) => {
                            e.stopPropagation();
                            if (performance.now() < suppressLaneClickUntilRef.current) return;
                            setSelectedClipId(clip.id);
                            setSelectedLaneIdx(clip.lane);
                          }}
                          className={cn(
                            "group absolute top-1 bottom-1 overflow-hidden rounded-md border transition-shadow",
                            copyModHeld
                              ? "cursor-copy"
                              : toolMode === "razor"
                                ? "cursor-crosshair"
                                : "cursor-grab active:cursor-grabbing",
                            isClipSelected
                              ? "z-20 ring-2 ring-white/85 shadow-lg shadow-black/50"
                              : "z-10 hover:brightness-110",
                            clipMuted && "opacity-35 saturate-50"
                          )}
                          style={{
                            left: leftPx,
                            width: widthPx,
                            borderColor: isClipSelected ? "#ffffff" : accent.border,
                            backgroundColor: "#0e1525",
                          }}
                        >
                          {/* Top Clip Header Strip */}
                          <div
                            className="flex h-[18px] items-center justify-between gap-1 px-1.5"
                            style={{
                              backgroundColor: `color-mix(in srgb, ${accent.color} 28%, #0d1422)`,
                              borderBottom: `1px solid ${accent.border}`,
                            }}
                          >
                            <div className="flex min-w-0 items-center gap-1">
                              <span className="truncate font-mono text-[9.5px] font-bold text-white/95">
                                {clip.label}
                              </span>
                              {clip.pitch_semitones !== 0 && (
                                <span className="shrink-0 rounded bg-black/45 px-1 font-mono text-[8.5px] font-bold text-amber-300">
                                  {clip.pitch_semitones > 0
                                    ? `+${clip.pitch_semitones}`
                                    : clip.pitch_semitones}
                                  st
                                </span>
                              )}
                              {clip.reverse && (
                                <span className="shrink-0 rounded bg-black/45 px-1 font-mono text-[8.5px] font-bold text-sky-300">
                                  REV
                                </span>
                              )}
                            </div>
                            {widthPx >= 64 && (
                              <div className="flex shrink-0 items-center gap-0.5">
                                {clip.active_stems.map((st) => (
                                  <span
                                    key={st}
                                    className="size-1.5 rounded-full"
                                    style={{ backgroundColor: STEM_META[st].color }}
                                    title={STEM_META[st].label}
                                  />
                                ))}
                              </div>
                            )}
                          </div>

                          {/* Clip Waveform Canvas */}
                          <div className="relative h-[calc(100%-18px)] w-full overflow-hidden">
                            <DawClipWaveformCanvas
                              clip={clip}
                              sourceWave={srcWave}
                              widthPx={Math.max(4, Math.round(widthPx - 2))}
                              heightPx={LANE_ROW_HEIGHT - 28}
                              fallbackColor={accent.color}
                            />

                            {/* Visual Fade-In / Fade-Out Shading Overlays */}
                            {fadeInPx > 2 && (
                              <svg
                                className="pointer-events-none absolute top-0 bottom-0 left-0"
                                width={fadeInPx}
                                height="100%"
                                viewBox={`0 0 ${fadeInPx} 100`}
                                preserveAspectRatio="none"
                              >
                                <polygon
                                  points={`0,0 ${fadeInPx},0 0,100`}
                                  fill="rgba(7,10,17,0.58)"
                                />
                                <line
                                  x1="0"
                                  y1="100"
                                  x2={fadeInPx}
                                  y2="0"
                                  stroke="rgba(255,255,255,0.65)"
                                  strokeWidth="1.5"
                                />
                              </svg>
                            )}
                            {fadeOutPx > 2 && (
                              <svg
                                className="pointer-events-none absolute top-0 right-0 bottom-0"
                                width={fadeOutPx}
                                height="100%"
                                viewBox={`0 0 ${fadeOutPx} 100`}
                                preserveAspectRatio="none"
                              >
                                <polygon
                                  points={`0,0 ${fadeOutPx},0 ${fadeOutPx},100`}
                                  fill="rgba(7,10,17,0.58)"
                                />
                                <line
                                  x1="0"
                                  y1="0"
                                  x2={fadeOutPx}
                                  y2="100"
                                  stroke="rgba(255,255,255,0.65)"
                                  strokeWidth="1.5"
                                />
                              </svg>
                            )}
                          </div>

                          {/* Trim & Fade Drag Handles (visible in Select mode) */}
                          {toolMode === "select" && (
                            <>
                              {/* Left Edge Trim */}
                              <div
                                onPointerDown={(e) => startClipDrag(e, clip, "trim-left")}
                                title="Drag to trim clip start"
                                className="absolute inset-y-0 left-0 z-30 w-2 cursor-ew-resize hover:bg-white/25"
                              />
                              {/* Right Edge Trim */}
                              <div
                                onPointerDown={(e) => startClipDrag(e, clip, "trim-right")}
                                title="Drag to trim clip end"
                                className="absolute inset-y-0 right-0 z-30 w-2 cursor-ew-resize hover:bg-white/25"
                              />
                              {/* Top-Left Fade-In Handle */}
                              {widthPx >= 36 && (
                                <div
                                  onPointerDown={(e) => startClipDrag(e, clip, "fade-in")}
                                  title="Drag horizontally to adjust fade-in"
                                  className="absolute top-[18px] z-30 size-2.5 -translate-x-1/2 cursor-ew-resize rounded-br bg-white/70 opacity-0 transition-opacity group-hover:opacity-100"
                                  style={{ left: Math.max(5, Math.min(widthPx * 0.5, fadeInPx + 5)) }}
                                />
                              )}
                              {/* Top-Right Fade-Out Handle */}
                              {widthPx >= 36 && (
                                <div
                                  onPointerDown={(e) => startClipDrag(e, clip, "fade-out")}
                                  title="Drag horizontally to adjust fade-out"
                                  className="absolute top-[18px] z-30 size-2.5 translate-x-1/2 cursor-ew-resize rounded-bl bg-white/70 opacity-0 transition-opacity group-hover:opacity-100"
                                  style={{
                                    right: Math.max(5, Math.min(widthPx * 0.5, fadeOutPx + 5)),
                                  }}
                                />
                              )}
                            </>
                          )}
                        </div>
                      );
                    })}

                    {/* Razor Hover Blade Guide */}
                    {toolMode === "razor" && !copyModHeld && razorHover && razorHover.lane === lane.index && (
                      <div
                        className="pointer-events-none absolute inset-y-0 z-40 w-[2px] bg-amber-400 shadow-[0_0_8px_rgba(251,191,36,0.9)]"
                        style={{
                          left:
                            (razorHover.beat / Math.max(1, arrangement.length_beats)) *
                            timelineWidthPx,
                        }}
                      />
                    )}
                  </div>
                );
              })}
            </div>

            {/* Full-Height 60fps Playhead Needle */}
            <div
              ref={playheadNeedleRef}
              className="pointer-events-none absolute inset-y-0 z-40 w-[2px] bg-sky-400 shadow-[0_0_10px_rgba(56,189,248,0.85)]"
              style={{
                left: (playheadBeat / Math.max(1, arrangement.length_beats)) * timelineWidthPx,
              }}
            >
              <div className="absolute -top-0.5 -left-[5px] h-0 w-0 border-x-[6px] border-t-[8px] border-x-transparent border-t-sky-400" />
            </div>
          </div>
        </div>
      </div>

      {/* 3. Selected Clip Inspector Strip (Per-clip Stems, Gain, Pitch, Reverse, Fades, Actions) */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-white/[0.08] bg-[#0b101b] px-3 py-2">
        {selectedClip ? (
          <>
            <div className="flex flex-wrap items-center gap-2">
              <div className="flex items-center gap-1.5">
                <SlidersHorizontal className="size-3.5 text-primary" />
                <span className="max-w-[140px] truncate text-xs font-bold text-foreground">
                  {selectedClip.label}
                </span>
                <span className="font-mono text-[10px] text-muted-foreground tabular-nums">
                  @{formatBarBeat(selectedClip.timeline_start_beat)} ·{" "}
                  {Number(selectedClip.duration_beats.toFixed(2))}b
                </span>
              </div>

              <div className="h-4 w-px bg-white/[0.1]" aria-hidden="true" />

              {/* Per-Clip Stem Toggles */}
              <div
                className="flex items-center gap-1"
                title={
                  selectedClipAvailableStems.length > 0
                    ? "Toggle stems on this clip (Option-click to solo)"
                    : "Single-file audio clip (no separated stems available)"
                }
              >
                {STEM_TYPES.map((st) => {
                  const meta = STEM_META[st];
                  const isStemAvail = selectedClipAvailableStems.includes(st);
                  const on = isStemAvail && selectedClip.active_stems.includes(st);
                  return (
                    <button
                      key={st}
                      type="button"
                      disabled={!isStemAvail}
                      aria-pressed={on}
                      onClick={(e) => toggleSelectedClipStem(st, e.altKey)}
                      title={
                        isStemAvail
                          ? `${on ? "Mute" : "Enable"} ${meta.label} on this clip (Option-click to solo)`
                          : selectedClipAvailableStems.length === 0
                            ? "Single-file audio clip (no separated stems)"
                            : `${meta.label} stem unavailable on this clip`
                      }
                      className={cn(
                        "h-6 cursor-pointer rounded border px-1.5 font-mono text-[9.5px] font-extrabold transition-colors disabled:cursor-not-allowed disabled:opacity-30",
                        on
                          ? ""
                          : "border-white/[0.08] bg-white/[0.02] text-muted-foreground hover:text-foreground"
                      )}
                      style={
                        on
                          ? {
                              backgroundColor: meta.bg,
                              borderColor: meta.border,
                              color: meta.color,
                            }
                          : undefined
                      }
                    >
                      {meta.short}
                    </button>
                  );
                })}
              </div>

              <div className="h-4 w-px bg-white/[0.1]" aria-hidden="true" />

              {/* Per-Clip Gain */}
              <div className="flex items-center gap-1.5">
                <Volume2 className="size-3 text-muted-foreground" />
                <input
                  type="range"
                  aria-label="Clip gain"
                  min={0}
                  max={2}
                  step={0.02}
                  value={selectedClip.gain}
                  onPointerDown={captureClipGainSnapshot}
                  onFocus={captureClipGainSnapshot}
                  onDoubleClick={() => {
                    clipGainPreSnapRef.current = null;
                    handleUpdateSelectedClip({ gain: 1.0 }, true);
                  }}
                  onChange={(e) => {
                    captureClipGainSnapshot();
                    handleUpdateSelectedClip({ gain: Number(e.target.value) }, false);
                  }}
                  onPointerUp={commitClipGainSnapshot}
                  onPointerCancel={commitClipGainSnapshot}
                  onBlur={commitClipGainSnapshot}
                  className="h-1.5 w-20 cursor-pointer accent-primary"
                />
                <span className="min-w-[44px] font-mono text-[10px] font-semibold text-foreground tabular-nums">
                  {gainToDbString(selectedClip.gain)}
                </span>
              </div>

              <div className="h-4 w-px bg-white/[0.1]" aria-hidden="true" />

              {/* Per-Clip Pitch Shift (-12..+12 st) */}
              <div className="flex items-center gap-1">
                <span className="font-mono text-[9.5px] font-semibold text-muted-foreground uppercase">
                  Pitch
                </span>
                <Button
                  size="icon-xs"
                  variant="outline"
                  className="h-6 w-6 font-mono text-xs"
                  disabled={selectedClip.pitch_semitones <= -12}
                  onClick={() =>
                    handleUpdateSelectedClip(
                      { pitch_semitones: Math.max(-12, selectedClip.pitch_semitones - 1) },
                      true
                    )
                  }
                >
                  -
                </Button>
                <button
                  type="button"
                  onClick={() => handleUpdateSelectedClip({ pitch_semitones: 0 }, true)}
                  title="Click to reset pitch to 0 st"
                  className={cn(
                    "min-w-[40px] cursor-pointer rounded border px-1.5 py-0.5 font-mono text-[10px] font-bold tabular-nums",
                    selectedClip.pitch_semitones !== 0
                      ? "border-amber-400/50 bg-amber-500/15 text-amber-200"
                      : "border-white/[0.08] bg-background/60 text-muted-foreground"
                  )}
                >
                  {selectedClip.pitch_semitones > 0
                    ? `+${selectedClip.pitch_semitones}`
                    : selectedClip.pitch_semitones}
                  st
                </button>
                <Button
                  size="icon-xs"
                  variant="outline"
                  className="h-6 w-6 font-mono text-xs"
                  disabled={selectedClip.pitch_semitones >= 12}
                  onClick={() =>
                    handleUpdateSelectedClip(
                      { pitch_semitones: Math.min(12, selectedClip.pitch_semitones + 1) },
                      true
                    )
                  }
                >
                  +
                </Button>
              </div>

              {/* Reverse Toggle */}
              <button
                type="button"
                aria-pressed={selectedClip.reverse}
                onClick={() =>
                  handleUpdateSelectedClip({ reverse: !selectedClip.reverse }, true)
                }
                title="Reverse clip audio playback"
                className={cn(
                  "inline-flex h-6 cursor-pointer items-center gap-1 rounded border px-2 font-mono text-[10px] font-bold transition-colors",
                  selectedClip.reverse
                    ? "border-sky-400/70 bg-sky-500/20 text-sky-200"
                    : "border-white/[0.08] bg-white/[0.03] text-muted-foreground hover:text-foreground"
                )}
              >
                <ArrowLeftRight className="size-3" />
                Rev
              </button>

              {/* Fade In / Fade Out Quick Cycle */}
              <div className="hidden items-center gap-1 lg:flex">
                <button
                  type="button"
                  onClick={() => {
                    const idx = FADE_PRESETS.findIndex(
                      (p) => Math.abs(p - selectedClip.fade_in_beats) < 0.02
                    );
                    const next = FADE_PRESETS[(idx + 1) % FADE_PRESETS.length];
                    handleUpdateSelectedClip(
                      { fade_in_beats: Math.min(next, selectedClip.duration_beats * 0.5) },
                      true
                    );
                  }}
                  title="Cycle fade-in duration (or drag top-left clip corner)"
                  className="h-6 cursor-pointer rounded border border-white/[0.08] bg-white/[0.03] px-1.5 font-mono text-[9.5px] text-muted-foreground hover:text-foreground"
                >
                  In: {selectedClip.fade_in_beats > 0 ? `${selectedClip.fade_in_beats}b` : "0"}
                </button>
                <button
                  type="button"
                  onClick={() => {
                    const idx = FADE_PRESETS.findIndex(
                      (p) => Math.abs(p - selectedClip.fade_out_beats) < 0.02
                    );
                    const next = FADE_PRESETS[(idx + 1) % FADE_PRESETS.length];
                    handleUpdateSelectedClip(
                      { fade_out_beats: Math.min(next, selectedClip.duration_beats * 0.5) },
                      true
                    );
                  }}
                  title="Cycle fade-out duration (or drag top-right clip corner)"
                  className="h-6 cursor-pointer rounded border border-white/[0.08] bg-white/[0.03] px-1.5 font-mono text-[9.5px] text-muted-foreground hover:text-foreground"
                >
                  Out: {selectedClip.fade_out_beats > 0 ? `${selectedClip.fade_out_beats}b` : "0"}
                </button>
              </div>
            </div>

            {/* Right Clip Quick Actions */}
            <div className="flex items-center gap-1">
              <Button
                size="xs"
                variant="outline"
                className="h-6 gap-1 px-2 font-mono text-[10px]"
                onClick={handleDuplicateSelected}
                title="Duplicate clip (Cmd+D · or Shift+Drag)"
              >
                <Copy className="size-3" />
                Dup
              </Button>
              <Button
                size="xs"
                variant={selectedClip.muted ? "secondary" : "outline"}
                className={cn(
                  "h-6 gap-1 px-2 font-mono text-[10px]",
                  selectedClip.muted && "border-rose-500/50 bg-rose-500/20 text-rose-200"
                )}
                onClick={() => handleUpdateSelectedClip({ muted: !selectedClip.muted }, true)}
                title="Mute / Unmute selected clip"
              >
                <VolumeX className="size-3" />
                {selectedClip.muted ? "Muted" : "Mute"}
              </Button>
              <Button
                size="icon-xs"
                variant="ghost"
                className="h-6 w-6 text-destructive hover:bg-destructive/15"
                onClick={handleDeleteSelected}
                title="Delete selected clip (Backspace)"
              >
                <Trash2 className="size-3" />
              </Button>
            </div>
          </>
        ) : (
          <div className="flex w-full flex-wrap items-center justify-between gap-2 text-[11px] text-muted-foreground">
            <span className="flex items-center gap-1.5">
              <Sparkles className="size-3.5 text-primary" />
              Click a clip to edit stems, gain, pitch, reverse &amp; fades ·{" "}
              <kbd className="rounded bg-white/10 px-1 font-mono text-[10px] text-foreground">C</kbd>{" "}
              Razor ·{" "}
              <kbd className="rounded bg-white/10 px-1 font-mono text-[10px] text-foreground">
                Shift+Drag
              </kbd>{" "}
              Copy ·{" "}
              <kbd className="rounded bg-white/10 px-1 font-mono text-[10px] text-foreground">
                Space
              </kbd>{" "}
              Play
            </span>
            <span className="font-mono text-[10px]">
              {hasPersistedArrangement ? "Custom 4-Lane Edit" : "Original Sample"}
            </span>
          </div>
        )}
      </div>

      {/* Piece Browser Dialog */}
      <DawPieceBrowserModal
        open={browserOpen}
        onOpenChange={setBrowserOpen}
        targetLoopId={loopId}
        targetLoopLabel={sampleLabel}
        targetLoopBeats={
          arrangement.origin
            ? Math.max(1, arrangement.origin.end_beat - arrangement.origin.start_beat)
            : beatCount
        }
        targetLoopBpm={arrangement.bpm}
        targetLoopActiveStems={activeStems}
        availableStems={availableStems}
        trackDetail={trackDetail}
        lanes={arrangement.lanes}
        defaultLaneIdx={selectedLaneIdx}
        insertAtBeat={playheadBeatRef.current}
        arrangementLengthBeats={arrangement.length_beats}
        masterCamelot={masterCamelot}
        cuePreviewLoopId={cuePreviewLoopId}
        onCueAuditionStart={handleModalCueAuditionStart}
        onAddClip={(newClip) => {
          commitArrangement((prev) => ({ ...prev, clips: [...prev.clips, newClip] }));
          setSelectedClipId(newClip.id);
          setSelectedLaneIdx(newClip.lane);
        }}
      />

      {/* Save as New Sample Dialog */}
      <Dialog open={saveAsNewOpen} onOpenChange={setSaveAsNewOpen}>
        <DialogContent className="audio-body border-border/90 bg-[#0d121d] sm:max-w-[420px]">
          <DialogHeader>
            <DialogTitle className="flex items-center gap-2 text-sm font-bold">
              <CopyPlus className="size-4 text-emerald-400" />
              Save Arrangement as New Sample
            </DialogTitle>
            <DialogDescription className="text-xs text-muted-foreground">
              Creates a new sample in your library with all 4 lanes baked into separated stems,
              leaving the original sample untouched.
            </DialogDescription>
          </DialogHeader>
          <div className="flex flex-col gap-3">
            <Input
              autoFocus
              value={newSampleName}
              onChange={(e) => setNewSampleName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && newSampleName.trim()) {
                  setSaveAsNewOpen(false);
                  void handleBake(true, newSampleName.trim());
                }
              }}
              placeholder="e.g. Chorus Chop Edit"
              className="h-9 bg-background/70 text-xs"
            />
            <div className="flex justify-end gap-2">
              <Button size="xs" variant="ghost" onClick={() => setSaveAsNewOpen(false)}>
                Cancel
              </Button>
              <Button
                size="xs"
                variant="default"
                disabled={!newSampleName.trim() || baking}
                onClick={() => {
                  setSaveAsNewOpen(false);
                  void handleBake(true, newSampleName.trim());
                }}
              >
                <Save className="mr-1 size-3" />
                Create Sample
              </Button>
            </div>
          </div>
        </DialogContent>
      </Dialog>
    </div>
  );
};
