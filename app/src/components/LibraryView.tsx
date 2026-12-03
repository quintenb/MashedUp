import React, {
  useCallback,
  useDeferredValue,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  ArrowDown,
  ArrowUp,
  ChevronDown,
  ChevronRight,
  ChevronUp,
  CircleDot,
  Cpu,
  Disc3,
  Drum,
  FileAudio,
  Headphones,
  Layers,
  Library,
  Loader2,
  Maximize2,
  Minimize2,
  MoreHorizontal,
  Music2,
  Package,
  Pause,
  Pencil,
  Piano,
  Play,
  Plus,
  RefreshCw,
  Search,
  Sliders,
  Sparkles,
  Square,
  Trash2,
  Wand2,
  X,
  Zap,
} from "lucide-react";
import { api, artworkUrl, isTauri } from "@/api";
import { Fader } from "@/components/audio-ui/fader";
import { Led } from "@/components/audio-ui/led";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
} from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";
import { Toggle } from "@/components/ui/toggle";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import {
  flattenFolderTree,
  parseArrowDirection,
  scrollVirtualIndexIntoView,
  stepGridIndex,
  stepListIndex,
} from "@/lib/keyboardSelection";
import { hasOpenOverlay, isTextEntryTarget } from "@/lib/keyboardShortcuts";
import { cn } from "@/lib/utils";
import type { LibraryDragPayload } from "@/lib/libraryDrag";
import { AddToSamplePackSubMenu } from "./AddToSamplePackMenu";
import { RecordingsView } from "./RecordingsView";
import { SamplePacksView } from "./SamplePacksView";
import { SampleSetsView } from "./SampleSetsView";
import { SlotMidiRoll } from "./SlotMidiRoll";
import {
  CAMELOT_COLORS,
  STEM_META,
  TRACK_COLOR_PALETTE,
  camelotSemitoneDistance,
  canonicalizeActiveStems,
  formatActiveStemsShort,
  getBlockSlotNumber,
  isBpmWithinTolerance,
  isCamelotAdjacent,
  isMultiStemSelection,
  normalizeStemType,
  resolveSampleAccentColor,
  type FolderNodeDto,
  type IngestJobDto,
  type LaneSnapshot,
  type LibraryRowDto,
  type LoopDto,
  type MashupSetDto,
  type MidiClipDto,
  type RecordingDto,
  type SamplePackDto,
  type StemType,
  type TrackDto,
  type VisibleLaneCount,
} from "@/types";

export type LibraryDockMode = "collapsed" | "small" | "large";

interface LibraryViewProps {
  isActive?: boolean;
  lanes?: LaneSnapshot[];
  tracks: TrackDto[];
  sets?: MashupSetDto[];
  activeSetId?: string | null;
  samplePacks?: SamplePackDto[];
  recordings?: RecordingDto[];
  recording?: boolean;
  ingestJobs: IngestJobDto[];
  visibleLaneCount: VisibleLaneCount;
  masterBpm: number;
  masterCamelot: string;
  cuePreviewLoopId: string | null;
  trackPreviewTrackId: string | null;
  trackPreviewPlaying: boolean;
  trackPreviewDurationSec?: number;
  requestedSource?: { kind: "recordings"; seq: number } | null;
  onRefreshLibrary: () => void;
  onRefreshRecordings?: () => Promise<void> | void;
  onActiveSetChange?: (id: string | null) => void;
  onSetsChanged?: () => void;
  onSwitchToLive?: () => void;
  onEditSample?: (loopId: string, trackId: string) => void;
  onCreateMidiTrack?: () => void;
  onEditMidiClip?: (clipId: string) => void;
  onOpenPrep: (trackId: string) => void;
  onOpenSongForPrepare?: (filePath: string) => void;
  onNotify: (msg: string) => void;
  /** When embedded at the bottom of PerformanceView, controls compact/large/collapsed dock presentation. */
  dockMode?: LibraryDockMode;
  onChangeDockMode?: (mode: LibraryDockMode) => void;
  /** Allows dragging upward on the closed single bar to pull the library open. */
  onCollapsedBarPointerDown?: (e: React.PointerEvent<HTMLDivElement>) => void;
  /** Called right after a track or loop is loaded into the sample bank. */
  onTrackLoaded?: () => void;
  /** Starts a pointer-driven drag from a track or loop row onto the Sample Bank. */
  onStartDrag?: (payload: LibraryDragPayload, e: React.PointerEvent) => void;
}

type LibrarySource =
  | { kind: "folder"; path: string; name: string }
  | { kind: "pack"; packId: string; name: string }
  | { kind: "packs" }
  | { kind: "sets" }
  | { kind: "recordings" }
  | { kind: "analyzed" }
  | { kind: "all" }
  | { kind: "loops" }
  | { kind: "midi" };

type LibraryKeyboardPane = "sidebar" | "content";

interface LibrarySidebarItem {
  key: string;
  source: LibrarySource;
  folderNode?: FolderNodeDto;
}

type SortField = "title" | "color" | "artist" | "time" | "bpm" | "key" | "added";
type SortDir = "asc" | "desc";

const SELECTED_SOURCE_STORAGE_KEY = "mashedup.library.selectedSource";
const EXPANDED_FOLDERS_STORAGE_KEY = "mashedup.library.expandedFolders";

/** Reused collator: ~50x faster than calling String.prototype.localeCompare with options per comparison. */
const SORT_COLLATOR = new Intl.Collator(undefined, { sensitivity: "base" });

/**
 * Shared client-side cache across docked LibraryView (PerformanceView) and full Library tab (App.tsx)
 * so opening/switching tabs or folders renders immediately on frame 0 without duplicate IPC scans.
 */
let cachedRootFolders: FolderNodeDto[] | null = null;
const cachedSubfoldersByPath = new Map<string, FolderNodeDto[]>();
const cachedRowsBySourceKey = new Map<string, LibraryRowDto[]>();
const inFlightRowsBySourceKey = new Map<string, Promise<LibraryRowDto[]>>();

function sourceCacheKey(source: LibrarySource): string {
  switch (source.kind) {
    case "folder":
      return `folder:${source.path}`;
    case "pack":
      return `pack:${source.packId}`;
    case "packs":
      return "packs";
    case "sets":
      return "sets";
    case "recordings":
      return "recordings";
    case "analyzed":
      return "analyzed";
    case "all":
      return "all";
    case "loops":
      return "loops";
    case "midi":
      return "midi";
  }
}

function fetchRowsForSource(source: LibrarySource): Promise<LibraryRowDto[]> {
  const key = sourceCacheKey(source);
  const existing = inFlightRowsBySourceKey.get(key);
  if (existing) return existing;

  const promise = (async () => {
    let fetched: LibraryRowDto[];
    if (source.kind === "folder") {
      fetched = await api.scanFolderTracks(source.path, true);
    } else if (source.kind === "pack") {
      fetched = await api.listPackLibraryRows(source.packId);
    } else {
      const allRows = await api.listLibraryRows();
      cachedRowsBySourceKey.set("all", allRows);
      cachedRowsBySourceKey.set(
        "analyzed",
        allRows.filter((r) => r.analysis_status === "ready")
      );
      fetched =
        source.kind === "analyzed"
          ? cachedRowsBySourceKey.get("analyzed")!
          : allRows;
    }
    cachedRowsBySourceKey.set(key, fetched);
    return fetched;
  })().finally(() => {
    inFlightRowsBySourceKey.delete(key);
  });

  inFlightRowsBySourceKey.set(key, promise);
  return promise;
}

interface IndexedLibraryRow {
  row: LibraryRowDto;
  titleLower: string;
  artistLower: string;
  keyLower: string;
  bpmStr: string;
  camelotSort: number;
}

interface VirtualRange {
  start: number;
  end: number;
}

/**
 * Lightweight zero-dependency fixed-height window virtualizer.
 * Only triggers a React re-render when the visible index range `[start, end)` actually changes.
 */
function useVirtualRange(
  scrollRef: React.RefObject<HTMLDivElement | null>,
  itemCount: number,
  rowHeight: number,
  overscan: number,
  enabled: boolean,
  onScrollCallback?: () => void
): {
  start: number;
  end: number;
  topSpacerHeight: number;
  bottomSpacerHeight: number;
} {
  const fallbackVisibleCount = Math.max(12, Math.ceil(520 / Math.max(1, rowHeight)) + overscan * 2);
  const [range, setRange] = useState<VirtualRange>(() => ({
    start: 0,
    end: Math.min(itemCount, fallbackVisibleCount),
  }));
  const onScrollCallbackRef = useRef(onScrollCallback);
  onScrollCallbackRef.current = onScrollCallback;

  useEffect(() => {
    if (!enabled) {
      setRange((prev) => {
        const nextEnd = Math.min(itemCount, fallbackVisibleCount);
        return prev.start === 0 && prev.end === nextEnd ? prev : { start: 0, end: nextEnd };
      });
      return;
    }
    const el = scrollRef.current;
    if (!el) return;

    const compute = () => {
      const scrollTop = el.scrollTop;
      const viewportH = el.clientHeight > 0 ? el.clientHeight : 520;
      const visibleCount = Math.ceil(viewportH / rowHeight);
      const rawStart = Math.floor(scrollTop / rowHeight) - overscan;
      const nextStart = Math.max(0, Math.min(rawStart, Math.max(0, itemCount - 1)));
      const nextEnd = Math.min(itemCount, nextStart + visibleCount + overscan * 2 + 1);
      setRange((prev) =>
        prev.start === nextStart && prev.end === nextEnd
          ? prev
          : { start: nextStart, end: nextEnd }
      );
    };

    compute();

    let rafId = 0;
    const handleScroll = () => {
      onScrollCallbackRef.current?.();
      if (rafId) return;
      rafId = window.requestAnimationFrame(() => {
        rafId = 0;
        compute();
      });
    };

    el.addEventListener("scroll", handleScroll, { passive: true });
    let ro: ResizeObserver | null = null;
    if (typeof ResizeObserver !== "undefined") {
      ro = new ResizeObserver(() => compute());
      ro.observe(el);
    }

    return () => {
      el.removeEventListener("scroll", handleScroll);
      if (rafId) window.cancelAnimationFrame(rafId);
      ro?.disconnect();
    };
  }, [scrollRef, itemCount, rowHeight, overscan, enabled]);

  const safeStart = Math.min(range.start, itemCount);
  const safeEnd = Math.min(Math.max(range.end, safeStart), itemCount);

  return {
    start: safeStart,
    end: safeEnd,
    topSpacerHeight: safeStart * rowHeight,
    bottomSpacerHeight: Math.max(0, (itemCount - safeEnd) * rowHeight),
  };
}

function camelotSortValue(code: string | null): number {
  if (!code) return 999;
  const m = /^(\d{1,2})([AB])$/i.exec(code.trim());
  if (!m) return 999;
  return Number(m[1]) * 2 + (m[2].toUpperCase() === "B" ? 1 : 0);
}

function formatDuration(sec: number): string {
  if (!Number.isFinite(sec) || sec <= 0) return "";
  const total = Math.round(sec);
  const m = Math.floor(total / 60);
  const s = total % 60;
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

function formatBpmCompact(bpm: number): string {
  const rounded = Math.round(bpm * 10) / 10;
  return Number.isInteger(rounded) ? String(rounded) : rounded.toFixed(1);
}

function formatBarsShort(beatCount: number, fallbackBarCount: number): string {
  const beats = beatCount > 0 ? beatCount : Math.max(1, fallbackBarCount) * 4;
  const bars = Number((beats / 4).toFixed(2));
  return `${bars}b`;
}

function formatAddedDate(iso: string | null): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  const dd = String(d.getDate()).padStart(2, "0");
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const yyyy = d.getFullYear();
  return `${dd}/${mm}/${yyyy}`;
}

function readStoredSource(): LibrarySource | null {
  try {
    const raw = window.localStorage.getItem(SELECTED_SOURCE_STORAGE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as LibrarySource;
    if (
      parsed &&
      (parsed.kind === "analyzed" ||
        parsed.kind === "all" ||
        parsed.kind === "loops" ||
        parsed.kind === "midi" ||
        parsed.kind === "packs" ||
        parsed.kind === "sets" ||
        parsed.kind === "recordings" ||
        (parsed.kind === "folder" && typeof parsed.path === "string") ||
        (parsed.kind === "pack" && typeof parsed.packId === "string"))
    ) {
      return parsed;
    }
  } catch {
    // Ignore storage errors
  }
  return null;
}

function readStoredExpanded(): Set<string> {
  try {
    const raw = window.localStorage.getItem(EXPANDED_FOLDERS_STORAGE_KEY);
    if (!raw) return new Set();
    const arr = JSON.parse(raw);
    if (Array.isArray(arr)) return new Set(arr.filter((x) => typeof x === "string"));
  } catch {
    // Ignore storage errors
  }
  return new Set();
}

/** Solid crisp folder icon matching macOS / djay Pro sidebar. */
const SolidFolderIcon: React.FC<{ className?: string }> = ({ className }) => (
  <svg
    viewBox="0 0 20 16"
    fill="currentColor"
    aria-hidden="true"
    className={cn("size-[15px] shrink-0", className)}
  >
    <path d="M1.8 1.5C0.81 1.5 0 2.31 0 3.3V13.7C0 14.69 0.81 15.5 1.8 15.5H18.2C19.19 15.5 20 14.69 20 13.7V5.3C20 4.31 19.19 3.5 18.2 3.5H9.6L7.95 1.88C7.62 1.63 7.21 1.5 6.8 1.5H1.8Z" />
  </svg>
);

const TrackArtworkThumb: React.FC<{
  artworkKey: string | null;
  title: string;
  compact?: boolean;
}> = React.memo(({ artworkKey, title, compact }) => {
  const [failed, setFailed] = useState(false);
  const src = !failed ? artworkUrl(artworkKey) : null;

  useEffect(() => {
    setFailed(false);
  }, [artworkKey]);

  const sizeClass = compact ? "size-[28px]" : "size-[40px]";

  if (!src) {
    return (
      <div
        className={cn(
          sizeClass,
          "flex shrink-0 items-center justify-center rounded-[2px] bg-gradient-to-br from-zinc-800 to-zinc-900 text-zinc-500 ring-1 ring-white/[0.07]"
        )}
      >
        <Music2 className={compact ? "size-3" : "size-4"} />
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
      className={cn(
        sizeClass,
        "pointer-events-none shrink-0 rounded-[2px] bg-zinc-900 object-cover ring-1 ring-white/[0.08]"
      )}
    />
  );
});

const ColorCell: React.FC<{
  color: string | null;
  isOpen: boolean;
  onToggleOpen: () => void;
  onSelectColor: (color: string | null) => void;
}> = ({ color, isOpen, onToggleOpen, onSelectColor }) => {
  const swatch = TRACK_COLOR_PALETTE.find((c) => c.id === color);

  return (
    <div
      data-no-drag="true"
      className="relative flex h-full items-center"
      onClick={(e) => e.stopPropagation()}
    >
      <button
        type="button"
        onClick={onToggleOpen}
        title={swatch ? `Color tag: ${swatch.label} (click to change)` : "Assign color tag"}
        className="group/color flex h-7 w-full items-center justify-start px-1.5"
      >
        {swatch ? (
          <span
            className="h-3.5 w-6 rounded-[3px] shadow-sm ring-1 ring-white/20 transition-transform group-hover/color:scale-105"
            style={{ backgroundColor: swatch.hex }}
          />
        ) : (
          <span className="h-3.5 w-6 rounded-[3px] border border-dashed border-transparent transition-colors group-hover/color:border-white/20" />
        )}
      </button>

      {isOpen && (
        <div className="absolute top-full left-0 z-30 mt-1 flex items-center gap-1 rounded-md border border-white/15 bg-[#1c1c20] p-1.5 shadow-xl">
          <button
            type="button"
            title="Clear color"
            onClick={() => onSelectColor(null)}
            className={cn(
              "flex size-5 items-center justify-center rounded-full border border-white/20 text-zinc-400 hover:bg-white/10 hover:text-white",
              !color && "ring-1 ring-white"
            )}
          >
            <X className="size-3" />
          </button>
          {TRACK_COLOR_PALETTE.map((c) => (
            <button
              key={c.id}
              type="button"
              title={c.label}
              onClick={() => onSelectColor(c.id)}
              className={cn(
                "size-4 rounded-full transition-transform hover:scale-115",
                color === c.id && "ring-2 ring-white ring-offset-1 ring-offset-[#1c1c20]"
              )}
              style={{ backgroundColor: c.hex }}
            />
          ))}
        </div>
      )}
    </div>
  );
};

interface FolderTreeNodeProps {
  node: FolderNodeDto;
  depth: number;
  isRoot: boolean;
  selectedPath: string | null;
  expanded: Set<string>;
  childrenMap: Record<string, FolderNodeDto[]>;
  loadingPaths: Set<string>;
  onSelect: (node: FolderNodeDto) => void;
  onToggleExpand: (node: FolderNodeDto) => void;
  onRemoveRoot: (path: string) => void;
}

const FolderTreeNode: React.FC<FolderTreeNodeProps> = ({
  node,
  depth,
  isRoot,
  selectedPath,
  expanded,
  childrenMap,
  loadingPaths,
  onSelect,
  onToggleExpand,
  onRemoveRoot,
}) => {
  const isSelected = selectedPath === node.path;
  const isExpanded = expanded.has(node.path);
  const children = childrenMap[node.path] ?? [];
  const isLoading = loadingPaths.has(node.path);

  return (
    <div>
      <div
        role="button"
        tabIndex={0}
        data-library-sidebar-key={`folder:${node.path}`}
        onClick={() => onSelect(node)}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            onSelect(node);
          }
        }}
        style={{ paddingLeft: `${6 + depth * 14}px` }}
        className={cn(
          "group flex h-[30px] cursor-pointer items-center gap-1.5 rounded-[6px] pr-2 text-[13px] transition-colors",
          isSelected
            ? "bg-[#3c3c41] text-white"
            : "text-[#e5e5ea] hover:bg-white/[0.06]",
          !node.exists && "opacity-50"
        )}
        title={node.path}
      >
        {node.has_children ? (
          <button
            type="button"
            aria-label={isExpanded ? `Collapse ${node.name}` : `Expand ${node.name}`}
            onClick={(e) => {
              e.stopPropagation();
              onToggleExpand(node);
            }}
            className="flex size-4 shrink-0 items-center justify-center rounded text-zinc-400 hover:text-white"
          >
            {isLoading ? (
              <Loader2 className="size-3 animate-spin" />
            ) : isExpanded ? (
              <ChevronDown className="size-3.5" />
            ) : (
              <ChevronRight className="size-3.5" />
            )}
          </button>
        ) : (
          <span className="inline-block size-4 shrink-0" />
        )}

        <SolidFolderIcon
          className={cn(
            "mr-0.5",
            isSelected ? "text-white" : "text-[#e5e5ea]"
          )}
        />

        <span className="min-w-0 flex-1 truncate leading-none">{node.name}</span>

        {isRoot && (
          <button
            type="button"
            title={`Remove "${node.name}" from My Files`}
            aria-label={`Remove ${node.name} from My Files`}
            onClick={(e) => {
              e.stopPropagation();
              onRemoveRoot(node.path);
            }}
            className="hidden size-4 shrink-0 items-center justify-center rounded text-zinc-400 hover:bg-white/15 hover:text-white group-hover:flex"
          >
            <X className="size-3" />
          </button>
        )}
      </div>

      {isExpanded && children.length > 0 && (
        <div className="mt-0.5 flex flex-col gap-0.5">
          {children.map((child) => (
            <FolderTreeNode
              key={child.path}
              node={child}
              depth={depth + 1}
              isRoot={false}
              selectedPath={selectedPath}
              expanded={expanded}
              childrenMap={childrenMap}
              loadingPaths={loadingPaths}
              onSelect={onSelect}
              onToggleExpand={onToggleExpand}
              onRemoveRoot={onRemoveRoot}
            />
          ))}
        </div>
      )}
    </div>
  );
};

interface TrackTableRowProps {
  row: LibraryRowDto;
  idx: number;
  isSmallDock: boolean;
  isSelected: boolean;
  isReady: boolean;
  isError: boolean;
  isIngesting: boolean;
  isPreviewing: boolean;
  isReselecting: boolean;
  isColorPickerOpen: boolean;
  isMenuOpen: boolean;
  masterCamelot: string;
  hasDrag: boolean;
  onSelect: (filePath: string) => void;
  onPreview: (row: LibraryRowDto) => void;
  onToggleColorPicker: (filePath: string) => void;
  onSelectColor: (filePath: string, color: string | null) => void;
  onAnalyze: (row: LibraryRowDto) => void;
  onOpenMenu: (filePath: string, anchorEl: HTMLButtonElement) => void;
  onContextMenuRow: (filePath: string, clientX: number, clientY: number) => void;
  onStartDrag?: (payload: LibraryDragPayload, e: React.PointerEvent) => void;
}

const TrackTableRow: React.FC<TrackTableRowProps> = React.memo(
  ({
    row,
    idx,
    isSmallDock,
    isSelected,
    isReady,
    isError,
    isIngesting,
    isPreviewing,
    isReselecting,
    isColorPickerOpen,
    isMenuOpen,
    masterCamelot,
    hasDrag,
    onSelect,
    onPreview,
    onToggleColorPicker,
    onSelectColor,
    onAnalyze,
    onOpenMenu,
    onContextMenuRow,
    onStartDrag,
  }) => {
    const keyColor = row.camelot_key
      ? CAMELOT_COLORS[row.camelot_key.toUpperCase()] ?? "#d4d4d8"
      : undefined;
    const adjacentToMaster = isCamelotAdjacent(row.camelot_key, masterCamelot);
    const semitones = adjacentToMaster
      ? 0
      : camelotSemitoneDistance(row.camelot_key, masterCamelot);
    const keyTooltip = row.camelot_key
      ? [
          row.camelot_key,
          row.musical_key,
          adjacentToMaster && row.camelot_key.toUpperCase() !== masterCamelot.toUpperCase()
            ? `Adjacent to ${masterCamelot} (0st)`
            : semitones !== null
              ? `${semitones >= 0 ? "+" : ""}${semitones}st vs ${masterCamelot}`
              : null,
        ]
          .filter(Boolean)
          .join(" · ")
      : undefined;

    return (
      <tr
        onClick={() => onSelect(row.file_path)}
        onDoubleClick={() => onPreview(row)}
        onContextMenu={(e) => {
          e.preventDefault();
          e.stopPropagation();
          onContextMenuRow(row.file_path, e.clientX, e.clientY);
        }}
        title="Click to open in Prepare Mode"
        className={cn(
          "group cursor-pointer transition-colors",
          isSmallDock ? "h-[34px]" : "h-[46px]",
          isSelected
            ? "bg-emerald-500/14 shadow-[inset_2px_0_0_#34d399]"
            : idx % 2 === 0
              ? "bg-[#0a0a0c] hover:bg-[#1a1b20]"
              : "bg-[#141417] hover:bg-[#1e1f25]"
        )}
      >
        {/* # / Audition Play */}
        <td className="w-[44px] px-2 text-center tabular-nums text-[13px] text-zinc-300">
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              onPreview(row);
            }}
            title={isPreviewing ? "Stop preview" : "Preview track"}
            className="mx-auto flex size-6 items-center justify-center rounded-full transition-colors hover:bg-white/10"
          >
            {isPreviewing ? (
              <Pause className="size-3.5 fill-current text-[#3b82f6]" />
            ) : (
              <>
                <span className="group-hover:hidden">{idx + 1}</span>
                <Play className="hidden size-3.5 fill-current text-white group-hover:block" />
              </>
            )}
          </button>
        </td>

        {/* Album Cover Art */}
        <td
          className={cn(
            "px-1.5 py-[2px]",
            isSmallDock ? "w-[40px]" : "w-[54px]"
          )}
        >
          <TrackArtworkThumb
            artworkKey={row.artwork_key}
            title={row.title}
            compact={isSmallDock}
          />
        </td>

        {/* Title */}
        <td className="max-w-0 px-3">
          <div className="flex min-w-0 items-center gap-2">
            <span
              className="truncate text-[13.5px] font-normal text-[#f2f2f5]"
              title={row.title}
            >
              {row.title}
            </span>
            {isReady && (
              <span
                title={`Stems ready · ${row.loop_count} loops`}
                className="inline-block size-1.5 shrink-0 rounded-full bg-emerald-400"
              />
            )}
            {isIngesting && (
              <Loader2
                className="size-3 shrink-0 animate-spin text-amber-400"
                aria-label="Analyzing stems"
              />
            )}
            {isError && !isIngesting && (
              <span
                title="Stem analysis failed — click Retry"
                className="inline-block size-1.5 shrink-0 rounded-full bg-red-400"
              />
            )}
          </div>
        </td>

        {/* Color Tag */}
        <td className="w-[62px] px-1">
          <ColorCell
            color={row.color}
            isOpen={isColorPickerOpen}
            onToggleOpen={() => onToggleColorPicker(row.file_path)}
            onSelectColor={(c) => onSelectColor(row.file_path, c)}
          />
        </td>

        {/* Artist */}
        <td className="max-w-0 px-3">
          <div
            className="truncate text-[13.5px] font-normal text-[#e2e2e7]"
            title={row.artist ?? undefined}
          >
            {row.artist ?? ""}
          </div>
        </td>

        {/* Time */}
        <td className="w-[70px] px-2.5 tabular-nums text-[13px] text-[#e2e2e7]">
          {formatDuration(row.duration_sec)}
        </td>

        {/* BPM */}
        <td
          className="w-[62px] px-2.5 tabular-nums text-[13px] text-[#e2e2e7]"
          title={
            row.bpm
              ? `${row.bpm.toFixed(1)} BPM${row.is_variable_bpm ? " (Dynamic)" : ""}${row.has_beatgrid ? " · Beatgrid synced" : ""}`
              : undefined
          }
        >
          {row.bpm ? Math.round(row.bpm) : ""}
        </td>

        {/* Key (Camelot color-coded!) */}
        <td
          className="w-[60px] px-2.5 font-medium tabular-nums text-[13px]"
          style={{ color: keyColor }}
          title={keyTooltip}
        >
          {row.camelot_key ?? ""}
        </td>

        {/* Added */}
        <td className="w-[96px] px-2.5 tabular-nums text-[13px] text-[#d4d4d8]">
          {formatAddedDate(row.added_at)}
        </td>

        {/* Compact MashedUp Sample Count / Prepare / Overflow Actions */}
        <td
          className="w-[128px] px-2 text-right"
          onClick={(e) => e.stopPropagation()}
          onDoubleClick={(e) => e.stopPropagation()}
        >
          <div className="flex items-center justify-end gap-1.5">
            {isIngesting ? (
              <span className="shrink-0 whitespace-nowrap font-mono text-[10px] font-semibold text-amber-300">
                STEMS…
              </span>
            ) : row.loop_count > 0 ? (
              <button
                type="button"
                onClick={() => onSelect(row.file_path)}
                title={`${row.loop_count} sample${row.loop_count === 1 ? "" : "s"} — click to open Prepare Mode`}
                className="h-5 shrink-0 whitespace-nowrap rounded border border-emerald-500/30 bg-emerald-500/10 px-1.5 font-mono text-[10px] font-medium text-emerald-300 transition-colors hover:bg-emerald-500/20"
              >
                {row.loop_count} {row.loop_count === 1 ? "sample" : "samples"}
              </button>
            ) : (
              <button
                type="button"
                onClick={() => onSelect(row.file_path)}
                className={cn(
                  "h-6 shrink-0 whitespace-nowrap rounded px-2 text-[11px] font-medium transition-colors",
                  isError
                    ? "bg-red-500/15 text-red-300 ring-1 ring-red-500/40 hover:bg-red-500/25"
                    : "bg-white/[0.04] text-zinc-400 opacity-0 group-hover:opacity-100 hover:bg-[#3b82f6] hover:text-white"
                )}
              >
                {isError ? "Retry" : "Prepare"}
              </button>
            )}

            <button
              type="button"
              aria-label={`Track options for ${row.title}`}
              aria-haspopup="menu"
              aria-expanded={isMenuOpen}
              title="Track options"
              onClick={(e) => {
                e.stopPropagation();
                onOpenMenu(row.file_path, e.currentTarget);
              }}
              className={cn(
                "flex size-6 shrink-0 items-center justify-center rounded text-zinc-400 transition-colors hover:bg-white/10 hover:text-white",
                isMenuOpen && "bg-white/10 text-white"
              )}
            >
              {isReselecting ? (
                <Loader2 className="size-3.5 animate-spin text-amber-400" />
              ) : (
                <MoreHorizontal className="size-3.5" />
              )}
            </button>
          </div>
        </td>
      </tr>
    );
  }
);

export const LibraryView: React.FC<LibraryViewProps> = React.memo(
  ({
    isActive = true,
    lanes = [],
    tracks,
    sets = [],
    activeSetId = null,
    samplePacks = [],
    recordings = [],
    recording = false,
    ingestJobs,
    visibleLaneCount,
    masterBpm,
    masterCamelot,
    cuePreviewLoopId,
    trackPreviewTrackId,
    trackPreviewPlaying,
    trackPreviewDurationSec = 0,
    requestedSource,
    onRefreshLibrary,
    onRefreshRecordings,
    onActiveSetChange,
    onSetsChanged,
    onSwitchToLive,
    onEditSample,
    onCreateMidiTrack,
    onEditMidiClip,
    onOpenPrep,
    onOpenSongForPrepare,
    onNotify,
    dockMode,
    onChangeDockMode,
    onCollapsedBarPointerDown,
    onTrackLoaded,
    onStartDrag,
  }) => {
    const isDocked = dockMode !== undefined;
    const isSmallDock = dockMode === "small";
    const isLargeDock = dockMode === "large";
    const isCollapsedDock = dockMode === "collapsed";
    const [rootFolders, setRootFolders] = useState<FolderNodeDto[]>(() => cachedRootFolders ?? []);
    const [foldersLoaded, setFoldersLoaded] = useState(() => cachedRootFolders !== null);
    const [expanded, setExpanded] = useState<Set<string>>(readStoredExpanded);
    const [childrenMap, setChildrenMap] = useState<Record<string, FolderNodeDto[]>>(() =>
      Object.fromEntries(cachedSubfoldersByPath.entries())
    );
    const [loadingSubfolders, setLoadingSubfolders] = useState<Set<string>>(new Set());
    const [source, setSource] = useState<LibrarySource>(() => readStoredSource() ?? { kind: "all" });

    // Track table state (seeded from shared cache so opening the library renders in <1 frame!)
    const [rows, setRows] = useState<LibraryRowDto[]>(() => {
      const initial = readStoredSource() ?? { kind: "all" };
      return cachedRowsBySourceKey.get(sourceCacheKey(initial)) ?? [];
    });
    const [loadingRows, setLoadingRows] = useState(false);
    const [selectedFilePath, setSelectedFilePath] = useState<string | null>(null);
    const [selectedLoopId, setSelectedLoopId] = useState<string | null>(null);
    const [keyboardPane, setKeyboardPane] = useState<LibraryKeyboardPane | null>(null);
    const [openColorPickerPath, setOpenColorPickerPath] = useState<string | null>(null);
    const [rowMenu, setRowMenu] = useState<{
      filePath: string;
      anchorEl?: HTMLButtonElement;
      point?: { x: number; y: number };
    } | null>(null);
    const [loopContextMenu, setLoopContextMenu] = useState<{
      loop: LoopDto;
      clientX: number;
      clientY: number;
    } | null>(null);
    const [trackSearch, setTrackSearch] = useState("");
    const deferredTrackSearch = useDeferredValue(trackSearch);
    const [keyMatchTracksOnly, setKeyMatchTracksOnly] = useState(false);
    const [bpmMatchTracksOnly, setBpmMatchTracksOnly] = useState(false);
    const [sortField, setSortField] = useState<SortField>("title");
    const [sortDir, setSortDir] = useState<SortDir>("asc");

    // Loop & Lyric browser state (when source.kind === "loops")
    const [stemFilter, setStemFilter] = useState<string>("all");
    const [compatibleOnly, setCompatibleOnly] = useState(false);
    const [bpmMatchLoopsOnly, setBpmMatchLoopsOnly] = useState(false);
    const [loopSearchText, setLoopSearchText] = useState("");
    const [minBpm, setMinBpm] = useState("");
    const [maxBpm, setMaxBpm] = useState("");
    const [minEnergy, setMinEnergy] = useState(0);
    const [loops, setLoops] = useState<LoopDto[]>([]);

    // MIDI Tracks browser state (when source.kind === "midi")
    const [midiClips, setMidiClips] = useState<MidiClipDto[]>([]);
    const [loadingMidiClips, setLoadingMidiClips] = useState(false);
    const [midiSearch, setMidiSearch] = useState("");
    const [selectedMidiId, setSelectedMidiId] = useState<string | null>(null);

    // Shared quick-load & actions state
    const [targetLane, setTargetLane] = useState<number>(0);
    const [seeding, setSeeding] = useState(false);
    const [importingDjay, setImportingDjay] = useState(false);
    const [reselectingTrackId, setReselectingTrackId] = useState<string | null>(null);
    const [showIngestDrawer, setShowIngestDrawer] = useState(false);

    const scanReqIdRef = useRef(0);
    const initialSamplePacksRef = useRef(samplePacks);
    const packsLoadedRef = useRef(samplePacks.length > 0);
    if (
      !packsLoadedRef.current &&
      (samplePacks.length > 0 || samplePacks !== initialSamplePacksRef.current)
    ) {
      packsLoadedRef.current = true;
    }
    const trackById = useMemo(
      () => new Map<string, TrackDto>(tracks.map((t) => [t.id, t])),
      [tracks]
    );
    const isSetClipOnlyTrack = useCallback(
      (trackId: string | null | undefined): boolean => {
        if (!trackId || !trackId.startsWith("set_")) return false;
        const trk = trackById.get(trackId);
        return !trk?.stems_dir;
      },
      [trackById]
    );
    const searchInputRef = useRef<HTMLInputElement | null>(null);
    const loopSearchInputRef = useRef<HTMLInputElement | null>(null);
    const midiSearchInputRef = useRef<HTMLInputElement | null>(null);
    const midiGridRef = useRef<HTMLDivElement | null>(null);
    const midiItemRefs = useRef<Map<string, HTMLDivElement | null>>(new Map());
    const sidebarRef = useRef<HTMLElement | null>(null);
    const tableScrollRef = useRef<HTMLDivElement | null>(null);
    const loopsScrollRef = useRef<HTMLDivElement | null>(null);
    const pendingFocusSearchRef = useRef(false);

    const visibleSidebarItems = useMemo<LibrarySidebarItem[]>(() => {
      const items: LibrarySidebarItem[] = [];
      const visibleFolders = flattenFolderTree(rootFolders, expanded, childrenMap);
      for (const node of visibleFolders) {
        items.push({
          key: `folder:${node.path}`,
          source: { kind: "folder", path: node.path, name: node.name },
          folderNode: node,
        });
      }
      items.push(
        { key: "analyzed", source: { kind: "analyzed" } },
        { key: "all", source: { kind: "all" } },
        { key: "loops", source: { kind: "loops" } },
        { key: "midi", source: { kind: "midi" } },
        { key: "sets", source: { kind: "sets" } },
        { key: "recordings", source: { kind: "recordings" } },
        { key: "packs", source: { kind: "packs" } }
      );
      for (const pack of samplePacks) {
        items.push({
          key: `pack:${pack.id}`,
          source: { kind: "pack", packId: pack.id, name: pack.name },
        });
      }
      return items;
    }, [rootFolders, expanded, childrenMap, samplePacks]);
    const visibleLaneIndices = useMemo(
      () => Array.from({ length: visibleLaneCount }, (_, i) => i),
      [visibleLaneCount]
    );
    const effectiveTargetLane = targetLane < visibleLaneCount ? targetLane : 0;

    useEffect(() => {
      if (isCollapsedDock || !pendingFocusSearchRef.current) return;
      pendingFocusSearchRef.current = false;
      const frame = window.requestAnimationFrame(() => {
        const input =
          source.kind === "loops"
            ? loopSearchInputRef.current
            : source.kind === "midi"
              ? midiSearchInputRef.current
              : searchInputRef.current;
        input?.focus();
      });
      return () => window.cancelAnimationFrame(frame);
    }, [isCollapsedDock, source.kind]);

    const analyzedCount = useMemo(
      () => tracks.filter((t) => t.analysis_status === "ready").length,
      [tracks]
    );

    const activeIngestByPath = useMemo(() => {
      const map = new Map<string, IngestJobDto>();
      for (const j of ingestJobs) {
        if (j.status === "queued" || j.status === "processing") {
          map.set(j.file_path, j);
        }
      }
      return map;
    }, [ingestJobs]);

    // Persist selected source & expanded folder paths
    useEffect(() => {
      try {
        window.localStorage.setItem(SELECTED_SOURCE_STORAGE_KEY, JSON.stringify(source));
      } catch {
        // Ignore
      }
    }, [source]);

    useEffect(() => {
      try {
        window.localStorage.setItem(
          EXPANDED_FOLDERS_STORAGE_KEY,
          JSON.stringify(Array.from(expanded))
        );
      } catch {
        // Ignore
      }
    }, [expanded]);

    // Close color popover when clicking outside
    useEffect(() => {
      if (!openColorPickerPath) return;
      const onDocClick = () => setOpenColorPickerPath(null);
      window.addEventListener("click", onDocClick);
      return () => window.removeEventListener("click", onDocClick);
    }, [openColorPickerPath]);

    // Load My Files root folders on mount
    useEffect(() => {
      if (!isTauri()) return;
      let cancelled = false;
      api
        .listLibraryFolders()
        .then((folders) => {
          if (cancelled) return;
          cachedRootFolders = folders;
          setRootFolders(folders);
          setFoldersLoaded(true);

          // If no stored source (or stored folder was removed), default to the first My Files folder!
          const stored = readStoredSource();
          if (!stored && folders.length > 0) {
            setSource({ kind: "folder", path: folders[0].path, name: folders[0].name });
          }

          // Re-hydrate children for previously expanded folders
          const storedExp = readStoredExpanded();
          for (const p of storedExp) {
            if (cachedSubfoldersByPath.has(p)) continue;
            api
              .listSubfolders(p)
              .then((kids) => {
                cachedSubfoldersByPath.set(p, kids);
                if (!cancelled) {
                  setChildrenMap((prev) => ({ ...prev, [p]: kids }));
                }
              })
              .catch(() => {});
          }
        })
        .catch((e) => {
          console.error("Failed to list library folders:", e);
          setFoldersLoaded(true);
        });
      return () => {
        cancelled = true;
      };
    }, []);

    // Load rows for active source (folder scan OR MashedUp library rows) with shared cache + in-flight deduplication
    const [loadingRecordings, setLoadingRecordings] = useState(false);

    const handleRefreshRecordings = useCallback(async () => {
      if (!onRefreshRecordings) return;
      setLoadingRecordings(true);
      try {
        await onRefreshRecordings();
      } finally {
        setLoadingRecordings(false);
      }
    }, [onRefreshRecordings]);

    useEffect(() => {
      if (requestedSource?.kind === "recordings") {
        setSource({ kind: "recordings" });
      }
    }, [requestedSource]);

    useEffect(() => {
      if (source.kind === "recordings" && isTauri()) {
        void handleRefreshRecordings();
      } else if (source.kind === "sets" && isTauri()) {
        onSetsChanged?.();
      }
    }, [source.kind, handleRefreshRecordings, onSetsChanged]);

    // Fall back to default library view if the currently selected Sample Pack was deleted
    useEffect(() => {
      if (source.kind !== "pack") return;
      if (!packsLoadedRef.current) return;
      if (!samplePacks.some((p) => p.id === source.packId)) {
        cachedRowsBySourceKey.delete(sourceCacheKey(source));
        setRows([]);
        setSource({ kind: "all" });
      }
    }, [source, samplePacks]);

    const refreshActiveRows = useCallback(async () => {
      if (
        !isTauri() ||
        source.kind === "loops" ||
        source.kind === "midi" ||
        source.kind === "packs" ||
        source.kind === "sets" ||
        source.kind === "recordings"
      ) {
        return;
      }
      const key = sourceCacheKey(source);
      const cached = cachedRowsBySourceKey.get(key);
      if (cached) {
        setRows(cached);
      }
      const reqId = ++scanReqIdRef.current;
      if (!cached) {
        setLoadingRows(true);
      }
      try {
        const fetched = await fetchRowsForSource(source);
        if (scanReqIdRef.current === reqId) {
          setRows(fetched);
        }
      } catch (e) {
        console.error("Failed to load library rows:", e);
        if (
          scanReqIdRef.current === reqId &&
          source.kind === "pack" &&
          /not found|no such/i.test(String(e))
        ) {
          cachedRowsBySourceKey.delete(key);
          setRows([]);
          setSource({ kind: "all" });
        }
      } finally {
        if (scanReqIdRef.current === reqId) {
          setLoadingRows(false);
        }
      }
    }, [source]);

    useEffect(() => {
      if (!foldersLoaded && isTauri()) return;
      refreshActiveRows();
    }, [refreshActiveRows, tracks, foldersLoaded]);

    // Load Smart Loops when Loops & Lyrics view is active
    const runLoopQuery = useCallback(async () => {
      if (!isTauri() || source.kind !== "loops") return;
      try {
        const res = await api.queryLoops({
          stem_type: stemFilter,
          master_camelot: masterCamelot,
          compatible_only: compatibleOnly,
          min_bpm: minBpm ? parseFloat(minBpm) : null,
          max_bpm: maxBpm ? parseFloat(maxBpm) : null,
          min_energy: minEnergy > 0 ? minEnergy / 100 : null,
          max_energy: null,
          search_text: loopSearchText || null,
        });
        setLoops(res);
      } catch (e) {
        console.error(e);
      }
    }, [
      source.kind,
      stemFilter,
      compatibleOnly,
      loopSearchText,
      minBpm,
      maxBpm,
      minEnergy,
      masterCamelot,
    ]);

    useEffect(() => {
      if (source.kind !== "loops") return;
      const t = setTimeout(runLoopQuery, 120);
      return () => clearTimeout(t);
    }, [runLoopQuery, source.kind, tracks]);

    // Load saved MIDI tracks and keep them synced on updates
    useEffect(() => {
      if (!isTauri()) return;
      let cancelled = false;
      setLoadingMidiClips(true);
      api
        .listMidiClips()
        .then((list) => {
          if (!cancelled) setMidiClips(list);
        })
        .catch(() => {
          if (!cancelled) setMidiClips([]);
        })
        .finally(() => {
          if (!cancelled) setLoadingMidiClips(false);
        });
      const unlisten = api
        .onMidiClipsUpdated(() => {
          api
            .listMidiClips()
            .then((list) => {
              if (!cancelled) setMidiClips(list);
            })
            .catch(() => {});
        })
        .catch(() => () => {});
      return () => {
        cancelled = true;
        unlisten.then((u) => u()).catch(() => {});
      };
    }, []);

    // Sidebar folder actions
    const handleAddRootFolder = async () => {
      try {
        const picked = await api.pickAudioFiles(true);
        if (picked.length === 0) return;
        const folderPath = picked[0];
        const updated = await api.addLibraryFolder(folderPath);
        cachedRootFolders = updated;
        setRootFolders(updated);
        const added = updated.find((f) => f.path === folderPath) ?? updated[updated.length - 1];
        if (added) {
          setSource({ kind: "folder", path: added.path, name: added.name });
          onNotify(`Added folder "${added.name}" to My Files`);
        }
      } catch (e) {
        onNotify(`Add folder failed: ${String(e)}`);
      }
    };

    const handleRemoveRootFolder = async (folderPath: string) => {
      try {
        const updated = await api.removeLibraryFolder(folderPath);
        cachedRootFolders = updated;
        setRootFolders(updated);
        if (source.kind === "folder" && (source.path === folderPath || source.path.startsWith(`${folderPath}/`))) {
          if (updated.length > 0) {
            setSource({ kind: "folder", path: updated[0].path, name: updated[0].name });
          } else {
            setSource({ kind: "all" });
          }
        }
      } catch (e) {
        onNotify(`Remove folder failed: ${String(e)}`);
      }
    };

    const handleToggleExpand = async (node: FolderNodeDto) => {
      const nextExpanded = new Set(expanded);
      if (nextExpanded.has(node.path)) {
        nextExpanded.delete(node.path);
        setExpanded(nextExpanded);
        return;
      }
      nextExpanded.add(node.path);
      setExpanded(nextExpanded);

      if (!childrenMap[node.path]) {
        setLoadingSubfolders((prev) => new Set(prev).add(node.path));
        try {
          const kids = await api.listSubfolders(node.path);
          cachedSubfoldersByPath.set(node.path, kids);
          setChildrenMap((prev) => ({ ...prev, [node.path]: kids }));
        } catch (e) {
          console.error(e);
        } finally {
          setLoadingSubfolders((prev) => {
            const next = new Set(prev);
            next.delete(node.path);
            return next;
          });
        }
      }
    };

    const handleSelectFolder = (node: FolderNodeDto) => {
      setSource({ kind: "folder", path: node.path, name: node.name });
      setOpenColorPickerPath(null);
      setRowMenu(null);
    };

    const handleImportFiles = async () => {
      try {
        const paths = await api.pickAudioFiles(false);
        if (paths.length === 0) return;
        await api.enqueueIngest(paths);
        onNotify(`Queued ${paths.length} file(s) for background Apple Silicon AI stem separation`);
      } catch (e) {
        onNotify(`Import failed: ${String(e)}`);
      }
    };

    const handleSeedDemo = async () => {
      setSeeding(true);
      try {
        const n = await api.seedDemoLibrary();
        onRefreshLibrary();
        onNotify(`Created ${n} multi-stem demo tracks (8A 124 BPM + 10A 128 BPM)`);
      } catch (e) {
        onNotify(`Demo seed error: ${String(e)}`);
      } finally {
        setSeeding(false);
      }
    };

    const handleImportDjay = async () => {
      setImportingDjay(true);
      try {
        const summary = await api.importDjayBeatgrids(null, true);
        onRefreshLibrary();
        await refreshActiveRows();
        const filesSynced = summary.djay_files_synced ?? 0;
        if (!summary.djay_metadata_found && !summary.djay_db_found) {
          onNotify("djay Pro library not found on this Mac");
        } else if (filesSynced === 0 && summary.updated === 0) {
          onNotify(
            `No matching djay Pro tracks found (indexed ${summary.djay_metadata_count} djay tracks)`
          );
        } else {
          const parts: string[] = [];
          if (filesSynced > 0) {
            parts.push(`${filesSynced.toLocaleString()} My Files tracks (BPM, keys & beatgrids)`);
          }
          if (summary.updated > 0) {
            parts.push(`${summary.updated}/${summary.total_tracks} library tracks`);
          }
          const editsPart =
            summary.manual_edits_applied > 0
              ? ` (${summary.manual_edits_applied} with manual grid edits)`
              : "";
          onNotify(`Synced djay Pro: ${parts.join(" · ")}${editsPart}`);
        }
      } catch (e) {
        onNotify(`djay import failed: ${String(e)}`);
      } finally {
        setImportingDjay(false);
      }
    };

    const handleAiReselectRow = async (row: LibraryRowDto) => {
      if (!row.track_id || reselectingTrackId) return;
      setReselectingTrackId(row.track_id);
      onNotify(`Running OpenRouter AI sample selection for "${row.title}"…`);
      try {
        const res = await api.reselectTrackLoops(row.track_id, {
          useAi: true,
          replacePinned: true,
        });
        onRefreshLibrary();
        onNotify(
          `AI selected ${res.loop_count} loops for "${row.title}" (${res.backend.replace("openrouter:", "")})`
        );
      } catch (e) {
        onNotify(`AI re-select failed: ${String(e)}`);
      } finally {
        setReselectingTrackId(null);
      }
    };

    const handleToggleRowPreview = useCallback(
      async (row: LibraryRowDto) => {
        const previewKey =
          row.track_id && row.analysis_status === "ready" ? row.track_id : row.file_path;
        const isThisPlaying =
          trackPreviewPlaying &&
          (trackPreviewTrackId === row.file_path ||
            (row.track_id !== null && trackPreviewTrackId === row.track_id));

        if (isThisPlaying) {
          await api.stopTrackPreview();
          return;
        }

        try {
          if (row.track_id && row.analysis_status === "ready") {
            await api.playTrackPreview(row.track_id, 0);
          } else {
            await api.playFilePreview(previewKey, 0);
          }
        } catch (e) {
          onNotify(`Preview failed: ${String(e)}`);
        }
      },
      [trackPreviewPlaying, trackPreviewTrackId, onNotify]
    );

    const handleSetColor = useCallback(
      async (filePath: string, color: string | null) => {
        setOpenColorPickerPath(null);
        setRows((prev) =>
          prev.map((r) => (r.file_path === filePath ? { ...r, color } : r))
        );
        for (const [k, list] of cachedRowsBySourceKey.entries()) {
          if (list.some((r) => r.file_path === filePath)) {
            cachedRowsBySourceKey.set(
              k,
              list.map((r) => (r.file_path === filePath ? { ...r, color } : r))
            );
          }
        }
        try {
          await api.setTrackColor(filePath, color);
        } catch (e) {
          onNotify(`Failed to save color tag: ${String(e)}`);
        }
      },
      [onNotify]
    );

    const handleAnalyzeRow = useCallback(
      async (row: LibraryRowDto, forceStems = false) => {
        try {
          await api.enqueueIngest([row.file_path], forceStems);
          onNotify(`Queued "${row.title}" for AI stem separation`);
        } catch (e) {
          onNotify(`Analyze failed: ${String(e)}`);
        }
      },
      [onNotify]
    );

    const handleUpgradeToStudioRow = useCallback(
      async (row: LibraryRowDto) => {
        try {
          await api.enqueueIngest([row.file_path], true, { backendOverride: "local" });
          onNotify(`Queued "${row.title}" for Studio RoFormer stem upgrade`);
        } catch (e) {
          onNotify(`Studio upgrade failed: ${String(e)}`);
        }
      },
      [onNotify]
    );

    const handleQuickSplitMlxRow = useCallback(
      async (row: LibraryRowDto) => {
        try {
          await api.enqueueIngest([row.file_path], false, {
            backendOverride: "local_mlx_fast",
            quickMode: true,
          });
          onNotify(`Queued "${row.title}" for MLX Fast 3-stem split (~4s)`);
        } catch (e) {
          onNotify(`MLX Fast split failed: ${String(e)}`);
        }
      },
      [onNotify]
    );

    const handleSelectRow = useCallback(
      (filePath: string) => {
        setSelectedFilePath(filePath);
        const match = rows.find((r) => r.file_path === filePath);
        if (isSetClipOnlyTrack(match?.track_id)) {
          onNotify(
            "Imported Sample Set clips don't include full-song stems for Prepare Mode — open them in Sample Editor instead."
          );
          return;
        }
        if (onOpenSongForPrepare) {
          onOpenSongForPrepare(filePath);
        } else if (match?.track_id) {
          onOpenPrep(match.track_id);
        }
      },
      [onOpenSongForPrepare, onOpenPrep, onNotify, isSetClipOnlyTrack, rows]
    );

    const handleToggleColorPicker = useCallback((filePath: string) => {
      setOpenColorPickerPath((prev) => (prev === filePath ? null : filePath));
    }, []);

    const handleAnalyzeRowDefault = useCallback(
      (row: LibraryRowDto) => {
        void handleAnalyzeRow(row, false);
      },
      [handleAnalyzeRow]
    );

    const handleOpenRowMenu = useCallback(
      (filePath: string, anchorEl: HTMLButtonElement) => {
        setRowMenu((prev) =>
          prev && prev.filePath === filePath && prev.anchorEl ? null : { filePath, anchorEl }
        );
      },
      []
    );

    const handleContextMenuRow = useCallback(
      (filePath: string, clientX: number, clientY: number) => {
        setRowMenu({ filePath, point: { x: clientX, y: clientY } });
      },
      []
    );

    const rowMenuAnchor = useMemo(() => {
      if (!rowMenu) return null;
      if (rowMenu.anchorEl) return rowMenu.anchorEl;
      if (rowMenu.point) {
        const x = Math.round(rowMenu.point.x);
        const y = Math.round(rowMenu.point.y);
        return {
          getBoundingClientRect: () => ({
            x,
            y,
            top: y,
            left: x,
            right: x,
            bottom: y,
            width: 0,
            height: 0,
            toJSON: () => ({}),
          }),
        };
      }
      return null;
    }, [rowMenu]);

    const loopContextMenuAnchor = useMemo(() => {
      if (!loopContextMenu) return null;
      const x = Math.round(loopContextMenu.clientX);
      const y = Math.round(loopContextMenu.clientY);
      return {
        getBoundingClientRect: () => ({
          x,
          y,
          top: y,
          left: x,
          right: x,
          bottom: y,
          width: 0,
          height: 0,
          toJSON: () => ({}),
        }),
      };
    }, [loopContextMenu]);

    const handleCloseFloatingMenusOnScroll = useCallback(() => {
      setRowMenu((prev) => (prev ? null : prev));
      setOpenColorPickerPath((prev) => (prev ? null : prev));
    }, []);

    const handleDeleteRow = async (row: LibraryRowDto) => {
      if (!row.track_id) return;
      try {
        await api.deleteTrack(row.track_id);
        onRefreshLibrary();
        onNotify(`Removed "${row.title}" from MashedUp library`);
      } catch (e) {
        onNotify(`Remove failed: ${String(e)}`);
      }
    };

    const handleLoadLoop = async (loop: LoopDto, lane: number) => {
      try {
        await api.loadSampleToSlot(lane, loop.slot_order, loop.id);
        onNotify(
          `Loaded "${loop.label}" → Lane ${lane + 1} · Slot #${getBlockSlotNumber(lane, loop.slot_order)}`
        );
        onTrackLoaded?.();
      } catch (e) {
        onNotify(`Load error: ${String(e)}`);
      }
    };

    const handleLoadMidiClip = async (clip: MidiClipDto, lane: number) => {
      try {
        const laneSnap = lanes[lane];
        const emptySlot = laneSnap?.slots.find((s) => s.state === "empty");
        const slotOrder = emptySlot ? emptySlot.slot_order : 0;
        await api.loadMidiClipToSlot(lane, slotOrder, clip.id);
        onNotify(
          `Loaded MIDI "${clip.label}" → Lane ${lane + 1} · Slot #${getBlockSlotNumber(lane, slotOrder)}`
        );
        onTrackLoaded?.();
      } catch (e) {
        onNotify(`Failed to load MIDI track: ${String(e)}`);
      }
    };

    const toggleMidiPreview = async (clip: MidiClipDto) => {
      if (cuePreviewLoopId === clip.id) {
        await api.stopMidiPreview().catch(() => {});
      } else {
        try {
          await api.stopCuePreview().catch(() => {});
          await api.startMidiPreview(clip.id);
        } catch (e) {
          onNotify(`MIDI audition failed: ${String(e)}`);
        }
      }
    };

    const handleDeleteMidiClip = async (e: React.MouseEvent, clip: MidiClipDto) => {
      e.stopPropagation();
      try {
        if (cuePreviewLoopId === clip.id) {
          await api.stopMidiPreview().catch(() => {});
        }
        await api.deleteMidiClip(clip.id);
        setMidiClips((prev) => prev.filter((c) => c.id !== clip.id));
        onNotify(`Deleted MIDI track "${clip.label}"`);
      } catch (err) {
        onNotify(`Failed to delete MIDI track: ${String(err)}`);
      }
    };

    const toggleCuePreview = async (loopId: string) => {
      if (cuePreviewLoopId === loopId) {
        await api.stopCuePreview();
      } else {
        try {
          await api.stopMidiPreview().catch(() => {});
          await api.startCuePreview(loopId);
        } catch (e) {
          onNotify(`Cue audition failed: ${String(e)}`);
        }
      }
    };

    // Fallback Spacebar action when no row is selected (stops/pauses active audition or resumes paused recording)
    const librarySpaceActionRef = useRef<(() => void) | null>(null);
    if (cuePreviewLoopId) {
      librarySpaceActionRef.current = () => {
        void api.stopCuePreview().catch(() => {});
        void api.stopMidiPreview().catch(() => {});
      };
    } else if (trackPreviewPlaying) {
      librarySpaceActionRef.current = () => {
        if (source.kind === "recordings") {
          void api.pauseTrackPreview().catch(() => {});
        } else {
          void api.stopTrackPreview().catch(() => {});
        }
      };
    } else if (source.kind === "recordings" && trackPreviewTrackId) {
      const pausedRec = recordings.find(
        (r) =>
          !r.is_recording &&
          (r.file_path === trackPreviewTrackId ||
            (r.track_id !== null && r.track_id === trackPreviewTrackId))
      );
      librarySpaceActionRef.current = pausedRec
        ? () => {
            void api.playFilePreview(pausedRec.file_path).catch(() => {});
          }
        : null;
    } else {
      librarySpaceActionRef.current = null;
    }

    const toggleSort = (field: SortField) => {
      if (sortField === field) {
        setSortDir((prev) => (prev === "asc" ? "desc" : "asc"));
      } else {
        setSortField(field);
        setSortDir(field === "added" ? "desc" : "asc");
      }
    };

    // Precompute lowercase search keys & Camelot sort keys once per row batch
    const indexedRows = useMemo<IndexedLibraryRow[]>(
      () =>
        rows.map((row) => ({
          row,
          titleLower: row.title.toLowerCase(),
          artistLower: row.artist ? row.artist.toLowerCase() : "",
          keyLower: row.camelot_key ? row.camelot_key.toLowerCase() : "",
          bpmStr: row.bpm ? String(Math.round(row.bpm)) : "",
          camelotSort: camelotSortValue(row.camelot_key),
        })),
      [rows]
    );

    // Filter + sort displayed rows using cached Intl.Collator (~50x faster than localeCompare)
    const displayedRows = useMemo(() => {
      const q = deferredTrackSearch.trim().toLowerCase();
      let list = indexedRows;

      if (q) {
        list = list.filter(
          (item) =>
            item.titleLower.includes(q) ||
            item.artistLower.includes(q) ||
            item.keyLower.includes(q) ||
            item.bpmStr.includes(q)
        );
      }

      if (keyMatchTracksOnly) {
        list = list.filter((item) =>
          isCamelotAdjacent(item.row.camelot_key, masterCamelot)
        );
      }

      if (bpmMatchTracksOnly && masterBpm > 0) {
        list = list.filter((item) =>
          isBpmWithinTolerance(item.row.bpm, masterBpm, 10, true)
        );
      }

      const dir = sortDir === "asc" ? 1 : -1;
      const sorted = [...list].sort((a, b) => {
        switch (sortField) {
          case "title":
            return SORT_COLLATOR.compare(a.row.title, b.row.title) * dir;
          case "artist":
            return (
              SORT_COLLATOR.compare(a.row.artist ?? "\uffff", b.row.artist ?? "\uffff") * dir
            );
          case "color":
            return SORT_COLLATOR.compare(a.row.color ?? "zzz", b.row.color ?? "zzz") * dir;
          case "time":
            return ((a.row.duration_sec || 0) - (b.row.duration_sec || 0)) * dir;
          case "bpm":
            return ((a.row.bpm ?? 0) - (b.row.bpm ?? 0)) * dir;
          case "key":
            return (a.camelotSort - b.camelotSort) * dir;
          case "added":
            return (a.row.added_at ?? "").localeCompare(b.row.added_at ?? "") * dir;
          default:
            return 0;
        }
      });

      return sorted.map((item) => item.row);
    }, [
      indexedRows,
      deferredTrackSearch,
      keyMatchTracksOnly,
      bpmMatchTracksOnly,
      masterCamelot,
      masterBpm,
      sortField,
      sortDir,
    ]);

    const displayedLoops = useMemo(() => {
      if (!bpmMatchLoopsOnly || masterBpm <= 0) return loops;
      return loops.filter((lp) =>
        isBpmWithinTolerance(lp.bpm ?? lp.track_bpm, masterBpm, 10, true)
      );
    }, [loops, bpmMatchLoopsOnly, masterBpm]);

    const displayedMidiClips = useMemo(() => {
      const q = midiSearch.trim().toLowerCase();
      if (!q) return midiClips;
      return midiClips.filter((clip) => {
        if (clip.label.toLowerCase().includes(q)) return true;
        if (clip.instrument_name.toLowerCase().includes(q)) return true;
        if (clip.camelot_key && clip.camelot_key.toLowerCase().includes(q)) return true;
        if (clip.instrument_format.toLowerCase().includes(q)) return true;
        return false;
      });
    }, [midiClips, midiSearch]);

    const masterBpmLabel = formatBpmCompact(masterBpm);
    const bpmMinLabel = formatBpmCompact(masterBpm * 0.9);
    const bpmMaxLabel = formatBpmCompact(masterBpm * 1.1);
    const bpmFilterTooltip = `Show tracks within ±10% of Master BPM (${masterBpmLabel} BPM · ${bpmMinLabel}–${bpmMaxLabel} BPM, plus half/double-time)`;
    const keyFilterTooltip = `Show tracks matching Master Key (${masterCamelot}) or Camelot wheel neighbours (0st shift)`;

    const trackRowHeight = isSmallDock ? 34 : 46;
    const trackVirtual = useVirtualRange(
      tableScrollRef,
      displayedRows.length,
      trackRowHeight,
      10,
      !isCollapsedDock &&
        source.kind !== "loops" &&
        source.kind !== "midi" &&
        source.kind !== "packs" &&
        source.kind !== "sets" &&
        source.kind !== "recordings",
      handleCloseFloatingMenusOnScroll
    );

    const loopVirtual = useVirtualRange(
      loopsScrollRef,
      displayedLoops.length,
      52,
      8,
      !isCollapsedDock && source.kind === "loops"
    );

    // Reset track scroll position when source, sort, or filters change
    useEffect(() => {
      if (tableScrollRef.current) {
        tableScrollRef.current.scrollTop = 0;
      }
      setRowMenu(null);
    }, [
      source,
      sortField,
      sortDir,
      deferredTrackSearch,
      keyMatchTracksOnly,
      bpmMatchTracksOnly,
    ]);

    // Clear keyboard pane when leaving Library view
    useEffect(() => {
      if (!isActive) {
        setKeyboardPane(null);
      }
    }, [isActive]);

    // Auto-scroll active sidebar source into view during keyboard sidebar navigation
    useEffect(() => {
      if (!isActive || isDocked || keyboardPane !== "sidebar" || !sidebarRef.current) return;
      const activeKey = sourceCacheKey(source);
      const nodes = sidebarRef.current.querySelectorAll<HTMLElement>("[data-library-sidebar-key]");
      for (let i = 0; i < nodes.length; i++) {
        if (nodes[i].dataset.librarySidebarKey === activeKey) {
          nodes[i].scrollIntoView({ block: "nearest" });
          break;
        }
      }
    }, [isActive, isDocked, keyboardPane, source]);

    // Refs for synchronous keyboard navigation in Library
    const sourceRef = useRef(source);
    sourceRef.current = source;
    const displayedRowsRef = useRef(displayedRows);
    displayedRowsRef.current = displayedRows;
    const displayedLoopsRef = useRef(displayedLoops);
    displayedLoopsRef.current = displayedLoops;
    const displayedMidiClipsRef = useRef(displayedMidiClips);
    displayedMidiClipsRef.current = displayedMidiClips;
    const selectedFilePathRef = useRef(selectedFilePath);
    selectedFilePathRef.current = selectedFilePath;
    const selectedLoopIdRef = useRef(selectedLoopId);
    selectedLoopIdRef.current = selectedLoopId;
    const selectedMidiIdRef = useRef(selectedMidiId);
    selectedMidiIdRef.current = selectedMidiId;
    const keyboardPaneRef = useRef(keyboardPane);
    keyboardPaneRef.current = keyboardPane;
    const openColorPickerPathRef = useRef(openColorPickerPath);
    openColorPickerPathRef.current = openColorPickerPath;
    const expandedRef = useRef(expanded);
    expandedRef.current = expanded;
    const visibleSidebarItemsRef = useRef(visibleSidebarItems);
    visibleSidebarItemsRef.current = visibleSidebarItems;
    const trackRowHeightRef = useRef(trackRowHeight);
    trackRowHeightRef.current = trackRowHeight;
    const effectiveTargetLaneRef = useRef(effectiveTargetLane);
    effectiveTargetLaneRef.current = effectiveTargetLane;
    const trackSearchRef = useRef(trackSearch);
    trackSearchRef.current = trackSearch;
    const loopSearchTextRef = useRef(loopSearchText);
    loopSearchTextRef.current = loopSearchText;
    const midiSearchRef = useRef(midiSearch);
    midiSearchRef.current = midiSearch;
    const handleSelectRowRef = useRef(handleSelectRow);
    handleSelectRowRef.current = handleSelectRow;
    const handleToggleRowPreviewRef = useRef(handleToggleRowPreview);
    handleToggleRowPreviewRef.current = handleToggleRowPreview;
    const handleLoadLoopRef = useRef(handleLoadLoop);
    handleLoadLoopRef.current = handleLoadLoop;
    const handleLoadMidiClipRef = useRef(handleLoadMidiClip);
    handleLoadMidiClipRef.current = handleLoadMidiClip;
    const toggleCuePreviewRef = useRef(toggleCuePreview);
    toggleCuePreviewRef.current = toggleCuePreview;
    const toggleMidiPreviewRef = useRef(toggleMidiPreview);
    toggleMidiPreviewRef.current = toggleMidiPreview;
    const handleToggleExpandRef = useRef(handleToggleExpand);
    handleToggleExpandRef.current = handleToggleExpand;

    // Keyboard navigation in Library:
    // - Arrow Up/Down selects tracks / loops / sidebar sources (including from search inputs)
    // - Arrow Left/Right moves between Sidebar and Content (and expands/collapses folders in Sidebar)
    // - Space previews/stops the selected track or loop (or stops active audition)
    // - Enter opens selected track in Prepare Mode / quick-loads selected loop
    // - Esc deselects
    useEffect(() => {
      if (!isActive || isDocked) return;
      let spaceHandled = false;

      const isTrackTableSource = (s: LibrarySource) =>
        s.kind === "folder" || s.kind === "pack" || s.kind === "analyzed" || s.kind === "all";

      const blurNonTextFocus = () => {
        if (
          document.activeElement instanceof HTMLElement &&
          !isTextEntryTarget(document.activeElement)
        ) {
          document.activeElement.blur();
        }
      };

      const stepTrackSelection = (delta: number) => {
        const list = displayedRowsRef.current;
        if (list.length === 0) return;
        const curIdx = selectedFilePathRef.current
          ? list.findIndex((r) => r.file_path === selectedFilePathRef.current)
          : -1;
        const nextIdx = stepListIndex(curIdx, delta, list.length);
        const nextRow = list[nextIdx];
        if (!nextRow) return;
        selectedFilePathRef.current = nextRow.file_path;
        setSelectedFilePath(nextRow.file_path);
        keyboardPaneRef.current = "content";
        setKeyboardPane("content");
        scrollVirtualIndexIntoView(tableScrollRef.current, nextIdx, trackRowHeightRef.current, 30);
      };

      const stepLoopSelection = (delta: number) => {
        const list = displayedLoopsRef.current;
        if (list.length === 0) return;
        const curIdx = selectedLoopIdRef.current
          ? list.findIndex((lp) => lp.id === selectedLoopIdRef.current)
          : -1;
        const nextIdx = stepListIndex(curIdx, delta, list.length);
        const nextLoop = list[nextIdx];
        if (!nextLoop) return;
        selectedLoopIdRef.current = nextLoop.id;
        setSelectedLoopId(nextLoop.id);
        keyboardPaneRef.current = "content";
        setKeyboardPane("content");
        scrollVirtualIndexIntoView(loopsScrollRef.current, nextIdx, 52, 36);
      };

      const stepMidiSelection = (dir: "up" | "down" | "left" | "right"): boolean => {
        const list = displayedMidiClipsRef.current;
        if (list.length === 0) return false;
        const curIdx = selectedMidiIdRef.current
          ? list.findIndex((c) => c.id === selectedMidiIdRef.current)
          : -1;
        if (curIdx < 0) {
          const first = list[0];
          selectedMidiIdRef.current = first.id;
          setSelectedMidiId(first.id);
          keyboardPaneRef.current = "content";
          setKeyboardPane("content");
          midiItemRefs.current.get(first.id)?.scrollIntoView({ block: "nearest" });
          return false;
        }
        const gridEl = midiGridRef.current;
        const template = gridEl ? window.getComputedStyle(gridEl).gridTemplateColumns : "";
        const cols =
          template && template !== "none"
            ? Math.max(1, template.trim().split(/\s+/).filter(Boolean).length)
            : 1;
        const { index, exitedLeft } = stepGridIndex(curIdx, dir, list.length, cols);
        if (exitedLeft) {
          return true;
        }
        const nextClip = list[index];
        if (nextClip) {
          selectedMidiIdRef.current = nextClip.id;
          setSelectedMidiId(nextClip.id);
          keyboardPaneRef.current = "content";
          setKeyboardPane("content");
          midiItemRefs.current.get(nextClip.id)?.scrollIntoView({ block: "nearest" });
        }
        return false;
      };

      const onKeyDown = (e: KeyboardEvent) => {
        if (hasOpenOverlay()) return;

        const inTrackSearch = e.target === searchInputRef.current;
        const inLoopSearch = e.target === loopSearchInputRef.current;
        const inMidiSearch = e.target === midiSearchInputRef.current;
        const inSearch = inTrackSearch || inLoopSearch || inMidiSearch;
        const inOtherText = !inSearch && isTextEntryTarget(e.target);
        if (inOtherText) return;

        const src = sourceRef.current;
        const pane = keyboardPaneRef.current;

        // Escape -> blur search, close color picker, or deselect keyboard focus
        if (e.key === "Escape") {
          if (inSearch && e.target instanceof HTMLElement) {
            e.preventDefault();
            e.stopPropagation();
            e.target.blur();
            return;
          }
          if (openColorPickerPathRef.current) {
            e.preventDefault();
            e.stopPropagation();
            setOpenColorPickerPath(null);
            return;
          }
          if (
            pane !== null ||
            selectedFilePathRef.current !== null ||
            selectedLoopIdRef.current !== null ||
            selectedMidiIdRef.current !== null
          ) {
            e.preventDefault();
            e.stopPropagation();
            keyboardPaneRef.current = null;
            selectedFilePathRef.current = null;
            selectedLoopIdRef.current = null;
            selectedMidiIdRef.current = null;
            setKeyboardPane(null);
            setSelectedFilePath(null);
            setSelectedLoopId(null);
            setSelectedMidiId(null);
          }
          return;
        }

        // Spacebar -> preview/stop selected track, loop or MIDI track, or fall back to stopping active preview
        if (e.code === "Space" && !e.metaKey && !e.ctrlKey && !e.altKey) {
          if (inSearch) return;

          if (pane !== "sidebar" && isTrackTableSource(src) && selectedFilePathRef.current) {
            const row = displayedRowsRef.current.find(
              (r) => r.file_path === selectedFilePathRef.current
            );
            if (row) {
              e.preventDefault();
              e.stopPropagation();
              spaceHandled = true;
              if (!e.repeat) {
                void handleToggleRowPreviewRef.current(row);
              }
              return;
            }
          }

          if (pane !== "sidebar" && src.kind === "loops" && selectedLoopIdRef.current) {
            const lp = displayedLoopsRef.current.find((l) => l.id === selectedLoopIdRef.current);
            if (lp) {
              e.preventDefault();
              e.stopPropagation();
              spaceHandled = true;
              if (!e.repeat) {
                void toggleCuePreviewRef.current(lp.id);
              }
              return;
            }
          }

          if (pane !== "sidebar" && src.kind === "midi" && selectedMidiIdRef.current) {
            const clip = displayedMidiClipsRef.current.find(
              (c) => c.id === selectedMidiIdRef.current
            );
            if (clip) {
              e.preventDefault();
              e.stopPropagation();
              spaceHandled = true;
              if (!e.repeat) {
                void toggleMidiPreviewRef.current(clip);
              }
              return;
            }
          }

          if (src.kind === "recordings" && pane !== "sidebar") {
            return;
          }

          if (librarySpaceActionRef.current) {
            e.preventDefault();
            e.stopPropagation();
            spaceHandled = true;
            if (!e.repeat) {
              librarySpaceActionRef.current();
            }
          }
          return;
        }

        // Arrow keys
        const dir = parseArrowDirection(e.key);
        if (dir && !e.metaKey && !e.ctrlKey && !e.altKey) {
          if (inSearch) {
            if (dir === "left" || dir === "right") {
              const val = inTrackSearch
                ? trackSearchRef.current
                : inMidiSearch
                  ? midiSearchRef.current
                  : loopSearchTextRef.current;
              if (val.length > 0) return;
              if (dir === "left") {
                e.preventDefault();
                e.stopPropagation();
                (e.target as HTMLElement).blur();
                keyboardPaneRef.current = "sidebar";
                setKeyboardPane("sidebar");
              }
              return;
            }
            e.preventDefault();
            e.stopPropagation();
            if (inTrackSearch) {
              stepTrackSelection(dir === "down" ? 1 : -1);
            } else if (inMidiSearch) {
              stepMidiSelection(dir);
            } else {
              stepLoopSelection(dir === "down" ? 1 : -1);
            }
            return;
          }

          if (pane === "sidebar") {
            const items = visibleSidebarItemsRef.current;
            if (items.length === 0) return;
            e.preventDefault();
            e.stopPropagation();
            blurNonTextFocus();

            const curKey = sourceCacheKey(src);
            const curIdx = items.findIndex((it) => it.key === curKey);
            const curItem = curIdx >= 0 ? items[curIdx] : items[0];

            if (dir === "up" || dir === "down") {
              const nextIdx = stepListIndex(curIdx, dir === "down" ? 1 : -1, items.length);
              const nextItem = items[nextIdx];
              if (nextItem) {
                sourceRef.current = nextItem.source;
                setSource(nextItem.source);
                setOpenColorPickerPath(null);
                setRowMenu(null);
              }
              return;
            }
            if (dir === "right") {
              if (
                curItem?.folderNode?.has_children &&
                !expandedRef.current.has(curItem.folderNode.path)
              ) {
                void handleToggleExpandRef.current(curItem.folderNode);
                return;
              }
              keyboardPaneRef.current = "content";
              setKeyboardPane("content");
              if (isTrackTableSource(src) && !selectedFilePathRef.current && displayedRowsRef.current.length > 0) {
                stepTrackSelection(1);
              } else if (src.kind === "loops" && !selectedLoopIdRef.current && displayedLoopsRef.current.length > 0) {
                stepLoopSelection(1);
              } else if (src.kind === "midi" && !selectedMidiIdRef.current && displayedMidiClipsRef.current.length > 0) {
                stepMidiSelection("down");
              }
              return;
            }
            if (dir === "left") {
              if (curItem?.folderNode && expandedRef.current.has(curItem.folderNode.path)) {
                void handleToggleExpandRef.current(curItem.folderNode);
              }
              return;
            }
          }

          // Content pane navigation
          if (isTrackTableSource(src)) {
            if (dir === "left") {
              e.preventDefault();
              e.stopPropagation();
              blurNonTextFocus();
              keyboardPaneRef.current = "sidebar";
              setKeyboardPane("sidebar");
              return;
            }
            if (dir === "up" || dir === "down") {
              e.preventDefault();
              e.stopPropagation();
              blurNonTextFocus();
              stepTrackSelection(dir === "down" ? 1 : -1);
              return;
            }
            return;
          }

          if (src.kind === "loops") {
            if (dir === "left") {
              e.preventDefault();
              e.stopPropagation();
              blurNonTextFocus();
              keyboardPaneRef.current = "sidebar";
              setKeyboardPane("sidebar");
              return;
            }
            if (dir === "up" || dir === "down") {
              e.preventDefault();
              e.stopPropagation();
              blurNonTextFocus();
              stepLoopSelection(dir === "down" ? 1 : -1);
              return;
            }
            return;
          }

          if (src.kind === "midi") {
            e.preventDefault();
            e.stopPropagation();
            blurNonTextFocus();
            const exitedLeft = stepMidiSelection(dir);
            if (exitedLeft || (dir === "left" && displayedMidiClipsRef.current.length === 0)) {
              keyboardPaneRef.current = "sidebar";
              setKeyboardPane("sidebar");
            }
            return;
          }

          // In Recordings / Sets / Packs sub-views, Left arrow jumps back to sidebar
          if (dir === "left") {
            const targetEl = e.target instanceof HTMLElement ? e.target : null;
            if (targetEl?.closest('[role="slider"]')) return;
            e.preventDefault();
            e.stopPropagation();
            blurNonTextFocus();
            keyboardPaneRef.current = "sidebar";
            setKeyboardPane("sidebar");
            return;
          }
          return;
        }

        // Enter key -> activate selected item
        if (e.key === "Enter" && !e.metaKey && !e.ctrlKey && !e.altKey) {
          if (e.repeat) return;

          if (pane === "sidebar" && !inSearch) {
            e.preventDefault();
            e.stopPropagation();
            const curKey = sourceCacheKey(src);
            const curItem = visibleSidebarItemsRef.current.find((it) => it.key === curKey);
            if (curItem?.folderNode?.has_children) {
              void handleToggleExpandRef.current(curItem.folderNode);
            } else {
              keyboardPaneRef.current = "content";
              setKeyboardPane("content");
              if (isTrackTableSource(src) && !selectedFilePathRef.current && displayedRowsRef.current.length > 0) {
                stepTrackSelection(1);
              } else if (src.kind === "loops" && !selectedLoopIdRef.current && displayedLoopsRef.current.length > 0) {
                stepLoopSelection(1);
              } else if (src.kind === "midi" && !selectedMidiIdRef.current && displayedMidiClipsRef.current.length > 0) {
                stepMidiSelection("down");
              }
            }
            return;
          }

          if (isTrackTableSource(src) && selectedFilePathRef.current) {
            const row = displayedRowsRef.current.find(
              (r) => r.file_path === selectedFilePathRef.current
            );
            if (row) {
              e.preventDefault();
              e.stopPropagation();
              if (inSearch && e.target instanceof HTMLElement) e.target.blur();
              handleSelectRowRef.current(row.file_path);
              return;
            }
          }

          if (src.kind === "loops" && selectedLoopIdRef.current) {
            const lp = displayedLoopsRef.current.find((l) => l.id === selectedLoopIdRef.current);
            if (lp) {
              e.preventDefault();
              e.stopPropagation();
              if (inSearch && e.target instanceof HTMLElement) e.target.blur();
              void handleLoadLoopRef.current(lp, effectiveTargetLaneRef.current);
            }
            return;
          }

          if (src.kind === "midi" && selectedMidiIdRef.current) {
            const clip = displayedMidiClipsRef.current.find(
              (c) => c.id === selectedMidiIdRef.current
            );
            if (clip) {
              e.preventDefault();
              e.stopPropagation();
              if (inSearch && e.target instanceof HTMLElement) e.target.blur();
              void handleLoadMidiClipRef.current(clip, effectiveTargetLaneRef.current);
            }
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
    }, [isActive, isDocked]);

    // Close floating row menu if dock collapses
    useEffect(() => {
      if (isCollapsedDock) {
        setRowMenu(null);
        setOpenColorPickerPath(null);
      }
    }, [isCollapsedDock]);

    const activeMenuRow = useMemo(() => {
      if (!rowMenu) return null;
      return displayedRows.find((r) => r.file_path === rowMenu.filePath) ?? null;
    }, [rowMenu, displayedRows]);

    const unanalyzedInView = useMemo(
      () =>
        displayedRows.filter(
          (r) =>
            (r.analysis_status === "unimported" || r.analysis_status === "error") &&
            !activeIngestByPath.has(r.file_path)
        ),
      [displayedRows, activeIngestByPath]
    );

    const activeJobs = useMemo(
      () => ingestJobs.filter((j) => j.status === "processing" || j.status === "queued"),
      [ingestJobs]
    );
    const processingJob = useMemo(
      () => ingestJobs.find((j) => j.status === "processing") ?? null,
      [ingestJobs]
    );

    const renderSortIcon = (field: SortField) => {
      if (sortField !== field) return null;
      return sortDir === "asc" ? (
        <ArrowUp className="ml-1 inline size-3 text-zinc-400" />
      ) : (
        <ArrowDown className="ml-1 inline size-3 text-zinc-400" />
      );
    };

    const headerTitle =
      source.kind === "folder"
        ? source.name
        : source.kind === "pack"
          ? samplePacks.find((p) => p.id === source.packId)?.name ?? source.name
          : source.kind === "packs"
            ? "Sample Packs"
            : source.kind === "sets"
              ? "Sets"
              : source.kind === "recordings"
                ? "Recordings"
                : source.kind === "midi"
                  ? "MIDI Tracks"
                  : source.kind === "analyzed"
                    ? "Analyzed Stems"
                    : source.kind === "all"
                      ? "All Library"
                      : "Smart Loops & Lyrics";

    const activeSearchValue =
      source.kind === "loops"
        ? loopSearchText
        : source.kind === "midi"
          ? midiSearch
          : trackSearch;
    const activeKeyMatch = source.kind === "loops" ? compatibleOnly : keyMatchTracksOnly;
    const activeBpmMatch = source.kind === "loops" ? bpmMatchLoopsOnly : bpmMatchTracksOnly;
    const activeItemCount =
      source.kind === "loops"
        ? displayedLoops.length
        : source.kind === "midi"
          ? displayedMidiClips.length
          : source.kind === "packs"
            ? samplePacks.length
            : source.kind === "sets"
              ? sets.length
              : source.kind === "recordings"
                ? recordings.length
                : displayedRows.length;

    const handleOpenAndFocusSearch = () => {
      pendingFocusSearchRef.current = true;
      onChangeDockMode?.("small");
    };

    // Closed single-bar dock at the bottom of PerformanceView (click or drag up to open)
    if (isCollapsedDock && onChangeDockMode) {
      return (
        <div
          role="button"
          tabIndex={0}
          onPointerDown={onCollapsedBarPointerDown}
          onClick={() => onChangeDockMode("small")}
          onKeyDown={(e) => {
            if (e.target !== e.currentTarget) return;
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              onChangeDockMode("small");
            }
          }}
          title="Click or drag up to open library"
          className="group relative flex h-[38px] shrink-0 cursor-pointer items-center gap-2 rounded-lg border border-white/[0.09] bg-[#101013] px-3 text-xs text-zinc-200 transition-colors hover:border-white/[0.16] hover:bg-[#16161b] select-none"
        >
          {/* Subtle top grab-bar indicator */}
          <span
            aria-hidden="true"
            className="pointer-events-none absolute top-[3px] left-1/2 h-[2.5px] w-10 -translate-x-1/2 rounded-full bg-white/12 transition-colors group-hover:bg-white/30"
          />

          {/* Left: Source icon + title + count + active ingest indicator */}
          <div className="flex min-w-0 items-center gap-2">
            <span className="flex size-5 shrink-0 items-center justify-center rounded bg-white/[0.06] text-zinc-400 transition-colors group-hover:bg-white/[0.12] group-hover:text-white">
              <ChevronUp className="size-3.5" />
            </span>
            {source.kind === "analyzed" ? (
              <Layers className="size-3.5 shrink-0 text-emerald-400" />
            ) : source.kind === "sets" ? (
              <Disc3 className="size-3.5 shrink-0 text-violet-400" />
            ) : source.kind === "pack" || source.kind === "packs" ? (
              <Package className="size-3.5 shrink-0 text-amber-400" />
            ) : source.kind === "recordings" ? (
              <CircleDot
                className={cn("size-3.5 shrink-0 text-rose-400", recording && "animate-pulse")}
              />
            ) : source.kind === "all" ? (
              <Library className="size-3.5 shrink-0 text-zinc-300" />
            ) : source.kind === "loops" ? (
              <Headphones className="size-3.5 shrink-0 text-sky-400" />
            ) : source.kind === "midi" ? (
              <Piano className="size-3.5 shrink-0 text-violet-400" />
            ) : (
              <SolidFolderIcon className="text-zinc-300" />
            )}
            <span className="truncate text-[13px] font-semibold text-white">
              {headerTitle}
            </span>
            <span className="shrink-0 font-mono text-[11px] text-zinc-400">
              {loadingRows ? "Scanning…" : activeItemCount}
            </span>
            {activeJobs.length > 0 && (
              <span className="ml-1 inline-flex shrink-0 items-center gap-1 rounded bg-sky-500/15 px-1.5 py-0.5 font-mono text-[10px] text-sky-300">
                <Led size="sm" label="Ingest" on blink />
                {activeJobs.length} analyzing
              </span>
            )}
          </div>

          {/* Middle: Quick search pill (opens library & focuses search) + Key Match toggle */}
          <div
            className="ml-2 flex min-w-0 flex-1 items-center gap-2"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="relative hidden min-w-[160px] max-w-[280px] flex-1 sm:block">
              <button
                type="button"
                onClick={handleOpenAndFocusSearch}
                className="flex h-6.5 w-full items-center gap-2 rounded-md border border-white/[0.08] bg-[#18181c] pr-7 pl-2.5 text-left text-[11.5px] transition-colors hover:border-white/[0.16] hover:bg-[#1e1e24]"
              >
                <Search className="size-3 shrink-0 text-zinc-500" />
                <span
                  className={cn(
                    "truncate",
                    activeSearchValue ? "text-zinc-100" : "text-zinc-500"
                  )}
                >
                  {activeSearchValue || "Filter title, artist, BPM, key..."}
                </span>
              </button>
              {activeSearchValue && (
                <button
                  type="button"
                  title="Clear search filter"
                  aria-label="Clear search filter"
                  onClick={() => {
                    if (source.kind === "loops") setLoopSearchText("");
                    else if (source.kind === "midi") setMidiSearch("");
                    else setTrackSearch("");
                  }}
                  className="absolute top-1/2 right-2 -translate-y-1/2 text-zinc-500 hover:text-zinc-200"
                >
                  <X className="size-3" />
                </button>
              )}
            </div>

            <button
              type="button"
              onClick={() => {
                if (source.kind === "loops") setCompatibleOnly((v) => !v);
                else setKeyMatchTracksOnly((v) => !v);
              }}
              title={keyFilterTooltip}
              className={cn(
                "hidden h-6.5 shrink-0 rounded-md border px-2 font-mono text-[11px] font-medium transition-colors md:inline-flex md:items-center",
                activeKeyMatch
                  ? "border-[#3b82f6] bg-[#3b82f6]/20 text-sky-200"
                  : "border-white/[0.08] bg-white/[0.03] text-zinc-400 hover:bg-white/[0.07] hover:text-zinc-200"
              )}
            >
              Key {masterCamelot} ±1
            </button>

            <button
              type="button"
              onClick={() => {
                if (source.kind === "loops") setBpmMatchLoopsOnly((v) => !v);
                else setBpmMatchTracksOnly((v) => !v);
              }}
              title={bpmFilterTooltip}
              className={cn(
                "hidden h-6.5 shrink-0 rounded-md border px-2 font-mono text-[11px] font-medium transition-colors md:inline-flex md:items-center",
                activeBpmMatch
                  ? "border-[#3b82f6] bg-[#3b82f6]/20 text-sky-200"
                  : "border-white/[0.08] bg-white/[0.03] text-zinc-400 hover:bg-white/[0.07] hover:text-zinc-200"
              )}
            >
              BPM {masterBpmLabel} ±10%
            </button>
          </div>

          {/* Right: Open & Large actions */}
          <div className="ml-auto flex shrink-0 items-center gap-1.5" onClick={(e) => e.stopPropagation()}>
            <button
              type="button"
              onClick={() => onChangeDockMode("small")}
              title="Open library drawer"
              className="flex h-6 items-center gap-1 rounded border border-white/[0.09] bg-white/[0.05] px-2 text-[11px] font-medium text-zinc-200 transition-colors hover:bg-white/[0.11] hover:text-white"
            >
              <ChevronUp className="size-3.5" />
              Open
            </button>
            <button
              type="button"
              onClick={() => onChangeDockMode("large")}
              title="Open library in Large view"
              className="flex h-6 items-center gap-1 rounded bg-[#3b82f6]/18 px-2 text-[11px] font-semibold text-sky-300 ring-1 ring-[#3b82f6]/40 transition-colors hover:bg-[#3b82f6] hover:text-white"
            >
              <Maximize2 className="size-3" />
              Large
            </button>
          </div>
        </div>
      );
    }

    const renderDockSizeControls = () => {
      if (!isDocked || !onChangeDockMode) return null;
      return (
        <div className="ml-1 flex items-center gap-1 border-l border-white/[0.08] pl-1.5">
          {isLargeDock ? (
            <button
              type="button"
              onClick={() => onChangeDockMode("small")}
              title="Shrink library back to compact dock"
              className="flex h-6 items-center gap-1 rounded bg-[#3b82f6] px-2 text-[11px] font-semibold text-white transition-colors hover:bg-[#2563eb]"
            >
              <Minimize2 className="size-3" />
              Small
            </button>
          ) : (
            <button
              type="button"
              onClick={() => onChangeDockMode("large")}
              title="Expand library large to select a track"
              className="flex h-6 items-center gap-1 rounded bg-[#3b82f6]/18 px-2 text-[11px] font-semibold text-sky-300 ring-1 ring-[#3b82f6]/40 transition-colors hover:bg-[#3b82f6] hover:text-white"
            >
              <Maximize2 className="size-3" />
              Large
            </button>
          )}
          <button
            type="button"
            onClick={() => onChangeDockMode("collapsed")}
            title="Close library to single bottom bar"
            aria-label="Close library to single bottom bar"
            className="flex h-6 items-center gap-1 rounded border border-white/[0.09] bg-white/[0.04] px-2 text-[11px] font-medium text-zinc-300 transition-colors hover:bg-white/[0.1] hover:text-white"
          >
            <ChevronDown className="size-3.5" />
            Close
          </button>
        </div>
      );
    };

    return (
      <div className="flex min-h-0 flex-1 overflow-hidden rounded-lg border border-white/[0.08] bg-[#0b0b0d]">
        {/* Left Sidebar — djay Pro "My Files" */}
        <aside
          ref={sidebarRef}
          className={cn(
            "flex shrink-0 flex-col border-r border-white/[0.08] bg-[#121215] transition-colors select-none",
            isSmallDock ? "w-[208px]" : "w-[248px]",
            keyboardPane === "sidebar" && "ring-1 ring-inset ring-emerald-400/50 bg-emerald-500/[0.02]"
          )}
        >
          {/* My Files Header */}
          <div
            className={cn(
              "flex items-center justify-between px-3",
              isSmallDock ? "pt-1.5 pb-1" : "pt-3 pb-2"
            )}
          >
            <span className={cn("font-semibold tracking-tight text-white/95", isSmallDock ? "text-[12px]" : "text-[13.5px]")}>
              My Files
            </span>
            <button
              type="button"
              onClick={handleAddRootFolder}
              title="Add folder to My Files"
              aria-label="Add folder to My Files"
              className="flex size-5.5 items-center justify-center rounded-md text-[#3b82f6] transition-colors hover:bg-white/[0.08] hover:text-[#60a5fa]"
            >
              <Plus className="size-4 stroke-[2.2]" />
            </button>
          </div>

          {/* Expandable Folder Tree */}
          <div className="flex-1 overflow-y-auto px-2 pb-2">
            {rootFolders.length === 0 ? (
              <button
                type="button"
                onClick={handleAddRootFolder}
                className="mt-1 flex w-full flex-col items-center gap-1.5 rounded-md border border-dashed border-white/15 px-3 py-4 text-center text-xs text-zinc-400 transition-colors hover:border-[#3b82f6]/60 hover:bg-white/[0.03] hover:text-zinc-200"
              >
                <Plus className="size-4 text-[#3b82f6]" />
                <span>Add a music folder</span>
              </button>
            ) : (
              <div className="flex flex-col gap-0.5">
                {rootFolders.map((folder) => (
                  <FolderTreeNode
                    key={folder.path}
                    node={folder}
                    depth={0}
                    isRoot
                    selectedPath={source.kind === "folder" ? source.path : null}
                    expanded={expanded}
                    childrenMap={childrenMap}
                    loadingPaths={loadingSubfolders}
                    onSelect={handleSelectFolder}
                    onToggleExpand={handleToggleExpand}
                    onRemoveRoot={handleRemoveRootFolder}
                  />
                ))}
              </div>
            )}
          </div>

          {/* Compact MashedUp Collections */}
          <div className={cn("border-t border-white/[0.08] px-2", isSmallDock ? "py-1" : "py-2")}>
            {!isSmallDock && (
              <div className="mb-1 px-2 text-[10.5px] font-semibold tracking-wider text-zinc-500 uppercase">
                MashedUp
              </div>
            )}
            <div className={cn(isSmallDock ? "grid grid-cols-2 gap-0.5" : "flex flex-col gap-0.5")}>
              <button
                type="button"
                data-library-sidebar-key="analyzed"
                onClick={() => setSource({ kind: "analyzed" })}
                title="Analyzed Stems"
                className={cn(
                  "flex items-center gap-1.5 rounded-[6px] transition-colors",
                  isSmallDock ? "h-6 flex-1 justify-center px-1.5 text-[11px]" : "h-[28px] px-2 text-[12.5px]",
                  source.kind === "analyzed"
                    ? "bg-[#3c3c41] text-white"
                    : "text-zinc-300 hover:bg-white/[0.06]"
                )}
              >
                <Layers className="size-3 shrink-0 text-emerald-400" />
                <span className="truncate text-left">{isSmallDock ? "Ready" : "Analyzed Stems"}</span>
                {!isSmallDock && (
                  <span className="ml-auto font-mono text-[11px] text-zinc-400">{analyzedCount}</span>
                )}
              </button>

              <button
                type="button"
                data-library-sidebar-key="all"
                onClick={() => setSource({ kind: "all" })}
                title="All Library Tracks"
                className={cn(
                  "flex items-center gap-1.5 rounded-[6px] transition-colors",
                  isSmallDock ? "h-6 flex-1 justify-center px-1.5 text-[11px]" : "h-[28px] px-2 text-[12.5px]",
                  source.kind === "all"
                    ? "bg-[#3c3c41] text-white"
                    : "text-zinc-300 hover:bg-white/[0.06]"
                )}
              >
                <Library className="size-3 shrink-0 text-zinc-300" />
                <span className="truncate text-left">{isSmallDock ? "All" : "All Library"}</span>
                {!isSmallDock && (
                  <span className="ml-auto font-mono text-[11px] text-zinc-400">{tracks.length}</span>
                )}
              </button>

              <button
                type="button"
                data-library-sidebar-key="loops"
                onClick={() => setSource({ kind: "loops" })}
                title="Smart Loops & Lyrics"
                className={cn(
                  "flex items-center gap-1.5 rounded-[6px] transition-colors",
                  isSmallDock ? "h-6 flex-1 justify-center px-1.5 text-[11px]" : "h-[28px] px-2 text-[12.5px]",
                  source.kind === "loops"
                    ? "bg-[#3c3c41] text-white"
                    : "text-zinc-300 hover:bg-white/[0.06]"
                )}
              >
                <Headphones className="size-3 shrink-0 text-sky-400" />
                <span className="truncate text-left">{isSmallDock ? "Loops" : "Loops & Lyrics"}</span>
              </button>

              <button
                type="button"
                data-library-sidebar-key="midi"
                onClick={() => setSource({ kind: "midi" })}
                title="Saved Loopable MIDI Tracks"
                className={cn(
                  "flex items-center gap-1.5 rounded-[6px] transition-colors",
                  isSmallDock ? "h-6 flex-1 justify-center px-1.5 text-[11px]" : "h-[28px] px-2 text-[12.5px]",
                  source.kind === "midi"
                    ? "bg-violet-500/22 text-violet-200 ring-1 ring-violet-400/50"
                    : "text-zinc-300 hover:bg-white/[0.06]"
                )}
              >
                <Piano className="size-3 shrink-0 text-violet-400" />
                <span className="truncate text-left">MIDI</span>
                {!isSmallDock && (
                  <span className="ml-auto font-mono text-[11px] text-zinc-400">
                    {midiClips.length}
                  </span>
                )}
              </button>

              <button
                type="button"
                data-library-sidebar-key="sets"
                onClick={() => {
                  setSource({ kind: "sets" });
                  if (isSmallDock) onChangeDockMode?.("large");
                }}
                title="Saved Sample Sets"
                className={cn(
                  "flex items-center gap-1.5 rounded-[6px] transition-colors",
                  isSmallDock ? "h-6 flex-1 justify-center px-1.5 text-[11px]" : "h-[28px] px-2 text-[12.5px]",
                  source.kind === "sets"
                    ? "bg-[#3c3c41] text-white"
                    : "text-zinc-300 hover:bg-white/[0.06]"
                )}
              >
                <Disc3 className="size-3 shrink-0 text-violet-400" />
                <span className="truncate text-left">Sets</span>
                {!isSmallDock && (
                  <span className="ml-auto font-mono text-[11px] text-zinc-400">
                    {sets.length}
                  </span>
                )}
              </button>

              <button
                type="button"
                data-library-sidebar-key="recordings"
                onClick={() => setSource({ kind: "recordings" })}
                title="Recorded Live Sets (WAV / FLAC)"
                className={cn(
                  "flex items-center gap-1.5 rounded-[6px] transition-colors",
                  isSmallDock ? "h-6 flex-1 justify-center px-1.5 text-[11px]" : "h-[28px] px-2 text-[12.5px]",
                  source.kind === "recordings"
                    ? "bg-[#3c3c41] text-white"
                    : "text-zinc-300 hover:bg-white/[0.06]"
                )}
              >
                <CircleDot
                  className={cn("size-3 shrink-0 text-rose-400", recording && "animate-pulse")}
                />
                <span className="truncate text-left">Recordings</span>
                {!isSmallDock && (
                  <span className="ml-auto font-mono text-[11px] text-zinc-400">
                    {recordings.length}
                  </span>
                )}
              </button>

              <div className={cn("flex flex-col", isSmallDock && "col-span-2")}>
                <button
                  type="button"
                  data-library-sidebar-key="packs"
                  onClick={() => {
                    setSource({ kind: "packs" });
                    if (isSmallDock) onChangeDockMode?.("large");
                  }}
                  title="Browse, Create & Install Sample Packs"
                  className={cn(
                    "flex w-full items-center gap-1.5 rounded-[6px] transition-colors",
                    isSmallDock ? "h-6 px-1.5 text-[11px]" : "h-[28px] px-2 text-[12.5px]",
                    source.kind === "packs"
                      ? "bg-[#3c3c41] text-white"
                      : "text-zinc-300 hover:bg-white/[0.06]"
                  )}
                >
                  <Package className="size-3 shrink-0 text-amber-400" />
                  <span className="truncate text-left">Sample Packs</span>
                  <span className="ml-auto font-mono text-[11px] text-zinc-400">
                    {samplePacks.length > 0 ? samplePacks.length : "Hub"}
                  </span>
                </button>

                {samplePacks.length > 0 && (
                  <div className="mt-0.5 flex max-h-28 flex-col gap-0.5 overflow-y-auto pl-2.5">
                    {samplePacks.map((pack) => {
                      const active = source.kind === "pack" && source.packId === pack.id;
                      return (
                        <button
                          key={pack.id}
                          type="button"
                          data-library-sidebar-key={`pack:${pack.id}`}
                          onClick={() =>
                            setSource({ kind: "pack", packId: pack.id, name: pack.name })
                          }
                          title={`${pack.name} (${pack.loop_count} samples · ${pack.track_count} tracks)`}
                          className={cn(
                            "flex items-center gap-1.5 rounded-[6px] transition-colors",
                            isSmallDock ? "h-6 px-1.5 text-[11px]" : "h-[25px] px-2 text-[12px]",
                            active
                              ? "bg-[#3c3c41] text-white"
                              : "text-zinc-400 hover:bg-white/[0.06] hover:text-zinc-200"
                          )}
                        >
                          <Package className="size-3 shrink-0 text-amber-400/80" />
                          <span className="min-w-0 flex-1 truncate text-left">{pack.name}</span>
                          <span className="shrink-0 font-mono text-[10.5px] text-zinc-500">
                            {pack.loop_count}
                          </span>
                        </button>
                      );
                    })}
                  </div>
                )}
              </div>
            </div>
          </div>

          {/* Compact Utility Footer (shown in large/full mode or when ingest is active) */}
          {(!isSmallDock || activeJobs.length > 0) && (
            <div className="flex flex-col gap-1.5 border-t border-white/[0.08] bg-[#101012] p-2">
              {activeJobs.length > 0 && (
                <button
                  type="button"
                  onClick={() => setShowIngestDrawer((v) => !v)}
                  className="flex items-center gap-1.5 rounded-md border border-sky-500/30 bg-sky-500/10 px-2 py-1 text-left text-[11px] text-sky-200 transition-colors hover:bg-sky-500/15"
                >
                  <Led size="sm" label="AI Ingest Active" on blink />
                  <span className="min-w-0 flex-1 truncate font-medium">
                    AI Ingest ({activeJobs.length})
                  </span>
                </button>
              )}
              {!isSmallDock && (
                <div className="flex gap-1.5">
                  <button
                    type="button"
                    onClick={handleImportDjay}
                    disabled={importingDjay}
                    title="Sync dynamic beatgrids, manual grid edits, BPM & keys from djay Pro"
                    className="flex h-7 flex-1 items-center justify-center gap-1 rounded-md border border-white/[0.09] bg-white/[0.03] px-2 text-[11px] font-medium text-zinc-200 transition-colors hover:bg-white/[0.08] disabled:opacity-50"
                  >
                    {importingDjay ? (
                      <Loader2 className="size-3 animate-spin text-sky-400" />
                    ) : (
                      <Disc3 className="size-3 text-sky-400" />
                    )}
                    <span className="truncate">Sync djay</span>
                  </button>
                  <button
                    type="button"
                    onClick={handleSeedDemo}
                    disabled={seeding}
                    title="Generate 2 multi-stem demo mashup tracks"
                    className="flex h-7 items-center justify-center gap-1 rounded-md border border-white/[0.09] bg-white/[0.03] px-2 text-[11px] font-medium text-zinc-200 transition-colors hover:bg-white/[0.08] disabled:opacity-50"
                  >
                    <Sparkles className="size-3 text-amber-400" />
                    <span>Demo</span>
                  </button>
                </div>
              )}
            </div>
          )}
        </aside>

        {/* Right Main Pane */}
        <section className="flex min-w-0 flex-1 flex-col bg-[#0b0b0d]">
          {source.kind === "sets" ? (
            <SampleSetsView
              sets={sets}
              tracks={tracks}
              samplePacks={samplePacks}
              activeSetId={activeSetId}
              cuePreviewLoopId={cuePreviewLoopId}
              onActiveSetChange={onActiveSetChange}
              onSetsChanged={onSetsChanged}
              onRefreshLibrary={onRefreshLibrary}
              onEditSample={onEditSample}
              onOpenPrep={onOpenPrep}
              onSwitchToLive={onSwitchToLive}
              onNotify={onNotify}
              dockControls={renderDockSizeControls()}
            />
          ) : source.kind === "recordings" ? (
            <RecordingsView
              isActive={isActive && !isDocked && keyboardPane !== "sidebar"}
              recordings={recordings}
              loading={loadingRecordings}
              recording={recording}
              trackPreviewTrackId={trackPreviewTrackId}
              trackPreviewPlaying={trackPreviewPlaying}
              trackPreviewDurationSec={trackPreviewDurationSec}
              onRefreshRecordings={() => void handleRefreshRecordings()}
              onOpenSongForPrepare={onOpenSongForPrepare}
              onNotify={onNotify}
              dockControls={renderDockSizeControls()}
            />
          ) : source.kind === "packs" ? (
            <div className="flex min-h-0 flex-1 flex-col p-2">
              <SamplePacksView
                tracks={tracks}
                samplePacks={samplePacks}
                visibleLaneCount={visibleLaneCount}
                cuePreviewLoopId={cuePreviewLoopId}
                trackPreviewTrackId={trackPreviewTrackId}
                trackPreviewPlaying={trackPreviewPlaying}
                onRefreshLibrary={onRefreshLibrary}
                onActiveSetChange={onActiveSetChange}
                onEditSample={onEditSample}
                onOpenPrep={onOpenPrep}
                onNotify={onNotify}
                dockControls={renderDockSizeControls()}
              />
            </div>
          ) : source.kind === "midi" ? (
            <div className="flex min-h-0 min-w-0 flex-1 flex-col bg-[#090a0f]">
              <div className="flex shrink-0 flex-wrap items-center justify-between gap-2.5 border-b border-white/[0.08] bg-[#101117] px-4 py-2">
                <div className="flex min-w-0 items-center gap-2.5">
                  <div className="flex size-7 shrink-0 items-center justify-center rounded-lg bg-violet-500/20 text-violet-300 ring-1 ring-violet-400/40">
                    <Piano className="size-3.5" />
                  </div>
                  <div className="min-w-0">
                    <div className="text-[13px] font-semibold text-white">
                      MIDI Tracks
                      <span className="ml-2 font-mono text-[11px] font-normal text-zinc-400">
                        {loadingMidiClips ? "Loading…" : `${displayedMidiClips.length} saved`}
                      </span>
                    </div>
                  </div>
                </div>

                <div className="flex flex-wrap items-center gap-2">
                  <div className="relative w-56">
                    <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-zinc-500" />
                    <input
                      ref={midiSearchInputRef}
                      type="text"
                      value={midiSearch}
                      onChange={(e) => setMidiSearch(e.target.value)}
                      placeholder="Search MIDI tracks, instruments…"
                      className="h-7 w-full rounded-md border border-white/[0.09] bg-[#18181c] pr-7 pl-8 text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-violet-400/60 focus:outline-none"
                    />
                    {midiSearch && (
                      <button
                        type="button"
                        onClick={() => setMidiSearch("")}
                        aria-label="Clear MIDI search"
                        className="absolute top-1/2 right-2 -translate-y-1/2 text-zinc-500 hover:text-zinc-200"
                      >
                        <X className="size-3" />
                      </button>
                    )}
                  </div>

                  {/* Target Lane selector matching Loops & Lyrics */}
                  <div className="flex items-center gap-1 rounded-md border border-white/[0.08] bg-[#15151a] p-0.5">
                    <span className="px-1.5 font-mono text-[10px] text-zinc-400 uppercase">
                      Lane
                    </span>
                    {visibleLaneIndices.map((idx) => (
                      <button
                        key={idx}
                        type="button"
                        onClick={() => setTargetLane(idx)}
                        className={cn(
                          "h-5.5 rounded px-1.5 font-mono text-[10.5px] font-semibold transition-colors",
                          effectiveTargetLane === idx
                            ? "bg-primary text-primary-foreground"
                            : "text-zinc-400 hover:bg-white/[0.07] hover:text-zinc-200"
                        )}
                      >
                        L{idx + 1}
                      </button>
                    ))}
                  </div>

                  {onCreateMidiTrack && (
                    <Button
                      type="button"
                      size="xs"
                      onClick={onCreateMidiTrack}
                      className="h-7 gap-1.5 bg-violet-600 px-3 text-xs font-semibold text-white hover:bg-violet-500"
                    >
                      <Plus className="size-3.5" />
                      New MIDI Track
                    </Button>
                  )}

                  {renderDockSizeControls()}
                </div>
              </div>

              <div className="@container min-h-0 flex-1 overflow-y-auto p-4">
                {loadingMidiClips ? (
                  <div className="flex h-48 items-center justify-center gap-2 text-xs text-muted-foreground">
                    <Loader2 className="size-4 animate-spin" />
                    <span>Loading MIDI tracks…</span>
                  </div>
                ) : displayedMidiClips.length === 0 ? (
                  <div className="flex h-full min-h-[260px] flex-col items-center justify-center gap-3 rounded-xl border border-dashed border-violet-400/20 bg-violet-500/[0.02] p-6 text-center">
                    <div className="flex size-11 items-center justify-center rounded-full bg-violet-500/20 text-violet-300">
                      <Piano className="size-5" />
                    </div>
                    <div className="space-y-1">
                      <p className="text-sm font-semibold text-foreground">
                        {midiSearch.trim()
                          ? "No matching MIDI tracks"
                          : "No MIDI tracks created yet"}
                      </p>
                      <p className="max-w-sm text-xs text-muted-foreground">
                        Create a loopable MIDI track with built-in synths, an 808 drum kit, or any installed AU / VST3 instrument — synced to Master BPM.
                      </p>
                    </div>
                    {onCreateMidiTrack && (
                      <Button
                        size="sm"
                        className="gap-1.5 bg-violet-600 text-xs font-semibold text-white hover:bg-violet-500"
                        onClick={onCreateMidiTrack}
                      >
                        <Plus className="size-3.5" />
                        Create MIDI Track
                      </Button>
                    )}
                  </div>
                ) : (
                  <div
                    ref={midiGridRef}
                    className="grid grid-cols-1 gap-3 @[560px]:grid-cols-2 @[920px]:grid-cols-3 @[1260px]:grid-cols-4"
                  >
                    {displayedMidiClips.map((clip) => {
                      const accent = resolveSampleAccentColor(
                        "instrumental",
                        clip.color ?? "#8b5cf6"
                      );
                      const isAuditioning = cuePreviewLoopId === clip.id;
                      const isSelected = selectedMidiId === clip.id;
                      const isOneShot = clip.play_mode === "one_shot";
                      const isDrumKit = clip.instrument_id === "builtin:drums_808";
                      const barsLabel = formatBarsShort(
                        clip.length_beats,
                        Math.max(1, Math.round(clip.length_beats / 4))
                      );
                      const formatTag =
                        clip.instrument_format === "au"
                          ? "AU"
                          : clip.instrument_format === "vst3"
                            ? "VST3"
                            : clip.instrument_format === "sampler"
                              ? "SAMPLER"
                              : "SYNTH";

                      return (
                        <div
                          key={clip.id}
                          ref={(el) => {
                            if (el) midiItemRefs.current.set(clip.id, el);
                            else midiItemRefs.current.delete(clip.id);
                          }}
                          role="button"
                          tabIndex={0}
                          onClick={() => {
                            setSelectedMidiId(clip.id);
                            setKeyboardPane("content");
                          }}
                          onDoubleClick={() => {
                            if (onEditMidiClip) {
                              onEditMidiClip(clip.id);
                            } else {
                              void handleLoadMidiClip(clip, effectiveTargetLane);
                            }
                          }}
                          onKeyDown={(e) => {
                            if (e.key === "Enter" || e.key === " ") {
                              e.preventDefault();
                              void handleLoadMidiClip(clip, effectiveTargetLane);
                            }
                          }}
                          style={{
                            backgroundImage: isAuditioning
                              ? `linear-gradient(180deg, color-mix(in srgb, ${accent.color} 26%, #1c2435) 0%, color-mix(in srgb, ${accent.color} 16%, #131926) 100%)`
                              : `linear-gradient(180deg, color-mix(in srgb, ${accent.color} 14%, #212838) 0%, color-mix(in srgb, ${accent.color} 7%, #171c28) 100%)`,
                            borderColor: isSelected
                              ? "#34d399"
                              : isAuditioning
                                ? `color-mix(in srgb, ${accent.color} 60%, rgba(255, 255, 255, 0.2))`
                                : `color-mix(in srgb, ${accent.color} 40%, rgba(255, 255, 255, 0.14))`,
                            boxShadow: isSelected
                              ? "0 0 0 2px rgba(52, 211, 153, 0.85), 0 0 22px -4px rgba(52, 211, 153, 0.55)"
                              : isAuditioning
                                ? `inset 0 1px 0 color-mix(in srgb, ${accent.color} 35%, rgba(255, 255, 255, 0.14)), 0 0 18px -5px color-mix(in srgb, ${accent.color} 55%, transparent), 0 4px 12px -3px rgba(0, 0, 0, 0.65)`
                                : "inset 0 1px 0 rgba(255, 255, 255, 0.12), 0 4px 12px -3px rgba(0, 0, 0, 0.6)",
                          }}
                          className="group/card relative flex cursor-pointer flex-col gap-2 overflow-hidden rounded-[12px] border px-2.5 py-2.5 select-none outline-none transition-all hover:brightness-110 focus-visible:ring-1 focus-visible:ring-ring"
                        >
                          {/* Row 1: Glyph, Title + Instrument, Length/1-Shot Pill, Cue Audition */}
                          <div className="flex shrink-0 items-center gap-2">
                            <div
                              className="flex size-[34px] shrink-0 items-center justify-center rounded-[7px] border text-white"
                              style={{
                                background: `radial-gradient(circle at 38% 30%, color-mix(in srgb, ${accent.color} 62%, #ffffff) 0%, ${accent.color} 48%, color-mix(in srgb, ${accent.color} 35%, #0c1220) 100%)`,
                                borderColor: `color-mix(in srgb, ${accent.color} 50%, rgba(255, 255, 255, 0.24))`,
                                boxShadow: `0 2px 8px color-mix(in srgb, ${accent.color} 35%, rgba(0, 0, 0, 0.6)), inset 0 1px 0 rgba(255, 255, 255, 0.35)`,
                              }}
                            >
                              {isDrumKit ? (
                                <Drum className="size-4" />
                              ) : (
                                <Piano className="size-4" />
                              )}
                            </div>
                            <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                              <div className="truncate text-[13px] font-bold leading-[1.15] tracking-[-0.01em] text-[#f8fafc]">
                                {clip.label}
                              </div>
                              <div className="truncate text-[10.5px] leading-[1.2] text-[#a7b4c9]">
                                {clip.instrument_name}
                              </div>
                            </div>

                            <div className="flex shrink-0 items-center gap-1">
                              {isOneShot ? (
                                <span className="inline-flex h-6 shrink-0 items-center gap-1 rounded-full bg-[rgba(8,12,20,0.84)] px-2 font-mono text-[9.5px] font-extrabold tracking-[0.05em] text-amber-300 uppercase shadow-[inset_0_1px_3px_rgba(0,0,0,0.75),0_0_0_1px_rgba(251,191,36,0.36)]">
                                  <Zap className="size-2.5 shrink-0" />
                                  1-SHOT
                                </span>
                              ) : (
                                <span className="inline-flex h-6 shrink-0 items-center rounded-full bg-[rgba(8,12,20,0.84)] px-2 font-mono text-[10.5px] font-bold leading-none text-[#e2e8f0] shadow-[inset_0_1px_3px_rgba(0,0,0,0.75),0_0_0_1px_rgba(255,255,255,0.12)]">
                                  {barsLabel}
                                </span>
                              )}
                              <button
                                type="button"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  void toggleMidiPreview(clip);
                                }}
                                title={
                                  isAuditioning
                                    ? "Stop Cue Audition"
                                    : "Audition in Headphone Cue"
                                }
                                className={cn(
                                  "inline-flex size-6 shrink-0 items-center justify-center rounded-[7px] border transition-colors",
                                  isAuditioning
                                    ? "border-sky-400 bg-sky-500 text-slate-950 hover:bg-sky-400"
                                    : "border-white/[0.14] bg-white/[0.06] text-[#cbd5e1] hover:border-white/30 hover:bg-white/[0.14] hover:text-white"
                                )}
                              >
                                {isAuditioning ? (
                                  <Square className="size-2.5 fill-current" />
                                ) : (
                                  <Headphones className="size-3.5" />
                                )}
                              </button>
                            </div>
                          </div>

                          <div className="h-px w-full shrink-0 bg-white/[0.09]" />

                          {/* Row 2: MIDI + Format Badges, Key, Notes count, Edit/Delete */}
                          <div className="flex shrink-0 items-center justify-between gap-1.5 font-mono leading-none">
                            <div className="flex min-w-0 items-center gap-1">
                              <span
                                className="inline-flex shrink-0 items-center rounded-[5px] border px-1.5 py-[3px] text-[9.5px] font-extrabold tracking-[0.06em] uppercase"
                                style={{
                                  color: `color-mix(in srgb, ${accent.color} 78%, #ffffff)`,
                                  backgroundColor: `color-mix(in srgb, ${accent.color} 22%, rgba(10, 14, 24, 0.55))`,
                                  borderColor: `color-mix(in srgb, ${accent.color} 32%, transparent)`,
                                }}
                              >
                                MIDI
                              </span>
                              <span className="inline-flex shrink-0 items-center rounded-[5px] border border-white/[0.12] bg-black/35 px-1.5 py-[3px] text-[9.5px] font-semibold text-zinc-300">
                                {formatTag}
                              </span>
                              <span className="text-[10px] text-zinc-400">
                                {clip.notes.length} {clip.notes.length === 1 ? "note" : "notes"}
                              </span>
                            </div>

                            <div className="flex shrink-0 items-center gap-1">
                              {clip.camelot_key && !isDrumKit && (
                                <span
                                  className="inline-flex items-center rounded-[5px] border border-white/[0.1] bg-black/30 px-1.5 py-[3px] text-[10px] font-bold"
                                  style={{
                                    color: CAMELOT_COLORS[clip.camelot_key] ?? undefined,
                                  }}
                                >
                                  {clip.camelot_key}
                                </span>
                              )}
                              {onEditMidiClip && (
                                <button
                                  type="button"
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    onEditMidiClip(clip.id);
                                  }}
                                  title="Edit MIDI Track in Piano Roll"
                                  className="inline-flex size-5 items-center justify-center rounded border border-white/[0.1] bg-white/[0.04] text-zinc-300 hover:border-violet-400/50 hover:bg-violet-500/20 hover:text-white"
                                >
                                  <Pencil className="size-2.5" />
                                </button>
                              )}
                              <button
                                type="button"
                                onClick={(e) => void handleDeleteMidiClip(e, clip)}
                                title="Delete MIDI Track"
                                className="inline-flex size-5 items-center justify-center rounded border border-white/[0.1] bg-white/[0.04] text-zinc-400 hover:border-rose-500/50 hover:bg-rose-500/20 hover:text-rose-200"
                              >
                                <Trash2 className="size-2.5" />
                              </button>
                            </div>
                          </div>

                          {/* Row 3: Recessed Mini Piano Roll + Load into Lane button */}
                          <div className="relative">
                            <SlotMidiRoll
                              notes={clip.notes}
                              totalBeats={clip.length_beats}
                              color={accent.color}
                              playing={isAuditioning}
                              previewMode={isAuditioning}
                              className="h-[42px] shrink-0 rounded-[7px] border border-white/[0.08] bg-[rgba(7,10,17,0.88)] shadow-[inset_0_2px_5px_rgba(0,0,0,0.75)]"
                            />
                            <button
                              type="button"
                              onClick={(e) => {
                                e.stopPropagation();
                                void handleLoadMidiClip(clip, effectiveTargetLane);
                              }}
                              title={`Load into Lane ${effectiveTargetLane + 1}`}
                              className="absolute right-1.5 bottom-1.5 inline-flex items-center gap-1 rounded-md bg-violet-600 px-2 py-0.5 font-mono text-[10px] font-bold text-white shadow-md transition-colors hover:bg-violet-500"
                            >
                              → L{effectiveTargetLane + 1}
                            </button>
                          </div>
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>
            </div>
          ) : source.kind !== "loops" ? (
            <>
              {/* Slim Top Toolbar */}
              <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-white/[0.08] bg-[#101013] px-3 py-1.5">
                <div className="flex min-w-0 items-center gap-2">
                  <span className="truncate text-[13px] font-semibold text-white">
                    {headerTitle}
                  </span>
                  <span className="font-mono text-[11px] text-zinc-400">
                    {loadingRows ? "Scanning…" : `${displayedRows.length}`}
                  </span>
                </div>

                {/* Search Input */}
                <div className="relative ml-2 min-w-[180px] max-w-[300px] flex-1">
                  <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-zinc-500" />
                  <input
                    ref={searchInputRef}
                    type="text"
                    value={trackSearch}
                    onChange={(e) => setTrackSearch(e.target.value)}
                    placeholder="Filter title, artist, BPM, key..."
                    className="h-7 w-full rounded-md border border-white/[0.09] bg-[#18181c] pr-7 pl-8 text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-[#3b82f6]/60 focus:outline-none"
                  />
                  {trackSearch && (
                    <button
                      type="button"
                      onClick={() => setTrackSearch("")}
                      className="absolute top-1/2 right-2 -translate-y-1/2 text-zinc-500 hover:text-zinc-200"
                    >
                      <X className="size-3" />
                    </button>
                  )}
                </div>

                {/* Key Match Toggle */}
                <button
                  type="button"
                  onClick={() => setKeyMatchTracksOnly((v) => !v)}
                  title={keyFilterTooltip}
                  className={cn(
                    "h-7 rounded-md border px-2 font-mono text-[11px] font-medium transition-colors",
                    keyMatchTracksOnly
                      ? "border-[#3b82f6] bg-[#3b82f6]/20 text-sky-200"
                      : "border-white/[0.09] bg-white/[0.03] text-zinc-300 hover:bg-white/[0.07]"
                  )}
                >
                  Key {masterCamelot} ±1
                </button>

                {/* BPM ±10% Match Toggle */}
                <button
                  type="button"
                  onClick={() => setBpmMatchTracksOnly((v) => !v)}
                  title={bpmFilterTooltip}
                  className={cn(
                    "h-7 rounded-md border px-2 font-mono text-[11px] font-medium transition-colors",
                    bpmMatchTracksOnly
                      ? "border-[#3b82f6] bg-[#3b82f6]/20 text-sky-200"
                      : "border-white/[0.09] bg-white/[0.03] text-zinc-300 hover:bg-white/[0.07]"
                  )}
                >
                  BPM {masterBpmLabel} ±10%
                </button>

                {/* Right-side Quick Actions */}
                <div className="ml-auto flex items-center gap-1.5">
                  {unanalyzedInView.length > 0 && (
                    <button
                      type="button"
                      onClick={async () => {
                        const paths = unanalyzedInView.map((r) => r.file_path);
                        await api.enqueueIngest(paths);
                        onNotify(`Queued ${paths.length} track(s) for AI stem separation`);
                      }}
                      title="Separate 3 stems & extract loops for unanalyzed tracks in this view"
                      className="flex h-7 items-center gap-1 rounded-md border border-emerald-500/35 bg-emerald-500/12 px-2 text-[11px] font-medium text-emerald-300 transition-colors hover:bg-emerald-500/20"
                    >
                      <Sparkles className="size-3" />
                      Analyze ({unanalyzedInView.length})
                    </button>
                  )}

                  <button
                    type="button"
                    onClick={handleImportDjay}
                    disabled={importingDjay}
                    title="Sync BPM, Camelot keys & beatgrids from djay Pro for all My Files folders"
                    className="flex h-7 items-center gap-1 rounded-md border border-sky-500/30 bg-sky-500/10 px-2 text-[11px] font-medium text-sky-300 transition-colors hover:bg-sky-500/20 disabled:opacity-50"
                  >
                    {importingDjay ? (
                      <Loader2 className="size-3 animate-spin" />
                    ) : (
                      <Disc3 className="size-3" />
                    )}
                    <span>{importingDjay ? "Syncing…" : "Sync djay"}</span>
                  </button>

                  <button
                    type="button"
                    onClick={handleImportFiles}
                    className="flex h-7 items-center gap-1 rounded-md border border-white/[0.09] bg-white/[0.04] px-2 text-[11px] font-medium text-zinc-200 transition-colors hover:bg-white/[0.09]"
                  >
                    <FileAudio className="size-3" />
                    Add Files
                  </button>

                  {renderDockSizeControls()}
                </div>
              </div>

              {/* Active AI Ingest Banner (shown when ingest is running or drawer toggled) */}
              {(processingJob || showIngestDrawer) && ingestJobs.length > 0 && (
                <div className="flex shrink-0 flex-col gap-1 border-b border-white/[0.08] bg-[#13141a] px-3 py-1.5 text-[11px]">
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex min-w-0 items-center gap-2">
                      <Led
                        size="sm"
                        label="Ingest"
                        on={activeJobs.length > 0}
                        blink={activeJobs.length > 0}
                      />
                      <span className="shrink-0 font-mono font-semibold text-sky-300">
                        AI STEMS
                      </span>
                      <span className="truncate text-zinc-200">
                        {processingJob
                          ? `${processingJob.file_name} — ${processingJob.message}`
                          : `${ingestJobs.filter((j) => j.status === "done").length} done`}
                      </span>
                    </div>
                    <button
                      type="button"
                      onClick={() => setShowIngestDrawer((v) => !v)}
                      className="shrink-0 text-[11px] text-zinc-400 hover:text-white"
                    >
                      {showIngestDrawer ? "Hide queue" : `Queue (${ingestJobs.length})`}
                    </button>
                  </div>
                  {showIngestDrawer && (
                    <div className="mt-1 flex max-h-28 flex-col gap-1 overflow-y-auto border-t border-white/[0.06] pt-1">
                      {ingestJobs.slice(-12).reverse().map((j) => (
                        <div key={j.id} className="flex items-center justify-between gap-3">
                          <span className="truncate text-zinc-200">{j.file_name}</span>
                          <span
                            className={cn(
                              "shrink-0 truncate text-right",
                              j.status === "error"
                                ? "text-red-400"
                                : j.status === "done"
                                  ? "text-emerald-400"
                                  : "text-zinc-400"
                            )}
                          >
                            {j.message}
                          </span>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              )}

              {/* djay Pro Style Virtualized Track Table */}
              <div ref={tableScrollRef} className="min-h-0 flex-1 overflow-auto">
                <table className="w-full min-w-[820px] table-fixed border-collapse text-left">
                  <thead className="sticky top-0 z-10 bg-[#0d0d0f] text-[12px] font-normal text-zinc-300 select-none">
                    <tr className="h-[30px] border-b border-white/[0.08]">
                      <th className="w-[44px] border-r border-white/[0.09] px-2 text-center font-normal">
                        #
                      </th>
                      <th
                        className={cn(
                          "border-r border-white/[0.09] px-1.5 font-normal",
                          isSmallDock ? "w-[40px]" : "w-[54px]"
                        )}
                      />
                      <th
                        onClick={() => toggleSort("title")}
                        className="cursor-pointer border-r border-white/[0.09] px-3 font-normal hover:text-white"
                      >
                        Title{renderSortIcon("title")}
                      </th>
                      <th
                        onClick={() => toggleSort("color")}
                        className="w-[62px] cursor-pointer border-r border-white/[0.09] px-2 font-normal hover:text-white"
                      >
                        Color{renderSortIcon("color")}
                      </th>
                      <th
                        onClick={() => toggleSort("artist")}
                        className="w-[22%] cursor-pointer border-r border-white/[0.09] px-3 font-normal hover:text-white"
                      >
                        Artist{renderSortIcon("artist")}
                      </th>
                      <th
                        onClick={() => toggleSort("time")}
                        className="w-[70px] cursor-pointer border-r border-white/[0.09] px-2.5 font-normal hover:text-white"
                      >
                        Time{renderSortIcon("time")}
                      </th>
                      <th
                        onClick={() => toggleSort("bpm")}
                        className="w-[62px] cursor-pointer border-r border-white/[0.09] px-2.5 font-normal hover:text-white"
                      >
                        BPM{renderSortIcon("bpm")}
                      </th>
                      <th
                        onClick={() => toggleSort("key")}
                        className="w-[60px] cursor-pointer border-r border-white/[0.09] px-2.5 font-normal hover:text-white"
                      >
                        Key{renderSortIcon("key")}
                      </th>
                      <th
                        onClick={() => toggleSort("added")}
                        className="w-[96px] cursor-pointer border-r border-white/[0.09] px-2.5 font-normal hover:text-white"
                      >
                        Added{renderSortIcon("added")}
                      </th>
                      <th className="w-[104px] px-2.5 text-right font-normal text-zinc-400" />
                    </tr>
                  </thead>

                  <tbody>
                    {displayedRows.length === 0 ? (
                      <tr>
                        <td
                          colSpan={10}
                          className="py-16 text-center text-xs text-zinc-500"
                        >
                          {loadingRows ? (
                            <span className="inline-flex items-center gap-2 text-zinc-400">
                              <Loader2 className="size-4 animate-spin" />
                              Scanning audio metadata &amp; cover art…
                            </span>
                          ) : source.kind === "folder" ? (
                            "No audio files found in this folder."
                          ) : (
                            "No tracks match the current filter. Click + next to My Files to add a music folder."
                          )}
                        </td>
                      </tr>
                    ) : (
                      <>
                        {trackVirtual.topSpacerHeight > 0 && (
                          <tr aria-hidden="true">
                            <td
                              colSpan={10}
                              style={{ height: trackVirtual.topSpacerHeight }}
                              className="p-0"
                            />
                          </tr>
                        )}
                        {displayedRows
                          .slice(trackVirtual.start, trackVirtual.end)
                          .map((row, offset) => {
                            const idx = trackVirtual.start + offset;
                            const isReady = row.analysis_status === "ready";
                            const isError = row.analysis_status === "error";
                            const isIngesting =
                              activeIngestByPath.has(row.file_path) ||
                              row.analysis_status === "pending" ||
                              row.analysis_status === "processing";
                            const isPreviewing =
                              trackPreviewPlaying &&
                              (trackPreviewTrackId === row.file_path ||
                                (row.track_id !== null &&
                                  trackPreviewTrackId === row.track_id));

                            return (
                              <TrackTableRow
                                key={row.file_path}
                                row={row}
                                idx={idx}
                                isSmallDock={isSmallDock}
                                isSelected={selectedFilePath === row.file_path}
                                isReady={isReady}
                                isError={isError}
                                isIngesting={isIngesting}
                                isPreviewing={isPreviewing}
                                isReselecting={
                                  row.track_id !== null &&
                                  reselectingTrackId === row.track_id
                                }
                                isColorPickerOpen={openColorPickerPath === row.file_path}
                                isMenuOpen={rowMenu?.filePath === row.file_path}
                                masterCamelot={masterCamelot}
                                hasDrag={Boolean(onStartDrag)}
                                onSelect={handleSelectRow}
                                onPreview={handleToggleRowPreview}
                                onToggleColorPicker={handleToggleColorPicker}
                                onSelectColor={handleSetColor}
                                onAnalyze={handleAnalyzeRowDefault}
                                onOpenMenu={handleOpenRowMenu}
                                onContextMenuRow={handleContextMenuRow}
                                onStartDrag={onStartDrag}
                              />
                            );
                          })}
                        {trackVirtual.bottomSpacerHeight > 0 && (
                          <tr aria-hidden="true">
                            <td
                              colSpan={10}
                              style={{ height: trackVirtual.bottomSpacerHeight }}
                              className="p-0"
                            />
                          </tr>
                        )}
                      </>
                    )}
                  </tbody>
                </table>
              </div>

              {/* Single shared row-actions DropdownMenu anchored to whichever row's "..." button or right-click occurred */}
              <DropdownMenu
                open={Boolean(activeMenuRow && rowMenuAnchor)}
                onOpenChange={(open) => {
                  if (!open) setRowMenu(null);
                }}
              >
                {activeMenuRow && rowMenu && rowMenuAnchor && (() => {
                  const row = activeMenuRow;
                  const isReady = row.analysis_status === "ready";
                  const isError = row.analysis_status === "error";
                  const isIngesting =
                    activeIngestByPath.has(row.file_path) ||
                    row.analysis_status === "pending" ||
                    row.analysis_status === "processing";
                  const isPreviewing =
                    trackPreviewPlaying &&
                    (trackPreviewTrackId === row.file_path ||
                      (row.track_id !== null && trackPreviewTrackId === row.track_id));

                  const isSetClipOnly = isSetClipOnlyTrack(row.track_id);

                  return (
                    <DropdownMenuContent
                      align={rowMenu.point ? "start" : "end"}
                      sideOffset={4}
                      anchor={rowMenuAnchor}
                      onContextMenu={(e) => e.preventDefault()}
                    >
                      {isReady && row.track_id ? (
                        <>
                          <DropdownMenuItem
                            disabled={isSetClipOnly}
                            title={
                              isSetClipOnly
                                ? "Imported Sample Set clips don't include full-song stems for Prepare Mode — open them in Sample Editor instead."
                                : undefined
                            }
                            onClick={() =>
                              onOpenSongForPrepare
                                ? onOpenSongForPrepare(row.file_path)
                                : onOpenPrep(row.track_id!)
                            }
                          >
                            <Wand2 className="text-zinc-300" />
                            Open in Prepare Mode
                          </DropdownMenuItem>
                          <DropdownMenuItem
                            onClick={() => handleToggleRowPreview(row)}
                          >
                            {isPreviewing ? (
                              <Pause className="text-sky-400" />
                            ) : (
                              <Play className="text-zinc-300" />
                            )}
                            {isPreviewing ? "Stop Preview" : "Preview Track"}
                          </DropdownMenuItem>
                          <DropdownMenuSeparator />
                          <AddToSamplePackSubMenu
                            target={{
                              kind: "track",
                              trackId: row.track_id,
                              label: row.title,
                            }}
                            samplePacks={samplePacks}
                            onRefreshLibrary={onRefreshLibrary}
                            onNotify={onNotify}
                            onAfterSelect={() => setRowMenu(null)}
                          />
                          {!row.track_id.startsWith("demo_") && !isSetClipOnly && (
                            <>
                              <DropdownMenuSeparator />
                              <DropdownMenuItem
                                onClick={() => handleAnalyzeRow(row, true)}
                              >
                                <RefreshCw className="text-zinc-300" />
                                Re-separate Stems
                              </DropdownMenuItem>
                              <DropdownMenuItem
                                onClick={() => void handleUpgradeToStudioRow(row)}
                              >
                                <Cpu className="text-amber-400" />
                                Upgrade to Studio Stems (RoFormer)
                              </DropdownMenuItem>
                            </>
                          )}
                          <DropdownMenuSeparator />
                          <DropdownMenuItem
                            variant="destructive"
                            onClick={() => void handleDeleteRow(row)}
                          >
                            <Trash2 />
                            Remove from Library
                          </DropdownMenuItem>
                        </>
                      ) : isIngesting ? (
                        <>
                          <DropdownMenuItem
                            onClick={() =>
                              onOpenSongForPrepare
                                ? onOpenSongForPrepare(row.file_path)
                                : row.track_id && onOpenPrep(row.track_id)
                            }
                          >
                            <Wand2 className="text-zinc-300" />
                            Open in Prepare Mode
                          </DropdownMenuItem>
                          <DropdownMenuItem
                            onClick={() => handleToggleRowPreview(row)}
                          >
                            {isPreviewing ? (
                              <Pause className="text-sky-400" />
                            ) : (
                              <Play className="text-zinc-300" />
                            )}
                            {isPreviewing ? "Stop Preview" : "Preview Track"}
                          </DropdownMenuItem>
                          <DropdownMenuSeparator />
                          <DropdownMenuItem disabled>
                            <Loader2 className="animate-spin text-amber-400" />
                            Separating stems…
                          </DropdownMenuItem>
                        </>
                      ) : (
                        <>
                          <DropdownMenuItem
                            onClick={() =>
                              onOpenSongForPrepare
                                ? onOpenSongForPrepare(row.file_path)
                                : handleAnalyzeRow(row, false)
                            }
                          >
                            <Wand2 className="text-emerald-400" />
                            Open in Prepare Mode
                          </DropdownMenuItem>
                          <DropdownMenuItem
                            onClick={() => handleToggleRowPreview(row)}
                          >
                            {isPreviewing ? (
                              <Pause className="text-sky-400" />
                            ) : (
                              <Play className="text-zinc-300" />
                            )}
                            {isPreviewing ? "Stop Preview" : "Preview Track"}
                          </DropdownMenuItem>
                          {row.track_id && (
                            <>
                              <DropdownMenuSeparator />
                              <DropdownMenuItem
                                variant="destructive"
                                onClick={() => void handleDeleteRow(row)}
                              >
                                <Trash2 />
                                Remove from Library
                              </DropdownMenuItem>
                            </>
                          )}
                        </>
                      )}
                    </DropdownMenuContent>
                  );
                })()}
              </DropdownMenu>
            </>
          ) : (
            /* Smart Loop & FTS5 Lyric Browser */
            <div className="flex min-h-0 flex-1 flex-col">
              <div className="flex shrink-0 items-center justify-between border-b border-white/[0.08] bg-[#101013] px-3 py-2">
                <div className="flex items-center gap-2">
                  <span className="text-[13px] font-semibold text-white">
                    Smart Loop &amp; Lyric Browser
                  </span>
                  <span className="font-mono text-[11px] text-zinc-400">
                    {displayedLoops.length} matches
                  </span>
                </div>
                <div className="flex items-center gap-2">
                  <span className="text-[11px] text-zinc-400">Quick-Load Lane:</span>
                  <ToggleGroup
                    spacing={0}
                    variant="outline"
                    size="sm"
                    value={[String(effectiveTargetLane)]}
                    onValueChange={(vals) => {
                      const next = vals[0];
                      if (next !== undefined) {
                        const parsed = Number(next);
                        if (Number.isInteger(parsed)) setTargetLane(parsed);
                      }
                    }}
                  >
                    {visibleLaneIndices.map((laneIdx) => (
                      <ToggleGroupItem
                        key={laneIdx}
                        value={String(laneIdx)}
                        className="h-6 px-1.5 font-mono text-[11px] data-pressed:bg-primary data-pressed:text-primary-foreground"
                        title={`Quick-load target: Lane ${laneIdx + 1}`}
                      >
                        {laneIdx + 1}
                      </ToggleGroupItem>
                    ))}
                  </ToggleGroup>
                  {renderDockSizeControls()}
                </div>
              </div>

              <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-white/[0.08] bg-[#131317] px-3 py-2">
                <div className="relative min-w-[200px] flex-1">
                  <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground" />
                  <Input
                    ref={loopSearchInputRef}
                    className="h-7 bg-background/80 pl-8 text-xs"
                    placeholder='FTS5 lyric / label / track search (e.g. "sun", "drop", "hats")...'
                    value={loopSearchText}
                    onChange={(e) => setLoopSearchText(e.target.value)}
                  />
                </div>

                <ToggleGroup
                  spacing={0}
                  variant="outline"
                  size="sm"
                  value={[stemFilter]}
                  onValueChange={(vals) => {
                    if (vals[0]) setStemFilter(vals[0]);
                  }}
                >
                  {["all", "drums", "instrumental", "vocals"].map((st) => (
                    <ToggleGroupItem
                      key={st}
                      value={st}
                      className="h-7 px-2 font-mono text-[11px] uppercase data-pressed:bg-primary data-pressed:text-primary-foreground"
                    >
                      {st}
                    </ToggleGroupItem>
                  ))}
                </ToggleGroup>

                <Toggle
                  size="sm"
                  variant="outline"
                  pressed={compatibleOnly}
                  onPressedChange={setCompatibleOnly}
                  className="h-7 gap-1.5 px-2.5 text-xs data-pressed:border-primary data-pressed:bg-primary data-pressed:text-primary-foreground"
                  title={`Filter loops matching Master Key (${masterCamelot}) or Camelot wheel neighbours (0st shift)`}
                >
                  Key Match ({masterCamelot} ±1)
                </Toggle>

                <Toggle
                  size="sm"
                  variant="outline"
                  pressed={bpmMatchLoopsOnly}
                  onPressedChange={setBpmMatchLoopsOnly}
                  className="h-7 gap-1.5 px-2.5 text-xs data-pressed:border-primary data-pressed:bg-primary data-pressed:text-primary-foreground"
                  title={`Filter loops within ±10% of Master BPM (${masterBpmLabel} BPM · ${bpmMinLabel}–${bpmMaxLabel} BPM, plus half/double-time)`}
                >
                  BPM {masterBpmLabel} ±10%
                </Toggle>

                <Input
                  className="h-7 w-18 bg-background/80 font-mono text-xs"
                  placeholder="Min BPM"
                  value={minBpm}
                  onChange={(e) => setMinBpm(e.target.value)}
                />
                <Input
                  className="h-7 w-18 bg-background/80 font-mono text-xs"
                  placeholder="Max BPM"
                  value={maxBpm}
                  onChange={(e) => setMaxBpm(e.target.value)}
                />

                <div className="flex items-center gap-2 pl-1">
                  <span className="audio-print whitespace-nowrap">MIN E {minEnergy}%</span>
                  <div className="w-20 [&_[data-slot=fader-control]]:min-w-0">
                    <Fader
                      aria-label="Minimum Energy Filter"
                      orientation="horizontal"
                      size="sm"
                      min={0}
                      max={90}
                      step={10}
                      defaultValue={0}
                      value={minEnergy}
                      valueLabel="auto"
                      formatValue={(v) => `${v}%`}
                      onValueChange={(v) => setMinEnergy(v)}
                    />
                  </div>
                </div>
              </div>

              <div ref={loopsScrollRef} className="min-h-0 flex-1 overflow-auto">
                <Table className="table-fixed text-xs">
                  <TableHeader className="sticky top-0 z-10 bg-[#0d0d0f]">
                    <TableRow>
                      <TableHead className="w-10 text-[11px] uppercase">Cue</TableHead>
                      <TableHead className="w-24 text-[11px] uppercase">Stem</TableHead>
                      <TableHead className="text-[11px] uppercase">Loop Label / Lyrics</TableHead>
                      <TableHead className="w-[24%] text-[11px] uppercase">Track</TableHead>
                      <TableHead className="w-16 text-[11px] uppercase">BPM</TableHead>
                      <TableHead className="w-24 text-[11px] uppercase">Key</TableHead>
                      <TableHead className="w-20 text-[11px] uppercase">Energy</TableHead>
                      <TableHead className="w-16 text-right text-[11px] uppercase">Load</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {loopVirtual.topSpacerHeight > 0 && (
                      <tr aria-hidden="true">
                        <td
                          colSpan={8}
                          style={{ height: loopVirtual.topSpacerHeight }}
                          className="p-0"
                        />
                      </tr>
                    )}
                    {displayedLoops.slice(loopVirtual.start, loopVirtual.end).map((lp, offset) => {
                      const idx = loopVirtual.start + offset;
                      const meta = STEM_META[normalizeStemType(lp.stem_type)] ?? STEM_META.instrumental;
                      const lpActiveStems = canonicalizeActiveStems(lp.stem_type, lp.active_stems);
                      const isMultiStem = isMultiStemSelection(lp.stem_type, lpActiveStems);
                      const hasPitchedStem = lpActiveStems.some((s) => s !== "drums");
                      const isPreviewing = cuePreviewLoopId === lp.id;
                      const camColor = lp.track_camelot
                        ? CAMELOT_COLORS[lp.track_camelot.toUpperCase()]
                        : undefined;
                      const isLoopSelected = selectedLoopId === lp.id;
                      return (
                        <TableRow
                          key={lp.id}
                          draggable={!onStartDrag}
                          onClick={() => {
                            setSelectedLoopId(lp.id);
                            setKeyboardPane("content");
                          }}
                          onPointerDown={
                            onStartDrag
                              ? (e) => onStartDrag({ kind: "loop", loop: lp }, e)
                              : undefined
                          }
                          onDragStart={
                            !onStartDrag
                              ? (e) => {
                                  e.dataTransfer.setData("application/x-mashedup-loop-id", lp.id);
                                }
                              : undefined
                          }
                          onContextMenu={(e) => {
                            e.preventDefault();
                            e.stopPropagation();
                            setLoopContextMenu({
                              loop: lp,
                              clientX: e.clientX,
                              clientY: e.clientY,
                            });
                          }}
                          className={cn(
                            "h-[52px] cursor-grab active:cursor-grabbing",
                            isLoopSelected
                              ? "bg-emerald-500/14 shadow-[inset_2px_0_0_#34d399]"
                              : idx % 2 === 0
                                ? "bg-[#0a0a0c]"
                                : "bg-[#141417]"
                          )}
                        >
                          <TableCell>
                            <Button
                              size="icon-xs"
                              variant={isPreviewing ? "default" : "outline"}
                              onClick={() => toggleCuePreview(lp.id)}
                              title="Pre-listen beat-synced & key-matched in Headphone Cue"
                            >
                              {isPreviewing ? (
                                <Square className="size-2.5 fill-current" />
                              ) : (
                                <Headphones className="size-3" />
                              )}
                            </Button>
                          </TableCell>
                          <TableCell>
                            <div className="flex items-center gap-1">
                              <Badge
                                variant="outline"
                                className="h-5 px-1.5 font-mono text-[11px]"
                                style={{
                                  background: meta.bg,
                                  borderColor: meta.border,
                                  color: meta.color,
                                }}
                              >
                                {meta.short} #{lp.slot_order + 1}
                              </Badge>
                              {isMultiStem && (
                                <span
                                  className="inline-flex items-center gap-[3px] rounded border border-white/10 bg-zinc-900/90 px-1 py-0.5"
                                  title={`Active stems: ${formatActiveStemsShort(lpActiveStems)}`}
                                >
                                  {lpActiveStems.map((st) => (
                                    <span
                                      key={st}
                                      className="size-1.5 rounded-full"
                                      style={{ backgroundColor: STEM_META[st].color }}
                                    />
                                  ))}
                                </span>
                              )}
                            </div>
                          </TableCell>
                          <TableCell className="max-w-0">
                            <div className="flex min-w-0 items-center gap-1.5 font-semibold text-foreground">
                              <span className="truncate">{lp.label}</span>
                              {lp.pickup_ms > 5 && (
                                <Badge
                                  variant="secondary"
                                  className="h-4.5 shrink-0 px-1.5 font-mono text-[10px]"
                                >
                                  +{Math.round(lp.pickup_ms)}ms
                                </Badge>
                              )}
                            </div>
                            {lp.lyrics_text && (
                              <div
                                className="truncate text-[11px] text-purple-300"
                                title={lp.lyrics_text}
                              >
                                “{lp.lyrics_text}”
                              </div>
                            )}
                          </TableCell>
                          <TableCell className="max-w-0 truncate text-zinc-300" title={lp.track_title}>
                            {lp.track_title}
                          </TableCell>
                          <TableCell className="font-mono text-zinc-200">
                            {lp.track_bpm?.toFixed(1) ?? "—"}
                          </TableCell>
                          <TableCell>
                            <span
                              className="font-mono text-xs font-semibold"
                              style={{ color: camColor }}
                            >
                              {lp.track_camelot ?? "—"}
                            </span>
                            {hasPitchedStem && lp.semitone_distance !== null && (
                              <span
                                className={cn(
                                  "ml-1 font-mono text-[11px]",
                                  lp.key_compatible
                                    ? "text-emerald-400"
                                    : Math.abs(lp.semitone_distance) > 3
                                      ? "text-amber-400"
                                      : "text-zinc-400"
                                )}
                              >
                                ({lp.semitone_distance >= 0 ? "+" : ""}
                                {lp.semitone_distance}st)
                              </span>
                            )}
                          </TableCell>
                          <TableCell>
                            <div className="h-1.5 w-14 overflow-hidden rounded-full bg-secondary">
                              <div
                                className="h-full rounded-full"
                                style={{
                                  width: `${Math.round(lp.energy_score * 100)}%`,
                                  backgroundColor: meta.color,
                                }}
                              />
                            </div>
                          </TableCell>
                          <TableCell className="text-right">
                            <Button
                              size="xs"
                              onClick={() => handleLoadLoop(lp, effectiveTargetLane)}
                              className="h-6 px-2 font-mono text-[11px]"
                            >
                              → L{effectiveTargetLane + 1}
                            </Button>
                          </TableCell>
                        </TableRow>
                      );
                    })}
                    {loopVirtual.bottomSpacerHeight > 0 && (
                      <tr aria-hidden="true">
                        <td
                          colSpan={8}
                          style={{ height: loopVirtual.bottomSpacerHeight }}
                          className="p-0"
                        />
                      </tr>
                    )}
                  </TableBody>
                </Table>
              </div>

              {/* Right-click Loop Context Menu */}
              <DropdownMenu
                open={Boolean(loopContextMenu && loopContextMenuAnchor)}
                onOpenChange={(open) => {
                  if (!open) setLoopContextMenu(null);
                }}
              >
                {loopContextMenu && loopContextMenuAnchor && (
                  <DropdownMenuContent
                    anchor={loopContextMenuAnchor}
                    side="bottom"
                    align="start"
                    sideOffset={4}
                    className="min-w-[216px]"
                    onContextMenu={(e) => e.preventDefault()}
                  >
                    <div className="max-w-[220px] truncate px-2 py-1 font-mono text-[10px] font-semibold text-muted-foreground">
                      {loopContextMenu.loop.label}
                    </div>
                    <DropdownMenuItem
                      onClick={() => {
                        const lp = loopContextMenu.loop;
                        setLoopContextMenu(null);
                        void handleLoadLoop(lp, effectiveTargetLane);
                      }}
                    >
                      <Plus className="size-3.5 text-sky-400" />
                      <span>Load → Lane {effectiveTargetLane + 1}</span>
                    </DropdownMenuItem>
                    <DropdownMenuItem
                      onClick={() => {
                        const lp = loopContextMenu.loop;
                        setLoopContextMenu(null);
                        void toggleCuePreview(lp.id);
                      }}
                    >
                      {cuePreviewLoopId === loopContextMenu.loop.id ? (
                        <>
                          <Square className="size-3 fill-current text-sky-400" />
                          <span>Stop Cue Preview</span>
                        </>
                      ) : (
                        <>
                          <Headphones className="size-3.5 text-zinc-300" />
                          <span>Audition in Headphones</span>
                        </>
                      )}
                    </DropdownMenuItem>
                    {isSetClipOnlyTrack(loopContextMenu.loop.track_id) ? (
                      onEditSample ? (
                        <DropdownMenuItem
                          onClick={() => {
                            const lp = loopContextMenu.loop;
                            setLoopContextMenu(null);
                            onEditSample(lp.id, lp.track_id);
                          }}
                        >
                          <Sliders className="size-3.5 text-zinc-300" />
                          <span>Open in Sample Editor</span>
                        </DropdownMenuItem>
                      ) : (
                        <DropdownMenuItem
                          disabled
                          title="Imported Sample Set clips don't include full-song stems for Prepare Mode — open them in Sample Editor instead."
                        >
                          <Wand2 className="size-3.5 text-zinc-500" />
                          <span>Prepare Mode Unavailable (Clip Only)</span>
                        </DropdownMenuItem>
                      )
                    ) : (
                      <DropdownMenuItem
                        onClick={() => {
                          const tid = loopContextMenu.loop.track_id;
                          setLoopContextMenu(null);
                          onOpenPrep(tid);
                        }}
                      >
                        <Wand2 className="size-3.5 text-zinc-300" />
                        <span>Open Song in Prepare</span>
                      </DropdownMenuItem>
                    )}
                    <DropdownMenuSeparator />
                    <AddToSamplePackSubMenu
                      target={{
                        kind: "loop",
                        loopId: loopContextMenu.loop.id,
                        trackId: loopContextMenu.loop.track_id,
                        label: loopContextMenu.loop.label,
                      }}
                      samplePacks={samplePacks}
                      onRefreshLibrary={onRefreshLibrary}
                      onNotify={onNotify}
                      onAfterSelect={() => setLoopContextMenu(null)}
                    />
                  </DropdownMenuContent>
                )}
              </DropdownMenu>
            </div>
          )}
        </section>
      </div>
    );
  }
);
