import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Music2 } from "lucide-react";
import { api, artworkUrl } from "@/api";
import {
  hitTestDeckDropTarget,
  type ActiveLibraryDrag,
  type LibraryDragPayload,
} from "@/lib/libraryDrag";
import { cn } from "@/lib/utils";
import {
  STEM_META,
  canonicalizeActiveStems,
  isMultiStemSelection,
  type DeckCount,
  type DeckId,
  type DeckLayoutVariant,
  type DeckSnapshot,
  type FxUnitSnapshot,
  type IngestJobDto,
  type MashupSceneDto,
  type MashupSetDto,
  type SamplePackDto,
  type TrackDto,
} from "@/types";
import { FxRackBar } from "./FxRackBar";
import { LibraryView, type LibraryDockMode } from "./LibraryView";
import { RemixDeck } from "./RemixDeck";
import { ScenesBar } from "./ScenesBar";

const FOUR_DECK_COMPACT_STORAGE_KEY = "mashedup.fourDeckCompact";
const FX_RACK_OPEN_STORAGE_KEY = "mashedup.fxRackOpen";
const DOCK_MODE_STORAGE_KEY = "mashedup.libraryDockMode";
const DOCK_HEIGHT_STORAGE_KEY = "mashedup.libraryDockHeight";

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

const DEFAULT_SMALL_DOCK_HEIGHT = 172;
const MIN_DOCK_HEIGHT = 116;
const MAX_DOCK_HEIGHT = 520;
const COLLAPSE_DRAG_THRESHOLD = 84;
const MIN_DRAG_PREVIEW_HEIGHT = 48;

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

function readInitialDockMode(): LibraryDockMode {
  try {
    const raw = window.localStorage.getItem(DOCK_MODE_STORAGE_KEY);
    if (raw === "collapsed" || raw === "small" || raw === "large") return raw;
  } catch {
    // Ignore storage errors
  }
  return "collapsed";
}

function readInitialDockHeight(): number {
  try {
    const raw = Number(window.localStorage.getItem(DOCK_HEIGHT_STORAGE_KEY));
    if (Number.isFinite(raw) && raw >= MIN_DOCK_HEIGHT && raw <= MAX_DOCK_HEIGHT) {
      return Math.round(raw);
    }
  } catch {
    // Ignore storage errors
  }
  return DEFAULT_SMALL_DOCK_HEIGHT;
}

interface PerformanceViewProps {
  decks: DeckSnapshot[];
  fxUnits: FxUnitSnapshot[];
  deckCount: DeckCount;
  onChangeDeckCount: (count: DeckCount) => void;
  tracks: TrackDto[];
  samplePacks: SamplePackDto[];
  ingestJobs: IngestJobDto[];
  masterDeck: DeckId;
  masterBpm: number;
  masterCamelot: string;
  cuePreviewLoopId: string | null;
  trackPreviewTrackId: string | null;
  trackPreviewPlaying: boolean;
  scenes: MashupSceneDto[];
  sets: MashupSetDto[];
  onScenesChanged: (s: MashupSceneDto[]) => void;
  onSetsChanged: () => void;
  onRefreshLibrary: () => void;
  onOpenPrep: (trackId: string) => void;
  onNotify: (msg: string) => void;
}

const DECK_DROP_PILL_STYLES: Record<DeckId, string> = {
  A: "bg-blue-600 text-white",
  B: "bg-teal-600 text-white",
  C: "bg-amber-600 text-white",
  D: "bg-purple-600 text-white",
};

const DRAG_ACTIVATION_PX = 6;

const LibraryDragOverlay: React.FC<{
  drag: ActiveLibraryDrag | null;
  instantDeckSplit: boolean;
}> = ({ drag, instantDeckSplit }) => {
  if (!drag) return null;

  const vw = typeof window !== "undefined" ? window.innerWidth : 1440;
  const vh = typeof window !== "undefined" ? window.innerHeight : 900;
  const cardWidth = 272;
  const cardHeight = 56;
  const x = Math.min(Math.max(8, drag.pointerX + 14), Math.max(8, vw - cardWidth - 12));
  const y = Math.min(Math.max(8, drag.pointerY + 14), Math.max(8, vh - cardHeight - 12));

  if (drag.payload.kind === "track") {
    const { row, isReady, isIngesting } = drag.payload;
    const canInstantSplit = !isReady && !isIngesting && instantDeckSplit;
    const artSrc = artworkUrl(row.artwork_key);
    const metaParts = [
      row.artist,
      row.bpm ? `${Math.round(row.bpm)} BPM` : null,
      row.camelot_key,
    ].filter(Boolean);

    return (
      <div
        className="pointer-events-none fixed top-0 left-0 z-50 will-change-transform"
        style={{ transform: `translate3d(${x}px, ${y}px, 0)` }}
      >
        <div
          className={cn(
            "flex w-[272px] items-center gap-2.5 rounded-lg border bg-[#14151a]/95 px-2.5 py-2 shadow-2xl backdrop-blur-md",
            drag.hoverDeck
              ? isReady || isIngesting
                ? "border-sky-400/70 ring-1 ring-sky-400/40"
                : canInstantSplit
                  ? "border-emerald-400/70 ring-1 ring-emerald-400/40"
                  : "border-amber-400/60 ring-1 ring-amber-400/30"
              : "border-white/15"
          )}
        >
          {artSrc ? (
            <img
              src={artSrc}
              alt=""
              draggable={false}
              className="size-9 shrink-0 rounded bg-zinc-900 object-cover ring-1 ring-white/10"
            />
          ) : (
            <div className="flex size-9 shrink-0 items-center justify-center rounded bg-zinc-800 text-zinc-400 ring-1 ring-white/10">
              <Music2 className="size-4" />
            </div>
          )}

          <div className="min-w-0 flex-1">
            <div className="truncate text-xs font-semibold text-white">{row.title}</div>
            {metaParts.length > 0 && (
              <div className="truncate font-mono text-[10.5px] text-zinc-400">
                {metaParts.join(" · ")}
              </div>
            )}
          </div>

          {drag.hoverDeck ? (
            isReady || isIngesting ? (
              <span
                className={cn(
                  "shrink-0 rounded px-1.5 py-0.5 font-mono text-[10.5px] font-bold shadow-sm",
                  DECK_DROP_PILL_STYLES[drag.hoverDeck]
                )}
              >
                {isReady ? `→ ${drag.hoverDeck}` : `⏳ ${drag.hoverDeck}`}
              </span>
            ) : canInstantSplit ? (
              <span className="shrink-0 rounded border border-emerald-500/50 bg-emerald-500/20 px-1.5 py-0.5 font-mono text-[10.5px] font-bold text-emerald-300 shadow-sm">
                ⚡ {drag.hoverDeck}
              </span>
            ) : (
              <span className="shrink-0 rounded border border-amber-500/40 bg-amber-500/15 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-amber-300">
                Analyze first
              </span>
            )
          ) : (
            <span className="shrink-0 rounded border border-white/10 bg-white/5 px-1.5 py-0.5 font-mono text-[10px] text-zinc-400">
              {isReady || isIngesting ? "Deck" : canInstantSplit ? "⚡ Split" : "Unanalyzed"}
            </span>
          )}
        </div>
      </div>
    );
  }

  const { loop } = drag.payload;
  const meta = STEM_META[loop.stem_type] ?? STEM_META.melody;
  const loopActiveStems = canonicalizeActiveStems(loop.stem_type, loop.active_stems);
  const isMultiStem = isMultiStemSelection(loop.stem_type, loopActiveStems);
  const targetSlotNum =
    drag.hoverSlot && drag.hoverSlot.deck === drag.hoverDeck
      ? drag.hoverSlot.slot + 1
      : loop.slot_order + 1;

  return (
    <div
      className="pointer-events-none fixed top-0 left-0 z-50 will-change-transform"
      style={{ transform: `translate3d(${x}px, ${y}px, 0)` }}
    >
      <div
        className={cn(
          "flex w-[272px] items-center gap-2.5 rounded-lg border bg-[#14151a]/95 px-2.5 py-2 shadow-2xl backdrop-blur-md",
          drag.hoverDeck ? "border-sky-400/70 ring-1 ring-sky-400/40" : "border-white/15"
        )}
      >
        <span
          className="flex shrink-0 items-center gap-1 rounded border px-1.5 py-1 font-mono text-[10.5px] font-bold"
          style={{
            background: meta.bg,
            borderColor: meta.border,
            color: meta.color,
          }}
        >
          {meta.short}
          {isMultiStem && (
            <span className="inline-flex items-center gap-[2px]">
              {loopActiveStems.map((st) => (
                <span
                  key={st}
                  className="size-1.5 rounded-full"
                  style={{ backgroundColor: STEM_META[st].color }}
                />
              ))}
            </span>
          )}
        </span>

        <div className="min-w-0 flex-1">
          <div className="truncate text-xs font-semibold text-white">{loop.label}</div>
          <div className="truncate text-[10.5px] text-zinc-400">{loop.track_title}</div>
        </div>

        {drag.hoverDeck ? (
          <span
            className={cn(
              "shrink-0 rounded px-1.5 py-0.5 font-mono text-[10.5px] font-bold",
              DECK_DROP_PILL_STYLES[drag.hoverDeck]
            )}
          >
            {drag.hoverDeck} #{targetSlotNum}
          </span>
        ) : (
          <span className="shrink-0 rounded border border-white/10 bg-white/5 px-1.5 py-0.5 font-mono text-[10px] text-zinc-400">
            Slot
          </span>
        )}
      </div>
    </div>
  );
};

export const PerformanceView: React.FC<PerformanceViewProps> = React.memo(
  ({
    decks,
    fxUnits,
    deckCount,
    onChangeDeckCount,
    tracks,
    samplePacks,
    ingestJobs,
    masterDeck,
    masterBpm,
    masterCamelot,
    cuePreviewLoopId,
    trackPreviewTrackId,
    trackPreviewPlaying,
    scenes,
    sets,
    onScenesChanged,
    onSetsChanged,
    onRefreshLibrary,
    onOpenPrep,
    onNotify,
  }) => {
    const [compact, setCompact] = useState<boolean>(readInitialFourDeckCompact);
    const [fxRackOpen, setFxRackOpen] = useState<boolean>(readInitialFxRackOpen);
    const [dockMode, setDockMode] = useState<LibraryDockMode>(readInitialDockMode);
    const [dockHeight, setDockHeight] = useState<number>(readInitialDockHeight);
    const [dragPreviewHeight, setDragPreviewHeight] = useState<number | null>(null);
    const [isDraggingDock, setIsDraggingDock] = useState(false);
    const [activeDrag, setActiveDrag] = useState<ActiveLibraryDrag | null>(null);
    const [instantDeckSplit, setInstantDeckSplit] = useState(true);
    const [instantDeckFastMlx, setInstantDeckFastMlx] = useState(true);

    const dragStartYRef = useRef(0);
    const dragStartHeightRef = useRef(DEFAULT_SMALL_DOCK_HEIGHT);
    const dockModeRef = useRef<LibraryDockMode>(dockMode);
    dockModeRef.current = dockMode;
    const instantDeckSplitRef = useRef(instantDeckSplit);
    instantDeckSplitRef.current = instantDeckSplit;
    const instantDeckFastMlxRef = useRef(instantDeckFastMlx);
    instantDeckFastMlxRef.current = instantDeckFastMlx;
    const modeBeforeLargeRef = useRef<"collapsed" | "small">("small");
    const cleanupLibraryDragRef = useRef<(() => void) | null>(null);
    const pendingDeckLoadsRef = useRef<Map<string, { deckId: DeckId; title: string }>>(new Map());

    useEffect(() => {
      let cancelled = false;
      api
        .getStemSeparatorSettings()
        .then((st) => {
          if (cancelled) return;
          setInstantDeckSplit(st.instant_deck_split ?? true);
          setInstantDeckFastMlx(st.instant_deck_fast_mlx ?? true);
        })
        .catch(() => {});

      const onChanged = (ev: Event) => {
        const detail = (ev as CustomEvent<{
          instant_deck_split?: boolean;
          instant_deck_fast_mlx?: boolean;
        }>).detail;
        if (!detail) return;
        if (typeof detail.instant_deck_split === "boolean") {
          setInstantDeckSplit(detail.instant_deck_split);
        }
        if (typeof detail.instant_deck_fast_mlx === "boolean") {
          setInstantDeckFastMlx(detail.instant_deck_fast_mlx);
        }
      };
      window.addEventListener("mashedup:stem-settings-changed", onChanged);
      return () => {
        cancelled = true;
        window.removeEventListener("mashedup:stem-settings-changed", onChanged);
      };
    }, []);

    const updateDockMode = useCallback((next: LibraryDockMode) => {
      if (next === "large" && dockModeRef.current !== "large") {
        modeBeforeLargeRef.current =
          dockModeRef.current === "collapsed" ? "collapsed" : "small";
      }
      setDockMode(next);
      try {
        window.localStorage.setItem(DOCK_MODE_STORAGE_KEY, next);
      } catch {
        // Ignore storage errors
      }
    }, []);

    // Clean up any in-progress library drag if PerformanceView unmounts
    useEffect(() => {
      return () => {
        cleanupLibraryDragRef.current?.();
      };
    }, []);

    // Auto-load tracks onto the deck they were dropped on once background stem analysis completes
    useEffect(() => {
      const pending = pendingDeckLoadsRef.current;
      if (pending.size === 0) return;

      for (const [filePath, target] of Array.from(pending.entries())) {
        const readyTrack = tracks.find(
          (t) => t.file_path === filePath && t.analysis_status === "ready"
        );
        if (readyTrack) {
          pending.delete(filePath);
          void api
            .loadTrackToDeck(target.deckId, readyTrack.id)
            .then((count) => {
              onNotify(
                `Loaded ${count} stem loops from "${target.title}" into Deck ${target.deckId}`
              );
            })
            .catch((err) => {
              onNotify(`Load failed: ${String(err)}`);
            });
          continue;
        }

        const hasActiveJob = ingestJobs.some(
          (j) =>
            j.file_path === filePath && (j.status === "queued" || j.status === "processing")
        );
        const hasErrorJob = ingestJobs.some(
          (j) => j.file_path === filePath && j.status === "error"
        );
        if (!hasActiveJob && hasErrorJob) {
          pending.delete(filePath);
          onNotify(`Stem analysis failed for "${target.title}"`);
        }
      }
    }, [tracks, ingestJobs, onNotify]);

    const handleStartLibraryDrag = useCallback(
      (payload: LibraryDragPayload, e: React.PointerEvent) => {
        if (e.button !== 0) return;
        const target = e.target as HTMLElement | null;
        if (target?.closest('button, a, input, select, textarea, [data-no-drag="true"]')) {
          return;
        }

        // Tear down any stale drag session first
        cleanupLibraryDragRef.current?.();

        const startX = e.clientX;
        const startY = e.clientY;
        let activated = false;
        let expandedBeforeDrag = false;
        let latestHoverDeck: DeckId | null = null;
        let latestHoverSlot: ActiveLibraryDrag["hoverSlot"] = null;

        const clearPendingForDeck = (deckId: DeckId) => {
          for (const [fp, entry] of Array.from(pendingDeckLoadsRef.current.entries())) {
            if (entry.deckId === deckId) {
              pendingDeckLoadsRef.current.delete(fp);
            }
          }
        };

        const suppressNextClick = () => {
          const blocker = (clickEvent: MouseEvent) => {
            clickEvent.preventDefault();
            clickEvent.stopPropagation();
          };
          window.addEventListener("click", blocker, true);
          window.setTimeout(() => {
            window.removeEventListener("click", blocker, true);
          }, 120);
        };

        const cleanup = () => {
          window.removeEventListener("pointermove", onMove);
          window.removeEventListener("pointerup", onUp);
          window.removeEventListener("pointercancel", onCancel);
          window.removeEventListener("keydown", onKeyDown);
          window.removeEventListener("blur", cancelDrag);
          document.body.style.cursor = "";
          cleanupLibraryDragRef.current = null;
        };

        const cancelDrag = () => {
          cleanup();
          if (activated) {
            setActiveDrag(null);
            if (expandedBeforeDrag) {
              setDockMode("large");
            }
          }
        };

        const onKeyDown = (ev: KeyboardEvent) => {
          if (ev.key === "Escape") {
            ev.preventDefault();
            cancelDrag();
          }
        };

        const onMove = (ev: PointerEvent) => {
          if (!activated) {
            if (Math.hypot(ev.clientX - startX, ev.clientY - startY) < DRAG_ACTIVATION_PX) {
              return;
            }
            activated = true;
            document.body.style.cursor = "grabbing";
            if (dockModeRef.current === "large") {
              expandedBeforeDrag = true;
              setDockMode("small");
            }
          }

          const hit = hitTestDeckDropTarget(ev.clientX, ev.clientY, payload);
          const stableSlot =
            hit.hoverSlot &&
            latestHoverSlot &&
            hit.hoverSlot.deck === latestHoverSlot.deck &&
            hit.hoverSlot.stem === latestHoverSlot.stem &&
            hit.hoverSlot.slot === latestHoverSlot.slot
              ? latestHoverSlot
              : hit.hoverSlot;
          latestHoverDeck = hit.hoverDeck;
          latestHoverSlot = stableSlot;
          setActiveDrag({
            payload,
            pointerX: ev.clientX,
            pointerY: ev.clientY,
            hoverDeck: hit.hoverDeck,
            hoverSlot: stableSlot,
          });
        };

        const onUp = (ev: PointerEvent) => {
          cleanup();
          if (!activated) return;

          suppressNextClick();
          const finalHit = hitTestDeckDropTarget(ev.clientX, ev.clientY, payload);
          const dropDeck = finalHit.hoverDeck ?? latestHoverDeck;
          const dropSlot = finalHit.hoverSlot ?? latestHoverSlot;
          setActiveDrag(null);

          if (!dropDeck) {
            if (expandedBeforeDrag) {
              setDockMode("large");
            }
            return;
          }

          if (
            payload.kind === "track" &&
            !payload.isReady &&
            !payload.isIngesting &&
            !instantDeckSplitRef.current
          ) {
            if (expandedBeforeDrag) {
              setDockMode("large");
            }
            onNotify(
              `"${payload.row.title}" has no extracted stems yet — click Analyze in Library or enable Drop-and-Play in Settings → Stem Separation`
            );
            return;
          }

          if (expandedBeforeDrag) {
            const restoreMode = modeBeforeLargeRef.current;
            setDockMode(restoreMode);
            try {
              window.localStorage.setItem(DOCK_MODE_STORAGE_KEY, restoreMode);
            } catch {
              // Ignore storage errors
            }
          }

          if (payload.kind === "track") {
            const { row, isReady, isIngesting } = payload;
            clearPendingForDeck(dropDeck);

            if (isReady && row.track_id) {
              void api
                .loadTrackToDeck(dropDeck, row.track_id)
                .then((count) => {
                  onNotify(`Loaded ${count} stem loops from "${row.title}" into Deck ${dropDeck}`);
                })
                .catch((err) => {
                  onNotify(`Load error: ${String(err)}`);
                });
            } else if (isIngesting) {
              pendingDeckLoadsRef.current.set(row.file_path, {
                deckId: dropDeck,
                title: row.title,
              });
              onNotify(`"${row.title}" is analyzing — will load into Deck ${dropDeck} when ready`);
            } else if (instantDeckSplitRef.current) {
              const useFastMlx = instantDeckFastMlxRef.current;
              pendingDeckLoadsRef.current.set(row.file_path, {
                deckId: dropDeck,
                title: row.title,
              });
              void api
                .enqueueIngest([row.file_path], false, {
                  backendOverride: useFastMlx ? "local_mlx_fast" : null,
                  quickMode: useFastMlx,
                })
                .then(() => {
                  onNotify(
                    `Splitting "${row.title}" via ${useFastMlx ? "MLX Fast (~4–6s)" : "active stem engine"} — will load into Deck ${dropDeck} automatically`
                  );
                })
                .catch((err) => {
                  pendingDeckLoadsRef.current.delete(row.file_path);
                  onNotify(`Instant split failed: ${String(err)}`);
                });
            }
            return;
          }

          const { loop } = payload;
          const slotIdx =
            dropSlot && dropSlot.deck === dropDeck && dropSlot.stem === loop.stem_type
              ? dropSlot.slot
              : loop.slot_order;
          void api
            .loadLoopToSlot(dropDeck, slotIdx, loop.id)
            .then(() => {
              onNotify(
                `Loaded "${loop.label}" → Deck ${dropDeck} ${loop.stem_type.toUpperCase()} #${slotIdx + 1}`
              );
            })
            .catch((err) => {
              onNotify(`Drop load failed: ${String(err)}`);
            });
        };

        const onCancel = () => {
          cancelDrag();
        };

        cleanupLibraryDragRef.current = cleanup;
        window.addEventListener("pointermove", onMove);
        window.addEventListener("pointerup", onUp);
        window.addEventListener("pointercancel", onCancel);
        window.addEventListener("keydown", onKeyDown);
        window.addEventListener("blur", cancelDrag);
      },
      [onNotify]
    );

    const handleTrackLoadedFromDock = useCallback(() => {
      // Automatically return to the previous dock state (small or closed bar) after picking a track in Large mode
      setDockMode((prev) => {
        if (prev === "large") {
          const restoreMode = modeBeforeLargeRef.current;
          try {
            window.localStorage.setItem(DOCK_MODE_STORAGE_KEY, restoreMode);
          } catch {
            // Ignore
          }
          return restoreMode;
        }
        return prev;
      });
    }, []);

    // Press Escape while expanded to return to previous dock state (small or closed bar)
    useEffect(() => {
      if (dockMode !== "large") return;
      const onKeyDown = (e: KeyboardEvent) => {
        if (e.key === "Escape" && !e.defaultPrevented) {
          updateDockMode(modeBeforeLargeRef.current);
        }
      };
      window.addEventListener("keydown", onKeyDown);
      return () => window.removeEventListener("keydown", onKeyDown);
    }, [dockMode, updateDockMode]);

    // Smooth vertical drag-to-resize (pull up to expand to Large, pull down to close to single bar)
    const handleStartResize = useCallback(
      (e: React.PointerEvent<HTMLDivElement>) => {
        if (e.button !== 0) return;
        e.preventDefault();
        dragStartYRef.current = e.clientY;
        dragStartHeightRef.current = dockHeight;
        setIsDraggingDock(true);
        setDragPreviewHeight(dockHeight);

        const onMove = (ev: PointerEvent) => {
          const delta = dragStartYRef.current - ev.clientY;
          const previewH = Math.max(
            MIN_DRAG_PREVIEW_HEIGHT,
            Math.min(MAX_DOCK_HEIGHT, Math.round(dragStartHeightRef.current + delta))
          );
          setDragPreviewHeight(previewH);
        };

        const onUp = (ev: PointerEvent) => {
          const delta = dragStartYRef.current - ev.clientY;
          const rawH = Math.round(dragStartHeightRef.current + delta);
          setIsDraggingDock(false);
          setDragPreviewHeight(null);

          // Dragging very low collapses to the single bar; dragging very high snaps into Large mode
          if (rawH <= COLLAPSE_DRAG_THRESHOLD) {
            updateDockMode("collapsed");
          } else if (rawH >= MAX_DOCK_HEIGHT - 16) {
            updateDockMode("large");
          } else {
            const finalH = Math.max(MIN_DOCK_HEIGHT, Math.min(MAX_DOCK_HEIGHT, rawH));
            setDockHeight(finalH);
            try {
              window.localStorage.setItem(DOCK_HEIGHT_STORAGE_KEY, String(finalH));
            } catch {
              // Ignore
            }
          }
          window.removeEventListener("pointermove", onMove);
          window.removeEventListener("pointerup", onUp);
          window.removeEventListener("pointercancel", onUp);
        };

        window.addEventListener("pointermove", onMove);
        window.addEventListener("pointerup", onUp);
        window.addEventListener("pointercancel", onUp);
      },
      [dockHeight, updateDockMode]
    );

    // Pull upward on the closed single bar to smoothly drag the library open
    const handleDragOpenFromCollapsed = useCallback(
      (e: React.PointerEvent<HTMLDivElement>) => {
        if (e.button !== 0) return;
        const target = e.target as HTMLElement | null;
        if (target?.closest("button, a, input, select, textarea")) return;

        const startY = e.clientY;
        let pulledOpen = false;

        const suppressNextClick = () => {
          const blocker = (clickEvent: MouseEvent) => {
            clickEvent.preventDefault();
            clickEvent.stopPropagation();
          };
          window.addEventListener("click", blocker, true);
          window.setTimeout(() => {
            window.removeEventListener("click", blocker, true);
          }, 120);
        };

        const onMove = (ev: PointerEvent) => {
          const deltaUp = startY - ev.clientY;
          if (!pulledOpen) {
            if (deltaUp < 20) return;
            pulledOpen = true;
            setIsDraggingDock(true);
            setDockMode("small");
          }
          const previewH = Math.max(
            MIN_DRAG_PREVIEW_HEIGHT,
            Math.min(MAX_DOCK_HEIGHT, Math.round(36 + deltaUp))
          );
          setDragPreviewHeight(previewH);
        };

        const onUp = (ev: PointerEvent) => {
          window.removeEventListener("pointermove", onMove);
          window.removeEventListener("pointerup", onUp);
          window.removeEventListener("pointercancel", onUp);

          if (!pulledOpen) return;

          suppressNextClick();
          const deltaUp = startY - ev.clientY;
          const rawH = Math.round(36 + deltaUp);
          setIsDraggingDock(false);
          setDragPreviewHeight(null);

          if (rawH <= COLLAPSE_DRAG_THRESHOLD) {
            updateDockMode("collapsed");
          } else if (rawH >= MAX_DOCK_HEIGHT - 16) {
            updateDockMode("large");
          } else {
            const finalH = Math.max(MIN_DOCK_HEIGHT, Math.min(MAX_DOCK_HEIGHT, rawH));
            setDockHeight(finalH);
            updateDockMode("small");
            try {
              window.localStorage.setItem(DOCK_HEIGHT_STORAGE_KEY, String(finalH));
            } catch {
              // Ignore
            }
          }
        };

        window.addEventListener("pointermove", onMove);
        window.addEventListener("pointerup", onUp);
        window.addEventListener("pointercancel", onUp);
      },
      [updateDockMode]
    );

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

    const isLargeDock = dockMode === "large";

    return (
      <div className="flex min-h-0 flex-1 flex-col gap-1.5">
        {/* Top Decks + Scenes (kept mounted while hidden in Large library mode for <1 frame toggle!) */}
        <div className={isLargeDock ? "hidden" : "flex min-h-0 flex-1 flex-col gap-2"}>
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
            {visibleDecks.map((deck, deckIdx) => {
              const isDeckTarget = activeDrag?.hoverDeck === deck.deck_id;
              const dropTargetKind = !isDeckTarget
                ? null
                : activeDrag.payload.kind === "loop"
                  ? "loop"
                  : activeDrag.payload.isReady
                    ? "load"
                    : activeDrag.payload.isIngesting
                      ? "pending"
                      : instantDeckSplit
                        ? "instant"
                        : "unanalyzed";
              const dropTargetTitle = !isDeckTarget
                ? null
                : activeDrag.payload.kind === "track"
                  ? activeDrag.payload.row.title
                  : activeDrag.payload.loop.label;
              const dropTargetSlot =
                isDeckTarget &&
                activeDrag.hoverSlot &&
                activeDrag.hoverSlot.deck === deck.deck_id
                  ? activeDrag.hoverSlot
                  : null;

              return (
                <RemixDeck
                  key={deck.deck_id}
                  deck={deck}
                  deckIdx={deckIdx}
                  tracks={tracks}
                  layout={layout}
                  masterDeck={masterDeck}
                  masterBpm={masterBpm}
                  masterCamelot={masterCamelot}
                  onOpenPrep={onOpenPrep}
                  onNotify={onNotify}
                  isDropTarget={isDeckTarget}
                  dropTargetKind={dropTargetKind}
                  dropTargetTitle={dropTargetTitle}
                  dropTargetSlot={dropTargetSlot}
                />
              );
            })}
          </div>
        </div>

        {/* Bottom-Docked Expandable Library Browser */}
        <div
          style={
            dockMode === "small"
              ? { height: `${dragPreviewHeight ?? dockHeight}px` }
              : undefined
          }
          className={cn(
            "flex shrink-0 flex-col",
            isLargeDock && "min-h-0 flex-1",
            isDraggingDock && "select-none",
            isDraggingDock &&
              dragPreviewHeight !== null &&
              dragPreviewHeight <= COLLAPSE_DRAG_THRESHOLD &&
              "opacity-65 transition-opacity"
          )}
        >
          {/* Draggable Resize Handle (visible in Small mode; drag down to close, up/double-click for Large) */}
          {dockMode === "small" && (
            <div
              onPointerDown={handleStartResize}
              onDoubleClick={() => updateDockMode("large")}
              title="Drag up/down to resize · Drag down to close · Double-click for Large"
              className="group flex h-2.5 shrink-0 cursor-ns-resize items-center justify-center"
            >
              <div
                className={cn(
                  "h-1 w-12 rounded-full transition-colors",
                  isDraggingDock &&
                    dragPreviewHeight !== null &&
                    dragPreviewHeight <= COLLAPSE_DRAG_THRESHOLD
                    ? "bg-amber-400"
                    : isDraggingDock
                      ? "bg-[#3b82f6]"
                      : "bg-white/15 group-hover:bg-white/35"
                )}
              />
            </div>
          )}

          <LibraryView
            tracks={tracks}
            samplePacks={samplePacks}
            ingestJobs={ingestJobs}
            deckCount={deckCount}
            masterCamelot={masterCamelot}
            cuePreviewLoopId={cuePreviewLoopId}
            trackPreviewTrackId={trackPreviewTrackId}
            trackPreviewPlaying={trackPreviewPlaying}
            onRefreshLibrary={onRefreshLibrary}
            onOpenPrep={onOpenPrep}
            onNotify={onNotify}
            dockMode={dockMode}
            onChangeDockMode={updateDockMode}
            onCollapsedBarPointerDown={handleDragOpenFromCollapsed}
            onTrackLoaded={handleTrackLoadedFromDock}
            onStartDrag={handleStartLibraryDrag}
          />
        </div>

        <LibraryDragOverlay drag={activeDrag} instantDeckSplit={instantDeckSplit} />
      </div>
    );
  }
);
