import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api } from "@/api";
import { cn } from "@/lib/utils";
import {
  CAMELOT_COLORS,
  NUM_LANES,
  SLOTS_PER_LANE,
  STEM_META,
  canonicalizeActiveStems,
  resolveSampleAccentColor,
  type FxUnitSnapshot,
  type KontrolF1UnitState,
  type LaneLayoutVariant,
  type LaneSnapshot,
  type LoopDto,
  type MashupSceneDto,
  type MashupSetDto,
  type SlotPickerTarget,
  type SlotSnapshot,
  type StemType,
  type VisibleLaneCount,
} from "@/types";
import { FxRackBar } from "./FxRackBar";
import { SampleBank } from "./SampleBank";
import { SamplePickerModal } from "./SamplePickerModal";
import { ScenesBar } from "./ScenesBar";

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
  lanes: LaneSnapshot[]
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

  // Fallback: hovering anywhere inside another lane targets its first empty slot.
  const laneEl = el.closest<HTMLElement>("[data-drop-lane]");
  if (laneEl) {
    const rawLane = Number(laneEl.dataset.dropLane);
    if (Number.isInteger(rawLane) && rawLane >= 0 && rawLane < NUM_LANES && rawLane !== source.lane) {
      const firstEmpty = lanes[rawLane]?.slots.find((s) => s.state === "empty");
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
  visibleLaneCount: VisibleLaneCount;
  onChangeVisibleLaneCount: (count: VisibleLaneCount) => void;
  masterBpm: number;
  masterCamelot: string;
  cuePreviewLoopId: string | null;
  scenes: MashupSceneDto[];
  sets: MashupSetDto[];
  onScenesChanged: (s: MashupSceneDto[]) => void;
  onSetsChanged: () => void;
  onOpenPrep: (trackId: string) => void;
  onPrepareSongForSlot: (filePath: string, target: SlotPickerTarget) => void;
  onNotify: (msg: string) => void;
}

export const PerformanceView: React.FC<PerformanceViewProps> = React.memo(
  ({
    lanes,
    fxUnits,
    f1Units,
    visibleLaneCount,
    onChangeVisibleLaneCount,
    masterBpm,
    masterCamelot,
    cuePreviewLoopId,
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
    const [pickerTarget, setPickerTarget] = useState<SlotPickerTarget | null>(null);
    const [activeDrag, setActiveDrag] = useState<ActiveSlotDrag | null>(null);

    const lanesRef = useRef(lanes);
    lanesRef.current = lanes;
    const onNotifyRef = useRef(onNotify);
    onNotifyRef.current = onNotify;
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

    const stopSlotDrag = useCallback((suppressNextClick: boolean) => {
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
    }, []);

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
              lanesRef.current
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

          // Gentle edge auto-scroll when dragging near top/bottom of a lane's slot list
          const elUnder = document.elementFromPoint(ev.clientX, ev.clientY);
          const scrollEl = elUnder?.closest<HTMLElement>("[data-slot-scroll]");
          if (scrollEl) {
            const rect = scrollEl.getBoundingClientRect();
            const edge = 24;
            if (ev.clientY < rect.top + edge) {
              scrollEl.scrollTop -= 8;
            } else if (ev.clientY > rect.bottom - edge) {
              scrollEl.scrollTop += 8;
            }
          }

          const nextTarget = hitTestSlotDragTarget(
            ev.clientX,
            ev.clientY,
            pending.source,
            lanesRef.current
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
            hitTestSlotDragTarget(ev.clientX, ev.clientY, active.source, lanesRef.current) ??
            active.target;
          const src = active.source;
          stopSlotDrag(true);

          if (!finalTarget) return;

          const sampleLabel = src.snapshot.label
            ? stripTrailingBarTag(src.snapshot.label)
            : "Sample";
          const locLabel = `Lane ${finalTarget.lane + 1} · #${finalTarget.slot + 1}`;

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
      [stopSlotDrag]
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

    const handlePickSample = useCallback(
      async (target: SlotPickerTarget, sample: LoopDto) => {
        try {
          await api.loadSampleToSlot(target.lane, target.slot, sample.id);
          onNotify(
            `Loaded “${sample.label}” into Lane ${target.lane + 1} · Slot ${target.slot + 1}`
          );
        } catch (err) {
          onNotify(`Failed to load sample: ${String(err)}`);
          throw err;
        }
      },
      [onNotify]
    );

    const fxActiveCount = useMemo(
      () => fxUnits.filter((u) => u.enabled).length,
      [fxUnits]
    );

    const layout: LaneLayoutVariant =
      visibleLaneCount === 8 ? "eight-lanes" : stripMode ? "sixteen-row" : "sixteen-grid";

    const hiddenActiveCount = useMemo(() => {
      if (visibleLaneCount !== 8) return 0;
      return lanes
        .slice(8)
        .filter((l) => l.active_slot !== null || l.queued_slot !== null).length;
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
          compactMode={stripMode}
          onToggleCompact={toggleStripMode}
          fxRackOpen={fxRackOpen}
          onToggleFxRack={toggleFxRack}
          fxActiveCount={fxActiveCount}
          onScenesChanged={onScenesChanged}
          onSetsChanged={onSetsChanged}
          onNotify={onNotify}
        />

        {fxRackOpen && <FxRackBar fxUnits={fxUnits} visibleLaneCount={visibleLaneCount} />}

        <SampleBank
          lanes={lanes}
          visibleLaneCount={visibleLaneCount}
          layout={layout}
          masterBpm={masterBpm}
          masterCamelot={masterCamelot}
          f1Units={f1Units}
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
          const stemTag =
            stems.length === 4
              ? "MIX"
              : stems.length > 1
                ? stems.map((s) => STEM_META[s].short[0]).join("+")
                : STEM_META[primaryStem].short;
          const label = source.snapshot.label
            ? stripTrailingBarTag(source.snapshot.label)
            : "Sample";
          const vw = typeof window !== "undefined" ? window.innerWidth : 1200;
          const vh = typeof window !== "undefined" ? window.innerHeight : 800;
          const initX = Math.min(ghostPosRef.current.x + 14, Math.max(8, vw - 220));
          const initY = Math.min(ghostPosRef.current.y + 14, Math.max(8, vh - 84));
          const targetText = target
            ? `${target.isSwap ? "Swap ↔" : "Move →"} Lane ${target.lane + 1} · #${target.slot + 1}`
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
                <span
                  className="inline-flex shrink-0 items-center rounded border px-1 py-[1px] text-[8.5px] font-bold leading-none"
                  style={{
                    backgroundColor: accent.bg,
                    borderColor: accent.border,
                    color: accent.color,
                  }}
                >
                  {stemTag}
                </span>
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
                  L{source.lane + 1}·#{source.slot + 1}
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
          masterBpm={masterBpm}
          masterCamelot={masterCamelot}
          cuePreviewLoopId={cuePreviewLoopId}
          onClose={() => setPickerTarget(null)}
          onPickSample={handlePickSample}
          onPrepareSongForSlot={onPrepareSongForSlot}
        />
      </div>
    );
  }
);
