import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowLeft,
  AudioWaveform,
  Check,
  Clock,
  Crown,
  Disc3,
  Headphones,
  Layers,
  Link2,
  Music2,
  Palette,
  Pencil,
  Pin,
  Plus,
  RefreshCw,
  RotateCcw,
  SlidersHorizontal,
  Sparkles,
  Square,
  Trash2,
  X,
  Zap,
} from "lucide-react";
import { api, artworkUrl, isTauri } from "@/api";
import { Fader } from "@/components/audio-ui/fader";
import { Led } from "@/components/audio-ui/led";
import { ParameterField } from "@/components/audio-ui/parameter-field";
import { ValueDisplay } from "@/components/audio-ui/value-display";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardAction,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Textarea } from "@/components/ui/textarea";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import { formatBeatSpanCompact } from "@/lib/beatgrid";
import { hasOpenOverlay, isTextEntryTarget } from "@/lib/keyboardShortcuts";
import { getLoopBeatCount, parseArrangementMeta } from "@/lib/sampleDaw";
import { cn } from "@/lib/utils";
import { SampleMiniDaw } from "./SampleMiniDaw";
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
  camelotSemitoneDistance,
  canonicalizeActiveStems,
  computeSlotTempoWarp,
  formatActiveStemsShort,
  getBlockSlotNumber,
  isCamelotAdjacent,
  normalizeStemType,
  resolveSampleAccentColor,
  transposeCamelotKey,
  type LaneSnapshot,
  type LoopDto,
  type LoopWaveformDataDto,
  type SamplePlayMode,
  type SlotPickerTarget,
  type SlotSnapshot,
  type StemType,
  type StopFxKind,
  type TrackDetailDto,
  type TrackDto,
  type WarpMode,
} from "@/types";

export interface SampleEditTarget {
  loopId: string;
  trackId?: string | null;
  laneIdx?: number;
  slotOrder?: number;
  returnTo: "performance" | "prep";
}

interface SampleEditorViewProps {
  target: SampleEditTarget;
  lanes: LaneSnapshot[];
  tracks: TrackDto[];
  masterBpm: number;
  masterCamelot: string;
  cuePreviewLoopId: string | null;
  cuePreviewExiting?: boolean;
  onClose: () => void;
  onSelectTarget?: (next: SampleEditTarget) => void;
  onOpenPrep: (trackId: string) => void;
  onReplaceSlot?: (slot: SlotPickerTarget) => void;
  onRefreshLibrary: () => void;
  onNotify: (msg: string) => void;
}

type SettingsTab = "playback" | "tempo" | "key" | "stop_fx" | "identity";
type HeroStageMode = "daw" | "waveform";
type WaveformViewMode = "stems" | "mix";

const EDITOR_WAVEFORM_BINS = 1024;

const SEMITONE_MARKS = [
  { label: "-12", value: -12 },
  -6,
  { label: "0", value: 0 },
  6,
  { label: "+12", value: 12 },
] as const;

const DECAY_MARKS = [
  { label: "0%", value: 0 },
  { label: "50%", value: 50 },
  { label: "100%", value: 100 },
] as const;

const INTRO_BEAT_PRESETS = [0, 0.5, 1, 2, 4, 8] as const;
const OUTRO_BEAT_PRESETS = [0, 1, 2, 4, 8] as const;

const CAMELOT_NAME_MAP = new Map<string, string>(CAMELOT_KEYS.map((k) => [k.code, k.name]));

function formatBpmCompact(bpm: number): string {
  const rounded = Math.round(bpm * 10) / 10;
  return Number.isInteger(rounded) ? String(rounded) : rounded.toFixed(1);
}

function formatSignedSemitones(st: number): string {
  return st > 0 ? `+${st}` : `${st}`;
}

function formatSecTimestamp(sec: number): string {
  const safe = Math.max(0, sec);
  const mins = Math.floor(safe / 60);
  const rem = safe - mins * 60;
  return `${mins}:${rem.toFixed(2).padStart(5, "0")}`;
}

function formatLoopSpan(beatCount: number, fallbackBars: number): {
  beats: number;
  bars: number;
  label: string;
} {
  const beats = beatCount > 0 ? beatCount : Math.max(1, fallbackBars) * 4;
  const bars = Number((beats / 4).toFixed(2));
  return {
    beats,
    bars,
    label: `${bars} ${bars === 1 ? "bar" : "bars"} · ${beats} ${beats === 1 ? "beat" : "beats"}`,
  };
}

function resolveLoopSecBounds(
  loop: LoopDto | null,
  beatTimes: readonly number[]
): {
  clipStartSec: number;
  clipEndSec: number;
  loopStartSec: number;
  loopEndSec: number;
} | null {
  if (!loop) return null;
  // Baked Mini DAW arrangements use a synthesized uniform beatgrid aligned to 1.0s pre-roll padding
  // (matching `synthesized_arrangement_grid` in db.rs).
  const arrMeta = parseArrangementMeta(loop.arrangement_json);
  if (arrMeta) {
    const loopStartSec = 1.0;
    const loopEndSec = 1.0 + arrMeta.length_beats * (60 / arrMeta.bpm);
    return {
      clipStartSec: loopStartSec,
      clipEndSec: loopEndSec,
      loopStartSec,
      loopEndSec,
    };
  }
  const hasFree =
    typeof loop.start_sec === "number" &&
    Number.isFinite(loop.start_sec) &&
    typeof loop.end_sec === "number" &&
    Number.isFinite(loop.end_sec) &&
    loop.end_sec > loop.start_sec;
  if (hasFree) {
    return {
      clipStartSec: loop.start_sec!,
      clipEndSec: loop.end_sec!,
      loopStartSec: loop.start_sec!,
      loopEndSec: loop.end_sec!,
    };
  }
  if (beatTimes.length < 2) return null;
  const sIdx = Math.max(0, Math.min(beatTimes.length - 1, Math.round(loop.start_beat)));
  const eIdx = Math.max(sIdx + 1, Math.min(beatTimes.length - 1, Math.round(loop.end_beat)));
  const loopStartSec = beatTimes[sIdx] ?? 0;
  const loopEndSec = beatTimes[eIdx] ?? loopStartSec + 1;
  const beatDur =
    eIdx > sIdx
      ? (loopEndSec - loopStartSec) / (eIdx - sIdx)
      : 60 / Math.max(40, loop.bpm ?? loop.track_bpm ?? 124);
  const introBeats = Math.max(0, loop.intro_beats ?? 0);
  const outroBeats = Math.max(0, loop.outro_beats ?? 0);
  const pickupSec = introBeats > 1e-4 ? 0 : Math.max(0, (loop.pickup_ms ?? 0) / 1000);
  const clipStartSec = Math.max(0, loopStartSec - introBeats * beatDur - pickupSec);
  const clipEndSec = loopEndSec + outroBeats * beatDur;
  return { clipStartSec, clipEndSec, loopStartSec, loopEndSec };
}

export const SampleEditorView: React.FC<SampleEditorViewProps> = ({
  target,
  lanes,
  tracks,
  masterBpm,
  masterCamelot,
  cuePreviewLoopId,
  cuePreviewExiting = false,
  onClose,
  onSelectTarget,
  onOpenPrep,
  onReplaceSlot,
  onRefreshLibrary,
  onNotify,
}) => {
  // Resolve live bank slot (either explicitly targeted or first matching loaded slot in bank)
  const liveSlotRef = useMemo<{ laneIdx: number; slot: SlotSnapshot } | null>(() => {
    if (
      typeof target.laneIdx === "number" &&
      typeof target.slotOrder === "number"
    ) {
      const exact = lanes[target.laneIdx]?.slots.find(
        (s) => s.slot_order === target.slotOrder
      );
      if (exact && exact.state !== "empty" && exact.loop_id === target.loopId) {
        return { laneIdx: target.laneIdx, slot: exact };
      }
    }
    for (const lane of lanes) {
      for (const s of lane.slots) {
        if (s.state !== "empty" && s.loop_id === target.loopId) {
          return { laneIdx: lane.lane, slot: s };
        }
      }
    }
    return null;
  }, [lanes, target.laneIdx, target.slotOrder, target.loopId]);

  const resolvedTrackId =
    target.trackId ?? liveSlotRef?.slot.track_id ?? null;

  const [trackDetail, setTrackDetail] = useState<TrackDetailDto | null>(null);
  const [loopWaveforms, setLoopWaveforms] = useState<Record<string, LoopWaveformDataDto>>({});
  const [loadingDetail, setLoadingDetail] = useState(false);

  // Active settings tab, hero stage mode (4-lane Mini DAW default) & waveform display mode
  const [activeTab, setActiveTab] = useState<SettingsTab>("playback");
  const [heroMode, setHeroMode] = useState<HeroStageMode>("daw");
  const [waveformViewMode, setWaveformViewMode] = useState<WaveformViewMode>("stems");
  const [dawDirty, setDawDirty] = useState(false);

  // Local drafts for controlled text/number inputs
  const [labelDraft, setLabelDraft] = useState("");
  const [lyricsDraft, setLyricsDraft] = useState("");
  const [introDraft, setIntroDraft] = useState(0);
  const [outroDraft, setOutroDraft] = useState(0);
  const [pickupDraft, setPickupDraft] = useState(0);
  const [bpmDraft, setBpmDraft] = useState<number>(124);
  const [decayDraft, setDecayDraft] = useState<number>(62);

  // Track if we initiated a cue preview so we clean it up on leave if needed
  const startedCueHereRef = useRef(false);
  const mountedRef = useRef(true);
  const detailReqIdRef = useRef(0);
  const waveReqIdRef = useRef(0);

  const loadTrackDetail = useCallback(async (trackId: string) => {
    if (!isTauri()) return;
    const reqId = ++detailReqIdRef.current;
    setLoadingDetail(true);
    try {
      const detail = await api.getTrackDetail(trackId);
      if (!mountedRef.current || reqId !== detailReqIdRef.current) return;
      setTrackDetail(detail);
    } catch (err) {
      if (!mountedRef.current || reqId !== detailReqIdRef.current) return;
      console.error("Failed to load sample detail:", err);
    } finally {
      if (mountedRef.current && reqId === detailReqIdRef.current) {
        setLoadingDetail(false);
      }
    }
  }, []);

  const loadHdLoopWaveform = useCallback(async (trackId: string, loopId: string) => {
    if (!isTauri()) return;
    const reqId = ++waveReqIdRef.current;
    try {
      const waves = await api.getTrackLoopWaveforms(trackId, EDITOR_WAVEFORM_BINS, {
        loopId,
        includeAllStems: true,
      });
      if (!mountedRef.current || reqId !== waveReqIdRef.current) return;
      if (waves && Object.keys(waves).length > 0) {
        setLoopWaveforms((prev) => ({ ...prev, ...waves }));
      }
    } catch (err) {
      if (!mountedRef.current || reqId !== waveReqIdRef.current) return;
      console.error("Failed to load HD loop waveform:", err);
    }
  }, []);

  useEffect(() => {
    if (!resolvedTrackId) {
      detailReqIdRef.current += 1;
      waveReqIdRef.current += 1;
      setLoadingDetail(false);
      setTrackDetail(null);
      setLoopWaveforms({});
      return;
    }
    void loadTrackDetail(resolvedTrackId);
  }, [resolvedTrackId, loadTrackDetail]);

  useEffect(() => {
    if (!resolvedTrackId || !target.loopId) return;
    void loadHdLoopWaveform(resolvedTrackId, target.loopId);
  }, [resolvedTrackId, target.loopId, loadHdLoopWaveform]);

  // Stop cue preview if we started it and unmount
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      detailReqIdRef.current += 1;
      waveReqIdRef.current += 1;
      if (startedCueHereRef.current) {
        startedCueHereRef.current = false;
        void api.stopCuePreview(false).catch(() => {});
      }
    };
  }, []);

  // Escape key returns to previous view (unless typing or inside a popup)
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      if (isTextEntryTarget(e.target)) return;
      if (hasOpenOverlay()) return;
      e.preventDefault();
      onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onClose]);

  const dbLoop: LoopDto | null = useMemo(() => {
    if (!trackDetail) return null;
    return trackDetail.loops.find((l) => l.id === target.loopId) ?? null;
  }, [trackDetail, target.loopId]);

  const sourceTrack: TrackDto | null = useMemo(() => {
    if (trackDetail?.track) return trackDetail.track;
    if (resolvedTrackId) {
      return tracks.find((t) => t.id === resolvedTrackId) ?? null;
    }
    return null;
  }, [trackDetail, resolvedTrackId, tracks]);

  const slot = liveSlotRef?.slot ?? null;
  const laneIdx = liveSlotRef?.laneIdx ?? null;
  const laneSnap = laneIdx !== null ? lanes[laneIdx] ?? null : null;

  // Waveform & playhead state (prefer HD 1024-bin all-stem data once fetched; instant slot fallback before load)
  const waveformData = loopWaveforms[target.loopId];
  const peaks = waveformData?.peaks?.length ? waveformData.peaks : slot?.waveform_peaks;
  const stemPeaks = useMemo(() => {
    const hd = waveformData?.stems;
    if (hd && STEM_TYPES.some((st) => Array.isArray(hd[st]) && hd[st]!.length > 0)) {
      return hd;
    }
    return slot?.stem_waveform_peaks;
  }, [waveformData?.stems, slot?.stem_waveform_peaks]);

  // All stems physically present on disk for this sample/track (used to restore removed lanes)
  const diskStems = useMemo<StemType[]>(() => {
    const hd = waveformData?.stems;
    if (hd) {
      const fromHd = STEM_TYPES.filter(
        (st) => Array.isArray(hd[st]) && hd[st]!.length > 0
      );
      if (fromHd.length > 0) return fromHd;
    }
    if (sourceTrack?.stems_dir) {
      return [...STEM_TYPES];
    }
    if (slot?.available_stems && slot.available_stems.length > 0) {
      return STEM_TYPES.filter((st) =>
        slot.available_stems!.some((a) => normalizeStemType(a) === st)
      );
    }
    return [];
  }, [waveformData?.stems, sourceTrack?.stems_dir, slot?.available_stems]);

  // Unified sample properties (live slot takes precedence for real-time engine fields; DB loop fills full metadata)
  const rawPrimaryStem: StemType = normalizeStemType(
    dbLoop?.stem_type ?? slot?.stem_type ?? "instrumental"
  );
  const availableStems = useMemo<StemType[]>(() => {
    if (dbLoop?.available_stems && dbLoop.available_stems.length > 0) {
      const explicit = STEM_TYPES.filter((st) =>
        dbLoop.available_stems!.some((a) => normalizeStemType(a) === st)
      );
      if (explicit.length > 0) {
        if (diskStems.length > 0) {
          const onDisk = explicit.filter((st) => diskStems.includes(st));
          if (onDisk.length > 0) return onDisk;
        }
        return explicit;
      }
    }
    if (slot?.available_stems && slot.available_stems.length > 0) {
      return STEM_TYPES.filter((st) =>
        slot.available_stems!.some((a) => normalizeStemType(a) === st)
      );
    }
    if (diskStems.length > 0) {
      return diskStems;
    }
    const fallbackActive = canonicalizeActiveStems(
      rawPrimaryStem,
      slot?.active_stems ?? dbLoop?.active_stems
    );
    return fallbackActive.length > 0 ? fallbackActive : [...STEM_TYPES];
  }, [
    dbLoop?.available_stems,
    dbLoop?.active_stems,
    slot?.available_stems,
    slot?.active_stems,
    diskStems,
    rawPrimaryStem,
  ]);
  const activeStems = useMemo<StemType[]>(() => {
    const base = canonicalizeActiveStems(
      rawPrimaryStem,
      slot?.active_stems ?? dbLoop?.active_stems
    );
    const filtered = base.filter((st) => availableStems.includes(st));
    return filtered.length > 0 ? filtered : [availableStems[0] ?? rawPrimaryStem];
  }, [rawPrimaryStem, slot?.active_stems, dbLoop?.active_stems, availableStems]);
  const primaryStem: StemType = availableStems.includes(rawPrimaryStem)
    ? rawPrimaryStem
    : activeStems[0] ?? rawPrimaryStem;
  const removedStems = useMemo<StemType[]>(
    () => diskStems.filter((st) => !availableStems.includes(st)),
    [diskStems, availableStems]
  );

  const customColor = slot?.color ?? dbLoop?.color ?? null;
  const accent = resolveSampleAccentColor(primaryStem, customColor);
  const sampleLabel = slot?.label ?? dbLoop?.label ?? "Sample";
  const sampleLyrics = dbLoop?.lyrics_text ?? slot?.lyrics_text ?? "";
  const playMode: SamplePlayMode = (slot?.play_mode ?? dbLoop?.play_mode ?? "loop") as SamplePlayMode;
  const isOneShot = playMode === "one_shot";
  const quantizeOneshot = Boolean(slot?.quantize_oneshot ?? dbLoop?.quantize_oneshot ?? false);
  const isWarpOn = (slot?.warp_enabled ?? dbLoop?.warp_enabled) !== false;
  const warpMode: WarpMode = (slot?.warp_mode ?? dbLoop?.warp_mode ?? "beat_lock") as WarpMode;
  const isKeySyncOn = (slot?.key_sync ?? dbLoop?.key_sync) !== false;
  const stopFxKind: StopFxKind = (slot?.stop_fx ?? dbLoop?.stop_fx ?? "none") as StopFxKind;
  const stopMeta = STOP_FX_META[stopFxKind];
  const stopFxBeats = slot?.stop_fx_beats ?? dbLoop?.stop_fx_beats ?? stopMeta.defaultBeats;
  const stopFxDecay = slot?.stop_fx_decay ?? dbLoop?.stop_fx_decay ?? stopMeta.defaultDecay;

  const trackBpm = dbLoop?.track_bpm ?? sourceTrack?.avg_bpm ?? null;
  const bpmOverride = dbLoop?.bpm_override ?? null;
  const effectiveNativeBpm = slot?.bpm ?? dbLoop?.bpm ?? bpmOverride ?? trackBpm ?? null;

  const trackCamelot = dbLoop?.track_camelot ?? sourceTrack?.camelot_key ?? null;
  const camelotOverride = dbLoop?.camelot_override ?? null;
  const nativeKey = slot?.camelot_key ?? dbLoop?.camelot_key ?? camelotOverride ?? trackCamelot ?? null;

  const semitoneOverride = slot?.semitone_override ?? 0;
  const autoSemitones = useMemo(() => {
    if (slot) return slot.auto_semitones;
    if (!isKeySyncOn || !nativeKey) return 0;
    if (isCamelotAdjacent(nativeKey, masterCamelot)) return 0;
    return camelotSemitoneDistance(nativeKey, masterCamelot) ?? 0;
  }, [slot, isKeySyncOn, nativeKey, masterCamelot]);
  const appliedSemitones = slot ? slot.applied_semitones : autoSemitones + semitoneOverride;
  const effectiveKey =
    nativeKey && appliedSemitones !== 0
      ? transposeCamelotKey(nativeKey, appliedSemitones) ?? nativeKey
      : nativeKey;
  const keyDistanceWarning =
    slot?.key_distance_warning ?? (appliedSemitones !== 0 && Math.abs(appliedSemitones) > 3);

  const hasFreeBounds = useMemo(() => {
    const ss = slot?.start_sec ?? dbLoop?.start_sec;
    const es = slot?.end_sec ?? dbLoop?.end_sec;
    return (
      typeof ss === "number" &&
      Number.isFinite(ss) &&
      typeof es === "number" &&
      Number.isFinite(es) &&
      es > ss
    );
  }, [slot?.start_sec, slot?.end_sec, dbLoop?.start_sec, dbLoop?.end_sec]);

  const freeStartSec = slot?.start_sec ?? dbLoop?.start_sec ?? null;
  const freeEndSec = slot?.end_sec ?? dbLoop?.end_sec ?? null;
  const introBeats = Math.max(0, slot?.intro_beats ?? dbLoop?.intro_beats ?? 0);
  const outroBeats = Math.max(0, slot?.outro_beats ?? dbLoop?.outro_beats ?? 0);
  const pickupMs = Math.max(0, slot?.pickup_ms ?? dbLoop?.pickup_ms ?? 0);

  const arrangementMeta = useMemo(
    () => parseArrangementMeta(dbLoop?.arrangement_json),
    [dbLoop?.arrangement_json]
  );
  const beatCount =
    slot?.beat_count && slot.beat_count > 0
      ? slot.beat_count
      : arrangementMeta
        ? arrangementMeta.length_beats
        : dbLoop
          ? getLoopBeatCount(dbLoop)
          : 16;
  const barCount =
    slot?.bar_count && slot.bar_count > 0
      ? slot.bar_count
      : arrangementMeta
        ? Math.max(1, Math.round(arrangementMeta.length_beats / 4))
        : dbLoop?.bar_count ?? 4;
  const lengthInfo = useMemo(() => formatLoopSpan(beatCount, barCount), [beatCount, barCount]);

  const tempoWarp = useMemo(
    () => computeSlotTempoWarp(effectiveNativeBpm, masterBpm, isWarpOn),
    [effectiveNativeBpm, masterBpm, isWarpOn]
  );

  // Sync controlled draft values whenever the active sample or its persisted values change
  useEffect(() => {
    setLabelDraft(sampleLabel);
  }, [target.loopId, sampleLabel]);

  useEffect(() => {
    setLyricsDraft(sampleLyrics);
  }, [target.loopId, sampleLyrics]);

  useEffect(() => {
    setIntroDraft(introBeats);
  }, [target.loopId, introBeats]);

  useEffect(() => {
    setOutroDraft(outroBeats);
  }, [target.loopId, outroBeats]);

  useEffect(() => {
    setPickupDraft(Math.round(pickupMs));
  }, [target.loopId, pickupMs]);

  useEffect(() => {
    if (effectiveNativeBpm && Number.isFinite(effectiveNativeBpm)) {
      setBpmDraft(Math.round(effectiveNativeBpm * 10) / 10);
    }
  }, [target.loopId, effectiveNativeBpm]);

  useEffect(() => {
    setDecayDraft(Math.round(stopFxDecay * 100));
  }, [target.loopId, stopFxDecay]);

  // Persist update helper: updates DB, updates local TrackDetail optimistically, and refreshes engine
  const persistLoopPatch = useCallback(
    async (
      patch: Omit<Parameters<typeof api.updateLoop>[0], "id">,
      optimistic?: Partial<LoopDto>
    ) => {
      if (!target.loopId) return;
      if (optimistic) {
        setTrackDetail((prev) => {
          if (!prev) return prev;
          return {
            ...prev,
            loops: prev.loops.map((l) =>
              l.id === target.loopId ? { ...l, ...optimistic } : l
            ),
          };
        });
      }
      try {
        await api.updateLoop({ id: target.loopId, ...patch });
        if (resolvedTrackId) {
          // Quietly reload detail + HD waveforms when timing/BPM/key changed so DB-derived fields stay exact
          const timingOrMetaChanged =
            patch.intro_beats !== undefined ||
            patch.outro_beats !== undefined ||
            patch.pickup_ms !== undefined ||
            patch.bpm_override !== undefined ||
            patch.clear_bpm_override ||
            patch.camelot_override !== undefined ||
            patch.clear_camelot_override;
          if (timingOrMetaChanged) {
            const detailReqId = ++detailReqIdRef.current;
            const waveReqId = ++waveReqIdRef.current;
            const [detail, waves] = await Promise.all([
              api.getTrackDetail(resolvedTrackId),
              api
                .getTrackLoopWaveforms(resolvedTrackId, EDITOR_WAVEFORM_BINS, {
                  loopId: target.loopId,
                  includeAllStems: true,
                })
                .catch(() => null),
            ]);
            if (mountedRef.current && detailReqId === detailReqIdRef.current) {
              setTrackDetail(detail);
            }
            if (waves && mountedRef.current && waveReqId === waveReqIdRef.current) {
              setLoopWaveforms((prev) => ({ ...prev, ...waves }));
            }
          }
        }
        onRefreshLibrary();
      } catch (err) {
        onNotify(`Failed to update sample: ${String(err)}`);
      }
    },
    [target.loopId, resolvedTrackId, onRefreshLibrary, onNotify]
  );

  // Individual separated stem lanes included on this sample for multi-track display
  const stemLaneEntries = useMemo(() => {
    if (!stemPeaks) return [] as { stem: StemType; peaks: number[]; hasSignal: boolean }[];
    const entries: { stem: StemType; peaks: number[]; hasSignal: boolean }[] = [];
    for (const stem of availableStems) {
      const arr = stemPeaks[stem];
      if (Array.isArray(arr) && arr.length > 0) {
        let mx = 0;
        for (let i = 0; i < arr.length; i++) {
          if (arr[i] > mx) mx = arr[i];
        }
        entries.push({ stem, peaks: arr, hasSignal: mx > 2 });
      }
    }
    return entries;
  }, [stemPeaks, availableStems]);

  const hasSeparatedStemLanes = stemLaneEntries.length >= 2;
  const showStemLanes = hasSeparatedStemLanes && waveformViewMode === "stems";

  const isCuePreviewing = cuePreviewLoopId === target.loopId;
  const isSlotPlaying = slot?.state === "playing";
  const isSlotQueued = slot?.state === "queued";
  const isSlotExiting = laneSnap?.exiting_slot === slot?.slot_order && isSlotPlaying;
  const isSlotTailing = laneSnap?.tailing_slot === slot?.slot_order;

  const secBounds = useMemo(
    () => resolveLoopSecBounds(dbLoop, trackDetail?.beat_times ?? []),
    [dbLoop, trackDetail?.beat_times]
  );

  const handleToggleCuePreview = async (immediate = false) => {
    try {
      if (isCuePreviewing) {
        startedCueHereRef.current = false;
        const allowOutro = !immediate && !cuePreviewExiting && !isOneShot && outroBeats > 1e-4;
        await api.stopCuePreview(allowOutro);
      } else {
        startedCueHereRef.current = true;
        await api.startCuePreview(target.loopId, true, true);
      }
    } catch (err) {
      onNotify(`Cue audition failed: ${String(err)}`);
    }
  };

  // Spacebar -> Always play / stop this sample in Headphone Cue (plain Space stops immediately).
  // Kept in a ref so the capture-phase window listeners stay stable across telemetry ticks.
  const spaceToggleRef = useRef<() => void>(() => {});
  spaceToggleRef.current = () => {
    if (isCuePreviewing) {
      void handleToggleCuePreview(true);
      return;
    }
    void handleToggleCuePreview(false);
  };

  useEffect(() => {
    // In Mini DAW mode, SampleMiniDaw owns Spacebar for its 4-lane timeline transport.
    if (heroMode === "daw") return;
    let spaceHandled = false;

    const shouldHandleSpace = (target: EventTarget | null): boolean => {
      if (isTextEntryTarget(target)) return false;
      if (hasOpenOverlay()) return false;
      return true;
    };

    const onSpaceKeyDown = (e: KeyboardEvent) => {
      if (e.code !== "Space") return;
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      if (!shouldHandleSpace(e.target)) return;
      e.preventDefault();
      e.stopPropagation();
      spaceHandled = true;
      if (!e.repeat) {
        spaceToggleRef.current();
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
  }, [heroMode]);

  // Active Stems handler (supports toggle, solo, and DAW-style un-solo back to all stems)
  const applyActiveStems = useCallback(
    (next: StemType[]) => {
      if (laneIdx !== null && slot) {
        void api.setSlotActiveStems(laneIdx, slot.slot_order, next).catch((err) => {
          onNotify(`Stem update failed: ${String(err)}`);
        });
      }
      if (isCuePreviewing) {
        void api.setCuePreviewStems(next).catch(() => {});
      }
      void persistLoopPatch({ active_stems: next }, { active_stems: next });
    },
    [laneIdx, slot, isCuePreviewing, persistLoopPatch, onNotify]
  );

  const handleToggleStem = (stem: StemType, solo = false) => {
    const isOn = activeStems.includes(stem);
    let next: StemType[];
    if (solo) {
      if (activeStems.length === 1 && activeStems[0] === stem && availableStems.length > 1) {
        next = [...availableStems];
      } else {
        next = [stem];
      }
    } else if (isOn) {
      if (activeStems.length <= 1) {
        onNotify("Keep at least one stem lane active");
        return;
      }
      next = activeStems.filter((s) => s !== stem);
    } else {
      next = canonicalizeActiveStems(primaryStem, [...activeStems, stem]);
    }
    applyActiveStems(next);
  };

  const handleEnableAllStems = () => {
    applyActiveStems([...availableStems]);
  };

  const handleRemoveStemLane = async (stem: StemType) => {
    if (availableStems.length <= 1) {
      onNotify("Keep at least one stem lane on the sample");
      return;
    }
    const nextAvailable = availableStems.filter((s) => s !== stem);
    if (nextAvailable.length === 0) return;
    let nextActive = activeStems.filter((s) => nextAvailable.includes(s));
    if (nextActive.length === 0) {
      nextActive = [...nextAvailable];
    }
    const nextPrimary = nextAvailable.includes(primaryStem)
      ? primaryStem
      : nextActive[0];
    if (isCuePreviewing) {
      void api.setCuePreviewStems(nextActive).catch(() => {});
    }
    await persistLoopPatch(
      {
        available_stems: nextAvailable,
        active_stems: nextActive,
      },
      {
        available_stems: nextAvailable,
        active_stems: nextActive,
        stem_type: nextPrimary,
      }
    );
  };

  const handleRestoreStemLane = async (stem: StemType) => {
    const nextAvailable = STEM_TYPES.filter(
      (s) => availableStems.includes(s) || s === stem
    );
    const nextActive = canonicalizeActiveStems(primaryStem, [...activeStems, stem]);
    await persistLoopPatch(
      {
        available_stems: nextAvailable,
        active_stems: nextActive,
      },
      {
        available_stems: nextAvailable,
        active_stems: nextActive,
      }
    );
    if (isCuePreviewing) {
      const applied = await api.setCuePreviewStems(nextActive).catch(() => false);
      if (!applied) {
        await api.startCuePreview(target.loopId, true, true).catch(() => {});
      }
    }
  };

  // Stop FX handler
  const applyStopFx = (nextKind: StopFxKind, nextBeats: number, nextDecay: number) => {
    const clampedDecay = Math.max(0, Math.min(1, nextDecay));
    setDecayDraft(Math.round(clampedDecay * 100));
    if (laneIdx !== null && slot) {
      void api.setSlotStopFx(laneIdx, slot.slot_order, nextKind, nextBeats, clampedDecay);
    }
    void persistLoopPatch(
      {
        stop_fx: nextKind,
        stop_fx_beats: nextBeats,
        stop_fx_decay: clampedDecay,
      },
      {
        stop_fx: nextKind,
        stop_fx_beats: nextBeats,
        stop_fx_decay: clampedDecay,
      }
    );
  };

  const nearestDecayPreset = useMemo(
    () =>
      STOP_FX_DECAY_PRESETS.reduce((best, p) =>
        Math.abs(p.value - stopFxDecay) < Math.abs(best.value - stopFxDecay) ? p : best
      ),
    [stopFxDecay]
  );

  // Key / BPM helpers
  const nativeKeyColor = nativeKey ? CAMELOT_COLORS[nativeKey] ?? "#e4e4e7" : undefined;
  const effectiveKeyColor = effectiveKey ? CAMELOT_COLORS[effectiveKey] ?? nativeKeyColor : undefined;
  const masterKeyColor = CAMELOT_COLORS[masterCamelot] ?? "#38bdf8";
  const nativeKeyName = nativeKey ? CAMELOT_NAME_MAP.get(nativeKey) ?? "" : "";
  const effectiveKeyName = effectiveKey ? CAMELOT_NAME_MAP.get(effectiveKey) ?? "" : "";

  const artSrc = artworkUrl(sourceTrack?.artwork_key);
  const backLabel = target.returnTo === "prep" ? "Prepare" : "Live";

  const commitLabel = () => {
    const clean = labelDraft.trim();
    if (!clean) {
      setLabelDraft(sampleLabel);
      return;
    }
    if (clean !== sampleLabel) {
      void persistLoopPatch({ label: clean }, { label: clean });
    }
  };

  const commitLyrics = () => {
    if (lyricsDraft !== sampleLyrics) {
      void persistLoopPatch({ lyrics_text: lyricsDraft }, { lyrics_text: lyricsDraft });
    }
  };

  const commitBpm = (val: number) => {
    const clamped = Math.max(40, Math.min(240, Math.round(val * 10) / 10));
    setBpmDraft(clamped);
    void persistLoopPatch(
      { bpm_override: clamped },
      { bpm_override: clamped, bpm: clamped }
    );
  };

  const commitIntroBeats = (val: number) => {
    const clean = Math.max(0, Math.min(64, Math.round(val * 4) / 4));
    setIntroDraft(clean);
    void persistLoopPatch(
      clean > 1e-4 ? { intro_beats: clean, pickup_ms: 0 } : { intro_beats: 0 },
      clean > 1e-4 ? { intro_beats: clean, pickup_ms: 0 } : { intro_beats: 0 }
    );
  };

  const commitOutroBeats = (val: number) => {
    const clean = Math.max(0, Math.min(64, Math.round(val * 4) / 4));
    setOutroDraft(clean);
    void persistLoopPatch({ outro_beats: clean }, { outro_beats: clean });
  };

  const commitPickupMs = (val: number) => {
    const clean = Math.max(0, Math.min(650, Math.round(val)));
    setPickupDraft(clean);
    void persistLoopPatch({ pickup_ms: clean }, { pickup_ms: clean });
  };

  const sharedWaveformProps = {
    laneIdx: laneIdx ?? undefined,
    totalBeats: lengthInfo.beats,
    introBeats,
    outroBeats,
    effectiveBpm: tempoWarp?.effectiveMasterBpm ?? masterBpm,
    playing: Boolean(isSlotPlaying),
    queued: Boolean(isSlotQueued),
    exiting: Boolean(isCuePreviewing ? cuePreviewExiting : isSlotExiting),
    energyScore: slot?.energy_score ?? dbLoop?.energy_score ?? 0.5,
    prepPlayheadMode: (isCuePreviewing && secBounds ? "loop" : null) as
      | "loop"
      | "track"
      | null,
    prepStartSec: secBounds?.clipStartSec,
    prepEndSec: secBounds?.clipEndSec,
    prepLoopStartSec: secBounds?.loopStartSec,
    prepLoopEndSec: secBounds?.loopEndSec,
    prepOneShot: isOneShot,
  };

  return (
    <section
      aria-label="Sample Editor"
      className="flex min-h-0 flex-1 flex-col gap-2.5 overflow-hidden"
    >
      {/* 1. Compact Full-Width Top Toolbar */}
      <div className="audio-body flex shrink-0 flex-wrap items-center gap-2 rounded-xl border border-border/90 px-3 py-1.5">
        <Button
          size="xs"
          variant="outline"
          onClick={onClose}
          className="group h-8 shrink-0 gap-1.5 rounded-lg border-white/[0.1] bg-white/[0.05] px-2.5 text-xs font-semibold text-foreground/90 hover:border-white/[0.2] hover:bg-white/[0.11] hover:text-foreground"
          title={`Back to ${backLabel} (Esc)`}
        >
          <ArrowLeft className="size-3.5 text-muted-foreground transition-transform group-hover:-translate-x-0.5 group-hover:text-foreground" />
          {backLabel}
        </Button>

        <div className="h-5 w-px shrink-0 bg-white/[0.09]" aria-hidden="true" />

        {/* Sample Identity + Artwork */}
        <div className="flex min-w-0 items-center gap-2">
          <div
            className="relative flex size-8 shrink-0 items-center justify-center overflow-hidden rounded-lg border bg-[#0c111b]"
            style={{ borderColor: accent.border }}
          >
            {artSrc ? (
              <img
                src={artSrc}
                alt={sourceTrack?.title ?? sampleLabel}
                className="size-full object-cover"
              />
            ) : (
              <Disc3 className="size-4" style={{ color: accent.color }} />
            )}
            <span
              className="absolute inset-x-0 bottom-0 h-[2px]"
              style={{ backgroundColor: accent.color }}
            />
          </div>

          <div className="flex min-w-0 flex-col">
            <div className="flex items-center gap-1.5">
              {laneIdx !== null && slot && (
                <Badge
                  variant="outline"
                  className="h-4.5 shrink-0 px-1.5 font-mono text-[10px] font-bold"
                  style={{
                    color: accent.color,
                    borderColor: accent.border,
                    background: accent.bg,
                  }}
                >
                  L{laneIdx + 1} · #{getBlockSlotNumber(laneIdx, slot.slot_order)}
                </Badge>
              )}
              <StemBadges stems={activeStems} mode="slot" />
              <span className="max-w-[200px] truncate text-xs font-bold tracking-tight text-foreground sm:max-w-[280px] sm:text-sm">
                {sampleLabel}
              </span>
            </div>
            <div className="flex items-center gap-1.5 truncate text-[11px] text-muted-foreground">
              <span className="max-w-[240px] truncate sm:max-w-[340px]">
                {sourceTrack?.title ?? slot?.track_title ?? "Untitled Song"}
                {sourceTrack?.artist ? ` — ${sourceTrack.artist}` : ""}
              </span>
              {loadingDetail && (
                <span className="font-mono text-[10px] text-sky-400">· syncing…</span>
              )}
            </div>
          </div>
        </div>

        {/* Hero Stage Mode Switcher: 4-Lane Mini DAW vs. Classic Waveform */}
        <div
          className="inline-flex items-center rounded-lg border border-border/80 bg-background/70 p-0.5"
          role="group"
          aria-label="Sample Editor Mode"
        >
          <button
            type="button"
            onClick={() => setHeroMode("daw")}
            className={cn(
              "inline-flex h-7 cursor-pointer items-center gap-1.5 rounded-md px-2.5 font-mono text-[11px] font-bold transition-colors",
              heroMode === "daw"
                ? "bg-primary/20 text-primary"
                : "text-muted-foreground hover:text-foreground"
            )}
            title="4-Lane Mini DAW Arranger (slice, layer, pitch, reverse & bake)"
          >
            <Layers className="size-3.5" />
            Mini DAW
            {dawDirty && heroMode !== "daw" && (
              <span
                className="size-1.5 rounded-full bg-amber-400"
                title="Unbaked Mini DAW edits preserved"
              />
            )}
          </button>
          <button
            type="button"
            onClick={() => setHeroMode("waveform")}
            className={cn(
              "inline-flex h-7 cursor-pointer items-center gap-1.5 rounded-md px-2.5 font-mono text-[11px] font-bold transition-colors",
              heroMode === "waveform"
                ? "bg-primary/20 text-primary"
                : "text-muted-foreground hover:text-foreground"
            )}
            title="Baked Stem Lanes & Mix Waveform Overview"
          >
            <AudioWaveform className="size-3.5" />
            Waveform
          </button>
        </div>

        {/* Right Actions: Cue Play / Prepare / Replace / Clear */}
        <div className="ml-auto flex shrink-0 items-center gap-1.5">
          <Button
            size="xs"
            variant={isCuePreviewing ? "destructive" : "default"}
            onClick={(e) => void handleToggleCuePreview(e.shiftKey)}
            className="h-8 gap-1.5 px-2.5 font-mono text-xs font-bold"
            title={
              isCuePreviewing
                ? cuePreviewExiting
                  ? "Playing through Outro — click or press Space to cut immediately"
                  : "Stop Headphone Cue audition (Space stops immediately · Shift+Click skips outro)"
                : "Play this sample in Headphone Cue (Space · synced to Master Clock)"
            }
          >
            {isCuePreviewing ? (
              <>
                <Square className="size-3 fill-current" />
                {cuePreviewExiting ? "Outro…" : "Stop Cue"}
              </>
            ) : (
              <>
                <Headphones className="size-3.5" />
                Play Cue
              </>
            )}
          </Button>

          {resolvedTrackId && (
            <Button
              size="xs"
              variant="outline"
              onClick={() => onOpenPrep(resolvedTrackId)}
              className="h-8 gap-1.5 px-2.5 text-xs"
              title="Open the full song in Prepare to adjust clip trim, beatgrid, or intro/outro handles"
            >
              <Pencil className="size-3.5 text-muted-foreground" />
              <span className="hidden md:inline">Prepare</span>
            </Button>
          )}

          {laneIdx !== null && slot && onReplaceSlot && (
            <Button
              size="xs"
              variant="outline"
              onClick={() => onReplaceSlot({ lane: laneIdx, slot: slot.slot_order })}
              className="h-8 gap-1.5 px-2.5 text-xs"
              title="Replace sample in this slot"
            >
              <RefreshCw className="size-3.5 text-sky-400" />
              <span className="hidden lg:inline">Replace</span>
            </Button>
          )}

          {laneIdx !== null && slot && (
            <Button
              size="xs"
              variant="ghost"
              onClick={() => {
                void api.clearSlot(laneIdx, slot.slot_order);
                onClose();
              }}
              className="h-8 gap-1 px-2 text-xs text-destructive hover:bg-destructive/15 hover:text-destructive"
              title="Clear sample from this bank slot"
              aria-label="Clear slot"
            >
              <Trash2 className="size-3.5" />
              <span className="hidden xl:inline">Clear</span>
            </Button>
          )}
        </div>
      </div>

      {/* 2. Hero Stage: 4-Lane Mini DAW (kept mounted so mode toggle preserves unbaked edits & undo history) */}
      <div className={heroMode === "daw" ? "" : "hidden"}>
        <SampleMiniDaw
          loopId={target.loopId}
          trackId={resolvedTrackId}
          dbLoop={dbLoop}
          slot={slot}
          trackDetail={trackDetail}
          sampleLabel={sampleLabel}
          beatCount={beatCount}
          effectiveNativeBpm={effectiveNativeBpm}
          masterBpm={masterBpm}
          masterCamelot={masterCamelot}
          activeStems={activeStems}
          availableStems={availableStems}
          cuePreviewLoopId={cuePreviewLoopId}
          isVisible={heroMode === "daw"}
          onDirtyChange={setDawDirty}
          onBaked={({ loopId: bakedId, isNew }) => {
            if (resolvedTrackId) {
              void loadTrackDetail(resolvedTrackId);
              void loadHdLoopWaveform(resolvedTrackId, bakedId);
            }
            onRefreshLibrary();
            if (isNew && onSelectTarget) {
              onSelectTarget({
                loopId: bakedId,
                trackId: resolvedTrackId,
                returnTo: target.returnTo,
              });
            }
          }}
          onResetComplete={() => {
            if (resolvedTrackId) {
              void loadTrackDetail(resolvedTrackId);
              void loadHdLoopWaveform(resolvedTrackId, target.loopId);
            }
            onRefreshLibrary();
          }}
          onNotify={onNotify}
        />
      </div>
      {heroMode === "waveform" && (
      <div className="audio-body flex w-full shrink-0 flex-col overflow-hidden rounded-xl border border-border/90">
        {/* Waveform Telemetry & View Mode Header */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-white/[0.06] bg-background/45 px-3 py-2">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="inline-flex items-center gap-1.5 font-mono text-[10.5px] font-bold tracking-wider text-muted-foreground uppercase">
              <AudioWaveform className="size-3.5 text-primary" />
              {showStemLanes ? "Stem Lanes" : "Waveform"}
            </span>

            <Badge variant="outline" className="h-5 font-mono text-[10px]">
              {isOneShot ? (
                <span className="inline-flex items-center gap-1 text-amber-300">
                  <Zap className="size-2.5" />
                  ONE-SHOT {quantizeOneshot ? "· QUANTIZED" : "· INSTANT"}
                </span>
              ) : (
                <span>LOOP · {lengthInfo.label}</span>
              )}
            </Badge>

            {hasFreeBounds && freeStartSec !== null && freeEndSec !== null && (
              <Badge
                variant="outline"
                className="h-5 border-amber-500/40 bg-amber-500/10 font-mono text-[10px] text-amber-200"
              >
                FREE {formatSecTimestamp(freeStartSec)} → {formatSecTimestamp(freeEndSec)} (
                {(freeEndSec - freeStartSec).toFixed(2)}s)
              </Badge>
            )}

            {introBeats > 1e-4 && (
              <Badge
                variant="outline"
                className="h-5 border-sky-400/50 bg-sky-500/15 font-mono text-[10px] text-sky-200"
              >
                INTRO {formatBeatSpanCompact(introBeats)}
              </Badge>
            )}

            {outroBeats > 1e-4 && (
              <Badge
                variant="outline"
                className="h-5 border-orange-400/50 bg-orange-500/15 font-mono text-[10px] text-orange-200"
              >
                OUTRO {formatBeatSpanCompact(outroBeats)}
              </Badge>
            )}

            {stopFxKind !== "none" && (
              <Badge
                variant="outline"
                className={cn(
                  "h-5 font-mono text-[10px] font-bold",
                  isSlotTailing && "animate-pulse"
                )}
                style={{
                  color: stopMeta.accent,
                  borderColor: `color-mix(in srgb, ${stopMeta.accent} 55%, transparent)`,
                  backgroundColor: `color-mix(in srgb, ${stopMeta.accent} 16%, transparent)`,
                }}
              >
                {stopMeta.label.toUpperCase()}
                {stopMeta.showsBeats ? ` · ${stopFxBeats}b` : ""}
              </Badge>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-1.5 font-mono text-[11px]">
            {/* Live Signal Readouts */}
            {tempoWarp && (
              <div className="audio-screen flex items-center gap-1.5 rounded-md px-2 py-0.5 ring-1 ring-border/70">
                <span className="text-[9.5px] text-muted-foreground uppercase">BPM</span>
                <span className="font-bold text-foreground tabular-nums">
                  {formatBpmCompact(tempoWarp.effectiveMasterBpm)}
                </span>
                <span
                  className={cn(
                    "text-[10px] font-bold tabular-nums",
                    !tempoWarp.isWarped
                      ? "text-zinc-400"
                      : Math.abs(tempoWarp.percentDelta) < 0.05
                        ? "text-emerald-400"
                        : Math.abs(tempoWarp.percentDelta) <= 4
                          ? "text-sky-400"
                          : Math.abs(tempoWarp.percentDelta) <= 8
                            ? "text-amber-300"
                            : "text-rose-400"
                  )}
                >
                  {tempoWarp.isWarped
                    ? `${tempoWarp.octaveScale === 0.5 ? "½× " : tempoWarp.octaveScale === 2 ? "2× " : ""}${tempoWarp.formattedDelta}`
                    : "RAW"}
                </span>
              </div>
            )}

            {nativeKey && (
              <div className="audio-screen flex items-center gap-1.5 rounded-md px-2 py-0.5 ring-1 ring-border/70">
                <span className="text-[9.5px] text-muted-foreground uppercase">KEY</span>
                <span className="font-bold" style={{ color: nativeKeyColor }}>
                  {nativeKey}
                </span>
                {appliedSemitones !== 0 && effectiveKey && (
                  <>
                    <span className="text-muted-foreground">→</span>
                    <span className="font-bold" style={{ color: effectiveKeyColor }}>
                      {effectiveKey}
                    </span>
                    <span
                      className={cn(
                        "rounded px-1 text-[10px] font-bold",
                        keyDistanceWarning
                          ? "bg-amber-500/25 text-amber-200"
                          : "bg-white/10 text-foreground"
                      )}
                    >
                      {formatSignedSemitones(appliedSemitones)}st
                    </span>
                  </>
                )}
                {!isKeySyncOn && appliedSemitones === 0 && (
                  <span className="text-[9.5px] text-zinc-400">OWN</span>
                )}
              </div>
            )}

            {dbLoop && (
              <div className="audio-screen hidden items-center gap-2 rounded-md px-2 py-0.5 text-[10px] text-muted-foreground ring-1 ring-border/70 md:flex">
                <span>
                  ENERGY{" "}
                  <strong className="text-foreground tabular-nums">
                    {Math.round(dbLoop.energy_score * 100)}%
                  </strong>
                </span>
                <span className="text-white/20">·</span>
                <span>
                  SEAM{" "}
                  <strong className="text-foreground tabular-nums">
                    {Math.round(dbLoop.seam_score * 100)}%
                  </strong>
                </span>
              </div>
            )}

            {/* Restore Removed Stem Lanes */}
            {removedStems.length > 0 && (
              <div
                className="inline-flex items-center gap-1"
                role="group"
                aria-label="Restore removed stem lanes"
              >
                {removedStems.map((stem) => {
                  const meta = STEM_META[stem];
                  return (
                    <button
                      key={stem}
                      type="button"
                      onClick={() => void handleRestoreStemLane(stem)}
                      className="inline-flex h-6 cursor-pointer items-center gap-1 rounded-md border border-dashed border-white/20 bg-white/[0.03] px-2 font-mono text-[10px] font-semibold text-muted-foreground transition-colors hover:border-white/35 hover:bg-white/[0.08] hover:text-foreground"
                      title={`Add ${meta.label} lane back to this sample`}
                    >
                      <Plus className="size-2.5" style={{ color: meta.color }} />
                      <span>{meta.short}</span>
                    </button>
                  );
                })}
              </div>
            )}

            {/* Quick Restore All Stems */}
            {availableStems.length > 1 && activeStems.length < availableStems.length && (
              <Button
                size="xs"
                variant="outline"
                onClick={handleEnableAllStems}
                className="h-6 border-sky-500/40 bg-sky-500/10 px-2 font-mono text-[10px] font-bold text-sky-300 hover:bg-sky-500/20"
                title="Re-enable all available stem lanes"
              >
                All Stems
              </Button>
            )}

            {/* Stems / Mix View Switcher when separated stem waveforms exist */}
            {hasSeparatedStemLanes && (
              <div
                className="inline-flex items-center rounded-md border border-border/80 bg-background/70 p-0.5"
                role="group"
                aria-label="Waveform lane view"
              >
                <button
                  type="button"
                  onClick={() => setWaveformViewMode("stems")}
                  className={cn(
                    "inline-flex h-5 cursor-pointer items-center gap-1 rounded px-2 font-mono text-[10px] font-semibold transition-colors",
                    waveformViewMode === "stems"
                      ? "bg-primary/20 text-primary"
                      : "text-muted-foreground hover:text-foreground"
                  )}
                  title="Show separated stem lanes"
                >
                  <Layers className="size-3" />
                  Stems
                </button>
                <button
                  type="button"
                  onClick={() => setWaveformViewMode("mix")}
                  className={cn(
                    "inline-flex h-5 cursor-pointer items-center gap-1 rounded px-2 font-mono text-[10px] font-semibold transition-colors",
                    waveformViewMode === "mix"
                      ? "bg-primary/20 text-primary"
                      : "text-muted-foreground hover:text-foreground"
                  )}
                  title="Show combined mix waveform"
                >
                  Mix
                </button>
              </div>
            )}
          </div>
        </div>

        {/* Full-Width Waveform Canvas Area */}
        {showStemLanes ? (
          <div className="flex w-full flex-col bg-[#070a11]">
            {stemLaneEntries.map(({ stem, peaks: lanePeaks, hasSignal }) => {
              const meta = STEM_META[stem];
              const isAvailable = availableStems.includes(stem);
              const isOn = activeStems.includes(stem);
              const isSoloed = activeStems.length === 1 && activeStems[0] === stem;
              const ledColorClass =
                stem === "drums"
                  ? "text-blue-400"
                  : stem === "instrumental"
                    ? "text-amber-400"
                    : "text-purple-400";

              return (
                <div
                  key={stem}
                  className="flex w-full items-stretch border-b border-white/[0.06] last:border-b-0"
                >
                  {/* Left Stem Track Control Strip */}
                  <div
                    className={cn(
                      "relative flex w-[138px] shrink-0 flex-col justify-center gap-1.5 border-r border-white/[0.08] px-2.5 py-2 transition-colors sm:w-[158px]",
                      isOn ? "bg-[#0b101b]" : "bg-[#080b12]/90"
                    )}
                  >
                    {/* Colored Left Accent Rail */}
                    <span
                      className="absolute inset-y-0 left-0 w-[3px] transition-opacity"
                      style={{
                        backgroundColor: meta.color,
                        opacity: isOn ? 1 : 0.22,
                      }}
                    />

                    {/* Stem Name + LED (Click to toggle, Option-click to solo) */}
                    <button
                      type="button"
                      disabled={!isAvailable}
                      onClick={(e) => handleToggleStem(stem, e.altKey)}
                      title={
                        isAvailable
                          ? `${isOn ? "Mute" : "Enable"} ${meta.label} (Option-click to solo)`
                          : `${meta.label} stem unavailable`
                      }
                      className="flex w-full cursor-pointer items-center justify-between gap-1.5 text-left disabled:cursor-not-allowed disabled:opacity-40"
                    >
                      <span
                        className="truncate font-mono text-[11px] font-extrabold tracking-wide transition-opacity"
                        style={{
                          color: isOn ? meta.color : "var(--muted-foreground)",
                          opacity: isOn ? 1 : 0.72,
                        }}
                      >
                        {meta.label}
                      </span>
                      <Led
                        size="sm"
                        on={isOn}
                        label={`${meta.label} ${isOn ? "active" : "muted"}`}
                        className={ledColorClass}
                      />
                    </button>

                    {/* Quick On/Mute + Solo Controls */}
                    <div className="flex items-center gap-1">
                      <button
                        type="button"
                        disabled={!isAvailable}
                        aria-pressed={isOn}
                        onClick={() => handleToggleStem(stem, false)}
                        className={cn(
                          "h-5 flex-1 cursor-pointer rounded border px-1.5 font-mono text-[9.5px] font-bold tracking-wide uppercase transition-colors disabled:cursor-not-allowed disabled:opacity-40",
                          isOn
                            ? "border-transparent text-foreground"
                            : "border-white/[0.08] bg-white/[0.03] text-muted-foreground hover:text-foreground"
                        )}
                        style={
                          isOn
                            ? {
                                backgroundColor: meta.bg,
                                borderColor: meta.border,
                                color: meta.color,
                              }
                            : undefined
                        }
                        title={isOn ? `Mute ${meta.label}` : `Unmute ${meta.label}`}
                      >
                        {isOn ? "On" : "Muted"}
                      </button>

                      <button
                        type="button"
                        disabled={!isAvailable}
                        aria-pressed={isSoloed}
                        onClick={() => handleToggleStem(stem, true)}
                        className={cn(
                          "flex h-5 w-6 shrink-0 cursor-pointer items-center justify-center rounded border font-mono text-[9.5px] font-extrabold transition-colors disabled:cursor-not-allowed disabled:opacity-40",
                          isSoloed
                            ? "border-amber-400/70 bg-amber-500/25 text-amber-200"
                            : "border-white/[0.08] bg-white/[0.03] text-muted-foreground hover:border-white/20 hover:text-foreground"
                        )}
                        title={
                          isSoloed
                            ? "Un-solo (restore all stems)"
                            : `Solo ${meta.label}`
                        }
                      >
                        S
                      </button>

                      {availableStems.length > 1 && (
                        <button
                          type="button"
                          onClick={() => void handleRemoveStemLane(stem)}
                          className="flex h-5 w-5 shrink-0 cursor-pointer items-center justify-center rounded border border-white/[0.08] bg-white/[0.03] text-muted-foreground/75 transition-colors hover:border-rose-500/50 hover:bg-rose-500/15 hover:text-rose-300"
                          title={`Remove ${meta.label} lane from this sample`}
                          aria-label={`Remove ${meta.label} stem lane`}
                        >
                          <Trash2 className="size-2.5" />
                        </button>
                      )}
                    </div>
                  </div>

                  {/* Full-Width Individual Stem Waveform */}
                  <div className="relative min-w-0 flex-1 bg-[#070a11]">
                    <div
                      className={cn(
                        "size-full transition-opacity duration-150",
                        !isOn && "opacity-25 saturate-50"
                      )}
                    >
                      <SlotWaveform
                        {...sharedWaveformProps}
                        peaks={lanePeaks}
                        stemPeaks={undefined}
                        activeStems={[stem]}
                        color={meta.color}
                        className="mt-0 h-[62px] rounded-none bg-transparent ring-0 xl:h-[74px]"
                      />
                    </div>
                    {!hasSignal && isOn && (
                      <span
                        className="pointer-events-none absolute top-1.5 right-2 rounded border border-white/[0.08] bg-[#090d16]/80 px-1.5 py-0.5 font-mono text-[9px] font-medium tracking-wider text-muted-foreground/70 uppercase"
                        title="This stem has negligible audio energy in this clip"
                      >
                        Quiet
                      </span>
                    )}
                    {!isOn && (
                      <button
                        type="button"
                        onClick={() => handleToggleStem(stem, false)}
                        className="absolute top-1.5 right-2 cursor-pointer rounded border border-white/10 bg-[#090d16]/85 px-1.5 py-0.5 font-mono text-[9px] font-bold tracking-wider text-muted-foreground uppercase backdrop-blur-xs transition-colors hover:border-white/25 hover:text-foreground"
                        title={`Click to unmute ${meta.label}`}
                      >
                        Muted
                      </button>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        ) : (
          <div className="flex w-full flex-col bg-[#070a11]">
            <SlotWaveform
              {...sharedWaveformProps}
              peaks={stemLaneEntries.length > 0 ? undefined : peaks}
              stemPeaks={stemPeaks}
              activeStems={activeStems}
              color={accent.color}
              className="mt-0 h-[156px] rounded-none bg-transparent ring-0 xl:h-[188px]"
            />

            {/* Inline Stem Selector Strip when viewing Mix (or before per-stem peaks load) */}
            {availableStems.length > 1 && (
              <div className="flex flex-wrap items-center justify-between gap-2 border-t border-white/[0.06] bg-background/40 px-3 py-1.5">
                <div className="flex flex-wrap items-center gap-1.5">
                  <span className="mr-1 font-mono text-[10px] font-semibold text-muted-foreground uppercase">
                    Active Stems
                  </span>
                  {availableStems.map((stem) => {
                    const meta = STEM_META[stem];
                    const isOn = activeStems.includes(stem);
                    const isSoloed = activeStems.length === 1 && activeStems[0] === stem;
                    return (
                      <div key={stem} className="inline-flex items-center">
                        <button
                          type="button"
                          aria-pressed={isOn}
                          onClick={(e) => handleToggleStem(stem, e.altKey)}
                          title={`${isOn ? "Mute" : "Enable"} ${meta.label} (Option-click to solo)`}
                          className={cn(
                            "inline-flex h-6 cursor-pointer items-center gap-1.5 rounded-l-md border px-2 font-mono text-[10px] font-bold transition-colors",
                            isOn
                              ? ""
                              : "border-border/80 bg-background/50 text-muted-foreground hover:text-foreground"
                          )}
                          style={
                            isOn
                              ? {
                                  backgroundColor: meta.bg,
                                  borderColor: meta.border,
                                  color: meta.color,
                                }
                              : undefined
                          }
                        >
                          <Led
                            size="sm"
                            on={isOn}
                            label={`${meta.label} active`}
                            className={
                              stem === "drums"
                                ? "text-blue-400"
                                : stem === "instrumental"
                                  ? "text-amber-400"
                                  : "text-purple-400"
                            }
                          />
                          {meta.label}
                        </button>
                        <button
                          type="button"
                          aria-pressed={isSoloed}
                          onClick={() => handleToggleStem(stem, true)}
                          title={isSoloed ? "Un-solo" : `Solo ${meta.label}`}
                          className={cn(
                            "flex h-6 w-5 cursor-pointer items-center justify-center border border-l-0 font-mono text-[9.5px] font-extrabold transition-colors",
                            isSoloed
                              ? "border-amber-400/70 bg-amber-500/25 text-amber-200"
                              : "border-border/80 bg-background/40 text-muted-foreground hover:text-foreground"
                          )}
                        >
                          S
                        </button>
                        <button
                          type="button"
                          onClick={() => void handleRemoveStemLane(stem)}
                          title={`Remove ${meta.label} lane from this sample`}
                          aria-label={`Remove ${meta.label} stem lane`}
                          className="flex h-6 w-5 cursor-pointer items-center justify-center rounded-r-md border border-l-0 border-border/80 bg-background/40 text-muted-foreground/75 transition-colors hover:border-rose-500/50 hover:bg-rose-500/15 hover:text-rose-300"
                        >
                          <X className="size-2.5" />
                        </button>
                      </div>
                    );
                  })}
                </div>
                <span className="font-mono text-[10px] text-muted-foreground">
                  Mix: {formatActiveStemsShort(activeStems)}
                </span>
              </div>
            )}
          </div>
        )}
      </div>
      )}

      {/* 3. Focused Tabbed Settings Panel */}
      <Tabs
        value={activeTab}
        onValueChange={(v) => setActiveTab(v as SettingsTab)}
        className="flex min-h-0 flex-1 flex-col gap-2.5 overflow-hidden"
      >
        {/* Full-Width Tab Navigation Bar */}
        <div className="flex w-full shrink-0 items-center justify-start">
          <TabsList className="audio-body h-auto w-full flex-wrap justify-start gap-1 rounded-xl border border-border/90 bg-card/70 p-1">
            <TabsTrigger
              value="playback"
              className="h-9 flex-none justify-start gap-2 rounded-lg px-3 text-xs font-semibold data-active:border-primary/40 data-active:bg-primary/15 data-active:text-foreground"
            >
              <Clock className="size-3.5 text-primary" />
              <span>Playback</span>
              <span className="hidden rounded bg-white/[0.06] px-1.5 py-0.5 font-mono text-[10px] font-medium text-muted-foreground sm:inline">
                {isOneShot ? "1-Shot" : "Loop"}
              </span>
            </TabsTrigger>

            <TabsTrigger
              value="tempo"
              className="h-9 flex-none justify-start gap-2 rounded-lg px-3 text-xs font-semibold data-active:border-primary/40 data-active:bg-primary/15 data-active:text-foreground"
            >
              <SlidersHorizontal className="size-3.5 text-primary" />
              <span>Tempo &amp; Warp</span>
              {effectiveNativeBpm && (
                <span className="hidden rounded bg-white/[0.06] px-1.5 py-0.5 font-mono text-[10px] font-medium text-muted-foreground tabular-nums sm:inline">
                  {isWarpOn ? formatBpmCompact(effectiveNativeBpm) : "RAW"}
                </span>
              )}
            </TabsTrigger>

            <TabsTrigger
              value="key"
              className="h-9 flex-none justify-start gap-2 rounded-lg px-3 text-xs font-semibold data-active:border-primary/40 data-active:bg-primary/15 data-active:text-foreground"
            >
              <Music2 className="size-3.5 text-primary" />
              <span>Key &amp; Pitch</span>
              {nativeKey && (
                <span
                  className="hidden rounded bg-white/[0.06] px-1.5 py-0.5 font-mono text-[10px] font-bold sm:inline"
                  style={{ color: effectiveKeyColor }}
                >
                  {effectiveKey ?? nativeKey}
                  {appliedSemitones !== 0 ? ` ${formatSignedSemitones(appliedSemitones)}` : ""}
                </span>
              )}
            </TabsTrigger>

            <TabsTrigger
              value="stop_fx"
              className="h-9 flex-none justify-start gap-2 rounded-lg px-3 text-xs font-semibold data-active:border-primary/40 data-active:bg-primary/15 data-active:text-foreground"
            >
              <Sparkles className="size-3.5 text-primary" />
              <span>Stop FX</span>
              <span
                className="hidden rounded px-1.5 py-0.5 font-mono text-[10px] font-bold sm:inline"
                style={
                  stopFxKind !== "none"
                    ? {
                        color: stopMeta.accent,
                        backgroundColor: `color-mix(in srgb, ${stopMeta.accent} 18%, transparent)`,
                      }
                    : {
                        color: "var(--muted-foreground)",
                        backgroundColor: "rgba(255,255,255,0.06)",
                      }
                }
              >
                {stopMeta.label}
              </span>
            </TabsTrigger>

            <TabsTrigger
              value="identity"
              className="h-9 flex-none justify-start gap-2 rounded-lg px-3 text-xs font-semibold data-active:border-primary/40 data-active:bg-primary/15 data-active:text-foreground"
            >
              <Palette className="size-3.5 text-primary" />
              <span>Identity</span>
              <span className="hidden items-center gap-1 sm:inline-flex">
                <span
                  className="size-2.5 rounded-full ring-1 ring-white/25"
                  style={{ backgroundColor: accent.color }}
                />
                {dbLoop?.is_pinned && <Pin className="size-2.5 text-amber-300" />}
              </span>
            </TabsTrigger>
          </TabsList>
        </div>

        {/* Scrollable Active Tab Content */}
        <div className="min-h-0 flex-1 overflow-y-auto pr-0.5 [scrollbar-width:thin]">
          <div className="w-full pb-4">
            {/* TAB 1: Playback, Quantize & Timing */}
            <TabsContent value="playback" className="mt-0">
              <Card className="audio-body border-border/90 bg-card/80">
                <CardHeader className="border-b border-border/60 pb-3">
                  <CardTitle className="flex items-center gap-2 text-xs font-bold tracking-wider uppercase">
                    <Clock className="size-3.5 text-primary" />
                    Playback, Quantize &amp; Timing
                  </CardTitle>
                  <CardDescription className="text-[11px]">
                    Loop vs One-Shot trigger behavior, Intro/Outro wings, and vocal pickup lead-in.
                  </CardDescription>
                </CardHeader>

                <CardContent className="flex flex-col gap-3.5 pt-3">
                  {/* Playback Mode */}
                  <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border/80 bg-background/50 p-3">
                    <div>
                      <div className="text-xs font-semibold text-foreground">Playback Mode</div>
                      <div className="text-[10.5px] text-muted-foreground">
                        {isOneShot
                          ? "Plays once and stops — re-triggering restarts immediately"
                          : "Loops seamlessly locked to the Master Clock grid"}
                      </div>
                    </div>
                    <ToggleGroup
                      spacing={0}
                      variant="outline"
                      size="sm"
                      value={[playMode]}
                      onValueChange={(vals) => {
                        const nextMode = vals[0] as SamplePlayMode | undefined;
                        if (!nextMode) return;
                        const autoEnableQuantize =
                          nextMode === "one_shot" && isWarpOn && !quantizeOneshot;
                        if (laneIdx !== null && slot) {
                          void api.setSlotPlayMode(laneIdx, slot.slot_order, nextMode);
                          if (autoEnableQuantize) {
                            void api.setSlotQuantizeOneshot(laneIdx, slot.slot_order, true);
                          }
                        }
                        void persistLoopPatch(
                          {
                            play_mode: nextMode,
                            ...(autoEnableQuantize ? { quantize_oneshot: true } : {}),
                          },
                          {
                            play_mode: nextMode,
                            ...(autoEnableQuantize ? { quantize_oneshot: true } : {}),
                          }
                        );
                      }}
                    >
                      <ToggleGroupItem
                        value="loop"
                        className="h-7 px-3 text-xs font-semibold data-pressed:bg-primary data-pressed:text-primary-foreground"
                      >
                        Loop
                      </ToggleGroupItem>
                      <ToggleGroupItem
                        value="one_shot"
                        className="h-7 gap-1 px-3 text-xs font-semibold data-pressed:bg-amber-500 data-pressed:text-slate-950"
                      >
                        <Zap className="size-3" />
                        One-Shot
                      </ToggleGroupItem>
                    </ToggleGroup>
                  </div>

                  {/* One-Shot Quantize Trigger */}
                  {isOneShot && (
                    <div className="flex items-center justify-between gap-3 rounded-lg border border-amber-500/35 bg-amber-500/[0.07] p-3">
                      <div>
                        <div className="text-xs font-semibold text-foreground">
                          Quantize One-Shot Trigger
                        </div>
                        <div className="text-[10.5px] text-muted-foreground">
                          Off = fires immediately on pad press · On = waits for global Quantize grid
                        </div>
                      </div>
                      <Switch
                        checked={quantizeOneshot}
                        onCheckedChange={(checked) => {
                          if (laneIdx !== null && slot) {
                            void api.setSlotQuantizeOneshot(laneIdx, slot.slot_order, checked);
                          }
                          void persistLoopPatch(
                            { quantize_oneshot: checked },
                            { quantize_oneshot: checked }
                          );
                        }}
                      />
                    </div>
                  )}

                  {/* Intro & Outro Wings (for beat-snapped clips) */}
                  {!hasFreeBounds && (
                    <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                      {/* Intro Lead-in */}
                      <div className="flex flex-col gap-2 rounded-lg border border-border/80 bg-background/50 p-3">
                        <div className="flex items-center justify-between gap-1">
                          <span className="text-[11px] font-semibold text-sky-300">
                            Intro Lead-In
                          </span>
                          <span className="font-mono text-[10px] text-muted-foreground">
                            {introDraft > 1e-4 ? formatBeatSpanCompact(introDraft) : "Off"}
                          </span>
                        </div>
                        <div className="flex flex-wrap gap-1">
                          {INTRO_BEAT_PRESETS.map((b) => {
                            const active = Math.abs(introDraft - b) < 0.05;
                            return (
                              <button
                                key={b}
                                type="button"
                                onClick={() => commitIntroBeats(b)}
                                className={cn(
                                  "h-6 cursor-pointer rounded border px-2 font-mono text-[10px] font-semibold transition-colors",
                                  active
                                    ? "border-sky-400 bg-sky-500/25 text-sky-100"
                                    : "border-border/70 bg-background/60 text-muted-foreground hover:text-foreground"
                                )}
                              >
                                {b === 0 ? "Off" : `${b}b`}
                              </button>
                            );
                          })}
                        </div>
                        <ParameterField
                          label="Intro Beats"
                          shortLabel="INTRO"
                          unit="bt"
                          size="sm"
                          min={0}
                          max={64}
                          step={0.5}
                          smallStep={0.25}
                          largeStep={4}
                          precision={2}
                          value={introDraft}
                          onValueChange={setIntroDraft}
                          onValueCommitted={commitIntroBeats}
                          className="w-full bg-background/80"
                        />
                        <p className="text-[10px] leading-snug text-muted-foreground">
                          Plays once before Beat 1; quantized start launches early so Beat 1 lands on grid.
                        </p>
                      </div>

                      {/* Outro Tail */}
                      <div className="flex flex-col gap-2 rounded-lg border border-border/80 bg-background/50 p-3">
                        <div className="flex items-center justify-between gap-1">
                          <span className="text-[11px] font-semibold text-orange-300">
                            Outro Tail
                          </span>
                          <span className="font-mono text-[10px] text-muted-foreground">
                            {outroDraft > 1e-4 ? formatBeatSpanCompact(outroDraft) : "Off"}
                          </span>
                        </div>
                        <div className="flex flex-wrap gap-1">
                          {OUTRO_BEAT_PRESETS.map((b) => {
                            const active = Math.abs(outroDraft - b) < 0.05;
                            return (
                              <button
                                key={b}
                                type="button"
                                onClick={() => commitOutroBeats(b)}
                                className={cn(
                                  "h-6 cursor-pointer rounded border px-2 font-mono text-[10px] font-semibold transition-colors",
                                  active
                                    ? "border-orange-400 bg-orange-500/25 text-orange-100"
                                    : "border-border/70 bg-background/60 text-muted-foreground hover:text-foreground"
                                )}
                              >
                                {b === 0 ? "Off" : `${b}b`}
                              </button>
                            );
                          })}
                        </div>
                        <ParameterField
                          label="Outro Beats"
                          shortLabel="OUTRO"
                          unit="bt"
                          size="sm"
                          min={0}
                          max={64}
                          step={1}
                          smallStep={0.5}
                          largeStep={4}
                          precision={2}
                          value={outroDraft}
                          onValueChange={setOutroDraft}
                          onValueCommitted={commitOutroBeats}
                          className="w-full bg-background/80"
                        />
                        <p className="text-[10px] leading-snug text-muted-foreground">
                          Plays smoothly past loop end when stopping (Shift+Click stops immediately).
                        </p>
                      </div>
                    </div>
                  )}

                  {/* Legacy Vocal Pickup (ms) when Intro Beats is 0 */}
                  {!hasFreeBounds && introDraft <= 1e-4 && (
                    <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border/80 bg-background/50 p-3">
                      <div>
                        <div className="text-xs font-medium text-foreground">
                          Pre-Downbeat Vocal Pickup
                        </div>
                        <div className="text-[10.5px] text-muted-foreground">
                          Captures leading breath or consonant transients (0–650 ms) before Beat 1
                        </div>
                      </div>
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
                        value={pickupDraft}
                        onValueChange={setPickupDraft}
                        onValueCommitted={commitPickupMs}
                        className="w-36 bg-background/80"
                      />
                    </div>
                  )}

                  {/* Clip Region Info + Jump to Prepare */}
                  <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-dashed border-border/80 bg-background/35 px-3 py-2 text-[11px] text-muted-foreground">
                    <span>
                      {hasFreeBounds && freeStartSec !== null && freeEndSec !== null
                        ? `Free-form clip region: ${formatSecTimestamp(freeStartSec)} – ${formatSecTimestamp(freeEndSec)}`
                        : arrangementMeta
                          ? `Mini DAW arrangement: ${lengthInfo.label}`
                          : dbLoop
                            ? `Beatgrid span: Beat ${dbLoop.start_beat + 1} → Beat ${dbLoop.end_beat} (${lengthInfo.label})`
                            : `Loop length: ${lengthInfo.label}`}
                    </span>
                    {resolvedTrackId && (
                      <button
                        type="button"
                        onClick={() => onOpenPrep(resolvedTrackId)}
                        className="cursor-pointer font-mono text-[10.5px] font-semibold text-primary hover:underline"
                      >
                        Trim boundaries in Prepare →
                      </button>
                    )}
                  </div>
                </CardContent>
              </Card>
            </TabsContent>

            {/* TAB 2: Tempo & Beatgrid Warp */}
            <TabsContent value="tempo" className="mt-0">
              <Card className="audio-body border-border/90 bg-card/80">
                <CardHeader className="border-b border-border/60 pb-3">
                  <CardTitle className="flex items-center gap-2 text-xs font-bold tracking-wider uppercase">
                    <SlidersHorizontal className="size-3.5 text-primary" />
                    Tempo &amp; Beatgrid Warp
                  </CardTitle>
                  <CardDescription className="text-[11px]">
                    Control tempo syncing to the Master Clock ({formatBpmCompact(masterBpm)} BPM) and native BPM overrides.
                  </CardDescription>
                  {effectiveNativeBpm && (
                    <CardAction>
                      <Button
                        size="xs"
                        variant="outline"
                        onClick={() => {
                          const targetBpm = Math.max(
                            40,
                            Math.min(240, Math.round(effectiveNativeBpm * 10) / 10)
                          );
                          void api.setMasterBpm(targetBpm);
                          onNotify(`Master BPM set to ${formatBpmCompact(targetBpm)} BPM`);
                        }}
                        className="h-6 gap-1 border-amber-500/40 bg-amber-500/10 font-mono text-[10px] font-semibold text-amber-200 hover:bg-amber-500/20"
                        title="Match Master Clock tempo to this sample's native BPM"
                      >
                        <Crown className="size-3 text-amber-400" />
                        Set Master {formatBpmCompact(effectiveNativeBpm)}
                      </Button>
                    </CardAction>
                  )}
                </CardHeader>

                <CardContent className="flex flex-col gap-3.5 pt-3">
                  {/* Tempo Warp Toggle */}
                  <div className="flex items-center justify-between gap-3 rounded-lg border border-border/80 bg-background/50 p-3">
                    <div>
                      <div className="flex items-center gap-2 text-xs font-semibold text-foreground">
                        <span>Tempo Warp to Master BPM</span>
                        {tempoWarp && (
                          <Badge
                            variant="outline"
                            className={cn(
                              "h-4.5 font-mono text-[9.5px] font-bold",
                              !tempoWarp.isWarped
                                ? "border-zinc-500/60 text-zinc-400"
                                : Math.abs(tempoWarp.percentDelta) < 0.05
                                  ? "border-emerald-500/50 text-emerald-300"
                                  : "border-sky-500/50 text-sky-300"
                            )}
                          >
                            {tempoWarp.isWarped
                              ? `${tempoWarp.octaveScale === 0.5 ? "½× " : tempoWarp.octaveScale === 2 ? "2× " : ""}${tempoWarp.formattedDelta}`
                              : "RAW"}
                          </Badge>
                        )}
                      </div>
                      <div className="text-[10.5px] text-muted-foreground">
                        Off = plays at original native speed without time-stretching
                      </div>
                    </div>
                    <Switch
                      checked={isWarpOn}
                      onCheckedChange={(checked) => {
                        if (laneIdx !== null && slot) {
                          void api.setSlotWarpEnabled(laneIdx, slot.slot_order, checked);
                        }
                        void persistLoopPatch(
                          { warp_enabled: checked },
                          { warp_enabled: checked }
                        );
                      }}
                    />
                  </div>

                  {/* Native BPM Override + Quick Halve/Double/Auto */}
                  <div className="flex flex-col gap-2 rounded-lg border border-border/80 bg-background/50 p-3">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div>
                        <div className="text-xs font-medium text-foreground">Sample Native BPM</div>
                        <div className="text-[10.5px] text-muted-foreground">
                          {bpmOverride
                            ? `Overridden (Song BPM: ${trackBpm ? formatBpmCompact(trackBpm) : "—"})`
                            : `Inheriting song BPM${trackBpm ? ` (${formatBpmCompact(trackBpm)} BPM)` : ""}`}
                        </div>
                      </div>
                      <div className="flex items-center gap-1">
                        <ParameterField
                          label="Sample BPM"
                          shortLabel="BPM"
                          size="sm"
                          min={40}
                          max={240}
                          step={0.5}
                          smallStep={0.1}
                          largeStep={5}
                          precision={1}
                          value={bpmDraft}
                          onValueChange={setBpmDraft}
                          onValueCommitted={commitBpm}
                          className="w-[120px] bg-background/80"
                        />
                        <Button
                          size="xs"
                          variant="outline"
                          className="h-7 px-2 font-mono text-[10.5px]"
                          title="Halve BPM (½×)"
                          disabled={bpmDraft / 2 < 40}
                          onClick={() => commitBpm(bpmDraft / 2)}
                        >
                          ÷2
                        </Button>
                        <Button
                          size="xs"
                          variant="outline"
                          className="h-7 px-2 font-mono text-[10.5px]"
                          title="Double BPM (2×)"
                          disabled={bpmDraft * 2 > 240}
                          onClick={() => commitBpm(bpmDraft * 2)}
                        >
                          ×2
                        </Button>
                        <Button
                          size="xs"
                          variant="ghost"
                          className="h-7 px-2 text-[10.5px] text-muted-foreground"
                          title="Reset to song BPM"
                          onClick={() => {
                            void persistLoopPatch(
                              { clear_bpm_override: true },
                              { bpm_override: null, bpm: trackBpm }
                            );
                          }}
                        >
                          Auto
                        </Button>
                      </div>
                    </div>
                  </div>

                  {/* Beatgrid Warp Mode (Beat-Lock vs Bar-Lock) */}
                  {isWarpOn && !hasFreeBounds && (
                    <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
                      {(
                        [
                          {
                            id: "beat_lock" as WarpMode,
                            title: "Beat-Lock (Tight)",
                            desc: "Quantizes every individual beat tightly to the Master Clock.",
                          },
                          {
                            id: "bar_lock" as WarpMode,
                            title: "Bar-Lock (Swing)",
                            desc: "Anchors downbeats while preserving natural micro-timing & swing.",
                          },
                        ] as const
                      ).map((modeOpt) => {
                        const selected = warpMode === modeOpt.id;
                        return (
                          <button
                            key={modeOpt.id}
                            type="button"
                            onClick={() => {
                              if (laneIdx !== null && slot) {
                                void api.setSlotWarpMode(laneIdx, slot.slot_order, modeOpt.id);
                              }
                              void persistLoopPatch(
                                { warp_mode: modeOpt.id },
                                { warp_mode: modeOpt.id }
                              );
                            }}
                            className={cn(
                              "flex cursor-pointer flex-col items-start gap-1 rounded-lg border p-3 text-left transition-colors",
                              selected
                                ? "border-primary bg-primary/15 ring-1 ring-primary/40"
                                : "border-border/80 bg-background/50 hover:border-border"
                            )}
                          >
                            <div className="flex w-full items-center justify-between">
                              <span className="text-xs font-semibold text-foreground">
                                {modeOpt.title}
                              </span>
                              {selected && <Check className="size-3.5 text-primary" />}
                            </div>
                            <span className="text-[10.5px] leading-snug text-muted-foreground">
                              {modeOpt.desc}
                            </span>
                          </button>
                        );
                      })}
                    </div>
                  )}
                </CardContent>
              </Card>
            </TabsContent>

            {/* TAB 3: Key, Harmonic Sync & Pitch */}
            <TabsContent value="key" className="mt-0">
              <Card className="audio-body border-border/90 bg-card/80">
                <CardHeader className="border-b border-border/60 pb-3">
                  <CardTitle className="flex items-center gap-2 text-xs font-bold tracking-wider uppercase">
                    <Music2 className="size-3.5 text-primary" />
                    Key, Harmonic Sync &amp; Pitch
                  </CardTitle>
                  <CardDescription className="text-[11px]">
                    Automatic Camelot transposition to Master Key and manual live semitone offset.
                  </CardDescription>
                  {nativeKey && (
                    <CardAction>
                      <Button
                        size="xs"
                        variant="outline"
                        onClick={() => {
                          void api.setMasterCamelot(nativeKey);
                          onNotify(`Master Key set to ${nativeKey}`);
                        }}
                        className="h-6 gap-1 border-amber-500/40 bg-amber-500/10 font-mono text-[10px] font-semibold text-amber-200 hover:bg-amber-500/20"
                        title="Set session Master Key to this sample's native key"
                      >
                        <Crown className="size-3 text-amber-400" />
                        Set Master {nativeKey}
                      </Button>
                    </CardAction>
                  )}
                </CardHeader>

                <CardContent className="flex flex-col gap-3.5 pt-3">
                  {/* Auto Key-Sync Toggle + Native Key Override */}
                  <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                    <div className="flex items-center justify-between gap-2 rounded-lg border border-border/80 bg-background/50 p-3">
                      <div className="min-w-0">
                        <div className="flex items-center gap-1.5 text-xs font-semibold text-foreground">
                          <Link2 className="size-3 shrink-0 text-sky-400" />
                          <span>Key-Sync</span>
                          <span className="font-mono font-bold" style={{ color: masterKeyColor }}>
                            {masterCamelot}
                          </span>
                        </div>
                        <div className="mt-0.5 text-[10px] text-muted-foreground">
                          {isKeySyncOn
                            ? autoSemitones === 0
                              ? "Harmonic match (0 st)"
                              : `Auto shift ${formatSignedSemitones(autoSemitones)} st`
                            : "Off · plays original pitch"}
                        </div>
                      </div>
                      <Switch
                        checked={isKeySyncOn}
                        onCheckedChange={(checked) => {
                          if (laneIdx !== null && slot) {
                            void api.setSlotKeySync(laneIdx, slot.slot_order, checked);
                          }
                          void persistLoopPatch(
                            { key_sync: checked },
                            { key_sync: checked }
                          );
                        }}
                      />
                    </div>

                    <div className="flex flex-col justify-between gap-1.5 rounded-lg border border-border/80 bg-background/50 p-3">
                      <div className="flex items-center justify-between">
                        <span className="text-[11px] font-medium text-muted-foreground">
                          Sample Native Key
                        </span>
                        {nativeKeyName && (
                          <span className="font-mono text-[10px] text-muted-foreground">
                            {nativeKeyName}
                          </span>
                        )}
                      </div>
                      <Select
                        value={camelotOverride || "__auto__"}
                        onValueChange={(val) => {
                          if (!val) return;
                          if (val === "__auto__") {
                            void persistLoopPatch(
                              { clear_camelot_override: true },
                              { camelot_override: null, camelot_key: trackCamelot }
                            );
                          } else {
                            void persistLoopPatch(
                              { camelot_override: val },
                              { camelot_override: val, camelot_key: val }
                            );
                          }
                        }}
                      >
                        <SelectTrigger size="sm" className="h-7 bg-background/80 font-mono text-xs">
                          <SelectValue>
                            {camelotOverride ? (
                              <span
                                className="font-bold"
                                style={{ color: CAMELOT_COLORS[camelotOverride] }}
                              >
                                {camelotOverride} · {CAMELOT_NAME_MAP.get(camelotOverride) ?? ""}
                              </span>
                            ) : trackCamelot ? (
                              <span>
                                Song Key (
                                <strong style={{ color: CAMELOT_COLORS[trackCamelot] }}>
                                  {trackCamelot}
                                </strong>
                                )
                              </span>
                            ) : (
                              "Inherit Song Key"
                            )}
                          </SelectValue>
                        </SelectTrigger>
                        <SelectContent>
                          <SelectItem value="__auto__" className="text-xs">
                            Inherit Song Key {trackCamelot ? `(${trackCamelot})` : ""}
                          </SelectItem>
                          {CAMELOT_KEYS.map((k) => (
                            <SelectItem key={k.code} value={k.code} className="text-xs">
                              <span
                                className="font-mono font-bold"
                                style={{ color: CAMELOT_COLORS[k.code] }}
                              >
                                {k.code}
                              </span>
                              <span className="ml-1.5 text-muted-foreground">· {k.name}</span>
                            </SelectItem>
                          ))}
                        </SelectContent>
                      </Select>
                    </div>
                  </div>

                  {/* Live Semitone Override (when loaded on a bank slot) */}
                  <div className="flex flex-col gap-2.5 rounded-lg border border-border/80 bg-background/50 p-3">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div>
                        <div className="text-xs font-semibold text-foreground">
                          Manual Semitone Pitch Offset
                        </div>
                        <div className="text-[10.5px] text-muted-foreground">
                          {laneIdx !== null && slot
                            ? effectiveKey
                              ? `Effective output: ${effectiveKey}${effectiveKeyName ? ` (${effectiveKeyName})` : ""} · total ${formatSignedSemitones(appliedSemitones)} st`
                              : `Live pitch shift on Lane ${laneIdx + 1}`
                            : "Load this sample into a Sample Bank slot to adjust live semitone pitch override"}
                        </div>
                      </div>
                      <div className="flex items-center gap-2">
                        {keyDistanceWarning && (
                          <Badge
                            variant="outline"
                            className="h-5 gap-1 border-amber-500/50 bg-amber-500/15 font-mono text-[10px] text-amber-200"
                            title="Large pitch shift (> 3 semitones) may introduce vocal formant artifacts"
                          >
                            <AlertTriangle className="size-3" />
                            Large shift
                          </Badge>
                        )}
                        <ValueDisplay
                          kind="semitones"
                          size="sm"
                          value={semitoneOverride}
                          className="font-bold text-primary"
                        />
                      </div>
                    </div>

                    <div
                      className={cn(
                        "px-1",
                        (laneIdx === null || !slot) && "pointer-events-none opacity-45"
                      )}
                    >
                      <Fader
                        aria-label="Manual Semitone Override"
                        orientation="horizontal"
                        size="sm"
                        min={-12}
                        max={12}
                        step={1}
                        anchor={0}
                        defaultValue={0}
                        marks={SEMITONE_MARKS}
                        value={Math.max(-12, Math.min(12, semitoneOverride))}
                        formatValue={(v) => `${v > 0 ? "+" : ""}${v} st`}
                        onValueChange={(st) => {
                          if (laneIdx !== null && slot) {
                            void api.setSlotSemitoneOverride(laneIdx, slot.slot_order, st);
                          }
                        }}
                      />
                    </div>

                    <div className="flex flex-wrap items-center justify-end gap-1.5">
                      <Button
                        size="xs"
                        variant="outline"
                        disabled={laneIdx === null || !slot}
                        onClick={() => {
                          if (laneIdx !== null && slot) {
                            const next = Math.max(-24, semitoneOverride - 12);
                            void api.setSlotSemitoneOverride(laneIdx, slot.slot_order, next);
                          }
                        }}
                      >
                        -12 (Oct)
                      </Button>
                      <Button
                        size="xs"
                        variant="outline"
                        disabled={laneIdx === null || !slot}
                        onClick={() => {
                          if (laneIdx !== null && slot) {
                            const next = Math.max(-24, semitoneOverride - 1);
                            void api.setSlotSemitoneOverride(laneIdx, slot.slot_order, next);
                          }
                        }}
                      >
                        -1 st
                      </Button>
                      <Button
                        size="xs"
                        variant="secondary"
                        disabled={laneIdx === null || !slot || semitoneOverride === 0}
                        onClick={() => {
                          if (laneIdx !== null && slot) {
                            void api.setSlotSemitoneOverride(laneIdx, slot.slot_order, 0);
                          }
                        }}
                      >
                        <RotateCcw className="mr-1 size-3" />
                        Reset
                      </Button>
                      <Button
                        size="xs"
                        variant="outline"
                        disabled={laneIdx === null || !slot}
                        onClick={() => {
                          if (laneIdx !== null && slot) {
                            const next = Math.min(24, semitoneOverride + 1);
                            void api.setSlotSemitoneOverride(laneIdx, slot.slot_order, next);
                          }
                        }}
                      >
                        +1 st
                      </Button>
                      <Button
                        size="xs"
                        variant="outline"
                        disabled={laneIdx === null || !slot}
                        onClick={() => {
                          if (laneIdx !== null && slot) {
                            const next = Math.min(24, semitoneOverride + 12);
                            void api.setSlotSemitoneOverride(laneIdx, slot.slot_order, next);
                          }
                        }}
                      >
                        +12 (Oct)
                      </Button>
                    </div>
                  </div>
                </CardContent>
              </Card>
            </TabsContent>

            {/* TAB 4: Stop Transition FX */}
            <TabsContent value="stop_fx" className="mt-0">
              <Card className="audio-body border-border/90 bg-card/80">
                <CardHeader className="border-b border-border/60 pb-3">
                  <CardTitle className="flex items-center gap-2 text-xs font-bold tracking-wider uppercase">
                    <Sparkles className="size-3.5 text-primary" />
                    Stop Transition FX
                  </CardTitle>
                  <CardDescription className="text-[11px]">
                    {stopMeta.description}
                  </CardDescription>
                  <CardAction>
                    <span
                      className="rounded-md border px-2 py-0.5 font-mono text-[10.5px] font-bold uppercase"
                      style={{
                        borderColor: `color-mix(in srgb, ${stopMeta.accent} 55%, transparent)`,
                        backgroundColor: `color-mix(in srgb, ${stopMeta.accent} 16%, transparent)`,
                        color:
                          stopFxKind === "none" ? "var(--muted-foreground)" : stopMeta.accent,
                      }}
                    >
                      {stopMeta.label}
                    </span>
                  </CardAction>
                </CardHeader>

                <CardContent className="flex flex-col gap-3.5 pt-3">
                  {/* 6 Hardware Mode Pads */}
                  <div className="grid grid-cols-2 gap-2.5 sm:grid-cols-3">
                    {STOP_FX_LIST.map((kind) => {
                      const m = STOP_FX_META[kind];
                      const selected = stopFxKind === kind;
                      return (
                        <button
                          key={kind}
                          type="button"
                          onClick={() => {
                            const nextBeats =
                              kind === stopFxKind ? stopFxBeats : m.defaultBeats;
                            const nextDecay =
                              kind === stopFxKind ? stopFxDecay : m.defaultDecay;
                            applyStopFx(kind, nextBeats, nextDecay);
                          }}
                          className={cn(
                            "flex cursor-pointer flex-col items-start gap-1 rounded-lg border p-3 text-left transition-all",
                            selected
                              ? "text-white shadow-sm"
                              : "border-border/80 bg-background/50 text-muted-foreground hover:border-border hover:text-foreground"
                          )}
                          style={
                            selected
                              ? {
                                  backgroundColor: `color-mix(in srgb, ${m.accent} 24%, #111723)`,
                                  borderColor: m.accent,
                                }
                              : undefined
                          }
                        >
                          <div className="flex w-full items-center justify-between gap-1">
                            <span className="font-mono text-xs font-bold">{m.label}</span>
                            <span
                              className="size-2 shrink-0 rounded-full"
                              style={{
                                backgroundColor: selected ? m.accent : "rgba(255,255,255,0.18)",
                                boxShadow: selected ? `0 0 8px ${m.accent}` : undefined,
                              }}
                            />
                          </div>
                          <span className="line-clamp-2 text-[10px] leading-snug opacity-80">
                            {m.short === "CUT"
                              ? "6 ms click-free hard cut"
                              : m.short === "ECHO"
                                ? "Beat-synced dub echo tail"
                                : m.short === "VERB"
                                  ? "High-passed hall bloom"
                                  : m.short === "WASH"
                                    ? "Dub echo into hall reverb"
                                    : m.short === "FADE"
                                      ? "Smooth S-curve volume fade"
                                      : "Vinyl pitch-down brake"}
                          </span>
                        </button>
                      );
                    })}
                  </div>

                  {/* Beat Time + Fine Decay Controls */}
                  {(stopMeta.showsBeats || stopMeta.showsDecay) && (
                    <div className="flex flex-col gap-3 rounded-lg border border-border/80 bg-background/50 p-3">
                      {stopMeta.showsBeats && (
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <span className="text-xs font-medium text-muted-foreground">
                            {stopMeta.beatsLabel} (beats)
                          </span>
                          <div className="inline-flex flex-wrap gap-1">
                            {STOP_FX_BEAT_OPTIONS.map((opt) => {
                              const on = Math.abs(stopFxBeats - opt.value) < 0.05;
                              return (
                                <button
                                  key={opt.value}
                                  type="button"
                                  onClick={() => applyStopFx(stopFxKind, opt.value, stopFxDecay)}
                                  className={cn(
                                    "h-7 min-w-[38px] cursor-pointer rounded-md border px-2 font-mono text-[11px] font-semibold transition-colors",
                                    on
                                      ? "border-primary bg-primary text-primary-foreground"
                                      : "border-border/70 bg-background/60 text-muted-foreground hover:text-foreground"
                                  )}
                                >
                                  {opt.label}
                                </button>
                              );
                            })}
                          </div>
                        </div>
                      )}

                      {stopMeta.showsDecay && (
                        <div className="flex flex-col gap-2">
                          <div className="flex flex-wrap items-center justify-between gap-2">
                            <span className="text-xs font-medium text-muted-foreground">
                              {stopMeta.decayLabel}
                            </span>
                            <div className="flex items-center gap-1.5">
                              <span className="font-mono text-xs font-bold text-primary tabular-nums">
                                {decayDraft}%
                              </span>
                              <div className="inline-flex gap-1">
                                {STOP_FX_DECAY_PRESETS.map((preset) => {
                                  const on = nearestDecayPreset.value === preset.value;
                                  return (
                                    <button
                                      key={preset.label}
                                      type="button"
                                      onClick={() =>
                                        applyStopFx(stopFxKind, stopFxBeats, preset.value)
                                      }
                                      className={cn(
                                        "h-6 cursor-pointer rounded border px-2 font-mono text-[10.5px] font-semibold transition-colors",
                                        on
                                          ? "border-primary bg-primary text-primary-foreground"
                                          : "border-border/70 bg-background/60 text-muted-foreground hover:text-foreground"
                                      )}
                                    >
                                      {preset.label}
                                    </button>
                                  );
                                })}
                              </div>
                            </div>
                          </div>

                          <div className="px-1">
                            <Fader
                              aria-label={stopMeta.decayLabel}
                              orientation="horizontal"
                              size="sm"
                              min={0}
                              max={100}
                              step={1}
                              defaultValue={Math.round(stopMeta.defaultDecay * 100)}
                              marks={DECAY_MARKS}
                              value={decayDraft}
                              formatValue={(v) => `${Math.round(v)}%`}
                              onValueChange={(pct) => {
                                setDecayDraft(Math.round(pct));
                                if (laneIdx !== null && slot) {
                                  void api.setSlotStopFx(
                                    laneIdx,
                                    slot.slot_order,
                                    stopFxKind,
                                    stopFxBeats,
                                    pct / 100
                                  );
                                }
                              }}
                              onValueCommitted={(pct) => {
                                applyStopFx(stopFxKind, stopFxBeats, pct / 100);
                              }}
                            />
                          </div>
                        </div>
                      )}
                    </div>
                  )}
                </CardContent>
              </Card>
            </TabsContent>

            {/* TAB 5: Identity & Pad Appearance */}
            <TabsContent value="identity" className="mt-0">
              <Card className="audio-body border-border/90 bg-card/80">
                <CardHeader className="border-b border-border/60 pb-3">
                  <CardTitle className="flex items-center gap-2 text-xs font-bold tracking-wider uppercase">
                    <Palette className="size-3.5 text-primary" />
                    Identity &amp; Pad Appearance
                  </CardTitle>
                  <CardDescription className="text-[11px]">
                    Name, vocal notes / lyrics, and Kontrol F1 pad LED color.
                  </CardDescription>
                  {dbLoop && (
                    <CardAction>
                      <button
                        type="button"
                        onClick={() => {
                          const next = !dbLoop.is_pinned;
                          void persistLoopPatch({ is_pinned: next }, { is_pinned: next });
                        }}
                        className={cn(
                          "inline-flex cursor-pointer items-center gap-1 rounded-md border px-2 py-1 font-mono text-[10px] font-semibold transition-colors",
                          dbLoop.is_pinned
                            ? "border-amber-400/50 bg-amber-500/15 text-amber-200"
                            : "border-border bg-background/50 text-muted-foreground hover:text-foreground"
                        )}
                        title="Pinned samples are preserved when re-running AI loop selection"
                      >
                        <Pin className="size-3" />
                        {dbLoop.is_pinned ? "Pinned" : "Pin"}
                      </button>
                    </CardAction>
                  )}
                </CardHeader>

                <CardContent className="flex flex-col gap-4 pt-3">
                  <div className="grid grid-cols-1 gap-3.5 sm:grid-cols-2">
                    <div className="flex flex-col gap-1.5">
                      <label
                        htmlFor="sample-edit-name"
                        className="text-[11px] font-medium text-muted-foreground"
                      >
                        Sample Name
                      </label>
                      <Input
                        id="sample-edit-name"
                        value={labelDraft}
                        onChange={(e) => setLabelDraft(e.target.value)}
                        onBlur={commitLabel}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") {
                            commitLabel();
                            e.currentTarget.blur();
                          }
                        }}
                        placeholder="e.g. Chorus Hook"
                        className="h-9 bg-background/70 text-xs font-medium"
                      />
                    </div>

                    <div className="flex flex-col gap-1.5">
                      <div className="flex items-center justify-between">
                        <span className="text-[11px] font-medium text-muted-foreground">
                          Pad &amp; F1 LED Color
                        </span>
                        <span className="font-mono text-[10px] text-muted-foreground">
                          {customColor
                            ? TRACK_COLOR_PALETTE.find((c) => c.id === customColor)?.label ??
                              customColor
                            : `Auto (${STEM_META[primaryStem].short})`}
                        </span>
                      </div>
                      <div className="flex h-9 items-center gap-2 rounded-lg border border-border/80 bg-background/60 px-2.5">
                        <button
                          type="button"
                          onClick={() =>
                            void persistLoopPatch({ clear_color: true }, { color: null })
                          }
                          className={cn(
                            "cursor-pointer rounded border px-2 py-0.5 font-mono text-[10px] font-semibold transition-colors",
                            !customColor
                              ? "border-primary bg-primary/20 text-primary"
                              : "border-border text-muted-foreground hover:text-foreground"
                          )}
                        >
                          Auto
                        </button>
                        <div className="flex flex-1 items-center justify-start gap-2">
                          {TRACK_COLOR_PALETTE.map((c) => {
                            const selected = customColor === c.id;
                            return (
                              <button
                                key={c.id}
                                type="button"
                                title={c.label}
                                aria-label={`Set color to ${c.label}`}
                                aria-pressed={selected}
                                onClick={() =>
                                  void persistLoopPatch({ color: c.id }, { color: c.id })
                                }
                                className={cn(
                                  "flex size-5 cursor-pointer items-center justify-center rounded-full transition-transform hover:scale-110",
                                  selected &&
                                    "ring-2 ring-white ring-offset-1 ring-offset-background"
                                )}
                                style={{ backgroundColor: c.hex }}
                              >
                                {selected && <Check className="size-3 stroke-[3] text-slate-950" />}
                              </button>
                            );
                          })}
                        </div>
                      </div>
                    </div>
                  </div>

                  <div className="flex flex-col gap-1.5">
                    <label
                      htmlFor="sample-edit-lyrics"
                      className="text-[11px] font-medium text-muted-foreground"
                    >
                      Lyrics / Cue Notes
                    </label>
                    <Textarea
                      id="sample-edit-lyrics"
                      value={lyricsDraft}
                      onChange={(e) => setLyricsDraft(e.target.value)}
                      onBlur={commitLyrics}
                      placeholder="Add vocal hook lyrics, transition cues, or performance notes…"
                      className="min-h-[96px] resize-y bg-background/70 text-xs"
                    />
                  </div>
                </CardContent>
              </Card>
            </TabsContent>
          </div>
        </div>
      </Tabs>
    </section>
  );
};
