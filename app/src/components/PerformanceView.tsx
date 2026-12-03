import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { toast } from "sonner";
import { api, isTauri } from "@/api";
import {
  buildSampleKeyMap,
  formatKeyCodeLabel,
  isBindableKeyCode,
  padCoordKey,
  readKeyboardMappingConfig,
  saveKeyboardMappingConfig,
  type KeyboardMappingConfig,
  type KeyboardMappingMode,
} from "@/lib/keyboardMapping";
import {
  parseArrowDirection,
  resolveStemShortcutAction,
  stepSelectedSlot,
  syncSelectedSlotToVisibleGrid,
  type StemShortcutAction,
} from "@/lib/keyboardSelection";
import { hasOpenOverlay, isTextEntryTarget } from "@/lib/keyboardShortcuts";
import type { SongColorLoadPlan } from "@/lib/samplePlacement";
import { cn } from "@/lib/utils";
import {
  CAMELOT_COLORS,
  NUM_LANES,
  SLOTS_PER_LANE,
  SLOTS_PER_PAGE,
  STEM_META,
  STEM_TYPES,
  canonicalizeActiveStems,
  getBlockSlotNumber,
  normalizeStemType,
  resolveSampleAccentColor,
  roundUpVisibleLaneCount,
  type BeatFxKind,
  type BlockPageState,
  type FxUnitSnapshot,
  type HardwareStatusDto,
  type KontrolF1UnitState,
  type LaneLayoutVariant,
  type LaneSnapshot,
  type LoopDto,
  type MashupSetDto,
  type MidiClipDto,
  type PluginDescriptor,
  type SamplePackDto,
  type SlotPage,
  type SlotPickerTarget,
  type SlotSnapshot,
  type StemType,
  type SuperknobPreset,
  type VisibleLaneCount,
} from "@/types";
import { isPointerOverDeleteDropzone } from "./DragDeleteMorphOverlay";
import { FX_UNIT_STYLES, FxRackBar } from "./FxRackBar";
import { InstrumentPickerModal, type SelectedInstrumentChoice } from "./InstrumentPickerModal";
import { PluginPickerModal, type PluginPickerTarget } from "./PluginPickerModal";
import { SampleBank } from "./SampleBank";
import { SamplePickerModal, type F1BrowseModalHandle } from "./SamplePickerModal";
import { SampleSetsBar } from "./SampleSetsBar";
import {
  SuperknobEditorModal,
  type SuperknobStudioTarget,
} from "./SuperknobEditorModal";
import { StemBadges } from "./StemBadges";

const SLOT_DRAG_THRESHOLD_PX = 6;
const SLOTS_PER_BLOCK = 4 * SLOTS_PER_LANE; // 32 slots per 4-lane block (P1: #1..#16, P2: #17..#32)

function getF1ActiveLaneOffset(unit: KontrolF1UnitState): number {
  return (unit.pair === "L1_4" ? 0 : 4) + (unit.secondary_active ? 8 : 0);
}

function stepF1BlockBrowseSlot(
  current: SlotPickerTarget | null,
  delta: number,
  laneOffset: number
): SlotPickerTarget {
  const clampedOffset = Math.max(0, Math.min(NUM_LANES - 4, Math.floor(laneOffset / 4) * 4));
  let curIdx = 0;
  if (
    current &&
    current.lane >= clampedOffset &&
    current.lane < clampedOffset + 4 &&
    current.slot >= 0 &&
    current.slot < SLOTS_PER_LANE
  ) {
    const colInBlock = current.lane - clampedOffset;
    curIdx = current.slot * 4 + colInBlock;
  }
  const wrapped = (((curIdx + delta) % SLOTS_PER_BLOCK) + SLOTS_PER_BLOCK) % SLOTS_PER_BLOCK;
  const slot = Math.floor(wrapped / 4);
  const colInBlock = wrapped % 4;
  return { lane: clampedOffset + colInBlock, slot };
}

interface SlotDragSource {
  lane: number;
  slot: number;
  snapshot: SlotSnapshot;
}

interface SlotDragTarget {
  lane: number;
  slot: number;
  isSwap: boolean;
}

interface ActiveSlotDrag {
  source: SlotDragSource;
  target: SlotDragTarget | null;
  isDelete: boolean;
}

function stripTrailingBarTag(label: string): string {
  const cleaned = label.replace(/\s*·\s*\d+b$/i, "").trim();
  return cleaned || label;
}

function slotDragTargetEqual(a: SlotDragTarget | null, b: SlotDragTarget | null): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return a.lane === b.lane && a.slot === b.slot && a.isSwap === b.isSwap;
}

function hitTestSlotDragTarget(
  clientX: number,
  clientY: number,
  source: SlotDragSource,
  lanes: LaneSnapshot[],
  blockPages: readonly BlockPageState[]
): SlotDragTarget | null {
  const el = document.elementFromPoint(clientX, clientY);
  if (!el) return null;

  const slotEl = el.closest<HTMLElement>("[data-drop-slot]");
  if (slotEl) {
    const rawLane = Number(slotEl.dataset.dropLane);
    const rawSlot = Number(slotEl.dataset.dropSlot);
    if (
      Number.isInteger(rawLane) &&
      rawLane >= 0 &&
      rawLane < NUM_LANES &&
      Number.isInteger(rawSlot) &&
      rawSlot >= 0 &&
      rawSlot < SLOTS_PER_LANE
    ) {
      if (rawLane === source.lane && rawSlot === source.slot) {
        return null;
      }
      const laneSnap = lanes[rawLane];
      const dstSlotSnap = laneSnap?.slots.find((s) => s.slot_order === rawSlot);
      return {
        lane: rawLane,
        slot: rawSlot,
        isSwap: Boolean(dstSlotSnap && dstSlotSnap.state !== "empty"),
      };
    }
  }

  // Fallback: hovering anywhere inside another lane targets its first empty slot on the visible page
  // (falling back to any empty slot on that lane).
  const laneEl = el.closest<HTMLElement>("[data-drop-lane]");
  if (laneEl) {
    const rawLane = Number(laneEl.dataset.dropLane);
    if (Number.isInteger(rawLane) && rawLane >= 0 && rawLane < NUM_LANES && rawLane !== source.lane) {
      const blockIdx = Math.floor(rawLane / 4);
      const visiblePage = blockPages[blockIdx]?.page ?? 0;
      const pageStart = visiblePage * SLOTS_PER_PAGE;
      const pageEnd = pageStart + SLOTS_PER_PAGE;
      const laneSlots = lanes[rawLane]?.slots ?? [];
      const firstEmpty =
        laneSlots.find(
          (s) => s.slot_order >= pageStart && s.slot_order < pageEnd && s.state === "empty"
        ) ?? laneSlots.find((s) => s.state === "empty");
      if (firstEmpty) {
        return {
          lane: rawLane,
          slot: firstEmpty.slot_order,
          isSwap: false,
        };
      }
    }
  }

  return null;
}

function positionGhostElement(el: HTMLDivElement | null, clientX: number, clientY: number) {
  if (!el) return;
  const vw = typeof window !== "undefined" ? window.innerWidth : 1200;
  const vh = typeof window !== "undefined" ? window.innerHeight : 800;
  const x = Math.min(clientX + 14, Math.max(8, vw - 220));
  const y = Math.min(clientY + 14, Math.max(8, vh - 84));
  el.style.transform = `translate3d(${x}px, ${y}px, 0)`;
}

const SIXTEEN_STRIP_STORAGE_KEY = "mashedup.sixteenLaneStrip";
const FX_RACK_OPEN_STORAGE_KEY = "mashedup.fxRackOpen";
const FX_VISIBLE_SLOTS_STORAGE_KEY = "mashedup.fxVisibleSlots.v2";

function readInitialVisibleFxSlots(): number[] {
  try {
    const raw = window.localStorage.getItem(FX_VISIBLE_SLOTS_STORAGE_KEY);
    if (raw) {
      const parsed = JSON.parse(raw);
      if (Array.isArray(parsed)) {
        return parsed
          .filter((n): n is number => typeof n === "number" && n >= 0 && n <= 2)
          .filter((n, idx, arr) => arr.indexOf(n) === idx);
      }
    }
  } catch {
    // Ignore storage errors
  }
  return [0, 1];
}

function readInitialFxRackOpen(): boolean {
  try {
    const raw = window.localStorage.getItem(FX_RACK_OPEN_STORAGE_KEY);
    if (raw === "false") return false;
    if (raw === "true") return true;
  } catch {
    // Ignore storage errors
  }
  return true;
}

function readInitialSixteenStrip(): boolean {
  try {
    const raw = window.localStorage.getItem(SIXTEEN_STRIP_STORAGE_KEY);
    if (raw === "true") return true;
    if (raw === "false") return false;
  } catch {
    // Ignore storage errors
  }
  return false; // Default to 2×8 grid when expanded to 16 lanes
}

interface PerformanceViewProps {
  isActive?: boolean;
  lanes: LaneSnapshot[];
  fxUnits: FxUnitSnapshot[];
  f1Units: KontrolF1UnitState[];
  onHardwareChanged?: (hw: HardwareStatusDto) => void;
  visibleLaneCount: VisibleLaneCount;
  onChangeVisibleLaneCount: (count: VisibleLaneCount) => void;
  masterBpm: number;
  masterCamelot: string;
  cuePreviewLoopId: string | null;
  trackArtworkById?: ReadonlyMap<string, string | null>;
  sets: MashupSetDto[];
  activeSetId: string | null;
  onActiveSetChange: (id: string | null) => void;
  samplePacks?: SamplePackDto[];
  dismissPickerSeq?: number;
  onSetsChanged: () => void;
  onRefreshLibrary?: () => void;
  onEditSample?: (laneIdx: number, slot: SlotSnapshot) => void;
  onCreateMidiCard?: (target: SlotPickerTarget) => void;
  onEditMidiCard?: (laneIdx: number, slot: SlotSnapshot) => void;
  onOpenMidiClipEditor?: (clipId: string, target?: SlotPickerTarget | null) => void;
  onOpenPrep: (trackId: string) => void;
  onPrepareSongForSlot: (filePath: string, target: SlotPickerTarget) => void;
  onEnsurePerformanceView?: () => void;
  onNotify: (msg: string) => void;
}

const INITIAL_BLOCK_PAGES: [BlockPageState, BlockPageState, BlockPageState, BlockPageState] = [
  { page: 0, direction: "down", revision: 0 },
  { page: 0, direction: "down", revision: 0 },
  { page: 0, direction: "down", revision: 0 },
  { page: 0, direction: "down", revision: 0 },
];

export const PerformanceView: React.FC<PerformanceViewProps> = React.memo(
  ({
    isActive = true,
    lanes,
    fxUnits,
    f1Units,
    onHardwareChanged,
    visibleLaneCount,
    onChangeVisibleLaneCount,
    masterBpm,
    masterCamelot,
    cuePreviewLoopId,
    trackArtworkById,
    sets,
    activeSetId,
    onActiveSetChange,
    samplePacks,
    dismissPickerSeq = 0,
    onSetsChanged,
    onRefreshLibrary,
    onEditSample,
    onCreateMidiCard,
    onEditMidiCard,
    onOpenMidiClipEditor,
    onOpenPrep,
    onPrepareSongForSlot,
    onEnsurePerformanceView,
    onNotify,
  }) => {
    const [stripMode, setStripMode] = useState<boolean>(readInitialSixteenStrip);
    const [fxRackOpen, setFxRackOpen] = useState<boolean>(readInitialFxRackOpen);
    const [visibleFxSlots, setVisibleFxSlots] = useState<number[]>(readInitialVisibleFxSlots);
    const [pickerTarget, setPickerTarget] = useState<SlotPickerTarget | null>(null);
    const [f1BrowseSerial, setF1BrowseSerial] = useState<string | null>(null);
    const [f1BrowseSlot, setF1BrowseSlot] = useState<SlotPickerTarget | null>(null);
    const [selectedSlot, setSelectedSlot] = useState<SlotPickerTarget | null>(null);
    const [keyboardConfig, setKeyboardConfig] = useState<KeyboardMappingConfig>(
      readKeyboardMappingConfig
    );
    const [learningPad, setLearningPad] = useState<{ lane: number; rowInPage: number } | null>(
      null
    );
    const [pressedPads, setPressedPads] = useState<ReadonlySet<string>>(() => new Set());

    const layout: LaneLayoutVariant =
      visibleLaneCount <= 8 ? "single-row" : stripMode ? "strip" : "multi-row";
    const layoutRef = useRef(layout);
    layoutRef.current = layout;

    const sampleKeyMap = useMemo(
      () =>
        buildSampleKeyMap(
          visibleLaneCount,
          layout,
          keyboardConfig.mode,
          keyboardConfig.customBindings
        ),
      [visibleLaneCount, layout, keyboardConfig.mode, keyboardConfig.customBindings]
    );

    const [superknobs, setSuperknobs] = useState<SuperknobPreset[]>([]);
    const [superknobStudio, setSuperknobStudio] = useState<SuperknobStudioTarget | null>(null);

    useEffect(() => {
      if (!isTauri()) return;
      let cancelled = false;
      api
        .listSuperknobs()
        .then((list) => {
          if (!cancelled) setSuperknobs(list);
        })
        .catch(() => {});
      return () => {
        cancelled = true;
      };
    }, []);

    const handleOpenSuperknobStudio = useCallback((laneIdx: number, presetId?: string) => {
      setSuperknobStudio({ laneIdx, presetId });
    }, []);

    const updateKeyboardConfig = useCallback(
      (updater: (prev: KeyboardMappingConfig) => KeyboardMappingConfig) => {
        setKeyboardConfig((prev) => {
          const next = updater(prev);
          saveKeyboardMappingConfig(next);
          return next;
        });
      },
      []
    );

    const handleSetKeyboardEnabled = useCallback(
      (enabled: boolean) => {
        updateKeyboardConfig((prev) => ({ ...prev, enabled }));
        if (!enabled) {
          setLearningPad(null);
          setPressedPads(new Set());
        }
      },
      [updateKeyboardConfig]
    );

    const handleSetShowKeyBadges = useCallback(
      (showBadges: boolean) => {
        updateKeyboardConfig((prev) => ({ ...prev, showBadges }));
      },
      [updateKeyboardConfig]
    );

    const handleSetKeyboardMode = useCallback(
      (mode: KeyboardMappingMode) => {
        updateKeyboardConfig((prev) => ({ ...prev, mode }));
      },
      [updateKeyboardConfig]
    );

    const handleResetCustomKeys = useCallback(() => {
      updateKeyboardConfig((prev) => ({ ...prev, customBindings: {} }));
      onNotifyRef.current("Reset keyboard sample mapping to default");
    }, [updateKeyboardConfig]);

    const handleStartKeyLearn = useCallback(
      (lane: number, rowInPage: number) => {
        if (!keyboardConfig.enabled) {
          updateKeyboardConfig((prev) => ({ ...prev, enabled: true }));
        }
        selectedSlotRef.current = null;
        setSelectedSlot(null);
        setLearningPad({ lane, rowInPage });
      },
      [keyboardConfig.enabled, updateKeyboardConfig]
    );

    const handleClearCustomKey = useCallback(
      (lane: number, rowInPage: number) => {
        const key = padCoordKey(lane, rowInPage);
        updateKeyboardConfig((prev) => {
          if (!(key in prev.customBindings)) return prev;
          const nextCustom = { ...prev.customBindings };
          delete nextCustom[key];
          return { ...prev, customBindings: nextCustom };
        });
      },
      [updateKeyboardConfig]
    );

    useEffect(() => {
      if (dismissPickerSeq === 0) return;
      pickerTargetRef.current = null;
      setPickerTarget(null);
    }, [dismissPickerSeq]);

    useEffect(() => {
      if (!isActive) {
        if (pickerTargetRef.current !== null) {
          pickerTargetRef.current = null;
          setPickerTarget(null);
        }
        if (selectedSlotRef.current !== null) {
          selectedSlotRef.current = null;
          setSelectedSlot(null);
        }
        setLearningPad(null);
      }
    }, [isActive]);

    const [activeDrag, setActiveDrag] = useState<ActiveSlotDrag | null>(null);
    const [blockPages, setBlockPages] =
      useState<[BlockPageState, BlockPageState, BlockPageState, BlockPageState]>(
        INITIAL_BLOCK_PAGES
      );

    const lanesRef = useRef(lanes);
    lanesRef.current = lanes;
    const blockPagesRef = useRef(blockPages);
    blockPagesRef.current = blockPages;
    const f1UnitsRef = useRef(f1Units);
    f1UnitsRef.current = f1Units;
    const visibleLaneCountRef = useRef(visibleLaneCount);
    visibleLaneCountRef.current = visibleLaneCount;
    const onChangeVisibleLaneCountRef = useRef(onChangeVisibleLaneCount);
    onChangeVisibleLaneCountRef.current = onChangeVisibleLaneCount;
    const onEnsurePerformanceViewRef = useRef(onEnsurePerformanceView);
    onEnsurePerformanceViewRef.current = onEnsurePerformanceView;
    const onHardwareChangedRef = useRef(onHardwareChanged);
    onHardwareChangedRef.current = onHardwareChanged;
    const onNotifyRef = useRef(onNotify);
    onNotifyRef.current = onNotify;
    const pickerTargetRef = useRef(pickerTarget);
    pickerTargetRef.current = pickerTarget;
    const f1BrowseSerialRef = useRef(f1BrowseSerial);
    f1BrowseSerialRef.current = f1BrowseSerial;
    const f1BrowseSlotRef = useRef(f1BrowseSlot);
    f1BrowseSlotRef.current = f1BrowseSlot;
    const selectedSlotRef = useRef(selectedSlot);
    selectedSlotRef.current = selectedSlot;
    const pickerBrowseHandleRef = useRef<F1BrowseModalHandle | null>(null);
    const prevF1MapRef = useRef<Map<string, { blockIdx: number; bank: SlotPage }>>(new Map());
    const dragPageHoverRef = useRef<{ key: string; timer: number } | null>(null);
    const pendingBrowseStemRef = useRef<{
      slotKey: string;
      beforeKey: string;
      stems: StemType[];
      inflight: number;
      expectedUntil: number;
    } | null>(null);
    const browseStemQueueRef = useRef<Promise<unknown>>(Promise.resolve());

    const clearSelectedSlot = useCallback(() => {
      selectedSlotRef.current = null;
      setSelectedSlot(null);
    }, []);

    // Escape keyboard slot selection whenever another sample is started/queued externally (e.g. Kontrol F1 / MIDI)
    const prevLanePlaybackRef = useRef<{ active: number | null; queued: number | null }[]>([]);
    useEffect(() => {
      const prev = prevLanePlaybackRef.current;
      const sel = selectedSlotRef.current;
      let anotherSampleStarted = false;

      if (sel && prev.length > 0) {
        for (let laneIdx = 0; laneIdx < lanes.length; laneIdx++) {
          const curLane = lanes[laneIdx];
          const prevLane = prev[laneIdx];
          if (!curLane || !prevLane) continue;
          const nextActive = curLane.active_slot;
          const nextQueued = curLane.queued_slot;
          const newlyStarted =
            nextActive !== null &&
            nextActive !== prevLane.active &&
            nextActive !== prevLane.queued;
          const newlyQueued = nextQueued !== null && nextQueued !== prevLane.queued;

          if (newlyStarted && (laneIdx !== sel.lane || nextActive !== sel.slot)) {
            anotherSampleStarted = true;
            break;
          }
          if (newlyQueued && (laneIdx !== sel.lane || nextQueued !== sel.slot)) {
            anotherSampleStarted = true;
            break;
          }
        }
      }

      prevLanePlaybackRef.current = lanes.map((l) => ({
        active: l.active_slot,
        queued: l.queued_slot,
      }));

      if (anotherSampleStarted) {
        clearSelectedSlot();
      }
    }, [lanes, clearSelectedSlot]);

    // Keep keyboard-selected slot aligned when pages flip or visible lane count changes
    useEffect(() => {
      setSelectedSlot((prev) => {
        if (!prev) return null;
        const synced = syncSelectedSlotToVisibleGrid(prev, visibleLaneCount, blockPages);
        selectedSlotRef.current = synced;
        return synced;
      });
    }, [visibleLaneCount, blockPages]);

    const applySlotStemAction = useCallback(
      (
        target: SlotPickerTarget,
        action: StemShortcutAction,
        opts?: { notifyUnavailable?: boolean }
      ) => {
        const slotSnap = lanesRef.current[target.lane]?.slots.find(
          (s) => s.slot_order === target.slot
        );
        if (!slotSnap || slotSnap.state === "empty") return;

        const primaryStem: StemType = normalizeStemType(slotSnap.stem_type ?? "drums");
        const baseActive = canonicalizeActiveStems(primaryStem, slotSnap.active_stems);
        const availableStems =
          slotSnap.available_stems && slotSnap.available_stems.length > 0
            ? STEM_TYPES.filter(
                (st) =>
                  slotSnap.available_stems!.some((a) => normalizeStemType(a) === st) ||
                  baseActive.includes(st)
              )
            : baseActive;

        const slotKey = `${target.lane}:${target.slot}:${slotSnap.loop_id ?? ""}`;
        const prevPending = pendingBrowseStemRef.current;
        const usePending =
          prevPending !== null &&
          prevPending.slotKey === slotKey &&
          (prevPending.inflight > 0 || Date.now() <= prevPending.expectedUntil);
        const currentStems = usePending ? prevPending.stems : baseActive;

        let next: StemType[];
        if (action.kind === "full_mix") {
          if (availableStems.length === 0) return;
          next = canonicalizeActiveStems(primaryStem, availableStems);
          if (next.join(",") === currentStems.join(",")) return;
        } else {
          const targetStem = normalizeStemType(action.stem);
          if (!availableStems.includes(targetStem)) {
            if (opts?.notifyUnavailable) {
              const stemLabel = STEM_META[targetStem].label;
              onNotifyRef.current(`${stemLabel} stem is not available on this sample`);
            }
            return;
          }
          if (action.kind === "solo") {
            next = [targetStem];
            if (next.join(",") === currentStems.join(",")) return;
          } else {
            const isOn = currentStems.includes(targetStem);
            if (isOn) {
              if (currentStems.length <= 1) {
                onNotifyRef.current("Keep at least one stem lane active");
                return;
              }
              next = currentStems.filter((s) => s !== targetStem);
            } else {
              next = canonicalizeActiveStems(primaryStem, [...currentStems, targetStem]);
            }
          }
        }

        const beforeKey = usePending ? prevPending.beforeKey : baseActive.join(",");
        const nextInflight = (usePending ? prevPending.inflight : 0) + 1;
        pendingBrowseStemRef.current = {
          slotKey,
          beforeKey,
          stems: next,
          inflight: nextInflight,
          expectedUntil: 0,
        };

        const laneIdx = target.lane;
        const slotOrder = target.slot;
        browseStemQueueRef.current = browseStemQueueRef.current.then(async () => {
          try {
            await api.setSlotActiveStems(laneIdx, slotOrder, next);
            const cur = pendingBrowseStemRef.current;
            if (cur && cur.slotKey === slotKey) {
              cur.inflight = Math.max(0, cur.inflight - 1);
              if (cur.inflight === 0) {
                cur.expectedUntil = Date.now() + 300;
              }
            }
          } catch (err) {
            const cur = pendingBrowseStemRef.current;
            if (cur && cur.slotKey === slotKey) {
              cur.inflight = Math.max(0, cur.inflight - 1);
              if (cur.inflight === 0) {
                pendingBrowseStemRef.current = null;
              }
            }
            onNotifyRef.current(`Stem toggle failed: ${String(err)}`);
          }
        });
      },
      []
    );

    useEffect(() => {
      const pending = pendingBrowseStemRef.current;
      if (!pending || pending.inflight > 0) return;
      const [laneStr, slotStr] = pending.slotKey.split(":");
      const laneIdx = Number(laneStr);
      const slotIdx = Number(slotStr);
      const slotSnap = lanes[laneIdx]?.slots.find((s) => s.slot_order === slotIdx);
      const curKey =
        slotSnap && slotSnap.state !== "empty"
          ? canonicalizeActiveStems(slotSnap.stem_type ?? "drums", slotSnap.active_stems).join(",")
          : "";
      if (curKey !== pending.beforeKey || Date.now() > pending.expectedUntil) {
        pendingBrowseStemRef.current = null;
      }
    }, [lanes]);

    const clearDragPageHover = useCallback(() => {
      if (dragPageHoverRef.current) {
        window.clearTimeout(dragPageHoverRef.current.timer);
        dragPageHoverRef.current = null;
      }
    }, []);

    // Sync Kontrol F1 hardware bank changes -> visible page of that F1's focused 4-lane block
    useEffect(() => {
      const prevMap = prevF1MapRef.current;
      const nextMap = new Map<string, { blockIdx: number; bank: SlotPage }>();
      const updates: { blockIdx: number; page: SlotPage }[] = [];

      for (const u of f1Units) {
        const blockIdx = ((u.pair === "L1_4" ? 0 : 4) + (u.secondary_active ? 8 : 0)) / 4;
        const bank: SlotPage = u.bank === 1 ? 1 : 0;
        nextMap.set(u.serial, { blockIdx, bank });
        const prev = prevMap.get(u.serial);
        if (!prev || prev.bank !== bank || prev.blockIdx !== blockIdx) {
          updates.push({ blockIdx, page: bank });
        }
        if (
          prev &&
          prev.blockIdx !== blockIdx &&
          u.serial === f1BrowseSerialRef.current &&
          pickerTargetRef.current === null
        ) {
          const laneOffset = blockIdx * 4;
          if (laneOffset + 4 > visibleLaneCountRef.current) {
            const expanded = roundUpVisibleLaneCount(laneOffset + 4);
            visibleLaneCountRef.current = expanded;
            onChangeVisibleLaneCountRef.current(expanded);
          }
          const nextSlot: SlotPickerTarget = {
            lane: laneOffset,
            slot: bank * SLOTS_PER_PAGE,
          };
          f1BrowseSlotRef.current = nextSlot;
          setF1BrowseSlot(nextSlot);
          if (isTauri()) {
            api
              .setF1BrowseState({
                serial: u.serial,
                cursorLane: nextSlot.lane,
                cursorSlot: nextSlot.slot,
              })
              .catch(() => {});
          }
        }
      }
      prevF1MapRef.current = nextMap;

      if (updates.length === 0) return;
      setBlockPages((prev) => {
        let changed = false;
        const next = [...prev] as [
          BlockPageState,
          BlockPageState,
          BlockPageState,
          BlockPageState,
        ];
        for (const { blockIdx, page } of updates) {
          const cur = next[blockIdx];
          if (cur && cur.page !== page) {
            next[blockIdx] = {
              page,
              direction: page > cur.page ? "down" : "up",
              revision: cur.revision + 1,
            };
            changed = true;
          }
        }
        return changed ? next : prev;
      });
    }, [f1Units]);

    const handleSetBlockPage = useCallback((blockIdx: number, nextPage: SlotPage) => {
      if (blockIdx < 0 || blockIdx > 3) return;
      setBlockPages((prev) => {
        const cur = prev[blockIdx];
        if (!cur || cur.page === nextPage) return prev;
        const next = [...prev] as [
          BlockPageState,
          BlockPageState,
          BlockPageState,
          BlockPageState,
        ];
        next[blockIdx] = {
          page: nextPage,
          direction: nextPage > cur.page ? "down" : "up",
          revision: cur.revision + 1,
        };
        return next;
      });
      if (isTauri() && f1UnitsRef.current.length > 0) {
        api
          .setF1Bank(nextPage, blockIdx)
          .then((hw) => onHardwareChangedRef.current?.(hw))
          .catch(() => {});
      }
    }, []);

    const handleSetBlockPageRef = useRef(handleSetBlockPage);
    handleSetBlockPageRef.current = handleSetBlockPage;

    const exitF1BrowseMode = useCallback(() => {
      pickerTargetRef.current = null;
      f1BrowseSerialRef.current = null;
      f1BrowseSlotRef.current = null;
      setPickerTarget(null);
      setF1BrowseSerial(null);
      setF1BrowseSlot(null);
      if (isTauri()) {
        api
          .setF1BrowseState({ browseMode: false, clearCursor: true })
          .then((hw) => onHardwareChangedRef.current?.(hw))
          .catch(() => {});
      }
    }, []);

    // Listen to Kontrol F1 Browse Mode events (Browse button toggle, Browse knob turn & push)
    useEffect(() => {
      if (!isTauri()) return;
      const unlistenPromise = api.onF1Browse((ev) => {
        if (ev.kind === "mode_toggled") {
          if (ev.active) {
            onEnsurePerformanceViewRef.current?.();
            const neededLanes = ev.lane_offset + 4;
            let effectiveVisible = visibleLaneCountRef.current;
            if (neededLanes > effectiveVisible) {
              effectiveVisible = roundUpVisibleLaneCount(neededLanes);
              visibleLaneCountRef.current = effectiveVisible;
              onChangeVisibleLaneCountRef.current(effectiveVisible);
            }
            const page: SlotPage = ev.bank === 1 ? 1 : 0;
            const blockIdx = Math.floor(ev.lane_offset / 4);
            const initialSlot: SlotPickerTarget = {
              lane: ev.lane_offset,
              slot: page * SLOTS_PER_PAGE,
            };
            f1BrowseSerialRef.current = ev.serial;
            f1BrowseSlotRef.current = initialSlot;
            setF1BrowseSerial(ev.serial);
            setF1BrowseSlot(initialSlot);
            handleSetBlockPageRef.current(blockIdx, page);
            api
              .setF1BrowseState({
                serial: ev.serial,
                cursorLane: initialSlot.lane,
                cursorSlot: initialSlot.slot,
              })
              .catch(() => {});
          } else if (f1BrowseSerialRef.current === ev.serial || f1BrowseSerialRef.current === null) {
            pickerTargetRef.current = null;
            f1BrowseSerialRef.current = null;
            f1BrowseSlotRef.current = null;
            setPickerTarget(null);
            setF1BrowseSerial(null);
            setF1BrowseSlot(null);
          }
          return;
        }

        if (ev.kind === "encoder_turn") {
          if (pickerTargetRef.current !== null) {
            pickerBrowseHandleRef.current?.handleEncoderTurn(ev.delta);
            return;
          }
          const unit = f1UnitsRef.current.find((u) => u.serial === ev.serial);
          const laneOffset =
            typeof ev.lane_offset === "number"
              ? ev.lane_offset
              : unit
                ? getF1ActiveLaneOffset(unit)
                : Math.floor((f1BrowseSlotRef.current?.lane ?? 0) / 4) * 4;
          const neededLanes = laneOffset + 4;
          if (neededLanes > visibleLaneCountRef.current) {
            const expanded = roundUpVisibleLaneCount(neededLanes);
            visibleLaneCountRef.current = expanded;
            onChangeVisibleLaneCountRef.current(expanded);
          }
          const nextSlot = stepF1BlockBrowseSlot(
            f1BrowseSlotRef.current,
            ev.delta,
            laneOffset
          );
          f1BrowseSerialRef.current = ev.serial;
          f1BrowseSlotRef.current = nextSlot;
          setF1BrowseSerial(ev.serial);
          setF1BrowseSlot(nextSlot);
          const targetBlock = Math.floor(nextSlot.lane / 4);
          const targetPage: SlotPage = nextSlot.slot >= SLOTS_PER_PAGE ? 1 : 0;
          if (blockPagesRef.current[targetBlock]?.page !== targetPage) {
            handleSetBlockPageRef.current(targetBlock, targetPage);
          }
          api
            .setF1BrowseState({
              serial: ev.serial,
              cursorLane: nextSlot.lane,
              cursorSlot: nextSlot.slot,
            })
            .catch(() => {});
          return;
        }

        if (ev.kind === "encoder_push") {
          if (pickerTargetRef.current !== null) {
            pickerBrowseHandleRef.current?.handleEncoderPush(ev.shift);
            return;
          }
          if (ev.shift) {
            exitF1BrowseMode();
            return;
          }
          const target = f1BrowseSlotRef.current;
          if (target) {
            pickerTargetRef.current = target;
            setPickerTarget(target);
          }
          return;
        }

        if (ev.kind === "stem_toggle" || ev.kind === "full_mix") {
          if (pickerTargetRef.current !== null) return;
          const target = f1BrowseSlotRef.current;
          if (!target) return;
          applySlotStemAction(
            target,
            ev.kind === "full_mix"
              ? { kind: "full_mix" }
              : { kind: "toggle", stem: normalizeStemType(ev.stem) }
          );
        }
      });

      return () => {
        unlistenPromise.then((u) => u()).catch(() => {});
      };
    }, [exitF1BrowseMode, applySlotStemAction]);

    // Keep browse cursor inside the driving Kontrol F1's active 4-lane block (and visible lanes)
    useEffect(() => {
      if (!f1BrowseSerial || !f1BrowseSlot) return;
      const unit = f1Units.find((u) => u.serial === f1BrowseSerial);
      if (!unit) return;
      const laneOffset = getF1ActiveLaneOffset(unit);
      if (f1BrowseSlot.lane < laneOffset || f1BrowseSlot.lane >= laneOffset + 4) {
        if (pickerTarget !== null) return;
        if (laneOffset + 4 > visibleLaneCountRef.current) {
          const expanded = roundUpVisibleLaneCount(laneOffset + 4);
          visibleLaneCountRef.current = expanded;
          onChangeVisibleLaneCountRef.current(expanded);
        }
        const nextSlot: SlotPickerTarget = {
          lane: laneOffset,
          slot: (unit.bank === 1 ? 1 : 0) * SLOTS_PER_PAGE,
        };
        f1BrowseSlotRef.current = nextSlot;
        setF1BrowseSlot(nextSlot);
        if (isTauri()) {
          api
            .setF1BrowseState({
              serial: f1BrowseSerial,
              cursorLane: nextSlot.lane,
              cursorSlot: nextSlot.slot,
            })
            .catch(() => {});
        }
        return;
      }
      if (f1BrowseSlot.lane >= visibleLaneCount) {
        exitF1BrowseMode();
      }
    }, [f1BrowseSerial, f1BrowseSlot, f1Units, pickerTarget, visibleLaneCount, exitF1BrowseMode]);

    // Clear Browse Mode if the driving Kontrol F1 unit is disconnected
    useEffect(() => {
      if (!f1BrowseSerial) return;
      const unitStillPresent = f1Units.some((u) => u.serial === f1BrowseSerial);
      if (!unitStillPresent) {
        pickerTargetRef.current = null;
        f1BrowseSerialRef.current = null;
        f1BrowseSlotRef.current = null;
        setPickerTarget(null);
        setF1BrowseSerial(null);
        setF1BrowseSlot(null);
      }
    }, [f1BrowseSerial, f1Units]);

    const handleSetAllPages = useCallback((nextPage: SlotPage) => {
      setBlockPages((prev) => {
        let changed = false;
        const next = prev.map((cur) => {
          if (cur.page === nextPage) return cur;
          changed = true;
          return {
            page: nextPage,
            direction: nextPage > cur.page ? "down" : "up",
            revision: cur.revision + 1,
          };
        }) as [BlockPageState, BlockPageState, BlockPageState, BlockPageState];
        return changed ? next : prev;
      });
      if (isTauri() && f1UnitsRef.current.length > 0) {
        api
          .setF1Bank(nextPage, null)
          .then((hw) => onHardwareChangedRef.current?.(hw))
          .catch(() => {});
      }
    }, []);

    const isActiveRef = useRef(isActive);
    isActiveRef.current = isActive;

    // Quick keyboard page navigation (PageUp -> Page 1, PageDown -> Page 2)
    useEffect(() => {
      if (!isActive) return;
      const onKeyDown = (e: KeyboardEvent) => {
        if (e.key !== "PageUp" && e.key !== "PageDown") return;
        if (e.metaKey || e.ctrlKey || e.altKey) return;
        if (isTextEntryTarget(e.target)) return;
        if (pickerTarget || learningPadRef.current !== null || hasOpenOverlay()) return;
        e.preventDefault();
        handleSetAllPages(e.key === "PageDown" ? 1 : 0);
      };
      window.addEventListener("keydown", onKeyDown);
      return () => window.removeEventListener("keydown", onKeyDown);
    }, [isActive, handleSetAllPages, pickerTarget]);

    const sampleKeyMapRef = useRef(sampleKeyMap);
    sampleKeyMapRef.current = sampleKeyMap;
    const keyboardEnabledRef = useRef(keyboardConfig.enabled);
    keyboardEnabledRef.current = keyboardConfig.enabled;
    const learningPadRef = useRef(learningPad);
    learningPadRef.current = learningPad;

    // Key-learn capture mode (intercepts next bindable key for the targeted pad)
    useEffect(() => {
      if (!isActive || !learningPad) return;
      const onLearnKeyDown = (e: KeyboardEvent) => {
        if (!isActiveRef.current) return;
        if (e.key === "Escape") {
          if (hasOpenOverlay()) return;
          e.preventDefault();
          e.stopPropagation();
          setLearningPad(null);
          return;
        }
        if (isTextEntryTarget(e.target) || hasOpenOverlay()) return;
        if (e.metaKey || e.ctrlKey || e.altKey) return;
        if (e.key === "Backspace" || e.key === "Delete") {
          e.preventDefault();
          e.stopPropagation();
          const padKey = padCoordKey(learningPad.lane, learningPad.rowInPage);
          updateKeyboardConfig((prev) => ({
            ...prev,
            customBindings: { ...prev.customBindings, [padKey]: null },
          }));
          setLearningPad(null);
          onNotifyRef.current(
            `Unbound keyboard key for Lane ${learningPad.lane + 1} · Row ${learningPad.rowInPage + 1}`
          );
          return;
        }
        if (!isBindableKeyCode(e.code)) return;
        e.preventDefault();
        e.stopPropagation();
        const padKey = padCoordKey(learningPad.lane, learningPad.rowInPage);
        const code = e.code;
        const label = formatKeyCodeLabel(code);
        updateKeyboardConfig((prev) => {
          const nextCustom: Record<string, string | null> = { ...prev.customBindings };
          // Clear any other custom entry that previously claimed this code
          for (const [k, v] of Object.entries(nextCustom)) {
            if (k !== padKey && v === code) {
              delete nextCustom[k];
            }
          }
          nextCustom[padKey] = code;
          return { ...prev, customBindings: nextCustom };
        });
        setLearningPad(null);
        const blockIdx = Math.floor(learningPad.lane / 4);
        const activePage = blockPagesRef.current[blockIdx]?.page ?? 0;
        const slotNum = getBlockSlotNumber(
          learningPad.lane,
          activePage * SLOTS_PER_PAGE + learningPad.rowInPage
        );
        onNotifyRef.current(
          `Mapped Lane ${learningPad.lane + 1} · #${slotNum} to key [${label}]`
        );
      };
      window.addEventListener("keydown", onLearnKeyDown, true);
      return () => window.removeEventListener("keydown", onLearnKeyDown, true);
    }, [isActive, learningPad, updateKeyboardConfig]);

    // Spacebar -> Start/Toggle selected sample when a slot is selected; otherwise Stop All Samples
    useEffect(() => {
      if (!isActive) return;
      let spaceHandled = false;
      let spacePressedPadKey: string | null = null;

      const releaseSpacePressedPad = () => {
        if (!spacePressedPadKey) return;
        const padKey = spacePressedPadKey;
        spacePressedPadKey = null;
        setPressedPads((prev) => {
          if (!prev.has(padKey)) return prev;
          const next = new Set(prev);
          next.delete(padKey);
          return next;
        });
      };

      const shouldHandleSpace = (target: EventTarget | null): boolean => {
        if (!isActiveRef.current) return false;
        if (isTextEntryTarget(target)) return false;
        if (pickerTargetRef.current !== null || learningPadRef.current !== null) {
          return false;
        }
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
        if (e.repeat) return;

        const sel = selectedSlotRef.current;
        if (sel) {
          const slotSnap = lanesRef.current[sel.lane]?.slots.find(
            (s) => s.slot_order === sel.slot
          );
          if (!slotSnap || slotSnap.state === "empty") {
            pickerTargetRef.current = sel;
            setPickerTarget(sel);
            return;
          }
          api.toggleSlot(sel.lane, sel.slot, e.shiftKey);
          const padKey = padCoordKey(sel.lane, sel.slot % SLOTS_PER_PAGE);
          spacePressedPadKey = padKey;
          setPressedPads((prev) => {
            if (prev.has(padKey)) return prev;
            const next = new Set(prev);
            next.add(padKey);
            return next;
          });
          return;
        }

        api.stopAll();
      };

      const onSpaceKeyUp = (e: KeyboardEvent) => {
        if (e.code !== "Space" || !spaceHandled) return;
        spaceHandled = false;
        releaseSpacePressedPad();
        e.preventDefault();
        e.stopPropagation();
      };

      const onBlur = () => {
        spaceHandled = false;
        releaseSpacePressedPad();
      };

      window.addEventListener("keydown", onSpaceKeyDown, true);
      window.addEventListener("keyup", onSpaceKeyUp, true);
      window.addEventListener("blur", onBlur);
      return () => {
        window.removeEventListener("keydown", onSpaceKeyDown, true);
        window.removeEventListener("keyup", onSpaceKeyUp, true);
        window.removeEventListener("blur", onBlur);
        releaseSpacePressedPad();
      };
    }, [isActive]);

    // Keyboard slot selection (Arrow keys select/move, 1-4 / D-I-V toggle stems, Enter loads/toggles, Esc deselects)
    useEffect(() => {
      if (!isActive) return;

      const isSelectionKeyboardBlocked = (target: EventTarget | null): boolean => {
        if (!isActiveRef.current) return true;
        if (isTextEntryTarget(target)) return true;
        if (pickerTargetRef.current !== null || learningPadRef.current !== null) {
          return true;
        }
        if (activeDragRef.current !== null) return true;
        if (hasOpenOverlay()) return true;
        return false;
      };

      const onKeyDown = (e: KeyboardEvent) => {
        if (isSelectionKeyboardBlocked(e.target)) return;

        // Arrow keys -> select / move across visible slots
        const dir = parseArrowDirection(e.key);
        if (dir) {
          if (e.metaKey || e.ctrlKey || e.altKey) return;
          e.preventDefault();
          e.stopPropagation();
          if (
            document.activeElement instanceof HTMLElement &&
            !isTextEntryTarget(document.activeElement)
          ) {
            document.activeElement.blur();
          }
          const next = stepSelectedSlot(
            selectedSlotRef.current,
            dir,
            visibleLaneCountRef.current,
            layoutRef.current,
            blockPagesRef.current
          );
          selectedSlotRef.current = next;
          setSelectedSlot(next);
          return;
        }

        const sel = selectedSlotRef.current;
        if (!sel) return;

        // Esc -> deselect the selected slot
        if (e.key === "Escape") {
          e.preventDefault();
          e.stopPropagation();
          clearSelectedSlot();
          return;
        }

        // Enter -> open Sample Picker on empty slot, or toggle play on loaded slot
        if (e.key === "Enter" && !e.metaKey && !e.ctrlKey && !e.altKey) {
          e.preventDefault();
          e.stopPropagation();
          if (e.repeat) return;
          const slotSnap = lanesRef.current[sel.lane]?.slots.find(
            (s) => s.slot_order === sel.slot
          );
          if (!slotSnap || slotSnap.state === "empty") {
            pickerTargetRef.current = sel;
            setPickerTarget(sel);
          } else {
            api.toggleSlot(sel.lane, sel.slot, e.shiftKey);
          }
          return;
        }

        // Backspace / Delete -> remove the selected sample from the deck (with Undo toast)
        if (
          (e.key === "Backspace" || e.key === "Delete") &&
          !e.metaKey &&
          !e.ctrlKey &&
          !e.altKey
        ) {
          e.preventDefault();
          e.stopPropagation();
          if (e.repeat) return;
          const slotSnap = lanesRef.current[sel.lane]?.slots.find(
            (s) => s.slot_order === sel.slot
          );
          if (!slotSnap || slotSnap.state === "empty") return;
          const laneIdx = sel.lane;
          const slotOrder = sel.slot;
          const sampleLabel = slotSnap.label
            ? stripTrailingBarTag(slotSnap.label)
            : slotSnap.track_title?.trim() || "Sample";
          const locLabel = `Lane ${laneIdx + 1} · #${getBlockSlotNumber(laneIdx, slotOrder)}`;
          const restoreLoopId = slotSnap.loop_id;
          const restoreMidiClipId = slotSnap.slot_kind === "midi" ? slotSnap.midi_clip_id : null;
          api
            .clearSlot(laneIdx, slotOrder)
            .then(() => {
              toast(`Removed “${sampleLabel}” from ${locLabel}`, {
                action:
                  restoreMidiClipId || restoreLoopId
                    ? {
                        label: "Undo",
                        onClick: () => {
                          const restorePromise = restoreMidiClipId
                            ? api.loadMidiClipToSlot(laneIdx, slotOrder, restoreMidiClipId)
                            : api.loadSampleToSlot(laneIdx, slotOrder, restoreLoopId!);
                          restorePromise.catch((err) =>
                            onNotifyRef.current(`Failed to restore slot: ${String(err)}`)
                          );
                        },
                      }
                    : undefined,
              });
            })
            .catch((err) => {
              onNotifyRef.current(`Failed to clear slot: ${String(err)}`);
            });
          return;
        }

        // 1/2/3/4 (or Numpad 1-4) and D/I/V -> toggle/solo stem lanes on the selected sample
        const stemAction = resolveStemShortcutAction(e);
        if (stemAction) {
          e.preventDefault();
          e.stopPropagation();
          if (e.repeat) return;
          applySlotStemAction(sel, stemAction, { notifyUnavailable: true });
        }
      };

      window.addEventListener("keydown", onKeyDown, true);
      return () => window.removeEventListener("keydown", onKeyDown, true);
    }, [isActive, applySlotStemAction, clearSelectedSlot]);

    // Global keyboard sample triggers (QWERTYUIOP... mapped to visible pads on active page)
    useEffect(() => {
      if (!isActive || !keyboardConfig.enabled) return;

      const pressedCodeToPad = new Map<string, string>();

      const isTypingOrModalActive = (target: EventTarget | null): boolean => {
        if (!isActiveRef.current) return true;
        if (isTextEntryTarget(target)) return true;
        if (pickerTargetRef.current !== null || learningPadRef.current !== null) {
          return true;
        }
        if (hasOpenOverlay()) return true;
        return false;
      };

      const onKeyDown = (e: KeyboardEvent) => {
        if (!keyboardEnabledRef.current) return;
        if (e.repeat || e.metaKey || e.ctrlKey || e.altKey) return;
        if (isTypingOrModalActive(e.target)) return;
        if (selectedSlotRef.current !== null && resolveStemShortcutAction(e) !== null) return;

        const binding = sampleKeyMapRef.current.byCode.get(e.code);
        if (!binding) return;

        const blockIdx = Math.floor(binding.lane / 4);
        const activePage = blockPagesRef.current[blockIdx]?.page ?? 0;
        const slotOrder = activePage * SLOTS_PER_PAGE + binding.rowInPage;
        const slotSnap = lanesRef.current[binding.lane]?.slots.find(
          (s) => s.slot_order === slotOrder
        );
        if (!slotSnap || slotSnap.state === "empty") return;

        e.preventDefault();
        const curSel = selectedSlotRef.current;
        if (curSel && (curSel.lane !== binding.lane || curSel.slot !== slotOrder)) {
          clearSelectedSlot();
        }
        api.toggleSlot(binding.lane, slotOrder, e.shiftKey);

        const padKey = padCoordKey(binding.lane, binding.rowInPage);
        if (!pressedCodeToPad.has(e.code)) {
          pressedCodeToPad.set(e.code, padKey);
          setPressedPads((prev) => {
            if (prev.has(padKey)) return prev;
            const next = new Set(prev);
            next.add(padKey);
            return next;
          });
        }
      };

      const onKeyUp = (e: KeyboardEvent) => {
        const padKey = pressedCodeToPad.get(e.code);
        if (!padKey) return;
        pressedCodeToPad.delete(e.code);
        setPressedPads((prev) => {
          if (!prev.has(padKey)) return prev;
          const next = new Set(prev);
          next.delete(padKey);
          return next;
        });
      };

      const onBlur = () => {
        if (pressedCodeToPad.size === 0) return;
        pressedCodeToPad.clear();
        setPressedPads(new Set());
      };

      window.addEventListener("keydown", onKeyDown);
      window.addEventListener("keyup", onKeyUp);
      window.addEventListener("blur", onBlur);
      return () => {
        window.removeEventListener("keydown", onKeyDown);
        window.removeEventListener("keyup", onKeyUp);
        window.removeEventListener("blur", onBlur);
        pressedCodeToPad.clear();
        setPressedPads(new Set());
      };
    }, [isActive, keyboardConfig.enabled, clearSelectedSlot]);

    const pendingDragRef = useRef<{
      source: SlotDragSource;
      startX: number;
      startY: number;
      pointerId: number;
    } | null>(null);
    const activeDragRef = useRef<ActiveSlotDrag | null>(null);
    const ghostRef = useRef<HTMLDivElement | null>(null);
    const ghostPosRef = useRef<{ x: number; y: number }>({ x: 0, y: 0 });
    const cleanupListenersRef = useRef<(() => void) | null>(null);

    const stopSlotDrag = useCallback(
      (suppressNextClick: boolean) => {
        clearDragPageHover();
        cleanupListenersRef.current?.();
        cleanupListenersRef.current = null;
        pendingDragRef.current = null;
        const wasActive = activeDragRef.current !== null;
        activeDragRef.current = null;
        if (wasActive) {
          document.body.style.cursor = "";
          document.body.style.userSelect = "";
          setActiveDrag(null);
        }
        if (suppressNextClick && wasActive) {
          const blockClick = (ev: MouseEvent) => {
            ev.preventDefault();
            ev.stopPropagation();
          };
          window.addEventListener("click", blockClick, { capture: true, once: true });
          window.setTimeout(() => {
            window.removeEventListener("click", blockClick, { capture: true });
          }, 0);
        }
      },
      [clearDragPageHover]
    );

    useEffect(() => {
      return () => {
        stopSlotDrag(false);
      };
    }, [stopSlotDrag]);

    const handleSlotPointerDown = useCallback(
      (lane: number, slot: SlotSnapshot, e: React.PointerEvent) => {
        if (e.button !== 0 || slot.state === "empty") return;

        stopSlotDrag(false);
        const source: SlotDragSource = {
          lane,
          slot: slot.slot_order,
          snapshot: slot,
        };
        pendingDragRef.current = {
          source,
          startX: e.clientX,
          startY: e.clientY,
          pointerId: e.pointerId,
        };

        const handlePointerMove = (ev: PointerEvent) => {
          const pending = pendingDragRef.current;
          if (!pending || ev.pointerId !== pending.pointerId) return;

          if (!activeDragRef.current) {
            const dx = ev.clientX - pending.startX;
            const dy = ev.clientY - pending.startY;
            if (Math.hypot(dx, dy) < SLOT_DRAG_THRESHOLD_PX) return;

            ghostPosRef.current = { x: ev.clientX, y: ev.clientY };
            document.body.style.cursor = "grabbing";
            document.body.style.userSelect = "none";
            const initialTarget = hitTestSlotDragTarget(
              ev.clientX,
              ev.clientY,
              pending.source,
              lanesRef.current,
              blockPagesRef.current
            );
            const nextDrag: ActiveSlotDrag = {
              source: pending.source,
              target: initialTarget,
              isDelete: false,
            };
            activeDragRef.current = nextDrag;
            setActiveDrag(nextDrag);
            return;
          }

          ghostPosRef.current = { x: ev.clientX, y: ev.clientY };
          positionGhostElement(ghostRef.current, ev.clientX, ev.clientY);

          const overDelete = isPointerOverDeleteDropzone(ev.clientX, ev.clientY);
          if (overDelete) {
            clearDragPageHover();
            if (!activeDragRef.current.isDelete || activeDragRef.current.target !== null) {
              const updated: ActiveSlotDrag = {
                source: activeDragRef.current.source,
                target: null,
                isDelete: true,
              };
              activeDragRef.current = updated;
              setActiveDrag(updated);
            }
            return;
          }

          // Dwell-hover over a P1/P2 page control while dragging to flip pages automatically
          const elUnder = document.elementFromPoint(ev.clientX, ev.clientY);
          const pageSwitchEl = elUnder?.closest<HTMLElement>("[data-page-switch-target]");
          if (pageSwitchEl) {
            const targetKind = pageSwitchEl.dataset.pageSwitchTarget;
            const rawVal = Number(pageSwitchEl.dataset.pageValue);
            if (targetKind && (rawVal === 0 || rawVal === 1)) {
              const hoverKey = `${targetKind}:${rawVal}`;
              if (dragPageHoverRef.current?.key !== hoverKey) {
                clearDragPageHover();
                const timer = window.setTimeout(() => {
                  dragPageHoverRef.current = null;
                  if (targetKind === "all") {
                    handleSetAllPages(rawVal as SlotPage);
                  } else {
                    const blockIdx = Number(targetKind);
                    if (Number.isInteger(blockIdx) && blockIdx >= 0 && blockIdx <= 3) {
                      handleSetBlockPage(blockIdx, rawVal as SlotPage);
                    }
                  }
                }, 320);
                dragPageHoverRef.current = { key: hoverKey, timer };
              }
            }
          } else {
            clearDragPageHover();
          }

          const nextTarget = hitTestSlotDragTarget(
            ev.clientX,
            ev.clientY,
            pending.source,
            lanesRef.current,
            blockPagesRef.current
          );
          if (
            activeDragRef.current.isDelete ||
            !slotDragTargetEqual(activeDragRef.current.target, nextTarget)
          ) {
            const updated: ActiveSlotDrag = {
              source: activeDragRef.current.source,
              target: nextTarget,
              isDelete: false,
            };
            activeDragRef.current = updated;
            setActiveDrag(updated);
          }
        };

        const handlePointerUp = (ev: PointerEvent) => {
          const pending = pendingDragRef.current;
          if (!pending || ev.pointerId !== pending.pointerId) return;

          const active = activeDragRef.current;
          if (!active) {
            stopSlotDrag(false);
            return;
          }

          const droppedOnDelete = isPointerOverDeleteDropzone(ev.clientX, ev.clientY);
          const finalTarget = droppedOnDelete
            ? null
            : (hitTestSlotDragTarget(
                ev.clientX,
                ev.clientY,
                active.source,
                lanesRef.current,
                blockPagesRef.current
              ) ?? active.target);
          const src = active.source;
          stopSlotDrag(true);

          const sampleLabel = src.snapshot.label
            ? stripTrailingBarTag(src.snapshot.label)
            : "Sample";

          if (droppedOnDelete) {
            const srcLocLabel = `Lane ${src.lane + 1} · #${getBlockSlotNumber(src.lane, src.slot)}`;
            const restoreLoopId = src.snapshot.loop_id;
            const restoreMidiClipId =
              src.snapshot.slot_kind === "midi" ? src.snapshot.midi_clip_id : null;
            api
              .clearSlot(src.lane, src.slot)
              .then(() => {
                toast(`Removed “${sampleLabel}” from ${srcLocLabel}`, {
                  action:
                    restoreMidiClipId || restoreLoopId
                      ? {
                          label: "Undo",
                          onClick: () => {
                            const restorePromise = restoreMidiClipId
                              ? api.loadMidiClipToSlot(src.lane, src.slot, restoreMidiClipId)
                              : api.loadSampleToSlot(src.lane, src.slot, restoreLoopId!);
                            restorePromise.catch((err) =>
                              onNotifyRef.current(`Failed to restore slot: ${String(err)}`)
                            );
                          },
                        }
                      : undefined,
                });
              })
              .catch((err) => {
                onNotifyRef.current(`Failed to clear slot: ${String(err)}`);
              });
            return;
          }

          if (!finalTarget) return;

          const locLabel = `Lane ${finalTarget.lane + 1} · #${getBlockSlotNumber(finalTarget.lane, finalTarget.slot)}`;

          api
            .moveOrSwapSlot(src.lane, src.slot, finalTarget.lane, finalTarget.slot)
            .then((swapped) => {
              onNotifyRef.current(
                swapped
                  ? `Swapped “${sampleLabel}” with ${locLabel}`
                  : `Moved “${sampleLabel}” to ${locLabel}`
              );
            })
            .catch((err) => {
              onNotifyRef.current(`Failed to move sample: ${String(err)}`);
            });
        };

        const handleCancel = () => {
          stopSlotDrag(false);
        };

        const handleKeyDown = (ev: KeyboardEvent) => {
          if (ev.key === "Escape") {
            stopSlotDrag(false);
          }
        };

        window.addEventListener("pointermove", handlePointerMove, { passive: true });
        window.addEventListener("pointerup", handlePointerUp);
        window.addEventListener("pointercancel", handleCancel);
        window.addEventListener("blur", handleCancel);
        window.addEventListener("keydown", handleKeyDown);

        cleanupListenersRef.current = () => {
          window.removeEventListener("pointermove", handlePointerMove);
          window.removeEventListener("pointerup", handlePointerUp);
          window.removeEventListener("pointercancel", handleCancel);
          window.removeEventListener("blur", handleCancel);
          window.removeEventListener("keydown", handleKeyDown);
        };
      },
      [stopSlotDrag, clearDragPageHover, handleSetAllPages, handleSetBlockPage]
    );

    const dragSourceSlot = useMemo(() => {
      if (!activeDrag) return null;
      return { lane: activeDrag.source.lane, slot: activeDrag.source.slot };
    }, [activeDrag?.source.lane, activeDrag?.source.slot]);

    const dragTargetSlot = useMemo(() => {
      if (!activeDrag?.target) return null;
      return {
        lane: activeDrag.target.lane,
        slot: activeDrag.target.slot,
        isSwap: activeDrag.target.isSwap,
      };
    }, [
      activeDrag?.target?.lane,
      activeDrag?.target?.slot,
      activeDrag?.target?.isSwap,
    ]);

    const toggleStripMode = useCallback(() => {
      setStripMode((prev) => {
        const next = !prev;
        try {
          window.localStorage.setItem(SIXTEEN_STRIP_STORAGE_KEY, String(next));
        } catch {
          // Ignore storage errors
        }
        return next;
      });
    }, []);

    const toggleFxRack = useCallback(() => {
      setFxRackOpen((prev) => {
        const next = !prev;
        try {
          window.localStorage.setItem(FX_RACK_OPEN_STORAGE_KEY, String(next));
        } catch {
          // Ignore storage errors
        }
        return next;
      });
    }, []);

    // If hardware enables a hidden FX slot (0..2), reveal it automatically
    useEffect(() => {
      setVisibleFxSlots((prev) => {
        const toReveal = fxUnits
          .filter((u) => u.unit <= 2 && u.enabled && !prev.includes(u.unit))
          .map((u) => u.unit);
        if (toReveal.length === 0) return prev;
        const next = [...prev, ...toReveal].sort((a, b) => a - b);
        try {
          window.localStorage.setItem(FX_VISIBLE_SLOTS_STORAGE_KEY, JSON.stringify(next));
        } catch {
          // Ignore storage errors
        }
        return next;
      });
    }, [fxUnits]);

    const handleAddFx = useCallback((slotIdx: number, kind?: BeatFxKind) => {
      if (kind) {
        api.setFxUnitKind(slotIdx, kind);
      }
      setVisibleFxSlots((prev) => {
        if (prev.includes(slotIdx)) return prev;
        const next = [...prev, slotIdx].sort((a, b) => a - b);
        try {
          window.localStorage.setItem(FX_VISIBLE_SLOTS_STORAGE_KEY, JSON.stringify(next));
        } catch {
          // Ignore storage errors
        }
        return next;
      });
    }, []);

    const handleRemoveFx = useCallback((unitIdx: number) => {
      api.setFxUnitEnabled(unitIdx, false);
      api.setFxUnitRouting(unitIdx, 0, false);
      void api.unloadFxPlugin(unitIdx);
      setVisibleFxSlots((prev) => {
        const next = prev.filter((i) => i !== unitIdx);
        try {
          window.localStorage.setItem(FX_VISIBLE_SLOTS_STORAGE_KEY, JSON.stringify(next));
        } catch {
          // Ignore storage errors
        }
        return next;
      });
    }, []);

    const [pluginPicker, setPluginPicker] = useState<{
      kind: "fx" | "instrument";
      index: number;
      target: PluginPickerTarget;
    } | null>(null);

    const [midiInstrumentPicker, setMidiInstrumentPicker] = useState<{
      laneIdx: number;
      slot: SlotSnapshot;
    } | null>(null);

    const handleOpenMidiCardInstrumentPicker = useCallback(
      (laneIdx: number, slot: SlotSnapshot) => {
        if (slot.slot_kind !== "midi" || !slot.midi_clip_id) return;
        setMidiInstrumentPicker({ laneIdx, slot });
      },
      []
    );

    const handleSelectMidiCardInstrument = useCallback(
      async (selection: SelectedInstrumentChoice) => {
        if (!midiInstrumentPicker?.slot.midi_clip_id) return;
        const clipId = midiInstrumentPicker.slot.midi_clip_id;
        await api.setMidiClipInstrument({
          clipId,
          instrumentId: selection.instrumentId,
          instrumentName: selection.instrumentName,
          instrumentFormat: selection.instrumentFormat,
          isDrumKit: selection.isDrumKit,
          samplerRootNote: selection.samplerRootNote ?? null,
          samplerPreserveFormants: selection.samplerPreserveFormants ?? null,
          targetLane: midiInstrumentPicker.laneIdx,
          targetSlot: midiInstrumentPicker.slot.slot_order,
          openEditor:
            selection.instrumentFormat === "au" || selection.instrumentFormat === "vst3",
        });
        onNotify(`Switched MIDI card instrument to “${selection.instrumentName}”`);
      },
      [midiInstrumentPicker, onNotify]
    );

    const handleOpenFxPluginPicker = useCallback(
      (unitIdx: number) => {
        const style = FX_UNIT_STYLES[unitIdx] ?? FX_UNIT_STYLES[0];
        const existing = fxUnits.find((u) => u.unit === unitIdx)?.plugin ?? null;
        setPluginPicker({
          kind: "fx",
          index: unitIdx,
          target: {
            category: "effect",
            title: `Load Effect Plugin · ${style.label}`,
            subtitle: `AU & VST3 real-time audio effects routed through ${style.label}`,
            currentPluginId: existing?.plugin_id ?? null,
          },
        });
      },
      [fxUnits]
    );

    const handleOpenLaneInstrumentPicker = useCallback(
      (laneIdx: number) => {
        const existing = lanes[laneIdx]?.instrument ?? null;
        setPluginPicker({
          kind: "instrument",
          index: laneIdx,
          target: {
            category: "instrument",
            title: `Load Instrument Plugin · Lane ${laneIdx + 1}`,
            subtitle: "AU & VST3 instruments (e.g. Virtual Riot Superslicer, AUSampler, synths) synced to Master BPM",
            currentPluginId: existing?.plugin_id ?? null,
          },
        });
      },
      [lanes]
    );

    const handleSelectPlugin = useCallback(
      async (plugin: PluginDescriptor) => {
        if (!pluginPicker) return;
        if (pluginPicker.kind === "fx") {
          const unitIdx = pluginPicker.index;
          handleAddFx(unitIdx);
          await api.loadFxPlugin(unitIdx, plugin.id, true);
          const style = FX_UNIT_STYLES[unitIdx] ?? FX_UNIT_STYLES[0];
          onNotify(`Loaded ${plugin.format.toUpperCase()} FX "${plugin.name}" into ${style.label}`);
        } else {
          const laneIdx = pluginPicker.index;
          await api.loadLaneInstrument(laneIdx, plugin.id, true);
          onNotify(
            `Loaded ${plugin.format.toUpperCase()} Instrument "${plugin.name}" into Lane ${laneIdx + 1}`
          );
        }
      },
      [pluginPicker, handleAddFx, onNotify]
    );

    const handlePickSample = useCallback(
      async (target: SlotPickerTarget, sample: LoopDto) => {
        try {
          await api.loadSampleToSlot(target.lane, target.slot, sample.id);
          onNotify(
            `Loaded “${sample.label}” into Lane ${target.lane + 1} · Slot #${getBlockSlotNumber(target.lane, target.slot)}`
          );
        } catch (err) {
          onNotify(`Failed to load sample: ${String(err)}`);
          throw err;
        }
      },
      [onNotify]
    );

    const handlePickMidiClip = useCallback(
      async (target: SlotPickerTarget, clip: MidiClipDto) => {
        try {
          await api.loadMidiClipToSlot(target.lane, target.slot, clip.id);
          onNotify(
            `Loaded MIDI “${clip.label}” into Lane ${target.lane + 1} · Slot #${getBlockSlotNumber(target.lane, target.slot)}`
          );
        } catch (err) {
          onNotify(`Failed to load MIDI card: ${String(err)}`);
          throw err;
        }
      },
      [onNotify]
    );

    const handlePickAllSamples = useCallback(
      async (songTitle: string, plan: SongColorLoadPlan) => {
        if (plan.placements.length === 0) {
          onNotify(`No empty slots available to load samples from “${songTitle}”`);
          return;
        }

        const bankIsEmpty = lanesRef.current.every((l) =>
          l.slots.every((s) => s.state === "empty")
        );

        let orderedPlacements = plan.placements;
        if (bankIsEmpty && plan.placements.length > 1) {
          // Load a pitched, key-synced sample first so Master Clock adopts both BPM & Key cleanly.
          const pitchedIdx = plan.placements.findIndex(({ sample }) => {
            const stems = canonicalizeActiveStems(sample.stem_type, sample.active_stems);
            return stems.some((s) => s !== "drums") && sample.key_sync !== false;
          });
          if (pitchedIdx > 0) {
            orderedPlacements = [
              plan.placements[pitchedIdx],
              ...plan.placements.slice(0, pitchedIdx),
              ...plan.placements.slice(pitchedIdx + 1),
            ];
          }
        }

        const [first, ...rest] = orderedPlacements;
        let loadedCount = 0;
        let failedCount = 0;
        const loadedLaneSet = new Set<number>();

        try {
          await api.loadSampleToSlot(first.lane, first.slot, first.sample.id);
          loadedCount++;
          loadedLaneSet.add(first.lane);
        } catch {
          failedCount++;
        }

        if (rest.length > 0) {
          const results = await Promise.allSettled(
            rest.map(async (p) => {
              await api.loadSampleToSlot(p.lane, p.slot, p.sample.id);
              return p.lane;
            })
          );
          for (const res of results) {
            if (res.status === "fulfilled") {
              loadedCount++;
              loadedLaneSet.add(res.value);
            } else {
              failedCount++;
            }
          }
        }

        if (loadedCount === 0) {
          onNotify(`Failed to load samples from “${songTitle}”`);
          throw new Error(`Failed to load samples from ${songTitle}`);
        }

        const usedLanes = Array.from(loadedLaneSet).sort((a, b) => a - b);
        const maxUsedLane = usedLanes.length > 0 ? usedLanes[usedLanes.length - 1] : -1;
        if (maxUsedLane >= visibleLaneCount) {
          onChangeVisibleLaneCount(roundUpVisibleLaneCount(maxUsedLane + 1));
        }

        const sampleWord = loadedCount === 1 ? "sample" : "samples";
        const laneSummary =
          usedLanes.length === 1
            ? `Lane ${usedLanes[0] + 1}`
            : `Lanes ${usedLanes.map((l) => l + 1).join(", ")}`;
        const notes: string[] = [];
        if (plan.skipped > 0) notes.push(`${plan.skipped} skipped (bank full)`);
        if (failedCount > 0) notes.push(`${failedCount} failed`);
        const suffix = notes.length > 0 ? ` (${notes.join(", ")})` : "";

        onNotify(
          `Loaded ${loadedCount} ${sampleWord} from “${songTitle}” into ${laneSummary}${suffix}`
        );
      },
      [onNotify, visibleLaneCount, onChangeVisibleLaneCount]
    );

    const fxActiveCount = useMemo(
      () => fxUnits.filter((u) => u.enabled).length,
      [fxUnits]
    );

    const hiddenActiveCount = useMemo(() => {
      if (visibleLaneCount >= NUM_LANES) return 0;
      return lanes
        .slice(visibleLaneCount)
        .filter((l) => l.active_slot !== null || l.queued_slot !== null).length;
    }, [lanes, visibleLaneCount]);

    const visibleBlockCount = visibleLaneCount / 4;
    const activeGlobalPage = useMemo<SlotPage | null>(() => {
      const first = blockPages[0].page;
      for (let i = 1; i < visibleBlockCount; i++) {
        if (blockPages[i].page !== first) return null;
      }
      return first;
    }, [blockPages, visibleBlockCount]);

    const pageActiveCounts = useMemo<[number, number]>(() => {
      let p0 = 0;
      let p1 = 0;
      const limit = Math.min(lanes.length, visibleLaneCount);
      for (let i = 0; i < limit; i++) {
        const l = lanes[i];
        const hasP0 =
          (l.active_slot !== null && l.active_slot < SLOTS_PER_PAGE) ||
          (l.queued_slot !== null && l.queued_slot < SLOTS_PER_PAGE);
        const hasP1 =
          (l.active_slot !== null && l.active_slot >= SLOTS_PER_PAGE) ||
          (l.queued_slot !== null && l.queued_slot >= SLOTS_PER_PAGE);
        if (hasP0) p0++;
        if (hasP1) p1++;
      }
      return [p0, p1];
    }, [lanes, visibleLaneCount]);

    const pickerLane = useMemo(
      () => (pickerTarget ? lanes[pickerTarget.lane] ?? null : null),
      [lanes, pickerTarget]
    );

    const scenesDragDeleteState = useMemo(() => {
      if (!activeDrag) return null;
      const sampleLabel = activeDrag.source.snapshot.label
        ? stripTrailingBarTag(activeDrag.source.snapshot.label)
        : "Sample";
      return {
        active: true,
        armed: activeDrag.isDelete,
        sampleLabel,
        laneNumber: activeDrag.source.lane + 1,
      };
    }, [
      activeDrag !== null,
      activeDrag?.source.lane,
      activeDrag?.source.snapshot.label,
      activeDrag?.isDelete,
    ]);

    const scenesF1BrowseState = useMemo(() => {
      if (!f1BrowseSerial || !f1BrowseSlot) return null;
      return {
        laneNumber: f1BrowseSlot.lane + 1,
        slotNumber: getBlockSlotNumber(f1BrowseSlot.lane, f1BrowseSlot.slot),
        pageNumber: (f1BrowseSlot.slot >= SLOTS_PER_PAGE ? 2 : 1) as 1 | 2,
        onExit: exitF1BrowseMode,
      };
    }, [f1BrowseSerial, f1BrowseSlot, exitF1BrowseMode]);

    const keyLearnState = useMemo(() => {
      if (!learningPad) return null;
      const blockIdx = Math.floor(learningPad.lane / 4);
      const activePage = blockPages[blockIdx]?.page ?? 0;
      return {
        laneNumber: learningPad.lane + 1,
        slotNumber: getBlockSlotNumber(
          learningPad.lane,
          activePage * SLOTS_PER_PAGE + learningPad.rowInPage
        ),
        onCancel: () => setLearningPad(null),
      };
    }, [learningPad, blockPages]);

    const keyboardSelectState = useMemo(() => {
      if (!selectedSlot) return null;
      const slotSnap =
        lanes[selectedSlot.lane]?.slots.find((s) => s.slot_order === selectedSlot.slot) ?? null;
      const isEmpty = !slotSnap || slotSnap.state === "empty";
      const isMidi = !isEmpty && slotSnap.slot_kind === "midi";
      const displayLabel = slotSnap?.label ? stripTrailingBarTag(slotSnap.label) : "";
      const trackTitle = slotSnap?.track_title?.trim() ?? "";
      const title = isEmpty
        ? null
        : isMidi
          ? displayLabel || "MIDI Loop"
          : trackTitle || displayLabel || "Sample";
      const primaryStem: StemType = normalizeStemType(slotSnap?.stem_type ?? "drums");
      const activeStems =
        isEmpty || isMidi
          ? []
          : canonicalizeActiveStems(primaryStem, slotSnap.active_stems);
      const availableStems =
        isEmpty || isMidi
          ? []
          : slotSnap.available_stems && slotSnap.available_stems.length > 0
            ? STEM_TYPES.filter(
                (st) =>
                  slotSnap.available_stems!.some((a) => normalizeStemType(a) === st) ||
                  activeStems.includes(st)
              )
            : activeStems;
      return {
        laneNumber: selectedSlot.lane + 1,
        slotNumber: getBlockSlotNumber(selectedSlot.lane, selectedSlot.slot),
        pageNumber: (selectedSlot.slot >= SLOTS_PER_PAGE ? 2 : 1) as 1 | 2,
        isEmpty,
        isPlaying: !isEmpty && slotSnap.state === "playing",
        isQueued: !isEmpty && slotSnap.state === "queued",
        title,
        activeStems,
        availableStems,
        onToggleStem: (stem: StemType, solo?: boolean) =>
          applySlotStemAction(selectedSlot, { kind: solo ? "solo" : "toggle", stem }),
        onFullMix: () => applySlotStemAction(selectedSlot, { kind: "full_mix" }),
        onTrigger: () => {
          if (isEmpty) {
            pickerTargetRef.current = selectedSlot;
            setPickerTarget(selectedSlot);
          } else {
            api.toggleSlot(selectedSlot.lane, selectedSlot.slot, false);
          }
        },
        onDeselect: clearSelectedSlot,
      };
    }, [selectedSlot, lanes, applySlotStemAction, clearSelectedSlot]);

    return (
      <div className="flex min-h-0 flex-1 flex-col gap-2">
        <div
          className={
            pickerTarget ? "hidden" : "flex min-h-0 flex-1 flex-col gap-2"
          }
        >
        <SampleSetsBar
          sets={sets}
          activeSetId={activeSetId}
          onActiveSetChange={onActiveSetChange}
          lanes={lanes}
          masterBpm={masterBpm}
          masterCamelot={masterCamelot}
          visibleLaneCount={visibleLaneCount}
          onChangeVisibleLaneCount={onChangeVisibleLaneCount}
          hiddenActiveCount={hiddenActiveCount}
          activePage={activeGlobalPage}
          pageActiveCounts={pageActiveCounts}
          onChangeAllPages={handleSetAllPages}
          compactMode={stripMode}
          onToggleCompact={toggleStripMode}
          fxRackOpen={fxRackOpen}
          onToggleFxRack={toggleFxRack}
          fxActiveCount={fxActiveCount}
          keyboardConfig={keyboardConfig}
          sampleKeyMap={sampleKeyMap}
          onSetKeyboardEnabled={handleSetKeyboardEnabled}
          onSetShowKeyBadges={handleSetShowKeyBadges}
          onSetKeyboardMode={handleSetKeyboardMode}
          onResetCustomKeys={handleResetCustomKeys}
          onSetsChanged={onSetsChanged}
          onNotify={onNotify}
          dragDeleteState={scenesDragDeleteState}
          f1BrowseState={scenesF1BrowseState}
          keyLearnState={keyLearnState}
          keyboardSelectState={keyboardSelectState}
        />

        {fxRackOpen && (
          <FxRackBar
            fxUnits={fxUnits}
            visibleSlots={visibleFxSlots}
            visibleLaneCount={visibleLaneCount}
            onAddFx={handleAddFx}
            onRemoveFx={handleRemoveFx}
            onPickPlugin={handleOpenFxPluginPicker}
          />
        )}

        <SampleBank
          lanes={lanes}
          fxUnits={fxUnits}
          visibleFxSlots={visibleFxSlots}
          visibleLaneCount={visibleLaneCount}
          layout={layout}
          masterBpm={masterBpm}
          masterCamelot={masterCamelot}
          trackArtworkById={trackArtworkById}
          samplePacks={samplePacks}
          onRefreshLibrary={onRefreshLibrary}
          blockPages={blockPages}
          onSetBlockPage={handleSetBlockPage}
          onOpenSamplePicker={setPickerTarget}
          onOpenInstrumentPicker={handleOpenLaneInstrumentPicker}
          superknobs={superknobs}
          onOpenSuperknobStudio={handleOpenSuperknobStudio}
          onEditSample={onEditSample}
          onCreateMidiCard={onCreateMidiCard}
          onEditMidiCard={onEditMidiCard}
          onSelectMidiCardInstrument={handleOpenMidiCardInstrumentPicker}
          onOpenPrep={onOpenPrep}
          onNotify={onNotify}
          dragSourceSlot={dragSourceSlot}
          dragTargetSlot={dragTargetSlot}
          browseSlot={f1BrowseSerial ? f1BrowseSlot : null}
          selectedSlot={selectedSlot}
          onClearSelectedSlot={clearSelectedSlot}
          onSlotPointerDown={handleSlotPointerDown}
          sampleKeyMap={sampleKeyMap}
          keyboardEnabled={keyboardConfig.enabled}
          showKeyBadges={keyboardConfig.showBadges}
          pressedPads={pressedPads}
          learningPad={learningPad}
          onStartKeyLearn={handleStartKeyLearn}
          onClearCustomKey={handleClearCustomKey}
        />

        {activeDrag && (() => {
          const { source, target, isDelete } = activeDrag;
          const isMidiDrag = source.snapshot.slot_kind === "midi";
          const primaryStem: StemType = source.snapshot.stem_type ?? "drums";
          const accent = isMidiDrag
            ? resolveSampleAccentColor("instrumental", source.snapshot.color ?? "#8b5cf6")
            : resolveSampleAccentColor(primaryStem, source.snapshot.color);
          const stems = isMidiDrag
            ? []
            : canonicalizeActiveStems(primaryStem, source.snapshot.active_stems);
          const label = source.snapshot.label
            ? stripTrailingBarTag(source.snapshot.label)
            : isMidiDrag
              ? "MIDI Loop"
              : "Sample";
          const vw = typeof window !== "undefined" ? window.innerWidth : 1200;
          const vh = typeof window !== "undefined" ? window.innerHeight : 800;
          const initX = Math.min(ghostPosRef.current.x + 14, Math.max(8, vw - 220));
          const initY = Math.min(ghostPosRef.current.y + 14, Math.max(8, vh - 84));
          const targetText = isDelete
            ? "✕ Release to remove"
            : target
              ? `${target.isSwap ? "Swap ↔" : "Move →"} Lane ${target.lane + 1} · #${getBlockSlotNumber(target.lane, target.slot)}`
              : "Drop on a slot · Drag up to remove";

          return (
            <div
              ref={ghostRef}
              className="pointer-events-none fixed top-0 left-0 z-[100] w-[204px] rounded-lg border bg-popover/95 px-2.5 py-2 shadow-2xl backdrop-blur-md"
              style={{
                transform: `translate3d(${initX}px, ${initY}px, 0)`,
                borderColor: isDelete ? "#ef4444" : target?.isSwap ? "#fbbf24" : accent.border,
                boxShadow: isDelete
                  ? "0 12px 32px -6px rgba(239,68,68,0.45), 0 0 0 1px rgba(248,113,113,0.65)"
                  : `0 12px 32px -6px rgba(0,0,0,0.65), 0 0 0 1px ${
                      target?.isSwap ? "rgba(251,191,36,0.45)" : accent.border
                    }`,
              }}
            >
              <div className="flex items-center gap-1.5 font-mono text-[9.5px]">
                {isMidiDrag ? (
                  <span className="rounded bg-violet-500/25 px-1.5 py-0.5 text-[9px] font-bold uppercase text-violet-200 ring-1 ring-violet-400/40">
                    MIDI · {source.snapshot.midi_instrument_name ?? "Synth"}
                  </span>
                ) : (
                  <StemBadges stems={stems} compact />
                )}
                {source.snapshot.camelot_key && (
                  <span
                    className="font-bold"
                    style={{
                      color:
                        source.snapshot.key_sync === false
                          ? undefined
                          : CAMELOT_COLORS[source.snapshot.camelot_key],
                    }}
                  >
                    {source.snapshot.camelot_key}
                  </span>
                )}
                <span className="ml-auto text-[9px] text-muted-foreground">
                  L{source.lane + 1}·#{getBlockSlotNumber(source.lane, source.slot)}
                </span>
              </div>
              <div className="mt-0.5 truncate text-xs font-semibold text-foreground">{label}</div>
              <div
                className={cn(
                  "mt-1 truncate font-mono text-[10px] font-medium",
                  isDelete
                    ? "text-rose-300"
                    : target
                      ? target.isSwap
                        ? "text-amber-300"
                        : "text-sky-300"
                      : "text-muted-foreground"
                )}
              >
                {targetText}
              </div>
            </div>
          );
        })()}
        </div>

        <SamplePickerModal
          isActive={isActive}
          target={pickerTarget}
          lane={pickerLane}
          lanes={lanes}
          visibleLaneCount={visibleLaneCount}
          blockPages={blockPages}
          samplePacks={samplePacks}
          onRefreshLibrary={onRefreshLibrary}
          masterBpm={masterBpm}
          masterCamelot={masterCamelot}
          cuePreviewLoopId={cuePreviewLoopId}
          f1BrowseActive={f1BrowseSerial !== null}
          browseHandleRef={pickerBrowseHandleRef}
          onNotify={onNotify}
          onClose={() => {
            pickerTargetRef.current = null;
            setPickerTarget(null);
          }}
          onPickSample={handlePickSample}
          onPickMidiClip={handlePickMidiClip}
          onCreateMidiCard={onCreateMidiCard}
          onEditMidiClip={onOpenMidiClipEditor}
          onPickAllSamples={handlePickAllSamples}
          onPrepareSongForSlot={onPrepareSongForSlot}
        />

        <PluginPickerModal
          target={pluginPicker?.target ?? null}
          onClose={() => setPluginPicker(null)}
          onSelect={handleSelectPlugin}
        />

        <InstrumentPickerModal
          open={midiInstrumentPicker !== null}
          title={
            midiInstrumentPicker
              ? `Select Instrument · ${
                  midiInstrumentPicker.slot.label
                    ? stripTrailingBarTag(midiInstrumentPicker.slot.label)
                    : "MIDI Card"
                }`
              : "Select Instrument"
          }
          subtitle={
            midiInstrumentPicker
              ? `Lane ${midiInstrumentPicker.laneIdx + 1} · Slot #${getBlockSlotNumber(
                  midiInstrumentPicker.laneIdx,
                  midiInstrumentPicker.slot.slot_order
                )} · Built-in synth, Sample Library chop, or AU / VST3 plugin`
              : undefined
          }
          currentInstrumentId={midiInstrumentPicker?.slot.midi_instrument_id ?? null}
          onClose={() => setMidiInstrumentPicker(null)}
          onSelect={handleSelectMidiCardInstrument}
        />

        <SuperknobEditorModal
          target={superknobStudio}
          lanes={lanes}
          superknobs={superknobs}
          onClose={() => setSuperknobStudio(null)}
          onCatalogChange={setSuperknobs}
          onNotify={onNotify}
        />
      </div>
    );
  }
);
