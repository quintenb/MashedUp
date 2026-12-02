import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowLeft,
  AudioLines,
  Check,
  ChevronDown,
  Copy,
  Cpu,
  Disc3,
  Loader2,
  LocateFixed,
  Magnet,
  Music2,
  Pause,
  Play,
  Plus,
  RefreshCw,
  Scissors,
  Search,
  SkipBack,
  SlidersHorizontal,
  Sparkles,
  Square,
  Trash2,
  X,
  Zap,
  ZoomIn,
} from "lucide-react";
import { api, artworkUrl } from "@/api";
import { Lcd } from "@/components/audio-ui/lcd";
import { Led } from "@/components/audio-ui/led";
import { ParameterField } from "@/components/audio-ui/parameter-field";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { ScrollArea } from "@/components/ui/scroll-area";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Toggle } from "@/components/ui/toggle";
import { hasOpenOverlay, isTextEntryTarget } from "@/lib/keyboardShortcuts";
import { liveMeters } from "@/lib/liveMeters";
import {
  SELECTION_SNAP_OPTIONS,
  beatAtTime,
  canDoubleBeatgrid,
  canHalveBeatgrid,
  computeSnappedRange,
  doubleBeatgrid,
  formatBeatSpanCompact,
  getSelectionSnapLabel,
  getSelectionSnapSubdivision,
  halveBeatgrid,
  isSelectionSnapMode,
  nudgeBeatgrid,
  nudgeSectionsForBeatgrid,
  remapLoopsForBeatgrid,
  remapSectionsForBeatgrid,
  shiftDownbeats,
  shiftSectionsByBeats,
  snapSelectionEdge,
  snapTimeToBeatgrid,
  timeAtBeat,
  type SelectionSnapMode,
  type SnappedSelectionRange,
} from "@/lib/beatgrid";
import {
  SECTION_COLORS,
  SECTION_TYPES,
  applySectionBoundaryDrag,
  applySectionInsert,
  applySectionMoveDrag,
  computeSectionBoundaries,
  computeSectionInsertPlan,
  deleteSectionAtIndex,
  formatSectionDisplayLabels,
  getSectionTimeBounds,
  sectionsEqual,
  updateSectionLabel,
  type SectionBoundaryHandle,
  type SectionInsertPlan,
} from "@/lib/sections";
import {
  getTrackAnalysisBucket,
  isTrackAnalyzed,
  partitionTracksByAnalysis,
} from "@/lib/tracks";
import {
  buildLoopWaveformSignature,
  extractLoopCardVisual,
  type LoopCardVisual,
} from "@/lib/loopWaveform";
import { cn } from "@/lib/utils";
import { AddToSamplePackSubMenu } from "./AddToSamplePackMenu";
import { DragDeleteMorphOverlay, isPointerOverDeleteDropzone } from "./DragDeleteMorphOverlay";
import { SlotWaveform } from "./SlotWaveform";
import { StemBadges } from "./StemBadges";
import {
  CAMELOT_COLORS,
  CAMELOT_KEYS,
  STEM_META,
  STEM_TYPES,
  STOP_FX_BEAT_OPTIONS,
  STOP_FX_DECAY_PRESETS,
  STOP_FX_LIST,
  STOP_FX_META,
  TRACK_COLOR_PALETTE,
  canonicalizeActiveStems,
  formatActiveStemsShort,
  getBlockSlotNumber,
  normalizeStemType,
  resolveSampleAccentColor,
  type IngestJobDto,
  type LoopDto,
  type LoopWaveformDataDto,
  type PrepareProgressEvent,
  type SamplePackDto,
  type SamplePlayMode,
  type SectionDto,
  type SlotPickerTarget,
  type StemType,
  type StemWaveformsDto,
  type StopFxKind,
  type TrackDetailDto,
  type TrackDto,
  type WarpMode,
} from "@/types";

interface PrepEditorViewProps {
  isActive?: boolean;
  tracks: TrackDto[];
  samplePacks?: SamplePackDto[];
  ingestJobs: IngestJobDto[];
  selectedTrackId: string | null;
  masterBpm: number;
  cuePreviewLoopId: string | null;
  cuePreviewExiting?: boolean;
  trackPreviewTrackId: string | null;
  trackPreviewPlaying: boolean;
  trackPreviewDurationSec: number;
  prepareProgress?: PrepareProgressEvent | null;
  targetSlot?: SlotPickerTarget | null;
  onSelectTrack: (id: string) => void;
  onUpgradeStems?: (filePath: string, backendOverride: string) => void;
  onBackToLibrary?: () => void;
  onEditSample?: (loopId: string, trackId: string) => void;
  onSampleLoadedToTargetSlot?: () => void;
  onRefreshLibrary: () => void;
  onNotify: (msg: string) => void;
}

/**
 * Module-level client caches so switching Performance <-> Prep or revisiting tracks
 * hydrates instantaneously on frame 0 with ZERO loading spinner!
 */
const detailCache = new Map<string, TrackDetailDto>();
const waveformCache = new Map<string, StemWaveformsDto>();
const loopWaveformCache = new Map<string, Record<string, LoopWaveformDataDto>>();

function cacheSetBounded<K, V>(map: Map<K, V>, key: K, val: V, limit = 12) {
  if (map.has(key)) map.delete(key);
  map.set(key, val);
  if (map.size > limit) {
    const oldest = map.keys().next().value;
    if (oldest !== undefined) map.delete(oldest);
  }
}

function formatTrackTime(sec: number, showTenths = true): string {
  const clamped = Math.max(0, Number.isFinite(sec) ? sec : 0);
  const mins = Math.floor(clamped / 60);
  const secs = Math.floor(clamped % 60);
  const tenths = Math.floor((clamped - Math.floor(clamped)) * 10);
  const base = `${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
  return showTenths ? `${base}.${tenths}` : base;
}

function findBeatIndexAtTime(beatTimes: number[], sec: number): number {
  if (beatTimes.length === 0) return -1;
  let lo = 0;
  let hi = beatTimes.length - 1;
  let ans = 0;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (beatTimes[mid] <= sec + 0.001) {
      ans = mid;
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }
  return ans;
}

function findNearestBeatIndex(beatTimes: number[], sec: number, offsetSec = 0): number {
  const n = beatTimes.length;
  if (n <= 1) return 0;
  const target = sec - offsetSec;
  if (target <= beatTimes[0]) return 0;
  if (target >= beatTimes[n - 1]) return n - 1;

  let lo = 0;
  let hi = n - 1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (beatTimes[mid] < target) {
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }
  const prevIdx = Math.max(0, hi);
  const nextIdx = Math.min(n - 1, lo);
  return Math.abs(target - beatTimes[prevIdx]) <= Math.abs(beatTimes[nextIdx] - target)
    ? prevIdx
    : nextIdx;
}

function formatQuarterNumber(n: number): string {
  const rounded = Math.round(n * 100) / 100;
  if (Math.abs(rounded - Math.round(rounded)) < 1e-4) {
    return String(Math.round(rounded));
  }
  return String(rounded);
}

function formatBeatPosLabel(beatPos: number): string {
  return `b${formatQuarterNumber(beatPos)}`;
}

function formatLoopBarsShort(beatSpan: number, fallbackBarCount: number): string {
  if (!Number.isFinite(beatSpan) || beatSpan <= 0) return `${fallbackBarCount}b`;
  const rounded = Math.round(beatSpan * 4) / 4;
  if (rounded >= 4 && Math.abs(rounded % 4) < 1e-4) {
    return `${Math.round(rounded / 4)}b`;
  }
  return `${formatQuarterNumber(rounded)} bt`;
}

function formatLoopLengthLong(beatSpan: number, fallbackBarCount: number): string {
  if (!Number.isFinite(beatSpan) || beatSpan <= 0) {
    return `${fallbackBarCount} ${fallbackBarCount === 1 ? "bar" : "bars"}`;
  }
  const rounded = Math.round(beatSpan * 4) / 4;
  if (rounded >= 4 && Math.abs(rounded % 4) < 1e-4) {
    const bars = Math.round(rounded / 4);
    return `${bars} ${bars === 1 ? "bar" : "bars"}`;
  }
  if (Math.abs(rounded - Math.round(rounded)) < 1e-4) {
    const intBeats = Math.round(rounded);
    const bars = Number((intBeats / 4).toFixed(2));
    return `${intBeats} ${intBeats === 1 ? "beat" : "beats"} (${bars}b)`;
  }
  return `${formatQuarterNumber(rounded)} beats`;
}

interface DraftRange extends SnappedSelectionRange {
  introBeats?: number;
  outroBeats?: number;
}

type SelectionEdgeKind = "start" | "end" | "intro" | "outro";

interface LoopEdgeDragState {
  loopId: string;
  edge: SelectionEdgeKind;
  origRange: SnappedSelectionRange;
  range: SnappedSelectionRange;
  origIntroBeats: number;
  origOutroBeats: number;
  introBeats: number;
  outroBeats: number;
  snapMode: SelectionSnapMode;
}

interface DraftEdgeDragState {
  edge: SelectionEdgeKind;
  origRange: DraftRange;
  range: DraftRange;
  snapMode: SelectionSnapMode;
}

interface SectionDragState {
  kind: "boundary" | "move";
  handleKey: string;
  leftIdx: number | null;
  rightIdx: number | null;
  moveIdx: number | null;
  origSections: SectionDto[];
  draftSections: SectionDto[];
  startClientX: number;
  startPointerSec: number;
  activeBeat: number;
  activeSec: number;
  activeEndBeat?: number;
  activeEndSec?: number;
  snapMode: "bar" | "beat";
  activated: boolean;
}

interface SectionContextMenuState {
  clientX: number;
  clientY: number;
  clickSec: number;
  targetSecIdx: number | null;
  insertPlan: SectionInsertPlan | null;
}

interface LoopCardContextMenuState {
  loopId: string;
  slotIdx: number;
  clientX: number;
  clientY: number;
}

const SECTION_MOVE_ACTIVATION_PX = 4;

const CANVAS_HEIGHT = 222;
const CANVAS_HEADER_H = 24;
const LANE_HEIGHT = (CANVAS_HEIGHT - CANVAS_HEADER_H) / STEM_TYPES.length;
const MIN_ZOOM = 1;
const MAX_ZOOM = 32;
const ZOOM_PRESETS = [1, 2, 4, 8, 16, 32] as const;
const HI_RES_WAVEFORM_BINS = 16384;
const PREP_CARD_WAVEFORM_BINS = 384;
const CENTER_PLAYHEAD_STORAGE_KEY = "mashedup.prepCenterPlayhead";
const SELECTION_SNAP_STORAGE_KEY = "mashedup.prepSelectionSnap";

function getBeatTimeSec(beatTimes: number[], beatIdx: number, fallbackBpm = 120): number {
  if (beatTimes.length === 0) {
    return beatIdx * (60 / Math.max(40, fallbackBpm));
  }
  if (beatIdx < beatTimes.length) {
    return beatTimes[Math.max(0, beatIdx)];
  }
  const last = beatTimes[beatTimes.length - 1];
  const step =
    beatTimes.length >= 2
      ? (last - beatTimes[0]) / Math.max(1, beatTimes.length - 1)
      : 60 / Math.max(40, fallbackBpm);
  return last + (beatIdx - (beatTimes.length - 1)) * step;
}

/**
 * Resolve a sample's playback & timeline bounds in seconds (matching `audio-engine`'s `LoopWarper`):
 * - `startSec` / `endSec` are the core looping region bounds (incorporating legacy `pickup_ms` when `intro_beats === 0`)
 * - `introStartSec` / `outroEndSec` include any explicit Intro/Outro wings
 */
function getLoopTimeBounds(
  loop: Pick<
    LoopDto,
    "start_beat" | "end_beat" | "pickup_ms" | "start_sec" | "end_sec" | "intro_beats" | "outro_beats"
  >,
  beatTimes: number[],
  durationSec: number,
  fallbackBpm = 120,
  override?: {
    startBeat: number;
    endBeat: number;
    startSec?: number | null;
    endSec?: number | null;
    introBeats?: number | null;
    outroBeats?: number | null;
  } | null
): {
  startSec: number;
  endSec: number;
  introStartSec: number;
  outroEndSec: number;
  introBeats: number;
  outroBeats: number;
  isFreeTime: boolean;
} {
  const introBeats = Math.max(
    0,
    Number.isFinite(override?.introBeats ?? loop.intro_beats)
      ? (override?.introBeats ?? loop.intro_beats ?? 0)
      : 0
  );
  const outroBeats = Math.max(
    0,
    Number.isFinite(override?.outroBeats ?? loop.outro_beats)
      ? (override?.outroBeats ?? loop.outro_beats ?? 0)
      : 0
  );
  const pickupSec = introBeats > 1e-4 ? 0 : Math.max(0, (loop.pickup_ms ?? 0) / 1000);
  const overrideStartSec = override?.startSec;
  const overrideEndSec = override?.endSec;
  const hasOverrideExactBounds =
    override != null &&
    typeof overrideStartSec === "number" &&
    Number.isFinite(overrideStartSec) &&
    typeof overrideEndSec === "number" &&
    Number.isFinite(overrideEndSec) &&
    overrideEndSec > overrideStartSec;
  const hasLoopFreeBounds =
    !override &&
    typeof loop.start_sec === "number" &&
    Number.isFinite(loop.start_sec) &&
    typeof loop.end_sec === "number" &&
    Number.isFinite(loop.end_sec) &&
    loop.end_sec > loop.start_sec;
  const hasFreeBounds = hasOverrideExactBounds || hasLoopFreeBounds;
  const startBeat = override ? override.startBeat : loop.start_beat;
  const endBeat = override ? override.endBeat : loop.end_beat;

  const rawLoopStartSec = hasOverrideExactBounds
    ? Math.max(0, overrideStartSec)
    : hasLoopFreeBounds
      ? Math.max(0, loop.start_sec!)
      : Math.max(0, timeAtBeat(beatTimes, startBeat, fallbackBpm));
  const rawLoopEndSec = hasOverrideExactBounds
    ? overrideEndSec
    : hasLoopFreeBounds
      ? loop.end_sec!
      : timeAtBeat(beatTimes, endBeat, fallbackBpm);

  let rawIntroStartSec: number;
  let rawOutroEndSec: number;
  if (hasFreeBounds) {
    if (beatTimes.length >= 2) {
      const sBeatPos = beatAtTime(beatTimes, rawLoopStartSec, fallbackBpm);
      const eBeatPos = beatAtTime(beatTimes, rawLoopEndSec, fallbackBpm);
      rawIntroStartSec =
        introBeats > 1e-4
          ? Math.max(0, timeAtBeat(beatTimes, sBeatPos - introBeats, fallbackBpm))
          : Math.max(0, rawLoopStartSec - pickupSec);
      rawOutroEndSec =
        outroBeats > 1e-4
          ? timeAtBeat(beatTimes, eBeatPos + outroBeats, fallbackBpm)
          : rawLoopEndSec;
    } else {
      const beatDur = 60 / Math.max(30, fallbackBpm);
      rawIntroStartSec =
        introBeats > 1e-4
          ? Math.max(0, rawLoopStartSec - introBeats * beatDur)
          : Math.max(0, rawLoopStartSec - pickupSec);
      rawOutroEndSec =
        outroBeats > 1e-4 ? rawLoopEndSec + outroBeats * beatDur : rawLoopEndSec;
    }
  } else {
    rawIntroStartSec =
      introBeats > 1e-4
        ? Math.max(0, timeAtBeat(beatTimes, startBeat - introBeats, fallbackBpm))
        : Math.max(0, rawLoopStartSec - pickupSec);
    rawOutroEndSec =
      outroBeats > 1e-4
        ? timeAtBeat(beatTimes, endBeat + outroBeats, fallbackBpm)
        : rawLoopEndSec;
  }

  const maxDur = Math.max(durationSec, rawLoopEndSec, rawOutroEndSec);
  const startSec = Math.max(
    0,
    Math.min(maxDur, introBeats > 1e-4 ? rawLoopStartSec : Math.max(0, rawLoopStartSec - pickupSec))
  );
  const endSec = Math.min(maxDur, Math.max(startSec + 0.01, rawLoopEndSec));
  const introStartSec = Math.max(0, Math.min(startSec, rawIntroStartSec));
  const outroEndSec = Math.min(maxDur, Math.max(endSec, rawOutroEndSec));
  return {
    startSec,
    endSec,
    introStartSec,
    outroEndSec,
    introBeats,
    outroBeats,
    isFreeTime: hasFreeBounds,
  };
}

/**
 * Snap an Intro or Outro wing drag timestamp and return the non-negative wing beat length.
 * Uses at least 1/2-beat granularity when snap is 1 beat so 1/2-beat vocal/drum intros feel effortless.
 */
function computeWingBeatsFromSec(
  kind: "intro" | "outro",
  pointerSec: number,
  anchorSec: number,
  anchorBeatPos: number,
  beatTimes: readonly number[],
  downbeatIndices: readonly number[],
  durationSec: number,
  fallbackBpm: number,
  activeSnap: SelectionSnapMode
): { beats: number; effectiveSnap: SelectionSnapMode } {
  const effectiveSnap: SelectionSnapMode =
    activeSnap === "off" || beatTimes.length < 2
      ? "off"
      : activeSnap === "1/4"
        ? "1/4"
        : activeSnap === "bar"
          ? "1"
          : "1/2";

  const clampedPointer = Math.max(0, Math.min(durationSec, pointerSec));
  if (kind === "intro") {
    if (clampedPointer >= anchorSec - 0.015) {
      return { beats: 0, effectiveSnap };
    }
    const snapped = snapTimeToBeatgrid(
      clampedPointer,
      beatTimes,
      downbeatIndices,
      durationSec,
      effectiveSnap
    );
    if (snapped.sec >= anchorSec - 0.01) {
      return { beats: 0, effectiveSnap };
    }
    const snappedBeatPos =
      snapped.beatPos !== null ? snapped.beatPos : beatAtTime(beatTimes, snapped.sec, fallbackBpm);
    let beats = Math.max(0, anchorBeatPos - snappedBeatPos);
    if (effectiveSnap !== "off") {
      const q = Math.round(beats * 4) / 4;
      if (Math.abs(beats - q) < 0.015) beats = q;
    }
    beats = Math.min(32, Number(beats.toFixed(4)));
    return { beats: beats < 0.04 ? 0 : beats, effectiveSnap };
  }

  if (clampedPointer <= anchorSec + 0.015) {
    return { beats: 0, effectiveSnap };
  }
  const snapped = snapTimeToBeatgrid(
    clampedPointer,
    beatTimes,
    downbeatIndices,
    durationSec,
    effectiveSnap
  );
  if (snapped.sec <= anchorSec + 0.01) {
    return { beats: 0, effectiveSnap };
  }
  const snappedBeatPos =
    snapped.beatPos !== null ? snapped.beatPos : beatAtTime(beatTimes, snapped.sec, fallbackBpm);
  let beats = Math.max(0, snappedBeatPos - anchorBeatPos);
  if (effectiveSnap !== "off") {
    const q = Math.round(beats * 4) / 4;
    if (Math.abs(beats - q) < 0.015) beats = q;
  }
  beats = Math.min(32, Number(beats.toFixed(4)));
  return { beats: beats < 0.04 ? 0 : beats, effectiveSnap };
}

function readInitialCenterPlayhead(): boolean {
  try {
    return window.localStorage.getItem(CENTER_PLAYHEAD_STORAGE_KEY) === "true";
  } catch {
    return false;
  }
}

function readInitialSelectionSnap(): SelectionSnapMode {
  try {
    const raw = window.localStorage.getItem(SELECTION_SNAP_STORAGE_KEY);
    return isSelectionSnapMode(raw) ? raw : "1";
  } catch {
    return "1";
  }
}

function clampZoom(z: number): number {
  if (!Number.isFinite(z)) return MIN_ZOOM;
  return Math.max(MIN_ZOOM, Math.min(MAX_ZOOM, z));
}

function clampViewStart(
  startSec: number,
  zoom: number,
  durSec: number,
  allowCenterOverscroll = false
): number {
  if (zoom <= 1.0001 || durSec <= 0) return 0;
  const visDur = durSec / zoom;
  const minStart = allowCenterOverscroll ? -visDur * 0.5 : 0;
  const maxStart = allowCenterOverscroll
    ? durSec - visDur * 0.5
    : Math.max(0, durSec - visDur);
  const safe = Number.isFinite(startSec) ? startSec : 0;
  return Math.max(minStart, Math.min(maxStart, safe));
}

function computeHandleLayout(
  sSec: number,
  eSec: number,
  vStart: number,
  vDur: number,
  width: number,
  activeEdge: SelectionEdgeKind | null
) {
  const leftPx = ((sSec - vStart) / vDur) * width;
  const rightPx = ((eSec - vStart) / vDur) * width;
  const widthPx = Math.max(2, rightPx - leftPx);
  const innerReach = Math.min(8, Math.floor(widthPx / 2));
  const outerReach = 10;

  const showLeftHandle =
    activeEdge === "start" || (leftPx >= -outerReach && leftPx <= width + outerReach);
  const showRightHandle =
    activeEdge === "end" || (rightPx >= -outerReach && rightPx <= width + outerReach);

  const leftHitStart = Math.max(0, Math.min(width - 10, leftPx - outerReach));
  const leftHitEnd = Math.min(width, Math.max(leftHitStart + 10, leftPx + innerReach));
  const leftHandleW = Math.max(10, leftHitEnd - leftHitStart);

  const rightHitEnd = Math.max(10, Math.min(width, rightPx + outerReach));
  const rightHitStart = Math.max(
    showLeftHandle ? leftHitEnd : 0,
    Math.min(rightPx - innerReach, rightHitEnd - 10)
  );
  const rightHandleW = Math.max(10, rightHitEnd - rightHitStart);

  return {
    leftPx,
    rightPx,
    showLeftHandle,
    showRightHandle,
    leftHitStart,
    leftHandleW,
    leftVisualOffset: Math.max(1, Math.min(leftHandleW - 1, leftPx - leftHitStart)),
    rightHitStart,
    rightHandleW,
    rightVisualOffset: Math.max(1, Math.min(rightHandleW - 1, rightPx - rightHitStart)),
  };
}

function computeWingHandleLayout(
  wingSec: number,
  side: "intro" | "outro",
  anchorPx: number,
  vStart: number,
  vDur: number,
  width: number,
  isActive: boolean
) {
  const px = ((wingSec - vStart) / vDur) * width;
  const outerReach = 10;
  const show = isActive || (px >= -outerReach && px <= width + outerReach);
  const spanPx = Math.max(2, Math.abs(anchorPx - px));
  const innerReach = Math.min(6, Math.floor(spanPx / 2));
  let hitStart: number;
  let hitEnd: number;
  if (side === "intro") {
    hitStart = Math.max(0, Math.min(width - 10, px - outerReach));
    hitEnd = Math.min(width, Math.max(hitStart + 10, px + innerReach));
  } else {
    hitEnd = Math.max(10, Math.min(width, px + outerReach));
    hitStart = Math.max(0, Math.min(px - innerReach, hitEnd - 10));
  }
  const handleW = Math.max(10, hitEnd - hitStart);
  return {
    px,
    show,
    hitStart,
    handleW,
    visualOffset: Math.max(1, Math.min(handleW - 1, px - hitStart)),
  };
}

function formatZoomLabel(zoom: number): string {
  if (Math.abs(zoom - 1) < 0.01) return "1x";
  const roundedInt = Math.round(zoom);
  if (Math.abs(zoom - roundedInt) < 0.05) return `${roundedInt}x`;
  return `${zoom.toFixed(1)}x`;
}

interface WebKitGestureEvent extends UIEvent {
  scale: number;
  clientX: number;
  clientY: number;
}

const MAX_PREP_SLOTS = 16;

interface SlotDragState {
  sourceSlot: number;
  loopId: string;
  targetSlot: number | null;
  isSwap: boolean;
  isDelete: boolean;
  pointerX: number;
  pointerY: number;
}

const SLOT_DRAG_ACTIVATION_PX = 5;

const STEM_SORT_RANK: Record<StemType, number> = {
  drums: 0,
  instrumental: 1,
  vocals: 2,
};

function resolveLoopAccent(lp: LoopDto): {
  activeStems: StemType[];
  primaryStem: StemType;
  color: string;
  bg: string;
  border: string;
} {
  const activeStems = canonicalizeActiveStems(lp.stem_type, lp.active_stems);
  const primaryStem = activeStems[0] ?? lp.stem_type;
  const accent = resolveSampleAccentColor(primaryStem, lp.color);
  return {
    activeStems,
    primaryStem,
    ...accent,
  };
}

interface PrepSlotLayout {
  visibleSlotCount: number;
  visibleSlots: (LoopDto | null)[];
  slotByLoopId: Map<string, number>;
  loopBySlot: Map<number, LoopDto>;
  occupiedCount: number;
  firstEmptySlot: number | null;
}

function buildPrepSlotLayout(loops: LoopDto[]): PrepSlotLayout {
  const loopBySlot = new Map<number, LoopDto>();
  const slotByLoopId = new Map<string, number>();
  const unassigned: LoopDto[] = [];

  for (const lp of loops) {
    if (
      typeof lp.prep_slot === "number" &&
      Number.isInteger(lp.prep_slot) &&
      lp.prep_slot >= 0 &&
      !loopBySlot.has(lp.prep_slot)
    ) {
      loopBySlot.set(lp.prep_slot, lp);
      slotByLoopId.set(lp.id, lp.prep_slot);
    } else {
      unassigned.push(lp);
    }
  }

  unassigned.sort((a, b) => {
    const stemDiff =
      (STEM_SORT_RANK[normalizeStemType(a.stem_type)] ?? 9) -
      (STEM_SORT_RANK[normalizeStemType(b.stem_type)] ?? 9);
    if (stemDiff !== 0) return stemDiff;
    if (a.slot_order !== b.slot_order) return a.slot_order - b.slot_order;
    return a.id.localeCompare(b.id);
  });

  let cursor = 0;
  for (const lp of unassigned) {
    while (loopBySlot.has(cursor)) cursor++;
    loopBySlot.set(cursor, lp);
    slotByLoopId.set(lp.id, cursor);
    cursor++;
  }

  let highestOccupied = -1;
  for (const slotIdx of loopBySlot.keys()) {
    if (slotIdx > highestOccupied) highestOccupied = slotIdx;
  }

  const visibleSlotCount =
    highestOccupied >= MAX_PREP_SLOTS
      ? Math.ceil((highestOccupied + 1) / 4) * 4
      : MAX_PREP_SLOTS;

  const visibleSlots: (LoopDto | null)[] = Array.from(
    { length: visibleSlotCount },
    (_, idx) => loopBySlot.get(idx) ?? null
  );

  let firstEmptySlot: number | null = null;
  for (let i = 0; i < MAX_PREP_SLOTS; i++) {
    if (!loopBySlot.has(i)) {
      firstEmptySlot = i;
      break;
    }
  }

  return {
    visibleSlotCount,
    visibleSlots,
    slotByLoopId,
    loopBySlot,
    occupiedCount: loopBySlot.size,
    firstEmptySlot,
  };
}

function positionPrepGhost(el: HTMLDivElement | null, clientX: number, clientY: number) {
  if (!el) return;
  const vw = typeof window !== "undefined" ? window.innerWidth : 1200;
  const vh = typeof window !== "undefined" ? window.innerHeight : 800;
  const x = Math.min(clientX + 14, Math.max(8, vw - 248));
  const y = Math.min(clientY + 14, Math.max(8, vh - 110));
  el.style.transform = `translate3d(${x}px, ${y}px, 0)`;
}

function findScrollableAncestor(el: HTMLElement | null): HTMLElement | null {
  let cur = el?.parentElement ?? null;
  while (cur) {
    const style = window.getComputedStyle(cur);
    if (
      (style.overflowY === "auto" || style.overflowY === "scroll") &&
      cur.scrollHeight > cur.clientHeight + 1
    ) {
      return cur;
    }
    cur = cur.parentElement;
  }
  return null;
}

const PrepTrackArtwork: React.FC<{
  artworkKey: string | null | undefined;
  title: string;
  size?: "sm" | "md";
}> = React.memo(({ artworkKey, title, size = "md" }) => {
  const [failed, setFailed] = useState(false);
  const src = !failed ? artworkUrl(artworkKey) : null;

  useEffect(() => {
    setFailed(false);
  }, [artworkKey]);

  const sizeClass =
    size === "sm"
      ? "size-7 rounded-[6px] shadow-[0_1px_4px_rgba(0,0,0,0.4),0_0_0_1px_rgba(255,255,255,0.14)]"
      : "size-[34px] rounded-[7px] shadow-[0_2px_6px_rgba(0,0,0,0.45),0_0_0_1px_rgba(255,255,255,0.16)]";

  if (!src) {
    return (
      <div
        className={cn(
          sizeClass,
          "flex shrink-0 items-center justify-center bg-gradient-to-br from-[#1d2638] to-[#101622] text-[#93a1b8] select-none"
        )}
        aria-hidden="true"
      >
        <Music2 className={size === "sm" ? "size-3.5" : "size-4"} />
      </div>
    );
  }

  return (
    <img
      src={src}
      alt={title}
      draggable={false}
      loading="lazy"
      decoding="async"
      onError={() => setFailed(true)}
      className={cn(sizeClass, "shrink-0 bg-[#101622] object-cover select-none")}
    />
  );
});

export const PrepEditorView: React.FC<PrepEditorViewProps> = React.memo(
  ({
    isActive = true,
    tracks,
    samplePacks = [],
    ingestJobs,
    selectedTrackId,
    masterBpm,
    cuePreviewLoopId,
    cuePreviewExiting = false,
    trackPreviewTrackId,
    trackPreviewPlaying,
    trackPreviewDurationSec,
    prepareProgress = null,
    targetSlot = null,
    onSelectTrack,
    onUpgradeStems,
    onBackToLibrary,
    onEditSample,
    onSampleLoadedToTargetSlot,
    onRefreshLibrary,
    onNotify,
  }) => {
    const { analyzed: analyzedTracks, toBeAnalyzed: toBeAnalyzedTracks } = useMemo(
      () => partitionTracksByAnalysis(tracks),
      [tracks]
    );
    const [analyzedOnly, setAnalyzedOnly] = useState(false);
    const [trackPickerOpen, setTrackPickerOpen] = useState(false);
    const [trackPickerQuery, setTrackPickerQuery] = useState("");

    const defaultTrack = analyzedTracks[0] ?? tracks[0];
    const activeTrackId = selectedTrackId ?? defaultTrack?.id ?? null;
    const activeTrackSummary = tracks.find((t) => t.id === activeTrackId) ?? null;

    const [detail, setDetail] = useState<TrackDetailDto | null>(() =>
      activeTrackId ? detailCache.get(activeTrackId) ?? null : null
    );
    const [waveforms, setWaveforms] = useState<StemWaveformsDto | null>(() =>
      activeTrackId ? waveformCache.get(activeTrackId) ?? null : null
    );
    const [exactLoopWaveforms, setExactLoopWaveforms] = useState<
      Record<string, LoopWaveformDataDto>
    >({});
    const [loopWaveformRefreshNonce, setLoopWaveformRefreshNonce] = useState(0);
    const invalidateTrackLoopWaveforms = useCallback((trackId: string) => {
      const prefix = `${trackId}|`;
      for (const k of Array.from(loopWaveformCache.keys())) {
        if (k.startsWith(prefix)) loopWaveformCache.delete(k);
      }
      setLoopWaveformRefreshNonce((n) => n + 1);
    }, []);
    const [loadingWaveforms, setLoadingWaveforms] = useState(false);
    const [waveformError, setWaveformError] = useState<string | null>(null);
    const [selectedLoopId, setSelectedLoopId] = useState<string | null>(() => {
      const cached = activeTrackId ? detailCache.get(activeTrackId) : null;
      return cached?.loops[0]?.id ?? null;
    });
    const [activeStems, setActiveStems] = useState<StemType[]>(() => {
      const cached = activeTrackId ? detailCache.get(activeTrackId) : null;
      const firstLoop = cached?.loops[0] ?? null;
      return firstLoop
        ? canonicalizeActiveStems(firstLoop.stem_type, firstLoop.active_stems)
        : [...STEM_TYPES];
    });
    const [labelDraft, setLabelDraft] = useState("");
    const [pendingAuditionId, setPendingAuditionId] = useState<string | null>(null);
    const [pendingTrackPlay, setPendingTrackPlay] = useState(false);
    const [localPlayheadSec, setLocalPlayheadSec] = useState(0);
    const [scrubSec, setScrubSec] = useState<number | null>(null);
    const [canvasWidth, setCanvasWidth] = useState(1000);
    const [zoomLevel, setZoomLevel] = useState(1);
    const [viewStartSec, setViewStartSec] = useState(0);
    const [centerPlayhead, setCenterPlayhead] = useState<boolean>(readInitialCenterPlayhead);
    const [gridNudgeBadgeMs, setGridNudgeBadgeMs] = useState<number | null>(null);
    const [syncingDjay, setSyncingDjay] = useState(false);
    const [reselectingAi, setReselectingAi] = useState(false);
    const [edgeDrag, setEdgeDrag] = useState<LoopEdgeDragState | null>(null);
    const [sectionDrag, setSectionDrag] = useState<SectionDragState | null>(null);
    const [sectionContextMenu, setSectionContextMenu] = useState<SectionContextMenuState | null>(
      null
    );
    const [loopCardContextMenu, setLoopCardContextMenu] =
      useState<LoopCardContextMenuState | null>(null);
    const [creatingSlotIdx, setCreatingSlotIdx] = useState<number | null>(null);
    const [slotDrag, setSlotDrag] = useState<SlotDragState | null>(null);
    const prepSlotGhostRef = useRef<HTMLDivElement | null>(null);
    const cleanupSlotDragRef = useRef<(() => void) | null>(null);
    const lastSlotDragEndAtRef = useRef(0);
    const handleDeleteLoopRef = useRef<((targetLoop: LoopDto) => Promise<void>) | null>(null);

    // Drag-to-select timeframe draft for creating a new sample (Loop or One-Shot)
    const [draftRange, setDraftRange] = useState<DraftRange | null>(null);
    const draftRangeRef = useRef<DraftRange | null>(null);
    draftRangeRef.current = draftRange;
    const [draftEdgeDrag, setDraftEdgeDrag] = useState<DraftEdgeDragState | null>(null);
    const draftEdgeDragRef = useRef<DraftEdgeDragState | null>(null);
    const lastAutoDraftNameRef = useRef<string>("");
    const [draftName, setDraftName] = useState("");
    const [draftPlayMode, setDraftPlayMode] = useState<SamplePlayMode>("loop");
    const [selectionSnap, setSelectionSnap] = useState<SelectionSnapMode>(readInitialSelectionSnap);
    const selectionSnapRef = useRef<SelectionSnapMode>(selectionSnap);
    selectionSnapRef.current = selectionSnap;
    const lastSnappedModeRef = useRef<Exclude<SelectionSnapMode, "off">>(
      selectionSnap === "off" ? "1" : selectionSnap
    );
    const setSelectionSnapPersisted = useCallback((next: SelectionSnapMode) => {
      selectionSnapRef.current = next;
      if (next !== "off") {
        lastSnappedModeRef.current = next;
      }
      setSelectionSnap(next);
      try {
        window.localStorage.setItem(SELECTION_SNAP_STORAGE_KEY, next);
      } catch {
        // Ignore storage errors
      }
    }, []);
    const isFreeTimeSnap = selectionSnap === "off";
    const [draftKeySync, setDraftKeySync] = useState(true);
    const [draftQuantizeOneshot, setDraftQuantizeOneshot] = useState(true);
    const [draftWarpEnabled, setDraftWarpEnabled] = useState(true);
    const [creatingSample, setCreatingSample] = useState(false);
    const rangeDragRef = useRef<{
      anchorClientX: number;
      anchorSec: number;
      activated: boolean;
    } | null>(null);
    const lastReadyStemsCountRef = useRef(0);

    const canvasRef = useRef<HTMLCanvasElement | null>(null);
    const staticLayerRef = useRef<{
      canvas: HTMLCanvasElement;
      waveforms: StemWaveformsDto;
      width: number;
      dpr: number;
      zoomLevel: number;
      viewStartSec: number;
      trackDurationSec: number;
      activeStemsKey: string;
    } | null>(null);
    const waveformWrapRef = useRef<HTMLDivElement | null>(null);
    const trackPlayheadRef = useRef<HTMLDivElement | null>(null);
    const loopPlayheadRef = useRef<HTMLDivElement | null>(null);
    const hoverMarkerRef = useRef<HTMLDivElement | null>(null);
    const hoverLabelRef = useRef<HTMLDivElement | null>(null);
    const minimapTrackRef = useRef<HTMLDivElement | null>(null);
    const minimapPlayheadRef = useRef<HTMLDivElement | null>(null);
    const minimapThumbRef = useRef<HTMLDivElement | null>(null);
    const minimapStartLabelRef = useRef<HTMLSpanElement | null>(null);
    const minimapEndLabelRef = useRef<HTMLSpanElement | null>(null);
    const leftHandleRef = useRef<HTMLDivElement | null>(null);
    const rightHandleRef = useRef<HTMLDivElement | null>(null);
    const introHandleRef = useRef<HTMLDivElement | null>(null);
    const outroHandleRef = useRef<HTMLDivElement | null>(null);
    const draftOverlayRef = useRef<HTMLDivElement | null>(null);
    const draftIntroOverlayRef = useRef<HTMLDivElement | null>(null);
    const draftOutroOverlayRef = useRef<HTMLDivElement | null>(null);
    const draftLeftHandleRef = useRef<HTMLDivElement | null>(null);
    const draftRightHandleRef = useRef<HTMLDivElement | null>(null);
    const draftIntroHandleRef = useRef<HTMLDivElement | null>(null);
    const draftOutroHandleRef = useRef<HTMLDivElement | null>(null);
    const sectionOverlayRef = useRef<HTMLDivElement | null>(null);
    const timeReadoutRef = useRef<HTMLSpanElement | null>(null);
    const beatReadoutRef = useRef<HTMLSpanElement | null>(null);
    const sectionReadoutRef = useRef<HTMLSpanElement | null>(null);
    const renderTimelineRef = useRef<((vStart: number, skipStaticCache?: boolean) => void) | null>(
      null
    );
    const selectionBoundsRef = useRef<{
      sSec: number;
      eSec: number;
      introStartSec: number;
      outroEndSec: number;
      hasIntro: boolean;
      hasOutro: boolean;
      activeEdge: SelectionEdgeKind | null;
    } | null>(null);
    const draftBoundsRef = useRef<{
      sSec: number;
      eSec: number;
      introStartSec: number;
      outroEndSec: number;
      hasIntro: boolean;
      hasOutro: boolean;
      activeEdge: SelectionEdgeKind | null;
    } | null>(null);

    const detailReqRef = useRef(0);
    const waveformReqRef = useRef(0);
    const auditionReqRef = useRef(0);
    const trackReqRef = useRef(0);
    const isActiveRef = useRef(isActive);
    const prevActiveTrackIdRef = useRef<string | null>(activeTrackId);
    const labelSaveTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
    const detailRef = useRef<TrackDetailDto | null>(detail);
    detailRef.current = detail;
    const cuePreviewLoopIdRef = useRef<string | null>(cuePreviewLoopId);
    cuePreviewLoopIdRef.current = cuePreviewLoopId;
    const cuePreviewExitingRef = useRef<boolean>(cuePreviewExiting);
    cuePreviewExitingRef.current = cuePreviewExiting;
    const beatgridSaveTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
    const gridBadgeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
    const gridNudgeAccumRef = useRef(0);
    const nudgeRepeatDelayRef = useRef<ReturnType<typeof setTimeout> | null>(null);
    const nudgeRepeatIntervalRef = useRef<ReturnType<typeof setInterval> | null>(null);
    const pendingBeatgridRef = useRef<{
      trackId: string;
      beatTimes: number[];
      downbeatIndices: number[];
      sections: SectionDto[];
      affectsAudio: boolean;
    } | null>(null);
    const beatgridSaveChainRef = useRef<Promise<void>>(Promise.resolve());
    const beatgridReqGenRef = useRef(0);
    const lastPlaybackModeRef = useRef<"track" | "loop">("track");
    const isScrubbingRef = useRef(false);
    const edgeDragRef = useRef<LoopEdgeDragState | null>(null);
    const sectionDragRef = useRef<SectionDragState | null>(null);
    const minimapDragRef = useRef<{ offsetSec: number } | null>(null);
    const lastSeekSentAtRef = useRef(0);
    const seekGuardUntilRef = useRef(0);
    const loopSeekGuardUntilRef = useRef(0);
    const trackAnchorRef = useRef<{ sec: number; atMs: number }>({ sec: 0, atMs: 0 });
    const loopAnchorRef = useRef<{ sec: number; atMs: number }>({ sec: 0, atMs: 0 });
    const lastTrackSecRef = useRef(0);
    const lastLoopSecRef = useRef(0);
    const zoomLevelRef = useRef(1);
    const viewStartRef = useRef(0);
    const trackDurationRef = useRef(1);
    const canvasWidthRef = useRef(1000);
    canvasWidthRef.current = canvasWidth;
    const centerPlayheadRef = useRef(centerPlayhead);
    centerPlayheadRef.current = centerPlayhead;
    const activeAuditionLoopRef = useRef<LoopDto | null>(null);
    const lastPointerClientXRef = useRef<number | null>(null);
    const gestureActiveRef = useRef(false);
    const hiResRequestedTracksRef = useRef<Set<string>>(new Set());
    const trackPreviewTrackIdRef = useRef(trackPreviewTrackId);
    trackPreviewTrackIdRef.current = trackPreviewTrackId;
    const activeStemsRef = useRef<StemType[]>(activeStems);
    activeStemsRef.current = activeStems;
    const activeStemsKey = activeStems.join(",");

    const activeJob = activeTrackSummary
      ? [...ingestJobs].reverse().find((j) => j.file_path === activeTrackSummary.file_path) ?? null
      : null;

    const trackDurationSec = Math.max(
      waveforms?.duration_sec ?? 0,
      detail?.track.duration_sec ?? 0,
      trackPreviewTrackId === detail?.track.id ? trackPreviewDurationSec : 0,
      1
    );
    const visibleDurationSec = trackDurationSec / zoomLevel;
    const clampedViewStartSec = clampViewStart(
      viewStartRef.current,
      zoomLevel,
      trackDurationSec,
      centerPlayhead
    );
    trackDurationRef.current = trackDurationSec;
    zoomLevelRef.current = zoomLevel;
    viewStartRef.current = clampedViewStartSec;
    void viewStartSec;

    const setCenterPlayheadPersisted = useCallback((next: boolean) => {
      centerPlayheadRef.current = next;
      setCenterPlayhead(next);
      try {
        window.localStorage.setItem(CENTER_PLAYHEAD_STORAGE_KEY, String(next));
      } catch {
        // Ignore storage errors
      }
    }, []);

    const setViewport = useCallback(
      (rawZoom: number, rawStartSec: number, allowOverscroll?: boolean) => {
        const dur = trackDurationRef.current;
        const clampedZ = clampZoom(rawZoom);
        const normalizedZ = clampedZ < 1.005 ? 1 : clampedZ;
        const overscroll = allowOverscroll ?? centerPlayheadRef.current;
        const clampedS = clampViewStart(rawStartSec, normalizedZ, dur, overscroll);
        zoomLevelRef.current = normalizedZ;
        viewStartRef.current = clampedS;
        setZoomLevel(normalizedZ);
        setViewStartSec(clampedS);
      },
      []
    );

    const handleToggleCenterPlayhead = useCallback(
      (pressed: boolean) => {
        setCenterPlayheadPersisted(pressed);
        const z = zoomLevelRef.current;
        if (z <= 1.005) return;
        if (pressed) {
          const activeSec = activeAuditionLoopRef.current
            ? lastLoopSecRef.current
            : lastTrackSecRef.current;
          const vDur = trackDurationRef.current / z;
          setViewport(z, activeSec - vDur * 0.5, true);
        } else {
          setViewport(z, viewStartRef.current, false);
        }
      },
      [setCenterPlayheadPersisted, setViewport]
    );

    const zoomAroundFraction = useCallback(
      (rawNextZoom: number, anchorFrac: number, anchorSecOverride?: number) => {
        const dur = trackDurationRef.current;
        const curZoom = zoomLevelRef.current;
        const curStart = viewStartRef.current;
        const nextZoom = clampZoom(rawNextZoom);
        const normalizedZoom = nextZoom < 1.005 ? 1 : nextZoom;
        const nextVisibleDur = dur / normalizedZoom;
        if (centerPlayheadRef.current && normalizedZoom > 1.005) {
          const activeSec = activeAuditionLoopRef.current
            ? lastLoopSecRef.current
            : lastTrackSecRef.current;
          setViewport(normalizedZoom, activeSec - nextVisibleDur * 0.5, true);
          return;
        }
        const clampedFrac = Math.max(0, Math.min(1, anchorFrac));
        const anchorSec =
          anchorSecOverride !== undefined
            ? anchorSecOverride
            : curStart + clampedFrac * (dur / curZoom);
        const nextStart = anchorSec - clampedFrac * nextVisibleDur;
        setViewport(normalizedZoom, nextStart, false);
      },
      [setViewport]
    );

    const positionSelectionHandlesDom = useCallback((vStart: number) => {
      const bounds = selectionBoundsRef.current;
      const leftEl = leftHandleRef.current;
      const rightEl = rightHandleRef.current;
      const introEl = introHandleRef.current;
      const outroEl = outroHandleRef.current;
      if (!bounds || (!leftEl && !rightEl && !introEl && !outroEl)) return;
      const dur = trackDurationRef.current;
      const vDur = dur / zoomLevelRef.current;
      const width = canvasRef.current?.clientWidth || canvasWidthRef.current || 1000;
      const layout = computeHandleLayout(
        bounds.sSec,
        bounds.eSec,
        vStart,
        vDur,
        width,
        bounds.activeEdge
      );
      if (leftEl) {
        leftEl.style.display = layout.showLeftHandle ? "" : "none";
        leftEl.style.left = `${layout.leftHitStart}px`;
        leftEl.style.width = `${layout.leftHandleW}px`;
        leftEl.style.setProperty("--handle-offset", `${layout.leftVisualOffset}px`);
      }
      if (rightEl) {
        rightEl.style.display = layout.showRightHandle ? "" : "none";
        rightEl.style.left = `${layout.rightHitStart}px`;
        rightEl.style.width = `${layout.rightHandleW}px`;
        rightEl.style.setProperty("--handle-offset", `${layout.rightVisualOffset}px`);
      }
      if (introEl && bounds.hasIntro) {
        const w = computeWingHandleLayout(
          bounds.introStartSec,
          "intro",
          layout.leftPx,
          vStart,
          vDur,
          width,
          bounds.activeEdge === "intro"
        );
        introEl.style.display = w.show ? "" : "none";
        introEl.style.left = `${w.hitStart}px`;
        introEl.style.width = `${w.handleW}px`;
        introEl.style.setProperty("--handle-offset", `${w.visualOffset}px`);
      }
      if (outroEl && bounds.hasOutro) {
        const w = computeWingHandleLayout(
          bounds.outroEndSec,
          "outro",
          layout.rightPx,
          vStart,
          vDur,
          width,
          bounds.activeEdge === "outro"
        );
        outroEl.style.display = w.show ? "" : "none";
        outroEl.style.left = `${w.hitStart}px`;
        outroEl.style.width = `${w.handleW}px`;
        outroEl.style.setProperty("--handle-offset", `${w.visualOffset}px`);
      }
    }, []);

    const positionDraftHandlesDom = useCallback((vStart: number) => {
      const bounds = draftBoundsRef.current;
      const boxEl = draftOverlayRef.current;
      const introBoxEl = draftIntroOverlayRef.current;
      const outroBoxEl = draftOutroOverlayRef.current;
      const leftEl = draftLeftHandleRef.current;
      const rightEl = draftRightHandleRef.current;
      const introEl = draftIntroHandleRef.current;
      const outroEl = draftOutroHandleRef.current;
      if (!bounds || (!boxEl && !leftEl && !rightEl)) return;
      const dur = trackDurationRef.current;
      const vDur = dur / zoomLevelRef.current;
      const width = canvasRef.current?.clientWidth || canvasWidthRef.current || 1000;
      const layout = computeHandleLayout(
        bounds.sSec,
        bounds.eSec,
        vStart,
        vDur,
        width,
        bounds.activeEdge
      );
      if (boxEl) {
        const clampedL = Math.max(0, layout.leftPx);
        const clampedR = Math.min(width, layout.rightPx);
        if (clampedR <= clampedL) {
          boxEl.style.display = "none";
        } else {
          boxEl.style.display = "";
          boxEl.style.left = `${clampedL}px`;
          boxEl.style.width = `${Math.max(2, clampedR - clampedL)}px`;
        }
      }
      if (introBoxEl && bounds.hasIntro) {
        const introPx = ((bounds.introStartSec - vStart) / vDur) * width;
        const cL = Math.max(0, introPx);
        const cR = Math.min(width, layout.leftPx);
        if (cR <= cL) {
          introBoxEl.style.display = "none";
        } else {
          introBoxEl.style.display = "";
          introBoxEl.style.left = `${cL}px`;
          introBoxEl.style.width = `${Math.max(2, cR - cL)}px`;
        }
      }
      if (outroBoxEl && bounds.hasOutro) {
        const outroPx = ((bounds.outroEndSec - vStart) / vDur) * width;
        const cL = Math.max(0, layout.rightPx);
        const cR = Math.min(width, outroPx);
        if (cR <= cL) {
          outroBoxEl.style.display = "none";
        } else {
          outroBoxEl.style.display = "";
          outroBoxEl.style.left = `${cL}px`;
          outroBoxEl.style.width = `${Math.max(2, cR - cL)}px`;
        }
      }
      if (leftEl) {
        leftEl.style.display = layout.showLeftHandle ? "" : "none";
        leftEl.style.left = `${layout.leftHitStart}px`;
        leftEl.style.width = `${layout.leftHandleW}px`;
        leftEl.style.setProperty("--handle-offset", `${layout.leftVisualOffset}px`);
      }
      if (rightEl) {
        rightEl.style.display = layout.showRightHandle ? "" : "none";
        rightEl.style.left = `${layout.rightHitStart}px`;
        rightEl.style.width = `${layout.rightHandleW}px`;
        rightEl.style.setProperty("--handle-offset", `${layout.rightVisualOffset}px`);
      }
      if (introEl && bounds.hasIntro) {
        const w = computeWingHandleLayout(
          bounds.introStartSec,
          "intro",
          layout.leftPx,
          vStart,
          vDur,
          width,
          bounds.activeEdge === "intro"
        );
        introEl.style.display = w.show ? "" : "none";
        introEl.style.left = `${w.hitStart}px`;
        introEl.style.width = `${w.handleW}px`;
        introEl.style.setProperty("--handle-offset", `${w.visualOffset}px`);
      }
      if (outroEl && bounds.hasOutro) {
        const w = computeWingHandleLayout(
          bounds.outroEndSec,
          "outro",
          layout.rightPx,
          vStart,
          vDur,
          width,
          bounds.activeEdge === "outro"
        );
        outroEl.style.display = w.show ? "" : "none";
        outroEl.style.left = `${w.hitStart}px`;
        outroEl.style.width = `${w.handleW}px`;
        outroEl.style.setProperty("--handle-offset", `${w.visualOffset}px`);
      }
    }, []);

    const positionSectionHandlesDom = useCallback((vStart: number) => {
      const overlay = sectionOverlayRef.current;
      if (!overlay) return;
      const dur = trackDurationRef.current;
      const vDur = dur / zoomLevelRef.current;
      const width = canvasRef.current?.clientWidth || canvasWidthRef.current || 1000;
      if (vDur <= 0 || width <= 0) return;

      overlay.querySelectorAll<HTMLElement>("[data-section-bar]").forEach((el) => {
        const sSec = Number(el.dataset.startSec);
        const eSec = Number(el.dataset.endSec);
        if (!Number.isFinite(sSec) || !Number.isFinite(eSec)) return;
        const rawX0 = ((sSec - vStart) / vDur) * width;
        const rawX1 = ((eSec - vStart) / vDur) * width;
        if (rawX1 <= 0 || rawX0 >= width) {
          el.style.display = "none";
        } else {
          const drawX0 = Math.max(0, rawX0);
          const drawX1 = Math.min(width, rawX1);
          el.style.display = "";
          el.style.left = `${drawX0}px`;
          el.style.width = `${Math.max(1, drawX1 - drawX0)}px`;
        }
      });

      overlay.querySelectorAll<HTMLElement>("[data-section-boundary]").forEach((el) => {
        const bSec = Number(el.dataset.boundarySec);
        if (!Number.isFinite(bSec)) return;
        const x = ((bSec - vStart) / vDur) * width;
        if (x < -10 || x > width + 10) {
          el.style.display = "none";
        } else {
          const hitW = Number(el.dataset.hitWidth) || 14;
          const left = Math.max(0, Math.min(width - hitW, x - hitW / 2));
          el.style.display = "";
          el.style.left = `${left}px`;
          el.style.width = `${hitW}px`;
          el.style.setProperty("--handle-offset", `${Math.max(0, Math.min(hitW, x - left))}px`);
        }
      });
    }, []);

    const applyScrollViewportDom = useCallback(
      (rawStartSec: number) => {
        const dur = trackDurationRef.current;
        const z = zoomLevelRef.current;
        if (z <= 1.005 || dur <= 0) return;
        const nextStart = clampViewStart(rawStartSec, z, dur, centerPlayheadRef.current);
        if (Math.abs(nextStart - viewStartRef.current) < 1e-6) return;
        viewStartRef.current = nextStart;
        renderTimelineRef.current?.(nextStart, true);

        const vDur = dur / z;
        if (minimapThumbRef.current) {
          minimapThumbRef.current.style.left = `${(nextStart / dur) * 100}%`;
          minimapThumbRef.current.style.width = `${(vDur / dur) * 100}%`;
        }
        if (minimapStartLabelRef.current) {
          minimapStartLabelRef.current.textContent = formatTrackTime(Math.max(0, nextStart), true);
        }
        if (minimapEndLabelRef.current) {
          minimapEndLabelRef.current.textContent = formatTrackTime(
            Math.min(dur, Math.max(0, nextStart + vDur)),
            true
          );
        }
        positionSelectionHandlesDom(nextStart);
        positionDraftHandlesDom(nextStart);
        positionSectionHandlesDom(nextStart);
      },
      [positionSelectionHandlesDom, positionDraftHandlesDom, positionSectionHandlesDom]
    );

    const positionPlayheadEl = useCallback((el: HTMLDivElement | null, sec: number) => {
      if (!el) return;
      const dur = trackDurationRef.current;
      const z = zoomLevelRef.current;
      const vStart = viewStartRef.current;
      const vDur = dur / z;
      const pct = ((sec - vStart) / vDur) * 100;
      if (pct < -2 || pct > 102) {
        el.style.display = "none";
      } else {
        el.style.display = "block";
        el.style.left = `${pct}%`;
      }
    }, []);

    const isTrackLoadedForActive = Boolean(detail && trackPreviewTrackId === detail.track.id);
    const isTrackPlaying = isTrackLoadedForActive && trackPreviewPlaying;

    const selectedLoop = useMemo(
      () => detail?.loops.find((l) => l.id === selectedLoopId) ?? null,
      [detail, selectedLoopId]
    );

    const prepSlotLayout = useMemo(
      () => buildPrepSlotLayout(detail?.loops ?? []),
      [detail?.loops]
    );
    const prepSlotLayoutRef = useRef<PrepSlotLayout>(prepSlotLayout);
    prepSlotLayoutRef.current = prepSlotLayout;

    const selectedLoopSlotIdx = selectedLoop
      ? (prepSlotLayout.slotByLoopId.get(selectedLoop.id) ?? selectedLoop.slot_order)
      : null;
    const selectedLoopAccent = useMemo(
      () => (selectedLoop ? resolveLoopAccent(selectedLoop) : null),
      [selectedLoop]
    );

    const activeAuditionLoop = useMemo(
      () =>
        detail && cuePreviewLoopId
          ? detail.loops.find((l) => l.id === cuePreviewLoopId) ?? null
          : null,
      [detail, cuePreviewLoopId]
    );
    activeAuditionLoopRef.current = activeAuditionLoop;

    // Fetch exact beat-aligned PCM waveforms per loop from Rust so Prep loop cards match the
    // real audio & Sample Bank 1:1 (avoiding whole-track coarse bin smear across beat markers).
    const readyStemsCount = waveforms?.ready_stems?.length ?? STEM_TYPES.length;
    const loopWaveformSig = useMemo(() => {
      if (!activeTrackId || !detail || detail.track.id !== activeTrackId || detail.loops.length === 0) {
        return null;
      }
      return buildLoopWaveformSignature(
        activeTrackId,
        detail.beat_times,
        detail.loops,
        readyStemsCount
      );
    }, [activeTrackId, detail, readyStemsCount]);

    useEffect(() => {
      if (!activeTrackId || !loopWaveformSig) {
        setExactLoopWaveforms({});
        return;
      }
      const cached = loopWaveformCache.get(loopWaveformSig);
      if (cached) {
        setExactLoopWaveforms(cached);
        return;
      }
      let cancelled = false;
      api
        .getTrackLoopWaveforms(activeTrackId, PREP_CARD_WAVEFORM_BINS)
        .then((next) => {
          if (cancelled) return;
          cacheSetBounded(loopWaveformCache, loopWaveformSig, next, 24);
          setExactLoopWaveforms(next);
        })
        .catch(() => {});
      return () => {
        cancelled = true;
      };
    }, [activeTrackId, loopWaveformSig, loopWaveformRefreshNonce]);

    // Precompute compact waveform envelopes & time bounds for every Prep loop card
    const loopCardVisuals = useMemo(() => {
      const map = new Map<string, LoopCardVisual>();
      if (!detail) return map;
      const fallbackBpm = detail.track.avg_bpm ?? 120;
      for (const lp of detail.loops) {
        map.set(
          lp.id,
          extractLoopCardVisual(
            waveforms,
            detail.beat_times,
            trackDurationSec,
            lp,
            fallbackBpm,
            PREP_CARD_WAVEFORM_BINS,
            exactLoopWaveforms[lp.id]
          )
        );
      }
      return map;
    }, [detail, waveforms, trackDurationSec, exactLoopWaveforms]);

    // Sync local label input draft & waveform stem checkboxes whenever the selected loop changes
    const selectedLoopActiveStemsKey = selectedLoop
      ? canonicalizeActiveStems(selectedLoop.stem_type, selectedLoop.active_stems).join(",")
      : "";
    useEffect(() => {
      setLabelDraft(selectedLoop?.label ?? "");
      edgeDragRef.current = null;
      setEdgeDrag(null);
      if (selectedLoop) {
        const nextStems = canonicalizeActiveStems(
          selectedLoop.stem_type,
          selectedLoop.active_stems
        );
        setActiveStems(nextStems);
        if (isTrackLoadedForActive) {
          void api.setTrackPreviewStems(nextStems).catch(() => {});
        }
      } else {
        const all = [...STEM_TYPES];
        setActiveStems(all);
        if (isTrackLoadedForActive) {
          void api.setTrackPreviewStems(all).catch(() => {});
        }
      }
    }, [selectedLoop?.id, selectedLoopActiveStemsKey, isTrackLoadedForActive]);

    // Fetch SQLite track detail ONLY (never touches or clears waveforms!)
    const refreshDetailOnly = useCallback(
      async (id: string) => {
        const reqId = ++detailReqRef.current;
        try {
          const d = await api.getTrackDetail(id);
          if (detailReqRef.current !== reqId) return null;
          detailRef.current = d;
          cacheSetBounded(detailCache, id, d);
          setDetail(d);
          setSelectedLoopId((prev) =>
            d.loops.some((l) => l.id === prev) ? prev : d.loops[0]?.id ?? null
          );
          return d;
        } catch (e) {
          if (detailReqRef.current === reqId) {
            onNotify(`Failed to load track details: ${String(e)}`);
          }
          return null;
        }
      },
      [onNotify]
    );

    // Load detail + waveforms ONLY when activeTrackId or analysis_status/stems_dir changes
    // (NEVER triggered by loop edits, Add+, Delete, Reorder, or label typing!)
    const activeStatus = activeTrackSummary?.analysis_status ?? null;
    const activeStemsDir = activeTrackSummary?.stems_dir ?? null;

    useEffect(() => {
      if (!activeTrackId) return;

      // 1. Instant frame-0 hydration from client cache if available
      const cachedDetail = detailCache.get(activeTrackId);
      if (cachedDetail) {
        detailRef.current = cachedDetail;
        setDetail(cachedDetail);
        setSelectedLoopId((prev) =>
          cachedDetail.loops.some((l) => l.id === prev) ? prev : cachedDetail.loops[0]?.id ?? null
        );
      }
      gridNudgeAccumRef.current = 0;
      setGridNudgeBadgeMs(null);

      // 2. Refresh latest SQLite detail in background (fast < 1ms async)
      void refreshDetailOnly(activeTrackId);

      // 3. Load waveforms (instant from client cache or SQLite cache; returns full-mix fallback while stems separate!)
      const wfReqId = ++waveformReqRef.current;
      setWaveformError(null);
      lastReadyStemsCountRef.current = 0;

      const cachedWf = waveformCache.get(activeTrackId);
      const cachedAllReady =
        cachedWf && (!cachedWf.ready_stems || cachedWf.ready_stems.length >= STEM_TYPES.length);
      if (cachedAllReady && activeStatus === "ready" && Boolean(activeStemsDir)) {
        setWaveforms(cachedWf);
        setLoadingWaveforms(false);
        // Quietly warm the 3 stems into Rust's AudioBufferCache so sample clicks are 0ms instant!
        void api.prefetchTrackStems(activeTrackId).catch(() => {});
        return;
      }

      if (!cachedWf) {
        setWaveforms(null);
        setLoadingWaveforms(true);
      }
      api
        .getTrackWaveforms(activeTrackId, 720)
        .then((wf) => {
          if (waveformReqRef.current !== wfReqId) return;
          if (!wf.ready_stems || wf.ready_stems.length >= STEM_TYPES.length) {
            cacheSetBounded(waveformCache, activeTrackId, wf);
          }
          lastReadyStemsCountRef.current = wf.ready_stems?.length ?? STEM_TYPES.length;
          setWaveforms(wf);
          setLoadingWaveforms(false);
        })
        .catch((e) => {
          if (waveformReqRef.current !== wfReqId) return;
          setWaveformError(String(e));
          setLoadingWaveforms(false);
        });
    }, [activeTrackId, activeStatus, activeStemsDir, refreshDetailOnly]);

    // Live streaming stem separation updates: refresh metadata when BPM/Key arrives,
    // and re-fetch waveforms as each individual stem FLAC lands on disk!
    useEffect(() => {
      if (!activeTrackId || !prepareProgress || prepareProgress.track_id !== activeTrackId) {
        return;
      }
      if (prepareProgress.stage === "meta" || prepareProgress.done) {
        void refreshDetailOnly(activeTrackId);
      }
      const readyCount = prepareProgress.ready_stems?.length ?? 0;
      if (readyCount > lastReadyStemsCountRef.current || prepareProgress.done) {
        lastReadyStemsCountRef.current = readyCount;
        waveformCache.delete(activeTrackId);
        hiResRequestedTracksRef.current.delete(activeTrackId);
        const wfReqId = ++waveformReqRef.current;
        api
          .getTrackWaveforms(activeTrackId, 720)
          .then((wf) => {
            if (waveformReqRef.current !== wfReqId) return;
            if (!wf.ready_stems || wf.ready_stems.length >= STEM_TYPES.length) {
              cacheSetBounded(waveformCache, activeTrackId, wf);
              void api.prefetchTrackStems(activeTrackId).catch(() => {});
            }
            setWaveforms(wf);
            setLoadingWaveforms(false);
          })
          .catch(() => {});
      }
    }, [activeTrackId, prepareProgress, refreshDetailOnly]);

    // Reset local playhead, zoom viewport, draft range, and stop previous track/loop preview when switching tracks
    useEffect(() => {
      const prevTrackId = prevActiveTrackIdRef.current;
      prevActiveTrackIdRef.current = activeTrackId;
      const switchedTracks = Boolean(prevTrackId && activeTrackId && prevTrackId !== activeTrackId);

      setLocalPlayheadSec(0);
      setScrubSec(null);
      setDraftRange(null);
      setDraftName("");
      lastAutoDraftNameRef.current = "";
      draftEdgeDragRef.current = null;
      setDraftEdgeDrag(null);
      rangeDragRef.current = null;
      sectionDragRef.current = null;
      setSectionDrag(null);
      setSectionContextMenu(null);
      setLoopCardContextMenu(null);
      setViewport(1, 0);
      lastTrackSecRef.current = 0;
      lastLoopSecRef.current = 0;
      if (hoverMarkerRef.current) hoverMarkerRef.current.style.display = "none";
      setPendingTrackPlay(false);
      trackReqRef.current += 1;
      lastPlaybackModeRef.current = "track";
      trackAnchorRef.current = { sec: 0, atMs: performance.now() };
      liveMeters.setTrackPlayheadPosition(0);
      if (
        switchedTracks ||
        (activeTrackId &&
          trackPreviewTrackIdRef.current &&
          trackPreviewTrackIdRef.current !== activeTrackId)
      ) {
        void api.stopTrackPreview().catch(() => {});
      }
      if (switchedTracks) {
        auditionReqRef.current += 1;
        setPendingAuditionId(null);
        void api.stopCuePreview().catch(() => {});
      }
    }, [activeTrackId, setViewport]);

    // Lazily upgrade to high-resolution waveform peaks once the user zooms in
    useEffect(() => {
      if (!activeTrackId || !waveforms || zoomLevel <= 1.25) return;
      if (waveforms.drums.length >= HI_RES_WAVEFORM_BINS) return;
      if (hiResRequestedTracksRef.current.has(activeTrackId)) return;
      hiResRequestedTracksRef.current.add(activeTrackId);

      const wfReqId = waveformReqRef.current;
      const targetTrackId = activeTrackId;
      api
        .getTrackWaveforms(targetTrackId, HI_RES_WAVEFORM_BINS)
        .then((hiWf) => {
          if (waveformReqRef.current !== wfReqId) return;
          cacheSetBounded(waveformCache, targetTrackId, hiWf);
          setWaveforms(hiWf);
        })
        .catch(() => {});
    }, [activeTrackId, waveforms, zoomLevel]);

    // Native pinch-to-zoom (macOS WKWebView gesture*, trackpad ctrl/meta+wheel, 2-finger touch)
    // and horizontal panning (two-finger swipe / Shift+wheel) on the timeline viewport
    const hasTimeline = Boolean(detail && waveforms);
    useEffect(() => {
      const el = waveformWrapRef.current;
      if (!el || !hasTimeline) return;

      let gestureStartZoom = 1;
      let gestureAnchorFrac = 0.5;
      let gestureAnchorSec = 0;

      let touchPinch: {
        startDist: number;
        startZoom: number;
        anchorSec: number;
      } | null = null;

      const getFractionFromClientX = (clientX: number | null | undefined): number => {
        const rect = el.getBoundingClientRect();
        if (rect.width <= 0) return 0.5;
        const x =
          typeof clientX === "number" && Number.isFinite(clientX) && clientX > 0
            ? clientX
            : lastPointerClientXRef.current;
        if (x === null) return 0.5;
        return Math.max(0, Math.min(1, (x - rect.left) / rect.width));
      };

      const onWheel = (e: WheelEvent) => {
        if (e.ctrlKey || e.metaKey) {
          e.preventDefault();
          if (gestureActiveRef.current) return;
          const rawDelta =
            e.deltaMode === 1
              ? e.deltaY * 16
              : e.deltaMode === 2
                ? e.deltaY * 120
                : e.deltaY;
          const clampedDelta = Math.max(-120, Math.min(120, rawDelta));
          const factor = Math.exp(-clampedDelta * 0.012);
          const anchorFrac = getFractionFromClientX(e.clientX);
          zoomAroundFraction(zoomLevelRef.current * factor, anchorFrac);
          return;
        }

        if (zoomLevelRef.current <= 1.005) return;
        let deltaPx = 0;
        if (Math.abs(e.deltaX) > 0.1) {
          deltaPx = e.deltaX;
        } else if (e.shiftKey && Math.abs(e.deltaY) > 0.1) {
          deltaPx = e.deltaY;
        } else {
          return;
        }

        e.preventDefault();
        const rect = el.getBoundingClientRect();
        if (rect.width <= 0) return;
        const visibleDur = trackDurationRef.current / zoomLevelRef.current;
        const deltaSec = (deltaPx / rect.width) * visibleDur;
        if (centerPlayheadRef.current) {
          setCenterPlayheadPersisted(false);
        }
        setViewport(zoomLevelRef.current, viewStartRef.current + deltaSec, false);
      };

      const onGestureStart = (raw: Event) => {
        const e = raw as WebKitGestureEvent;
        e.preventDefault();
        gestureActiveRef.current = true;
        gestureStartZoom = zoomLevelRef.current;
        gestureAnchorFrac = getFractionFromClientX(e.clientX);
        gestureAnchorSec =
          viewStartRef.current +
          gestureAnchorFrac * (trackDurationRef.current / gestureStartZoom);
      };

      const onGestureChange = (raw: Event) => {
        const e = raw as WebKitGestureEvent;
        e.preventDefault();
        if (!gestureActiveRef.current) return;
        if (!Number.isFinite(e.scale) || e.scale <= 0) return;
        zoomAroundFraction(gestureStartZoom * e.scale, gestureAnchorFrac, gestureAnchorSec);
      };

      const onGestureEnd = (raw: Event) => {
        raw.preventDefault();
        gestureActiveRef.current = false;
      };

      const onTouchStart = (e: TouchEvent) => {
        if (e.touches.length !== 2) {
          touchPinch = null;
          return;
        }
        e.preventDefault();
        isScrubbingRef.current = false;
        setScrubSec(null);
        const t0 = e.touches[0];
        const t1 = e.touches[1];
        const dist = Math.hypot(t1.clientX - t0.clientX, t1.clientY - t0.clientY);
        if (dist <= 1) return;
        const midFrac = getFractionFromClientX((t0.clientX + t1.clientX) * 0.5);
        const startZoom = zoomLevelRef.current;
        const anchorSec =
          viewStartRef.current + midFrac * (trackDurationRef.current / startZoom);
        touchPinch = { startDist: dist, startZoom, anchorSec };
      };

      const onTouchMove = (e: TouchEvent) => {
        if (e.touches.length !== 2 || !touchPinch) return;
        e.preventDefault();
        const t0 = e.touches[0];
        const t1 = e.touches[1];
        const dist = Math.hypot(t1.clientX - t0.clientX, t1.clientY - t0.clientY);
        if (dist <= 1) return;
        const midFrac = getFractionFromClientX((t0.clientX + t1.clientX) * 0.5);
        const scale = dist / touchPinch.startDist;
        zoomAroundFraction(touchPinch.startZoom * scale, midFrac, touchPinch.anchorSec);
      };

      const onTouchEnd = (e: TouchEvent) => {
        if (e.touches.length < 2) {
          touchPinch = null;
        }
      };

      el.addEventListener("wheel", onWheel, { passive: false });
      el.addEventListener("gesturestart", onGestureStart, { passive: false });
      el.addEventListener("gesturechange", onGestureChange, { passive: false });
      el.addEventListener("gestureend", onGestureEnd, { passive: false });
      el.addEventListener("touchstart", onTouchStart, { passive: false });
      el.addEventListener("touchmove", onTouchMove, { passive: false });
      el.addEventListener("touchend", onTouchEnd);
      el.addEventListener("touchcancel", onTouchEnd);

      return () => {
        el.removeEventListener("wheel", onWheel);
        el.removeEventListener("gesturestart", onGestureStart);
        el.removeEventListener("gesturechange", onGestureChange);
        el.removeEventListener("gestureend", onGestureEnd);
        el.removeEventListener("touchstart", onTouchStart);
        el.removeEventListener("touchmove", onTouchMove);
        el.removeEventListener("touchend", onTouchEnd);
        el.removeEventListener("touchcancel", onTouchEnd);
      };
    }, [hasTimeline, setViewport, zoomAroundFraction, setCenterPlayheadPersisted]);

    // Flush any pending timers / beatgrid edit when unmounting the Prep Editor view
    useEffect(() => {
      return () => {
        if (labelSaveTimerRef.current) clearTimeout(labelSaveTimerRef.current);
        if (beatgridSaveTimerRef.current) clearTimeout(beatgridSaveTimerRef.current);
        if (gridBadgeTimerRef.current) clearTimeout(gridBadgeTimerRef.current);
        if (nudgeRepeatDelayRef.current) clearTimeout(nudgeRepeatDelayRef.current);
        if (nudgeRepeatIntervalRef.current) clearInterval(nudgeRepeatIntervalRef.current);
        const pending = pendingBeatgridRef.current;
        if (pending) {
          pendingBeatgridRef.current = null;
          void api
            .updateBeatgrid(pending.trackId, pending.beatTimes, pending.downbeatIndices, {
              sections: pending.sections,
            })
            .catch(() => {});
        }
      };
    }, []);

    // Stop all Prep sounds (whole-track preview & sample loop audition) whenever leaving Prep
    // via unmount (Back to Library / Cancel / Save & Load) or switching away to another tab.
    useEffect(() => {
      isActiveRef.current = isActive;
      if (!isActive) return;
      return () => {
        isActiveRef.current = false;
        trackReqRef.current += 1;
        auditionReqRef.current += 1;
        setPendingTrackPlay(false);
        setPendingAuditionId(null);
        void api.stopTrackPreview().catch(() => {});
        void api.stopCuePreview().catch(() => {});
      };
    }, [isActive]);

    // Refresh track detail when returning to Prep (e.g., after editing a sample on the Sample Edit Page)
    const wasActiveRef = useRef(isActive);
    useEffect(() => {
      if (isActive && !wasActiveRef.current && activeTrackId) {
        void refreshDetailOnly(activeTrackId);
      }
      wasActiveRef.current = isActive;
    }, [isActive, activeTrackId, refreshDetailOnly]);

    // Keep canvas width crisp across window resizes
    useEffect(() => {
      const el = waveformWrapRef.current;
      if (!el || typeof ResizeObserver === "undefined") return;
      const updateWidth = () => {
        const w = el.clientWidth;
        if (w > 0) setCanvasWidth(w);
      };
      updateWidth();
      const obs = new ResizeObserver(updateWidth);
      obs.observe(el);
      return () => obs.disconnect();
    }, [Boolean(waveforms)]);

    // Helper: paint direct DOM time/beat/section readouts without triggering React re-renders!
    const paintReadoutDom = useCallback(
      (sec: number) => {
        if (timeReadoutRef.current) {
          timeReadoutRef.current.textContent = formatTrackTime(sec, true);
        }
        if (detail) {
          const bIdx = findBeatIndexAtTime(detail.beat_times, sec);
          if (beatReadoutRef.current) {
            beatReadoutRef.current.textContent = bIdx >= 0 ? `b${bIdx}` : "";
          }
          if (sectionReadoutRef.current) {
            const sectionsSource = sectionDragRef.current?.activated
              ? sectionDragRef.current.draftSections
              : detail.sections;
            const displayLabels = formatSectionDisplayLabels(sectionsSource);
            const activeSecIdx = sectionsSource.findIndex((s) => {
              const { startSec: sSec, endSec: eSec } = getSectionTimeBounds(
                s,
                detail.beat_times,
                trackDurationSec
              );
              return sec >= sSec && sec <= eSec;
            });
            if (activeSecIdx >= 0) {
              const activeSecObj = sectionsSource[activeSecIdx];
              sectionReadoutRef.current.textContent = (
                displayLabels[activeSecIdx] ?? activeSecObj.label
              ).toUpperCase();
              sectionReadoutRef.current.style.background =
                SECTION_COLORS[activeSecObj.label.toLowerCase()] ?? "#334155";
              sectionReadoutRef.current.style.display = "inline-flex";
            } else {
              sectionReadoutRef.current.style.display = "none";
            }
          }
        }
      },
      [detail, trackDurationSec]
    );

    // Keep DOM playheads aligned immediately whenever zoom or pan changes (without re-subscribing rAF)
    useEffect(() => {
      positionPlayheadEl(trackPlayheadRef.current, lastTrackSecRef.current);
      if (activeAuditionLoop) {
        positionPlayheadEl(loopPlayheadRef.current, lastLoopSecRef.current);
      }
      if (minimapPlayheadRef.current) {
        const refSec = activeAuditionLoop ? lastLoopSecRef.current : lastTrackSecRef.current;
        minimapPlayheadRef.current.style.left = `${Math.max(
          0,
          Math.min(100, (refSec / trackDurationSec) * 100)
        )}%`;
      }
    }, [zoomLevel, viewStartSec, trackDurationSec, activeAuditionLoop, positionPlayheadEl]);

    // Subscribe to zero-render liveMeters playhead stream + smooth 60fps rAF interpolation
    useEffect(() => {
      const applyTrackPosition = (sec: number) => {
        lastTrackSecRef.current = sec;
        positionPlayheadEl(trackPlayheadRef.current, sec);
        if (!activeAuditionLoop) {
          if (minimapPlayheadRef.current) {
            minimapPlayheadRef.current.style.left = `${Math.max(
              0,
              Math.min(100, (sec / trackDurationRef.current) * 100)
            )}%`;
          }
          paintReadoutDom(sec);
        }
      };

      const applyLoopPosition = (sec: number) => {
        lastLoopSecRef.current = sec;
        positionPlayheadEl(loopPlayheadRef.current, sec);
        if (activeAuditionLoop) {
          if (minimapPlayheadRef.current) {
            minimapPlayheadRef.current.style.left = `${Math.max(
              0,
              Math.min(100, (sec / trackDurationRef.current) * 100)
            )}%`;
          }
          paintReadoutDom(sec);
        }
      };

      const snap = liveMeters.getPlayheadSnapshot();
      if (isTrackLoadedForActive) {
        trackAnchorRef.current = { sec: snap.track_preview_position_sec, atMs: snap.atMs || performance.now() };
      }
      if (activeAuditionLoop) {
        const nowInit = performance.now();
        const fallbackBpm = detail?.track.avg_bpm ?? 120;
        const { introStartSec: initStart, outroEndSec: initEnd } = getLoopTimeBounds(
          activeAuditionLoop,
          detail?.beat_times ?? [],
          trackDurationSec,
          fallbackBpm
        );
        const snapInBounds =
          snap.cue_preview_position_sec >= initStart - 0.15 &&
          snap.cue_preview_position_sec <= initEnd + 0.15;
        if (nowInit >= loopSeekGuardUntilRef.current && snapInBounds) {
          loopAnchorRef.current = {
            sec: snap.cue_preview_position_sec,
            atMs: snap.atMs || nowInit,
          };
        } else if (
          loopAnchorRef.current.sec < initStart - 0.15 ||
          loopAnchorRef.current.sec > initEnd + 0.15
        ) {
          loopAnchorRef.current = { sec: initStart, atMs: nowInit };
        }
      }

      const initialTrackPos =
        scrubSec ?? (isTrackLoadedForActive ? snap.track_preview_position_sec : localPlayheadSec);
      applyTrackPosition(initialTrackPos);
      if (activeAuditionLoop) {
        applyLoopPosition(loopAnchorRef.current.sec);
      }

      const unsub = liveMeters.subscribePlayhead((next) => {
        if (isTrackLoadedForActive && performance.now() >= seekGuardUntilRef.current) {
          trackAnchorRef.current = { sec: next.track_preview_position_sec, atMs: next.atMs };
          if (!isScrubbingRef.current && !isTrackPlaying) {
            if (centerPlayheadRef.current && zoomLevelRef.current > 1.005 && !activeAuditionLoopRef.current) {
              const vDur = trackDurationRef.current / zoomLevelRef.current;
              applyScrollViewportDom(next.track_preview_position_sec - vDur * 0.5);
            }
            applyTrackPosition(next.track_preview_position_sec);
          }
        }
        if (activeAuditionLoop && performance.now() >= loopSeekGuardUntilRef.current) {
          loopAnchorRef.current = { sec: next.cue_preview_position_sec, atMs: next.atMs };
        }
      });

      if ((!isTrackPlaying || scrubSec !== null) && !activeAuditionLoop) {
        return unsub;
      }

      let rafId = 0;
      const tick = () => {
        const now = performance.now();
        if (isTrackPlaying && scrubSec === null) {
          const dt = Math.min(0.12, Math.max(0, (now - trackAnchorRef.current.atMs) / 1000));
          const pred = Math.min(trackDurationSec, trackAnchorRef.current.sec + dt);
          if (zoomLevelRef.current > 1.005) {
            const vDur = trackDurationSec / zoomLevelRef.current;
            if (
              centerPlayheadRef.current &&
              !edgeDragRef.current &&
              !draftEdgeDragRef.current &&
              !sectionDragRef.current
            ) {
              applyScrollViewportDom(pred - vDur * 0.5);
            } else {
              const vStart = viewStartRef.current;
              const vEnd = vStart + vDur;
              const prevSec = lastTrackSecRef.current;
              if (prevSec >= vStart - 0.15 && prevSec <= vEnd + 0.15 && pred > vEnd) {
                setViewport(zoomLevelRef.current, pred - vDur * 0.15, false);
              }
            }
          }
          applyTrackPosition(pred);
        }
        if (activeAuditionLoop && detail) {
          const dt = Math.min(0.12, Math.max(0, (now - loopAnchorRef.current.atMs) / 1000));
          const {
            startSec: loopStart,
            endSec: loopEnd,
            outroEndSec,
          } = getLoopTimeBounds(
            activeAuditionLoop,
            detail.beat_times,
            trackDurationSec,
            detail.track.avg_bpm ?? 120
          );
          const span = Math.max(0.05, loopEnd - loopStart);
          const isOneShot = activeAuditionLoop.play_mode === "one_shot";
          const isExiting = cuePreviewExitingRef.current;
          let pred = loopAnchorRef.current.sec + dt;
          if (isOneShot || isExiting) {
            if (pred > outroEndSec) pred = outroEndSec;
          } else if (pred > loopEnd && loopAnchorRef.current.sec <= loopEnd + 0.05) {
            pred = loopStart + ((pred - loopStart) % span);
          }
          if (
            zoomLevelRef.current > 1.005 &&
            !isTrackPlaying &&
            !edgeDragRef.current &&
            !draftEdgeDragRef.current &&
            !sectionDragRef.current
          ) {
            const vDur = trackDurationSec / zoomLevelRef.current;
            if (centerPlayheadRef.current) {
              applyScrollViewportDom(pred - vDur * 0.5);
            } else {
              const vStart = viewStartRef.current;
              const vEnd = vStart + vDur;
              const prevSec = lastLoopSecRef.current;
              if (prevSec >= vStart - 0.15 && prevSec <= vEnd + 0.15) {
                if (pred > vEnd) {
                  setViewport(zoomLevelRef.current, pred - vDur * 0.15, false);
                } else if (pred < vStart) {
                  setViewport(zoomLevelRef.current, pred - vDur * 0.1, false);
                }
              }
            }
          }
          applyLoopPosition(pred);
        }
        rafId = requestAnimationFrame(tick);
      };
      rafId = requestAnimationFrame(tick);
      return () => {
        unsub();
        cancelAnimationFrame(rafId);
        if (centerPlayheadRef.current && zoomLevelRef.current > 1.005) {
          setViewStartSec(viewStartRef.current);
        }
      };
    }, [
      isTrackLoadedForActive,
      isTrackPlaying,
      scrubSec,
      localPlayheadSec,
      trackDurationSec,
      activeAuditionLoop,
      detail,
      Boolean(waveforms),
      masterBpm,
      paintReadoutDom,
      positionPlayheadEl,
      setViewport,
      applyScrollViewportDom,
    ]);

    const handleReanalyzeTrack = async () => {
      if (!detail) return;
      try {
        await api.enqueueIngest([detail.track.file_path], true);
        onNotify(`Queued "${detail.track.title}" for fresh AI stem separation & loop extraction`);
      } catch (e) {
        onNotify(`Failed to queue re-analysis: ${String(e)}`);
      }
    };

    const playTrack = useCallback(
      async (startSec?: number) => {
        if (!detail || !isActiveRef.current) return;
        const reqId = ++trackReqRef.current;
        auditionReqRef.current += 1;
        setPendingAuditionId(null);
        lastPlaybackModeRef.current = "track";

        const needsDecode = trackPreviewTrackId !== detail.track.id;
        if (needsDecode) {
          setPendingTrackPlay(true);
        }
        const targetSec =
          startSec !== undefined ? startSec : needsDecode ? localPlayheadSec : undefined;
        try {
          await api.playTrackPreview(detail.track.id, targetSec, activeStemsRef.current);
          if (isActiveRef.current && trackReqRef.current !== reqId) {
            void api.pauseTrackPreview().catch(() => {});
          }
        } catch (e) {
          if (isActiveRef.current) {
            onNotify(`Track playback failed: ${String(e)}`);
          }
        } finally {
          if (trackReqRef.current === reqId) {
            setPendingTrackPlay(false);
          }
        }
      },
      [detail, trackPreviewTrackId, localPlayheadSec, onNotify]
    );

    const pauseTrack = useCallback(async () => {
      trackReqRef.current += 1;
      setPendingTrackPlay(false);
      try {
        await api.pauseTrackPreview();
      } catch (e) {
        onNotify(`Failed to pause track: ${String(e)}`);
      }
    }, [onNotify]);

    const toggleTrackPlayback = useCallback(() => {
      if (isTrackPlaying || pendingTrackPlay) {
        void pauseTrack();
      } else {
        void playTrack();
      }
    }, [isTrackPlaying, pendingTrackPlay, pauseTrack, playTrack]);

    const rewindTrack = useCallback(async () => {
      if (!detail) return;
      lastPlaybackModeRef.current = "track";
      const now = performance.now();
      seekGuardUntilRef.current = now + 80;
      liveMeters.setTrackPlayheadPosition(0);
      setLocalPlayheadSec(0);
      trackAnchorRef.current = { sec: 0, atMs: now };
      lastTrackSecRef.current = 0;
      if (zoomLevelRef.current > 1.005) {
        const vDur = trackDurationRef.current / zoomLevelRef.current;
        setViewport(zoomLevelRef.current, centerPlayheadRef.current ? -vDur * 0.5 : 0);
      }
      positionPlayheadEl(trackPlayheadRef.current, 0);
      if (minimapPlayheadRef.current) {
        minimapPlayheadRef.current.style.left = "0%";
      }
      paintReadoutDom(0);
      if (trackPreviewTrackId === detail.track.id) {
        try {
          await api.seekTrackPreview(detail.track.id, 0, activeStemsRef.current);
        } catch (e) {
          onNotify(`Seek failed: ${String(e)}`);
        }
      }
    }, [detail, trackPreviewTrackId, onNotify, paintReadoutDom, positionPlayheadEl, setViewport]);

    const startAudition = useCallback(
      async (loopId: string, startSecOverride?: number) => {
        if (!isActiveRef.current) return;
        const reqId = ++auditionReqRef.current;
        trackReqRef.current += 1;
        setPendingTrackPlay(false);
        lastPlaybackModeRef.current = "loop";
        setPendingAuditionId(loopId);

        const targetLoop = detail?.loops.find((l) => l.id === loopId);
        const loopBounds =
          detail && targetLoop
            ? getLoopTimeBounds(
                targetLoop,
                detail.beat_times,
                trackDurationRef.current,
                detail.track.avg_bpm ?? 120
              )
            : null;
        const startSec = startSecOverride ?? loopBounds?.introStartSec;
        const ensureStartInViewport = (sec: number) => {
          if (zoomLevelRef.current <= 1.005) return;
          const vDur = trackDurationRef.current / zoomLevelRef.current;
          if (centerPlayheadRef.current) {
            setViewport(zoomLevelRef.current, sec - vDur * 0.5, true);
          } else {
            const vStart = viewStartRef.current;
            const vEnd = vStart + vDur;
            if (sec < vStart || sec > vEnd - vDur * 0.1) {
              setViewport(zoomLevelRef.current, sec - vDur * 0.1, false);
            }
          }
        };
        if (startSec !== undefined) {
          const now = performance.now();
          loopSeekGuardUntilRef.current = now + 250;
          liveMeters.setCuePlayheadPosition(startSec);
          loopAnchorRef.current = { sec: startSec, atMs: now };
          lastLoopSecRef.current = startSec;
          ensureStartInViewport(startSec);
          positionPlayheadEl(loopPlayheadRef.current, startSec);
          paintReadoutDom(startSec);
        }

        try {
          await api.startCuePreview(loopId, true, false);
          if (isActiveRef.current && auditionReqRef.current === reqId && startSec !== undefined) {
            const now = performance.now();
            loopSeekGuardUntilRef.current = now + 80;
            liveMeters.setCuePlayheadPosition(startSec);
            loopAnchorRef.current = { sec: startSec, atMs: now };
            lastLoopSecRef.current = startSec;
            ensureStartInViewport(startSec);
            positionPlayheadEl(loopPlayheadRef.current, startSec);
            paintReadoutDom(startSec);
          }
        } catch (e) {
          if (isActiveRef.current) {
            onNotify(`Audition failed: ${String(e)}`);
          }
        } finally {
          if (auditionReqRef.current === reqId) {
            setPendingAuditionId(null);
          }
        }
      },
      [detail, paintReadoutDom, positionPlayheadEl, setViewport, onNotify]
    );

    const stopAudition = useCallback(
      async (allowOutro = false) => {
        const useOutro = allowOutro && !cuePreviewExitingRef.current;
        if (!useOutro) {
          auditionReqRef.current += 1;
          setPendingAuditionId(null);
          if (centerPlayheadRef.current && zoomLevelRef.current > 1.005) {
            const vDur = trackDurationRef.current / zoomLevelRef.current;
            setViewport(zoomLevelRef.current, lastTrackSecRef.current - vDur * 0.5, true);
          }
        }
        try {
          await api.stopCuePreview(useOutro);
        } catch (e) {
          onNotify(`Failed to stop audition: ${String(e)}`);
        }
      },
      [onNotify, setViewport]
    );

    const handleSelectLoop = useCallback(
      (loopId: string) => {
        draftEdgeDragRef.current = null;
        setDraftEdgeDrag(null);
        draftRangeRef.current = null;
        setDraftRange(null);
        setSelectedLoopId(loopId);
        const isCurrentlyPlaying =
          cuePreviewLoopId === loopId || pendingAuditionId === loopId;
        if (isCurrentlyPlaying) {
          const lp = detailRef.current?.loops.find((l) => l.id === loopId);
          const hasOutroLoop =
            Boolean(lp) &&
            (lp?.play_mode ?? "loop") === "loop" &&
            (lp?.outro_beats ?? 0) > 1e-4;
          void stopAudition(hasOutroLoop);
        } else {
          void startAudition(loopId);
        }
      },
      [cuePreviewLoopId, pendingAuditionId, startAudition, stopAudition]
    );

    // Spacebar toggles whole-track play/pause or active loop audition in Prep Editor
    const prepSpaceToggleRef = useRef<(() => void) | null>(null);
    prepSpaceToggleRef.current = detail
      ? () => {
          if (isTrackPlaying || pendingTrackPlay) {
            void pauseTrack();
          } else if (cuePreviewLoopId || pendingAuditionId) {
            const playingLp = activeAuditionLoopRef.current;
            const hasOutroLoop =
              Boolean(playingLp) &&
              (playingLp?.play_mode ?? "loop") === "loop" &&
              (playingLp?.outro_beats ?? 0) > 1e-4;
            void stopAudition(hasOutroLoop);
          } else if (lastPlaybackModeRef.current === "loop" && selectedLoop) {
            void startAudition(selectedLoop.id);
          } else {
            void playTrack();
          }
        }
      : null;

    useEffect(() => {
      if (!isActive) return;
      let spaceHandled = false;

      const onSpaceKeyDown = (e: KeyboardEvent) => {
        if (e.code !== "Space") return;
        if (e.metaKey || e.ctrlKey || e.altKey) return;
        if (!prepSpaceToggleRef.current) return;
        if (isTextEntryTarget(e.target)) return;
        if (sectionContextMenu || loopCardContextMenu || hasOpenOverlay()) return;
        e.preventDefault();
        e.stopPropagation();
        spaceHandled = true;
        if (!e.repeat) {
          prepSpaceToggleRef.current();
        }
      };

      const onSpaceKeyUp = (e: KeyboardEvent) => {
        if (e.code !== "Space" || !spaceHandled) return;
        spaceHandled = false;
        e.preventDefault();
        e.stopPropagation();
      };

      const onBlur = () => {
        spaceHandled = false;
      };

      window.addEventListener("keydown", onSpaceKeyDown, true);
      window.addEventListener("keyup", onSpaceKeyUp, true);
      window.addEventListener("blur", onBlur);
      return () => {
        window.removeEventListener("keydown", onSpaceKeyDown, true);
        window.removeEventListener("keyup", onSpaceKeyUp, true);
        window.removeEventListener("blur", onBlur);
      };
    }, [isActive, sectionContextMenu, loopCardContextMenu]);

    // Backspace/Delete deletes the selected sample (when not typing in a control or menu/dialog);
    // Escape cancels an active loop-edge, draft-edge, or section drag (or clears an active draft selection);
    // Cmd/Ctrl + (=/-/0) zooms the timeline.
    useEffect(() => {
      if (!isActive) return;
      const onKeyDown = (e: KeyboardEvent) => {
        if (
          e.key === "Escape" &&
          (edgeDragRef.current || draftEdgeDragRef.current || sectionDragRef.current)
        ) {
          e.preventDefault();
          if (edgeDragRef.current) {
            edgeDragRef.current = null;
            setEdgeDrag(null);
          }
          if (draftEdgeDragRef.current) {
            draftEdgeDragRef.current = null;
            setDraftEdgeDrag(null);
          }
          if (sectionDragRef.current) {
            sectionDragRef.current = null;
            setSectionDrag(null);
          }
          return;
        }
        if (
          e.key === "Escape" &&
          draftRangeRef.current &&
          !sectionContextMenu &&
          !loopCardContextMenu
        ) {
          e.preventDefault();
          draftRangeRef.current = null;
          setDraftRange(null);
          return;
        }
        const isTypingTarget = isTextEntryTarget(e.target);
        if (
          (e.key === "Backspace" || e.key === "Delete") &&
          !e.repeat &&
          !e.metaKey &&
          !e.ctrlKey &&
          !e.altKey &&
          !isTypingTarget &&
          selectedLoop &&
          detail &&
          !sectionContextMenu &&
          !loopCardContextMenu &&
          !edgeDragRef.current &&
          !draftEdgeDragRef.current &&
          !sectionDragRef.current &&
          !hasOpenOverlay()
        ) {
          e.preventDefault();
          void handleDeleteLoopRef.current?.(selectedLoop);
          return;
        }
        if ((e.metaKey || e.ctrlKey) && detail && waveforms && !isTypingTarget) {
          if (e.key === "=" || e.key === "+") {
            e.preventDefault();
            zoomAroundFraction(zoomLevelRef.current * 1.5, 0.5);
            return;
          }
          if (e.key === "-" || e.key === "_") {
            e.preventDefault();
            zoomAroundFraction(zoomLevelRef.current / 1.5, 0.5);
            return;
          }
          if (e.key === "0") {
            e.preventDefault();
            setViewport(1, 0);
            return;
          }
        }
      };
      window.addEventListener("keydown", onKeyDown);
      return () => window.removeEventListener("keydown", onKeyDown);
    }, [
      isActive,
      detail,
      waveforms,
      selectedLoop,
      zoomAroundFraction,
      setViewport,
      sectionContextMenu,
      loopCardContextMenu,
    ]);

    const clientXToSec = useCallback((clientX: number): number => {
      const el = waveformWrapRef.current;
      if (!el) return 0;
      const rect = el.getBoundingClientRect();
      if (rect.width <= 0) return 0;
      const frac = Math.max(0, Math.min(1, (clientX - rect.left) / rect.width));
      const dur = trackDurationRef.current;
      const visDur = dur / zoomLevelRef.current;
      return Math.max(0, Math.min(dur, viewStartRef.current + frac * visDur));
    }, []);

    const paintHoverDom = (sec: number | null) => {
      const marker = hoverMarkerRef.current;
      if (!marker) return;
      if (
        sec === null ||
        isScrubbingRef.current ||
        edgeDragRef.current ||
        draftEdgeDragRef.current ||
        sectionDragRef.current?.activated ||
        !detail
      ) {
        marker.style.display = "none";
        return;
      }
      const visDur = trackDurationRef.current / zoomLevelRef.current;
      const pct = ((sec - viewStartRef.current) / visDur) * 100;
      if (pct < 0 || pct > 100) {
        marker.style.display = "none";
        return;
      }
      marker.style.display = "block";
      marker.style.left = `${pct}%`;
      const label = hoverLabelRef.current;
      if (label) {
        const bIdx = findBeatIndexAtTime(detail.beat_times, sec);
        label.textContent =
          bIdx >= 0 ? `${formatTrackTime(sec, true)} · b${bIdx}` : formatTrackTime(sec, true);
        if (pct > 86) {
          label.style.transform = "translateX(-100%)";
          label.style.marginLeft = "-4px";
        } else {
          label.style.transform = "none";
          label.style.marginLeft = "4px";
        }
      }
    };

    const seekTrackToSec = (sec: number) => {
      if (!detail) return;
      if (cuePreviewLoopId || pendingAuditionId) {
        void stopAudition();
      }
      const now = performance.now();
      lastPlaybackModeRef.current = "track";
      seekGuardUntilRef.current = now + 100;
      liveMeters.setTrackPlayheadPosition(sec);
      setLocalPlayheadSec(sec);
      trackAnchorRef.current = { sec, atMs: now };
      lastTrackSecRef.current = sec;
      if (centerPlayheadRef.current && zoomLevelRef.current > 1.005) {
        const vDur = trackDurationRef.current / zoomLevelRef.current;
        setViewport(zoomLevelRef.current, sec - vDur * 0.5, true);
      }
      positionPlayheadEl(trackPlayheadRef.current, sec);
      if (minimapPlayheadRef.current) {
        minimapPlayheadRef.current.style.left = `${Math.max(
          0,
          Math.min(100, (sec / trackDurationSec) * 100)
        )}%`;
      }
      paintReadoutDom(sec);
      void api.seekTrackPreview(detail.track.id, sec, activeStemsRef.current).catch((err) => {
        onNotify(`Seek failed: ${String(err)}`);
      });
    };

    const computeDraftRangeFromSecs = useCallback(
      (secA: number, secB: number, forceFreeTime = false): DraftRange | null => {
        if (!detail) return null;
        const effectiveSnap: SelectionSnapMode = forceFreeTime ? "off" : selectionSnapRef.current;
        return computeSnappedRange(
          secA,
          secB,
          detail.beat_times,
          detail.downbeat_indices,
          trackDurationSec,
          effectiveSnap
        );
      },
      [detail, trackDurationSec]
    );

    const buildDefaultDraftName = useCallback((range: DraftRange, forceFreeTime = false): string => {
      const stems = activeStemsRef.current.length > 0 ? activeStemsRef.current : [...STEM_TYPES];
      const useFree =
        forceFreeTime ||
        selectionSnapRef.current === "off" ||
        (detailRef.current?.beat_times.length ?? 0) < 2 ||
        range.startBeatPos === null ||
        range.endBeatPos === null;
      const beatSpan =
        !useFree && range.startBeatPos !== null && range.endBeatPos !== null
          ? range.endBeatPos - range.startBeatPos
          : 0;
      const lenTag =
        useFree || beatSpan <= 0
          ? `${(range.endSec - range.startSec).toFixed(1)}s`
          : formatLoopBarsShort(beatSpan, Math.max(1, Math.round(beatSpan / 4)));
      const stemTag =
        stems.length === STEM_TYPES.length
          ? "Full Mix"
          : stems.length === 1
            ? STEM_META[stems[0]].label
            : formatActiveStemsShort(stems);
      return `${stemTag} · ${lenTag}`;
    }, []);

    const handleWaveformPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
      if (
        !detail ||
        !waveforms ||
        e.button !== 0 ||
        e.ctrlKey ||
        !e.isPrimary ||
        edgeDragRef.current ||
        draftEdgeDragRef.current ||
        sectionDragRef.current
      ) {
        return;
      }
      setSectionContextMenu(null);
      lastPointerClientXRef.current = e.clientX;
      e.currentTarget.setPointerCapture(e.pointerId);
      if (cuePreviewLoopId || pendingAuditionId) {
        void stopAudition();
      }
      const sec = clientXToSec(e.clientX);
      const currentDraft = draftRangeRef.current;
      if (currentDraft && (sec < currentDraft.startSec || sec > currentDraft.endSec)) {
        draftEdgeDragRef.current = null;
        setDraftEdgeDrag(null);
        draftRangeRef.current = null;
        setDraftRange(null);
      }
      rangeDragRef.current = {
        anchorClientX: e.clientX,
        anchorSec: sec,
        activated: false,
      };
      const now = performance.now();
      isScrubbingRef.current = true;
      lastPlaybackModeRef.current = "track";
      seekGuardUntilRef.current = now + 100;
      liveMeters.setTrackPlayheadPosition(sec);
      paintHoverDom(null);
      setScrubSec(sec);
      setLocalPlayheadSec(sec);
      trackAnchorRef.current = { sec, atMs: now };
      lastTrackSecRef.current = sec;
      positionPlayheadEl(trackPlayheadRef.current, sec);
      if (minimapPlayheadRef.current) {
        minimapPlayheadRef.current.style.left = `${Math.max(
          0,
          Math.min(100, (sec / trackDurationSec) * 100)
        )}%`;
      }
      paintReadoutDom(sec);
      if (isTrackLoadedForActive) {
        lastSeekSentAtRef.current = now;
        void api.seekTrackPreview(detail.track.id, sec, activeStemsRef.current).catch(() => {});
      }
    };

    const handleWaveformPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
      if (
        !detail ||
        !waveforms ||
        edgeDragRef.current ||
        draftEdgeDragRef.current ||
        sectionDragRef.current
      ) {
        return;
      }
      lastPointerClientXRef.current = e.clientX;
      const sec = clientXToSec(e.clientX);
      if (!isScrubbingRef.current) {
        paintHoverDom(sec);
        return;
      }

      // Horizontal drag >= 6px sweeps out a timeframe selection for creating a sample!
      const drag = rangeDragRef.current;
      if (drag && (drag.activated || Math.abs(e.clientX - drag.anchorClientX) >= 6)) {
        drag.activated = true;
        if (zoomLevelRef.current > 1.005 && waveformWrapRef.current) {
          const rect = waveformWrapRef.current.getBoundingClientRect();
          if (rect.width > 0) {
            const visDur = trackDurationRef.current / zoomLevelRef.current;
            if (e.clientX < rect.left + 8) {
              if (centerPlayheadRef.current) setCenterPlayheadPersisted(false);
              setViewport(zoomLevelRef.current, viewStartRef.current - visDur * 0.04, false);
            } else if (e.clientX > rect.right - 8) {
              if (centerPlayheadRef.current) setCenterPlayheadPersisted(false);
              setViewport(zoomLevelRef.current, viewStartRef.current + visDur * 0.04, false);
            }
          }
        }
        const liveSec = clientXToSec(e.clientX);
        const range = computeDraftRangeFromSecs(drag.anchorSec, liveSec, e.altKey);
        if (range) {
          draftRangeRef.current = range;
          setDraftRange(range);
        }
        return;
      }

      const now = performance.now();
      seekGuardUntilRef.current = now + 100;
      liveMeters.setTrackPlayheadPosition(sec);
      setScrubSec(sec);
      setLocalPlayheadSec(sec);
      trackAnchorRef.current = { sec, atMs: now };
      lastTrackSecRef.current = sec;
      positionPlayheadEl(trackPlayheadRef.current, sec);
      if (minimapPlayheadRef.current) {
        minimapPlayheadRef.current.style.left = `${Math.max(
          0,
          Math.min(100, (sec / trackDurationSec) * 100)
        )}%`;
      }
      paintReadoutDom(sec);
      if (isTrackLoadedForActive && now - lastSeekSentAtRef.current >= 40) {
        lastSeekSentAtRef.current = now;
        void api.seekTrackPreview(detail.track.id, sec, activeStemsRef.current).catch(() => {});
      }
    };

    const finishScrub = (e: React.PointerEvent<HTMLDivElement>) => {
      if (!isScrubbingRef.current || !detail) return;
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
      const drag = rangeDragRef.current;
      rangeDragRef.current = null;
      isScrubbingRef.current = false;
      setScrubSec(null);

      if (drag?.activated) {
        const endSec = clientXToSec(e.clientX);
        const range = computeDraftRangeFromSecs(drag.anchorSec, endSec, e.altKey);
        if (range) {
          setDraftRange(range);
          const autoName = buildDefaultDraftName(range, e.altKey);
          lastAutoDraftNameRef.current = autoName;
          setDraftName(autoName);
          // Jump playhead to start of the newly selected timeframe
          liveMeters.setTrackPlayheadPosition(range.startSec);
          setLocalPlayheadSec(range.startSec);
          trackAnchorRef.current = { sec: range.startSec, atMs: performance.now() };
          lastTrackSecRef.current = range.startSec;
          positionPlayheadEl(trackPlayheadRef.current, range.startSec);
          paintReadoutDom(range.startSec);
          void api
            .seekTrackPreview(detail.track.id, range.startSec, activeStemsRef.current)
            .catch(() => {});
        }
        return;
      }

      const sec = clientXToSec(e.clientX);
      const now = performance.now();
      seekGuardUntilRef.current = now + 100;
      liveMeters.setTrackPlayheadPosition(sec);
      setLocalPlayheadSec(sec);
      trackAnchorRef.current = { sec, atMs: now };
      lastTrackSecRef.current = sec;
      if (centerPlayheadRef.current && zoomLevelRef.current > 1.005) {
        const vDur = trackDurationRef.current / zoomLevelRef.current;
        setViewport(zoomLevelRef.current, sec - vDur * 0.5, true);
      }
      positionPlayheadEl(trackPlayheadRef.current, sec);
      if (minimapPlayheadRef.current) {
        minimapPlayheadRef.current.style.left = `${Math.max(
          0,
          Math.min(100, (sec / trackDurationSec) * 100)
        )}%`;
      }
      paintReadoutDom(sec);
      void api.seekTrackPreview(detail.track.id, sec, activeStemsRef.current).catch((err) => {
        onNotify(`Seek failed: ${String(err)}`);
      });
    };

    // Render 3-stem waveform (cached to offscreen bitmap when static, direct 60fps draw when scrolling!)
    // + sections + beatgrid + selected loop highlight
    useEffect(() => {
      if (!detail || !waveforms) {
        renderTimelineRef.current = null;
        return;
      }

      const activeStemSet = new Set<StemType>(activeStems);
      const dbSet = new Set(detail.downbeat_indices);
      const dur = trackDurationSec;
      const vDur = visibleDurationSec;

      const drawWaveformsLayer = (
        targetCtx: CanvasRenderingContext2D,
        width: number,
        height: number,
        vStart: number,
        vEnd: number
      ) => {
        targetCtx.fillStyle = "#080c13";
        targetCtx.fillRect(0, 0, width, height);

        const secToX = (s: number) => ((s - vStart) / vDur) * width;

        // Subtle darkened lead-in / lead-out shading when center-locked near track start or end
        if (vStart < 0) {
          const trackStartX = Math.max(0, Math.min(width, secToX(0)));
          targetCtx.fillStyle = "rgba(2, 4, 9, 0.62)";
          targetCtx.fillRect(0, 0, trackStartX, height);
        }
        if (vEnd > dur) {
          const trackEndX = Math.max(0, Math.min(width, secToX(dur)));
          targetCtx.fillStyle = "rgba(2, 4, 9, 0.62)";
          targetCtx.fillRect(trackEndX, 0, width - trackEndX, height);
        }

        const laneH = (height - CANVAS_HEADER_H) / STEM_TYPES.length;
        const mixFallback = waveforms.mix ?? [];
        const stemArrays: [StemType, number[]][] = [
          ["drums", waveforms.drums],
          ["instrumental", waveforms.instrumental],
          ["vocals", waveforms.vocals],
        ];
        stemArrays.forEach(([stem, stemPeaks], laneIdx) => {
          const isFallbackMix = stemPeaks.length === 0 && mixFallback.length > 0;
          const peaks = isFallbackMix ? mixFallback : stemPeaks;
          const yTop = Math.round(CANVAS_HEADER_H + laneIdx * laneH);
          const yMid = yTop + laneH / 2;
          const meta = STEM_META[stem];
          const isStemActive = activeStemSet.has(stem);

          if (!isStemActive || isFallbackMix) {
            targetCtx.fillStyle = isFallbackMix
              ? "rgba(8, 13, 24, 0.52)"
              : "rgba(3, 6, 11, 0.48)";
            targetCtx.fillRect(0, yTop, width, laneH);
          }

          targetCtx.strokeStyle = "#162033";
          targetCtx.lineWidth = 1;
          targetCtx.beginPath();
          targetCtx.moveTo(0, yTop + 0.5);
          targetCtx.lineTo(width, yTop + 0.5);
          targetCtx.stroke();

          targetCtx.save();
          targetCtx.globalAlpha = isFallbackMix ? 0.16 : isStemActive ? 1.0 : 0.22;
          targetCtx.fillStyle = isFallbackMix ? "#94a3b8" : meta.color;
          const n = peaks.length;
          if (n > 0 && dur > 0) {
            const startBinF = (vStart / dur) * n;
            const endBinF = (vEnd / dur) * n;
            const visibleBins = Math.max(0.0001, endBinF - startBinF);
            targetCtx.beginPath();
            if (visibleBins > width) {
              // Fixed bin-bucket stride per column prevents peak shimmer during sub-pixel scrolling
              const binsPerPx = visibleBins / width;
              const firstCol = Math.max(0, Math.floor(startBinF / binsPerPx));
              const lastCol = Math.min(
                Math.ceil(n / binsPerPx) - 1,
                Math.ceil(endBinF / binsPerPx)
              );
              for (let col = firstCol; col <= lastCol; col++) {
                const b0 = Math.max(0, Math.floor(col * binsPerPx));
                const b1 = Math.min(n, Math.max(b0 + 1, Math.ceil((col + 1) * binsPerPx)));
                if (b0 >= n) break;
                let mx = 0;
                for (let b = b0; b < b1; b++) {
                  if (peaks[b] > mx) mx = peaks[b];
                }
                const x = col - startBinF / binsPerPx;
                const amp = mx * (laneH * 0.44);
                targetCtx.rect(x, yMid - amp, 1.05, Math.max(1, amp * 2));
              }
            } else {
              const firstBin = Math.max(0, Math.floor(startBinF));
              const lastBin = Math.min(n - 1, Math.ceil(endBinF));
              const binPxW = width / visibleBins;
              const barW = Math.max(1, binPxW + 0.05);
              for (let i = firstBin; i <= lastBin; i++) {
                const x = (i - startBinF) * binPxW;
                const amp = peaks[i] * (laneH * 0.44);
                targetCtx.rect(x, yMid - amp, barW, Math.max(1, amp * 2));
              }
            }
            targetCtx.fill();
          }
          targetCtx.restore();
        });

        // Crisp track start / end boundary guides when out-of-bounds space is visible
        if (vStart < 0 || vEnd > dur) {
          targetCtx.strokeStyle = "rgba(148, 163, 184, 0.28)";
          targetCtx.lineWidth = 1;
          targetCtx.beginPath();
          if (vStart < 0) {
            const x0 = secToX(0);
            targetCtx.moveTo(x0, 0);
            targetCtx.lineTo(x0, height);
          }
          if (vEnd > dur) {
            const xEnd = secToX(dur);
            targetCtx.moveTo(xEnd, 0);
            targetCtx.lineTo(xEnd, height);
          }
          targetCtx.stroke();
        }
      };

      const drawTimeline = (vStart: number, skipStaticCache = false) => {
        const canvas = canvasRef.current;
        if (!canvas) return;
        const ctx = canvas.getContext("2d");
        if (!ctx) return;

        const dpr = window.devicePixelRatio || 1;
        const width = canvas.clientWidth || canvasWidth || 1000;
        const height = CANVAS_HEIGHT;
        const pxW = Math.round(width * dpr);
        const pxH = Math.round(height * dpr);

        if (canvas.width !== pxW || canvas.height !== pxH) {
          canvas.width = pxW;
          canvas.height = pxH;
        }

        const vEnd = vStart + vDur;

        // 1. Draw 3-stem waveform layer (direct fast draw during 60fps scroll, cached offscreen bitmap when static)
        if (skipStaticCache) {
          ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
          drawWaveformsLayer(ctx, width, height, vStart, vEnd);
        } else {
          let layer = staticLayerRef.current;
          if (
            !layer ||
            layer.waveforms !== waveforms ||
            layer.width !== width ||
            layer.dpr !== dpr ||
            layer.zoomLevel !== zoomLevel ||
            layer.viewStartSec !== vStart ||
            layer.trackDurationSec !== dur ||
            layer.activeStemsKey !== activeStemsKey
          ) {
            const off = layer?.canvas ?? document.createElement("canvas");
            if (off.width !== pxW || off.height !== pxH) {
              off.width = pxW;
              off.height = pxH;
            }
            const octx = off.getContext("2d");
            if (octx) {
              octx.setTransform(dpr, 0, 0, dpr, 0, 0);
              drawWaveformsLayer(octx, width, height, vStart, vEnd);
            }
            layer = {
              canvas: off,
              waveforms,
              width,
              dpr,
              zoomLevel,
              viewStartSec: vStart,
              trackDurationSec: dur,
              activeStemsKey,
            };
            staticLayerRef.current = layer;
          }

          ctx.setTransform(1, 0, 0, 1, 0, 0);
          ctx.drawImage(layer.canvas, 0, 0);
          ctx.scale(dpr, dpr);
        }

        const secToX = (s: number) => ((s - vStart) / vDur) * width;

        // 2. Phrase sections bar along top (using live draft sections during section drag)
        const activeSections = sectionDrag?.activated ? sectionDrag.draftSections : detail.sections;
        const activeSectionLabels = formatSectionDisplayLabels(activeSections);
        if (activeSections.length === 0) {
          ctx.fillStyle = "rgba(148, 163, 184, 0.08)";
          ctx.fillRect(0, 0, width, CANVAS_HEADER_H - 2);
          ctx.fillStyle = "rgba(148, 163, 184, 0.5)";
          ctx.font = "600 10px -apple-system, 'SF Pro Text', sans-serif";
          ctx.fillText("RIGHT-CLICK TO ADD SECTION", 8, 15);
        }
        activeSections.forEach((sec, secIdx) => {
          const { startSec: sSec, endSec: eSec } = getSectionTimeBounds(
            sec,
            detail.beat_times,
            dur
          );
          if (eSec <= vStart || sSec >= vEnd) return;
          const rawX0 = secToX(sSec);
          const rawX1 = secToX(eSec);
          const drawX0 = Math.max(0, rawX0);
          const drawX1 = Math.min(width, rawX1);
          const segW = Math.max(1, drawX1 - drawX0 - (rawX1 < width ? 1 : 0));
          ctx.fillStyle = SECTION_COLORS[sec.label.toLowerCase()] ?? "#334155";
          ctx.fillRect(drawX0, 0, segW, CANVAS_HEADER_H - 2);
          if (
            sectionDrag?.activated &&
            (sectionDrag.moveIdx === secIdx ||
              sectionDrag.leftIdx === secIdx ||
              sectionDrag.rightIdx === secIdx)
          ) {
            ctx.save();
            ctx.fillStyle = "rgba(255, 255, 255, 0.12)";
            ctx.fillRect(drawX0, 0, segW, CANVAS_HEADER_H - 2);
            ctx.restore();
          }
          if (segW >= 20) {
            ctx.save();
            ctx.beginPath();
            ctx.rect(drawX0, 0, segW, CANVAS_HEADER_H - 2);
            ctx.clip();
            ctx.fillStyle = "#fff";
            ctx.font = "600 11px -apple-system, 'SF Pro Text', sans-serif";
            ctx.fillText((activeSectionLabels[secIdx] ?? sec.label).toUpperCase(), drawX0 + 5, 15);
            ctx.restore();
          }
        });

        // 3. Highlight currently selected loop window + Intro/Outro wings per active stem lane
        if (
          selectedLoop &&
          (detail.beat_times.length > 0 ||
            (typeof selectedLoop.start_sec === "number" &&
              typeof selectedLoop.end_sec === "number"))
        ) {
          const activeDrag =
            edgeDrag && edgeDrag.loopId === selectedLoop.id ? edgeDrag : null;
          const {
            startSec: rawSSec,
            endSec: rawESec,
            introStartSec: rawIntroSec,
            outroEndSec: rawOutroSec,
            introBeats: curIntroBeats,
            outroBeats: curOutroBeats,
          } = getLoopTimeBounds(
            selectedLoop,
            detail.beat_times,
            dur,
            detail.track.avg_bpm ?? 120,
            activeDrag
              ? {
                  startBeat: activeDrag.range.startBeat,
                  endBeat: activeDrag.range.endBeat,
                  startSec: activeDrag.range.usesExactBounds ? activeDrag.range.startSec : null,
                  endSec: activeDrag.range.usesExactBounds ? activeDrag.range.endSec : null,
                  introBeats: activeDrag.introBeats,
                  outroBeats: activeDrag.outroBeats,
                }
              : null
          );
          const sSec = Math.max(0, Math.min(dur, rawSSec));
          const eSec = Math.min(dur, Math.max(sSec, rawESec));
          const introSec = Math.max(0, Math.min(sSec, rawIntroSec));
          const outroSec = Math.min(dur, Math.max(eSec, rawOutroSec));
          const hasIntroWing = curIntroBeats > 1e-4 && sSec - introSec > 0.005;
          const hasOutroWing = curOutroBeats > 1e-4 && outroSec - eSec > 0.005;
          const laneH = (height - CANVAS_HEADER_H) / STEM_TYPES.length;

          const drawWingRegion = (
            wingStartSec: number,
            wingEndSec: number,
            kind: "intro" | "outro",
            isDraggingWing: boolean
          ) => {
            if (wingEndSec <= vStart || wingStartSec >= vEnd) return;
            const wx0 = secToX(wingStartSec);
            const wx1 = secToX(wingEndSec);
            const c0 = Math.max(0, wx0);
            const c1 = Math.min(width, wx1);
            const rw = c1 - c0;
            if (rw <= 0.5) return;
            const strokeColor = kind === "intro" ? "#38bdf8" : "#fb923c";
            const fillTop =
              kind === "intro" ? "rgba(56, 189, 248, 0.17)" : "rgba(251, 146, 60, 0.22)";
            const fillFade =
              kind === "intro" ? "rgba(56, 189, 248, 0.08)" : "rgba(251, 146, 60, 0.06)";

            STEM_TYPES.forEach((stem, laneIdx) => {
              if (!activeStemSet.has(stem)) return;
              const yTop = Math.round(CANVAS_HEADER_H + laneIdx * laneH);
              const yBot = Math.round(CANVAS_HEADER_H + (laneIdx + 1) * laneH);
              const h = yBot - yTop;

              ctx.save();
              const grad = ctx.createLinearGradient(wx0, 0, wx1, 0);
              if (kind === "intro") {
                grad.addColorStop(0, fillFade);
                grad.addColorStop(1, fillTop);
              } else {
                grad.addColorStop(0, fillTop);
                grad.addColorStop(1, fillFade);
              }
              ctx.fillStyle = grad;
              ctx.fillRect(c0, yTop, rw, h);

              // Subtle diagonal stripe texture so Intro/Outro clearly reads as non-looping wing
              ctx.beginPath();
              ctx.rect(c0, yTop, rw, h);
              ctx.clip();
              ctx.strokeStyle =
                kind === "intro" ? "rgba(56, 189, 248, 0.16)" : "rgba(251, 146, 60, 0.16)";
              ctx.lineWidth = 1;
              const step = 9;
              ctx.beginPath();
              for (let sx = c0 - h; sx < c1 + h; sx += step) {
                ctx.moveTo(sx, yBot);
                ctx.lineTo(sx + h, yTop);
              }
              ctx.stroke();

              // Crisp dashed border on top, bottom & outer edge
              ctx.strokeStyle = strokeColor;
              ctx.lineWidth = isDraggingWing ? 2 : 1.25;
              ctx.setLineDash([4, 3]);
              ctx.beginPath();
              ctx.moveTo(c0, yTop + 0.75);
              ctx.lineTo(c1, yTop + 0.75);
              ctx.moveTo(c0, yBot - 0.75);
              ctx.lineTo(c1, yBot - 0.75);
              const outerX = kind === "intro" ? wx0 : wx1;
              if (outerX >= 0 && outerX <= width) {
                ctx.moveTo(outerX, yTop);
                ctx.lineTo(outerX, yBot);
              }
              ctx.stroke();
              ctx.restore();
            });

            // Small wing label pill near the top of the waveform body when wide enough
            if (rw >= 26) {
              ctx.save();
              const tag = kind === "intro" ? "INTRO" : "OUTRO";
              ctx.font = "700 9px ui-monospace, SFMono-Regular, Menlo, monospace";
              const textW = ctx.measureText(tag).width;
              const pillW = textW + 8;
              if (rw >= pillW + 4) {
                const pillX = kind === "intro" ? c0 + 3 : Math.max(c0 + 3, c1 - pillW - 3);
                const pillY = CANVAS_HEADER_H + 4;
                ctx.fillStyle = "rgba(9, 12, 18, 0.85)";
                ctx.fillRect(pillX, pillY, pillW, 13);
                ctx.strokeStyle = strokeColor;
                ctx.lineWidth = 1;
                ctx.strokeRect(pillX + 0.5, pillY + 0.5, pillW - 1, 12);
                ctx.fillStyle = kind === "intro" ? "#7dd3fc" : "#fdba74";
                ctx.fillText(tag, pillX + 4, pillY + 9.5);
              }
              ctx.restore();
            }
          };

          if (hasIntroWing) {
            drawWingRegion(introSec, sSec, "intro", activeDrag?.edge === "intro");
          }
          if (hasOutroWing) {
            drawWingRegion(eSec, outroSec, "outro", activeDrag?.edge === "outro");
          }

          if (eSec > vStart && sSec < vEnd) {
            const x0 = secToX(sSec);
            const x1 = secToX(eSec);
            const clipX0 = Math.max(0, x0);
            const clipX1 = Math.min(width, x1);
            const rectW = Math.max(2, clipX1 - clipX0);

            // Subtle full-height vertical boundary guides so beat alignment stays clear across all 3 lanes
            ctx.save();
            ctx.strokeStyle = "rgba(226, 232, 240, 0.25)";
            ctx.lineWidth = 1;
            ctx.setLineDash([3, 3]);
            ctx.beginPath();
            if (x0 >= 0 && x0 <= width) {
              ctx.moveTo(x0, CANVAS_HEADER_H);
              ctx.lineTo(x0, height);
            }
            if (x1 >= 0 && x1 <= width) {
              ctx.moveTo(x1, CANVAS_HEADER_H);
              ctx.lineTo(x1, height);
            }
            ctx.stroke();
            ctx.restore();

            // Highlight ONLY checked/active stem lanes with each stem's own accent color
            STEM_TYPES.forEach((stem, laneIdx) => {
              if (!activeStemSet.has(stem)) return;
              const yTop = Math.round(CANVAS_HEADER_H + laneIdx * laneH);
              const yBot = Math.round(CANVAS_HEADER_H + (laneIdx + 1) * laneH);
              const meta = STEM_META[stem];
              ctx.fillStyle = meta.bg;
              ctx.fillRect(clipX0, yTop, rectW, yBot - yTop);

              ctx.strokeStyle = meta.color;
              ctx.lineWidth = activeDrag ? 2 : 1.5;
              ctx.beginPath();
              ctx.moveTo(clipX0, yTop + 0.75);
              ctx.lineTo(clipX1, yTop + 0.75);
              ctx.moveTo(clipX0, yBot - 0.75);
              ctx.lineTo(clipX1, yBot - 0.75);
              if (x0 >= 0 && x0 <= width) {
                ctx.moveTo(x0, yTop);
                ctx.lineTo(x0, yBot);
              }
              if (x1 >= 0 && x1 <= width) {
                ctx.moveTo(x1, yTop);
                ctx.lineTo(x1, yBot);
              }
              ctx.stroke();
            });
          }

          if (activeDrag) {
            const activeX =
              activeDrag.edge === "start"
                ? secToX(sSec)
                : activeDrag.edge === "end"
                  ? secToX(eSec)
                  : activeDrag.edge === "intro"
                    ? secToX(introSec)
                    : secToX(outroSec);
            if (activeX >= 0 && activeX <= width) {
              ctx.save();
              ctx.strokeStyle =
                activeDrag.edge === "intro"
                  ? "#38bdf8"
                  : activeDrag.edge === "outro"
                    ? "#fb923c"
                    : "#ffffff";
              ctx.lineWidth = 2;
              ctx.beginPath();
              ctx.moveTo(activeX, CANVAS_HEADER_H);
              ctx.lineTo(activeX, height);
              ctx.stroke();
              ctx.restore();
            }
          }
        }

        // 4. Draw dynamic beatgrid markers (optional subtle sub-beat subdivisions + regular beats + downbeats)
        const snapSubdiv = getSelectionSnapSubdivision(selectionSnap);
        if (snapSubdiv && snapSubdiv > 1 && detail.beat_times.length >= 2) {
          ctx.strokeStyle = "rgba(148, 163, 184, 0.09)";
          ctx.lineWidth = 0.5;
          ctx.beginPath();
          for (let idx = 0; idx < detail.beat_times.length - 1; idx++) {
            const t0 = detail.beat_times[idx];
            const t1 = detail.beat_times[idx + 1];
            if (t1 < vStart || t0 > vEnd) continue;
            const beatPx = ((t1 - t0) / vDur) * width;
            if (beatPx / snapSubdiv < 6) continue;
            for (let s = 1; s < snapSubdiv; s++) {
              const tSub = t0 + ((t1 - t0) * s) / snapSubdiv;
              if (tSub < vStart || tSub > vEnd) continue;
              const x = secToX(tSub);
              ctx.moveTo(x, CANVAS_HEADER_H);
              ctx.lineTo(x, height);
            }
          }
          ctx.stroke();
        }

        ctx.strokeStyle = "rgba(148, 163, 184, 0.16)";
        ctx.lineWidth = 0.7;
        ctx.beginPath();
        for (let idx = 0; idx < detail.beat_times.length; idx++) {
          if (dbSet.has(idx)) continue;
          const t = detail.beat_times[idx];
          if (t < vStart || t > vEnd) continue;
          const x = secToX(t);
          ctx.moveTo(x, CANVAS_HEADER_H);
          ctx.lineTo(x, height);
        }
        ctx.stroke();

        ctx.strokeStyle = "rgba(251, 191, 36, 0.55)";
        ctx.lineWidth = 1.2;
        ctx.beginPath();
        for (let idx = 0; idx < detail.beat_times.length; idx++) {
          if (!dbSet.has(idx)) continue;
          const t = detail.beat_times[idx];
          if (t < vStart || t > vEnd) continue;
          const x = secToX(t);
          ctx.moveTo(x, CANVAS_HEADER_H);
          ctx.lineTo(x, height);
        }
        ctx.stroke();

        // 5. Full-height crisp alignment guide while dragging a section boundary or bar
        if (sectionDrag?.activated) {
          const guideSecs =
            sectionDrag.kind === "move" && sectionDrag.activeEndSec !== undefined
              ? [sectionDrag.activeSec, sectionDrag.activeEndSec]
              : [sectionDrag.activeSec];
          ctx.save();
          for (const gSec of guideSecs) {
            const gx = secToX(gSec);
            if (gx < -1 || gx > width + 1) continue;
            // Solid bright bar in the header
            ctx.strokeStyle = "#ffffff";
            ctx.lineWidth = 2;
            ctx.setLineDash([]);
            ctx.beginPath();
            ctx.moveTo(gx, 0);
            ctx.lineTo(gx, CANVAS_HEADER_H);
            ctx.stroke();
            // Crisp vertical alignment hairline through all 4 waveform lanes
            ctx.strokeStyle = "rgba(255, 255, 255, 0.85)";
            ctx.lineWidth = 1.5;
            ctx.setLineDash([4, 3]);
            ctx.beginPath();
            ctx.moveTo(gx, CANVAS_HEADER_H);
            ctx.lineTo(gx, height);
            ctx.stroke();
          }
          ctx.restore();
        }
      };

      renderTimelineRef.current = drawTimeline;
      drawTimeline(clampedViewStartSec, false);
    }, [
      detail,
      waveforms,
      selectedLoop,
      edgeDrag,
      sectionDrag,
      canvasWidth,
      trackDurationSec,
      zoomLevel,
      clampedViewStartSec,
      visibleDurationSec,
      activeStems,
      activeStemsKey,
      selectionSnap,
    ]);

    // Helper: optimistically mutate cached & local TrackDetailDto (NEVER clears waveforms!)
    const mutateDetail = useCallback((updater: (prev: TrackDetailDto) => TrackDetailDto) => {
      if (detailRef.current) {
        const next = updater(detailRef.current);
        detailRef.current = next;
        cacheSetBounded(detailCache, next.track.id, next);
        setDetail(next);
        return;
      }
      setDetail((prev) => {
        if (!prev) return prev;
        const next = updater(prev);
        detailRef.current = next;
        cacheSetBounded(detailCache, next.track.id, next);
        return next;
      });
    }, []);

    const flushPendingBeatgridSave = useCallback(() => {
      if (beatgridSaveTimerRef.current) {
        clearTimeout(beatgridSaveTimerRef.current);
        beatgridSaveTimerRef.current = null;
      }
      const pending = pendingBeatgridRef.current;
      if (!pending) return;
      pendingBeatgridRef.current = null;

      const latestSections =
        detailRef.current?.track.id === pending.trackId
          ? detailRef.current.sections
          : pending.sections;

      beatgridSaveChainRef.current = beatgridSaveChainRef.current
        .catch(() => {})
        .then(async () => {
          try {
            await api.updateBeatgrid(
              pending.trackId,
              pending.beatTimes,
              pending.downbeatIndices,
              { sections: latestSections }
            );
            invalidateTrackLoopWaveforms(pending.trackId);
            const activeCueId = cuePreviewLoopIdRef.current;
            if (
              pending.affectsAudio &&
              activeCueId &&
              detailRef.current?.track.id === pending.trackId &&
              detailRef.current.loops.some((lp) => lp.id === activeCueId)
            ) {
              void startAudition(activeCueId);
            }
          } catch (e) {
            onNotify(`Failed to save beatgrid: ${String(e)}`);
            if (detailRef.current?.track.id === pending.trackId) {
              void refreshDetailOnly(pending.trackId);
            }
          }
        });
    }, [onNotify, refreshDetailOnly, startAudition, invalidateTrackLoopWaveforms]);

    const scheduleBeatgridSave = useCallback(
      (
        trackId: string,
        beatTimes: number[],
        downbeatIndices: number[],
        sections: SectionDto[],
        affectsAudio: boolean
      ) => {
        const prev = pendingBeatgridRef.current;
        if (prev && prev.trackId !== trackId) {
          flushPendingBeatgridSave();
        }
        pendingBeatgridRef.current = {
          trackId,
          beatTimes,
          downbeatIndices,
          sections,
          affectsAudio: affectsAudio || (prev?.trackId === trackId ? prev.affectsAudio : false),
        };
        if (beatgridSaveTimerRef.current) clearTimeout(beatgridSaveTimerRef.current);
        beatgridSaveTimerRef.current = setTimeout(() => {
          flushPendingBeatgridSave();
        }, 220);
      },
      [flushPendingBeatgridSave]
    );

    // Flush any pending beatgrid save when switching away from a track
    useEffect(() => {
      return () => {
        if (nudgeRepeatDelayRef.current) {
          clearTimeout(nudgeRepeatDelayRef.current);
          nudgeRepeatDelayRef.current = null;
        }
        if (nudgeRepeatIntervalRef.current) {
          clearInterval(nudgeRepeatIntervalRef.current);
          nudgeRepeatIntervalRef.current = null;
        }
        if (pendingBeatgridRef.current) {
          flushPendingBeatgridSave();
        }
      };
    }, [activeTrackId, flushPendingBeatgridSave]);

    const handleShiftDownbeats = useCallback(
      (delta: -1 | 1) => {
        const cur = detailRef.current;
        if (!cur || cur.beat_times.length === 0) return;
        const nextDownbeats = shiftDownbeats(cur.beat_times.length, cur.downbeat_indices, delta);
        const nextSections = shiftSectionsByBeats(cur.sections, cur.beat_times, delta);
        mutateDetail((prev) => ({
          ...prev,
          downbeat_indices: nextDownbeats,
          sections: nextSections,
        }));
        scheduleBeatgridSave(cur.track.id, cur.beat_times, nextDownbeats, nextSections, false);
      },
      [mutateDetail, scheduleBeatgridSave]
    );

    const handleNudgeBeatgrid = useCallback(
      (deltaMs: number) => {
        const cur = detailRef.current;
        if (!cur || cur.beat_times.length === 0) return;
        const nextBeats = nudgeBeatgrid(cur.beat_times, deltaMs);
        const nextSections = nudgeSectionsForBeatgrid(
          cur.sections,
          cur.beat_times,
          nextBeats,
          deltaMs
        );
        mutateDetail((prev) => ({
          ...prev,
          beat_times: nextBeats,
          sections: nextSections,
        }));
        gridNudgeAccumRef.current += deltaMs;
        setGridNudgeBadgeMs(gridNudgeAccumRef.current);
        if (gridBadgeTimerRef.current) clearTimeout(gridBadgeTimerRef.current);
        gridBadgeTimerRef.current = setTimeout(() => {
          gridNudgeAccumRef.current = 0;
          setGridNudgeBadgeMs(null);
        }, 1400);
        scheduleBeatgridSave(cur.track.id, nextBeats, cur.downbeat_indices, nextSections, true);
      },
      [mutateDetail, scheduleBeatgridSave]
    );

    const stopNudgeRepeat = useCallback(() => {
      if (nudgeRepeatDelayRef.current) {
        clearTimeout(nudgeRepeatDelayRef.current);
        nudgeRepeatDelayRef.current = null;
      }
      if (nudgeRepeatIntervalRef.current) {
        clearInterval(nudgeRepeatIntervalRef.current);
        nudgeRepeatIntervalRef.current = null;
      }
    }, []);

    const startNudgeRepeat = useCallback(
      (direction: -1 | 1, e: React.PointerEvent<HTMLButtonElement>) => {
        if (e.button !== 0) return;
        stopNudgeRepeat();
        const stepMs = e.altKey ? 1 : e.shiftKey ? 20 : 5;
        const deltaMs = direction * stepMs;
        handleNudgeBeatgrid(deltaMs);
        nudgeRepeatDelayRef.current = setTimeout(() => {
          nudgeRepeatIntervalRef.current = setInterval(() => {
            handleNudgeBeatgrid(deltaMs);
          }, 55);
        }, 280);
      },
      [handleNudgeBeatgrid, stopNudgeRepeat]
    );

    const handleScaleBeatgrid = useCallback(
      (mode: "halve" | "double") => {
        const cur = detailRef.current;
        if (!cur) return;
        const scaled =
          mode === "halve"
            ? halveBeatgrid(cur.beat_times, cur.downbeat_indices, cur.track.avg_bpm)
            : doubleBeatgrid(cur.beat_times, cur.downbeat_indices, cur.track.avg_bpm);
        if (!scaled) return;

        // Flush any pending nudge/downbeat edit first so SQLite's old beat_times matches `cur`
        if (pendingBeatgridRef.current?.trackId === cur.track.id) {
          flushPendingBeatgridSave();
        }

        const trackId = cur.track.id;
        const remappedLoops = remapLoopsForBeatgrid(
          cur.loops,
          cur.beat_times,
          scaled.beatTimes,
          scaled.avgBpm
        );
        const remappedSections = remapSectionsForBeatgrid(
          cur.sections,
          cur.beat_times,
          scaled.beatTimes
        );

        mutateDetail((prev) => ({
          ...prev,
          track: {
            ...prev.track,
            avg_bpm: scaled.avgBpm ?? prev.track.avg_bpm,
          },
          beat_times: scaled.beatTimes,
          downbeat_indices: scaled.downbeatIndices,
          sections: remappedSections,
          loops: remappedLoops,
        }));

        gridNudgeAccumRef.current = 0;
        setGridNudgeBadgeMs(null);
        const reqGen = ++beatgridReqGenRef.current;

        beatgridSaveChainRef.current = beatgridSaveChainRef.current
          .catch(() => {})
          .then(async () => {
            try {
              const saved = await api.updateBeatgrid(
                trackId,
                scaled.beatTimes,
                scaled.downbeatIndices,
                {
                  avgBpm: scaled.avgBpm ?? undefined,
                  remapLoops: true,
                  sections: remappedSections,
                }
              );
              if (
                beatgridReqGenRef.current === reqGen &&
                detailRef.current?.track.id === trackId &&
                !pendingBeatgridRef.current
              ) {
                detailRef.current = saved;
                cacheSetBounded(detailCache, trackId, saved);
                setDetail(saved);
              }
              invalidateTrackLoopWaveforms(trackId);
              onRefreshLibrary();
              const bpmText = scaled.avgBpm !== null ? `${scaled.avgBpm.toFixed(1)} BPM` : "";
              onNotify(
                mode === "halve"
                  ? `Halved beatgrid${bpmText ? ` (${bpmText})` : ""}`
                  : `Doubled beatgrid${bpmText ? ` (${bpmText})` : ""}`
              );
              const activeCueId = cuePreviewLoopIdRef.current;
              if (
                activeCueId &&
                saved.loops.some((lp) => lp.id === activeCueId)
              ) {
                void startAudition(activeCueId);
              }
            } catch (e) {
              onNotify(`Failed to update beatgrid: ${String(e)}`);
              if (detailRef.current?.track.id === trackId) {
                void refreshDetailOnly(trackId);
              }
            }
          });
      },
      [flushPendingBeatgridSave, mutateDetail, onNotify, onRefreshLibrary, refreshDetailOnly, startAudition]
    );

    const handleSyncDjayGrid = async () => {
      if (!detail) return;
      setSyncingDjay(true);
      try {
        const summary = await api.importDjayBeatgrids(detail.track.id, true);
        if (!summary.djay_metadata_found) {
          onNotify("djay Pro Metadata folder not found on this Mac");
        } else if (summary.updated > 0) {
          const item = summary.details[0];
          pendingBeatgridRef.current = null;
          if (beatgridSaveTimerRef.current) {
            clearTimeout(beatgridSaveTimerRef.current);
            beatgridSaveTimerRef.current = null;
          }
          gridNudgeAccumRef.current = 0;
          setGridNudgeBadgeMs(null);
          await refreshDetailOnly(detail.track.id);
          onRefreshLibrary();
          const editsNote = item?.had_manual_edits ? " + manual edits" : "";
          onNotify(
            `Synced djay Pro beatgrid for "${detail.track.title}" (${item?.avg_bpm?.toFixed(1) ?? "?"} BPM${editsNote})`
          );
        } else {
          onNotify(`No matching track found in djay Pro for "${detail.track.title}"`);
        }
      } catch (e) {
        onNotify(`djay sync failed: ${String(e)}`);
      } finally {
        setSyncingDjay(false);
      }
    };

    const handleAiReselectLoops = async () => {
      if (!detail || reselectingAi) return;
      setReselectingAi(true);
      onNotify(`Asking OpenRouter AI to select the best loops for "${detail.track.title}"…`);
      try {
        const res = await api.reselectTrackLoops(detail.track.id, {
          useAi: true,
          replacePinned: true,
        });
        await refreshDetailOnly(detail.track.id);
        onRefreshLibrary();
        const secPart =
          res.sections_updated > 0 ? ` · ${res.sections_updated} sections` : "";
        onNotify(
          `AI selected ${res.loop_count} loops for "${detail.track.title}" (${res.backend.replace("openrouter:", "")}${secPart})`
        );
      } catch (e) {
        onNotify(`AI loop selection failed: ${String(e)}`);
      } finally {
        setReselectingAi(false);
      }
    };

    const handleUpdateSelectedLoop = useCallback(
      async (patch: Partial<LoopDto>, options?: { playFromStart?: boolean }) => {
        if (!selectedLoop || !detail) return;
        const targetId = selectedLoop.id;
        const detachesSection =
          patch.start_beat !== undefined || patch.end_beat !== undefined;
        const clearsFreeBounds =
          detachesSection && patch.start_sec === undefined && patch.end_sec === undefined;
        const mergedLoop: LoopDto = {
          ...selectedLoop,
          ...patch,
          ...(detachesSection ? { section_index: null } : {}),
          ...(clearsFreeBounds ? { start_sec: null, end_sec: null } : {}),
        };
        const { introStartSec: newStartSec } = getLoopTimeBounds(
          mergedLoop,
          detail.beat_times,
          trackDurationSec,
          detail.track.avg_bpm ?? 120
        );

        const shouldPlayFromStart = Boolean(options?.playFromStart);
        if (shouldPlayFromStart) {
          const now = performance.now();
          seekGuardUntilRef.current = now + 200;
          loopSeekGuardUntilRef.current = now + 250;
          liveMeters.setTrackPlayheadPosition(newStartSec);
          liveMeters.setCuePlayheadPosition(newStartSec);
          setLocalPlayheadSec(newStartSec);
          trackAnchorRef.current = { sec: newStartSec, atMs: now };
          loopAnchorRef.current = { sec: newStartSec, atMs: now };
          lastTrackSecRef.current = newStartSec;
          lastLoopSecRef.current = newStartSec;
          if (centerPlayheadRef.current && zoomLevelRef.current > 1.005) {
            const vDur = trackDurationRef.current / zoomLevelRef.current;
            setViewport(zoomLevelRef.current, newStartSec - vDur * 0.5, true);
          }
          positionPlayheadEl(trackPlayheadRef.current, newStartSec);
          positionPlayheadEl(loopPlayheadRef.current, newStartSec);
          if (minimapPlayheadRef.current) {
            minimapPlayheadRef.current.style.left = `${Math.max(
              0,
              Math.min(100, (newStartSec / trackDurationSec) * 100)
            )}%`;
          }
          paintReadoutDom(newStartSec);
          if (isTrackLoadedForActive) {
            void api
              .seekTrackPreview(detail.track.id, newStartSec, activeStemsRef.current)
              .catch(() => {});
          }
        }

        // Optimistic UI update — instant feedback, ZERO waveform reload!
        mutateDetail((prev) => ({
          ...prev,
          loops: prev.loops.map((lp) => (lp.id === targetId ? mergedLoop : lp)),
        }));
        try {
          const clearCamelot = patch.camelot_override === "";
          await api.updateLoop({
            id: targetId,
            label: patch.label,
            start_beat: patch.start_beat,
            end_beat: patch.end_beat,
            bar_count: patch.bar_count,
            pickup_ms: patch.pickup_ms,
            intro_beats: patch.intro_beats,
            outro_beats: patch.outro_beats,
            warp_mode: patch.warp_mode as WarpMode | undefined,
            is_pinned: patch.is_pinned,
            lyrics_text: patch.lyrics_text ?? undefined,
            active_stems: patch.active_stems,
            camelot_override: clearCamelot ? undefined : (patch.camelot_override ?? undefined),
            clear_camelot_override: clearCamelot ? true : undefined,
            key_sync: patch.key_sync,
            play_mode: patch.play_mode,
            quantize_oneshot: patch.quantize_oneshot,
            warp_enabled: patch.warp_enabled,
            start_sec: patch.start_sec ?? undefined,
            end_sec: patch.end_sec ?? undefined,
            clear_free_bounds: clearsFreeBounds ? true : undefined,
            stop_fx: patch.stop_fx,
            stop_fx_beats: patch.stop_fx_beats,
            stop_fx_decay: patch.stop_fx_decay,
          });
          const affectsWaveform =
            patch.start_beat !== undefined ||
            patch.end_beat !== undefined ||
            patch.bar_count !== undefined ||
            patch.intro_beats !== undefined ||
            patch.outro_beats !== undefined ||
            patch.active_stems !== undefined ||
            patch.start_sec !== undefined ||
            patch.end_sec !== undefined ||
            clearsFreeBounds;
          if (affectsWaveform) {
            invalidateTrackLoopWaveforms(detail.track.id);
          }
          const affectsAudio =
            patch.start_beat !== undefined ||
            patch.end_beat !== undefined ||
            patch.bar_count !== undefined ||
            patch.pickup_ms !== undefined ||
            patch.intro_beats !== undefined ||
            patch.outro_beats !== undefined ||
            patch.warp_mode !== undefined ||
            patch.play_mode !== undefined ||
            patch.start_sec !== undefined ||
            patch.end_sec !== undefined;
          if (shouldPlayFromStart || (affectsAudio && cuePreviewLoopId === targetId)) {
            void startAudition(targetId, newStartSec);
          }
        } catch (e) {
          onNotify(`Failed to update loop: ${String(e)}`);
          void refreshDetailOnly(detail.track.id);
        }
      },
      [
        selectedLoop,
        detail,
        trackDurationSec,
        isTrackLoadedForActive,
        paintReadoutDom,
        positionPlayheadEl,
        setViewport,
        mutateDetail,
        cuePreviewLoopId,
        startAudition,
        onNotify,
        refreshDetailOnly,
        invalidateTrackLoopWaveforms,
      ]
    );

    const handleSelectZoomPreset = useCallback(
      (presetZoom: number) => {
        if (presetZoom <= 1.005) {
          setViewport(1, 0);
          return;
        }
        if (zoomLevelRef.current > 1.005) {
          zoomAroundFraction(presetZoom, 0.5);
          return;
        }
        // When zooming in from 1x (Fit), anchor on the active playback/selected loop so the user stays in context
        if (isTrackPlaying) {
          zoomAroundFraction(presetZoom, 0.5, lastTrackSecRef.current);
          return;
        }
        const focusLoop = activeAuditionLoop ?? selectedLoop;
        if (
          focusLoop &&
          detail &&
          (detail.beat_times.length > 0 ||
            (typeof focusLoop.start_sec === "number" && typeof focusLoop.end_sec === "number"))
        ) {
          const { startSec: sSec, endSec: eSec } = getLoopTimeBounds(
            focusLoop,
            detail.beat_times,
            trackDurationSec,
            detail.track.avg_bpm ?? 120
          );
          zoomAroundFraction(presetZoom, 0.5, (sSec + eSec) * 0.5);
          return;
        }
        if (lastTrackSecRef.current > 0.1) {
          zoomAroundFraction(presetZoom, 0.5, lastTrackSecRef.current);
          return;
        }
        zoomAroundFraction(presetZoom, 0, 0);
      },
      [
        setViewport,
        zoomAroundFraction,
        isTrackPlaying,
        activeAuditionLoop,
        selectedLoop,
        detail,
        trackDurationSec,
      ]
    );

    const handleMinimapPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
      if (e.button !== 0 || zoomLevel <= 1.005) return;
      const track = minimapTrackRef.current;
      if (!track) return;
      e.preventDefault();
      e.stopPropagation();
      e.currentTarget.setPointerCapture(e.pointerId);
      const rect = track.getBoundingClientRect();
      if (rect.width <= 0) return;
      if (centerPlayheadRef.current) {
        setCenterPlayheadPersisted(false);
      }
      const clickSec = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width)) * trackDurationSec;
      const vStart = clampViewStart(viewStartRef.current, zoomLevelRef.current, trackDurationSec, false);
      const vDur = trackDurationSec / zoomLevelRef.current;
      if (clickSec >= vStart && clickSec <= vStart + vDur) {
        setViewport(zoomLevelRef.current, vStart, false);
        minimapDragRef.current = { offsetSec: clickSec - vStart };
      } else {
        const nextStart = clickSec - vDur * 0.5;
        setViewport(zoomLevelRef.current, nextStart, false);
        minimapDragRef.current = { offsetSec: vDur * 0.5 };
      }
    };

    const handleMinimapPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
      const drag = minimapDragRef.current;
      const track = minimapTrackRef.current;
      if (!drag || !track) return;
      const rect = track.getBoundingClientRect();
      if (rect.width <= 0) return;
      const pointerSec =
        Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width)) * trackDurationSec;
      setViewport(zoomLevelRef.current, pointerSec - drag.offsetSec, false);
    };

    const handleMinimapPointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
      if (!minimapDragRef.current) return;
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
      minimapDragRef.current = null;
    };

    // Geometry for draggable left/right loop resize handles (follows active snap grid)
    const selectionGeometry = useMemo(() => {
      if (!selectedLoop || !detail || !waveforms) {
        return null;
      }
      const hasLoopFreeBounds =
        typeof selectedLoop.start_sec === "number" &&
        Number.isFinite(selectedLoop.start_sec) &&
        typeof selectedLoop.end_sec === "number" &&
        Number.isFinite(selectedLoop.end_sec) &&
        selectedLoop.end_sec > selectedLoop.start_sec;
      if (detail.beat_times.length < 2 && !hasLoopFreeBounds) {
        return null;
      }
      const activeDrag =
        edgeDrag && edgeDrag.loopId === selectedLoop.id ? edgeDrag : null;
      const startBeat = activeDrag ? activeDrag.range.startBeat : selectedLoop.start_beat;
      const endBeat = activeDrag ? activeDrag.range.endBeat : selectedLoop.end_beat;
      const {
        startSec: rawSSec,
        endSec: rawESec,
        introStartSec: rawIntroSec,
        outroEndSec: rawOutroSec,
        introBeats,
        outroBeats,
        isFreeTime,
      } = getLoopTimeBounds(
        selectedLoop,
        detail.beat_times,
        trackDurationSec,
        detail.track.avg_bpm ?? 120,
        activeDrag
          ? {
              startBeat,
              endBeat,
              startSec: activeDrag.range.usesExactBounds ? activeDrag.range.startSec : null,
              endSec: activeDrag.range.usesExactBounds ? activeDrag.range.endSec : null,
              introBeats: activeDrag.introBeats,
              outroBeats: activeDrag.outroBeats,
            }
          : null
      );
      const sSec = Math.max(0, Math.min(trackDurationSec, rawSSec));
      const eSec = Math.max(sSec, Math.min(trackDurationSec, rawESec));
      const introStartSec = Math.max(0, Math.min(sSec, rawIntroSec));
      const outroEndSec = Math.min(trackDurationSec, Math.max(eSec, rawOutroSec));
      const hasIntro = introBeats > 1e-4 && sSec - introStartSec > 0.005;
      const hasOutro = outroBeats > 1e-4 && outroEndSec - eSec > 0.005;
      const activeEdge = activeDrag?.edge ?? null;
      const layout = computeHandleLayout(
        sSec,
        eSec,
        clampedViewStartSec,
        visibleDurationSec,
        canvasWidth,
        activeEdge
      );
      const introHandle = computeWingHandleLayout(
        introStartSec,
        "intro",
        layout.leftPx,
        clampedViewStartSec,
        visibleDurationSec,
        canvasWidth,
        activeEdge === "intro"
      );
      const outroHandle = computeWingHandleLayout(
        outroEndSec,
        "outro",
        layout.rightPx,
        clampedViewStartSec,
        visibleDurationSec,
        canvasWidth,
        activeEdge === "outro"
      );
      const startBeatPos = activeDrag
        ? activeDrag.range.startBeatPos
        : isFreeTime
          ? null
          : startBeat;
      const endBeatPos = activeDrag
        ? activeDrag.range.endBeatPos
        : isFreeTime
          ? null
          : endBeat;
      const beatSpan =
        startBeatPos !== null && endBeatPos !== null && endBeatPos > startBeatPos
          ? endBeatPos - startBeatPos
          : Math.max(1, endBeat - startBeat);

      return {
        startBeat,
        endBeat,
        startBeatPos,
        endBeatPos,
        beatSpan,
        sSec,
        eSec,
        introStartSec,
        outroEndSec,
        introBeats,
        outroBeats,
        hasIntro,
        hasOutro,
        introHandle,
        outroHandle,
        usesExactBounds: activeDrag ? activeDrag.range.usesExactBounds : isFreeTime,
        snapMode: activeDrag ? activeDrag.snapMode : selectionSnap,
        ...layout,
        activeEdge,
      };
    }, [
      selectedLoop,
      detail,
      waveforms,
      edgeDrag,
      selectionSnap,
      trackDurationSec,
      canvasWidth,
      clampedViewStartSec,
      visibleDurationSec,
    ]);
    selectionBoundsRef.current = selectionGeometry
      ? {
          sSec: selectionGeometry.sSec,
          eSec: selectionGeometry.eSec,
          introStartSec: selectionGeometry.introStartSec,
          outroEndSec: selectionGeometry.outroEndSec,
          hasIntro: selectionGeometry.hasIntro,
          hasOutro: selectionGeometry.hasOutro,
          activeEdge: selectionGeometry.activeEdge,
        }
      : null;

    const effectiveDraftRange = draftEdgeDrag ? draftEdgeDrag.range : draftRange;

    // Geometry for draggable left/right draft timeframe selection handles (+ optional Intro/Outro wings)
    const draftSelectionGeometry = useMemo(() => {
      if (!effectiveDraftRange || !detail || !waveforms) {
        return null;
      }
      const fallbackBpm = detail.track.avg_bpm ?? 120;
      const sSec = Math.max(0, Math.min(trackDurationSec, effectiveDraftRange.startSec));
      const eSec = Math.max(sSec, Math.min(trackDurationSec, effectiveDraftRange.endSec));
      const introBeats = Math.max(0, effectiveDraftRange.introBeats ?? 0);
      const outroBeats = Math.max(0, effectiveDraftRange.outroBeats ?? 0);
      const anchorStartBeatPos =
        effectiveDraftRange.startBeatPos !== null
          ? effectiveDraftRange.startBeatPos
          : beatAtTime(detail.beat_times, sSec, fallbackBpm);
      const anchorEndBeatPos =
        effectiveDraftRange.endBeatPos !== null
          ? effectiveDraftRange.endBeatPos
          : beatAtTime(detail.beat_times, eSec, fallbackBpm);
      const introStartSec =
        introBeats > 1e-4
          ? Math.max(0, Math.min(sSec, timeAtBeat(detail.beat_times, anchorStartBeatPos - introBeats, fallbackBpm)))
          : sSec;
      const outroEndSec =
        outroBeats > 1e-4
          ? Math.min(trackDurationSec, Math.max(eSec, timeAtBeat(detail.beat_times, anchorEndBeatPos + outroBeats, fallbackBpm)))
          : eSec;
      const hasIntro = introBeats > 1e-4 && sSec - introStartSec > 0.005;
      const hasOutro = outroBeats > 1e-4 && outroEndSec - eSec > 0.005;
      const activeEdge = draftEdgeDrag?.edge ?? null;
      const layout = computeHandleLayout(
        sSec,
        eSec,
        clampedViewStartSec,
        visibleDurationSec,
        canvasWidth,
        activeEdge
      );
      const introHandle = computeWingHandleLayout(
        introStartSec,
        "intro",
        layout.leftPx,
        clampedViewStartSec,
        visibleDurationSec,
        canvasWidth,
        activeEdge === "intro"
      );
      const outroHandle = computeWingHandleLayout(
        outroEndSec,
        "outro",
        layout.rightPx,
        clampedViewStartSec,
        visibleDurationSec,
        canvasWidth,
        activeEdge === "outro"
      );
      const clampedL = Math.max(0, layout.leftPx);
      const clampedR = Math.min(canvasWidth, layout.rightPx);
      const introClampedL = Math.max(0, introHandle.px);
      const introClampedR = Math.min(canvasWidth, layout.leftPx);
      const outroClampedL = Math.max(0, layout.rightPx);
      const outroClampedR = Math.min(canvasWidth, outroHandle.px);
      const effectiveSnap = draftEdgeDrag ? draftEdgeDrag.snapMode : selectionSnap;
      const hasGridPositions =
        effectiveDraftRange.startBeatPos !== null &&
        effectiveDraftRange.endBeatPos !== null &&
        effectiveDraftRange.endBeatPos > effectiveDraftRange.startBeatPos;
      const beatSpan = hasGridPositions
        ? effectiveDraftRange.endBeatPos! - effectiveDraftRange.startBeatPos!
        : Math.max(1, effectiveDraftRange.endBeat - effectiveDraftRange.startBeat);
      const showFreeTimeReadout =
        effectiveSnap === "off" || detail.beat_times.length < 2 || !hasGridPositions;

      return {
        startBeat: effectiveDraftRange.startBeat,
        endBeat: effectiveDraftRange.endBeat,
        startBeatPos: effectiveDraftRange.startBeatPos,
        endBeatPos: effectiveDraftRange.endBeatPos,
        beatSpan,
        sSec,
        eSec,
        introStartSec,
        outroEndSec,
        introBeats,
        outroBeats,
        hasIntro,
        hasOutro,
        introHandle,
        outroHandle,
        introClampedL,
        introClampedR,
        showIntroBox: hasIntro && introClampedR > introClampedL,
        outroClampedL,
        outroClampedR,
        showOutroBox: hasOutro && outroClampedR > outroClampedL,
        clampedL,
        clampedR,
        showBox: clampedR > clampedL,
        ...layout,
        activeEdge,
        snapMode: effectiveSnap,
        freeTime: showFreeTimeReadout,
      };
    }, [
      effectiveDraftRange,
      draftEdgeDrag,
      selectionSnap,
      detail,
      waveforms,
      trackDurationSec,
      canvasWidth,
      clampedViewStartSec,
      visibleDurationSec,
    ]);
    draftBoundsRef.current = draftSelectionGeometry
      ? {
          sSec: draftSelectionGeometry.sSec,
          eSec: draftSelectionGeometry.eSec,
          introStartSec: draftSelectionGeometry.introStartSec,
          outroEndSec: draftSelectionGeometry.outroEndSec,
          hasIntro: draftSelectionGeometry.hasIntro,
          hasOutro: draftSelectionGeometry.hasOutro,
          activeEdge: draftSelectionGeometry.activeEdge,
        }
      : null;

    const handleDraftEdgePointerDown = (
      edge: SelectionEdgeKind,
      e: React.PointerEvent<HTMLDivElement>
    ) => {
      const currentDraft = draftRangeRef.current;
      if (
        !detail ||
        !waveforms ||
        !currentDraft ||
        e.button !== 0 ||
        e.ctrlKey ||
        !e.isPrimary
      ) {
        return;
      }
      setSectionContextMenu(null);
      e.stopPropagation();
      e.preventDefault();
      e.currentTarget.setPointerCapture(e.pointerId);
      paintHoverDom(null);
      // Shift+drag on left/right selection edge pulls out a separate Intro (left) or Outro (right)!
      const resolvedEdge: SelectionEdgeKind =
        e.shiftKey && edge === "start"
          ? "intro"
          : e.shiftKey && edge === "end"
            ? "outro"
            : edge;
      const nextDrag: DraftEdgeDragState = {
        edge: resolvedEdge,
        origRange: currentDraft,
        range: currentDraft,
        snapMode: e.altKey ? "off" : selectionSnapRef.current,
      };
      draftEdgeDragRef.current = nextDrag;
      setDraftEdgeDrag(nextDrag);
    };

    const handleDraftEdgePointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
      e.stopPropagation();
      paintHoverDom(null);
      const drag = draftEdgeDragRef.current;
      if (!drag || !detail) return;
      if (zoomLevelRef.current > 1.005 && waveformWrapRef.current) {
        const rect = waveformWrapRef.current.getBoundingClientRect();
        if (rect.width > 0) {
          const visDur = trackDurationRef.current / zoomLevelRef.current;
          if (e.clientX < rect.left + 8) {
            if (centerPlayheadRef.current) setCenterPlayheadPersisted(false);
            setViewport(zoomLevelRef.current, viewStartRef.current - visDur * 0.04, false);
          } else if (e.clientX > rect.right - 8) {
            if (centerPlayheadRef.current) setCenterPlayheadPersisted(false);
            setViewport(zoomLevelRef.current, viewStartRef.current + visDur * 0.04, false);
          }
        }
      }
      const sec = clientXToSec(e.clientX);
      const activeSnap: SelectionSnapMode = e.altKey ? "off" : selectionSnapRef.current;
      const fallbackBpm = detail.track.avg_bpm ?? 120;

      if (drag.edge === "intro" || drag.edge === "outro") {
        const anchorSec = drag.edge === "intro" ? drag.range.startSec : drag.range.endSec;
        const anchorBeatPos =
          drag.edge === "intro"
            ? (drag.range.startBeatPos ?? beatAtTime(detail.beat_times, anchorSec, fallbackBpm))
            : (drag.range.endBeatPos ?? beatAtTime(detail.beat_times, anchorSec, fallbackBpm));
        const { beats, effectiveSnap } = computeWingBeatsFromSec(
          drag.edge,
          sec,
          anchorSec,
          anchorBeatPos,
          detail.beat_times,
          detail.downbeat_indices,
          trackDurationSec,
          fallbackBpm,
          activeSnap
        );
        const curBeats =
          drag.edge === "intro" ? (drag.range.introBeats ?? 0) : (drag.range.outroBeats ?? 0);
        if (Math.abs(beats - curBeats) > 1e-4 || effectiveSnap !== drag.snapMode) {
          const nextRange: DraftRange = {
            ...drag.range,
            ...(drag.edge === "intro" ? { introBeats: beats } : { outroBeats: beats }),
          };
          const updated: DraftEdgeDragState = {
            ...drag,
            range: nextRange,
            snapMode: effectiveSnap,
          };
          draftEdgeDragRef.current = updated;
          setDraftEdgeDrag(updated);
        }
        return;
      }

      const nextBase = snapSelectionEdge(
        drag.edge,
        sec,
        drag.range,
        detail.beat_times,
        detail.downbeat_indices,
        trackDurationSec,
        activeSnap
      );
      const nextRange: DraftRange = {
        ...nextBase,
        introBeats: drag.range.introBeats,
        outroBeats: drag.range.outroBeats,
      };

      if (
        nextRange.startBeat !== drag.range.startBeat ||
        nextRange.endBeat !== drag.range.endBeat ||
        Math.abs(nextRange.startSec - drag.range.startSec) > 1e-4 ||
        Math.abs(nextRange.endSec - drag.range.endSec) > 1e-4 ||
        nextRange.usesExactBounds !== drag.range.usesExactBounds ||
        activeSnap !== drag.snapMode
      ) {
        const updated: DraftEdgeDragState = {
          ...drag,
          range: nextRange,
          snapMode: activeSnap,
        };
        draftEdgeDragRef.current = updated;
        setDraftEdgeDrag(updated);
      }
    };

    const finishDraftEdgeDrag = (e: React.PointerEvent<HTMLDivElement>, commit: boolean) => {
      e.stopPropagation();
      const drag = draftEdgeDragRef.current;
      if (!drag) return;
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
      draftEdgeDragRef.current = null;
      setDraftEdgeDrag(null);

      if (commit) {
        draftRangeRef.current = drag.range;
        setDraftRange(drag.range);
        if (drag.edge === "start" || drag.edge === "end") {
          setDraftName((prev) => {
            if (prev === "" || prev === lastAutoDraftNameRef.current) {
              const nextAuto = buildDefaultDraftName(drag.range, drag.snapMode === "off");
              lastAutoDraftNameRef.current = nextAuto;
              return nextAuto;
            }
            return prev;
          });
        }
        if (
          detail &&
          drag.edge === "start" &&
          Math.abs(drag.range.startSec - drag.origRange.startSec) > 1e-4
        ) {
          liveMeters.setTrackPlayheadPosition(drag.range.startSec);
          setLocalPlayheadSec(drag.range.startSec);
          trackAnchorRef.current = { sec: drag.range.startSec, atMs: performance.now() };
          lastTrackSecRef.current = drag.range.startSec;
          positionPlayheadEl(trackPlayheadRef.current, drag.range.startSec);
          paintReadoutDom(drag.range.startSec);
          void api
            .seekTrackPreview(detail.track.id, drag.range.startSec, activeStemsRef.current)
            .catch(() => {});
        }
      }
    };

    const handleEdgePointerDown = (
      edge: SelectionEdgeKind,
      e: React.PointerEvent<HTMLDivElement>
    ) => {
      if (!detail || !waveforms || !selectedLoop || e.button !== 0 || e.ctrlKey || !e.isPrimary) {
        return;
      }
      const hasLoopFreeBounds =
        typeof selectedLoop.start_sec === "number" &&
        Number.isFinite(selectedLoop.start_sec) &&
        typeof selectedLoop.end_sec === "number" &&
        Number.isFinite(selectedLoop.end_sec) &&
        selectedLoop.end_sec > selectedLoop.start_sec;
      if (detail.beat_times.length < 2 && !hasLoopFreeBounds) {
        return;
      }
      e.stopPropagation();
      e.preventDefault();
      e.currentTarget.setPointerCapture(e.pointerId);
      paintHoverDom(null);
      draftEdgeDragRef.current = null;
      setDraftEdgeDrag(null);
      draftRangeRef.current = null;
      setDraftRange(null);

      // Shift+drag on the left or right loop handle pulls out a separate Intro (left) or Outro (right)!
      const resolvedEdge: SelectionEdgeKind =
        e.shiftKey && edge === "start"
          ? "intro"
          : e.shiftKey && edge === "end"
            ? "outro"
            : edge;

      const fallbackBpm = detail.track.avg_bpm ?? 120;
      const origStartSec = hasLoopFreeBounds
        ? selectedLoop.start_sec!
        : timeAtBeat(detail.beat_times, selectedLoop.start_beat, fallbackBpm);
      const origEndSec = hasLoopFreeBounds
        ? selectedLoop.end_sec!
        : timeAtBeat(detail.beat_times, selectedLoop.end_beat, fallbackBpm);
      const origRange: SnappedSelectionRange = {
        startSec: Math.max(0, Math.min(trackDurationSec, origStartSec)),
        endSec: Math.min(trackDurationSec, Math.max(origStartSec + 0.01, origEndSec)),
        startBeat: selectedLoop.start_beat,
        endBeat: selectedLoop.end_beat,
        startBeatPos: hasLoopFreeBounds ? null : selectedLoop.start_beat,
        endBeatPos: hasLoopFreeBounds ? null : selectedLoop.end_beat,
        usesExactBounds: hasLoopFreeBounds,
      };
      const origIntroBeats = Math.max(0, selectedLoop.intro_beats ?? 0);
      const origOutroBeats = Math.max(0, selectedLoop.outro_beats ?? 0);
      const nextDrag: LoopEdgeDragState = {
        loopId: selectedLoop.id,
        edge: resolvedEdge,
        origRange,
        range: origRange,
        origIntroBeats,
        origOutroBeats,
        introBeats: origIntroBeats,
        outroBeats: origOutroBeats,
        snapMode: e.altKey ? "off" : selectionSnapRef.current,
      };
      edgeDragRef.current = nextDrag;
      setEdgeDrag(nextDrag);
    };

    const handleEdgePointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
      e.stopPropagation();
      paintHoverDom(null);
      const drag = edgeDragRef.current;
      if (!drag || !detail || !selectedLoop || drag.loopId !== selectedLoop.id) return;
      if (zoomLevelRef.current > 1.005 && waveformWrapRef.current) {
        const rect = waveformWrapRef.current.getBoundingClientRect();
        if (rect.width > 0) {
          const visDur = trackDurationRef.current / zoomLevelRef.current;
          if (e.clientX < rect.left + 8) {
            if (centerPlayheadRef.current) setCenterPlayheadPersisted(false);
            setViewport(zoomLevelRef.current, viewStartRef.current - visDur * 0.04, false);
          } else if (e.clientX > rect.right - 8) {
            if (centerPlayheadRef.current) setCenterPlayheadPersisted(false);
            setViewport(zoomLevelRef.current, viewStartRef.current + visDur * 0.04, false);
          }
        }
      }
      const sec = clientXToSec(e.clientX);
      const activeSnap: SelectionSnapMode = e.altKey ? "off" : selectionSnapRef.current;
      const fallbackBpm = detail.track.avg_bpm ?? 120;

      if (drag.edge === "intro" || drag.edge === "outro") {
        const anchorSec = drag.edge === "intro" ? drag.range.startSec : drag.range.endSec;
        const anchorBeatPos =
          drag.edge === "intro"
            ? (drag.range.startBeatPos ?? beatAtTime(detail.beat_times, anchorSec, fallbackBpm))
            : (drag.range.endBeatPos ?? beatAtTime(detail.beat_times, anchorSec, fallbackBpm));
        const { beats, effectiveSnap } = computeWingBeatsFromSec(
          drag.edge,
          sec,
          anchorSec,
          anchorBeatPos,
          detail.beat_times,
          detail.downbeat_indices,
          trackDurationSec,
          fallbackBpm,
          activeSnap
        );
        const curBeats = drag.edge === "intro" ? drag.introBeats : drag.outroBeats;
        if (Math.abs(beats - curBeats) > 1e-4 || effectiveSnap !== drag.snapMode) {
          const updated: LoopEdgeDragState = {
            ...drag,
            introBeats: drag.edge === "intro" ? beats : drag.introBeats,
            outroBeats: drag.edge === "outro" ? beats : drag.outroBeats,
            snapMode: effectiveSnap,
          };
          edgeDragRef.current = updated;
          setEdgeDrag(updated);
        }
        return;
      }

      const pickupSec =
        drag.edge === "start" && drag.introBeats <= 1e-4 ? selectedLoop.pickup_ms / 1000 : 0;
      const nextRange = snapSelectionEdge(
        drag.edge,
        sec + pickupSec,
        drag.range,
        detail.beat_times,
        detail.downbeat_indices,
        trackDurationSec,
        activeSnap
      );

      if (
        nextRange.startBeat !== drag.range.startBeat ||
        nextRange.endBeat !== drag.range.endBeat ||
        Math.abs(nextRange.startSec - drag.range.startSec) > 1e-4 ||
        Math.abs(nextRange.endSec - drag.range.endSec) > 1e-4 ||
        nextRange.usesExactBounds !== drag.range.usesExactBounds ||
        activeSnap !== drag.snapMode
      ) {
        const updated: LoopEdgeDragState = {
          ...drag,
          range: nextRange,
          snapMode: activeSnap,
        };
        edgeDragRef.current = updated;
        setEdgeDrag(updated);
      }
    };

    const finishEdgeDrag = (e: React.PointerEvent<HTMLDivElement>, commit: boolean) => {
      e.stopPropagation();
      const drag = edgeDragRef.current;
      if (!drag) return;
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
      edgeDragRef.current = null;
      setEdgeDrag(null);

      if (drag.edge === "intro" || drag.edge === "outro") {
        const wingChanged =
          drag.edge === "intro"
            ? Math.abs(drag.introBeats - drag.origIntroBeats) > 1e-4
            : Math.abs(drag.outroBeats - drag.origOutroBeats) > 1e-4;
        if (commit && wingChanged) {
          if (drag.edge === "intro") {
            void handleUpdateSelectedLoop(
              drag.introBeats > 1e-4
                ? { intro_beats: drag.introBeats, pickup_ms: 0 }
                : { intro_beats: 0 },
              { playFromStart: true }
            );
          } else {
            void handleUpdateSelectedLoop(
              { outro_beats: drag.outroBeats },
              { playFromStart: false }
            );
          }
        }
        return;
      }

      const changed =
        drag.range.startBeat !== drag.origRange.startBeat ||
        drag.range.endBeat !== drag.origRange.endBeat ||
        Math.abs(drag.range.startSec - drag.origRange.startSec) > 1e-4 ||
        Math.abs(drag.range.endSec - drag.origRange.endSec) > 1e-4 ||
        drag.range.usesExactBounds !== drag.origRange.usesExactBounds;

      if (commit && changed) {
        const beatSpan =
          drag.range.startBeatPos !== null &&
          drag.range.endBeatPos !== null &&
          drag.range.endBeatPos > drag.range.startBeatPos
            ? drag.range.endBeatPos - drag.range.startBeatPos
            : Math.max(1, drag.range.endBeat - drag.range.startBeat);
        const barCount = Math.max(1, Math.round(beatSpan / 4));
        const endBeat = Math.max(drag.range.startBeat + 1, drag.range.endBeat);
        void handleUpdateSelectedLoop(
          drag.range.usesExactBounds
            ? {
                start_beat: drag.range.startBeat,
                end_beat: endBeat,
                bar_count: barCount,
                start_sec: drag.range.startSec,
                end_sec: drag.range.endSec,
              }
            : {
                start_beat: drag.range.startBeat,
                end_beat: endBeat,
                bar_count: barCount,
              },
          { playFromStart: true }
        );
      }
    };

    const handleSaveSections = useCallback(
      async (nextSections: SectionDto[]) => {
        const cur = detailRef.current;
        if (!cur) return;
        const trackId = cur.track.id;

        // Optimistically update sections only — section edits never touch the sample deck
        mutateDetail((prev) => ({
          ...prev,
          sections: nextSections,
        }));

        try {
          const updated = await api.updateSections(trackId, nextSections);
          if (detailRef.current?.track.id === trackId) {
            detailRef.current = updated;
            cacheSetBounded(detailCache, trackId, updated);
            setDetail(updated);
          }
        } catch (e) {
          onNotify(`Failed to save sections: ${String(e)}`);
          if (detailRef.current?.track.id === trackId) {
            void refreshDetailOnly(trackId);
          }
        }
      },
      [mutateDetail, onNotify, refreshDetailOnly]
    );

    const displaySections = useMemo(
      () => (sectionDrag?.activated ? sectionDrag.draftSections : (detail?.sections ?? [])),
      [sectionDrag, detail?.sections]
    );

    const displaySectionLabels = useMemo(
      () => formatSectionDisplayLabels(displaySections),
      [displaySections]
    );

    // Geometry for draggable phrase section bars & boundary seams in the top header strip
    const sectionOverlayLayout = useMemo(() => {
      if (!detail || !waveforms || displaySections.length === 0) {
        return { bars: [], boundaries: [] };
      }
      const dur = trackDurationSec;
      const vStart = clampedViewStartSec;
      const vDur = visibleDurationSec;
      const width = canvasWidth;
      const secToX = (s: number) => ((s - vStart) / vDur) * width;

      const bars = displaySections.map((sec, idx) => {
        const { startSec, endSec } = getSectionTimeBounds(sec, detail.beat_times, dur);
        const rawX0 = secToX(startSec);
        const rawX1 = secToX(endSec);
        const visible = rawX1 > 0 && rawX0 < width;
        const drawX0 = Math.max(0, rawX0);
        const drawX1 = Math.min(width, rawX1);
        return {
          idx,
          sec,
          startSec,
          endSec,
          visible,
          leftPx: drawX0,
          widthPx: Math.max(1, drawX1 - drawX0),
        };
      });

      const rawHandles = computeSectionBoundaries(displaySections, detail.beat_times, dur);
      const rawXs = rawHandles.map((h) => secToX(h.sec));
      const boundaries = rawHandles.map((handle, i) => {
        const x = rawXs[i];
        const prevDist = i > 0 ? Math.abs(x - rawXs[i - 1]) : Infinity;
        const nextDist = i + 1 < rawXs.length ? Math.abs(rawXs[i + 1] - x) : Infinity;
        const minNeighborDist = Math.min(prevDist, nextDist);
        const hitW = Math.min(14, Math.max(6, Math.floor(minNeighborDist * 0.75)));
        const isActive = Boolean(
          sectionDrag?.activated &&
            sectionDrag.kind === "boundary" &&
            sectionDrag.handleKey === handle.key
        );
        const visible = isActive || (x >= -10 && x <= width + 10);
        const leftPx = Math.max(0, Math.min(width - hitW, x - hitW / 2));
        const visualOffset = Math.max(0, Math.min(hitW, x - leftPx));
        return {
          handle,
          x,
          hitW,
          leftPx,
          visualOffset,
          visible,
          isActive,
        };
      });

      return { bars, boundaries };
    }, [
      detail,
      waveforms,
      displaySections,
      trackDurationSec,
      clampedViewStartSec,
      visibleDurationSec,
      canvasWidth,
      sectionDrag,
    ]);

    const autoPanViewportNearEdge = (clientX: number) => {
      if (zoomLevelRef.current > 1.005 && waveformWrapRef.current) {
        const rect = waveformWrapRef.current.getBoundingClientRect();
        if (rect.width > 0) {
          const visDur = trackDurationRef.current / zoomLevelRef.current;
          if (clientX < rect.left + 8) {
            if (centerPlayheadRef.current) setCenterPlayheadPersisted(false);
            setViewport(zoomLevelRef.current, viewStartRef.current - visDur * 0.04, false);
          } else if (clientX > rect.right - 8) {
            if (centerPlayheadRef.current) setCenterPlayheadPersisted(false);
            setViewport(zoomLevelRef.current, viewStartRef.current + visDur * 0.04, false);
          }
        }
      }
    };

    const handleSectionBoundaryPointerDown = (
      handle: SectionBoundaryHandle,
      e: React.PointerEvent<HTMLDivElement>
    ) => {
      if (
        !detail ||
        !waveforms ||
        detail.sections.length === 0 ||
        e.button !== 0 ||
        e.ctrlKey ||
        !e.isPrimary
      ) {
        return;
      }
      setSectionContextMenu(null);
      e.stopPropagation();
      e.preventDefault();
      e.currentTarget.setPointerCapture(e.pointerId);
      paintHoverDom(null);
      const snapMode: "bar" | "beat" =
        e.shiftKey && detail.downbeat_indices.length >= 2 ? "bar" : "beat";
      const nextDrag: SectionDragState = {
        kind: "boundary",
        handleKey: handle.key,
        leftIdx: handle.leftIdx,
        rightIdx: handle.rightIdx,
        moveIdx: null,
        origSections: detail.sections,
        draftSections: detail.sections,
        startClientX: e.clientX,
        startPointerSec: handle.sec,
        activeBeat: handle.beat,
        activeSec: handle.sec,
        snapMode,
        activated: true,
      };
      sectionDragRef.current = nextDrag;
      setSectionDrag(nextDrag);
    };

    const handleSectionBoundaryPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
      e.stopPropagation();
      paintHoverDom(null);
      const drag = sectionDragRef.current;
      if (!drag || drag.kind !== "boundary" || !detail) return;
      autoPanViewportNearEdge(e.clientX);
      const sec = clientXToSec(e.clientX);
      const result = applySectionBoundaryDrag(
        drag.origSections,
        drag.leftIdx,
        drag.rightIdx,
        sec,
        detail.beat_times,
        detail.downbeat_indices,
        trackDurationSec,
        e.shiftKey
      );
      if (
        result.beat !== drag.activeBeat ||
        Math.abs(result.sec - drag.activeSec) > 1e-4 ||
        result.snapMode !== drag.snapMode
      ) {
        const updated: SectionDragState = {
          ...drag,
          draftSections: result.sections,
          activeBeat: result.beat,
          activeSec: result.sec,
          snapMode: result.snapMode,
        };
        sectionDragRef.current = updated;
        setSectionDrag(updated);
      }
    };

    const finishSectionBoundaryDrag = (
      e: React.PointerEvent<HTMLDivElement>,
      commit: boolean
    ) => {
      e.stopPropagation();
      const drag = sectionDragRef.current;
      if (!drag || drag.kind !== "boundary") return;
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
      sectionDragRef.current = null;
      setSectionDrag(null);
      if (commit && !sectionsEqual(drag.origSections, drag.draftSections)) {
        void handleSaveSections(drag.draftSections);
      }
    };

    const handleSectionBodyPointerDown = (
      secIdx: number,
      e: React.PointerEvent<HTMLDivElement>
    ) => {
      if (
        !detail ||
        !waveforms ||
        !detail.sections[secIdx] ||
        e.button !== 0 ||
        e.ctrlKey ||
        !e.isPrimary
      ) {
        return;
      }
      setSectionContextMenu(null);
      e.stopPropagation();
      e.preventDefault();
      e.currentTarget.setPointerCapture(e.pointerId);
      const targetSecObj = detail.sections[secIdx];
      const bounds = getSectionTimeBounds(targetSecObj, detail.beat_times, trackDurationSec);
      const pointerSec = clientXToSec(e.clientX);
      const nextDrag: SectionDragState = {
        kind: "move",
        handleKey: `move-${secIdx}`,
        leftIdx: null,
        rightIdx: null,
        moveIdx: secIdx,
        origSections: detail.sections,
        draftSections: detail.sections,
        startClientX: e.clientX,
        startPointerSec: pointerSec,
        activeBeat: targetSecObj.start_beat,
        activeSec: bounds.startSec,
        activeEndBeat: targetSecObj.end_beat,
        activeEndSec: bounds.endSec,
        snapMode: e.shiftKey && detail.downbeat_indices.length >= 2 ? "bar" : "beat",
        activated: false,
      };
      sectionDragRef.current = nextDrag;
    };

    const handleSectionBodyPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
      e.stopPropagation();
      const drag = sectionDragRef.current;
      if (!drag || drag.kind !== "move" || drag.moveIdx === null || !detail) {
        lastPointerClientXRef.current = e.clientX;
        paintHoverDom(clientXToSec(e.clientX));
        return;
      }
      if (!drag.activated) {
        if (Math.abs(e.clientX - drag.startClientX) < SECTION_MOVE_ACTIVATION_PX) {
          return;
        }
        paintHoverDom(null);
      }
      autoPanViewportNearEdge(e.clientX);
      const curSec = clientXToSec(e.clientX);
      const deltaSec = curSec - drag.startPointerSec;
      const result = applySectionMoveDrag(
        drag.origSections,
        drag.moveIdx,
        deltaSec,
        detail.beat_times,
        detail.downbeat_indices,
        trackDurationSec,
        e.shiftKey
      );
      if (
        !drag.activated ||
        result.startBeat !== drag.activeBeat ||
        result.endBeat !== drag.activeEndBeat ||
        Math.abs(result.startSec - drag.activeSec) > 1e-4 ||
        result.snapMode !== drag.snapMode
      ) {
        const updated: SectionDragState = {
          ...drag,
          activated: true,
          draftSections: result.sections,
          activeBeat: result.startBeat,
          activeSec: result.startSec,
          activeEndBeat: result.endBeat,
          activeEndSec: result.endSec,
          snapMode: result.snapMode,
        };
        sectionDragRef.current = updated;
        setSectionDrag(updated);
      }
    };

    const finishSectionBodyDrag = (e: React.PointerEvent<HTMLDivElement>, commit: boolean) => {
      e.stopPropagation();
      const drag = sectionDragRef.current;
      if (!drag || drag.kind !== "move") return;
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
      sectionDragRef.current = null;
      setSectionDrag(null);
      if (!drag.activated) {
        if (commit) {
          const clickSec = clientXToSec(e.clientX);
          const currentDraft = draftRangeRef.current;
          if (currentDraft && (clickSec < currentDraft.startSec || clickSec > currentDraft.endSec)) {
            draftEdgeDragRef.current = null;
            setDraftEdgeDrag(null);
            draftRangeRef.current = null;
            setDraftRange(null);
          }
          seekTrackToSec(clickSec);
        }
        return;
      }
      if (commit && !sectionsEqual(drag.origSections, drag.draftSections)) {
        void handleSaveSections(drag.draftSections);
      }
    };

    const handleSectionBarContextMenu = (e: React.MouseEvent<HTMLDivElement>) => {
      if (!detail || !waveforms) return;
      e.preventDefault();
      e.stopPropagation();
      paintHoverDom(null);
      const clickSec = clientXToSec(e.clientX);

      let targetSecIdx: number | null = null;
      const barEl = (e.target as HTMLElement | null)?.closest<HTMLElement>("[data-section-bar]");
      if (barEl && barEl.dataset.sectionBar !== undefined) {
        const parsed = Number(barEl.dataset.sectionBar);
        if (Number.isInteger(parsed) && parsed >= 0 && parsed < detail.sections.length) {
          targetSecIdx = parsed;
        }
      }
      if (targetSecIdx === null) {
        const foundIdx = detail.sections.findIndex((sec, i) => {
          const { startSec, endSec } = getSectionTimeBounds(
            sec,
            detail.beat_times,
            trackDurationSec
          );
          const isLast = i === detail.sections.length - 1;
          return clickSec >= startSec && (clickSec < endSec || (isLast && clickSec <= endSec));
        });
        if (foundIdx >= 0) targetSecIdx = foundIdx;
      }

      const insertPlan = computeSectionInsertPlan(
        detail.sections,
        clickSec,
        detail.beat_times,
        detail.downbeat_indices,
        trackDurationSec,
        e.shiftKey
      );

      setLoopCardContextMenu(null);
      setSectionContextMenu({
        clientX: e.clientX,
        clientY: e.clientY,
        clickSec,
        targetSecIdx,
        insertPlan,
      });
    };

    const sectionContextMenuAnchor = useMemo(() => {
      if (!sectionContextMenu) return null;
      const { clientX, clientY } = sectionContextMenu;
      return {
        getBoundingClientRect: () => ({
          x: clientX,
          y: clientY,
          top: clientY,
          left: clientX,
          right: clientX,
          bottom: clientY,
          width: 0,
          height: 0,
          toJSON: () => ({}),
        }),
      };
    }, [sectionContextMenu]);

    const loopCardContextMenuAnchor = useMemo(() => {
      if (!loopCardContextMenu) return null;
      const { clientX, clientY } = loopCardContextMenu;
      return {
        getBoundingClientRect: () => ({
          x: clientX,
          y: clientY,
          top: clientY,
          left: clientX,
          right: clientX,
          bottom: clientY,
          width: 0,
          height: 0,
          toJSON: () => ({}),
        }),
      };
    }, [loopCardContextMenu]);

    const handleAddSectionFromMenu = useCallback(
      (sectionType: string) => {
        const cur = detailRef.current;
        const menu = sectionContextMenu;
        setSectionContextMenu(null);
        if (!cur || !menu?.insertPlan) return;
        const nextSections = applySectionInsert(cur.sections, menu.insertPlan, sectionType);
        void handleSaveSections(nextSections);
      },
      [handleSaveSections, sectionContextMenu]
    );

    const handleChangeSectionTypeFromMenu = useCallback(
      (secIdx: number, sectionType: string) => {
        const cur = detailRef.current;
        setSectionContextMenu(null);
        if (!cur || !cur.sections[secIdx]) return;
        if (cur.sections[secIdx].label.toLowerCase() === sectionType.toLowerCase()) return;
        const nextSections = updateSectionLabel(cur.sections, secIdx, sectionType);
        void handleSaveSections(nextSections);
      },
      [handleSaveSections]
    );

    const handleDeleteSectionFromMenu = useCallback(
      (secIdx: number) => {
        const cur = detailRef.current;
        setSectionContextMenu(null);
        if (!cur || !cur.sections[secIdx]) return;
        const nextSections = deleteSectionAtIndex(cur.sections, secIdx);
        void handleSaveSections(nextSections);
      },
      [handleSaveSections]
    );

    const handleLabelInputChange = (val: string) => {
      setLabelDraft(val);
      if (!selectedLoop) return;
      const targetId = selectedLoop.id;
      mutateDetail((prev) => ({
        ...prev,
        loops: prev.loops.map((lp) => (lp.id === targetId ? { ...lp, label: val } : lp)),
      }));
      if (labelSaveTimerRef.current) clearTimeout(labelSaveTimerRef.current);
      labelSaveTimerRef.current = setTimeout(() => {
        void api.updateLoop({ id: targetId, label: val }).catch(() => {});
      }, 250);
    };

    const flushLabelInput = () => {
      if (labelSaveTimerRef.current) {
        clearTimeout(labelSaveTimerRef.current);
        labelSaveTimerRef.current = null;
      }
      if (!selectedLoop) return;
      void api.updateLoop({ id: selectedLoop.id, label: labelDraft }).catch(() => {});
    };

    const applyActiveStems = useCallback(
      (rawNext: StemType[]) => {
        const primary = selectedLoop?.stem_type ?? rawNext[0] ?? "drums";
        const canonical = canonicalizeActiveStems(primary, rawNext);
        setActiveStems(canonical);

        // Live 6ms click-free mute/unmute on whole-track playback
        void api.setTrackPreviewStems(canonical).catch(() => {});

        if (!selectedLoop || !detail) return;
        const targetId = selectedLoop.id;
        mutateDetail((prev) => ({
          ...prev,
          loops: prev.loops.map((lp) =>
            lp.id === targetId ? { ...lp, active_stems: canonical } : lp
          ),
        }));

        // Live 6ms click-free stem toggle if currently auditioning this loop!
        if (cuePreviewLoopId === targetId) {
          void api
            .setCuePreviewStems(canonical)
            .then((appliedLive) => {
              if (!appliedLive) {
                void startAudition(targetId);
              }
            })
            .catch(() => {});
        }

        void api
          .updateLoop({ id: targetId, active_stems: canonical })
          .then(() => {
            invalidateTrackLoopWaveforms(detail.track.id);
          })
          .catch((e) => {
            onNotify(`Failed to update loop stems: ${String(e)}`);
            void refreshDetailOnly(detail.track.id);
          });
      },
      [
        selectedLoop,
        detail,
        mutateDetail,
        cuePreviewLoopId,
        startAudition,
        onNotify,
        refreshDetailOnly,
        invalidateTrackLoopWaveforms,
      ]
    );

    const handleToggleStem = useCallback(
      (stem: StemType, solo = false) => {
        if (solo) {
          applyActiveStems([stem]);
          return;
        }
        const cur = activeStemsRef.current;
        if (cur.includes(stem)) {
          if (cur.length <= 1) {
            onNotify("Keep at least one stem active");
            return;
          }
          applyActiveStems(cur.filter((s) => s !== stem));
        } else {
          applyActiveStems([...cur, stem]);
        }
      },
      [applyActiveStems, onNotify]
    );

    const handleActivateAllStems = useCallback(() => {
      applyActiveStems([...STEM_TYPES]);
    }, [applyActiveStems]);

    const computeDefaultNewLoopBounds = useCallback(() => {
      if (!detail) return { startBeat: 0, endBeat: 16, barCount: 4 };
      const fallbackBeats = Math.max(
        16,
        Math.floor((Math.max(trackDurationSec, 30) * (detail.track.avg_bpm ?? 120)) / 60)
      );
      const maxBeat =
        detail.beat_times.length >= 2 ? detail.beat_times.length - 1 : fallbackBeats;
      const desiredBeats = Math.min(16, maxBeat);
      const refSec = lastTrackSecRef.current;

      const snapToDownbeat = (rawBeat: number) => {
        const clamped = Math.max(0, Math.min(Math.max(0, maxBeat - 1), rawBeat));
        const nearDownbeat = detail.downbeat_indices.find((db) => Math.abs(db - clamped) <= 1);
        return Math.min(Math.max(0, maxBeat - 1), nearDownbeat ?? clamped);
      };

      const clampStart = (sb: number) => {
        const maxStart = Math.max(0, maxBeat - desiredBeats);
        return Math.max(0, Math.min(maxStart, sb));
      };

      let candidateStart = clampStart(detail.downbeat_indices[0] ?? 0);
      if (refSec > 0.1 && detail.beat_times.length > 1) {
        const nearest = findNearestBeatIndex(detail.beat_times, refSec);
        candidateStart = clampStart(snapToDownbeat(nearest));
      }

      const isRangeTaken = (sb: number, eb: number) =>
        detail.loops.some(
          (lp) => Math.abs(lp.start_beat - sb) <= 1 && Math.abs(lp.end_beat - eb) <= 1
        );

      let startBeat = candidateStart;
      let endBeat = Math.min(maxBeat, Math.max(startBeat + 1, startBeat + desiredBeats));

      if (isRangeTaken(startBeat, endBeat) && maxBeat > desiredBeats) {
        const step = Math.max(4, desiredBeats);
        const candidates: number[] = [];
        for (let b = candidateStart + step; b + desiredBeats <= maxBeat; b += step) {
          candidates.push(clampStart(snapToDownbeat(b)));
        }
        for (let b = detail.downbeat_indices[0] ?? 0; b < candidateStart; b += step) {
          candidates.push(clampStart(snapToDownbeat(b)));
        }
        const freeStart = candidates.find((sb) => {
          const eb = Math.min(maxBeat, Math.max(sb + 1, sb + desiredBeats));
          return !isRangeTaken(sb, eb);
        });
        if (freeStart !== undefined) {
          startBeat = freeStart;
          endBeat = Math.min(maxBeat, Math.max(startBeat + 1, startBeat + desiredBeats));
        }
      }

      const barCount = Math.max(1, Math.round((endBeat - startBeat) / 4));
      return { startBeat, endBeat, barCount };
    }, [detail, trackDurationSec]);

    const handleCreateSampleInSlot = useCallback(
      async (slotIdx: number, stemsOverride?: StemType[]) => {
        if (!detail || creatingSlotIdx !== null) return;
        setCreatingSlotIdx(slotIdx);
        draftEdgeDragRef.current = null;
        setDraftEdgeDrag(null);
        draftRangeRef.current = null;
        setDraftRange(null);

        const { startBeat, endBeat, barCount } = computeDefaultNewLoopBounds();
        const checked =
          stemsOverride && stemsOverride.length > 0
            ? stemsOverride
            : activeStemsRef.current.length > 0
              ? activeStemsRef.current
              : [...STEM_TYPES];
        const primaryStem: StemType = checked[0] ?? "drums";
        const finalStems = canonicalizeActiveStems(primaryStem, checked);
        const beatSpan = Math.max(1, endBeat - startBeat);
        const label = `${formatActiveStemsShort(finalStems)} · ${formatLoopBarsShort(
          beatSpan,
          barCount
        )}`;

        try {
          if (cuePreviewLoopId || pendingAuditionId) {
            void stopAudition();
          }

          const id = await api.createCustomLoop({
            track_id: detail.track.id,
            stem_type: primaryStem,
            label,
            start_beat: startBeat,
            end_beat: endBeat,
            bar_count: barCount,
            pickup_ms: 0,
            lyrics_text: null,
            active_stems: finalStems,
            key_sync: finalStems.every((s) => s === "drums") ? false : true,
            play_mode: "loop",
            prep_slot: slotIdx,
          });

          setSelectedLoopId(id);
          setActiveStems(finalStems);

          const startSec = getBeatTimeSec(
            detail.beat_times,
            startBeat,
            detail.track.avg_bpm ?? 120
          );
          const endSec = getBeatTimeSec(detail.beat_times, endBeat, detail.track.avg_bpm ?? 120);
          const now = performance.now();
          seekGuardUntilRef.current = now + 200;
          liveMeters.setTrackPlayheadPosition(startSec);
          setLocalPlayheadSec(startSec);
          trackAnchorRef.current = { sec: startSec, atMs: now };
          lastTrackSecRef.current = startSec;
          positionPlayheadEl(trackPlayheadRef.current, startSec);
          if (minimapPlayheadRef.current && trackDurationSec > 0) {
            minimapPlayheadRef.current.style.left = `${Math.max(
              0,
              Math.min(100, (startSec / trackDurationSec) * 100)
            )}%`;
          }
          paintReadoutDom(startSec);

          // Pan zoomed viewport if the newly created 16-beat selection is off-screen
          if (zoomLevelRef.current > 1.005 && trackDurationRef.current > 0) {
            const visDur = trackDurationRef.current / zoomLevelRef.current;
            const vStart = viewStartRef.current;
            const vEnd = vStart + visDur;
            if (startSec < vStart || endSec > vEnd) {
              const midSec = (startSec + endSec) * 0.5;
              setViewport(zoomLevelRef.current, midSec - visDur * 0.5, true);
            }
          }

          // Fast SQLite metadata refresh ONLY — waveforms stay intact, ZERO decoding!
          await refreshDetailOnly(detail.track.id);
          onRefreshLibrary();
          onNotify(
            `Started ${beatSpan}-beat sample in Slot #${slotIdx + 1} (b${startBeat}–b${endBeat})`
          );
        } catch (e) {
          onNotify(`Failed to create sample: ${String(e)}`);
        } finally {
          setCreatingSlotIdx(null);
        }
      },
      [
        detail,
        creatingSlotIdx,
        computeDefaultNewLoopBounds,
        cuePreviewLoopId,
        pendingAuditionId,
        stopAudition,
        trackDurationSec,
        positionPlayheadEl,
        paintReadoutDom,
        setViewport,
        refreshDetailOnly,
        onRefreshLibrary,
        onNotify,
      ]
    );

    const handleCreateLoopFromCheckedStems = async () => {
      if (!detail) return;
      const emptySlot = prepSlotLayoutRef.current.firstEmptySlot;
      if (emptySlot === null) {
        onNotify("All 16 sample slots are full. Delete a sample first.");
        return;
      }
      await handleCreateSampleInSlot(emptySlot);
    };

    const handleCreateSampleFromDraft = async (loadToTarget = false) => {
      if (!detail || !draftRange || creatingSample) return;
      const emptySlot = prepSlotLayoutRef.current.firstEmptySlot;
      if (emptySlot === null) {
        onNotify("All 16 sample slots are full. Delete a sample first.");
        return;
      }
      setCreatingSample(true);
      try {
        const checked =
          activeStemsRef.current.length > 0 ? activeStemsRef.current : [...STEM_TYPES];
        const primaryStem: StemType = checked[0] ?? "instrumental";
        const finalStems = canonicalizeActiveStems(primaryStem, checked);
        const hasGridSpan =
          draftRange.startBeatPos !== null &&
          draftRange.endBeatPos !== null &&
          draftRange.endBeatPos > draftRange.startBeatPos;
        const beatSpan = hasGridSpan
          ? draftRange.endBeatPos! - draftRange.startBeatPos!
          : Math.max(1, draftRange.endBeat - draftRange.startBeat);
        const barCount = Math.max(1, Math.round(beatSpan / 4));
        const label =
          draftName.trim() ||
          `${
            finalStems.length === STEM_TYPES.length
              ? "Full Mix"
              : finalStems.length === 1
                ? STEM_META[finalStems[0]].label
                : formatActiveStemsShort(finalStems)
          } · ${
            !hasGridSpan || isFreeTimeSnap
              ? `${(draftRange.endSec - draftRange.startSec).toFixed(1)}s`
              : formatLoopBarsShort(beatSpan, barCount)
          }`;

        const id = await api.createCustomLoop({
          track_id: detail.track.id,
          stem_type: primaryStem,
          label,
          start_beat: draftRange.startBeat,
          end_beat: Math.max(draftRange.startBeat + 1, draftRange.endBeat),
          bar_count: barCount,
          pickup_ms: 0,
          intro_beats: draftRange.introBeats && draftRange.introBeats > 1e-4 ? draftRange.introBeats : 0,
          outro_beats: draftRange.outroBeats && draftRange.outroBeats > 1e-4 ? draftRange.outroBeats : 0,
          lyrics_text: null,
          active_stems: finalStems,
          key_sync: finalStems.every((s) => s === "drums") ? false : draftKeySync,
          play_mode: draftPlayMode,
          quantize_oneshot: draftPlayMode === "one_shot" ? draftQuantizeOneshot : false,
          warp_enabled: draftPlayMode === "one_shot" ? draftWarpEnabled : true,
          start_sec: draftRange.usesExactBounds ? draftRange.startSec : null,
          end_sec: draftRange.usesExactBounds ? draftRange.endSec : null,
          prep_slot: emptySlot,
        });

        setSelectedLoopId(id);
        setDraftRange(null);
        setDraftName("");
        await refreshDetailOnly(detail.track.id);
        onRefreshLibrary();

        if (loadToTarget && targetSlot) {
          await api.loadSampleToSlot(targetSlot.lane, targetSlot.slot, id);
          onNotify(
            `Saved "${label}" → Lane ${targetSlot.lane + 1} · Slot #${getBlockSlotNumber(targetSlot.lane, targetSlot.slot)}`
          );
          onSampleLoadedToTargetSlot?.();
        } else {
          onNotify(
            `Added ${draftPlayMode === "one_shot" ? "one-shot" : "loop"} sample "${label}" in Slot #${emptySlot + 1}`
          );
        }
      } catch (e) {
        onNotify(`Failed to create sample: ${String(e)}`);
      } finally {
        setCreatingSample(false);
      }
    };

    const handleLoadSelectedToTargetSlot = async () => {
      if (!selectedLoop || !targetSlot) return;
      try {
        await api.loadSampleToSlot(targetSlot.lane, targetSlot.slot, selectedLoop.id);
        onNotify(
          `Loaded "${selectedLoop.label}" → Lane ${targetSlot.lane + 1} · Slot #${getBlockSlotNumber(targetSlot.lane, targetSlot.slot)}`
        );
        onSampleLoadedToTargetSlot?.();
      } catch (e) {
        onNotify(`Failed to load sample to slot: ${String(e)}`);
      }
    };

    useEffect(() => {
      return () => {
        setLoopCardContextMenu(null);
        cleanupSlotDragRef.current?.();
      };
    }, [activeTrackId]);

    const handleMoveOrSwapPrepSlot = useCallback(
      async (srcSlot: number, dstSlot: number) => {
        if (!detail || srcSlot === dstSlot || srcSlot < 0 || dstSlot < 0) return;
        const layout = prepSlotLayoutRef.current;
        const srcLoop = layout.loopBySlot.get(srcSlot);
        if (!srcLoop) return;
        const dstLoop = layout.loopBySlot.get(dstSlot) ?? null;

        const nextSlotById = new Map<string, number>();
        for (const [id, sIdx] of layout.slotByLoopId.entries()) {
          nextSlotById.set(id, sIdx);
        }
        nextSlotById.set(srcLoop.id, dstSlot);
        if (dstLoop) {
          nextSlotById.set(dstLoop.id, srcSlot);
        }

        // Optimistic UI update — instant pad move/swap with ZERO waveform reload!
        mutateDetail((prev) => ({
          ...prev,
          loops: prev.loops.map((lp) => {
            const nextSlot = nextSlotById.get(lp.id);
            return nextSlot !== undefined ? { ...lp, prep_slot: nextSlot } : lp;
          }),
        }));

        const assignments = Array.from(nextSlotById.entries()).map(([id, prep_slot]) => ({
          id,
          prep_slot,
        }));

        try {
          await api.setPrepSlots(detail.track.id, assignments);
          onNotify(
            dstLoop
              ? `Swapped “${srcLoop.label}” ↔ Slot #${dstSlot + 1}`
              : `Moved “${srcLoop.label}” → Slot #${dstSlot + 1}`
          );
        } catch (e) {
          onNotify(`Failed to move sample: ${String(e)}`);
          void refreshDetailOnly(detail.track.id);
        }
      },
      [detail, mutateDetail, onNotify, refreshDetailOnly]
    );

    const handleStartSlotDrag = useCallback(
      (sourceSlot: number, loopId: string, e: React.PointerEvent<HTMLDivElement>) => {
        if (e.button !== 0) return;
        const targetEl = e.target as HTMLElement | null;
        if (
          targetEl?.closest(
            'button, [role="menu"], [role="menuitem"], [data-slot="dropdown-menu-trigger"], [data-slot="dropdown-menu-content"]'
          )
        ) {
          return;
        }

        setLoopCardContextMenu(null);
        cleanupSlotDragRef.current?.();

        const cardEl = e.currentTarget;
        const gridEl = cardEl.closest<HTMLElement>("[data-prep-slot-grid]");
        const scrollEl = findScrollableAncestor(gridEl ?? cardEl);
        const startX = e.clientX;
        const startY = e.clientY;

        let activated = false;
        let currentTargetSlot: number | null = null;
        let currentIsSwap = false;
        let currentIsDelete = false;
        let lastClientX = startX;
        let lastClientY = startY;
        let autoScrollRaf: number | null = null;

        const hitTestSlot = (
          clientX: number,
          clientY: number
        ): { slot: number; isSwap: boolean } | null => {
          const el = document.elementFromPoint(clientX, clientY);
          const slotEl = el?.closest<HTMLElement>("[data-prep-slot]");
          if (!slotEl) return null;
          const rawSlot = Number(slotEl.dataset.prepSlot);
          if (!Number.isInteger(rawSlot) || rawSlot < 0 || rawSlot === sourceSlot) return null;
          return {
            slot: rawSlot,
            isSwap: prepSlotLayoutRef.current.loopBySlot.has(rawSlot),
          };
        };

        const updateDragVisuals = (clientX: number, clientY: number) => {
          positionPrepGhost(prepSlotGhostRef.current, clientX, clientY);
          const overDelete = isPointerOverDeleteDropzone(clientX, clientY);
          const hit = overDelete ? null : hitTestSlot(clientX, clientY);
          const nextSlot = hit?.slot ?? null;
          const nextSwap = hit?.isSwap ?? false;
          if (
            nextSlot !== currentTargetSlot ||
            nextSwap !== currentIsSwap ||
            overDelete !== currentIsDelete ||
            !prepSlotGhostRef.current
          ) {
            currentTargetSlot = nextSlot;
            currentIsSwap = nextSwap;
            currentIsDelete = overDelete;
            setSlotDrag({
              sourceSlot,
              loopId,
              targetSlot: nextSlot,
              isSwap: nextSwap,
              isDelete: overDelete,
              pointerX: clientX,
              pointerY: clientY,
            });
          }
        };

        const stopAutoScroll = () => {
          if (autoScrollRaf !== null) {
            window.cancelAnimationFrame(autoScrollRaf);
            autoScrollRaf = null;
          }
        };

        const tickAutoScroll = () => {
          if (!activated || !scrollEl || currentIsDelete) {
            autoScrollRaf = null;
            return;
          }
          const rect = scrollEl.getBoundingClientRect();
          const edgeZone = 32;
          let delta = 0;
          if (lastClientY >= rect.top && lastClientY < rect.top + edgeZone) {
            delta = -Math.ceil(((rect.top + edgeZone - lastClientY) / edgeZone) * 8);
          } else if (lastClientY <= rect.bottom && lastClientY > rect.bottom - edgeZone) {
            delta = Math.ceil(((lastClientY - (rect.bottom - edgeZone)) / edgeZone) * 8);
          }
          if (delta !== 0) {
            const prevTop = scrollEl.scrollTop;
            scrollEl.scrollTop += delta;
            if (scrollEl.scrollTop !== prevTop) {
              updateDragVisuals(lastClientX, lastClientY);
            }
            autoScrollRaf = window.requestAnimationFrame(tickAutoScroll);
          } else {
            autoScrollRaf = null;
          }
        };

        const suppressNextClick = () => {
          lastSlotDragEndAtRef.current = performance.now();
          const blocker = (clickEvent: MouseEvent) => {
            clickEvent.preventDefault();
            clickEvent.stopPropagation();
          };
          window.addEventListener("click", blocker, true);
          window.setTimeout(() => {
            window.removeEventListener("click", blocker, true);
          }, 150);
        };

        const cleanup = () => {
          stopAutoScroll();
          window.removeEventListener("pointermove", onMove);
          window.removeEventListener("pointerup", onUp);
          window.removeEventListener("pointercancel", onCancel);
          window.removeEventListener("keydown", onKeyDown);
          window.removeEventListener("blur", cancelDrag);
          document.body.style.cursor = "";
          document.body.style.userSelect = "";
          cleanupSlotDragRef.current = null;
        };

        const cancelDrag = () => {
          cleanup();
          if (activated) {
            suppressNextClick();
            setSlotDrag(null);
          }
        };

        const onKeyDown = (ev: KeyboardEvent) => {
          if (ev.key === "Escape") {
            ev.preventDefault();
            cancelDrag();
          }
        };

        const onMove = (ev: PointerEvent) => {
          lastClientX = ev.clientX;
          lastClientY = ev.clientY;
          if (!activated) {
            if (Math.hypot(ev.clientX - startX, ev.clientY - startY) < SLOT_DRAG_ACTIVATION_PX) {
              return;
            }
            activated = true;
            document.body.style.cursor = "grabbing";
            document.body.style.userSelect = "none";
            const hit = hitTestSlot(ev.clientX, ev.clientY);
            currentTargetSlot = hit?.slot ?? null;
            currentIsSwap = hit?.isSwap ?? false;
            currentIsDelete = false;
            setSlotDrag({
              sourceSlot,
              loopId,
              targetSlot: currentTargetSlot,
              isSwap: currentIsSwap,
              isDelete: false,
              pointerX: ev.clientX,
              pointerY: ev.clientY,
            });
            return;
          }
          updateDragVisuals(ev.clientX, ev.clientY);
          if (scrollEl && autoScrollRaf === null && !currentIsDelete) {
            const rect = scrollEl.getBoundingClientRect();
            const inTopEdge = ev.clientY >= rect.top && ev.clientY < rect.top + 32;
            const inBottomEdge = ev.clientY <= rect.bottom && ev.clientY > rect.bottom - 32;
            if (inTopEdge || inBottomEdge) {
              autoScrollRaf = window.requestAnimationFrame(tickAutoScroll);
            }
          }
        };

        const onUp = (ev: PointerEvent) => {
          cleanup();
          if (!activated) return;

          suppressNextClick();
          const droppedOnDelete = isPointerOverDeleteDropzone(ev.clientX, ev.clientY);
          const finalHit = droppedOnDelete ? null : hitTestSlot(ev.clientX, ev.clientY);
          const finalTargetSlot = droppedOnDelete ? null : (finalHit?.slot ?? currentTargetSlot);
          setSlotDrag(null);

          if (droppedOnDelete) {
            const targetLoop = detailRef.current?.loops.find((l) => l.id === loopId);
            if (targetLoop) {
              void handleDeleteLoopRef.current?.(targetLoop);
              onNotify(`Deleted “${targetLoop.label}”`);
            }
            return;
          }

          if (finalTargetSlot !== null && finalTargetSlot !== sourceSlot) {
            void handleMoveOrSwapPrepSlot(sourceSlot, finalTargetSlot);
          }
        };

        const onCancel = () => {
          cancelDrag();
        };

        cleanupSlotDragRef.current = cleanup;
        window.addEventListener("pointermove", onMove);
        window.addEventListener("pointerup", onUp);
        window.addEventListener("pointercancel", onCancel);
        window.addEventListener("keydown", onKeyDown);
        window.addEventListener("blur", cancelDrag);
      },
      [handleMoveOrSwapPrepSlot, onNotify]
    );

    const handleDuplicateLoop = async (targetLoop: LoopDto) => {
      if (!detail) return;
      const layout = prepSlotLayoutRef.current;
      const srcSlot = layout.slotByLoopId.get(targetLoop.id) ?? 0;
      let targetSlotIdx: number | null = null;
      for (let offset = 1; offset <= MAX_PREP_SLOTS; offset++) {
        const candidate = (srcSlot + offset) % MAX_PREP_SLOTS;
        if (!layout.loopBySlot.has(candidate)) {
          targetSlotIdx = candidate;
          break;
        }
      }
      if (targetSlotIdx === null) {
        onNotify("All 16 sample slots are full.");
        return;
      }
      try {
        const copiedId = await api.duplicateLoop(targetLoop.id, targetSlotIdx);
        const copiedStems = canonicalizeActiveStems(
          targetLoop.stem_type,
          targetLoop.active_stems
        );
        const refreshed = await refreshDetailOnly(detail.track.id);
        if (refreshed) {
          setSelectedLoopId(copiedId);
          setActiveStems(copiedStems);
        }
        onRefreshLibrary();
        onNotify(`Copied “${targetLoop.label}” → Slot #${targetSlotIdx + 1}`);
      } catch (e) {
        onNotify(`Failed to copy sample: ${String(e)}`);
      }
    };

    const handleSetLoopColor = async (targetLoop: LoopDto, color: string | null) => {
      if (!detail) return;
      const targetId = targetLoop.id;
      const prevColor = targetLoop.color ?? null;
      mutateDetail((prev) => ({
        ...prev,
        loops: prev.loops.map((lp) => (lp.id === targetId ? { ...lp, color } : lp)),
      }));
      try {
        await api.updateLoop(
          color ? { id: targetId, color } : { id: targetId, clear_color: true }
        );
      } catch (e) {
        mutateDetail((prev) => ({
          ...prev,
          loops: prev.loops.map((lp) => (lp.id === targetId ? { ...lp, color: prevColor } : lp)),
        }));
        onNotify(`Failed to update sample color: ${String(e)}`);
      }
    };

    const handleDeleteLoop = async (targetLoop: LoopDto) => {
      if (!detail) return;
      const targetId = targetLoop.id;
      if (cuePreviewLoopId === targetId || pendingAuditionId === targetId) {
        void stopAudition();
      }
      if (selectedLoopId === targetId) {
        setSelectedLoopId(null);
      }

      // Pin remaining loops to their current pad slots so deleting a slot leaves an empty hole
      // instead of shifting other pads around.
      const layout = prepSlotLayoutRef.current;
      const pinnedAssignments: { id: string; prep_slot: number }[] = [];
      let hadUnpinnedRemaining = false;
      for (const lp of detail.loops) {
        if (lp.id === targetId) continue;
        const resolved = layout.slotByLoopId.get(lp.id);
        if (resolved !== undefined) {
          pinnedAssignments.push({ id: lp.id, prep_slot: resolved });
          if (lp.prep_slot !== resolved) hadUnpinnedRemaining = true;
        }
      }
      const pinnedMap = new Map(pinnedAssignments.map((a) => [a.id, a.prep_slot]));

      // Instant optimistic removal — ZERO waveform reload!
      mutateDetail((prev) => {
        const remainingSameStem = prev.loops
          .filter((lp) => lp.id !== targetId && lp.stem_type === targetLoop.stem_type)
          .sort((a, b) => a.slot_order - b.slot_order);
        const slotOrderMap = new Map(remainingSameStem.map((lp, i) => [lp.id, i]));
        return {
          ...prev,
          loops: prev.loops
            .filter((lp) => lp.id !== targetId)
            .map((lp) => {
              const nextOrder = slotOrderMap.get(lp.id);
              const nextPrepSlot = pinnedMap.get(lp.id);
              return {
                ...lp,
                ...(nextOrder !== undefined ? { slot_order: nextOrder } : {}),
                ...(nextPrepSlot !== undefined ? { prep_slot: nextPrepSlot } : {}),
              };
            }),
        };
      });
      try {
        await api.deleteLoop(targetId);
        if (hadUnpinnedRemaining && pinnedAssignments.length > 0) {
          await api.setPrepSlots(detail.track.id, pinnedAssignments);
        }
        onRefreshLibrary();
      } catch (e) {
        onNotify(`Failed to delete sample: ${String(e)}`);
        void refreshDetailOnly(detail.track.id);
      }
    };
    handleDeleteLoopRef.current = handleDeleteLoop;

    const handleDeleteSelectedLoop = async () => {
      if (!selectedLoop) return;
      await handleDeleteLoop(selectedLoop);
    };

    if (tracks.length === 0) {
      return (
        <Card className="flex flex-1 items-center justify-center border border-border">
          <p className="text-xs text-muted-foreground">
            No tracks in library yet. Open the <strong className="text-foreground">Library</strong>{" "}
            tab to analyze audio or generate demo tracks.
          </p>
        </Card>
      );
    }

    const activeTrack: TrackDto | null =
      detail && detail.track.id === activeTrackId
        ? {
            ...(activeTrackSummary ?? detail.track),
            ...detail.track,
            artwork_key: detail.track.artwork_key ?? activeTrackSummary?.artwork_key ?? null,
          }
        : activeTrackSummary;
    const activeTrackBucket = activeTrack ? getTrackAnalysisBucket(activeTrack) : null;

    const normalizedPickerQuery = trackPickerQuery.trim().toLowerCase();
    const matchesPickerQuery = (t: TrackDto) => {
      if (!normalizedPickerQuery) return true;
      return (
        t.title.toLowerCase().includes(normalizedPickerQuery) ||
        (t.artist?.toLowerCase().includes(normalizedPickerQuery) ?? false) ||
        (t.camelot_key?.toLowerCase().includes(normalizedPickerQuery) ?? false) ||
        (t.avg_bpm != null && t.avg_bpm.toFixed(1).includes(normalizedPickerQuery))
      );
    };
    const filteredAnalyzedTracks = analyzedTracks.filter(matchesPickerQuery);
    const filteredToBeAnalyzedTracks = toBeAnalyzedTracks.filter(matchesPickerQuery);
    const showToBeAnalyzedInSelect = !analyzedOnly && toBeAnalyzedTracks.length > 0;

    const initialPlayheadSnap = liveMeters.getPlayheadSnapshot();
    const displayTrackPosSec =
      scrubSec ??
      (isTrackLoadedForActive ? initialPlayheadSnap.track_preview_position_sec : localPlayheadSec);

    const isPreparingActive = Boolean(
      activeTrackId &&
        prepareProgress &&
        prepareProgress.track_id === activeTrackId &&
        !prepareProgress.done
    );
    const readyStemSet = useMemo(() => {
      const set = new Set<string>();
      if (waveforms?.ready_stems) {
        waveforms.ready_stems.forEach((s) => set.add(s));
      } else if (waveforms) {
        STEM_TYPES.forEach((s) => {
          if (waveforms[s].length > 0) set.add(s);
        });
      }
      if (prepareProgress && prepareProgress.track_id === activeTrackId) {
        prepareProgress.ready_stems.forEach((s) => set.add(s));
      }
      return set;
    }, [waveforms, prepareProgress, activeTrackId]);

    return (
      <div className="flex min-h-0 flex-1 flex-col gap-2.5">
        {/* Highlighted Target Slot Banner when creating a sample from an empty deck slot */}
        {targetSlot && (
          <div className="flex items-center justify-between gap-2 rounded-lg border border-sky-500/40 bg-sky-500/10 px-3 py-1.5 text-xs">
            <div className="flex items-center gap-2 font-medium text-sky-200">
              <Scissors className="size-3.5 text-sky-400" />
              <span>
                Creating sample for{" "}
                <span className="font-mono font-bold text-white">
                  Lane {targetSlot.lane + 1} · Slot #
                  {getBlockSlotNumber(targetSlot.lane, targetSlot.slot)}
                </span>
              </span>
              <span className="text-[11px] text-sky-300/80">
                — Drag a timeframe on the waveform below, then click Save &amp; Load
              </span>
            </div>
            <Button
              size="xs"
              variant="ghost"
              onClick={onBackToLibrary}
              className="h-6 gap-1 px-2 text-[11px] text-sky-200 hover:bg-sky-500/20"
            >
              <X className="size-3" />
              Cancel
            </Button>
          </div>
        )}

        {/* Top Toolbar: Back to Library + Song Identity Selector + Track Telemetry + Beatgrid & Stems Popovers */}
        <div className="audio-body flex flex-wrap items-center gap-2.5 rounded-xl border border-border/90 px-3 py-1.5">
          {onBackToLibrary && (
            <>
              <Button
                size="xs"
                variant="outline"
                onClick={onBackToLibrary}
                className="group h-8 shrink-0 gap-1.5 rounded-lg border-white/[0.1] bg-white/[0.05] px-2.5 text-xs font-semibold text-foreground/90 hover:border-white/[0.2] hover:bg-white/[0.11] hover:text-foreground"
                title="Close Prepare Editor and return to Library (cancels in-flight separation)"
              >
                <ArrowLeft className="size-3.5 text-muted-foreground transition-transform group-hover:-translate-x-0.5 group-hover:text-foreground" />
                Back to Library
              </Button>
              <div className="h-7 w-px shrink-0 bg-white/[0.09]" aria-hidden="true" />
            </>
          )}

          {/* Song Display & Track Selector Popover */}
          <Popover
            open={trackPickerOpen}
            onOpenChange={(open) => {
              setTrackPickerOpen(open);
              if (!open) setTrackPickerQuery("");
            }}
          >
            <PopoverTrigger
              aria-label="Select track"
              title={
                activeTrack
                  ? `${activeTrack.title}${activeTrack.artist ? ` — ${activeTrack.artist}` : ""} (click to switch track)`
                  : "Select track"
              }
              className="group flex min-w-[220px] max-w-[440px] cursor-pointer items-center gap-2.5 rounded-[10px] border border-white/[0.1] bg-[#141a26]/90 py-1.5 pr-2.5 pl-2 text-left shadow-[inset_0_1px_0_rgba(255,255,255,0.06)] outline-none transition-colors hover:border-white/[0.2] hover:bg-[#192130] focus-visible:ring-1 focus-visible:ring-ring"
            >
              {activeTrack ? (
                <>
                  <PrepTrackArtwork
                    artworkKey={activeTrack.artwork_key}
                    title={activeTrack.title}
                    size="md"
                  />
                  <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                    <div className="truncate text-[13.5px] font-bold leading-[1.15] tracking-[-0.01em] text-[#f8fafc]">
                      {activeTrack.title}
                    </div>
                    {activeTrack.artist && (
                      <div className="truncate text-[11px] font-normal leading-[1.2] text-[#93a1b8]">
                        {activeTrack.artist}
                      </div>
                    )}
                  </div>
                </>
              ) : (
                <span className="px-1 text-xs text-muted-foreground">Select track...</span>
              )}
              <ChevronDown
                className={cn(
                  "ml-1 size-3.5 shrink-0 text-[#93a1b8]/75 transition-transform duration-150 group-hover:text-[#f8fafc]",
                  trackPickerOpen && "rotate-180"
                )}
              />
            </PopoverTrigger>
            <PopoverContent
              align="start"
              className="w-[400px] max-w-[460px] p-1.5"
            >
              {tracks.length > 6 && (
                <div className="relative mb-1.5">
                  <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground/70" />
                  <Input
                    value={trackPickerQuery}
                    onChange={(e) => setTrackPickerQuery(e.target.value)}
                    placeholder="Filter songs, artist, BPM, key..."
                    className="h-7.5 border-white/[0.1] bg-background/80 pr-7 pl-8 text-xs"
                  />
                  {trackPickerQuery && (
                    <button
                      type="button"
                      onClick={() => setTrackPickerQuery("")}
                      aria-label="Clear search"
                      className="absolute top-1/2 right-2 -translate-y-1/2 cursor-pointer text-muted-foreground hover:text-foreground"
                    >
                      <X className="size-3" />
                    </button>
                  )}
                </div>
              )}

              {toBeAnalyzedTracks.length > 0 && (
                <div className="mb-1.5 flex items-center justify-between gap-2 rounded-md border border-border/80 bg-secondary/50 px-2 py-1.5">
                  <span className="text-[11px] font-medium text-muted-foreground">
                    Show tracks
                  </span>
                  <button
                    type="button"
                    aria-pressed={analyzedOnly}
                    onClick={() => {
                      const next = !analyzedOnly;
                      setAnalyzedOnly(next);
                      if (
                        next &&
                        activeTrackSummary &&
                        !isTrackAnalyzed(activeTrackSummary) &&
                        analyzedTracks[0]
                      ) {
                        onSelectTrack(analyzedTracks[0].id);
                      }
                    }}
                    className={cn(
                      "inline-flex cursor-pointer items-center gap-1.5 rounded-full border px-2 py-0.5 font-mono text-[10px] font-semibold transition-colors",
                      analyzedOnly
                        ? "border-emerald-500/60 bg-emerald-500/15 text-emerald-300"
                        : "border-border bg-background/80 text-muted-foreground hover:text-foreground"
                    )}
                    title="Show only analyzed tracks in the track selector"
                  >
                    <span
                      className={cn(
                        "inline-block size-1.5 rounded-full",
                        analyzedOnly ? "bg-emerald-400" : "bg-muted-foreground/60"
                      )}
                    />
                    Analyzed Only ({analyzedTracks.length}/{tracks.length})
                  </button>
                </div>
              )}

              <div className="max-h-[340px] space-y-0.5 overflow-y-auto pr-0.5">
                {filteredAnalyzedTracks.length > 0 ? (
                  <div>
                    <div className="flex items-center gap-1.5 px-2 py-1 font-mono text-[10px] font-semibold tracking-wider text-emerald-400 uppercase select-none">
                      <span className="inline-block size-1.5 rounded-full bg-emerald-400" />
                      Analyzed ({filteredAnalyzedTracks.length})
                    </div>
                    {filteredAnalyzedTracks.map((t) => {
                      const isActive = t.id === activeTrackId;
                      const rowKeyCode = t.camelot_key?.toUpperCase() ?? null;
                      const rowKeyColor = rowKeyCode ? CAMELOT_COLORS[rowKeyCode] : undefined;
                      return (
                        <button
                          key={t.id}
                          type="button"
                          onClick={() => {
                            onSelectTrack(t.id);
                            setTrackPickerOpen(false);
                          }}
                          className={cn(
                            "flex w-full cursor-pointer items-center justify-between gap-2.5 rounded-md px-2 py-1.5 text-left transition-colors",
                            isActive
                              ? "bg-accent text-accent-foreground"
                              : "hover:bg-accent/60"
                          )}
                        >
                          <div className="flex min-w-0 flex-1 items-center gap-2">
                            <PrepTrackArtwork
                              artworkKey={t.artwork_key}
                              title={t.title}
                              size="sm"
                            />
                            <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                              <span className="truncate text-[12.5px] font-semibold leading-tight text-[#f8fafc]">
                                {t.title}
                              </span>
                              {t.artist && (
                                <span className="truncate text-[10.5px] leading-tight text-[#93a1b8]">
                                  {t.artist}
                                </span>
                              )}
                            </div>
                          </div>
                          <span className="flex shrink-0 items-center gap-1.5 font-mono text-[10.5px] tabular-nums">
                            {t.avg_bpm != null && (
                              <span className="text-muted-foreground">
                                {t.avg_bpm.toFixed(1)}
                              </span>
                            )}
                            {rowKeyCode && (
                              <span
                                className="rounded px-1.5 py-0.5 text-[10px] font-bold leading-none"
                                style={
                                  rowKeyColor
                                    ? {
                                        color: rowKeyColor,
                                        backgroundColor: `color-mix(in srgb, ${rowKeyColor} 16%, rgba(8, 12, 20, 0.7))`,
                                      }
                                    : undefined
                                }
                              >
                                {rowKeyCode}
                              </span>
                            )}
                            {isActive && <Check className="size-3.5 text-emerald-400" />}
                          </span>
                        </button>
                      );
                    })}
                  </div>
                ) : (
                  <div className="px-2 py-2 text-xs text-muted-foreground">
                    {normalizedPickerQuery
                      ? "No matching analyzed tracks"
                      : "No analyzed tracks yet"}
                  </div>
                )}

                {showToBeAnalyzedInSelect && filteredToBeAnalyzedTracks.length > 0 && (
                  <>
                    {filteredAnalyzedTracks.length > 0 && (
                      <div className="my-1.5 h-px bg-border" />
                    )}
                    <div>
                      <div className="flex items-center gap-1.5 px-2 py-1 font-mono text-[10px] font-semibold tracking-wider text-muted-foreground uppercase select-none">
                        <span className="inline-block size-1.5 rounded-full bg-amber-400/80" />
                        To Be Analyzed ({filteredToBeAnalyzedTracks.length})
                      </div>
                      {filteredToBeAnalyzedTracks.map((t) => {
                        const bucket = getTrackAnalysisBucket(t);
                        const isActive = t.id === activeTrackId;
                        return (
                          <button
                            key={t.id}
                            type="button"
                            onClick={() => {
                              onSelectTrack(t.id);
                              setTrackPickerOpen(false);
                            }}
                            className={cn(
                              "flex w-full cursor-pointer items-center justify-between gap-2.5 rounded-md px-2 py-1.5 text-left text-muted-foreground transition-colors",
                              isActive
                                ? "bg-accent text-accent-foreground"
                                : "hover:bg-accent/60"
                            )}
                          >
                            <div className="flex min-w-0 flex-1 items-center gap-2">
                              <PrepTrackArtwork
                                artworkKey={t.artwork_key}
                                title={t.title}
                                size="sm"
                              />
                              <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                                <span className="truncate text-[12.5px] font-medium leading-tight text-foreground/85">
                                  {t.title}
                                </span>
                                {t.artist && (
                                  <span className="truncate text-[10.5px] leading-tight text-muted-foreground">
                                    {t.artist}
                                  </span>
                                )}
                              </div>
                            </div>
                            <span className="flex shrink-0 items-center gap-1.5">
                              <span
                                className={cn(
                                  "font-mono text-[10px] font-semibold",
                                  bucket === "analyzing"
                                    ? "text-amber-300"
                                    : "text-destructive/80"
                                )}
                              >
                                {bucket === "error" ? "FAILED" : "ANALYZING…"}
                              </span>
                              {isActive && <Check className="size-3.5 text-amber-400" />}
                            </span>
                          </button>
                        );
                      })}
                    </div>
                  </>
                )}
              </div>
            </PopoverContent>
          </Popover>

          {/* Active Track Musical Telemetry (BPM + Camelot Key / Analysis Status) */}
          {activeTrack && activeTrackBucket === "ready" && (
            <div className="flex shrink-0 items-center gap-1.5">
              <div
                className="inline-flex h-8 shrink-0 items-center gap-1 rounded-lg border border-white/[0.08] bg-[#0f141e]/85 px-2.5 font-mono leading-none tabular-nums shadow-[inset_0_1px_0_rgba(255,255,255,0.04)]"
                title={
                  activeTrack.is_variable_bpm
                    ? `Average tempo: ${activeTrack.avg_bpm?.toFixed(1) ?? "?"} BPM (variable tempo)`
                    : `Track tempo: ${activeTrack.avg_bpm?.toFixed(1) ?? "?"} BPM`
                }
              >
                <span className="text-[12.5px] font-bold text-[#f8fafc]">
                  {activeTrack.avg_bpm != null ? activeTrack.avg_bpm.toFixed(1) : "—"}
                </span>
                <span className="text-[9.5px] font-semibold tracking-wider text-[#93a1b8] uppercase">
                  BPM
                </span>
              </div>

              {activeTrack.camelot_key &&
                (() => {
                  const keyCode = activeTrack.camelot_key.toUpperCase();
                  const keyColor = CAMELOT_COLORS[keyCode] ?? "#94a3b8";
                  return (
                    <div
                      className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg border px-2.5 font-mono leading-none select-none"
                      style={{
                        color: keyColor,
                        backgroundColor: `color-mix(in srgb, ${keyColor} 14%, rgba(10, 14, 24, 0.78))`,
                        borderColor: `color-mix(in srgb, ${keyColor} 38%, transparent)`,
                      }}
                      title={
                        activeTrack.musical_key
                          ? `Key: ${keyCode} (${activeTrack.musical_key})`
                          : `Key: ${keyCode}`
                      }
                    >
                      <span className="text-[12px] font-bold">{keyCode}</span>
                      {activeTrack.musical_key && (
                        <span className="hidden text-[10.5px] font-medium opacity-80 lg:inline">
                          {activeTrack.musical_key}
                        </span>
                      )}
                    </div>
                  );
                })()}
            </div>
          )}

          {activeTrack && activeTrackBucket === "analyzing" && (
            <div className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg border border-amber-500/35 bg-amber-500/12 px-2.5 font-mono text-[11px] font-semibold text-amber-300">
              <Loader2 className="size-3.5 animate-spin" />
              <span>Analyzing…</span>
            </div>
          )}

          {activeTrack && activeTrackBucket === "error" && (
            <div className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg border border-destructive/40 bg-destructive/15 px-2.5 font-mono text-[11px] font-semibold text-red-300">
              <AlertTriangle className="size-3.5" />
              <span>Analysis Failed</span>
            </div>
          )}

          {detail && (
            <div className="ml-auto flex items-center gap-1.5">
              {/* Beatgrid Popover */}
              <Popover>
                <PopoverTrigger
                  render={
                    <Button
                      size="xs"
                      variant="outline"
                      className="h-8 gap-1.5 rounded-lg border-white/[0.1] bg-[#101622]/65 px-2.5 text-xs font-medium text-foreground/95 hover:border-white/[0.2] hover:bg-[#172033]"
                      title="Adjust beatgrid tempo, downbeats, fine offset, or sync from djay Pro"
                    />
                  }
                >
                  {syncingDjay ? (
                    <Loader2 className="size-3.5 animate-spin text-sky-400" />
                  ) : (
                    <AudioLines className="size-3.5 text-amber-400" />
                  )}
                  Beatgrid
                  {gridNudgeBadgeMs !== null && gridNudgeBadgeMs !== 0 && (
                    <span className="rounded bg-sky-500/15 px-1 py-px font-mono text-[10px] font-semibold tabular-nums text-sky-300">
                      {gridNudgeBadgeMs > 0 ? `+${gridNudgeBadgeMs}` : gridNudgeBadgeMs}ms
                    </span>
                  )}
                  <ChevronDown className="size-3 text-muted-foreground" />
                </PopoverTrigger>
                <PopoverContent align="end" className="w-[264px] space-y-2.5 p-2.5">
                  {(() => {
                    const hasGrid = detail.beat_times.length >= 2;
                    const canHalve = canHalveBeatgrid(detail.beat_times, detail.track.avg_bpm);
                    const canDouble = canDoubleBeatgrid(detail.beat_times, detail.track.avg_bpm);
                    const segGroupClass =
                      "inline-flex h-7 items-stretch divide-x divide-black/75 overflow-hidden rounded-md border border-border/90 bg-[#1a1f26] shadow-[inset_0_1px_0_rgba(255,255,255,0.06)]";
                    const segBtnClass =
                      "group inline-flex h-full min-w-[36px] cursor-pointer items-center justify-center px-2 text-foreground transition-colors hover:bg-white/[0.08] active:bg-white/[0.15] focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-30";

                    return (
                      <>
                        <div className="flex items-center justify-between gap-2">
                          <span className="text-[11px] font-semibold text-muted-foreground">
                            Tempo Scale
                          </span>
                          <div role="group" aria-label="Tempo scale" className={segGroupClass}>
                            <button
                              type="button"
                              disabled={!canHalve}
                              onClick={() => handleScaleBeatgrid("halve")}
                              aria-label="Halve beatgrid BPM"
                              title="Halve beatgrid BPM (/2)"
                              className={cn(
                                segBtnClass,
                                "font-sans text-[11px] font-bold tracking-tight tabular-nums text-white"
                              )}
                            >
                              /2
                            </button>
                            <button
                              type="button"
                              disabled={!canDouble}
                              onClick={() => handleScaleBeatgrid("double")}
                              aria-label="Double beatgrid BPM"
                              title="Double beatgrid BPM (×2)"
                              className={cn(
                                segBtnClass,
                                "font-sans text-[11px] font-bold tracking-tight tabular-nums text-white"
                              )}
                            >
                              ×2
                            </button>
                          </div>
                        </div>

                        <div className="flex items-center justify-between gap-2">
                          <span className="text-[11px] font-semibold text-muted-foreground">
                            Downbeat (±1 beat)
                          </span>
                          <div role="group" aria-label="Downbeat shift" className={segGroupClass}>
                            <button
                              type="button"
                              disabled={!hasGrid}
                              onClick={() => handleShiftDownbeats(-1)}
                              aria-label="Move main yellow markers 1 beat left"
                              title="Move main yellow markers 1 beat left (-1 beat)"
                              className={segBtnClass}
                            >
                              <svg viewBox="0 0 16 16" className="size-3.5 shrink-0" aria-hidden="true">
                                <path
                                  d="M2.4 8L7.4 4.3V11.7L2.4 8Z"
                                  className="fill-[#6e7785] transition-colors group-hover:fill-[#99a3b3]"
                                />
                                <rect x="9.6" y="2.2" width="2.4" height="11.6" rx="1.2" fill="#f2c40c" />
                              </svg>
                            </button>
                            <button
                              type="button"
                              disabled={!hasGrid}
                              onClick={() => handleShiftDownbeats(1)}
                              aria-label="Move main yellow markers 1 beat right"
                              title="Move main yellow markers 1 beat right (+1 beat)"
                              className={segBtnClass}
                            >
                              <svg viewBox="0 0 16 16" className="size-3.5 shrink-0" aria-hidden="true">
                                <rect x="4" y="2.2" width="2.4" height="11.6" rx="1.2" fill="#f2c40c" />
                                <path
                                  d="M13.6 8L8.6 4.3V11.7L13.6 8Z"
                                  className="fill-[#6e7785] transition-colors group-hover:fill-[#99a3b3]"
                                />
                              </svg>
                            </button>
                          </div>
                        </div>

                        <div className="flex items-center justify-between gap-2">
                          <span className="flex items-center gap-1.5 text-[11px] font-semibold text-muted-foreground">
                            Fine Nudge
                            {gridNudgeBadgeMs !== null && gridNudgeBadgeMs !== 0 && (
                              <span className="rounded border border-sky-500/35 bg-sky-500/15 px-1 py-px font-mono text-[10px] font-semibold tabular-nums text-sky-300">
                                {gridNudgeBadgeMs > 0 ? `+${gridNudgeBadgeMs}` : gridNudgeBadgeMs}ms
                              </span>
                            )}
                          </span>
                          <div role="group" aria-label="Fine beatgrid nudge" className={segGroupClass}>
                            <button
                              type="button"
                              disabled={!hasGrid}
                              onPointerDown={(e) => startNudgeRepeat(-1, e)}
                              onPointerUp={stopNudgeRepeat}
                              onPointerCancel={stopNudgeRepeat}
                              onPointerLeave={stopNudgeRepeat}
                              onBlur={stopNudgeRepeat}
                              onKeyDown={(e) => {
                                if (e.key === "Enter" || e.key === " ") {
                                  e.preventDefault();
                                  const stepMs = e.altKey ? 1 : e.shiftKey ? 20 : 5;
                                  handleNudgeBeatgrid(-stepMs);
                                }
                              }}
                              aria-label="Nudge all grid markers left"
                              title="Nudge all grid markers left (-5ms · Hold to repeat · Shift: -20ms · Option: -1ms)"
                              className={segBtnClass}
                            >
                              <svg viewBox="0 0 16 16" className="size-3.5 shrink-0" aria-hidden="true">
                                <path
                                  d="M2.4 8L7.4 4.3V11.7L2.4 8Z"
                                  className="fill-[#6e7785] transition-colors group-hover:fill-[#99a3b3]"
                                />
                                <rect x="9.8" y="2.2" width="2" height="11.6" rx="1" fill="#f1f5f9" />
                              </svg>
                            </button>
                            <button
                              type="button"
                              disabled={!hasGrid}
                              onPointerDown={(e) => startNudgeRepeat(1, e)}
                              onPointerUp={stopNudgeRepeat}
                              onPointerCancel={stopNudgeRepeat}
                              onPointerLeave={stopNudgeRepeat}
                              onBlur={stopNudgeRepeat}
                              onKeyDown={(e) => {
                                if (e.key === "Enter" || e.key === " ") {
                                  e.preventDefault();
                                  const stepMs = e.altKey ? 1 : e.shiftKey ? 20 : 5;
                                  handleNudgeBeatgrid(stepMs);
                                }
                              }}
                              aria-label="Nudge all grid markers right"
                              title="Nudge all grid markers right (+5ms · Hold to repeat · Shift: +20ms · Option: +1ms)"
                              className={segBtnClass}
                            >
                              <svg viewBox="0 0 16 16" className="size-3.5 shrink-0" aria-hidden="true">
                                <rect x="4.2" y="2.2" width="2" height="11.6" rx="1" fill="#f1f5f9" />
                                <path
                                  d="M13.6 8L8.6 4.3V11.7L13.6 8Z"
                                  className="fill-[#6e7785] transition-colors group-hover:fill-[#99a3b3]"
                                />
                              </svg>
                            </button>
                          </div>
                        </div>

                        {!detail.track.id.startsWith("demo_") && (
                          <>
                            <div className="h-px bg-border" />
                            <button
                              type="button"
                              onClick={handleSyncDjayGrid}
                              disabled={syncingDjay}
                              className="flex w-full cursor-pointer items-center justify-between gap-2 rounded-md px-2 py-1.5 text-xs font-medium text-foreground transition-colors hover:bg-accent disabled:cursor-not-allowed disabled:opacity-50"
                              title="Import beatgrid, manual grid edits, BPM & key for this track from djay Pro"
                            >
                              <span className="flex items-center gap-2">
                                {syncingDjay ? (
                                  <Loader2 className="size-3.5 animate-spin text-sky-400" />
                                ) : (
                                  <Disc3 className="size-3.5 text-sky-400" />
                                )}
                                {syncingDjay ? "Syncing djay Grid…" : "Sync djay Grid"}
                              </span>
                              <span className="font-mono text-[10px] text-muted-foreground">
                                Import
                              </span>
                            </button>
                          </>
                        )}
                      </>
                    );
                  })()}
                </PopoverContent>
              </Popover>

              {/* Stems Dropdown */}
              {!detail.track.id.startsWith("demo_") && onUpgradeStems && (
                <DropdownMenu>
                  <DropdownMenuTrigger
                    render={
                      <Button
                        size="xs"
                        variant="outline"
                        disabled={isPreparingActive}
                        className="h-8 gap-1.5 rounded-lg border-white/[0.1] bg-[#101622]/65 px-2.5 text-xs font-medium text-foreground/95 hover:border-white/[0.2] hover:bg-[#172033]"
                        title="Re-separate stems with a higher-quality model (keeps all your saved samples)"
                      />
                    }
                  >
                    {isPreparingActive ? (
                      <Loader2 className="size-3.5 animate-spin text-amber-400" />
                    ) : (
                      <Cpu className="size-3.5 text-amber-400" />
                    )}
                    {isPreparingActive ? "Separating…" : "Stems"}
                    <ChevronDown className="size-3 text-muted-foreground" />
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="end" className="min-w-[230px]">
                    <DropdownMenuGroup>
                      <DropdownMenuLabel>Re-separate Stems</DropdownMenuLabel>
                      <DropdownMenuItem
                        onClick={() => onUpgradeStems(detail.track.file_path, "local_mlx_fast")}
                      >
                        <Zap className="text-emerald-400" />
                        <span className="flex-1">Fast MLX</span>
                        <span className="font-mono text-[10px] text-muted-foreground">~4s</span>
                      </DropdownMenuItem>
                      <DropdownMenuItem
                        onClick={() => onUpgradeStems(detail.track.file_path, "local_mlx_high")}
                      >
                        <Sparkles className="text-sky-400" />
                        <span className="flex-1">High MLX</span>
                        <span className="font-mono text-[10px] text-muted-foreground">htdemucs_ft</span>
                      </DropdownMenuItem>
                      <DropdownMenuItem
                        onClick={() => onUpgradeStems(detail.track.file_path, "local")}
                      >
                        <Cpu className="text-amber-400" />
                        <span className="flex-1">Studio RoFormer</span>
                        <span className="font-mono text-[10px] text-muted-foreground">Best</span>
                      </DropdownMenuItem>
                      <DropdownMenuSeparator />
                      <DropdownMenuItem
                        onClick={() => onUpgradeStems(detail.track.file_path, "lalal")}
                      >
                        LALAL.AI Cloud
                      </DropdownMenuItem>
                      <DropdownMenuItem
                        onClick={() => onUpgradeStems(detail.track.file_path, "musicai")}
                      >
                        Music.ai Cloud
                      </DropdownMenuItem>
                    </DropdownMenuGroup>
                  </DropdownMenuContent>
                </DropdownMenu>
              )}
            </div>
          )}
        </div>

        {/* 3-Stem Hardware Display Canvas Waveform + Beatgrid + Sections + Whole-Track Transport */}
        <div className="audio-screen flex flex-col gap-2 rounded-xl border border-border p-2">
          {detail && !waveforms && (isPreparingActive || activeJob?.status === "processing" || activeJob?.status === "queued") ? (
            <div className="flex h-[222px] flex-col items-center justify-center gap-2 p-4 text-center text-sky-300">
              <Loader2 className="size-5 animate-spin" />
              <div className="text-sm font-bold">
                Preparing “{detail.track.title}”
              </div>
              <div className="max-w-xl text-xs text-muted-foreground">
                {prepareProgress?.message ??
                  activeJob?.message ??
                  "Detecting BPM, Key & separating 3 stems…"}
              </div>
            </div>
          ) : detail && !waveforms && (detail.track.analysis_status === "error" || waveformError) ? (
            <div className="flex h-[222px] flex-col items-center justify-center gap-2 p-4 text-center text-red-300">
              <AlertTriangle className="size-5" />
              <div className="text-sm font-bold">
                Could not load audio for “{detail.track.title}”
              </div>
              <div className="max-w-xl text-xs text-muted-foreground">
                {prepareProgress?.error ??
                  (activeJob?.status === "error" ? activeJob.message : null) ??
                  waveformError ??
                  "Click Retry Separation to run fast local stem separation."}
              </div>
              <Button
                size="sm"
                onClick={() =>
                  onUpgradeStems
                    ? onUpgradeStems(detail.track.file_path, "local_mlx_fast")
                    : void handleReanalyzeTrack()
                }
                className="mt-1 gap-1.5"
              >
                <RefreshCw className="size-3.5" />
                Retry Separation
              </Button>
            </div>
          ) : loadingWaveforms && !waveforms ? (
            <div className="flex h-[224px] items-center justify-center gap-2 text-xs text-muted-foreground">
              <Loader2 className="size-4 animate-spin" />
              Loading track waveform…
            </div>
          ) : detail && waveforms ? (
            <>
                  {/* Whole-Track Transport Controls Bar */}
                  <div className="flex flex-wrap items-center gap-2 border-b border-border/60 pb-1.5">
                    <Button
                      size="xs"
                      variant={isTrackPlaying ? "default" : "secondary"}
                      onClick={toggleTrackPlayback}
                      className="h-7 px-2.5 text-xs font-semibold"
                      title="Play / Pause full track (Space)"
                    >
                      <span className="inline-grid items-center justify-items-center">
                        <span className="col-start-1 row-start-1 inline-flex items-center justify-center gap-1.5">
                          <Led
                            size="sm"
                            label="Track Play"
                            on={isTrackPlaying}
                            className={isTrackPlaying ? "text-sky-300" : "text-muted-foreground"}
                          />
                          {pendingTrackPlay ? (
                            <>
                              <Loader2 className="size-3.5 animate-spin" />
                              Loading…
                            </>
                          ) : isTrackPlaying ? (
                            <>
                              <Pause className="size-3.5 fill-current" />
                              Pause Track
                            </>
                          ) : (
                            <>
                              <Play className="size-3.5 fill-current" />
                              Play Track
                            </>
                          )}
                        </span>
                        <span
                          aria-hidden="true"
                          className="pointer-events-none invisible col-start-1 row-start-1 inline-flex items-center justify-center gap-1.5 select-none"
                        >
                          <span className="size-1.5 shrink-0" />
                          <span className="size-3.5 shrink-0" />
                          Pause Track
                        </span>
                      </span>
                    </Button>

                    <Button
                      size="icon-xs"
                      variant="outline"
                      onClick={() => void rewindTrack()}
                      className="h-7 w-7"
                      aria-label="Return playhead to start"
                      title="Return playhead to start (00:00)"
                    >
                      <SkipBack className="size-3.5" />
                    </Button>

                    <Lcd
                      size="sm"
                      className="border border-border/60 bg-background/60 px-2.5 py-0.5 font-mono text-xs tabular-nums text-[color:var(--audio-screen-ink)]"
                      title="Current playhead time and beat position"
                    >
                      <span ref={timeReadoutRef}>
                        {formatTrackTime(displayTrackPosSec, true)}
                      </span>
                      <span className="mx-1 text-muted-foreground">/</span>
                      <span className="text-muted-foreground">
                        {formatTrackTime(trackDurationSec, false)}
                      </span>
                      {detail.beat_times.length > 0 && (
                        <>
                          <span className="mx-1.5 text-border">|</span>
                          <span ref={beatReadoutRef} className="text-amber-300">
                            b{Math.max(0, findBeatIndexAtTime(detail.beat_times, displayTrackPosSec))}
                          </span>
                        </>
                      )}
                    </Lcd>

                    <span
                      ref={sectionReadoutRef}
                      className="hidden h-6 items-center rounded-md px-2 font-mono text-[11px] font-bold tracking-wide text-white"
                    />

                    <Button
                      size="xs"
                      variant="outline"
                      onClick={() => void handleCreateLoopFromCheckedStems()}
                      className="h-7 gap-1.5 px-2 text-xs font-semibold"
                      title={`Create a new 4-bar sample at the playhead with checked stems (${formatActiveStemsShort(activeStems)})`}
                    >
                      <Plus className="size-3.5" />
                      <span>Quick Sample</span>
                      <span className="inline-flex items-center gap-[3px]">
                        {activeStems.map((st) => (
                          <span
                            key={st}
                            className="size-1.5 rounded-full"
                            style={{ backgroundColor: STEM_META[st].color }}
                          />
                        ))}
                      </span>
                    </Button>

                    {isPreparingActive && (
                      <span className="inline-flex items-center gap-1.5 rounded-md border border-amber-500/30 bg-amber-500/10 px-2 py-0.5 font-mono text-[10px] font-semibold text-amber-300">
                        <Loader2 className="size-3 animate-spin" />
                        {prepareProgress?.message ||
                          `Separating stems (${readyStemSet.size}/${STEM_TYPES.length})…`}
                      </span>
                    )}

                    <div className="ml-auto flex items-center gap-2 text-[11px] text-muted-foreground">
                      {activeAuditionLoop &&
                        (() => {
                          const audSlot =
                            prepSlotLayout.slotByLoopId.get(activeAuditionLoop.id) ??
                            activeAuditionLoop.slot_order;
                          const audStems = canonicalizeActiveStems(
                            activeAuditionLoop.stem_type,
                            activeAuditionLoop.active_stems
                          );
                          return (
                            <span className="flex items-center gap-1.5 font-mono text-emerald-300">
                              <span className="inline-block size-1.5 rounded-full bg-emerald-400" />
                              <span>AUDITIONING SLOT #{audSlot + 1}</span>
                              <StemBadges
                                stems={audStems}
                                compact
                                title={`Active stems: ${formatActiveStemsShort(audStems)}`}
                              />
                            </span>
                          );
                        })()}

                      {/* Selection Snap Grid Dropdown */}
                      <div className="flex items-center gap-1.5">
                        <span className="audio-print hidden sm:inline">SNAP</span>
                        <Select
                          value={selectionSnap}
                          onValueChange={(val) => {
                            if (isSelectionSnapMode(val)) {
                              setSelectionSnapPersisted(val);
                            }
                          }}
                        >
                          <SelectTrigger
                            size="sm"
                            aria-label="Selection snap grid"
                            title="Snap timeframe & loop edge selection to beat grid (hold Option while dragging for free-time)"
                            className={cn(
                              "h-7 min-w-[94px] bg-background/80 font-mono text-xs text-foreground",
                              selectionSnap === "off" && "text-muted-foreground"
                            )}
                          >
                            <SelectValue>
                              <span className="flex items-center gap-1">
                                <Magnet
                                  className={cn(
                                    "size-3",
                                    selectionSnap === "off"
                                      ? "text-muted-foreground/50"
                                      : "text-cyan-400"
                                  )}
                                />
                                <span>{getSelectionSnapLabel(selectionSnap)}</span>
                              </span>
                            </SelectValue>
                          </SelectTrigger>
                          <SelectContent
                            align="end"
                            alignItemWithTrigger={false}
                            className="min-w-[128px]"
                          >
                            {SELECTION_SNAP_OPTIONS.map((opt) => (
                              <SelectItem
                                key={opt.value}
                                value={opt.value}
                                className="font-mono text-xs"
                              >
                                {opt.label}
                              </SelectItem>
                            ))}
                          </SelectContent>
                        </Select>
                      </div>

                      {(() => {
                        const matchedPreset = ZOOM_PRESETS.find(
                          (z) => Math.abs(zoomLevel - z) < 0.03
                        );
                        return (
                          <div className="flex items-center gap-1.5">
                            <span className="audio-print hidden sm:inline">ZOOM</span>
                            <Select
                              value={matchedPreset !== undefined ? String(matchedPreset) : ""}
                              onValueChange={(val) => {
                                if (!val) return;
                                const parsed = Number(val);
                                if (Number.isFinite(parsed)) {
                                  handleSelectZoomPreset(parsed);
                                }
                              }}
                            >
                              <SelectTrigger
                                size="sm"
                                aria-label="Timeline zoom level"
                                title="Timeline zoom level (or pinch on timeline / Cmd+± / Cmd+0)"
                                className="h-7 min-w-[78px] bg-background/80 font-mono text-xs text-foreground"
                              >
                                <SelectValue>
                                  <span className="flex items-center gap-1">
                                    <ZoomIn className="size-3 text-muted-foreground" />
                                    <span>{formatZoomLabel(zoomLevel)}</span>
                                  </span>
                                </SelectValue>
                              </SelectTrigger>
                              <SelectContent
                                align="end"
                                alignItemWithTrigger={false}
                                className="min-w-[116px]"
                              >
                                {ZOOM_PRESETS.map((z) => (
                                  <SelectItem key={z} value={String(z)} className="font-mono text-xs">
                                    {z === 1 ? "1x (Fit)" : `${z}x`}
                                  </SelectItem>
                                ))}
                              </SelectContent>
                            </Select>
                          </div>
                        );
                      })()}
                    </div>
                  </div>

                  {/* 3-Stem Lane Headers (left gutter) + Interactive 3-Stem Waveform Canvas */}
                  <div className="flex items-stretch gap-1.5">
                    {/* Dedicated Left Stem Toggle Gutter — keeps track start (00:00.0) & left handles 100% unobstructed */}
                    <div className="flex w-[108px] shrink-0 flex-col select-none">
                      <div
                        style={{ height: `${CANVAS_HEADER_H}px` }}
                        className="flex items-center justify-between px-1"
                      >
                        <span className="audio-print text-[9px] text-muted-foreground/80">
                          STEMS
                        </span>
                        {activeStems.length < STEM_TYPES.length && (
                          <button
                            type="button"
                            onClick={handleActivateAllStems}
                            title="Activate all 3 stems"
                            className="cursor-pointer rounded px-1 py-0.5 font-mono text-[9px] font-bold text-sky-400 transition-colors hover:bg-sky-500/15 hover:text-sky-300"
                          >
                            ALL
                          </button>
                        )}
                      </div>
                      {STEM_TYPES.map((stem) => {
                        const meta = STEM_META[stem];
                        const isChecked = activeStems.includes(stem);
                        return (
                          <div
                            key={stem}
                            style={{ height: `${LANE_HEIGHT}px` }}
                            className="flex items-center border-t border-[#162033] pr-0.5"
                          >
                            <button
                              type="button"
                              role="checkbox"
                              aria-checked={isChecked}
                              aria-label={`Activate ${meta.label} stem`}
                              title={`${isChecked ? "Disable" : "Enable"} ${meta.label} stem (Option-click to solo)`}
                              onClick={(e) => handleToggleStem(stem, e.altKey)}
                              className={cn(
                                "flex h-[24px] w-full cursor-pointer items-center gap-1.5 rounded border px-1.5 font-mono text-[10px] font-bold tracking-wider transition-all",
                                isChecked
                                  ? "bg-slate-950/90 text-slate-100 shadow-sm"
                                  : "border-slate-700/70 bg-slate-950/55 text-slate-500 hover:border-slate-500 hover:text-slate-300"
                              )}
                              style={
                                isChecked
                                  ? { borderColor: meta.border, backgroundColor: meta.bg }
                                  : undefined
                              }
                            >
                              <span
                                className="flex size-3 shrink-0 items-center justify-center rounded-[3px] border transition-colors"
                                style={
                                  isChecked
                                    ? {
                                        backgroundColor: meta.color,
                                        borderColor: meta.color,
                                      }
                                    : {
                                        backgroundColor: "rgba(15, 23, 42, 0.85)",
                                        borderColor: "rgba(148, 163, 184, 0.45)",
                                      }
                                }
                              >
                                {isChecked && (
                                  <Check className="size-2.5 stroke-[3.2] text-slate-950" />
                                )}
                              </span>
                              <span className="truncate">{meta.label}</span>
                            </button>
                          </div>
                        );
                      })}
                    </div>

                    {/* Interactive 3-Stem Waveform Canvas + 60fps Playhead Overlay */}
                    <div
                      ref={waveformWrapRef}
                      onPointerDown={handleWaveformPointerDown}
                      onPointerMove={handleWaveformPointerMove}
                      onPointerUp={finishScrub}
                      onPointerCancel={finishScrub}
                      onPointerLeave={() => {
                        if (!isScrubbingRef.current) paintHoverDom(null);
                      }}
                      className={cn(
                        "relative h-[222px] min-w-0 flex-1 select-none overflow-hidden rounded",
                        edgeDrag ||
                          draftEdgeDrag ||
                          (sectionDrag?.activated && sectionDrag.kind === "boundary")
                          ? "cursor-ew-resize"
                          : sectionDrag?.activated && sectionDrag.kind === "move"
                            ? "cursor-grabbing"
                            : "cursor-pointer"
                      )}
                    >
                    <canvas ref={canvasRef} className="block h-[222px] w-full" />

                    {/* Draggable Phrase Section Bars & Boundary Handles along the top header strip */}
                    <div
                      ref={sectionOverlayRef}
                      onContextMenu={handleSectionBarContextMenu}
                      title="Right-click to add a section"
                      className="pointer-events-auto absolute inset-x-0 top-0 z-[18]"
                      style={{ height: `${CANVAS_HEADER_H}px` }}
                    >
                      {/* Section Bodies (drag horizontally to move a section, click to seek, right-click to add/edit) */}
                      {sectionOverlayLayout.bars.map((bar) => {
                        const isMovingThis = Boolean(
                          sectionDrag?.activated &&
                            sectionDrag.kind === "move" &&
                            sectionDrag.moveIdx === bar.idx
                        );
                        return (
                          <div
                            key={`sec-bar-${bar.idx}-${bar.sec.label}`}
                            data-section-bar={bar.idx}
                            data-start-sec={bar.startSec}
                            data-end-sec={bar.endSec}
                            title={`${(displaySectionLabels[bar.idx] ?? bar.sec.label).toUpperCase()} · Drag edges to adjust boundary or drag bar to move (snaps to beats · Shift for bars) · Right-click to add or edit section`}
                            onPointerDown={(e) => handleSectionBodyPointerDown(bar.idx, e)}
                            onPointerMove={handleSectionBodyPointerMove}
                            onPointerUp={(e) => finishSectionBodyDrag(e, true)}
                            onPointerCancel={(e) => finishSectionBodyDrag(e, false)}
                            style={{
                              display: bar.visible ? undefined : "none",
                              left: `${bar.leftPx}px`,
                              width: `${bar.widthPx}px`,
                              height: `${CANVAS_HEADER_H - 2}px`,
                            }}
                            className={cn(
                              "pointer-events-auto absolute top-0 z-[1] touch-none transition-colors",
                              isMovingThis
                                ? "cursor-grabbing ring-1 ring-inset ring-white/80"
                                : "cursor-grab hover:bg-white/[0.08]"
                            )}
                          />
                        );
                      })}

                      {/* Section Boundary / Seam Handles (drag to resize adjacent sections) */}
                      {sectionOverlayLayout.boundaries.map((b) => {
                        const leftLabel =
                          b.handle.leftIdx !== null
                            ? (
                                displaySectionLabels[b.handle.leftIdx] ??
                                displaySections[b.handle.leftIdx]?.label ??
                                ""
                              ).toUpperCase()
                            : null;
                        const rightLabel =
                          b.handle.rightIdx !== null
                            ? (
                                displaySectionLabels[b.handle.rightIdx] ??
                                displaySections[b.handle.rightIdx]?.label ??
                                ""
                              ).toUpperCase()
                            : null;
                        const boundaryTitle =
                          leftLabel && rightLabel
                            ? `Drag to adjust ${leftLabel} / ${rightLabel} boundary (snaps to beats · Shift for bars)`
                            : rightLabel
                              ? `Drag to adjust ${rightLabel} start (snaps to beats · Shift for bars)`
                              : `Drag to adjust ${leftLabel ?? "section"} end (snaps to beats · Shift for bars)`;
                        return (
                          <div
                            key={b.handle.key}
                            data-section-boundary={b.handle.key}
                            data-boundary-sec={b.handle.sec}
                            data-hit-width={b.hitW}
                            role="slider"
                            aria-label={boundaryTitle}
                            aria-valuemin={0}
                            aria-valuemax={Math.max(1, detail.beat_times.length - 1)}
                            aria-valuenow={b.handle.beat}
                            title={boundaryTitle}
                            onPointerEnter={(e) => {
                              e.stopPropagation();
                              paintHoverDom(null);
                            }}
                            onPointerDown={(e) =>
                              handleSectionBoundaryPointerDown(b.handle, e)
                            }
                            onPointerMove={handleSectionBoundaryPointerMove}
                            onPointerUp={(e) => finishSectionBoundaryDrag(e, true)}
                            onPointerCancel={(e) => finishSectionBoundaryDrag(e, false)}
                            style={
                              {
                                display: b.visible ? undefined : "none",
                                left: `${b.leftPx}px`,
                                width: `${b.hitW}px`,
                                height: `${CANVAS_HEADER_H - 2}px`,
                                "--handle-offset": `${b.visualOffset}px`,
                              } as React.CSSProperties
                            }
                            className="group/sec-handle pointer-events-auto absolute top-0 z-[2] cursor-ew-resize touch-none"
                          >
                            <div
                              style={{ left: "var(--handle-offset)" }}
                              className={cn(
                                "pointer-events-none absolute inset-y-0 -translate-x-1/2 transition-all",
                                b.isActive
                                  ? "w-[3px] bg-white opacity-100 shadow-[0_0_8px_rgba(255,255,255,0.9)]"
                                  : "w-[2px] bg-white/80 opacity-0 group-hover/sec-handle:opacity-100"
                              )}
                            />
                            <div
                              style={{ left: "var(--handle-offset)" }}
                              className={cn(
                                "pointer-events-none absolute top-1/2 flex h-3.5 w-[5px] -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full bg-white ring-1 ring-slate-950/80 transition-all",
                                b.isActive
                                  ? "scale-110 opacity-100 shadow-[0_0_8px_rgba(255,255,255,0.9)]"
                                  : "opacity-30 group-hover/sec-handle:scale-110 group-hover/sec-handle:opacity-100"
                              )}
                            />
                          </div>
                        );
                      })}
                    </div>

                    {/* Visual guide line at the exact snapped insertion point while the section context menu is open */}
                    {sectionContextMenu?.insertPlan &&
                      (() => {
                        const markerX =
                          ((sectionContextMenu.insertPlan.startSec - clampedViewStartSec) /
                            visibleDurationSec) *
                          canvasWidth;
                        if (markerX < -2 || markerX > canvasWidth + 2) return null;
                        return (
                          <div
                            style={{ left: `${markerX}px` }}
                            className="pointer-events-none absolute inset-y-0 z-[29] -translate-x-1/2"
                          >
                            <div
                              style={{ height: `${CANVAS_HEADER_H - 2}px` }}
                              className="mx-auto w-[3px] rounded-full bg-white shadow-[0_0_8px_rgba(255,255,255,0.95)]"
                            />
                            <div
                              style={{ height: `calc(100% - ${CANVAS_HEADER_H - 2}px)` }}
                              className="mx-auto w-px bg-white/65"
                            />
                          </div>
                        );
                      })()}

                    {/* Right-click Section Bar Context Menu (Add / Change Type / Delete Section) */}
                    <DropdownMenu
                      open={sectionContextMenu !== null}
                      onOpenChange={(open) => {
                        if (!open) setSectionContextMenu(null);
                      }}
                    >
                      {sectionContextMenu && sectionContextMenuAnchor && (
                        <DropdownMenuContent
                          anchor={sectionContextMenuAnchor}
                          side="bottom"
                          align="start"
                          sideOffset={4}
                          className="min-w-[210px]"
                          onContextMenu={(e) => e.preventDefault()}
                        >
                          {(() => {
                            const { insertPlan, targetSecIdx } = sectionContextMenu;
                            const targetSec =
                              targetSecIdx !== null ? detail.sections[targetSecIdx] ?? null : null;
                            const targetDisplayLabel =
                              targetSecIdx !== null
                                ? (displaySectionLabels[targetSecIdx] ?? targetSec?.label ?? "Section")
                                : null;
                            const posLabel = insertPlan
                              ? `${formatTrackTime(insertPlan.startSec, true)}${
                                  detail.beat_times.length >= 2 ? ` · b${insertPlan.startBeat}` : ""
                                }`
                              : null;

                            return (
                              <>
                                <DropdownMenuGroup>
                                  <DropdownMenuLabel className="flex items-center justify-between gap-2">
                                    <span>
                                      {insertPlan?.mode === "split"
                                        ? "Add Section Here"
                                        : "Add Section"}
                                    </span>
                                    {posLabel && (
                                      <span className="font-mono text-[10px] font-normal tracking-normal text-amber-300/90 normal-case">
                                        {posLabel}
                                      </span>
                                    )}
                                  </DropdownMenuLabel>
                                  {insertPlan ? (
                                    SECTION_TYPES.map((secType) => (
                                      <DropdownMenuItem
                                        key={`add-${secType.value}`}
                                        onClick={() => handleAddSectionFromMenu(secType.value)}
                                      >
                                        <span
                                          className="size-2.5 shrink-0 rounded-full ring-1 ring-white/25"
                                          style={{ backgroundColor: secType.color }}
                                        />
                                        <span className="font-medium">{secType.label}</span>
                                      </DropdownMenuItem>
                                    ))
                                  ) : (
                                    <DropdownMenuItem disabled>
                                      Section too short to split here
                                    </DropdownMenuItem>
                                  )}
                                </DropdownMenuGroup>

                                {targetSec && targetSecIdx !== null && targetDisplayLabel && (
                                  <>
                                    <DropdownMenuSeparator />
                                    <DropdownMenuSub>
                                      <DropdownMenuSubTrigger>
                                        <span
                                          className="size-2.5 shrink-0 rounded-full ring-1 ring-white/25"
                                          style={{
                                            backgroundColor:
                                              SECTION_COLORS[targetSec.label.toLowerCase()] ??
                                              "#334155",
                                          }}
                                        />
                                        <span className="truncate">
                                          Change “{targetDisplayLabel}” Type
                                        </span>
                                      </DropdownMenuSubTrigger>
                                      <DropdownMenuSubContent>
                                        {SECTION_TYPES.map((secType) => {
                                          const isCurrent =
                                            targetSec.label.toLowerCase() === secType.value;
                                          return (
                                            <DropdownMenuItem
                                              key={`change-${secType.value}`}
                                              onClick={() =>
                                                handleChangeSectionTypeFromMenu(
                                                  targetSecIdx,
                                                  secType.value
                                                )
                                              }
                                            >
                                              <span
                                                className="size-2.5 shrink-0 rounded-full ring-1 ring-white/25"
                                                style={{ backgroundColor: secType.color }}
                                              />
                                              <span className="font-medium">{secType.label}</span>
                                              {isCurrent && (
                                                <Check className="ml-auto size-3.5 text-primary" />
                                              )}
                                            </DropdownMenuItem>
                                          );
                                        })}
                                      </DropdownMenuSubContent>
                                    </DropdownMenuSub>

                                    <DropdownMenuItem
                                      variant="destructive"
                                      onClick={() => handleDeleteSectionFromMenu(targetSecIdx)}
                                    >
                                      <Trash2 className="size-3.5" />
                                      <span className="truncate">
                                        Delete “{targetDisplayLabel}”
                                      </span>
                                    </DropdownMenuItem>
                                  </>
                                )}
                              </>
                            );
                          })()}
                        </DropdownMenuContent>
                      )}
                    </DropdownMenu>

                    {/* Live Snapped Section HUD while dragging a section boundary or bar */}
                    {sectionDrag?.activated &&
                      (() => {
                        const hudSec =
                          sectionDrag.kind === "move" && sectionDrag.activeEndSec !== undefined
                            ? (sectionDrag.activeSec + sectionDrag.activeEndSec) * 0.5
                            : sectionDrag.activeSec;
                        const hudX =
                          ((hudSec - clampedViewStartSec) / visibleDurationSec) * canvasWidth;
                        const leftSecObj =
                          sectionDrag.leftIdx !== null
                            ? sectionDrag.draftSections[sectionDrag.leftIdx]
                            : null;
                        const rightSecObj =
                          sectionDrag.rightIdx !== null
                            ? sectionDrag.draftSections[sectionDrag.rightIdx]
                            : null;
                        const moveSecObj =
                          sectionDrag.moveIdx !== null
                            ? sectionDrag.draftSections[sectionDrag.moveIdx]
                            : null;
                        const accentColor =
                          (rightSecObj
                            ? SECTION_COLORS[rightSecObj.label.toLowerCase()]
                            : moveSecObj
                              ? SECTION_COLORS[moveSecObj.label.toLowerCase()]
                              : leftSecObj
                                ? SECTION_COLORS[leftSecObj.label.toLowerCase()]
                                : null) ?? "#94a3b8";

                        const hudLabels = formatSectionDisplayLabels(sectionDrag.draftSections);
                        const leftSecLabel =
                          sectionDrag.leftIdx !== null
                            ? (hudLabels[sectionDrag.leftIdx] ?? leftSecObj?.label ?? "SECTION")
                            : null;
                        const rightSecLabel =
                          sectionDrag.rightIdx !== null
                            ? (hudLabels[sectionDrag.rightIdx] ?? rightSecObj?.label ?? "SECTION")
                            : null;
                        const moveSecLabel =
                          sectionDrag.moveIdx !== null
                            ? (hudLabels[sectionDrag.moveIdx] ?? moveSecObj?.label ?? "SECTION")
                            : null;

                        return (
                          <div
                            style={{
                              left: `${Math.max(8, Math.min(canvasWidth - 230, hudX - 95))}px`,
                              top: `${CANVAS_HEADER_H + 5}px`,
                              borderColor: accentColor,
                            }}
                            className="pointer-events-none absolute z-40 flex items-center gap-1.5 rounded border bg-slate-950/95 px-2 py-0.5 font-mono text-[11px] font-semibold whitespace-nowrap text-slate-100 shadow-lg"
                          >
                            {sectionDrag.kind === "boundary" ? (
                              <>
                                {leftSecObj && rightSecObj ? (
                                  <span>
                                    <span
                                      style={{
                                        color:
                                          SECTION_COLORS[leftSecObj.label.toLowerCase()] ??
                                          "#cbd5e1",
                                      }}
                                    >
                                      {(leftSecLabel ?? leftSecObj.label).toUpperCase()}
                                    </span>
                                    <span className="mx-1 text-slate-500">|</span>
                                    <span
                                      style={{
                                        color:
                                          SECTION_COLORS[rightSecObj.label.toLowerCase()] ??
                                          "#cbd5e1",
                                      }}
                                    >
                                      {(rightSecLabel ?? rightSecObj.label).toUpperCase()}
                                    </span>
                                  </span>
                                ) : rightSecObj ? (
                                  <span style={{ color: accentColor }}>
                                    {(rightSecLabel ?? rightSecObj.label).toUpperCase()} START
                                  </span>
                                ) : (
                                  <span style={{ color: accentColor }}>
                                    {(leftSecLabel ?? leftSecObj?.label ?? "SECTION").toUpperCase()} END
                                  </span>
                                )}
                                <span className="text-slate-400">·</span>
                                <span>{formatTrackTime(sectionDrag.activeSec, true)}</span>
                                {detail.beat_times.length >= 2 && (
                                  <span className="text-amber-300">b{sectionDrag.activeBeat}</span>
                                )}
                              </>
                            ) : (
                              <>
                                <span style={{ color: accentColor }}>
                                  {(moveSecLabel ?? moveSecObj?.label ?? "SECTION").toUpperCase()}
                                </span>
                                <span className="text-slate-400">·</span>
                                {detail.beat_times.length >= 2 &&
                                sectionDrag.activeEndBeat !== undefined ? (
                                  <span>
                                    b{sectionDrag.activeBeat}–b{sectionDrag.activeEndBeat}
                                  </span>
                                ) : (
                                  <span>{formatTrackTime(sectionDrag.activeSec, true)}</span>
                                )}
                              </>
                            )}
                            <span className="rounded bg-white/10 px-1 text-[9px] font-bold tracking-wider text-slate-300">
                              {sectionDrag.snapMode === "bar" ? "BAR" : "BEAT"}
                            </span>
                          </div>
                        );
                      })()}

                    {/* Live Separating Lane Shimmer */}
                    <div
                      className="pointer-events-none absolute inset-x-0 bottom-0 z-[27]"
                      style={{ top: `${CANVAS_HEADER_H}px` }}
                    >
                      {STEM_TYPES.map((stem, laneIdx) => {
                        const meta = STEM_META[stem];
                        const isStemReady = readyStemSet.has(stem);
                        if (isStemReady) return null;
                        return (
                          <div
                            key={stem}
                            style={{
                              top: `${laneIdx * LANE_HEIGHT}px`,
                              height: `${LANE_HEIGHT}px`,
                            }}
                            className="pointer-events-none absolute inset-x-0 flex items-center justify-center bg-slate-950/35"
                          >
                            <span
                              className="animate-stem-separating inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 font-mono text-[10px] font-semibold tracking-wide"
                              style={
                                {
                                  color: meta.color,
                                  "--stem-color": meta.color,
                                  "--stem-delay": `${laneIdx * 160}ms`,
                                } as React.CSSProperties
                              }
                            >
                              <Loader2 className="relative z-10 size-2.5 animate-spin" />
                              <span className="relative z-10">Separating {meta.label}…</span>
                            </span>
                          </div>
                        );
                      })}
                    </div>

                    {/* Active Dragged Timeframe Draft Selection Highlight + Intro/Outro Wings + Drag Handles */}
                    {draftSelectionGeometry && (
                      <>
                        {draftSelectionGeometry.hasIntro && (
                          <div
                            ref={draftIntroOverlayRef}
                            style={{
                              display: draftSelectionGeometry.showIntroBox ? undefined : "none",
                              left: `${draftSelectionGeometry.introClampedL}px`,
                              width: `${Math.max(2, draftSelectionGeometry.introClampedR - draftSelectionGeometry.introClampedL)}px`,
                              top: `${CANVAS_HEADER_H}px`,
                              bottom: 0,
                              backgroundImage:
                                "repeating-linear-gradient(-45deg, rgba(56,189,248,0.18) 0 4px, rgba(56,189,248,0.06) 4px 8px)",
                            }}
                            className="pointer-events-none absolute z-[24] border-y border-l border-dashed border-sky-400/80"
                          >
                            {draftSelectionGeometry.introClampedR -
                              draftSelectionGeometry.introClampedL >=
                              30 && (
                              <span className="absolute top-1 left-1 rounded bg-slate-950/90 px-1 py-px font-mono text-[9px] font-bold text-sky-300 ring-1 ring-sky-400/60">
                                INTRO
                              </span>
                            )}
                          </div>
                        )}
                        {draftSelectionGeometry.hasOutro && (
                          <div
                            ref={draftOutroOverlayRef}
                            style={{
                              display: draftSelectionGeometry.showOutroBox ? undefined : "none",
                              left: `${draftSelectionGeometry.outroClampedL}px`,
                              width: `${Math.max(2, draftSelectionGeometry.outroClampedR - draftSelectionGeometry.outroClampedL)}px`,
                              top: `${CANVAS_HEADER_H}px`,
                              bottom: 0,
                              backgroundImage:
                                "repeating-linear-gradient(-45deg, rgba(251,146,60,0.20) 0 4px, rgba(251,146,60,0.06) 4px 8px)",
                            }}
                            className="pointer-events-none absolute z-[24] border-y border-r border-dashed border-orange-400/80"
                          >
                            {draftSelectionGeometry.outroClampedR -
                              draftSelectionGeometry.outroClampedL >=
                              32 && (
                              <span className="absolute top-1 right-1 rounded bg-slate-950/90 px-1 py-px font-mono text-[9px] font-bold text-orange-300 ring-1 ring-orange-400/60">
                                OUTRO
                              </span>
                            )}
                          </div>
                        )}
                        <div
                          ref={draftOverlayRef}
                          style={{
                            display: draftSelectionGeometry.showBox ? undefined : "none",
                            left: `${draftSelectionGeometry.clampedL}px`,
                            width: `${Math.max(2, draftSelectionGeometry.clampedR - draftSelectionGeometry.clampedL)}px`,
                            top: `${CANVAS_HEADER_H}px`,
                            bottom: 0,
                          }}
                          className="pointer-events-none absolute z-[24] bg-cyan-400/18"
                        >
                          <div className="absolute top-1 left-1.5 rounded bg-slate-950/90 px-1.5 py-0.5 font-mono text-[10px] font-bold whitespace-nowrap text-cyan-300 ring-1 ring-cyan-400/50">
                            {draftSelectionGeometry.freeTime
                              ? `${(draftSelectionGeometry.eSec - draftSelectionGeometry.sSec).toFixed(2)}s`
                              : formatLoopLengthLong(
                                  draftSelectionGeometry.beatSpan,
                                  Math.max(1, Math.round(draftSelectionGeometry.beatSpan / 4))
                                )}
                          </div>
                        </div>

                        {/* Draft Outer Intro Handle (when draft has Intro wing) */}
                        {draftSelectionGeometry.hasIntro && (
                          <div
                            ref={draftIntroHandleRef}
                            role="slider"
                            aria-label="Resize draft intro"
                            title="Drag to resize Intro (drag right to loop start to clear · Option for free-time)"
                            onPointerEnter={(e) => {
                              e.stopPropagation();
                              paintHoverDom(null);
                            }}
                            onPointerDown={(e) => handleDraftEdgePointerDown("intro", e)}
                            onPointerMove={handleDraftEdgePointerMove}
                            onPointerUp={(e) => finishDraftEdgeDrag(e, true)}
                            onPointerCancel={(e) => finishDraftEdgeDrag(e, false)}
                            style={
                              {
                                display: draftSelectionGeometry.introHandle.show
                                  ? undefined
                                  : "none",
                                left: `${draftSelectionGeometry.introHandle.hitStart}px`,
                                width: `${draftSelectionGeometry.introHandle.handleW}px`,
                                top: `${CANVAS_HEADER_H}px`,
                                bottom: 0,
                                "--handle-offset": `${draftSelectionGeometry.introHandle.visualOffset}px`,
                              } as React.CSSProperties
                            }
                            className="group/draft-intro absolute z-[27] cursor-ew-resize touch-none"
                          >
                            <div
                              style={{
                                left: "var(--handle-offset)",
                                backgroundColor: "#38bdf8",
                                boxShadow:
                                  draftSelectionGeometry.activeEdge === "intro"
                                    ? "0 0 10px #38bdf8"
                                    : undefined,
                              }}
                              className={cn(
                                "pointer-events-none absolute inset-y-0 -translate-x-1/2 transition-all",
                                draftSelectionGeometry.activeEdge === "intro"
                                  ? "w-[3px] opacity-100"
                                  : "w-[2px] opacity-85 group-hover/draft-intro:w-[3px] group-hover/draft-intro:opacity-100"
                              )}
                            />
                            <div
                              style={{
                                left: "clamp(3px, var(--handle-offset), calc(100% - 3px))",
                                backgroundColor: "#38bdf8",
                                boxShadow: "0 0 8px rgba(56, 189, 248, 0.85)",
                              }}
                              className="pointer-events-none absolute top-1/2 flex h-5 w-[5px] -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full ring-1 ring-slate-950/85"
                            />
                          </div>
                        )}

                        {/* Draft Outer Outro Handle (when draft has Outro wing) */}
                        {draftSelectionGeometry.hasOutro && (
                          <div
                            ref={draftOutroHandleRef}
                            role="slider"
                            aria-label="Resize draft outro"
                            title="Drag to resize Outro (drag left to loop end to clear · Option for free-time)"
                            onPointerEnter={(e) => {
                              e.stopPropagation();
                              paintHoverDom(null);
                            }}
                            onPointerDown={(e) => handleDraftEdgePointerDown("outro", e)}
                            onPointerMove={handleDraftEdgePointerMove}
                            onPointerUp={(e) => finishDraftEdgeDrag(e, true)}
                            onPointerCancel={(e) => finishDraftEdgeDrag(e, false)}
                            style={
                              {
                                display: draftSelectionGeometry.outroHandle.show
                                  ? undefined
                                  : "none",
                                left: `${draftSelectionGeometry.outroHandle.hitStart}px`,
                                width: `${draftSelectionGeometry.outroHandle.handleW}px`,
                                top: `${CANVAS_HEADER_H}px`,
                                bottom: 0,
                                "--handle-offset": `${draftSelectionGeometry.outroHandle.visualOffset}px`,
                              } as React.CSSProperties
                            }
                            className="group/draft-outro absolute z-[27] cursor-ew-resize touch-none"
                          >
                            <div
                              style={{
                                left: "var(--handle-offset)",
                                backgroundColor: "#fb923c",
                                boxShadow:
                                  draftSelectionGeometry.activeEdge === "outro"
                                    ? "0 0 10px #fb923c"
                                    : undefined,
                              }}
                              className={cn(
                                "pointer-events-none absolute inset-y-0 -translate-x-1/2 transition-all",
                                draftSelectionGeometry.activeEdge === "outro"
                                  ? "w-[3px] opacity-100"
                                  : "w-[2px] opacity-85 group-hover/draft-outro:w-[3px] group-hover/draft-outro:opacity-100"
                              )}
                            />
                            <div
                              style={{
                                left: "clamp(3px, var(--handle-offset), calc(100% - 3px))",
                                backgroundColor: "#fb923c",
                                boxShadow: "0 0 8px rgba(251, 146, 60, 0.85)",
                              }}
                              className="pointer-events-none absolute top-1/2 flex h-5 w-[5px] -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full ring-1 ring-slate-950/85"
                            />
                          </div>
                        )}

                        {/* Left Edge (Selection Start) Handle */}
                        <div
                          ref={draftLeftHandleRef}
                          role="slider"
                          aria-label="Resize selection start"
                          aria-valuemin={0}
                          aria-valuemax={Math.max(0, draftSelectionGeometry.endBeat - 1)}
                          aria-valuenow={draftSelectionGeometry.startBeat}
                          title={
                            isFreeTimeSnap
                              ? "Drag left edge to resize start · Shift+drag left for Intro (Snap: Off)"
                              : `Drag left edge to resize start · Shift+drag left for Intro (Snap: ${getSelectionSnapLabel(selectionSnap)} · Option for free-time)`
                          }
                          onPointerEnter={(e) => {
                            e.stopPropagation();
                            paintHoverDom(null);
                          }}
                          onPointerDown={(e) => handleDraftEdgePointerDown("start", e)}
                          onPointerMove={handleDraftEdgePointerMove}
                          onPointerUp={(e) => finishDraftEdgeDrag(e, true)}
                          onPointerCancel={(e) => finishDraftEdgeDrag(e, false)}
                          style={
                            {
                              display: draftSelectionGeometry.showLeftHandle ? undefined : "none",
                              left: `${draftSelectionGeometry.leftHitStart}px`,
                              width: `${draftSelectionGeometry.leftHandleW}px`,
                              top: `${CANVAS_HEADER_H}px`,
                              bottom: 0,
                              "--handle-offset": `${draftSelectionGeometry.leftVisualOffset}px`,
                            } as React.CSSProperties
                          }
                          className="group/draft-handle absolute z-[26] cursor-ew-resize touch-none"
                        >
                          <div
                            style={{
                              left: "var(--handle-offset)",
                              backgroundColor: "#22d3ee",
                              boxShadow:
                                draftSelectionGeometry.activeEdge === "start"
                                  ? "0 0 10px #22d3ee"
                                  : undefined,
                            }}
                            className={cn(
                              "pointer-events-none absolute inset-y-0 -translate-x-1/2 transition-all",
                              draftSelectionGeometry.activeEdge === "start"
                                ? "w-[3px] opacity-100"
                                : "w-[2px] opacity-90 group-hover/draft-handle:w-[3px] group-hover/draft-handle:opacity-100"
                            )}
                          />
                          <div
                            style={{
                              left: "clamp(3px, var(--handle-offset), calc(100% - 3px))",
                              backgroundColor: "#22d3ee",
                              boxShadow: "0 0 8px rgba(34, 211, 238, 0.85)",
                            }}
                            className={cn(
                              "pointer-events-none absolute top-1/2 flex h-7 w-[6px] -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full ring-1 ring-slate-950/85 transition-transform",
                              draftSelectionGeometry.activeEdge === "start"
                                ? "scale-110 opacity-100"
                                : "opacity-90 group-hover/draft-handle:scale-110 group-hover/draft-handle:opacity-100"
                            )}
                          >
                            <span className="h-3 w-[1.5px] rounded-full bg-slate-950/75" />
                          </div>
                        </div>

                        {/* Right Edge (Selection End) Handle */}
                        <div
                          ref={draftRightHandleRef}
                          role="slider"
                          aria-label="Resize selection end"
                          aria-valuemin={draftSelectionGeometry.startBeat + 1}
                          aria-valuemax={Math.max(1, detail.beat_times.length - 1)}
                          aria-valuenow={draftSelectionGeometry.endBeat}
                          title={
                            isFreeTimeSnap
                              ? "Drag right edge to resize end · Shift+drag right for Outro (Snap: Off)"
                              : `Drag right edge to resize end · Shift+drag right for Outro (Snap: ${getSelectionSnapLabel(selectionSnap)} · Option for free-time)`
                          }
                          onPointerEnter={(e) => {
                            e.stopPropagation();
                            paintHoverDom(null);
                          }}
                          onPointerDown={(e) => handleDraftEdgePointerDown("end", e)}
                          onPointerMove={handleDraftEdgePointerMove}
                          onPointerUp={(e) => finishDraftEdgeDrag(e, true)}
                          onPointerCancel={(e) => finishDraftEdgeDrag(e, false)}
                          style={
                            {
                              display: draftSelectionGeometry.showRightHandle ? undefined : "none",
                              left: `${draftSelectionGeometry.rightHitStart}px`,
                              width: `${draftSelectionGeometry.rightHandleW}px`,
                              top: `${CANVAS_HEADER_H}px`,
                              bottom: 0,
                              "--handle-offset": `${draftSelectionGeometry.rightVisualOffset}px`,
                            } as React.CSSProperties
                          }
                          className="group/draft-handle absolute z-[26] cursor-ew-resize touch-none"
                        >
                          <div
                            style={{
                              left: "var(--handle-offset)",
                              backgroundColor: "#22d3ee",
                              boxShadow:
                                draftSelectionGeometry.activeEdge === "end"
                                  ? "0 0 10px #22d3ee"
                                  : undefined,
                            }}
                            className={cn(
                              "pointer-events-none absolute inset-y-0 -translate-x-1/2 transition-all",
                              draftSelectionGeometry.activeEdge === "end"
                                ? "w-[3px] opacity-100"
                                : "w-[2px] opacity-90 group-hover/draft-handle:w-[3px] group-hover/draft-handle:opacity-100"
                            )}
                          />
                          <div
                            style={{
                              left: "clamp(3px, var(--handle-offset), calc(100% - 3px))",
                              backgroundColor: "#22d3ee",
                              boxShadow: "0 0 8px rgba(34, 211, 238, 0.85)",
                            }}
                            className={cn(
                              "pointer-events-none absolute top-1/2 flex h-7 w-[6px] -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full ring-1 ring-slate-950/85 transition-transform",
                              draftSelectionGeometry.activeEdge === "end"
                                ? "scale-110 opacity-100"
                                : "opacity-90 group-hover/draft-handle:scale-110 group-hover/draft-handle:opacity-100"
                            )}
                          >
                            <span className="h-3 w-[1.5px] rounded-full bg-slate-950/75" />
                          </div>
                        </div>

                        {/* Live Range HUD while dragging a selection edge or Intro/Outro wing */}
                        {draftSelectionGeometry.activeEdge && (
                          <div
                            style={{
                              left: `${Math.max(
                                8,
                                Math.min(
                                  canvasWidth - 230,
                                  (draftSelectionGeometry.activeEdge === "start"
                                    ? draftSelectionGeometry.leftPx
                                    : draftSelectionGeometry.activeEdge === "end"
                                      ? draftSelectionGeometry.rightPx
                                      : draftSelectionGeometry.activeEdge === "intro"
                                        ? draftSelectionGeometry.introHandle.px
                                        : draftSelectionGeometry.outroHandle.px) - 95
                                )
                              )}px`,
                              top: `${CANVAS_HEADER_H + 5}px`,
                            }}
                            className={cn(
                              "pointer-events-none absolute z-40 flex items-center gap-1.5 rounded border bg-slate-950/95 px-2 py-0.5 font-mono text-[11px] font-semibold whitespace-nowrap text-slate-100 shadow-lg",
                              draftSelectionGeometry.activeEdge === "intro"
                                ? "border-sky-400/80"
                                : draftSelectionGeometry.activeEdge === "outro"
                                  ? "border-orange-400/80"
                                  : "border-cyan-400/70"
                            )}
                          >
                            <span
                              className={
                                draftSelectionGeometry.activeEdge === "intro"
                                  ? "text-sky-300"
                                  : draftSelectionGeometry.activeEdge === "outro"
                                    ? "text-orange-300"
                                    : "text-cyan-300"
                              }
                            >
                              {draftSelectionGeometry.activeEdge === "start"
                                ? "START"
                                : draftSelectionGeometry.activeEdge === "end"
                                  ? "END"
                                  : draftSelectionGeometry.activeEdge === "intro"
                                    ? "INTRO"
                                    : "OUTRO"}
                            </span>
                            {draftSelectionGeometry.activeEdge === "intro" ? (
                              <span>
                                {draftSelectionGeometry.introBeats > 1e-4
                                  ? `${formatBeatSpanCompact(draftSelectionGeometry.introBeats)} (${(draftSelectionGeometry.sSec - draftSelectionGeometry.introStartSec).toFixed(2)}s)`
                                  : "None"}
                              </span>
                            ) : draftSelectionGeometry.activeEdge === "outro" ? (
                              <span>
                                {draftSelectionGeometry.outroBeats > 1e-4
                                  ? `${formatBeatSpanCompact(draftSelectionGeometry.outroBeats)} (${(draftSelectionGeometry.outroEndSec - draftSelectionGeometry.eSec).toFixed(2)}s)`
                                  : "None"}
                              </span>
                            ) : draftSelectionGeometry.freeTime ? (
                              <span>
                                {formatTrackTime(draftSelectionGeometry.sSec, true)}–
                                {formatTrackTime(draftSelectionGeometry.eSec, true)} ·{" "}
                                {(draftSelectionGeometry.eSec - draftSelectionGeometry.sSec).toFixed(2)}s
                              </span>
                            ) : (
                              <span>
                                {formatBeatPosLabel(draftSelectionGeometry.startBeatPos!)}–
                                {formatBeatPosLabel(draftSelectionGeometry.endBeatPos!)} ·{" "}
                                {formatLoopLengthLong(
                                  draftSelectionGeometry.beatSpan,
                                  Math.max(1, Math.round(draftSelectionGeometry.beatSpan / 4))
                                )}
                              </span>
                            )}
                            <span className="rounded bg-white/10 px-1 text-[9px] font-bold tracking-wider text-slate-300 uppercase">
                              {getSelectionSnapLabel(draftSelectionGeometry.snapMode)}
                            </span>
                          </div>
                        )}
                      </>
                    )}

                    {/* Draggable Left/Right Loop Handles + Dedicated Outer Intro/Outro Handles */}
                    {selectedLoop && selectionGeometry && (
                      <>
                        {/* Outer Intro Wing Handle */}
                        {selectionGeometry.hasIntro && (
                          <div
                            ref={introHandleRef}
                            role="slider"
                            aria-label="Resize sample intro"
                            title="Drag to resize Intro (drag right to loop start to clear · Option for free-time)"
                            onPointerEnter={(e) => {
                              e.stopPropagation();
                              paintHoverDom(null);
                            }}
                            onPointerDown={(e) => handleEdgePointerDown("intro", e)}
                            onPointerMove={handleEdgePointerMove}
                            onPointerUp={(e) => finishEdgeDrag(e, true)}
                            onPointerCancel={(e) => finishEdgeDrag(e, false)}
                            style={
                              {
                                display: selectionGeometry.introHandle.show ? undefined : "none",
                                left: `${selectionGeometry.introHandle.hitStart}px`,
                                width: `${selectionGeometry.introHandle.handleW}px`,
                                top: `${CANVAS_HEADER_H}px`,
                                bottom: 0,
                                "--handle-offset": `${selectionGeometry.introHandle.visualOffset}px`,
                              } as React.CSSProperties
                            }
                            className="group/intro-handle absolute z-[27] cursor-ew-resize touch-none"
                          >
                            <div
                              style={{
                                left: "var(--handle-offset)",
                                backgroundColor: "#38bdf8",
                                boxShadow:
                                  selectionGeometry.activeEdge === "intro"
                                    ? "0 0 10px #38bdf8"
                                    : undefined,
                              }}
                              className={cn(
                                "pointer-events-none absolute inset-y-0 -translate-x-1/2 transition-all",
                                selectionGeometry.activeEdge === "intro"
                                  ? "w-[3px] opacity-100"
                                  : "w-[2px] opacity-85 group-hover/intro-handle:w-[3px] group-hover/intro-handle:opacity-100"
                              )}
                            />
                            <div
                              style={{
                                left: "clamp(3px, var(--handle-offset), calc(100% - 3px))",
                                backgroundColor: "#38bdf8",
                                boxShadow: "0 0 8px rgba(56, 189, 248, 0.85)",
                              }}
                              className={cn(
                                "pointer-events-none absolute top-1/2 flex h-5 w-[5px] -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full ring-1 ring-slate-950/80 transition-transform",
                                selectionGeometry.activeEdge === "intro"
                                  ? "scale-115 opacity-100"
                                  : "opacity-90 group-hover/intro-handle:scale-115 group-hover/intro-handle:opacity-100"
                              )}
                            />
                          </div>
                        )}

                        {/* Outer Outro Wing Handle */}
                        {selectionGeometry.hasOutro && (
                          <div
                            ref={outroHandleRef}
                            role="slider"
                            aria-label="Resize sample outro"
                            title="Drag to resize Outro (drag left to loop end to clear · Option for free-time)"
                            onPointerEnter={(e) => {
                              e.stopPropagation();
                              paintHoverDom(null);
                            }}
                            onPointerDown={(e) => handleEdgePointerDown("outro", e)}
                            onPointerMove={handleEdgePointerMove}
                            onPointerUp={(e) => finishEdgeDrag(e, true)}
                            onPointerCancel={(e) => finishEdgeDrag(e, false)}
                            style={
                              {
                                display: selectionGeometry.outroHandle.show ? undefined : "none",
                                left: `${selectionGeometry.outroHandle.hitStart}px`,
                                width: `${selectionGeometry.outroHandle.handleW}px`,
                                top: `${CANVAS_HEADER_H}px`,
                                bottom: 0,
                                "--handle-offset": `${selectionGeometry.outroHandle.visualOffset}px`,
                              } as React.CSSProperties
                            }
                            className="group/outro-handle absolute z-[27] cursor-ew-resize touch-none"
                          >
                            <div
                              style={{
                                left: "var(--handle-offset)",
                                backgroundColor: "#fb923c",
                                boxShadow:
                                  selectionGeometry.activeEdge === "outro"
                                    ? "0 0 10px #fb923c"
                                    : undefined,
                              }}
                              className={cn(
                                "pointer-events-none absolute inset-y-0 -translate-x-1/2 transition-all",
                                selectionGeometry.activeEdge === "outro"
                                  ? "w-[3px] opacity-100"
                                  : "w-[2px] opacity-85 group-hover/outro-handle:w-[3px] group-hover/outro-handle:opacity-100"
                              )}
                            />
                            <div
                              style={{
                                left: "clamp(3px, var(--handle-offset), calc(100% - 3px))",
                                backgroundColor: "#fb923c",
                                boxShadow: "0 0 8px rgba(251, 146, 60, 0.85)",
                              }}
                              className={cn(
                                "pointer-events-none absolute top-1/2 flex h-5 w-[5px] -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full ring-1 ring-slate-950/80 transition-transform",
                                selectionGeometry.activeEdge === "outro"
                                  ? "scale-115 opacity-100"
                                  : "opacity-90 group-hover/outro-handle:scale-115 group-hover/outro-handle:opacity-100"
                              )}
                            />
                          </div>
                        )}

                        {/* Left Edge (Start Beat) Handle */}
                        <div
                          ref={leftHandleRef}
                          role="slider"
                          aria-label="Resize loop start beat"
                          aria-valuemin={0}
                          aria-valuemax={Math.max(0, selectionGeometry.endBeat - 1)}
                          aria-valuenow={selectionGeometry.startBeat}
                          title={
                            isFreeTimeSnap
                              ? "Drag left edge to resize start · Shift+drag left to add/resize Intro (Snap: Off)"
                              : `Drag left edge to resize start · Shift+drag left to add/resize Intro (Snap: ${getSelectionSnapLabel(selectionSnap)} · Option for free-time)`
                          }
                          onPointerEnter={(e) => {
                            e.stopPropagation();
                            paintHoverDom(null);
                          }}
                          onPointerDown={(e) => handleEdgePointerDown("start", e)}
                          onPointerMove={handleEdgePointerMove}
                          onPointerUp={(e) => finishEdgeDrag(e, true)}
                          onPointerCancel={(e) => finishEdgeDrag(e, false)}
                          style={
                            {
                              display: selectionGeometry.showLeftHandle ? undefined : "none",
                              left: `${selectionGeometry.leftHitStart}px`,
                              width: `${selectionGeometry.leftHandleW}px`,
                              top: `${CANVAS_HEADER_H}px`,
                              bottom: 0,
                              "--handle-offset": `${selectionGeometry.leftVisualOffset}px`,
                            } as React.CSSProperties
                          }
                          className="group/handle absolute z-[25] cursor-ew-resize touch-none"
                        >
                          <div
                            style={{
                              left: "var(--handle-offset)",
                              backgroundColor:
                                selectedLoopAccent?.color ??
                                STEM_META[normalizeStemType(selectedLoop.stem_type)].color,
                              boxShadow:
                                selectionGeometry.activeEdge === "start"
                                  ? `0 0 10px ${selectedLoopAccent?.color ?? STEM_META[normalizeStemType(selectedLoop.stem_type)].color}`
                                  : undefined,
                            }}
                            className={cn(
                              "pointer-events-none absolute inset-y-0 -translate-x-1/2 transition-all",
                              selectionGeometry.activeEdge === "start"
                                ? "w-[3px] opacity-100"
                                : "w-[2px] opacity-75 group-hover/handle:w-[3px] group-hover/handle:opacity-100"
                            )}
                          />
                          <div
                            style={{
                              left: "clamp(3px, var(--handle-offset), calc(100% - 3px))",
                              backgroundColor:
                                selectedLoopAccent?.color ??
                                STEM_META[normalizeStemType(selectedLoop.stem_type)].color,
                              boxShadow: `0 0 8px ${selectedLoopAccent?.color ?? STEM_META[normalizeStemType(selectedLoop.stem_type)].color}`,
                            }}
                            className={cn(
                              "pointer-events-none absolute top-1/2 flex h-7 w-[6px] -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full ring-1 ring-slate-950/80 transition-transform",
                              selectionGeometry.activeEdge === "start"
                                ? "scale-110 opacity-100"
                                : "opacity-85 group-hover/handle:scale-110 group-hover/handle:opacity-100"
                            )}
                          >
                            <span className="h-3 w-[1.5px] rounded-full bg-slate-950/70" />
                          </div>
                        </div>

                        {/* Right Edge (End Beat) Handle */}
                        <div
                          ref={rightHandleRef}
                          role="slider"
                          aria-label="Resize loop end beat"
                          aria-valuemin={selectionGeometry.startBeat + 1}
                          aria-valuemax={Math.max(1, detail.beat_times.length - 1)}
                          aria-valuenow={selectionGeometry.endBeat}
                          title={
                            isFreeTimeSnap
                              ? "Drag right edge to resize end · Shift+drag right to add/resize Outro (Snap: Off)"
                              : `Drag right edge to resize end · Shift+drag right to add/resize Outro (Snap: ${getSelectionSnapLabel(selectionSnap)} · Option for free-time)`
                          }
                          onPointerEnter={(e) => {
                            e.stopPropagation();
                            paintHoverDom(null);
                          }}
                          onPointerDown={(e) => handleEdgePointerDown("end", e)}
                          onPointerMove={handleEdgePointerMove}
                          onPointerUp={(e) => finishEdgeDrag(e, true)}
                          onPointerCancel={(e) => finishEdgeDrag(e, false)}
                          style={
                            {
                              display: selectionGeometry.showRightHandle ? undefined : "none",
                              left: `${selectionGeometry.rightHitStart}px`,
                              width: `${selectionGeometry.rightHandleW}px`,
                              top: `${CANVAS_HEADER_H}px`,
                              bottom: 0,
                              "--handle-offset": `${selectionGeometry.rightVisualOffset}px`,
                            } as React.CSSProperties
                          }
                          className="group/handle absolute z-[25] cursor-ew-resize touch-none"
                        >
                          <div
                            style={{
                              left: "var(--handle-offset)",
                              backgroundColor:
                                selectedLoopAccent?.color ??
                                STEM_META[normalizeStemType(selectedLoop.stem_type)].color,
                              boxShadow:
                                selectionGeometry.activeEdge === "end"
                                  ? `0 0 10px ${selectedLoopAccent?.color ?? STEM_META[normalizeStemType(selectedLoop.stem_type)].color}`
                                  : undefined,
                            }}
                            className={cn(
                              "pointer-events-none absolute inset-y-0 -translate-x-1/2 transition-all",
                              selectionGeometry.activeEdge === "end"
                                ? "w-[3px] opacity-100"
                                : "w-[2px] opacity-75 group-hover/handle:w-[3px] group-hover/handle:opacity-100"
                            )}
                          />
                          <div
                            style={{
                              left: "clamp(3px, var(--handle-offset), calc(100% - 3px))",
                              backgroundColor:
                                selectedLoopAccent?.color ??
                                STEM_META[normalizeStemType(selectedLoop.stem_type)].color,
                              boxShadow: `0 0 8px ${selectedLoopAccent?.color ?? STEM_META[normalizeStemType(selectedLoop.stem_type)].color}`,
                            }}
                            className={cn(
                              "pointer-events-none absolute top-1/2 flex h-7 w-[6px] -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full ring-1 ring-slate-950/80 transition-transform",
                              selectionGeometry.activeEdge === "end"
                                ? "scale-110 opacity-100"
                                : "opacity-85 group-hover/handle:scale-110 group-hover/handle:opacity-100"
                            )}
                          >
                            <span className="h-3 w-[1.5px] rounded-full bg-slate-950/70" />
                          </div>
                        </div>

                        {/* Live Snapped Beat Range HUD while dragging an edge or Intro/Outro wing */}
                        {selectionGeometry.activeEdge && (
                          <div
                            style={{
                              left: `${Math.max(
                                8,
                                Math.min(
                                  canvasWidth - 220,
                                  (selectionGeometry.activeEdge === "start"
                                    ? selectionGeometry.leftPx
                                    : selectionGeometry.activeEdge === "end"
                                      ? selectionGeometry.rightPx
                                      : selectionGeometry.activeEdge === "intro"
                                        ? selectionGeometry.introHandle.px
                                        : selectionGeometry.outroHandle.px) - 85
                                )
                              )}px`,
                              top: `${CANVAS_HEADER_H + 5}px`,
                              borderColor:
                                selectionGeometry.activeEdge === "intro"
                                  ? "rgba(56, 189, 248, 0.8)"
                                  : selectionGeometry.activeEdge === "outro"
                                    ? "rgba(251, 146, 60, 0.8)"
                                    : (selectedLoopAccent?.border ??
                                      STEM_META[normalizeStemType(selectedLoop.stem_type)].border),
                            }}
                            className="pointer-events-none absolute z-40 flex items-center gap-1.5 rounded border bg-slate-950/95 px-2 py-0.5 font-mono text-[11px] font-semibold whitespace-nowrap text-slate-100 shadow-lg"
                          >
                            <span
                              style={{
                                color:
                                  selectionGeometry.activeEdge === "intro"
                                    ? "#7dd3fc"
                                    : selectionGeometry.activeEdge === "outro"
                                      ? "#fdba74"
                                      : (selectedLoopAccent?.color ??
                                        STEM_META[normalizeStemType(selectedLoop.stem_type)].color),
                              }}
                            >
                              {selectionGeometry.activeEdge === "start"
                                ? "START"
                                : selectionGeometry.activeEdge === "end"
                                  ? "END"
                                  : selectionGeometry.activeEdge === "intro"
                                    ? "INTRO"
                                    : "OUTRO"}
                            </span>
                            {selectionGeometry.activeEdge === "intro" ? (
                              <span>
                                {selectionGeometry.introBeats > 1e-4
                                  ? `${formatBeatSpanCompact(selectionGeometry.introBeats)} (${(selectionGeometry.sSec - selectionGeometry.introStartSec).toFixed(2)}s)`
                                  : "None (cleared)"}
                              </span>
                            ) : selectionGeometry.activeEdge === "outro" ? (
                              <span>
                                {selectionGeometry.outroBeats > 1e-4
                                  ? `${formatBeatSpanCompact(selectionGeometry.outroBeats)} (${(selectionGeometry.outroEndSec - selectionGeometry.eSec).toFixed(2)}s)`
                                  : "None (cleared)"}
                              </span>
                            ) : selectionGeometry.snapMode === "off" ||
                              selectionGeometry.startBeatPos === null ||
                              selectionGeometry.endBeatPos === null ? (
                              <span>
                                {formatTrackTime(selectionGeometry.sSec, true)}–
                                {formatTrackTime(selectionGeometry.eSec, true)} ·{" "}
                                {(selectionGeometry.eSec - selectionGeometry.sSec).toFixed(2)}s
                              </span>
                            ) : (
                              <span>
                                {formatBeatPosLabel(selectionGeometry.startBeatPos)}–
                                {formatBeatPosLabel(selectionGeometry.endBeatPos)} ·{" "}
                                {formatLoopLengthLong(
                                  selectionGeometry.beatSpan,
                                  selectedLoop.bar_count
                                )}
                              </span>
                            )}
                            <span className="rounded bg-white/10 px-1 text-[9px] font-bold tracking-wider text-slate-300 uppercase">
                              {getSelectionSnapLabel(selectionGeometry.snapMode)}
                            </span>
                          </div>
                        )}
                      </>
                    )}

                    {/* Hover seek hairline + time/beat preview (zero React re-renders) */}
                    <div
                      ref={hoverMarkerRef}
                      className="pointer-events-none absolute inset-y-0 z-10 hidden"
                    >
                      <div className="h-full w-px bg-white/35" />
                      <div
                        ref={hoverLabelRef}
                        className="absolute top-6 rounded bg-slate-950/90 px-1.5 py-0.5 font-mono text-[11px] whitespace-nowrap text-slate-200 ring-1 ring-white/20"
                      />
                    </div>

                    {/* Whole-Track Playhead */}
                    <div
                      ref={trackPlayheadRef}
                      className="pointer-events-none absolute inset-y-0 z-20 -translate-x-1/2"
                    >
                      <div
                        className={cn(
                          "mx-auto h-0 w-0 border-x-[5px] border-t-[7px] border-x-transparent transition-colors",
                          isTrackPlaying || scrubSec !== null
                            ? "border-t-white"
                            : activeAuditionLoop
                              ? "border-t-white/40"
                              : "border-t-sky-300/90"
                        )}
                      />
                      <div
                        className={cn(
                          "mx-auto h-[calc(100%-7px)] w-[2px] transition-opacity",
                          isTrackPlaying || scrubSec !== null
                            ? "bg-white shadow-[0_0_8px_rgba(255,255,255,0.95),0_0_16px_rgba(56,189,248,0.7)]"
                            : activeAuditionLoop
                              ? "bg-white/30"
                              : "bg-sky-300/85 shadow-[0_0_6px_rgba(56,189,248,0.5)]"
                        )}
                      />
                    </div>

                    {/* Active Loop Audition Playhead (emerald, inside loop window) */}
                    {activeAuditionLoop && (
                      <div
                        ref={loopPlayheadRef}
                        className="pointer-events-none absolute inset-y-0 z-30 -translate-x-1/2"
                      >
                        <div className="mx-auto h-0 w-0 border-x-[5px] border-t-[7px] border-x-transparent border-t-emerald-400" />
                        <div className="mx-auto h-[calc(100%-7px)] w-[2px] bg-emerald-400 shadow-[0_0_10px_rgba(52,211,153,0.95)]" />
                      </div>
                    )}
                    </div>
                  </div>

                  {/* Interactive Overview Scrollbar / Minimap when zoomed in */}
                  {zoomLevel > 1.005 && (
                    <div className="flex items-center gap-2">
                      <span
                        ref={minimapStartLabelRef}
                        className="w-[46px] shrink-0 font-mono text-[10px] tabular-nums text-muted-foreground"
                      >
                        {formatTrackTime(Math.max(0, clampedViewStartSec), true)}
                      </span>
                      <div
                        ref={minimapTrackRef}
                        onPointerDown={handleMinimapPointerDown}
                        onPointerMove={handleMinimapPointerMove}
                        onPointerUp={handleMinimapPointerUp}
                        onPointerCancel={handleMinimapPointerUp}
                        title="Drag or click to pan the zoomed timeline"
                        className="relative h-3.5 flex-1 cursor-grab overflow-hidden rounded bg-[#080c13] ring-1 ring-border/70 active:cursor-grabbing"
                      >
                        {/* Phrase section strips */}
                        {displaySections.map((sec, idx) => {
                          const { startSec: sSec, endSec: eSec } = getSectionTimeBounds(
                            sec,
                            detail.beat_times,
                            trackDurationSec
                          );
                          const leftPct = (sSec / trackDurationSec) * 100;
                          const widthPct = Math.max(0.4, ((eSec - sSec) / trackDurationSec) * 100);
                          return (
                            <div
                              key={`${sec.label}-${idx}`}
                              style={{
                                left: `${leftPct}%`,
                                width: `${widthPct}%`,
                                backgroundColor: SECTION_COLORS[sec.label.toLowerCase()] ?? "#334155",
                              }}
                              className="pointer-events-none absolute inset-y-0 opacity-30"
                            />
                          );
                        })}

                        {/* Selected loop indicator */}
                        {selectedLoop && selectionGeometry && (
                          <div
                            style={{
                              left: `${(selectionGeometry.sSec / trackDurationSec) * 100}%`,
                              width: `${Math.max(
                                0.5,
                                ((selectionGeometry.eSec - selectionGeometry.sSec) /
                                  trackDurationSec) *
                                  100
                              )}%`,
                              backgroundColor:
                                selectedLoopAccent?.color ??
                                STEM_META[normalizeStemType(selectedLoop.stem_type)].color,
                            }}
                            className="pointer-events-none absolute inset-y-[2px] rounded-[2px] opacity-80"
                          />
                        )}

                        {/* Active draft selection indicator */}
                        {draftSelectionGeometry && (
                          <div
                            style={{
                              left: `${(draftSelectionGeometry.sSec / trackDurationSec) * 100}%`,
                              width: `${Math.max(
                                0.5,
                                ((draftSelectionGeometry.eSec - draftSelectionGeometry.sSec) /
                                  trackDurationSec) *
                                  100
                              )}%`,
                              backgroundColor: "#22d3ee",
                            }}
                            className="pointer-events-none absolute inset-y-[2px] rounded-[2px] opacity-90"
                          />
                        )}

                        {/* Playhead tick */}
                        <div
                          ref={minimapPlayheadRef}
                          style={{
                            left: `${Math.max(
                              0,
                              Math.min(100, (displayTrackPosSec / trackDurationSec) * 100)
                            )}%`,
                          }}
                          className={cn(
                            "pointer-events-none absolute inset-y-0 z-10 w-[2px] -translate-x-1/2",
                            activeAuditionLoop ? "bg-emerald-400" : "bg-sky-300"
                          )}
                        />

                        {/* Visible viewport thumb */}
                        <div
                          ref={minimapThumbRef}
                          style={{
                            left: `${(clampedViewStartSec / trackDurationSec) * 100}%`,
                            width: `${(1 / zoomLevel) * 100}%`,
                            minWidth: "18px",
                          }}
                          className="pointer-events-none absolute inset-y-0 z-20 rounded-[3px] border border-sky-300/90 bg-sky-400/20 shadow-[0_0_8px_rgba(56,189,248,0.35)]"
                        />
                      </div>
                      <span
                        ref={minimapEndLabelRef}
                        className="w-[46px] shrink-0 text-right font-mono text-[10px] tabular-nums text-muted-foreground"
                      >
                        {formatTrackTime(
                          Math.min(
                            trackDurationSec,
                            Math.max(0, clampedViewStartSec + visibleDurationSec)
                          ),
                          true
                        )}
                      </span>
                      <Toggle
                        size="sm"
                        variant="outline"
                        pressed={centerPlayhead}
                        onPressedChange={handleToggleCenterPlayhead}
                        aria-label="Lock playhead in center"
                        title={
                          centerPlayhead
                            ? "Playhead locked in center — click to unlock"
                            : "Lock playhead in center so waveforms scroll"
                        }
                        className="h-5 w-5 min-w-5 shrink-0 cursor-pointer rounded border-border/70 bg-[#080c13] p-0 text-muted-foreground hover:border-border hover:bg-muted/60 hover:text-foreground data-pressed:border-sky-400/80 data-pressed:bg-sky-500/20 data-pressed:text-sky-300 data-pressed:shadow-[0_0_8px_rgba(56,189,248,0.3)]"
                      >
                        <LocateFixed className="size-3" />
                      </Toggle>
                    </div>
                  )}
            </>
          ) : (
            <div className="h-[224px] w-full" />
          )}
        </div>

        {/* Inline Draft Timeframe Sample Creator Bar */}
        {effectiveDraftRange && detail && (
          <div className="audio-body flex flex-wrap items-center gap-2 rounded-xl border border-cyan-500/45 bg-cyan-950/20 px-3 py-2">
            <span className="inline-flex items-center gap-1.5 font-mono text-[11px] font-bold text-cyan-300">
              <Scissors className="size-3.5" />
              NEW SAMPLE
            </span>

            <span className="rounded border border-cyan-500/30 bg-background/70 px-1.5 py-0.5 font-mono text-[10px] tabular-nums text-cyan-200">
              {formatTrackTime(effectiveDraftRange.startSec, true)} –{" "}
              {formatTrackTime(effectiveDraftRange.endSec, true)} (
              {draftSelectionGeometry?.freeTime ?? isFreeTimeSnap
                ? `${(effectiveDraftRange.endSec - effectiveDraftRange.startSec).toFixed(2)}s`
                : formatLoopLengthLong(
                    draftSelectionGeometry?.beatSpan ??
                      Math.max(1, effectiveDraftRange.endBeat - effectiveDraftRange.startBeat),
                    Math.max(
                      1,
                      Math.round(
                        (draftSelectionGeometry?.beatSpan ??
                          effectiveDraftRange.endBeat - effectiveDraftRange.startBeat) / 4
                      )
                    )
                  )}
              )
            </span>

            {(effectiveDraftRange.introBeats ?? 0) > 1e-4 && (
              <span className="inline-flex items-center gap-1 rounded border border-sky-400/50 bg-sky-500/15 px-1.5 py-0.5 font-mono text-[10px] font-bold text-sky-200">
                IN {formatBeatSpanCompact(effectiveDraftRange.introBeats!)}
                <button
                  type="button"
                  onClick={() => {
                    const next = { ...effectiveDraftRange, introBeats: 0 };
                    draftRangeRef.current = next;
                    setDraftRange(next);
                  }}
                  className="ml-0.5 text-sky-300/80 hover:text-white"
                  title="Clear draft Intro"
                >
                  ×
                </button>
              </span>
            )}
            {(effectiveDraftRange.outroBeats ?? 0) > 1e-4 && (
              <span className="inline-flex items-center gap-1 rounded border border-orange-400/50 bg-orange-500/15 px-1.5 py-0.5 font-mono text-[10px] font-bold text-orange-200">
                OUT {formatBeatSpanCompact(effectiveDraftRange.outroBeats!)}
                <button
                  type="button"
                  onClick={() => {
                    const next = { ...effectiveDraftRange, outroBeats: 0 };
                    draftRangeRef.current = next;
                    setDraftRange(next);
                  }}
                  className="ml-0.5 text-orange-300/80 hover:text-white"
                  title="Clear draft Outro"
                >
                  ×
                </button>
              </span>
            )}

            <Input
              className="h-7 w-44 bg-background/80 text-xs"
              placeholder="Sample name…"
              value={draftName}
              onChange={(e) => setDraftName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  void handleCreateSampleFromDraft(Boolean(targetSlot));
                }
              }}
            />

            {/* Loop vs One-Shot */}
            <div className="inline-flex h-7 overflow-hidden rounded-md border border-border bg-background/70 p-0.5 font-mono text-[10px]">
              <button
                type="button"
                onClick={() => setDraftPlayMode("loop")}
                className={cn(
                  "rounded px-2 font-semibold transition-colors",
                  draftPlayMode === "loop"
                    ? "bg-primary text-primary-foreground"
                    : "text-muted-foreground hover:text-foreground"
                )}
              >
                Loop
              </button>
              <button
                type="button"
                onClick={() => setDraftPlayMode("one_shot")}
                className={cn(
                  "rounded px-2 font-semibold transition-colors",
                  draftPlayMode === "one_shot"
                    ? "bg-amber-500 text-slate-950"
                    : "text-muted-foreground hover:text-foreground"
                )}
              >
                One-Shot
              </button>
            </div>

            <Toggle
              size="sm"
              variant="outline"
              pressed={isFreeTimeSnap}
              onPressedChange={(pressed) =>
                setSelectionSnapPersisted(pressed ? "off" : lastSnappedModeRef.current)
              }
              className="h-7 px-2 font-mono text-[10px]"
              title="Toggle free-time selection (Snap: Off) vs beat-grid snapping"
            >
              Free-Time
            </Toggle>

            <Toggle
              size="sm"
              variant="outline"
              pressed={draftKeySync}
              onPressedChange={setDraftKeySync}
              className="h-7 px-2 font-mono text-[10px]"
              title="Pitch-match this sample to the deck master key"
            >
              Key Sync
            </Toggle>

            {draftPlayMode === "one_shot" && (
              <>
                <Toggle
                  size="sm"
                  variant="outline"
                  pressed={draftQuantizeOneshot}
                  onPressedChange={setDraftQuantizeOneshot}
                  className="h-7 px-2 font-mono text-[10px]"
                  title="Wait for deck quantize grid before firing one-shot (off = instant)"
                >
                  Quantize
                </Toggle>
                <Toggle
                  size="sm"
                  variant="outline"
                  pressed={draftWarpEnabled}
                  onPressedChange={setDraftWarpEnabled}
                  className="h-7 px-2 font-mono text-[10px]"
                  title="Time-stretch one-shot to deck BPM"
                >
                  Warp
                </Toggle>
              </>
            )}

            <div className="ml-auto flex items-center gap-1.5">
              {targetSlot ? (
                <>
                  <Button
                    size="xs"
                    variant="outline"
                    disabled={creatingSample}
                    onClick={() => void handleCreateSampleFromDraft(false)}
                    className="h-7 px-2.5 text-xs"
                  >
                    Add Only
                  </Button>
                  <Button
                    size="xs"
                    disabled={creatingSample}
                    onClick={() => void handleCreateSampleFromDraft(true)}
                    className="h-7 gap-1.5 bg-sky-500 px-3 text-xs font-bold text-slate-950 hover:bg-sky-400"
                  >
                    {creatingSample ? (
                      <Loader2 className="size-3 animate-spin" />
                    ) : (
                      <Plus className="size-3.5" />
                    )}
                    Save &amp; Load → Lane {targetSlot.lane + 1} · #
                    {getBlockSlotNumber(targetSlot.lane, targetSlot.slot)}
                  </Button>
                </>
              ) : (
                <Button
                  size="xs"
                  disabled={creatingSample}
                  onClick={() => void handleCreateSampleFromDraft(false)}
                  className="h-7 gap-1.5 bg-cyan-500 px-3 text-xs font-bold text-slate-950 hover:bg-cyan-400"
                >
                  {creatingSample ? (
                    <Loader2 className="size-3 animate-spin" />
                  ) : (
                    <Plus className="size-3.5" />
                  )}
                  Add Sample
                </Button>
              )}
              <Button
                size="icon-xs"
                variant="ghost"
                onClick={() => {
                  draftEdgeDragRef.current = null;
                  setDraftEdgeDrag(null);
                  draftRangeRef.current = null;
                  setDraftRange(null);
                }}
                className="h-7 w-7 text-muted-foreground"
                title="Clear timeframe selection"
              >
                <X className="size-3.5" />
              </Button>
            </div>
          </div>
        )}

        {/* Selected Loop Fine Inspector */}
        {selectedLoop && detail && (
          <div className="audio-body flex flex-wrap items-center gap-2 rounded-xl border border-border px-3 py-2">
            <Badge
              variant="outline"
              className="h-6 px-2 font-mono text-[11px] font-bold"
              style={{
                background:
                  selectedLoopAccent?.bg ??
                  STEM_META[normalizeStemType(selectedLoop.stem_type)].bg,
                borderColor:
                  selectedLoopAccent?.border ??
                  STEM_META[normalizeStemType(selectedLoop.stem_type)].border,
                color:
                  selectedLoopAccent?.color ??
                  STEM_META[normalizeStemType(selectedLoop.stem_type)].color,
              }}
            >
              SLOT #{(selectedLoopSlotIdx ?? selectedLoop.slot_order) + 1}
            </Badge>

            <Input
              className="h-7 w-48 bg-background/80 text-xs"
              value={labelDraft}
              onChange={(e) => handleLabelInputChange(e.target.value)}
              onBlur={flushLabelInput}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  flushLabelInput();
                  e.currentTarget.blur();
                }
              }}
              title="Loop Pad Label"
            />

            {activeStems.includes("vocals") && (selectedLoop.intro_beats ?? 0) <= 1e-4 && (
              <ParameterField
                label="Vocal Pickup"
                shortLabel="PICKUP"
                unit="ms"
                size="sm"
                min={0}
                max={650}
                step={10}
                largeStep={50}
                precision={0}
                value={Math.round(selectedLoop.pickup_ms)}
                onValueChange={(v) => void handleUpdateSelectedLoop({ pickup_ms: v })}
                className="w-36 bg-background/80"
              />
            )}

            {/* Intro & Outro Wing Chips (only shown when active; Shift+drag loop edges on waveform) */}
            {((selectedLoop.intro_beats ?? 0) > 1e-4 || (selectedLoop.outro_beats ?? 0) > 1e-4) && (
              <div className="flex items-center gap-1">
                {(selectedLoop.intro_beats ?? 0) > 1e-4 && (
                  <span
                    className="inline-flex h-7 items-center gap-1 rounded-md border border-sky-400/50 bg-sky-500/15 px-2 font-mono text-[10px] font-bold text-sky-200"
                    title="Intro plays once before Beat 1 (quantized auto-start launches early so Beat 1 lands on the grid). Drag cyan handle to resize."
                  >
                    IN {formatBeatSpanCompact(selectedLoop.intro_beats!)}
                    <button
                      type="button"
                      onClick={() =>
                        void handleUpdateSelectedLoop({ intro_beats: 0 }, { playFromStart: true })
                      }
                      className="ml-0.5 cursor-pointer rounded px-0.5 text-sky-300/80 hover:bg-sky-400/20 hover:text-white"
                      title="Remove Intro"
                    >
                      ×
                    </button>
                  </span>
                )}
                {(selectedLoop.outro_beats ?? 0) > 1e-4 && (
                  <span
                    className="inline-flex h-7 items-center gap-1 rounded-md border border-orange-400/50 bg-orange-500/15 px-2 font-mono text-[10px] font-bold text-orange-200"
                    title="Outro plays smoothly when stopping the loop (press Stop twice to cut immediately). Drag orange handle to resize."
                  >
                    OUT {formatBeatSpanCompact(selectedLoop.outro_beats!)}
                    <button
                      type="button"
                      onClick={() => void handleUpdateSelectedLoop({ outro_beats: 0 })}
                      className="ml-0.5 cursor-pointer rounded px-0.5 text-orange-300/80 hover:bg-orange-400/20 hover:text-white"
                      title="Remove Outro"
                    >
                      ×
                    </button>
                  </span>
                )}
              </div>
            )}

            {/* Loop vs One-Shot toggle */}
            <div className="inline-flex h-7 overflow-hidden rounded-md border border-border bg-background/70 p-0.5 font-mono text-[10px]">
              <button
                type="button"
                onClick={() => void handleUpdateSelectedLoop({ play_mode: "loop" })}
                className={cn(
                  "rounded px-1.5 font-semibold transition-colors",
                  (selectedLoop.play_mode ?? "loop") === "loop"
                    ? "bg-primary text-primary-foreground"
                    : "text-muted-foreground hover:text-foreground"
                )}
              >
                Loop
              </button>
              <button
                type="button"
                onClick={() => void handleUpdateSelectedLoop({ play_mode: "one_shot" })}
                className={cn(
                  "rounded px-1.5 font-semibold transition-colors",
                  selectedLoop.play_mode === "one_shot"
                    ? "bg-amber-500 text-slate-950"
                    : "text-muted-foreground hover:text-foreground"
                )}
              >
                1-Shot
              </button>
            </div>

            <Toggle
              size="sm"
              variant="outline"
              pressed={selectedLoop.key_sync ?? true}
              onPressedChange={(ks) => void handleUpdateSelectedLoop({ key_sync: ks })}
              className="h-7 px-2 font-mono text-[10px] data-pressed:border-sky-500/50 data-pressed:bg-sky-500/15 data-pressed:text-sky-200"
              title="Match this sample's key to the deck master key"
            >
              Key Sync
            </Toggle>

            {selectedLoop.play_mode === "one_shot" && (
              <>
                <Toggle
                  size="sm"
                  variant="outline"
                  pressed={selectedLoop.quantize_oneshot ?? false}
                  onPressedChange={(q) => void handleUpdateSelectedLoop({ quantize_oneshot: q })}
                  className="h-7 px-2 font-mono text-[10px]"
                  title="Quantize one-shot trigger to deck grid"
                >
                  Quantize
                </Toggle>
                <Toggle
                  size="sm"
                  variant="outline"
                  pressed={selectedLoop.warp_enabled ?? true}
                  onPressedChange={(w) => void handleUpdateSelectedLoop({ warp_enabled: w })}
                  className="h-7 px-2 font-mono text-[10px]"
                  title="Time-stretch one-shot to deck BPM"
                >
                  Warp
                </Toggle>
              </>
            )}

            {/* Per-sample Key override */}
            <Select
              value={selectedLoop.camelot_override ?? "__inherit__"}
              onValueChange={(val) =>
                void handleUpdateSelectedLoop({
                  camelot_override: val === "__inherit__" ? "" : (val ?? ""),
                })
              }
            >
              <SelectTrigger
                size="sm"
                className="h-7 w-[86px] bg-background/80 font-mono text-[11px]"
                title="Sample Key (inherits track key by default)"
              >
                <SelectValue>
                  {selectedLoop.camelot_override
                    ? selectedLoop.camelot_override
                    : detail.track.camelot_key
                      ? `${detail.track.camelot_key} *`
                      : "Key"}
                </SelectValue>
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="__inherit__" className="font-mono text-xs">
                  Track ({detail.track.camelot_key ?? "—"})
                </SelectItem>
                {CAMELOT_KEYS.map((k) => (
                  <SelectItem key={k.code} value={k.code} className="font-mono text-xs">
                    {k.code} · {k.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>

            <Toggle
              size="sm"
              variant="outline"
              pressed={selectedLoop.warp_mode === "bar_lock"}
              onPressedChange={(barLock) =>
                void handleUpdateSelectedLoop({
                  warp_mode: barLock ? "bar_lock" : "beat_lock",
                })
              }
              className="h-7 px-2.5 text-xs data-pressed:bg-primary data-pressed:text-primary-foreground"
            >
              Warp: {selectedLoop.warp_mode === "beat_lock" ? "Beat-Lock" : "Bar-Lock"}
            </Toggle>

            {/* Per-sample Stop FX (Echo Out / Reverb Out / Dub Wash / Soft Fade / Tape Stop) */}
            {(() => {
              const stopFxKind: StopFxKind = selectedLoop.stop_fx ?? "none";
              const stopMeta = STOP_FX_META[stopFxKind];
              const stopBeats = selectedLoop.stop_fx_beats ?? stopMeta.defaultBeats;
              const stopDecay = selectedLoop.stop_fx_decay ?? stopMeta.defaultDecay;
              const nearestDecay = STOP_FX_DECAY_PRESETS.reduce((best, p) =>
                Math.abs(p.value - stopDecay) < Math.abs(best.value - stopDecay) ? p : best
              );
              const nearestBeat = STOP_FX_BEAT_OPTIONS.reduce((best, o) =>
                Math.abs(o.value - stopBeats) < Math.abs(best.value - stopBeats) ? o : best
              );
              return (
                <div className="inline-flex items-center gap-1">
                  <Select
                    value={stopFxKind}
                    onValueChange={(val) => {
                      const next = (val ?? "none") as StopFxKind;
                      const m = STOP_FX_META[next];
                      void handleUpdateSelectedLoop({
                        stop_fx: next,
                        stop_fx_beats: next === stopFxKind ? stopBeats : m.defaultBeats,
                        stop_fx_decay: next === stopFxKind ? stopDecay : m.defaultDecay,
                      });
                    }}
                  >
                    <SelectTrigger
                      size="sm"
                      className="h-7 w-[112px] bg-background/80 font-mono text-[10.5px]"
                      style={
                        stopFxKind !== "none"
                          ? {
                              borderColor: `color-mix(in srgb, ${stopMeta.accent} 60%, transparent)`,
                              color: `color-mix(in srgb, ${stopMeta.accent} 85%, #ffffff)`,
                            }
                          : undefined
                      }
                      title={`Stop FX: ${stopMeta.description}`}
                    >
                      <SelectValue>
                        {stopFxKind === "none" ? "Stop: Cut" : `Stop: ${stopMeta.short}`}
                      </SelectValue>
                    </SelectTrigger>
                    <SelectContent>
                      {STOP_FX_LIST.map((kind) => {
                        const m = STOP_FX_META[kind];
                        return (
                          <SelectItem key={kind} value={kind} className="font-mono text-xs">
                            <span
                              className="inline-block size-2 rounded-full"
                              style={{ backgroundColor: m.accent }}
                            />
                            <span>{m.label}</span>
                          </SelectItem>
                        );
                      })}
                    </SelectContent>
                  </Select>

                  {stopMeta.showsBeats && (
                    <Select
                      value={String(nearestBeat.value)}
                      onValueChange={(val) => {
                        const parsed = Number(val);
                        if (Number.isFinite(parsed)) {
                          void handleUpdateSelectedLoop({ stop_fx_beats: parsed });
                        }
                      }}
                    >
                      <SelectTrigger
                        size="sm"
                        className="h-7 w-[64px] bg-background/80 font-mono text-[10.5px]"
                        title={`${stopMeta.beatsLabel} (beats)`}
                      >
                        <SelectValue>{nearestBeat.label}b</SelectValue>
                      </SelectTrigger>
                      <SelectContent>
                        {STOP_FX_BEAT_OPTIONS.map((opt) => (
                          <SelectItem
                            key={opt.value}
                            value={String(opt.value)}
                            className="font-mono text-xs"
                          >
                            {opt.label} beat{opt.value === 1 ? "" : "s"}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  )}

                  {stopMeta.showsDecay && (
                    <Select
                      value={String(nearestDecay.value)}
                      onValueChange={(val) => {
                        const parsed = Number(val);
                        if (Number.isFinite(parsed)) {
                          void handleUpdateSelectedLoop({ stop_fx_decay: parsed });
                        }
                      }}
                    >
                      <SelectTrigger
                        size="sm"
                        className="h-7 w-[72px] bg-background/80 font-mono text-[10.5px]"
                        title={stopMeta.decayLabel}
                      >
                        <SelectValue>{nearestDecay.label}</SelectValue>
                      </SelectTrigger>
                      <SelectContent>
                        {STOP_FX_DECAY_PRESETS.map((p) => (
                          <SelectItem
                            key={p.label}
                            value={String(p.value)}
                            className="font-mono text-xs"
                          >
                            {p.label}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  )}
                </div>
              );
            })()}

            <div className="ml-auto flex items-center gap-1.5">
              {onEditSample && (
                <Button
                  size="xs"
                  variant="outline"
                  onClick={() => onEditSample(selectedLoop.id, detail.track.id)}
                  className="h-7 gap-1.5 px-2.5 text-xs font-medium"
                  title="Open full-page Sample Editor for all sample settings"
                >
                  <SlidersHorizontal className="size-3.5 text-primary" />
                  Edit Sample
                </Button>
              )}
              {targetSlot && (
                <Button
                  size="xs"
                  onClick={() => void handleLoadSelectedToTargetSlot()}
                  className="h-7 gap-1.5 bg-sky-500 px-2.5 text-xs font-bold text-slate-950 hover:bg-sky-400"
                >
                  Load → Lane {targetSlot.lane + 1} · #
                  {getBlockSlotNumber(targetSlot.lane, targetSlot.slot)}
                </Button>
              )}
              <Button
                size="icon-sm"
                variant="destructive"
                className="h-7 w-7"
                aria-label="Delete selected sample"
                title="Delete selected sample (Backspace)"
                onClick={() => void handleDeleteSelectedLoop()}
              >
                <Trash2 className="size-3.5" />
              </Button>
            </div>
          </div>
        )}

        {/* Unified 8–16 Sample Slots Grid (Performance-style pads: click empty slot to start a 16-beat sample, drag to move/swap) */}
        {detail && (() => {
          const draggedPrepLoop = slotDrag
            ? detail.loops.find((l) => l.id === slotDrag.loopId) ?? null
            : null;
          return (
          <div className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl border border-border bg-card">
            <div
              className={cn(
                "relative shrink-0 overflow-hidden border-b px-3 py-1.5 transition-colors duration-150",
                slotDrag?.isDelete
                  ? "border-b-destructive"
                  : slotDrag
                    ? "border-b-destructive/50"
                    : "border-b-border/80"
              )}
            >
              <div
                className={cn(
                  "flex w-full flex-wrap items-center justify-between gap-2 transition-opacity duration-150",
                  slotDrag !== null && "pointer-events-none opacity-0"
                )}
                aria-hidden={slotDrag !== null || undefined}
              >
              <div className="flex items-center gap-2">
                <span className="audio-print font-bold">SAMPLE SLOTS</span>
                <span className="rounded border border-border/80 bg-background/70 px-1.5 py-0.5 font-mono text-[10px] font-semibold tabular-nums text-foreground/85">
                  {prepSlotLayout.occupiedCount}/{prepSlotLayout.visibleSlotCount}
                </span>
                <span className="hidden text-[11px] text-muted-foreground lg:inline">
                  Click any empty slot to start a 16-beat sample · Drag pads to move, swap, or delete
                </span>
              </div>

              <div className="flex items-center gap-1.5">
                <Button
                  size="xs"
                  variant="outline"
                  disabled={prepSlotLayout.firstEmptySlot === null || creatingSlotIdx !== null}
                  onClick={() => void handleCreateLoopFromCheckedStems()}
                  className="h-6 gap-1 px-2 text-[11px]"
                  title="Start a 16-beat sample in the next empty slot"
                >
                  <Plus className="size-3" />
                  Add 16-Beat
                </Button>
              </div>
              </div>

              <DragDeleteMorphOverlay
                active={slotDrag !== null}
                armed={Boolean(slotDrag?.isDelete)}
                badge="DELETE"
                idleLabel="Drag here to delete sample"
                armedLabel={
                  draggedPrepLoop
                    ? `Release to delete “${draggedPrepLoop.label}”`
                    : "Release to delete sample"
                }
              />
            </div>

            <ScrollArea className="min-h-0 flex-1">
              <div
                data-prep-slot-grid="true"
                className="grid auto-rows-[minmax(88px,1fr)] grid-cols-2 gap-2 p-2.5 select-none md:grid-cols-4"
              >
                {prepSlotLayout.visibleSlots.map((lp, slotIdx) => {
                  const isEmpty = lp === null;
                  const isCreatingThis = creatingSlotIdx === slotIdx;
                  const isDragSource = slotDrag !== null && slotDrag.sourceSlot === slotIdx;
                  const isDragTarget = slotDrag !== null && slotDrag.targetSlot === slotIdx;
                  const isSwapTarget = isDragTarget && Boolean(slotDrag?.isSwap);
                  const isMoveTarget = isDragTarget && !isSwapTarget;

                  if (isEmpty) {
                    return (
                      <div
                        key={`slot-${slotIdx}`}
                        data-prep-slot={slotIdx}
                        role="button"
                        tabIndex={0}
                        aria-label={`Start new 16-beat sample in Slot #${slotIdx + 1}`}
                        onClick={() => {
                          if (performance.now() - lastSlotDragEndAtRef.current < 150) return;
                          void handleCreateSampleInSlot(slotIdx);
                        }}
                        onKeyDown={(e) => {
                          if (e.key === "Enter" || e.key === " ") {
                            e.preventDefault();
                            void handleCreateSampleInSlot(slotIdx);
                          }
                        }}
                        className={cn(
                          "group/slot relative flex min-h-0 cursor-pointer flex-col items-center justify-center gap-1 rounded-lg border border-dashed p-2.5 outline-none transition-colors focus-visible:ring-1 focus-visible:ring-ring",
                          isMoveTarget
                            ? "border-solid border-sky-400 bg-sky-500/15 ring-2 ring-sky-400/70"
                            : "border-border/45 bg-background/20 hover:border-primary/50 hover:bg-primary/[0.06]"
                        )}
                        title={`Click to start a new 16-beat sample in Slot #${slotIdx + 1}`}
                      >
                        <div
                          className={cn(
                            "flex items-center gap-1.5 font-mono text-xs transition-colors",
                            isMoveTarget
                              ? "font-semibold text-sky-300"
                              : "text-muted-foreground/60 group-hover/slot:text-primary"
                          )}
                        >
                          {isCreatingThis ? (
                            <>
                              <Loader2 className="size-3.5 animate-spin text-primary" />
                              <span>Starting #{slotIdx + 1}…</span>
                            </>
                          ) : isMoveTarget ? (
                            <span>Drop → #{slotIdx + 1}</span>
                          ) : (
                            <>
                              <Plus className="size-3.5 text-muted-foreground/45 transition-colors group-hover/slot:text-primary" />
                              <span className="font-semibold">#{slotIdx + 1}</span>
                            </>
                          )}
                        </div>
                        {!isMoveTarget && !isCreatingThis && (
                          <span className="font-mono text-[10px] text-muted-foreground/70 opacity-0 transition-opacity group-hover/slot:opacity-100">
                            New 16-beat sample
                          </span>
                        )}
                      </div>
                    );
                  }

                  const isSelected = lp.id === selectedLoopId;
                  const isPlaying = cuePreviewLoopId === lp.id;
                  const isLoading = pendingAuditionId === lp.id && !isPlaying;
                  const accent = resolveLoopAccent(lp);
                  const lpStems = accent.activeStems;
                  const isOneShot = lp.play_mode === "one_shot";
                  const vis = loopCardVisuals.get(lp.id);
                  const beatCount = Math.max(
                    1,
                    lp.end_beat - lp.start_beat || lp.bar_count * 4
                  );
                  const isFreeTimeLoop =
                    typeof lp.start_sec === "number" &&
                    Number.isFinite(lp.start_sec) &&
                    typeof lp.end_sec === "number" &&
                    Number.isFinite(lp.end_sec) &&
                    lp.end_sec > lp.start_sec;
                  const prepMode = isPlaying
                    ? "loop"
                    : !cuePreviewLoopId && isTrackPlaying
                      ? "track"
                      : null;

                  return (
                    <div
                      key={`slot-${slotIdx}`}
                      data-prep-slot={slotIdx}
                      data-slot-card={lp.id}
                      role="button"
                      tabIndex={0}
                      onPointerDown={(e) => handleStartSlotDrag(slotIdx, lp.id, e)}
                      onContextMenu={(e) => {
                        e.preventDefault();
                        e.stopPropagation();
                        if (slotDrag) return;
                        setSectionContextMenu(null);
                        setLoopCardContextMenu({
                          loopId: lp.id,
                          slotIdx,
                          clientX: e.clientX,
                          clientY: e.clientY,
                        });
                      }}
                      onClick={() => {
                        if (performance.now() - lastSlotDragEndAtRef.current < 150) {
                          return;
                        }
                        handleSelectLoop(lp.id);
                      }}
                      onKeyDown={(e) => {
                        if (e.key === "Enter" || e.key === " ") {
                          e.preventDefault();
                          handleSelectLoop(lp.id);
                        } else if (e.altKey && e.key === "ArrowLeft" && slotIdx > 0) {
                          e.preventDefault();
                          void handleMoveOrSwapPrepSlot(slotIdx, slotIdx - 1);
                        } else if (
                          e.altKey &&
                          e.key === "ArrowRight" &&
                          slotIdx < prepSlotLayout.visibleSlotCount - 1
                        ) {
                          e.preventDefault();
                          void handleMoveOrSwapPrepSlot(slotIdx, slotIdx + 1);
                        } else if (e.altKey && e.key === "ArrowUp" && slotIdx >= 4) {
                          e.preventDefault();
                          void handleMoveOrSwapPrepSlot(slotIdx, slotIdx - 4);
                        } else if (
                          e.altKey &&
                          e.key === "ArrowDown" &&
                          slotIdx + 4 < prepSlotLayout.visibleSlotCount
                        ) {
                          e.preventDefault();
                          void handleMoveOrSwapPrepSlot(slotIdx, slotIdx + 4);
                        }
                      }}
                      style={
                        !isPlaying && !isDragSource && !isSwapTarget
                          ? isSelected
                            ? {
                                borderColor: accent.border,
                                backgroundColor: accent.bg,
                              }
                            : lp.color
                              ? {
                                  borderColor: `color-mix(in srgb, ${accent.color} 48%, transparent)`,
                                  backgroundColor: `color-mix(in srgb, ${accent.color} 10%, transparent)`,
                                }
                              : undefined
                          : undefined
                      }
                      className={cn(
                        "group relative flex min-h-0 cursor-grab flex-col justify-between gap-1 overflow-hidden rounded-lg border p-2 transition-all outline-none select-none active:cursor-grabbing focus-visible:ring-1 focus-visible:ring-ring",
                        isDragSource
                          ? "scale-[0.98] border-dashed border-primary/50 bg-primary/8 opacity-40"
                          : isSwapTarget
                            ? "!opacity-100 border-solid border-amber-400 bg-amber-500/15 ring-2 ring-amber-400/70"
                            : isPlaying
                              ? "border-emerald-400/80 bg-emerald-500/12 shadow-[0_0_12px_-3px_rgba(52,211,153,0.45)]"
                              : isSelected
                                ? "ring-1 ring-white/10"
                                : "border-border bg-background/65 hover:border-border/90 hover:bg-accent/55"
                      )}
                      title={`${lp.label}\nSlot #${slotIdx + 1} · Stems: ${formatActiveStemsShort(lpStems)}\nClick: select & audition · Right-click: actions · Drag: move or swap slot`}
                    >
                      {isSwapTarget && (
                        <span className="pointer-events-none absolute right-1.5 bottom-1.5 z-10 rounded bg-amber-400 px-1.5 py-0.5 font-mono text-[8.5px] font-extrabold tracking-wider text-slate-950 shadow-sm">
                          SWAP
                        </span>
                      )}

                      {/* Top metadata row: Slot #, Stem badge, 1-SHOT, Key */}
                      <div className="flex shrink-0 items-center justify-between gap-1">
                        <div className="flex min-w-0 items-center gap-1 overflow-hidden">
                          <span className="inline-flex shrink-0 items-center gap-1 font-mono text-[10px] font-bold text-muted-foreground">
                            {isLoading ? (
                              <Loader2 className="size-2.5 shrink-0 animate-spin text-emerald-400" />
                            ) : isPlaying ? (
                              <Square className="size-2 shrink-0 fill-emerald-400 text-emerald-400" />
                            ) : (
                              <Play className="size-2 shrink-0 opacity-60 transition-opacity group-hover:opacity-100" />
                            )}
                            #{slotIdx + 1}
                          </span>

                          <StemBadges
                            stems={lpStems}
                            compact
                            title={`Active stems: ${formatActiveStemsShort(lpStems)}`}
                          />

                          {isOneShot && (
                            <span
                              className="inline-flex shrink-0 items-center gap-0.5 rounded border border-amber-500/40 bg-amber-500/15 px-1 py-[1px] font-mono text-[8.5px] font-bold leading-none text-amber-300"
                              title="One-Shot sample"
                            >
                              <Zap className="size-2.5 shrink-0" aria-hidden="true" />
                              1-SHOT
                            </span>
                          )}

                          {lp.camelot_override && (
                            <span
                              className="shrink-0 font-mono text-[9.5px] font-bold"
                              style={{ color: CAMELOT_COLORS[lp.camelot_override] }}
                            >
                              {lp.camelot_override}
                            </span>
                          )}
                        </div>
                      </div>

                      {/* Title + Timeline span */}
                      <div className="min-w-0">
                        <div className="truncate text-xs font-semibold leading-tight text-foreground">
                          {lp.label}
                        </div>
                        <div className="mt-0.5 flex items-center justify-between gap-1 font-mono text-[10px] text-muted-foreground">
                          <span className="truncate tabular-nums">
                            {isFreeTimeLoop
                              ? `${formatTrackTime(lp.start_sec!, true)}–${formatTrackTime(lp.end_sec!, true)} (${(lp.end_sec! - lp.start_sec!).toFixed(1)}s)`
                              : `b${lp.start_beat}–b${lp.end_beat} (${formatLoopBarsShort(lp.end_beat - lp.start_beat, lp.bar_count)})`}
                          </span>
                          {isPlaying && cuePreviewExiting && (
                            <span
                              className="shrink-0 animate-pulse rounded border border-orange-400/75 bg-orange-500/25 px-1 py-px font-mono text-[8.5px] font-bold text-orange-200 uppercase"
                              title="Playing through Outro — click or press Space again to cut immediately"
                            >
                              OUTRO
                            </span>
                          )}
                          {!(isPlaying && cuePreviewExiting) &&
                            ((lp.intro_beats ?? 0) > 1e-4 || (lp.outro_beats ?? 0) > 1e-4) && (
                              <span
                                className="shrink-0 rounded border border-sky-400/35 bg-sky-500/10 px-1 py-px font-mono text-[8.5px] font-bold text-sky-200/90 uppercase"
                                title={[
                                  (lp.intro_beats ?? 0) > 1e-4
                                    ? `Intro ${formatBeatSpanCompact(lp.intro_beats!)}`
                                    : null,
                                  (lp.outro_beats ?? 0) > 1e-4
                                    ? `Outro ${formatBeatSpanCompact(lp.outro_beats!)}`
                                    : null,
                                ]
                                  .filter(Boolean)
                                  .join(" · ")}
                              >
                                {(lp.intro_beats ?? 0) > 1e-4 && (lp.outro_beats ?? 0) > 1e-4
                                  ? "IN/OUT"
                                  : (lp.intro_beats ?? 0) > 1e-4
                                    ? "IN"
                                    : "OUT"}
                              </span>
                            )}
                          {lp.stop_fx && lp.stop_fx !== "none" && (() => {
                            const sm = STOP_FX_META[lp.stop_fx];
                            return (
                              <span
                                className="shrink-0 rounded border px-1 py-px font-mono text-[8.5px] font-bold uppercase"
                                title={`Stop FX: ${sm.label}`}
                                style={{
                                  borderColor: `color-mix(in srgb, ${sm.accent} 45%, transparent)`,
                                  backgroundColor: `color-mix(in srgb, ${sm.accent} 16%, transparent)`,
                                  color: `color-mix(in srgb, ${sm.accent} 85%, #ffffff)`,
                                }}
                              >
                                {sm.short}
                              </span>
                            );
                          })()}
                        </div>
                      </div>

                      {/* Waveform */}
                      <SlotWaveform
                        peaks={vis?.peaks}
                        stemPeaks={vis?.stemPeaks}
                        activeStems={lpStems}
                        totalBeats={beatCount}
                        introBeats={vis?.introBeats ?? lp.intro_beats ?? 0}
                        outroBeats={vis?.outroBeats ?? lp.outro_beats ?? 0}
                        playing={isPlaying}
                        exiting={isPlaying && cuePreviewExiting}
                        color={accent.color}
                        energyScore={lp.energy_score}
                        prepPlayheadMode={prepMode}
                        prepStartSec={vis?.startSec ?? 0}
                        prepEndSec={vis?.endSec ?? trackDurationSec}
                        prepLoopStartSec={vis?.loopStartSec}
                        prepLoopEndSec={vis?.loopEndSec}
                        prepOneShot={isOneShot}
                        className="mt-0.5"
                      />
                    </div>
                  );
                })}
              </div>
            </ScrollArea>

            {/* Right-click Prep Sample Card Context Menu */}
            {(() => {
              const contextLoop = loopCardContextMenu
                ? detail.loops.find((l) => l.id === loopCardContextMenu.loopId) ?? null
                : null;
              const isMenuOpen = Boolean(contextLoop && loopCardContextMenuAnchor);
              return (
                <DropdownMenu
                  open={isMenuOpen}
                  onOpenChange={(open) => {
                    if (!open) setLoopCardContextMenu(null);
                  }}
                >
                  {contextLoop && loopCardContextMenu && loopCardContextMenuAnchor && (
                    <DropdownMenuContent
                      anchor={loopCardContextMenuAnchor}
                      side="bottom"
                      align="start"
                      sideOffset={4}
                      className="min-w-[208px]"
                      onContextMenu={(e) => e.preventDefault()}
                    >
                      <div className="max-w-[208px] truncate px-2 py-1 font-mono text-[10px] font-semibold text-muted-foreground">
                        Slot #{loopCardContextMenu.slotIdx + 1} · {contextLoop.label}
                      </div>
                      {targetSlot && (
                        <>
                          <DropdownMenuItem
                            onClick={async () => {
                              try {
                                await api.loadSampleToSlot(
                                  targetSlot.lane,
                                  targetSlot.slot,
                                  contextLoop.id
                                );
                                onNotify(
                                  `Loaded "${contextLoop.label}" → Lane ${targetSlot.lane + 1} · Slot #${getBlockSlotNumber(targetSlot.lane, targetSlot.slot)}`
                                );
                                onSampleLoadedToTargetSlot?.();
                              } catch (err) {
                                onNotify(`Failed to load sample: ${String(err)}`);
                              }
                            }}
                          >
                            <Plus />
                            Load → L{targetSlot.lane + 1} · #
                            {getBlockSlotNumber(targetSlot.lane, targetSlot.slot)}
                          </DropdownMenuItem>
                          <DropdownMenuSeparator />
                        </>
                      )}
                      <DropdownMenuItem
                        disabled={prepSlotLayout.firstEmptySlot === null}
                        onClick={() => void handleDuplicateLoop(contextLoop)}
                      >
                        <Copy />
                        Copy sample
                      </DropdownMenuItem>
                      <AddToSamplePackSubMenu
                        target={{
                          kind: "loop",
                          loopId: contextLoop.id,
                          trackId: contextLoop.track_id,
                          label: contextLoop.label,
                        }}
                        samplePacks={samplePacks}
                        onRefreshLibrary={onRefreshLibrary}
                        onNotify={onNotify}
                        onAfterSelect={() => setLoopCardContextMenu(null)}
                      />
                      <DropdownMenuSeparator />
                      <div className="px-2 py-1.5">
                        <div className="mb-1.5 flex items-center justify-between">
                          <span className="font-mono text-[10px] font-semibold text-muted-foreground">
                            Color
                          </span>
                          {contextLoop.color && (
                            <DropdownMenuItem
                              onClick={() => void handleSetLoopColor(contextLoop, null)}
                              className="h-auto w-auto cursor-pointer rounded px-1 py-0.5 font-mono text-[9.5px] text-muted-foreground"
                            >
                              Auto
                            </DropdownMenuItem>
                          )}
                        </div>
                        <div className="grid grid-cols-8 gap-1.5">
                          {TRACK_COLOR_PALETTE.map((c) => {
                            const isActive = contextLoop.color === c.id;
                            return (
                              <DropdownMenuItem
                                key={c.id}
                                title={isActive ? `${c.label} (click to reset)` : c.label}
                                aria-label={`Set color to ${c.label}`}
                                onClick={() =>
                                  void handleSetLoopColor(contextLoop, isActive ? null : c.id)
                                }
                                className={cn(
                                  "flex size-4.5 w-4.5 cursor-pointer items-center justify-center rounded-full p-0 transition-transform hover:scale-115 data-highlighted:scale-115 data-highlighted:ring-2 data-highlighted:ring-white/80",
                                  isActive &&
                                    "ring-2 ring-white ring-offset-1 ring-offset-popover"
                                )}
                                style={{ backgroundColor: c.hex }}
                              >
                                {isActive && (
                                  <Check className="size-2.5 stroke-[3] text-slate-950" />
                                )}
                              </DropdownMenuItem>
                            );
                          })}
                        </div>
                      </div>
                      <DropdownMenuSeparator />
                      <DropdownMenuItem
                        variant="destructive"
                        onClick={() => void handleDeleteLoop(contextLoop)}
                      >
                        <Trash2 />
                        Delete
                      </DropdownMenuItem>
                    </DropdownMenuContent>
                  )}
                </DropdownMenu>
              );
            })()}
          </div>
          );
        })()}

        {/* Floating drag preview card for pointer-based slot move/swap */}
        {detail &&
          slotDrag &&
          (() => {
            const draggedLoop = detail.loops.find((l) => l.id === slotDrag.loopId);
            if (!draggedLoop) return null;
            const isPlaying = cuePreviewLoopId === draggedLoop.id;
            const accent = resolveLoopAccent(draggedLoop);
            const lpStems = accent.activeStems;
            const dragVis = loopCardVisuals.get(draggedLoop.id);
            const dragBeats = Math.max(
              1,
              draggedLoop.end_beat - draggedLoop.start_beat || draggedLoop.bar_count * 4
            );
            const vw = typeof window !== "undefined" ? window.innerWidth : 1200;
            const vh = typeof window !== "undefined" ? window.innerHeight : 800;
            const initX = Math.min(slotDrag.pointerX + 14, Math.max(8, vw - 248));
            const initY = Math.min(slotDrag.pointerY + 14, Math.max(8, vh - 110));
            const targetText = slotDrag.isDelete
              ? "✕ Release to delete"
              : slotDrag.targetSlot !== null
                ? `${slotDrag.isSwap ? "Swap ↔" : "Move →"} Slot #${slotDrag.targetSlot + 1}`
                : "Drop on a slot · Drag up to delete";

            return (
              <div
                ref={prepSlotGhostRef}
                className="pointer-events-none fixed top-0 left-0 z-50 w-[236px] will-change-transform"
                style={{
                  transform: `translate3d(${initX}px, ${initY}px, 0)`,
                }}
              >
                <div
                  className="flex flex-col gap-1 rounded-lg border bg-popover/95 p-2 shadow-2xl backdrop-blur-md"
                  style={{
                    borderColor: slotDrag.isDelete
                      ? "#ef4444"
                      : slotDrag.isSwap
                        ? "#fbbf24"
                        : accent.border,
                    boxShadow: slotDrag.isDelete
                      ? "0 12px 32px -6px rgba(239,68,68,0.45), 0 0 0 1px rgba(248,113,113,0.65)"
                      : `0 12px 32px -6px rgba(0,0,0,0.65), 0 0 0 1px ${
                          slotDrag.isSwap ? "rgba(251,191,36,0.45)" : accent.border
                        }`,
                  }}
                >
                  <div className="flex items-center gap-1.5 font-mono text-[9.5px]">
                    <StemBadges stems={lpStems} compact />
                    <span className="ml-auto text-[9px] text-muted-foreground">
                      #{slotDrag.sourceSlot + 1}
                    </span>
                  </div>
                  <div className="truncate text-xs font-semibold text-foreground">
                    {draggedLoop.label}
                  </div>
                  <SlotWaveform
                    peaks={dragVis?.peaks}
                    stemPeaks={dragVis?.stemPeaks}
                    activeStems={lpStems}
                    totalBeats={dragBeats}
                    introBeats={dragVis?.introBeats ?? draggedLoop.intro_beats ?? 0}
                    outroBeats={dragVis?.outroBeats ?? draggedLoop.outro_beats ?? 0}
                    playing={isPlaying}
                    exiting={isPlaying && cuePreviewExiting}
                    color={accent.color}
                    energyScore={draggedLoop.energy_score}
                    prepPlayheadMode={isPlaying ? "loop" : null}
                    prepStartSec={dragVis?.startSec ?? 0}
                    prepEndSec={dragVis?.endSec ?? trackDurationSec}
                    prepLoopStartSec={dragVis?.loopStartSec}
                    prepLoopEndSec={dragVis?.loopEndSec}
                    prepOneShot={draggedLoop.play_mode === "one_shot"}
                  />
                  <div
                    className={cn(
                      "truncate font-mono text-[10px] font-medium",
                      slotDrag.isDelete
                        ? "text-rose-300"
                        : slotDrag.targetSlot !== null
                          ? slotDrag.isSwap
                            ? "text-amber-300"
                            : "text-sky-300"
                          : "text-muted-foreground"
                    )}
                  >
                    {targetText}
                  </div>
                </div>
              </div>
            );
          })()}
      </div>
    );
  }
);
