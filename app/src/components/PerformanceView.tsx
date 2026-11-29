import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, isTauri } from "@/api";
import type { SongColorLoadPlan } from "@/lib/samplePlacement";
import { cn } from "@/lib/utils";
import {
  CAMELOT_COLORS,
  NUM_LANES,
  SLOTS_PER_LANE,
  SLOTS_PER_PAGE,
  canonicalizeActiveStems,
  getBlockSlotNumber,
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
  type MashupSceneDto,
  type MashupSetDto,
  type SlotPage,
  type SlotPickerTarget,
  type SlotSnapshot,
  type StemType,
  type VisibleLaneCount,
} from "@/types";
import { FxRackBar } from "./FxRackBar";
import { SampleBank } from "./SampleBank";
import { SamplePickerModal } from "./SamplePickerModal";
import { ScenesBar } from "./ScenesBar";
import { StemBadges } from "./StemBadges";

const SLOT_DRAG_THRESHOLD_PX = 6;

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
  scenes: MashupSceneDto[];
  sets: MashupSetDto[];
  onScenesChanged: (s: MashupSceneDto[]) => void;
  onSetsChanged: () => void;
  onOpenPrep: (trackId: string) => void;
  onPrepareSongForSlot: (filePath: string, target: SlotPickerTarget) => void;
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
    scenes,
    sets,
    onScenesChanged,
    onSetsChanged,
    onOpenPrep,
    onPrepareSongForSlot,
    onNotify,
  }) => {
    const [stripMode, setStripMode] = useState<boolean>(readInitialSixteenStrip);
    const [fxRackOpen, setFxRackOpen] = useState<boolean>(readInitialFxRackOpen);
    const [visibleFxSlots, setVisibleFxSlots] = useState<number[]>(readInitialVisibleFxSlots);
    const [pickerTarget, setPickerTarget] = useState<SlotPickerTarget | null>(null);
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
    const onHardwareChangedRef = useRef(onHardwareChanged);
    onHardwareChangedRef.current = onHardwareChanged;
    const onNotifyRef = useRef(onNotify);
    onNotifyRef.current = onNotify;
    const prevF1MapRef = useRef<Map<string, { blockIdx: number; bank: SlotPage }>>(new Map());
    const dragPageHoverRef = useRef<{ key: string; timer: number } | null>(null);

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

    // Quick keyboard page navigation (PageUp -> Page 1, PageDown -> Page 2)
    useEffect(() => {
      const onKeyDown = (e: KeyboardEvent) => {
        if (e.key !== "PageUp" && e.key !== "PageDown") return;
        if (e.metaKey || e.ctrlKey || e.altKey) return;
        const target = e.target as HTMLElement | null;
        if (
          target instanceof HTMLInputElement ||
          target instanceof HTMLTextAreaElement ||
          target instanceof HTMLSelectElement ||
          target?.isContentEditable
        ) {
          return;
        }
        if (pickerTarget || document.querySelector('[role="dialog"]')) return;
        // Skip if PerformanceView is hidden (another top-level tab is active)
        const bankEl = document.querySelector<HTMLElement>('[aria-label="Sample Bank"]');
        if (!bankEl || bankEl.offsetParent === null) return;
        e.preventDefault();
        handleSetAllPages(e.key === "PageDown" ? 1 : 0);
      };
      window.addEventListener("keydown", onKeyDown);
      return () => window.removeEventListener("keydown", onKeyDown);
    }, [handleSetAllPages, pickerTarget]);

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
            };
            activeDragRef.current = nextDrag;
            setActiveDrag(nextDrag);
            return;
          }

          ghostPosRef.current = { x: ev.clientX, y: ev.clientY };
          positionGhostElement(ghostRef.current, ev.clientX, ev.clientY);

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
          if (!slotDragTargetEqual(activeDragRef.current.target, nextTarget)) {
            const updated: ActiveSlotDrag = {
              source: activeDragRef.current.source,
              target: nextTarget,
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

          const finalTarget =
            hitTestSlotDragTarget(
              ev.clientX,
              ev.clientY,
              active.source,
              lanesRef.current,
              blockPagesRef.current
            ) ?? active.target;
          const src = active.source;
          stopSlotDrag(true);

          if (!finalTarget) return;

          const sampleLabel = src.snapshot.label
            ? stripTrailingBarTag(src.snapshot.label)
            : "Sample";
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

    const layout: LaneLayoutVariant =
      visibleLaneCount <= 8 ? "single-row" : stripMode ? "strip" : "multi-row";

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

    return (
      <div className="flex min-h-0 flex-1 flex-col gap-2">
        <ScenesBar
          scenes={scenes}
          sets={sets}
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
          onScenesChanged={onScenesChanged}
          onSetsChanged={onSetsChanged}
          onNotify={onNotify}
        />

        {fxRackOpen && (
          <FxRackBar
            fxUnits={fxUnits}
            visibleSlots={visibleFxSlots}
            visibleLaneCount={visibleLaneCount}
            onAddFx={handleAddFx}
            onRemoveFx={handleRemoveFx}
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
          f1Units={f1Units}
          blockPages={blockPages}
          onSetBlockPage={handleSetBlockPage}
          onOpenSamplePicker={setPickerTarget}
          onOpenPrep={onOpenPrep}
          onNotify={onNotify}
          dragSourceSlot={dragSourceSlot}
          dragTargetSlot={dragTargetSlot}
          onSlotPointerDown={handleSlotPointerDown}
        />

        {activeDrag && (() => {
          const { source, target } = activeDrag;
          const primaryStem: StemType = source.snapshot.stem_type ?? "drums";
          const accent = resolveSampleAccentColor(primaryStem, source.snapshot.color);
          const stems = canonicalizeActiveStems(primaryStem, source.snapshot.active_stems);
          const label = source.snapshot.label
            ? stripTrailingBarTag(source.snapshot.label)
            : "Sample";
          const vw = typeof window !== "undefined" ? window.innerWidth : 1200;
          const vh = typeof window !== "undefined" ? window.innerHeight : 800;
          const initX = Math.min(ghostPosRef.current.x + 14, Math.max(8, vw - 220));
          const initY = Math.min(ghostPosRef.current.y + 14, Math.max(8, vh - 84));
          const targetText = target
            ? `${target.isSwap ? "Swap ↔" : "Move →"} Lane ${target.lane + 1} · #${getBlockSlotNumber(target.lane, target.slot)}`
            : "Drop on any lane or slot";

          return (
            <div
              ref={ghostRef}
              className="pointer-events-none fixed top-0 left-0 z-[100] w-[204px] rounded-lg border bg-popover/95 px-2.5 py-2 shadow-2xl backdrop-blur-md"
              style={{
                transform: `translate3d(${initX}px, ${initY}px, 0)`,
                borderColor: target?.isSwap ? "#fbbf24" : accent.border,
                boxShadow: `0 12px 32px -6px rgba(0,0,0,0.65), 0 0 0 1px ${
                  target?.isSwap ? "rgba(251,191,36,0.45)" : accent.border
                }`,
              }}
            >
              <div className="flex items-center gap-1.5 font-mono text-[9.5px]">
                <StemBadges stems={stems} compact />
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
                  target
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

        <SamplePickerModal
          target={pickerTarget}
          lane={pickerLane}
          lanes={lanes}
          visibleLaneCount={visibleLaneCount}
          blockPages={blockPages}
          masterBpm={masterBpm}
          masterCamelot={masterCamelot}
          cuePreviewLoopId={cuePreviewLoopId}
          onClose={() => setPickerTarget(null)}
          onPickSample={handlePickSample}
          onPickAllSamples={handlePickAllSamples}
          onPrepareSongForSlot={onPrepareSongForSlot}
        />
      </div>
    );
  }
);
