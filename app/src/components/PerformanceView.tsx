import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api } from "@/api";
import { cn } from "@/lib/utils";
import {
  CAMELOT_COLORS,
  STEM_META,
  canonicalizeActiveStems,
  resolveSampleAccentColor,
  type DeckCount,
  type DeckId,
  type DeckLayoutVariant,
  type DeckSnapshot,
  type FxUnitSnapshot,
  type LoopDto,
  type MashupSceneDto,
  type MashupSetDto,
  type SlotPickerTarget,
  type SlotSnapshot,
  type StemType,
  type TrackDto,
} from "@/types";
import { FxRackBar } from "./FxRackBar";
import { RemixDeck } from "./RemixDeck";
import { SamplePickerModal } from "./SamplePickerModal";
import { ScenesBar } from "./ScenesBar";

const VALID_DECK_IDS = new Set<string>(["A", "B", "C", "D"]);
const SLOT_DRAG_THRESHOLD_PX = 6;

interface SlotDragSource {
  deck: DeckId;
  col: number;
  slot: number;
  snapshot: SlotSnapshot;
  fallbackStem: StemType;
}

interface SlotDragTarget {
  deck: DeckId;
  col: number;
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
  return a.deck === b.deck && a.col === b.col && a.slot === b.slot && a.isSwap === b.isSwap;
}

function hitTestSlotDragTarget(
  clientX: number,
  clientY: number,
  source: SlotDragSource,
  decks: DeckSnapshot[]
): SlotDragTarget | null {
  const el = document.elementFromPoint(clientX, clientY);
  if (!el) return null;

  const slotEl = el.closest<HTMLElement>("[data-drop-slot]");
  if (slotEl) {
    const rawDeck = slotEl.dataset.dropDeck;
    const rawCol = Number(slotEl.dataset.dropCol);
    const rawSlot = Number(slotEl.dataset.dropSlot);
    if (
      rawDeck &&
      VALID_DECK_IDS.has(rawDeck) &&
      Number.isInteger(rawCol) &&
      rawCol >= 0 &&
      rawCol < 4 &&
      Number.isInteger(rawSlot) &&
      rawSlot >= 0 &&
      rawSlot < 8
    ) {
      const deckId = rawDeck as DeckId;
      if (deckId === source.deck && rawCol === source.col && rawSlot === source.slot) {
        return null;
      }
      const deckSnap = decks.find((d) => d.deck_id === deckId);
      const dstSlotSnap = deckSnap?.columns[rawCol]?.slots.find((s) => s.slot_order === rawSlot);
      return {
        deck: deckId,
        col: rawCol,
        slot: rawSlot,
        isSwap: Boolean(dstSlotSnap && dstSlotSnap.state !== "empty"),
      };
    }
  }

  // Fallback: hovering anywhere inside another lane targets its first empty slot.
  const colEl = el.closest<HTMLElement>("[data-drop-col]");
  if (colEl) {
    const rawDeck = colEl.dataset.dropDeck;
    const rawCol = Number(colEl.dataset.dropCol);
    if (
      rawDeck &&
      VALID_DECK_IDS.has(rawDeck) &&
      Number.isInteger(rawCol) &&
      rawCol >= 0 &&
      rawCol < 4
    ) {
      const deckId = rawDeck as DeckId;
      if (deckId !== source.deck || rawCol !== source.col) {
        const deckSnap = decks.find((d) => d.deck_id === deckId);
        const firstEmpty = deckSnap?.columns[rawCol]?.slots.find((s) => s.state === "empty");
        if (firstEmpty) {
          return {
            deck: deckId,
            col: rawCol,
            slot: firstEmpty.slot_order,
            isSwap: false,
          };
        }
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

const FOUR_DECK_COMPACT_STORAGE_KEY = "mashedup.fourDeckCompact";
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

function readInitialFourDeckCompact(): boolean {
  try {
    const raw = window.localStorage.getItem(FOUR_DECK_COMPACT_STORAGE_KEY);
    if (raw === "false") return false;
    if (raw === "true") return true;
  } catch {
    // Ignore storage errors
  }
  return true;
}

interface PerformanceViewProps {
  decks: DeckSnapshot[];
  fxUnits: FxUnitSnapshot[];
  deckCount: DeckCount;
  onChangeDeckCount: (count: DeckCount) => void;
  tracks: TrackDto[];
  masterDeck: DeckId;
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
    decks,
    fxUnits,
    deckCount,
    onChangeDeckCount,
    tracks,
    masterDeck,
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
    const [compact, setCompact] = useState<boolean>(readInitialFourDeckCompact);
    const [fxRackOpen, setFxRackOpen] = useState<boolean>(readInitialFxRackOpen);
    const [pickerTarget, setPickerTarget] = useState<SlotPickerTarget | null>(null);
    const [activeDrag, setActiveDrag] = useState<ActiveSlotDrag | null>(null);

    const decksRef = useRef(decks);
    decksRef.current = decks;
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
      (
        deck: DeckId,
        col: number,
        slot: SlotSnapshot,
        fallbackStem: StemType,
        e: React.PointerEvent
      ) => {
        if (e.button !== 0 || slot.state === "empty") return;

        stopSlotDrag(false);
        const source: SlotDragSource = {
          deck,
          col,
          slot: slot.slot_order,
          snapshot: slot,
          fallbackStem,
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
              decksRef.current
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
            decksRef.current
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
            hitTestSlotDragTarget(ev.clientX, ev.clientY, active.source, decksRef.current) ??
            active.target;
          const src = active.source;
          stopSlotDrag(true);

          if (!finalTarget) return;

          const sampleLabel = src.snapshot.label
            ? stripTrailingBarTag(src.snapshot.label)
            : "Sample";
          const locLabel =
            finalTarget.deck === src.deck
              ? `Lane ${finalTarget.col + 1} · #${finalTarget.slot + 1}`
              : `Deck ${finalTarget.deck} · Lane ${finalTarget.col + 1} · #${finalTarget.slot + 1}`;

          api
            .moveOrSwapSlot(
              src.deck,
              src.col,
              src.slot,
              finalTarget.deck,
              finalTarget.col,
              finalTarget.slot
            )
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

    const dragSourceByDeck = useMemo(() => {
      if (!activeDrag) return null;
      return {
        deck: activeDrag.source.deck,
        value: { col: activeDrag.source.col, slot: activeDrag.source.slot },
      };
    }, [activeDrag?.source.deck, activeDrag?.source.col, activeDrag?.source.slot]);

    const dragTargetByDeck = useMemo(() => {
      if (!activeDrag?.target) return null;
      return {
        deck: activeDrag.target.deck,
        value: {
          col: activeDrag.target.col,
          slot: activeDrag.target.slot,
          isSwap: activeDrag.target.isSwap,
        },
      };
    }, [
      activeDrag?.target?.deck,
      activeDrag?.target?.col,
      activeDrag?.target?.slot,
      activeDrag?.target?.isSwap,
    ]);

    const toggleCompact = useCallback(() => {
      setCompact((prev) => {
        const next = !prev;
        try {
          window.localStorage.setItem(FOUR_DECK_COMPACT_STORAGE_KEY, String(next));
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
          await api.loadSampleToSlot(target.deck, target.col, target.slot, sample.id);
          onNotify(
            `Loaded “${sample.label}” into Deck ${target.deck} · Col ${target.col + 1} · Slot ${target.slot + 1}`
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

    const layout: DeckLayoutVariant =
      deckCount === 2 ? "two-deck" : compact ? "four-compact" : "four-grid";

    const visibleDecks = useMemo(
      () => (deckCount === 2 ? decks.slice(0, 2) : decks),
      [decks, deckCount]
    );

    const hiddenActiveCount = useMemo(() => {
      if (deckCount !== 2) return 0;
      return decks
        .slice(2)
        .reduce(
          (acc, d) =>
            acc +
            d.columns.filter((c) => c.active_slot !== null || c.queued_slot !== null).length,
          0
        );
    }, [decks, deckCount]);

    const pickerDeck = useMemo(
      () => (pickerTarget ? decks.find((d) => d.deck_id === pickerTarget.deck) ?? null : null),
      [decks, pickerTarget]
    );

    return (
      <div className="flex min-h-0 flex-1 flex-col gap-2">
        <ScenesBar
          scenes={scenes}
          sets={sets}
          deckCount={deckCount}
          onChangeDeckCount={onChangeDeckCount}
          hiddenActiveCount={hiddenActiveCount}
          compactMode={compact}
          onToggleCompact={toggleCompact}
          fxRackOpen={fxRackOpen}
          onToggleFxRack={toggleFxRack}
          fxActiveCount={fxActiveCount}
          onScenesChanged={onScenesChanged}
          onSetsChanged={onSetsChanged}
          onNotify={onNotify}
        />

        {fxRackOpen && <FxRackBar fxUnits={fxUnits} deckCount={deckCount} />}

        <div
          className={cn(
            "grid min-h-0 flex-1 gap-2",
            layout === "two-deck" && "grid-cols-1 md:grid-cols-2 md:grid-rows-1",
            layout === "four-compact" &&
              "grid-cols-1 md:grid-cols-2 xl:grid-cols-4 xl:grid-rows-1",
            layout === "four-grid" && "grid-cols-1 lg:min-h-[480px] lg:grid-cols-2 lg:grid-rows-2"
          )}
        >
          {visibleDecks.map((deck, deckIdx) => (
            <RemixDeck
              key={deck.deck_id}
              deck={deck}
              deckIdx={deckIdx}
              tracks={tracks}
              layout={layout}
              masterDeck={masterDeck}
              masterBpm={masterBpm}
              masterCamelot={masterCamelot}
              onOpenSamplePicker={setPickerTarget}
              onOpenPrep={onOpenPrep}
              onNotify={onNotify}
              dragSourceSlot={
                dragSourceByDeck?.deck === deck.deck_id ? dragSourceByDeck.value : null
              }
              dragTargetSlot={
                dragTargetByDeck?.deck === deck.deck_id ? dragTargetByDeck.value : null
              }
              onSlotPointerDown={handleSlotPointerDown}
            />
          ))}
        </div>

        {activeDrag && (() => {
          const { source, target } = activeDrag;
          const primaryStem = source.snapshot.stem_type ?? source.fallbackStem;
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
            ? `${target.isSwap ? "Swap ↔" : "Move →"} ${
                target.deck === source.deck ? "" : `Deck ${target.deck} · `
              }Lane ${target.col + 1} · #${target.slot + 1}`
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
                  L{source.col + 1}·#{source.slot + 1}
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
          deck={pickerDeck}
          cuePreviewLoopId={cuePreviewLoopId}
          onClose={() => setPickerTarget(null)}
          onPickSample={handlePickSample}
          onPrepareSongForSlot={onPrepareSongForSlot}
        />
      </div>
    );
  }
);
