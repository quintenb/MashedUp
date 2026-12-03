import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowLeft,
  Check,
  ChevronDown,
  ChevronRight,
  Clock,
  Drum,
  Headphones,
  Layers,
  Library,
  Loader2,
  Music2,
  Package,
  Pencil,
  Piano,
  Plus,
  Search,
  Sparkles,
  Square,
  Trash2,
  Wand2,
  X,
  Zap,
} from "lucide-react";
import { api, artworkUrl } from "@/api";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
} from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import {
  flattenFolderTree,
  parseArrowDirection,
  stepGridIndex,
  stepListIndex,
} from "@/lib/keyboardSelection";
import { hasOpenOverlay, isTextEntryTarget } from "@/lib/keyboardShortcuts";
import {
  buildLoopWaveformSignature,
  extractLoopCardVisual,
  type LoopCardVisual,
} from "@/lib/loopWaveform";
import {
  planLoadSongSamplesByColor,
  type SongColorLoadPlan,
} from "@/lib/samplePlacement";
import { cn } from "@/lib/utils";
import { AddToSamplePackSubMenu } from "./AddToSamplePackMenu";
import { SlotMidiRoll } from "./SlotMidiRoll";
import { SlotWaveform } from "./SlotWaveform";
import { StemBadges } from "./StemBadges";
import {
  CAMELOT_COLORS,
  STEM_META,
  camelotSemitoneDistance,
  canonicalizeActiveStems,
  computeSlotTempoWarp,
  getBlockSlotNumber,
  isBpmWithinTolerance,
  isCamelotAdjacent,
  normalizeStemType,
  resolveSampleAccentColor,
  type BlockPageState,
  type FolderNodeDto,
  type LaneSnapshot,
  type LibraryRowDto,
  type LoopDto,
  type LoopWaveformDataDto,
  type MidiClipDto,
  type SamplePackDto,
  type SlotPickerTarget,
  type StemType,
  type StemWaveformsDto,
  type VisibleLaneCount,
} from "@/types";

export interface F1BrowseModalHandle {
  handleEncoderTurn: (delta: number) => void;
  handleEncoderPush: (shift: boolean) => void;
}

interface SamplePickerModalProps {
  isActive?: boolean;
  target: SlotPickerTarget | null;
  lane: LaneSnapshot | null;
  lanes: LaneSnapshot[];
  visibleLaneCount: VisibleLaneCount;
  blockPages?: readonly BlockPageState[];
  samplePacks?: SamplePackDto[];
  onRefreshLibrary?: () => void;
  masterBpm: number;
  masterCamelot: string;
  cuePreviewLoopId: string | null;
  f1BrowseActive?: boolean;
  browseHandleRef?: React.MutableRefObject<F1BrowseModalHandle | null>;
  onNotify?: (msg: string) => void;
  onClose: () => void;
  onPickSample: (target: SlotPickerTarget, sample: LoopDto) => Promise<void>;
  onPickMidiClip?: (target: SlotPickerTarget, clip: MidiClipDto) => Promise<void>;
  onCreateMidiCard?: (target: SlotPickerTarget) => void;
  onEditMidiClip?: (clipId: string, target?: SlotPickerTarget | null) => void;
  onPickAllSamples: (songTitle: string, plan: SongColorLoadPlan) => Promise<void>;
  onPrepareSongForSlot: (filePath: string, target: SlotPickerTarget) => void;
}

const RECENT_TRACK_LIMIT = 30;
const CARD_WAVEFORM_BINS = 384;

type PickerSource =
  | { kind: "recent" }
  | { kind: "with_samples" }
  | { kind: "midi" }
  | { kind: "all" }
  | { kind: "pack"; packId: string; name: string }
  | { kind: "folder"; path: string; name: string };

type PickerKeyboardPane = "sidebar" | "songs" | "samples";

interface PickerSidebarItem {
  key: string;
  source: PickerSource;
  folderNode?: FolderNodeDto;
}

function pickerSourceKey(source: PickerSource): string {
  switch (source.kind) {
    case "recent":
      return "recent";
    case "with_samples":
      return "with_samples";
    case "midi":
      return "midi";
    case "all":
      return "all";
    case "pack":
      return `pack:${source.packId}`;
    case "folder":
      return `folder:${source.path}`;
  }
}

/** Lightweight client-side caches for decoded 3-stem & per-loop waveform peaks so revisiting a song is instant. */
const trackWaveformsCache = new Map<string, StemWaveformsDto>();
const trackLoopWaveformsCache = new Map<string, Record<string, LoopWaveformDataDto>>();

function stripTrailingBarTag(label: string): string {
  const cleaned = label.replace(/\s*·\s*\d+b$/i, "").trim();
  return cleaned || label;
}

function formatDurationShort(sec: number): string {
  if (!Number.isFinite(sec) || sec <= 0) return "";
  const total = Math.round(sec);
  const m = Math.floor(total / 60);
  const s = total % 60;
  return `${m}:${String(s).padStart(2, "0")}`;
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

/** Solid crisp folder icon matching LibraryView / macOS sidebar. */
const SolidFolderIcon: React.FC<{ className?: string }> = ({ className }) => (
  <svg
    viewBox="0 0 20 16"
    fill="currentColor"
    aria-hidden="true"
    className={cn("size-[14px] shrink-0", className)}
  >
    <path d="M1.8 1.5C0.81 1.5 0 2.31 0 3.3V13.7C0 14.69 0.81 15.5 1.8 15.5H18.2C19.19 15.5 20 14.69 20 13.7V5.3C20 4.31 19.19 3.5 18.2 3.5H9.6L7.95 1.88C7.62 1.63 7.21 1.5 6.8 1.5H1.8Z" />
  </svg>
);

const SongThumb: React.FC<{ artworkKey: string | null; title: string; size?: "sm" | "md" }> =
  React.memo(({ artworkKey, title, size = "sm" }) => {
    const [failed, setFailed] = useState(false);
    const src = !failed ? artworkUrl(artworkKey) : null;
    useEffect(() => {
      setFailed(false);
    }, [artworkKey]);

    const cls = size === "md" ? "size-9" : "size-8";

    if (!src) {
      return (
        <div
          className={cn(
            "flex shrink-0 items-center justify-center rounded bg-zinc-800/90 text-zinc-500 ring-1 ring-white/10",
            cls
          )}
        >
          <Music2 className="size-3.5" />
        </div>
      );
    }
    return (
      <img
        src={src}
        alt={title}
        loading="lazy"
        decoding="async"
        onError={() => setFailed(true)}
        className={cn(
          "shrink-0 rounded bg-zinc-900 object-cover ring-1 ring-white/10",
          cls
        )}
      />
    );
  });

/** Cover artwork / radial stem glyph matching SampleBank's SlotCoverArt. */
const PickerCardCoverArt: React.FC<{
  artworkKey: string | null | undefined;
  title: string;
  stem: StemType;
  accentColor: string;
}> = React.memo(({ artworkKey, title, stem, accentColor }) => {
  const [failed, setFailed] = useState(false);
  const src = !failed ? artworkUrl(artworkKey) : null;

  useEffect(() => {
    setFailed(false);
  }, [artworkKey]);

  if (!src) {
    const glyph = STEM_META[normalizeStemType(stem)].short[0];
    return (
      <div
        className="flex size-[34px] shrink-0 items-center justify-center rounded-[7px] border font-sans text-[14px] font-extrabold leading-none text-white select-none"
        style={{
          background: `radial-gradient(circle at 38% 30%, color-mix(in srgb, ${accentColor} 62%, #ffffff) 0%, ${accentColor} 48%, color-mix(in srgb, ${accentColor} 35%, #0c1220) 100%)`,
          borderColor: `color-mix(in srgb, ${accentColor} 50%, rgba(255, 255, 255, 0.24))`,
          boxShadow: `0 2px 8px color-mix(in srgb, ${accentColor} 35%, rgba(0, 0, 0, 0.6)), inset 0 1px 0 rgba(255, 255, 255, 0.35)`,
          textShadow: "0 1px 3px rgba(0, 0, 0, 0.45)",
        }}
        aria-hidden="true"
      >
        {glyph}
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
      className="size-[34px] shrink-0 rounded-[7px] bg-[#101622] object-cover shadow-[0_2px_6px_rgba(0,0,0,0.45),0_0_0_1px_rgba(255,255,255,0.16)] select-none"
    />
  );
});

const PickerFolderNode: React.FC<{
  node: FolderNodeDto;
  depth: number;
  selectedPath: string | null;
  expanded: Set<string>;
  childrenMap: Record<string, FolderNodeDto[]>;
  loadingPaths: Set<string>;
  onSelect: (node: FolderNodeDto) => void;
  onToggleExpand: (node: FolderNodeDto) => void;
}> = React.memo(
  ({
    node,
    depth,
    selectedPath,
    expanded,
    childrenMap,
    loadingPaths,
    onSelect,
    onToggleExpand,
  }) => {
    const isSelected = selectedPath === node.path;
    const isExpanded = expanded.has(node.path);
    const isLoading = loadingPaths.has(node.path);
    const children = childrenMap[node.path] ?? [];

    return (
      <div>
        <div
          data-picker-sidebar-key={`folder:${node.path}`}
          style={{ paddingLeft: `${depth * 14 + 6}px` }}
          className={cn(
            "group flex h-[27px] cursor-pointer items-center gap-1 rounded-[6px] pr-2 text-[12px] transition-colors select-none",
            isSelected
              ? "bg-[#3c3c41] text-white"
              : "text-zinc-300 hover:bg-white/[0.06] hover:text-white",
            !node.exists && "opacity-50"
          )}
          onClick={() => onSelect(node)}
          title={node.path}
        >
          <button
            type="button"
            tabIndex={-1}
            aria-label={isExpanded ? "Collapse folder" : "Expand folder"}
            onClick={(e) => {
              e.stopPropagation();
              if (node.has_children) onToggleExpand(node);
            }}
            className={cn(
              "flex size-4 shrink-0 items-center justify-center rounded text-zinc-400 hover:text-white",
              !node.has_children && "pointer-events-none opacity-0"
            )}
          >
            {isLoading ? (
              <Loader2 className="size-3 animate-spin" />
            ) : isExpanded ? (
              <ChevronDown className="size-3" />
            ) : (
              <ChevronRight className="size-3" />
            )}
          </button>
          <SolidFolderIcon
            className={cn(isSelected ? "text-white" : "text-zinc-300/90")}
          />
          <span className="min-w-0 flex-1 truncate">{node.name}</span>
        </div>

        {isExpanded && children.length > 0 && (
          <div className="flex flex-col gap-0.5">
            {children.map((child) => (
              <PickerFolderNode
                key={child.path}
                node={child}
                depth={depth + 1}
                selectedPath={selectedPath}
                expanded={expanded}
                childrenMap={childrenMap}
                loadingPaths={loadingPaths}
                onSelect={onSelect}
                onToggleExpand={onToggleExpand}
              />
            ))}
          </div>
        )}
      </div>
    );
  }
);

export const SamplePickerModal: React.FC<SamplePickerModalProps> = ({
  isActive = true,
  target,
  lane,
  lanes,
  visibleLaneCount,
  blockPages,
  samplePacks: samplePacksProp,
  onRefreshLibrary,
  masterBpm,
  masterCamelot,
  cuePreviewLoopId,
  f1BrowseActive = false,
  browseHandleRef,
  onNotify,
  onClose,
  onPickSample,
  onPickMidiClip,
  onCreateMidiCard,
  onEditMidiClip,
  onPickAllSamples,
  onPrepareSongForSlot,
}) => {
  const open = target !== null && isActive;
  const isActiveRef = useRef(isActive);
  isActiveRef.current = isActive;
  const containerRef = useRef<HTMLDivElement | null>(null);
  const [folders, setFolders] = useState<FolderNodeDto[]>([]);
  const [expandedFolders, setExpandedFolders] = useState<Set<string>>(() => new Set());
  const [folderChildren, setFolderChildren] = useState<Record<string, FolderNodeDto[]>>({});
  const [loadingSubfolders, setLoadingSubfolders] = useState<Set<string>>(() => new Set());
  const [localPacks, setLocalPacks] = useState<SamplePackDto[]>([]);
  const [midiClips, setMidiClips] = useState<MidiClipDto[]>([]);
  const [loadingMidiClips, setLoadingMidiClips] = useState(false);
  const [midiSearch, setMidiSearch] = useState("");
  const [source, setSource] = useState<PickerSource>({ kind: "recent" });
  const [rows, setRows] = useState<LibraryRowDto[]>([]);
  const [loadingRows, setLoadingRows] = useState(false);
  const [search, setSearch] = useState("");
  const [keyMatchOnly, setKeyMatchOnly] = useState(false);
  const [bpmMatchOnly, setBpmMatchOnly] = useState(false);
  const [selectedRow, setSelectedRow] = useState<LibraryRowDto | null>(null);
  const [samples, setSamples] = useState<LoopDto[]>([]);
  const [trackBeatTimes, setTrackBeatTimes] = useState<number[]>([]);
  const [trackDurationSec, setTrackDurationSec] = useState<number>(0);
  const [trackWaveforms, setTrackWaveforms] = useState<StemWaveformsDto | null>(null);
  const [exactLoopWaveforms, setExactLoopWaveforms] = useState<
    Record<string, LoopWaveformDataDto>
  >({});
  const [loadingSamples, setLoadingSamples] = useState(false);
  const [assigningId, setAssigningId] = useState<string | null>(null);
  const [loadingAll, setLoadingAll] = useState(false);
  const [browseStep, setBrowseStep] = useState<"songs" | "samples">("songs");
  const [keyboardPane, setKeyboardPane] = useState<PickerKeyboardPane | null>(null);
  const [selectedSampleIdx, setSelectedSampleIdx] = useState(0);
  const [selectedMidiIdx, setSelectedMidiIdx] = useState(0);
  const [sampleContextMenu, setSampleContextMenu] = useState<{
    sample: LoopDto;
    clientX: number;
    clientY: number;
  } | null>(null);
  const [songContextMenu, setSongContextMenu] = useState<{
    row: LibraryRowDto;
    clientX: number;
    clientY: number;
  } | null>(null);
  const wasOpenRef = useRef(open);
  const didAuditionRef = useRef(false);
  const autoAuditioningRef = useRef(false);
  const lastAutoAuditionSampleIdRef = useRef<string | null>(null);
  const pendingEnterSamplesRef = useRef(false);
  const samplesForTrackIdRef = useRef<string | null>(null);
  const songItemRefs = useRef<Map<string, HTMLButtonElement | null>>(new Map());
  const sampleItemRefs = useRef<Map<string, HTMLDivElement | null>>(new Map());
  const sampleGridRef = useRef<HTMLDivElement | null>(null);
  const midiItemRefs = useRef<Map<string, HTMLDivElement | null>>(new Map());
  const midiGridRef = useRef<HTMLDivElement | null>(null);
  const sidebarRef = useRef<HTMLElement | null>(null);
  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const midiSearchInputRef = useRef<HTMLInputElement | null>(null);

  const samplePacks = samplePacksProp ?? localPacks;

  const visibleSidebarItems = useMemo<PickerSidebarItem[]>(() => {
    const items: PickerSidebarItem[] = [
      { key: "recent", source: { kind: "recent" } },
      { key: "with_samples", source: { kind: "with_samples" } },
      { key: "midi", source: { kind: "midi" } },
      { key: "all", source: { kind: "all" } },
    ];
    for (const pack of samplePacks) {
      items.push({
        key: `pack:${pack.id}`,
        source: { kind: "pack", packId: pack.id, name: pack.name },
      });
    }
    const visibleFolders = flattenFolderTree(folders, expandedFolders, folderChildren);
    for (const node of visibleFolders) {
      items.push({
        key: `folder:${node.path}`,
        source: { kind: "folder", path: node.path, name: node.name },
        folderNode: node,
      });
    }
    return items;
  }, [samplePacks, folders, expandedFolders, folderChildren]);

  const activePack = useMemo(
    () =>
      source.kind === "pack"
        ? samplePacks.find((p) => p.id === source.packId) ?? null
        : null,
    [source, samplePacks]
  );

  const activePackLoopKey = useMemo(
    () => (activePack ? `${activePack.id}:${activePack.loop_ids.join(",")}` : ""),
    [activePack]
  );

  const sampleContextMenuAnchor = useMemo(() => {
    if (!sampleContextMenu) return null;
    const x = Math.round(sampleContextMenu.clientX);
    const y = Math.round(sampleContextMenu.clientY);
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
  }, [sampleContextMenu]);

  const songContextMenuAnchor = useMemo(() => {
    if (!songContextMenu) return null;
    const x = Math.round(songContextMenu.clientX);
    const y = Math.round(songContextMenu.clientY);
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
  }, [songContextMenu]);

  const handleRefreshPacks = useCallback(() => {
    onRefreshLibrary?.();
    if (!samplePacksProp) {
      api
        .listSamplePacks()
        .then(setLocalPacks)
        .catch(() => {});
    }
  }, [onRefreshLibrary, samplePacksProp]);

  // Load library folders, packs & MIDI clips when picker opens
  useEffect(() => {
    if (!open) return;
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
    const unlistenMidi = api
      .onMidiClipsUpdated(() => {
        api
          .listMidiClips()
          .then((list) => {
            if (!cancelled) setMidiClips(list);
          })
          .catch(() => {});
      })
      .catch(() => () => {});
    api
      .listLibraryFolders()
      .then((list) => {
        if (!cancelled) setFolders(list);
      })
      .catch(() => {});
    if (!samplePacksProp) {
      api
        .listSamplePacks()
        .then((list) => {
          if (!cancelled) setLocalPacks(list);
        })
        .catch(() => {});
    }
    return () => {
      cancelled = true;
      unlistenMidi.then((u) => u()).catch(() => {});
    };
  }, [open, samplePacksProp]);

  // Focus search input cleanly on open (unless user is navigating via F1 hardware)
  useEffect(() => {
    if (!open || f1BrowseActive) return;
    const id = window.requestAnimationFrame(() => {
      searchInputRef.current?.focus();
    });
    return () => window.cancelAnimationFrame(id);
  }, [open, f1BrowseActive]);

  const cuePreviewLoopIdRef = useRef(cuePreviewLoopId);
  cuePreviewLoopIdRef.current = cuePreviewLoopId;

  const handleToggleFolderExpand = useCallback(async (node: FolderNodeDto) => {
    setExpandedFolders((prev) => {
      const next = new Set(prev);
      if (next.has(node.path)) {
        next.delete(node.path);
      } else {
        next.add(node.path);
      }
      return next;
    });
    if (!folderChildren[node.path] && node.has_children) {
      setLoadingSubfolders((prev) => new Set(prev).add(node.path));
      try {
        const subs = await api.listSubfolders(node.path);
        setFolderChildren((prev) => ({ ...prev, [node.path]: subs }));
      } catch {
        setFolderChildren((prev) => ({ ...prev, [node.path]: [] }));
      } finally {
        setLoadingSubfolders((prev) => {
          const next = new Set(prev);
          next.delete(node.path);
          return next;
        });
      }
    }
  }, [folderChildren]);

  const handleAddRootFolder = useCallback(async () => {
    try {
      const picked = await api.pickAudioFiles(true);
      if (picked.length === 0) return;
      const updated = await api.addLibraryFolder(picked[0]);
      setFolders(updated);
      const added = updated.find((f) => f.path === picked[0]) ?? updated[updated.length - 1];
      if (added) {
        setSource({ kind: "folder", path: added.path, name: added.name });
      }
    } catch (err) {
      onNotify?.(`Could not add folder: ${String(err)}`);
    }
  }, [onNotify]);

  // Load rows whenever picker opens or active source changes
  useEffect(() => {
    if (!open || source.kind === "midi") return;
    let cancelled = false;
    setLoadingRows(true);
    const load = async () => {
      try {
        let fetched: LibraryRowDto[];
        if (source.kind === "recent") {
          fetched = await api.listRecentLibraryRows(RECENT_TRACK_LIMIT);
        } else if (source.kind === "pack") {
          fetched = await api.listPackLibraryRows(source.packId);
        } else if (source.kind === "folder") {
          fetched = await api.scanFolderTracks(source.path, true);
        } else {
          fetched = await api.listLibraryRows();
          const rootFolders = await api.listLibraryFolders().catch(() => [] as FolderNodeDto[]);
          if (rootFolders.length > 0 && source.kind === "all") {
            const folderBatches = await Promise.all(
              rootFolders.slice(0, 6).map((f) => api.scanFolderTracks(f.path, true).catch(() => []))
            );
            const seen = new Set(fetched.map((r) => r.file_path));
            for (const batch of folderBatches) {
              for (const item of batch) {
                if (!seen.has(item.file_path)) {
                  seen.add(item.file_path);
                  fetched.push(item);
                }
              }
            }
          }
          if (source.kind === "with_samples") {
            fetched = fetched.filter((r) => r.loop_count > 0);
          }
        }

        // Preserve recency order for "recent" and pack order for "pack"; otherwise songs with samples first, then A–Z
        if (source.kind !== "recent" && source.kind !== "pack") {
          fetched.sort((a, b) => {
            const aHas = a.loop_count > 0 ? 0 : 1;
            const bHas = b.loop_count > 0 ? 0 : 1;
            if (aHas !== bHas) return aHas - bHas;
            return a.title.localeCompare(b.title, undefined, { sensitivity: "base" });
          });
        }

        if (!cancelled) {
          setRows(fetched);
          setSelectedRow((prev) => {
            if (prev) {
              const match = fetched.find((r) => r.file_path === prev.file_path);
              if (match) return match;
            }
            return fetched[0] ?? null;
          });
        }
      } catch {
        if (!cancelled) setRows([]);
      } finally {
        if (!cancelled) setLoadingRows(false);
      }
    };
    void load();
    return () => {
      cancelled = true;
    };
  }, [open, source]);

  // Load samples + beatgrid + 3-stem waveforms whenever the selected song changes
  useEffect(() => {
    if (!open || !selectedRow) {
      samplesForTrackIdRef.current = null;
      setSamples([]);
      setTrackBeatTimes([]);
      setTrackDurationSec(0);
      setTrackWaveforms(null);
      setExactLoopWaveforms({});
      return;
    }
    if (!selectedRow.track_id) {
      samplesForTrackIdRef.current = null;
      setSamples([]);
      setTrackBeatTimes([]);
      setTrackDurationSec(selectedRow.duration_sec || 0);
      setTrackWaveforms(null);
      setExactLoopWaveforms({});
      setLoadingSamples(false);
      return;
    }
    const targetTrackId = selectedRow.track_id;
    let cancelled = false;
    samplesForTrackIdRef.current = null;
    setLoadingSamples(true);

    const cachedWf = trackWaveformsCache.get(targetTrackId) ?? null;
    setTrackWaveforms(cachedWf);

    api
      .getTrackDetail(targetTrackId)
      .then((detail) => {
        if (!cancelled) {
          let visible = detail.loops.filter((l) => !l.is_hidden);
          if (activePack && !activePack.track_ids.includes(targetTrackId)) {
            const packLoopSet = new Set(activePack.loop_ids);
            visible = visible.filter((l) => packLoopSet.has(l.id));
          }
          visible.sort((a, b) => {
            const aSlot = typeof a.prep_slot === "number" ? a.prep_slot : Number.MAX_SAFE_INTEGER;
            const bSlot = typeof b.prep_slot === "number" ? b.prep_slot : Number.MAX_SAFE_INTEGER;
            if (aSlot !== bSlot) return aSlot - bSlot;
            return a.slot_order - b.slot_order;
          });
          samplesForTrackIdRef.current = targetTrackId;
          setSamples(visible);
          setTrackBeatTimes(detail.beat_times);
          setTrackDurationSec(detail.track.duration_sec || selectedRow.duration_sec || 0);
        }
      })
      .catch(() => {
        if (!cancelled) {
          samplesForTrackIdRef.current = targetTrackId;
          setSamples([]);
          setTrackBeatTimes([]);
        }
      })
      .finally(() => {
        if (!cancelled) setLoadingSamples(false);
      });

    if (!cachedWf) {
      api
        .getTrackWaveforms(targetTrackId, 600)
        .then((wf) => {
          trackWaveformsCache.set(targetTrackId, wf);
          if (!cancelled) {
            setTrackWaveforms(wf);
            if (wf.duration_sec > 0) {
              setTrackDurationSec((prev) => (prev > 0 ? prev : wf.duration_sec));
            }
          }
        })
        .catch(() => {});
    }

    return () => {
      cancelled = true;
    };
  }, [open, selectedRow, activePack, activePackLoopKey]);

  // Fetch exact beat-aligned PCM loop waveforms from Rust so picker cards match Sample Bank 1:1
  const pickerLoopWaveformSig = useMemo(() => {
    const targetTrackId = selectedRow?.track_id;
    if (!open || !targetTrackId || samples.length === 0) return null;
    if (samplesForTrackIdRef.current !== targetTrackId) return null;
    return buildLoopWaveformSignature(
      targetTrackId,
      trackBeatTimes,
      samples,
      trackWaveforms?.ready_stems?.length ?? 3
    );
  }, [open, selectedRow?.track_id, samples, trackBeatTimes, trackWaveforms?.ready_stems?.length]);

  useEffect(() => {
    const targetTrackId = selectedRow?.track_id;
    if (!open || !targetTrackId || !pickerLoopWaveformSig) {
      setExactLoopWaveforms({});
      return;
    }
    const cached = trackLoopWaveformsCache.get(pickerLoopWaveformSig);
    if (cached) {
      setExactLoopWaveforms(cached);
      return;
    }
    let cancelled = false;
    api
      .getTrackLoopWaveforms(targetTrackId, CARD_WAVEFORM_BINS)
      .then((next) => {
        if (cancelled) return;
        if (trackLoopWaveformsCache.size >= 32) {
          const oldest = trackLoopWaveformsCache.keys().next().value;
          if (oldest !== undefined) trackLoopWaveformsCache.delete(oldest);
        }
        trackLoopWaveformsCache.set(pickerLoopWaveformSig, next);
        setExactLoopWaveforms(next);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [open, selectedRow?.track_id, pickerLoopWaveformSig]);

  // Slice real stem waveform envelopes for every sample card of the active song
  const sampleVisualById = useMemo(() => {
    const map = new Map<string, LoopCardVisual>();
    const dur = trackWaveforms?.duration_sec || trackDurationSec || selectedRow?.duration_sec || 0;
    const fallbackBpm = selectedRow?.bpm || masterBpm || 120;
    for (const sample of samples) {
      map.set(
        sample.id,
        extractLoopCardVisual(
          trackWaveforms,
          trackBeatTimes,
          dur,
          sample,
          sample.bpm ?? sample.track_bpm ?? fallbackBpm,
          CARD_WAVEFORM_BINS,
          exactLoopWaveforms[sample.id]
        )
      );
    }
    return map;
  }, [
    samples,
    trackWaveforms,
    trackBeatTimes,
    trackDurationSec,
    selectedRow,
    masterBpm,
    exactLoopWaveforms,
  ]);

  // Stop cue preview & reset picker back to Recent when closing so the next open never starts on All Songs
  useEffect(() => {
    const wasOpen = wasOpenRef.current;
    wasOpenRef.current = open;
    if (wasOpen && !open) {
      autoAuditioningRef.current = false;
      lastAutoAuditionSampleIdRef.current = null;
      if (didAuditionRef.current) {
        didAuditionRef.current = false;
        api.stopCuePreview().catch(() => {});
        api.stopMidiPreview().catch(() => {});
      }
      setSource({ kind: "recent" });
      setSearch("");
      setMidiSearch("");
      setKeyMatchOnly(false);
      setBpmMatchOnly(false);
      setSelectedRow(null);
      setSampleContextMenu(null);
      setSongContextMenu(null);
    }
  }, [open]);

  const filteredRows = useMemo(() => {
    const q = search.trim().toLowerCase();
    return rows.filter((r) => {
      if (keyMatchOnly && masterCamelot) {
        if (!r.camelot_key || !isCamelotAdjacent(r.camelot_key, masterCamelot)) {
          return false;
        }
      }
      if (bpmMatchOnly && masterBpm > 0) {
        if (!isBpmWithinTolerance(r.bpm, masterBpm, 10, true)) {
          return false;
        }
      }
      if (!q) return true;
      if (r.title.toLowerCase().includes(q)) return true;
      if (r.artist && r.artist.toLowerCase().includes(q)) return true;
      if (r.camelot_key && r.camelot_key.toLowerCase().includes(q)) return true;
      if (r.bpm && String(Math.round(r.bpm)).includes(q)) return true;
      return false;
    });
  }, [rows, search, keyMatchOnly, bpmMatchOnly, masterCamelot, masterBpm]);

  const filteredMidiClips = useMemo(() => {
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

  // Reset browse & keyboard state whenever picker opens or target changes
  useEffect(() => {
    if (open) {
      pendingEnterSamplesRef.current = false;
      setBrowseStep("songs");
      setKeyboardPane(null);
      setSelectedSampleIdx(0);
      setSelectedMidiIdx(0);
    }
  }, [open, target?.lane, target?.slot]);

  // Keep selectedMidiIdx inside filteredMidiClips
  useEffect(() => {
    if (!open) return;
    if (filteredMidiClips.length === 0) {
      if (selectedMidiIdx !== 0) setSelectedMidiIdx(0);
      return;
    }
    if (selectedMidiIdx >= filteredMidiClips.length) {
      setSelectedMidiIdx(Math.max(0, filteredMidiClips.length - 1));
    }
  }, [open, filteredMidiClips, selectedMidiIdx]);

  // Keep selectedRow inside filteredRows when search/source changes
  useEffect(() => {
    if (!open) return;
    if (filteredRows.length === 0) {
      if (selectedRow !== null) setSelectedRow(null);
      return;
    }
    if (!selectedRow || !filteredRows.some((r) => r.file_path === selectedRow.file_path)) {
      setSelectedRow(filteredRows[0]);
    }
  }, [open, filteredRows, selectedRow]);

  // Reset sample highlight when switching songs
  useEffect(() => {
    setSelectedSampleIdx(0);
    if (browseStep === "samples" && !pendingEnterSamplesRef.current) {
      setBrowseStep("songs");
    }
    if (keyboardPane === "samples" && !pendingEnterSamplesRef.current) {
      setKeyboardPane("songs");
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selectedRow?.file_path]);

  // Resolve deferred entry into "samples" step if user pushed knob or pressed Right/Enter while samples were still loading
  useEffect(() => {
    if (!open || loadingSamples) return;
    if (selectedRow?.track_id && samplesForTrackIdRef.current !== selectedRow.track_id) return;
    if (pendingEnterSamplesRef.current) {
      pendingEnterSamplesRef.current = false;
      if (samples.length === 0) {
        setBrowseStep("songs");
        setKeyboardPane((prev) => (prev === "samples" ? "songs" : prev));
        if (selectedRow) {
          onNotify?.(`No samples prepared for “${selectedRow.title}” yet`);
        }
      } else {
        setBrowseStep("samples");
        setSelectedSampleIdx(0);
      }
    } else if (browseStep === "samples" || keyboardPane === "samples") {
      if (samples.length === 0) {
        setBrowseStep("songs");
        setKeyboardPane((prev) => (prev === "samples" ? "songs" : prev));
      } else if (selectedSampleIdx >= samples.length) {
        setSelectedSampleIdx(Math.max(0, samples.length - 1));
      }
    }
  }, [open, loadingSamples, samples, browseStep, keyboardPane, selectedSampleIdx, selectedRow, onNotify]);

  // Keep active sidebar source, song, and sample scrolled into view during F1 or keyboard browsing
  useEffect(() => {
    if (!open || keyboardPane !== "sidebar" || !sidebarRef.current) return;
    const key = pickerSourceKey(source);
    const items = sidebarRef.current.querySelectorAll<HTMLElement>("[data-picker-sidebar-key]");
    for (let i = 0; i < items.length; i++) {
      if (items[i].dataset.pickerSidebarKey === key) {
        items[i].scrollIntoView({ block: "nearest" });
        break;
      }
    }
  }, [open, keyboardPane, source]);

  useEffect(() => {
    if (!open || (!f1BrowseActive && keyboardPane === null) || !selectedRow) return;
    const el = songItemRefs.current.get(selectedRow.file_path);
    el?.scrollIntoView({ block: "nearest" });
  }, [open, f1BrowseActive, keyboardPane, selectedRow]);

  useEffect(() => {
    if (
      !open ||
      source.kind === "midi" ||
      !(
        (f1BrowseActive && browseStep === "samples") ||
        keyboardPane === "samples"
      )
    ) {
      return;
    }
    const activeSample = samples[selectedSampleIdx];
    if (!activeSample) return;
    const el = sampleItemRefs.current.get(activeSample.id);
    el?.scrollIntoView({ block: "nearest" });
  }, [open, source.kind, f1BrowseActive, browseStep, keyboardPane, selectedSampleIdx, samples]);

  useEffect(() => {
    if (
      !open ||
      source.kind !== "midi" ||
      !(f1BrowseActive || keyboardPane === "samples")
    ) {
      return;
    }
    const activeClip = filteredMidiClips[selectedMidiIdx];
    if (!activeClip) return;
    const el = midiItemRefs.current.get(activeClip.id);
    el?.scrollIntoView({ block: "nearest" });
  }, [open, source.kind, f1BrowseActive, keyboardPane, selectedMidiIdx, filteredMidiClips]);

  // Auto-audition the focused sample or MIDI track in Headphone Cue while browsing with the F1 knob
  useEffect(() => {
    const isMidiBrowse =
      open &&
      f1BrowseActive &&
      source.kind === "midi" &&
      !loadingMidiClips &&
      !assigningId &&
      !loadingAll;

    const isSampleBrowse =
      open &&
      f1BrowseActive &&
      source.kind !== "midi" &&
      browseStep === "samples" &&
      !loadingSamples &&
      !assigningId &&
      !loadingAll &&
      Boolean(selectedRow?.track_id) &&
      samplesForTrackIdRef.current === selectedRow?.track_id;

    if (!isMidiBrowse && !isSampleBrowse) {
      lastAutoAuditionSampleIdRef.current = null;
      if (autoAuditioningRef.current) {
        autoAuditioningRef.current = false;
        didAuditionRef.current = false;
        api.stopCuePreview().catch(() => {});
        api.stopMidiPreview().catch(() => {});
      }
      return;
    }

    const activeId = isMidiBrowse
      ? filteredMidiClips[selectedMidiIdx]?.id ?? null
      : samples[selectedSampleIdx]?.id ?? null;

    if (!activeId) {
      lastAutoAuditionSampleIdRef.current = null;
      if (autoAuditioningRef.current) {
        autoAuditioningRef.current = false;
        didAuditionRef.current = false;
        api.stopCuePreview().catch(() => {});
        api.stopMidiPreview().catch(() => {});
      }
      return;
    }

    if (lastAutoAuditionSampleIdRef.current === activeId) {
      return;
    }

    const isInitialEntry = !autoAuditioningRef.current;
    let cancelled = false;

    const trigger = () => {
      if (cancelled) return;
      lastAutoAuditionSampleIdRef.current = activeId;
      autoAuditioningRef.current = true;
      didAuditionRef.current = true;
      const startPromise = isMidiBrowse
        ? api.startMidiPreview(activeId)
        : api.startCuePreview(activeId, false, true);
      startPromise.catch(() => {
        if (!cancelled && lastAutoAuditionSampleIdRef.current === activeId) {
          autoAuditioningRef.current = false;
          didAuditionRef.current = false;
        }
      });
    };

    if (isInitialEntry) {
      trigger();
      return () => {
        cancelled = true;
      };
    }

    const timer = window.setTimeout(trigger, 45);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [
    open,
    source.kind,
    f1BrowseActive,
    browseStep,
    selectedSampleIdx,
    selectedMidiIdx,
    loadingSamples,
    loadingMidiClips,
    assigningId,
    loadingAll,
    samples,
    filteredMidiClips,
    selectedRow?.track_id,
  ]);

  const loadAllPlan = useMemo<SongColorLoadPlan | null>(() => {
    if (!target || samples.length === 0) return null;
    return planLoadSongSamplesByColor(samples, lanes, target, visibleLaneCount, blockPages);
  }, [samples, lanes, target, visibleLaneCount, blockPages]);

  const loadAllTooltip = useMemo(() => {
    if (!loadAllPlan || loadAllPlan.placements.length === 0) {
      return "No empty slots available in Sample Bank";
    }
    const count = loadAllPlan.placements.length;
    const sampleWord = count === 1 ? "sample" : "samples";
    if (loadAllPlan.lanesUsed.length === 1) {
      return `Load ${count} ${sampleWord} into Lane ${loadAllPlan.lanesUsed[0] + 1}${
        loadAllPlan.expandToLaneCount ? ` (expands to ${loadAllPlan.expandToLaneCount} lanes)` : ""
      }${loadAllPlan.skipped > 0 ? ` (${loadAllPlan.skipped} skipped — bank full)` : ""}`;
    }
    const laneList = loadAllPlan.lanesUsed.map((l) => l + 1).join(", ");
    const groupingLabel =
      loadAllPlan.groupingMode === "prep-lanes" ? "matching Prep lanes" : "grouped by color";
    return `Load ${count} ${sampleWord} ${groupingLabel} into Lanes ${laneList}${
      loadAllPlan.expandToLaneCount ? ` (expands to ${loadAllPlan.expandToLaneCount} lanes)` : ""
    }${loadAllPlan.skipped > 0 ? ` (${loadAllPlan.skipped} skipped — bank full)` : ""}`;
  }, [loadAllPlan]);

  const handleSelectSample = async (sample: LoopDto) => {
    if (!target || assigningId || loadingAll) return;
    autoAuditioningRef.current = false;
    lastAutoAuditionSampleIdRef.current = null;
    setAssigningId(sample.id);
    try {
      if (didAuditionRef.current || cuePreviewLoopId) {
        didAuditionRef.current = false;
        await api.stopCuePreview().catch(() => {});
        await api.stopMidiPreview().catch(() => {});
      }
      await onPickSample(target, sample);
      onClose();
    } finally {
      setAssigningId(null);
    }
  };

  const handleSelectMidiClip = async (clip: MidiClipDto) => {
    if (!target || assigningId || loadingAll) return;
    autoAuditioningRef.current = false;
    lastAutoAuditionSampleIdRef.current = null;
    setAssigningId(clip.id);
    try {
      if (didAuditionRef.current || cuePreviewLoopId) {
        didAuditionRef.current = false;
        await api.stopCuePreview().catch(() => {});
        await api.stopMidiPreview().catch(() => {});
      }
      if (onPickMidiClip) {
        await onPickMidiClip(target, clip);
      } else {
        await api.loadMidiClipToSlot(target.lane, target.slot, clip.id);
      }
      onClose();
    } finally {
      setAssigningId(null);
    }
  };

  // Expose synchronous ref handle for Kontrol F1 encoder turns & pushes (immune to React batching drops)
  const openRef = useRef(open);
  openRef.current = open;
  const filteredRowsRef = useRef(filteredRows);
  filteredRowsRef.current = filteredRows;
  const filteredMidiClipsRef = useRef(filteredMidiClips);
  filteredMidiClipsRef.current = filteredMidiClips;
  const selectedRowRef = useRef(selectedRow);
  selectedRowRef.current = selectedRow;
  const samplesRef = useRef(samples);
  samplesRef.current = samples;
  const loadingRowsRef = useRef(loadingRows);
  loadingRowsRef.current = loadingRows;
  const loadingSamplesRef = useRef(loadingSamples);
  loadingSamplesRef.current = loadingSamples;
  const browseStepRef = useRef(browseStep);
  browseStepRef.current = browseStep;
  const keyboardPaneRef = useRef(keyboardPane);
  keyboardPaneRef.current = keyboardPane;
  const selectedSampleIdxRef = useRef(selectedSampleIdx);
  selectedSampleIdxRef.current = selectedSampleIdx;
  const selectedMidiIdxRef = useRef(selectedMidiIdx);
  selectedMidiIdxRef.current = selectedMidiIdx;
  const sourceRef = useRef(source);
  sourceRef.current = source;
  const searchRef = useRef(search);
  searchRef.current = search;
  const midiSearchRef = useRef(midiSearch);
  midiSearchRef.current = midiSearch;
  const expandedFoldersRef = useRef(expandedFolders);
  expandedFoldersRef.current = expandedFolders;
  const visibleSidebarItemsRef = useRef(visibleSidebarItems);
  visibleSidebarItemsRef.current = visibleSidebarItems;
  const targetRef = useRef(target);
  targetRef.current = target;
  const handleSelectSampleRef = useRef(handleSelectSample);
  handleSelectSampleRef.current = handleSelectSample;
  const handleSelectMidiClipRef = useRef(handleSelectMidiClip);
  handleSelectMidiClipRef.current = handleSelectMidiClip;
  const handleToggleFolderExpandRef = useRef(handleToggleFolderExpand);
  handleToggleFolderExpandRef.current = handleToggleFolderExpand;
  const onPrepareSongForSlotRef = useRef(onPrepareSongForSlot);
  onPrepareSongForSlotRef.current = onPrepareSongForSlot;
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const onNotifyRef = useRef(onNotify);
  onNotifyRef.current = onNotify;

  // Keyboard navigation for Sample Select:
  // - Arrow keys move through Sidebar, Songs list, and 2D Sample Cards grid (including Up/Down from search input)
  // - Space toggles Headphone Cue audition on highlighted sample (or stops active cue preview)
  // - Enter enters Samples pane / loads highlighted sample / opens Prepare Mode
  // - Esc closes the picker and returns to Sample Deck
  useEffect(() => {
    if (!open || !isActive) return;
    let spaceHandled = false;

    const isPickerVisible = () => {
      if (!isActiveRef.current) return false;
      const el = containerRef.current;
      return Boolean(el && el.getClientRects().length > 0);
    };

    const blurNonTextFocus = () => {
      if (
        document.activeElement instanceof HTMLElement &&
        !isTextEntryTarget(document.activeElement)
      ) {
        document.activeElement.blur();
      }
    };

    const getSampleGridColumns = (): number => {
      const gridEl =
        sourceRef.current.kind === "midi" ? midiGridRef.current : sampleGridRef.current;
      if (!gridEl) return 1;
      const template = window.getComputedStyle(gridEl).gridTemplateColumns;
      if (!template || template === "none") return 1;
      const count = template.trim().split(/\s+/).filter(Boolean).length;
      return Math.max(1, count);
    };

    const enterMidiPane = () => {
      const list = filteredMidiClipsRef.current;
      if (list.length === 0) return;
      keyboardPaneRef.current = "samples";
      browseStepRef.current = "samples";
      selectedMidiIdxRef.current = Math.max(
        0,
        Math.min(list.length - 1, selectedMidiIdxRef.current)
      );
      setKeyboardPane("samples");
      setBrowseStep("samples");
      setSelectedMidiIdx(selectedMidiIdxRef.current);
    };

    const enterSamplesPane = (allowPrepareFallback: boolean) => {
      if (sourceRef.current.kind === "midi") {
        enterMidiPane();
        return;
      }
      const row = selectedRowRef.current;
      if (!row || loadingRowsRef.current) return;
      if (!row.track_id) {
        if (allowPrepareFallback && targetRef.current) {
          onPrepareSongForSlotRef.current(row.file_path, targetRef.current);
          onCloseRef.current();
        } else {
          onNotifyRef.current?.(`No samples prepared for “${row.title}” yet`);
        }
        return;
      }
      if (loadingSamplesRef.current || samplesForTrackIdRef.current !== row.track_id) {
        pendingEnterSamplesRef.current = true;
        keyboardPaneRef.current = "samples";
        browseStepRef.current = "samples";
        selectedSampleIdxRef.current = 0;
        setKeyboardPane("samples");
        setBrowseStep("samples");
        setSelectedSampleIdx(0);
        return;
      }
      if (samplesRef.current.length === 0) {
        if (allowPrepareFallback && targetRef.current && !row.track_id.startsWith("set_")) {
          onPrepareSongForSlotRef.current(row.file_path, targetRef.current);
          onCloseRef.current();
        } else {
          onNotifyRef.current?.(`No samples prepared for “${row.title}” yet`);
        }
        return;
      }
      keyboardPaneRef.current = "samples";
      browseStepRef.current = "samples";
      selectedSampleIdxRef.current = Math.max(
        0,
        Math.min(samplesRef.current.length - 1, selectedSampleIdxRef.current)
      );
      setKeyboardPane("samples");
      setBrowseStep("samples");
      setSelectedSampleIdx(selectedSampleIdxRef.current);
    };

    const toggleCueForSample = (sample: LoopDto) => {
      if (cuePreviewLoopIdRef.current === sample.id) {
        autoAuditioningRef.current = false;
        didAuditionRef.current = false;
        void api.stopCuePreview().catch(() => {});
      } else {
        didAuditionRef.current = true;
        void api.stopMidiPreview().catch(() => {});
        void api.startCuePreview(sample.id, false, true).catch(() => {
          didAuditionRef.current = false;
        });
      }
    };

    const toggleCueForMidiClip = (clip: MidiClipDto) => {
      if (cuePreviewLoopIdRef.current === clip.id) {
        autoAuditioningRef.current = false;
        didAuditionRef.current = false;
        void api.stopMidiPreview().catch(() => {});
      } else {
        didAuditionRef.current = true;
        void api.stopCuePreview().catch(() => {});
        void api.startMidiPreview(clip.id).catch(() => {
          didAuditionRef.current = false;
        });
      }
    };

    const onKeyDown = (e: KeyboardEvent) => {
      if (!isPickerVisible()) return;
      if (hasOpenOverlay()) return;

      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        onCloseRef.current();
        return;
      }

      const inSongSearch = e.target === searchInputRef.current;
      const inMidiSearch = e.target === midiSearchInputRef.current;
      const inSearch = inSongSearch || inMidiSearch;
      const inOtherTextInput = !inSearch && isTextEntryTarget(e.target);
      if (inOtherTextInput) return;

      const isMidiSource = sourceRef.current.kind === "midi";

      // Spacebar -> Toggle Headphone Cue on focused sample / MIDI track, or stop active cue audition
      if (e.code === "Space" && !e.metaKey && !e.ctrlKey && !e.altKey) {
        if (inSearch) return;
        const pane = keyboardPaneRef.current;
        if (isMidiSource) {
          const activeClip =
            pane === "samples"
              ? filteredMidiClipsRef.current[selectedMidiIdxRef.current] ?? null
              : null;
          if (activeClip) {
            e.preventDefault();
            e.stopPropagation();
            spaceHandled = true;
            if (!e.repeat) {
              toggleCueForMidiClip(activeClip);
            }
            return;
          }
        } else {
          const activeSample =
            pane === "samples" ? samplesRef.current[selectedSampleIdxRef.current] ?? null : null;

          if (activeSample) {
            e.preventDefault();
            e.stopPropagation();
            spaceHandled = true;
            if (!e.repeat) {
              toggleCueForSample(activeSample);
            }
            return;
          }
        }
        if (cuePreviewLoopIdRef.current) {
          e.preventDefault();
          e.stopPropagation();
          spaceHandled = true;
          if (!e.repeat) {
            void api.stopCuePreview().catch(() => {});
            void api.stopMidiPreview().catch(() => {});
          }
        }
        return;
      }

      // Arrow key navigation across Sidebar <-> Songs <-> Samples / MIDI grid
      const dir = parseArrowDirection(e.key);
      if (dir && !e.metaKey && !e.ctrlKey && !e.altKey) {
        if (inSearch) {
          if (dir === "left" || dir === "right") {
            const activeSearchLen = inMidiSearch
              ? midiSearchRef.current.length
              : searchRef.current.length;
            if (activeSearchLen > 0) return;
            (e.target as HTMLElement).blur();
            e.preventDefault();
            e.stopPropagation();
            if (dir === "left") {
              keyboardPaneRef.current = "sidebar";
              setKeyboardPane("sidebar");
            } else {
              enterSamplesPane(false);
            }
            return;
          }
          e.preventDefault();
          e.stopPropagation();
          if (inMidiSearch) {
            const list = filteredMidiClipsRef.current;
            if (list.length === 0) return;
            const nextIdx = stepListIndex(
              selectedMidiIdxRef.current,
              dir === "down" ? 1 : -1,
              list.length
            );
            keyboardPaneRef.current = "samples";
            browseStepRef.current = "samples";
            selectedMidiIdxRef.current = nextIdx;
            setKeyboardPane("samples");
            setBrowseStep("samples");
            setSelectedMidiIdx(nextIdx);
            return;
          }
          // Up / Down directly steps through the Songs list while keeping search fast
          const list = filteredRowsRef.current;
          if (list.length === 0) return;
          const curIdx = selectedRowRef.current
            ? list.findIndex((r) => r.file_path === selectedRowRef.current!.file_path)
            : -1;
          const nextIdx = stepListIndex(curIdx, dir === "down" ? 1 : -1, list.length);
          const nextRow = list[nextIdx];
          keyboardPaneRef.current = "songs";
          browseStepRef.current = "songs";
          setKeyboardPane("songs");
          setBrowseStep("songs");
          if (nextRow) {
            selectedRowRef.current = nextRow;
            setSelectedRow(nextRow);
          }
          return;
        }

        e.preventDefault();
        e.stopPropagation();
        blurNonTextFocus();

        const pane = keyboardPaneRef.current;
        if (pane === null) {
          if (dir === "left") {
            keyboardPaneRef.current = "sidebar";
            setKeyboardPane("sidebar");
            return;
          }
          if (isMidiSource) {
            const list = filteredMidiClipsRef.current;
            if (list.length === 0) return;
            keyboardPaneRef.current = "samples";
            browseStepRef.current = "samples";
            setKeyboardPane("samples");
            setBrowseStep("samples");
            if (dir === "up" || dir === "down") {
              const nextIdx = stepListIndex(
                selectedMidiIdxRef.current,
                dir === "down" ? 1 : -1,
                list.length
              );
              selectedMidiIdxRef.current = nextIdx;
              setSelectedMidiIdx(nextIdx);
            }
            return;
          }
          if (dir === "right") {
            enterSamplesPane(false);
            return;
          }
          const list = filteredRowsRef.current;
          keyboardPaneRef.current = "songs";
          browseStepRef.current = "songs";
          setKeyboardPane("songs");
          setBrowseStep("songs");
          if (list.length > 0) {
            const curIdx = selectedRowRef.current
              ? list.findIndex((r) => r.file_path === selectedRowRef.current!.file_path)
              : -1;
            const nextIdx = stepListIndex(curIdx, dir === "down" ? 1 : -1, list.length);
            const nextRow = list[nextIdx];
            if (nextRow) {
              selectedRowRef.current = nextRow;
              setSelectedRow(nextRow);
            }
          }
          return;
        }

        if (pane === "sidebar") {
          const items = visibleSidebarItemsRef.current;
          if (items.length === 0) return;
          const curKey = pickerSourceKey(sourceRef.current);
          const curIdx = items.findIndex((it) => it.key === curKey);
          const curItem = curIdx >= 0 ? items[curIdx] : items[0];

          if (dir === "up" || dir === "down") {
            const nextIdx = stepListIndex(curIdx, dir === "down" ? 1 : -1, items.length);
            const nextItem = items[nextIdx];
            if (nextItem) {
              sourceRef.current = nextItem.source;
              setSource(nextItem.source);
            }
            return;
          }
          if (dir === "right") {
            if (
              curItem?.folderNode?.has_children &&
              !expandedFoldersRef.current.has(curItem.folderNode.path)
            ) {
              void handleToggleFolderExpandRef.current(curItem.folderNode);
              return;
            }
            if (sourceRef.current.kind === "midi") {
              enterMidiPane();
              return;
            }
            keyboardPaneRef.current = "songs";
            browseStepRef.current = "songs";
            setKeyboardPane("songs");
            setBrowseStep("songs");
            return;
          }
          if (dir === "left") {
            if (
              curItem?.folderNode &&
              expandedFoldersRef.current.has(curItem.folderNode.path)
            ) {
              void handleToggleFolderExpandRef.current(curItem.folderNode);
            }
            return;
          }
        }

        if (pane === "songs") {
          if (isMidiSource) {
            if (dir === "left") {
              keyboardPaneRef.current = "sidebar";
              setKeyboardPane("sidebar");
            } else {
              enterMidiPane();
            }
            return;
          }
          if (dir === "left") {
            keyboardPaneRef.current = "sidebar";
            setKeyboardPane("sidebar");
            return;
          }
          if (dir === "right") {
            enterSamplesPane(false);
            return;
          }
          const list = filteredRowsRef.current;
          if (list.length === 0) return;
          const curIdx = selectedRowRef.current
            ? list.findIndex((r) => r.file_path === selectedRowRef.current!.file_path)
            : -1;
          const nextIdx = stepListIndex(curIdx, dir === "down" ? 1 : -1, list.length);
          const nextRow = list[nextIdx];
          if (nextRow) {
            selectedRowRef.current = nextRow;
            setSelectedRow(nextRow);
          }
          return;
        }

        if (pane === "samples") {
          if (isMidiSource) {
            const list = filteredMidiClipsRef.current;
            if (list.length === 0) {
              keyboardPaneRef.current = "sidebar";
              setKeyboardPane("sidebar");
              return;
            }
            const cols = getSampleGridColumns();
            const { index, exitedLeft } = stepGridIndex(
              selectedMidiIdxRef.current,
              dir,
              list.length,
              cols
            );
            if (exitedLeft) {
              keyboardPaneRef.current = "sidebar";
              setKeyboardPane("sidebar");
              return;
            }
            selectedMidiIdxRef.current = index;
            setSelectedMidiIdx(index);
            return;
          }
          const list = samplesRef.current;
          if (list.length === 0) {
            keyboardPaneRef.current = "songs";
            browseStepRef.current = "songs";
            setKeyboardPane("songs");
            setBrowseStep("songs");
            return;
          }
          const cols = getSampleGridColumns();
          const { index, exitedLeft } = stepGridIndex(
            selectedSampleIdxRef.current,
            dir,
            list.length,
            cols
          );
          if (exitedLeft) {
            keyboardPaneRef.current = "songs";
            browseStepRef.current = "songs";
            setKeyboardPane("songs");
            setBrowseStep("songs");
            return;
          }
          selectedSampleIdxRef.current = index;
          setSelectedSampleIdx(index);
          return;
        }
      }

      // Enter key -> activate focused item in current pane
      if (e.key === "Enter" && !e.metaKey && !e.ctrlKey && !e.altKey) {
        if (e.repeat) return;
        if (inMidiSearch) {
          const clip = filteredMidiClipsRef.current[selectedMidiIdxRef.current];
          if (!clip) return;
          e.preventDefault();
          e.stopPropagation();
          midiSearchInputRef.current?.blur();
          void handleSelectMidiClipRef.current(clip);
          return;
        }
        if (inSongSearch) {
          if (filteredRowsRef.current.length === 0) return;
          e.preventDefault();
          e.stopPropagation();
          searchInputRef.current?.blur();
          enterSamplesPane(true);
          return;
        }

        const pane = keyboardPaneRef.current;
        if (!pane) return;
        e.preventDefault();
        e.stopPropagation();

        if (pane === "sidebar") {
          const items = visibleSidebarItemsRef.current;
          const curKey = pickerSourceKey(sourceRef.current);
          const curItem = items.find((it) => it.key === curKey);
          if (curItem?.folderNode?.has_children) {
            void handleToggleFolderExpandRef.current(curItem.folderNode);
          } else if (sourceRef.current.kind === "midi") {
            enterMidiPane();
          } else {
            keyboardPaneRef.current = "songs";
            browseStepRef.current = "songs";
            setKeyboardPane("songs");
            setBrowseStep("songs");
          }
          return;
        }

        if (pane === "songs") {
          enterSamplesPane(true);
          return;
        }

        if (pane === "samples") {
          if (isMidiSource) {
            const clip = filteredMidiClipsRef.current[selectedMidiIdxRef.current];
            if (clip) {
              void handleSelectMidiClipRef.current(clip);
            }
            return;
          }
          const row = selectedRowRef.current;
          if (
            loadingSamplesRef.current ||
            !row?.track_id ||
            samplesForTrackIdRef.current !== row.track_id
          ) {
            return;
          }
          const sample = samplesRef.current[selectedSampleIdxRef.current];
          if (sample) {
            void handleSelectSampleRef.current(sample);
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
  }, [open, isActive]);

  useEffect(() => {
    if (!browseHandleRef) return;
    if (!open) {
      browseHandleRef.current = null;
      return;
    }
    browseHandleRef.current = {
      handleEncoderTurn: (delta: number) => {
        if (!openRef.current || delta === 0) return;
        if (sourceRef.current.kind === "midi") {
          const list = filteredMidiClipsRef.current;
          if (list.length === 0) return;
          const nextIdx = Math.max(0, Math.min(list.length - 1, selectedMidiIdxRef.current + delta));
          selectedMidiIdxRef.current = nextIdx;
          setSelectedMidiIdx(nextIdx);
          return;
        }
        if (browseStepRef.current === "songs") {
          const list = filteredRowsRef.current;
          if (list.length === 0) return;
          const curIdx = selectedRowRef.current
            ? list.findIndex((r) => r.file_path === selectedRowRef.current!.file_path)
            : -1;
          const base = curIdx >= 0 ? curIdx : 0;
          const nextIdx = Math.max(0, Math.min(list.length - 1, base + delta));
          const nextRow = list[nextIdx];
          if (nextRow) {
            selectedRowRef.current = nextRow;
            setSelectedRow(nextRow);
          }
        } else {
          const list = samplesRef.current;
          if (list.length === 0) return;
          const nextIdx = Math.max(0, Math.min(list.length - 1, selectedSampleIdxRef.current + delta));
          selectedSampleIdxRef.current = nextIdx;
          setSelectedSampleIdx(nextIdx);
        }
      },
      handleEncoderPush: (shift: boolean) => {
        if (!openRef.current) return;
        if (sourceRef.current.kind === "midi") {
          if (shift) {
            onCloseRef.current();
            return;
          }
          const clip = filteredMidiClipsRef.current[selectedMidiIdxRef.current];
          if (clip) {
            void handleSelectMidiClipRef.current(clip);
          }
          return;
        }
        if (browseStepRef.current === "songs") {
          if (shift) {
            onCloseRef.current();
            return;
          }
          const row = selectedRowRef.current;
          if (!row || loadingRowsRef.current) return;
          if (!row.track_id) {
            onNotifyRef.current?.(`No samples prepared for “${row.title}” yet`);
            return;
          }
          if (loadingSamplesRef.current || samplesForTrackIdRef.current !== row.track_id) {
            pendingEnterSamplesRef.current = true;
            browseStepRef.current = "samples";
            selectedSampleIdxRef.current = 0;
            setBrowseStep("samples");
            setSelectedSampleIdx(0);
            return;
          }
          if (samplesRef.current.length === 0) {
            onNotifyRef.current?.(`No samples prepared for “${row.title}” yet`);
            return;
          }
          browseStepRef.current = "samples";
          selectedSampleIdxRef.current = 0;
          setBrowseStep("samples");
          setSelectedSampleIdx(0);
        } else {
          if (shift) {
            pendingEnterSamplesRef.current = false;
            browseStepRef.current = "songs";
            setBrowseStep("songs");
            return;
          }
          const row = selectedRowRef.current;
          if (
            loadingSamplesRef.current ||
            !row?.track_id ||
            samplesForTrackIdRef.current !== row.track_id
          ) {
            return;
          }
          const sample = samplesRef.current[selectedSampleIdxRef.current];
          if (sample) {
            void handleSelectSampleRef.current(sample);
          }
        }
      },
    };
    return () => {
      browseHandleRef.current = null;
    };
  }, [browseHandleRef, open]);

  const handleLoadAllSamples = async () => {
    if (!target || !selectedRow || !loadAllPlan || loadAllPlan.placements.length === 0) return;
    if (assigningId || loadingAll) return;
    autoAuditioningRef.current = false;
    lastAutoAuditionSampleIdRef.current = null;
    setLoadingAll(true);
    try {
      if (didAuditionRef.current || cuePreviewLoopId) {
        didAuditionRef.current = false;
        await api.stopCuePreview().catch(() => {});
      }
      await onPickAllSamples(selectedRow.title, loadAllPlan);
      onClose();
    } finally {
      setLoadingAll(false);
    }
  };

  const toggleAudition = (e: React.MouseEvent, sample: LoopDto) => {
    e.stopPropagation();
    if (cuePreviewLoopId === sample.id) {
      autoAuditioningRef.current = false;
      didAuditionRef.current = false;
      api.stopCuePreview().catch(() => {});
    } else {
      didAuditionRef.current = true;
      api.stopMidiPreview().catch(() => {});
      api.startCuePreview(sample.id, false, true).catch(() => {
        didAuditionRef.current = false;
      });
    }
  };

  const toggleMidiAudition = (e: React.MouseEvent, clip: MidiClipDto) => {
    e.stopPropagation();
    if (cuePreviewLoopId === clip.id) {
      didAuditionRef.current = false;
      api.stopMidiPreview().catch(() => {});
    } else {
      didAuditionRef.current = true;
      api.stopCuePreview().catch(() => {});
      api.startMidiPreview(clip.id).catch(() => {
        didAuditionRef.current = false;
      });
    }
  };

  const handleDeleteMidiClip = async (e: React.MouseEvent, clip: MidiClipDto) => {
    e.stopPropagation();
    try {
      if (cuePreviewLoopId === clip.id) {
        didAuditionRef.current = false;
        await api.stopMidiPreview().catch(() => {});
      }
      await api.deleteMidiClip(clip.id);
      setMidiClips((prev) => prev.filter((c) => c.id !== clip.id));
      onNotify?.(`Deleted MIDI card “${clip.label}”`);
    } catch (err) {
      onNotify?.(`Failed to delete MIDI card: ${String(err)}`);
    }
  };

  if (!open || !target) return null;

  const laneLabel = lane?.label?.trim()
    ? `Lane ${target.lane + 1} (${lane.label.trim()})`
    : `Lane ${target.lane + 1}`;
  const slotLabel = `Slot #${getBlockSlotNumber(target.lane, target.slot)}`;
  const targetKey = masterCamelot || null;
  const targetBpm = masterBpm || null;

  const sourceTitle =
    source.kind === "recent"
      ? "Recent"
      : source.kind === "with_samples"
        ? "With Samples"
        : source.kind === "midi"
          ? "MIDI"
          : source.kind === "all"
            ? "All Songs"
            : source.kind === "pack"
              ? source.name
              : source.name;

  return (
    <div
      ref={containerRef}
      role="region"
      aria-label="Pick Sample or MIDI from Library"
      className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-lg border border-white/[0.09] bg-[#0b0b0d]"
    >
      {/* Top Action Header */}
      <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-white/[0.08] bg-[#101014] px-3.5 py-2">
        <div className="flex min-w-0 items-center gap-2.5">
          <Button
            type="button"
            size="xs"
            variant="outline"
            onClick={onClose}
            className="h-7 gap-1.5 border-white/[0.12] bg-white/[0.04] px-2.5 text-xs font-medium text-zinc-200 hover:bg-white/[0.1] hover:text-white"
          >
            <ArrowLeft className="size-3.5" />
            Back to Deck
          </Button>
          <span className="inline-flex h-6 items-center rounded bg-primary/20 px-2 font-mono text-xs font-bold text-primary ring-1 ring-primary/40">
            {laneLabel} · {slotLabel}
          </span>
          <span className="truncate text-sm font-semibold text-foreground">
            Pick Sample or MIDI from Library
          </span>
        </div>

        <div className="flex items-center gap-2">
          {targetBpm && targetKey && (
            <div className="flex items-center gap-1.5 rounded-md border border-white/[0.09] bg-background/70 px-2.5 py-1 font-mono text-[11px]">
              <span className="text-muted-foreground">Master Sync:</span>
              <span className="font-bold text-foreground">{targetBpm.toFixed(1)} BPM</span>
              <span className="text-muted-foreground">·</span>
              <span
                className="font-bold"
                style={{ color: CAMELOT_COLORS[targetKey] ?? undefined }}
              >
                {targetKey}
              </span>
            </div>
          )}
          <Button
            type="button"
            size="icon-xs"
            variant="ghost"
            onClick={onClose}
            title="Close Library Picker (Esc)"
            aria-label="Close Library Picker"
            className="size-7 text-muted-foreground hover:bg-white/[0.08] hover:text-foreground"
          >
            <X className="size-4" />
          </Button>
        </div>
      </div>

      {/* Full 3-Pane Library Body: Sidebar | Songs | Sample Deck Cards */}
      <div className="flex min-h-0 flex-1 divide-x divide-white/[0.08]">
        {/* PANE 1: ACTUAL LIBRARY SIDEBAR (Collections + Sample Packs + My Files) */}
        <aside
          ref={sidebarRef}
          className={cn(
            "flex w-[216px] shrink-0 flex-col bg-[#121215] transition-colors select-none lg:w-[236px]",
            !f1BrowseActive &&
              keyboardPane === "sidebar" &&
              "ring-1 ring-inset ring-emerald-400/50 bg-emerald-500/[0.02]"
          )}
        >
          {/* Collections (Recent FIRST — never All Songs!) */}
          <div className="shrink-0 border-b border-white/[0.08] p-2">
            <div className="mb-1 px-2 text-[10px] font-semibold tracking-wider text-zinc-500 uppercase">
              Library
            </div>
            <div className="flex flex-col gap-0.5">
              <button
                type="button"
                data-picker-sidebar-key="recent"
                onClick={() => setSource({ kind: "recent" })}
                title={`Show ${RECENT_TRACK_LIMIT} most recently touched songs & samples`}
                className={cn(
                  "flex h-[29px] items-center gap-2 rounded-[6px] px-2 text-[12.5px] font-medium transition-colors",
                  source.kind === "recent"
                    ? "bg-primary/22 text-primary ring-1 ring-primary/40"
                    : "text-zinc-300 hover:bg-white/[0.06] hover:text-white"
                )}
              >
                <Clock className="size-3.5 shrink-0" />
                <span className="truncate text-left">Recent</span>
                <span className="ml-auto font-mono text-[10.5px] opacity-70">
                  {RECENT_TRACK_LIMIT}
                </span>
              </button>

              <button
                type="button"
                data-picker-sidebar-key="with_samples"
                onClick={() => setSource({ kind: "with_samples" })}
                className={cn(
                  "flex h-[29px] items-center gap-2 rounded-[6px] px-2 text-[12.5px] font-medium transition-colors",
                  source.kind === "with_samples"
                    ? "bg-emerald-500/20 text-emerald-300 ring-1 ring-emerald-500/40"
                    : "text-zinc-300 hover:bg-white/[0.06] hover:text-white"
                )}
              >
                <Layers className="size-3.5 shrink-0 text-emerald-400" />
                <span className="truncate text-left">With Samples</span>
              </button>

              <button
                type="button"
                data-picker-sidebar-key="midi"
                onClick={() => setSource({ kind: "midi" })}
                className={cn(
                  "flex h-[29px] items-center gap-2 rounded-[6px] px-2 text-[12.5px] font-medium transition-colors",
                  source.kind === "midi"
                    ? "bg-violet-500/22 text-violet-200 ring-1 ring-violet-400/50"
                    : "text-zinc-300 hover:bg-white/[0.06] hover:text-white"
                )}
              >
                <Piano className="size-3.5 shrink-0 text-violet-400" />
                <span className="truncate text-left">MIDI</span>
                <span className="ml-auto font-mono text-[10.5px] opacity-70">
                  {midiClips.length}
                </span>
              </button>

              <button
                type="button"
                data-picker-sidebar-key="all"
                onClick={() => setSource({ kind: "all" })}
                className={cn(
                  "flex h-[29px] items-center gap-2 rounded-[6px] px-2 text-[12.5px] font-medium transition-colors",
                  source.kind === "all"
                    ? "bg-[#3c3c41] text-white"
                    : "text-zinc-300 hover:bg-white/[0.06] hover:text-white"
                )}
              >
                <Library className="size-3.5 shrink-0 text-zinc-400" />
                <span className="truncate text-left">All Songs</span>
              </button>
            </div>
          </div>

          {/* Sample Packs */}
          {samplePacks.length > 0 && (
            <div className="shrink-0 border-b border-white/[0.08] p-2">
              <div className="mb-1 px-2 text-[10px] font-semibold tracking-wider text-zinc-500 uppercase">
                Sample Packs
              </div>
              <div className="flex max-h-36 flex-col gap-0.5 overflow-y-auto">
                {samplePacks.map((pack) => {
                  const active = source.kind === "pack" && source.packId === pack.id;
                  return (
                    <button
                      key={pack.id}
                      type="button"
                      data-picker-sidebar-key={`pack:${pack.id}`}
                      onClick={() =>
                        setSource({ kind: "pack", packId: pack.id, name: pack.name })
                      }
                      title={`${pack.name} (${pack.loop_count} samples · ${pack.track_count} tracks)`}
                      className={cn(
                        "flex h-[27px] items-center gap-2 rounded-[6px] px-2 text-[12px] transition-colors",
                        active
                          ? "bg-[#3c3c41] text-white"
                          : "text-zinc-300 hover:bg-white/[0.06] hover:text-white"
                      )}
                    >
                      <Package className="size-3.5 shrink-0 text-amber-400/85" />
                      <span className="min-w-0 flex-1 truncate text-left">{pack.name}</span>
                      <span className="shrink-0 font-mono text-[10.5px] text-zinc-500">
                        {pack.loop_count}
                      </span>
                    </button>
                  );
                })}
              </div>
            </div>
          )}

          {/* My Files Expandable Folder Tree */}
          <div className="flex min-h-0 flex-1 flex-col">
            <div className="flex shrink-0 items-center justify-between px-3 pt-2.5 pb-1.5">
              <span className="text-[11px] font-semibold tracking-wider text-zinc-400 uppercase">
                My Files
              </span>
              <button
                type="button"
                onClick={() => void handleAddRootFolder()}
                title="Add music folder to My Files"
                aria-label="Add music folder to My Files"
                className="flex size-5 items-center justify-center rounded text-[#3b82f6] transition-colors hover:bg-white/[0.08] hover:text-[#60a5fa]"
              >
                <Plus className="size-3.5 stroke-[2.2]" />
              </button>
            </div>
            <div className="min-h-0 flex-1 overflow-y-auto px-1.5 pb-2">
              {folders.length === 0 ? (
                <button
                  type="button"
                  onClick={() => void handleAddRootFolder()}
                  className="mt-1 flex w-full flex-col items-center gap-1.5 rounded-md border border-dashed border-white/15 px-3 py-4 text-center text-xs text-zinc-400 transition-colors hover:border-[#3b82f6]/60 hover:bg-white/[0.03] hover:text-zinc-200"
                >
                  <Plus className="size-4 text-[#3b82f6]" />
                  <span>Add a music folder</span>
                </button>
              ) : (
                <div className="flex flex-col gap-0.5">
                  {folders.map((folder) => (
                    <PickerFolderNode
                      key={folder.path}
                      node={folder}
                      depth={0}
                      selectedPath={source.kind === "folder" ? source.path : null}
                      expanded={expandedFolders}
                      childrenMap={folderChildren}
                      loadingPaths={loadingSubfolders}
                      onSelect={(node) =>
                        setSource({ kind: "folder", path: node.path, name: node.name })
                      }
                      onToggleExpand={(node) => void handleToggleFolderExpand(node)}
                    />
                  ))}
                </div>
              )}
            </div>
          </div>
        </aside>

        {source.kind === "midi" ? (
          /* FULL-WIDTH MIDI TRACKS BROWSER */
          <div className="flex min-h-0 min-w-0 flex-1 flex-col bg-[#090a0f]">
            <div className="flex shrink-0 flex-wrap items-center justify-between gap-2.5 border-b border-white/[0.08] bg-[#101117] px-4 py-2.5">
              <div className="flex min-w-0 items-center gap-2.5">
                <div className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-violet-500/20 text-violet-300 ring-1 ring-violet-400/40">
                  <Piano className="size-4" />
                </div>
                <div className="min-w-0">
                  <div className="text-sm font-semibold text-foreground">
                    MIDI Tracks
                    <span className="ml-2 font-mono text-xs font-normal text-muted-foreground">
                      {loadingMidiClips ? "Loading…" : `${filteredMidiClips.length} saved`}
                    </span>
                  </div>
                  <div className="text-[11px] text-muted-foreground">
                    Loopable MIDI tracks with built-in synths, drums, or AU / VST3 plugins — synced to Master BPM
                  </div>
                </div>
              </div>

              <div className="flex items-center gap-2">
                <div className="relative w-60">
                  <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground" />
                  <Input
                    ref={midiSearchInputRef}
                    value={midiSearch}
                    onChange={(e) => setMidiSearch(e.target.value)}
                    placeholder="Search MIDI tracks, instruments…"
                    className="h-7 bg-background/80 pr-7 pl-8 text-xs"
                  />
                  {midiSearch && (
                    <button
                      type="button"
                      onClick={() => setMidiSearch("")}
                      aria-label="Clear MIDI search"
                      className="absolute top-1/2 right-2 -translate-y-1/2 text-zinc-500 hover:text-zinc-200"
                    >
                      <X className="size-3.5" />
                    </button>
                  )}
                </div>
                {onCreateMidiCard && (
                  <Button
                    type="button"
                    size="xs"
                    onClick={() => {
                      if (didAuditionRef.current || cuePreviewLoopId) {
                        didAuditionRef.current = false;
                        api.stopCuePreview().catch(() => {});
                        api.stopMidiPreview().catch(() => {});
                      }
                      onClose();
                      onCreateMidiCard(target);
                    }}
                    className="h-7 gap-1.5 bg-violet-600 px-3 text-xs font-semibold text-white hover:bg-violet-500"
                  >
                    <Plus className="size-3.5" />
                    New MIDI Track
                  </Button>
                )}
              </div>
            </div>

            <div className="@container min-h-0 flex-1 overflow-y-auto p-4">
              {loadingMidiClips ? (
                <div className="flex h-48 items-center justify-center gap-2 text-xs text-muted-foreground">
                  <Loader2 className="size-4 animate-spin" />
                  <span>Loading MIDI tracks…</span>
                </div>
              ) : filteredMidiClips.length === 0 ? (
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
                      Create a loopable MIDI track, pick any built-in synth/808 drum kit or installed AU/VST3 instrument, and load it directly into{" "}
                      <span className="font-mono font-semibold text-foreground">
                        {laneLabel} · {slotLabel}
                      </span>
                      .
                    </p>
                  </div>
                  {onCreateMidiCard && (
                    <Button
                      size="sm"
                      className="gap-1.5 bg-violet-600 text-xs font-semibold text-white hover:bg-violet-500"
                      onClick={() => {
                        onClose();
                        onCreateMidiCard(target);
                      }}
                    >
                      <Plus className="size-3.5" />
                      Create MIDI Track in {laneLabel} · {slotLabel}
                    </Button>
                  )}
                </div>
              ) : (
                <div
                  ref={midiGridRef}
                  className="grid grid-cols-1 gap-3 @[560px]:grid-cols-2 @[920px]:grid-cols-3 @[1260px]:grid-cols-4"
                >
                  {filteredMidiClips.map((clip, clipIdx) => {
                    const accent = resolveSampleAccentColor(
                      "instrumental",
                      clip.color ?? "#8b5cf6"
                    );
                    const isAuditioning = cuePreviewLoopId === clip.id;
                    const isAssigning = assigningId === clip.id;
                    const isF1FocusedMidi = f1BrowseActive && selectedMidiIdx === clipIdx;
                    const isKeyboardFocusedMidi =
                      !f1BrowseActive &&
                      keyboardPane === "samples" &&
                      selectedMidiIdx === clipIdx;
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
                        onClick={() => void handleSelectMidiClip(clip)}
                        onMouseEnter={() => setSelectedMidiIdx(clipIdx)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter" || e.key === " ") {
                            e.preventDefault();
                            void handleSelectMidiClip(clip);
                          }
                        }}
                        style={{
                          backgroundImage: isAuditioning
                            ? `linear-gradient(180deg, color-mix(in srgb, ${accent.color} 26%, #1c2435) 0%, color-mix(in srgb, ${accent.color} 16%, #131926) 100%)`
                            : `linear-gradient(180deg, color-mix(in srgb, ${accent.color} 14%, #212838) 0%, color-mix(in srgb, ${accent.color} 7%, #171c28) 100%)`,
                          borderColor: isF1FocusedMidi
                            ? "#38bdf8"
                            : isKeyboardFocusedMidi
                              ? "#34d399"
                              : isAuditioning
                                ? `color-mix(in srgb, ${accent.color} 60%, rgba(255, 255, 255, 0.2))`
                                : `color-mix(in srgb, ${accent.color} 40%, rgba(255, 255, 255, 0.14))`,
                          boxShadow: isF1FocusedMidi
                            ? "0 0 0 2px rgba(56, 189, 248, 0.85), 0 0 22px -4px rgba(56, 189, 248, 0.65)"
                            : isKeyboardFocusedMidi
                              ? "0 0 0 2px rgba(52, 211, 153, 0.88), 0 0 22px -4px rgba(52, 211, 153, 0.6)"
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
                              onClick={(e) => toggleMidiAudition(e, clip)}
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
                                  onClose();
                                  onEditMidiClip(clip.id, target);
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

                        {/* Row 3: Recessed Mini Piano Roll + Load Badge */}
                        <div className="relative">
                          <SlotMidiRoll
                            notes={clip.notes}
                            totalBeats={clip.length_beats}
                            color={accent.color}
                            playing={isAuditioning}
                            previewMode={isAuditioning}
                            className="h-[42px] shrink-0 rounded-[7px] border border-white/[0.08] bg-[rgba(7,10,17,0.88)] shadow-[inset_0_2px_5px_rgba(0,0,0,0.75)]"
                          />
                          <span
                            className={cn(
                              "pointer-events-none absolute right-1.5 bottom-1.5 inline-flex items-center gap-1 rounded-md px-2 py-0.5 font-mono text-[10px] font-bold shadow-md transition-opacity",
                              isAssigning
                                ? "bg-primary text-primary-foreground opacity-100"
                                : isF1FocusedMidi
                                  ? "bg-sky-400 text-slate-950 opacity-100"
                                  : isKeyboardFocusedMidi
                                    ? "bg-emerald-400 text-slate-950 opacity-100"
                                    : "bg-violet-500 text-white opacity-0 group-hover/card:opacity-100"
                            )}
                          >
                            {isAssigning ? (
                              <Loader2 className="size-3 animate-spin" />
                            ) : (
                              <Check className="size-3" />
                            )}
                            {isAssigning
                              ? "Loading…"
                              : isF1FocusedMidi
                                ? "Push to Load"
                                : isKeyboardFocusedMidi
                                  ? "Enter · Load"
                                  : "Load"}
                          </span>
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          </div>
        ) : (
          <>
        {/* PANE 2: SONGS LIST */}
        <div
          className={cn(
            "flex min-h-0 w-[340px] shrink-0 flex-col bg-[#0d0e12] transition-colors lg:w-[390px] xl:w-[430px]",
            f1BrowseActive &&
              browseStep === "songs" &&
              "ring-1 ring-inset ring-sky-400/50 bg-sky-500/[0.03]",
            !f1BrowseActive &&
              keyboardPane === "songs" &&
              "ring-1 ring-inset ring-emerald-400/45 bg-emerald-500/[0.02]"
          )}
        >
          <div className="shrink-0 space-y-2 border-b border-white/[0.08] bg-[#101116] p-2.5">
            <div className="flex items-center justify-between gap-2">
              <div className="flex min-w-0 items-center gap-2">
                {f1BrowseActive ? (
                  <span
                    className={cn(
                      "inline-flex items-center gap-1 rounded px-1.5 py-0.5 font-mono text-[10px] font-bold tracking-wider uppercase",
                      browseStep === "songs"
                        ? "bg-sky-500/20 text-sky-300 ring-1 ring-sky-400/50"
                        : "bg-white/[0.04] text-muted-foreground"
                    )}
                  >
                    1 · Select Song
                  </span>
                ) : (
                  <span className="truncate text-xs font-semibold text-white">
                    {sourceTitle}
                  </span>
                )}
                <span className="shrink-0 font-mono text-[11px] text-zinc-400">
                  {loadingRows ? "Loading…" : filteredRows.length}
                </span>
              </div>

              {f1BrowseActive && browseStep === "songs" ? (
                <span className="font-mono text-[10px] text-sky-300/85">
                  Turn: Song · Push: Samples
                </span>
              ) : (
                (targetKey || targetBpm) && (
                  <div className="flex shrink-0 items-center gap-1">
                    {targetKey && (
                      <button
                        type="button"
                        onClick={() => setKeyMatchOnly((v) => !v)}
                        title={`Filter songs matching Master Key (${targetKey}) or Camelot wheel neighbours (0st shift)`}
                        className={cn(
                          "h-6 shrink-0 rounded-md border px-2 font-mono text-[10.5px] font-medium transition-colors",
                          keyMatchOnly
                            ? "border-[#3b82f6] bg-[#3b82f6]/20 text-sky-200"
                            : "border-white/[0.08] bg-white/[0.03] text-zinc-400 hover:bg-white/[0.07] hover:text-zinc-200"
                        )}
                      >
                        Key {targetKey} ±1
                      </button>
                    )}
                    {targetBpm && (
                      <button
                        type="button"
                        onClick={() => setBpmMatchOnly((v) => !v)}
                        title={`Filter songs within ±10% of Master BPM (${formatBpmCompact(targetBpm)} BPM · ${formatBpmCompact(targetBpm * 0.9)}–${formatBpmCompact(targetBpm * 1.1)} BPM, plus half/double-time)`}
                        className={cn(
                          "h-6 shrink-0 rounded-md border px-2 font-mono text-[10.5px] font-medium transition-colors",
                          bpmMatchOnly
                            ? "border-[#3b82f6] bg-[#3b82f6]/20 text-sky-200"
                            : "border-white/[0.08] bg-white/[0.03] text-zinc-400 hover:bg-white/[0.07] hover:text-zinc-200"
                        )}
                      >
                        BPM {formatBpmCompact(targetBpm)} ±10%
                      </button>
                    )}
                  </div>
                )
              )}
            </div>

            <div className="relative">
              <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground" />
              <Input
                ref={searchInputRef}
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                placeholder="Search songs by title, artist, BPM, key..."
                className="h-8 bg-background/80 pr-7 pl-8 text-xs"
              />
              {search && (
                <button
                  type="button"
                  onClick={() => setSearch("")}
                  aria-label="Clear search"
                  className="absolute top-1/2 right-2 -translate-y-1/2 text-zinc-500 hover:text-zinc-200"
                >
                  <X className="size-3.5" />
                </button>
              )}
            </div>
          </div>

          <div className="min-h-0 flex-1 overflow-y-auto p-1.5">
            {loadingRows ? (
              <div className="flex h-44 items-center justify-center gap-2 text-xs text-muted-foreground">
                <Loader2 className="size-4 animate-spin" />
                <span>Loading library...</span>
              </div>
            ) : filteredRows.length === 0 ? (
              <div className="flex h-44 flex-col items-center justify-center gap-2 text-center text-xs text-muted-foreground">
                <Music2 className="size-5 opacity-40" />
                <span>
                  {source.kind === "recent"
                    ? search.trim() || keyMatchOnly || bpmMatchOnly
                      ? "No matching recent songs"
                      : "No recently touched songs yet"
                    : "No matching songs found"}
                </span>
                {source.kind === "recent" && (
                  <button
                    type="button"
                    onClick={() => setSource({ kind: "all" })}
                    className="rounded bg-white/[0.06] px-2.5 py-1 text-[11px] font-medium text-foreground transition-colors hover:bg-white/[0.12]"
                  >
                    {search.trim()
                      ? `Search All Songs for “${search.trim()}”`
                      : "Browse All Songs"}
                  </button>
                )}
              </div>
            ) : (
              <div className="space-y-0.5">
                {filteredRows.map((row) => {
                  const isSelected = selectedRow?.file_path === row.file_path;
                  const camColor = row.camelot_key ? CAMELOT_COLORS[row.camelot_key] : undefined;
                  const durStr = formatDurationShort(row.duration_sec);
                  return (
                    <button
                      key={row.file_path}
                      ref={(el) => {
                        if (el) {
                          songItemRefs.current.set(row.file_path, el);
                        } else {
                          songItemRefs.current.delete(row.file_path);
                        }
                      }}
                      type="button"
                      onClick={() => {
                        setSelectedRow(row);
                        setBrowseStep("songs");
                        setKeyboardPane("songs");
                      }}
                      onContextMenu={(e) => {
                        e.preventDefault();
                        e.stopPropagation();
                        setSampleContextMenu(null);
                        setSongContextMenu({
                          row,
                          clientX: e.clientX,
                          clientY: e.clientY,
                        });
                      }}
                      className={cn(
                        "flex w-full items-center gap-2.5 rounded-md border px-2 py-1.5 text-left transition-colors",
                        isSelected
                          ? f1BrowseActive && browseStep === "songs"
                            ? "border-sky-400/80 bg-sky-500/15 text-foreground ring-1 ring-sky-400/45"
                            : !f1BrowseActive && keyboardPane === "songs"
                              ? "border-emerald-400/80 bg-emerald-500/15 text-foreground ring-1 ring-emerald-400/45"
                              : "border-primary/50 bg-primary/14 text-foreground"
                          : "border-transparent hover:bg-white/[0.04]"
                      )}
                    >
                      <SongThumb artworkKey={row.artwork_key} title={row.title} />
                      <div className="min-w-0 flex-1">
                        <div className="truncate text-[12.5px] font-medium text-foreground">
                          {row.title}
                        </div>
                        <div className="flex items-center gap-1.5 truncate text-[10.5px] text-muted-foreground">
                          {row.artist && <span className="truncate">{row.artist}</span>}
                          {durStr && (
                            <span className="shrink-0 font-mono text-[10px] opacity-70">
                              {durStr}
                            </span>
                          )}
                          {row.bpm && (
                            <span className="shrink-0 font-mono text-[10px]">
                              {Math.round(row.bpm)} BPM
                            </span>
                          )}
                          {row.camelot_key && (
                            <span
                              className="shrink-0 font-mono text-[10px] font-bold"
                              style={{ color: camColor }}
                            >
                              {row.camelot_key}
                            </span>
                          )}
                        </div>
                      </div>
                      <Badge
                        variant={row.loop_count > 0 ? "secondary" : "outline"}
                        className={cn(
                          "shrink-0 px-1.5 py-0 font-mono text-[10px]",
                          row.loop_count > 0
                            ? "border-emerald-500/40 bg-emerald-500/15 text-emerald-300"
                            : "border-border/50 text-muted-foreground/60"
                        )}
                      >
                        {row.loop_count}
                      </Badge>
                    </button>
                  );
                })}
                {source.kind === "recent" && search.trim().length > 0 && (
                  <button
                    type="button"
                    onClick={() => setSource({ kind: "all" })}
                    className="mt-1 flex w-full items-center justify-center gap-1.5 rounded-md border border-dashed border-border/60 px-2 py-1.5 text-[11px] font-medium text-muted-foreground transition-colors hover:border-border hover:bg-white/[0.04] hover:text-foreground"
                  >
                    <Search className="size-3" />
                    <span>Search all songs for “{search.trim()}”</span>
                  </button>
                )}
              </div>
            )}
          </div>
        </div>

        {/* PANE 3: SAMPLE DECK CARDS FOR SELECTED SONG */}
        <div
          className={cn(
            "flex min-h-0 min-w-0 flex-1 flex-col bg-[#090a0f] transition-colors",
            f1BrowseActive &&
              browseStep === "samples" &&
              "ring-1 ring-inset ring-sky-400/55 bg-sky-500/[0.03]",
            !f1BrowseActive &&
              keyboardPane === "samples" &&
              "ring-1 ring-inset ring-emerald-400/50 bg-emerald-500/[0.02]"
          )}
        >
          {f1BrowseActive && (
            <div className="flex shrink-0 items-center justify-between gap-2 border-b border-white/[0.08] bg-background/40 px-4 py-1.5">
              <span
                className={cn(
                  "inline-flex items-center gap-1 rounded px-1.5 py-0.5 font-mono text-[10px] font-bold tracking-wider uppercase",
                  browseStep === "samples"
                    ? "bg-sky-500/20 text-sky-300 ring-1 ring-sky-400/50"
                    : "bg-white/[0.04] text-muted-foreground"
                )}
              >
                2 · Select Sample
              </span>
              {browseStep === "samples" && (
                <span className="font-mono text-[10px] text-sky-300/85">
                  Turn: Audition in Headphones · Push: Load · Shift+Push: Back
                </span>
              )}
            </div>
          )}

          {selectedRow ? (
            <>
              {/* Selected Song Header */}
              <div className="flex shrink-0 items-center justify-between gap-3 border-b border-white/[0.08] bg-[#101117] px-4 py-2.5">
                <div className="flex min-w-0 items-center gap-3">
                  <SongThumb
                    artworkKey={selectedRow.artwork_key}
                    title={selectedRow.title}
                    size="md"
                  />
                  <div className="min-w-0">
                    <div className="truncate text-sm font-semibold text-foreground">
                      {selectedRow.title}
                    </div>
                    <div className="flex flex-wrap items-center gap-1.5 font-mono text-[11px] text-muted-foreground">
                      {selectedRow.artist && (
                        <span className="truncate font-sans">{selectedRow.artist}</span>
                      )}
                      {selectedRow.bpm && <span>· {selectedRow.bpm.toFixed(1)} BPM</span>}
                      {selectedRow.camelot_key && (
                        <span
                          className="font-bold"
                          style={{ color: CAMELOT_COLORS[selectedRow.camelot_key] }}
                        >
                          · {selectedRow.camelot_key}
                        </span>
                      )}
                      {!loadingSamples && samples.length > 0 && (
                        <span className="text-emerald-300/90">
                          · {samples.length} {samples.length === 1 ? "sample" : "samples"}
                        </span>
                      )}
                    </div>
                  </div>
                </div>

                <div className="flex shrink-0 items-center gap-2">
                  {!loadingSamples && samples.length > 0 && (
                    <Button
                      type="button"
                      size="xs"
                      variant="outline"
                      disabled={
                        loadingAll ||
                        assigningId !== null ||
                        !loadAllPlan ||
                        loadAllPlan.placements.length === 0
                      }
                      title={loadAllTooltip}
                      className="h-7 shrink-0 gap-1.5 border-emerald-500/40 bg-emerald-500/15 px-2.5 text-xs font-semibold text-emerald-300 hover:bg-emerald-500/25"
                      onClick={() => void handleLoadAllSamples()}
                    >
                      {loadingAll ? (
                        <Loader2 className="size-3.5 animate-spin" />
                      ) : (
                        <Layers className="size-3.5" />
                      )}
                      Load All{samples.length > 1 ? ` (${samples.length})` : ""}
                    </Button>
                  )}
                  <Button
                    type="button"
                    size="xs"
                    variant="outline"
                    disabled={loadingAll || Boolean(selectedRow.track_id?.startsWith("set_"))}
                    title={
                      selectedRow.track_id?.startsWith("set_")
                        ? "Imported Sample Set clips don't include full-song stems for Prepare Mode — open them in Sample Editor instead."
                        : undefined
                    }
                    className="h-7 shrink-0 gap-1.5 border-primary/40 bg-primary/10 px-2.5 text-xs font-semibold text-primary hover:bg-primary/20"
                    onClick={() => {
                      if (selectedRow.track_id?.startsWith("set_")) {
                        onNotify?.(
                          "Imported Sample Set clips don't include full-song stems for Prepare Mode — open them in Sample Editor instead."
                        );
                        return;
                      }
                      onPrepareSongForSlot(selectedRow.file_path, target);
                      onClose();
                    }}
                  >
                    <Wand2 className="size-3.5" />
                    Prepare New
                  </Button>
                </div>
              </div>

              {/* Sample Deck Cards Grid */}
              <div className="@container min-h-0 flex-1 overflow-y-auto p-3.5">
                {loadingSamples ? (
                  <div className="flex h-48 items-center justify-center gap-2 text-xs text-muted-foreground">
                    <Loader2 className="size-4 animate-spin" />
                    <span>Loading samples...</span>
                  </div>
                ) : samples.length === 0 ? (
                  <div className="flex h-full min-h-[260px] flex-col items-center justify-center gap-3 rounded-xl border border-dashed border-white/[0.1] bg-white/[0.015] p-6 text-center">
                    <div className="flex size-11 items-center justify-center rounded-full bg-primary/15 text-primary">
                      <Sparkles className="size-5" />
                    </div>
                    <div className="space-y-1">
                      <p className="text-sm font-semibold text-foreground">
                        No samples created for this song yet
                      </p>
                      <p className="max-w-sm text-xs text-muted-foreground">
                        Open it in Prepare Mode to separate the 3 stems, drag a region, and drop it directly into{" "}
                        <span className="font-mono font-semibold text-foreground">
                          {laneLabel} · {slotLabel}
                        </span>
                        .
                      </p>
                    </div>
                    <Button
                      size="sm"
                      disabled={Boolean(selectedRow.track_id?.startsWith("set_"))}
                      title={
                        selectedRow.track_id?.startsWith("set_")
                          ? "Imported Sample Set clips don't include full-song stems for Prepare Mode — open them in Sample Editor instead."
                          : undefined
                      }
                      className="gap-1.5 text-xs font-semibold"
                      onClick={() => {
                        if (selectedRow.track_id?.startsWith("set_")) {
                          onNotify?.(
                            "Imported Sample Set clips don't include full-song stems for Prepare Mode — open them in Sample Editor instead."
                          );
                          return;
                        }
                        onPrepareSongForSlot(selectedRow.file_path, target);
                        onClose();
                      }}
                    >
                      <Plus className="size-3.5" />
                      Prepare song &amp; add to {laneLabel} · {slotLabel}
                    </Button>
                  </div>
                ) : (
                  <div
                    ref={sampleGridRef}
                    className="grid grid-cols-1 gap-2.5 @[560px]:grid-cols-2 @[980px]:grid-cols-3"
                  >
                    {samples.map((sample, sampleIdx) => {
                      const activeStems = canonicalizeActiveStems(
                        sample.stem_type,
                        sample.active_stems
                      );
                      const primaryStem = activeStems[0] ?? (sample.stem_type as StemType);
                      const accent = resolveSampleAccentColor(primaryStem, sample.color);
                      const displayLabel = stripTrailingBarTag(sample.label);
                      const isAuditioning = cuePreviewLoopId === sample.id;
                      const isF1FocusedSample =
                        f1BrowseActive &&
                        browseStep === "samples" &&
                        sampleIdx === selectedSampleIdx;
                      const isKeyboardFocusedSample =
                        !f1BrowseActive &&
                        keyboardPane === "samples" &&
                        sampleIdx === selectedSampleIdx;
                      const isOneShot = sample.play_mode === "one_shot";
                      const hasFreeBounds =
                        typeof sample.start_sec === "number" &&
                        Number.isFinite(sample.start_sec) &&
                        typeof sample.end_sec === "number" &&
                        Number.isFinite(sample.end_sec) &&
                        sample.end_sec > sample.start_sec;
                      const sampleBpm = sample.bpm ?? sample.track_bpm;
                      const sampleKey = sample.camelot_key ?? sample.track_camelot;
                      const tempoWarp = computeSlotTempoWarp(
                        sampleBpm,
                        masterBpm,
                        sample.warp_enabled !== false && !hasFreeBounds
                      );
                      const hasPitched =
                        activeStems.some((s) => s !== "drums") && sample.key_sync !== false;
                      const semiDiff =
                        hasPitched && sampleKey && targetKey
                          ? isCamelotAdjacent(sampleKey, targetKey)
                            ? 0
                            : camelotSemitoneDistance(sampleKey, targetKey)
                          : 0;
                      const isAssigning = assigningId === sample.id;
                      const beatCount =
                        sample.end_beat > sample.start_beat
                          ? sample.end_beat - sample.start_beat
                          : Math.max(1, sample.bar_count) * 4;
                      const lengthPillText = hasFreeBounds
                        ? `${(sample.end_sec! - sample.start_sec!).toFixed(1)}s`
                        : formatBarsShort(beatCount, sample.bar_count);
                      const vis = sampleVisualById.get(sample.id);
                      const baseCardStyle: React.CSSProperties = isAuditioning
                        ? {
                            backgroundImage: `linear-gradient(180deg, color-mix(in srgb, ${accent.color} 26%, #1c2435) 0%, color-mix(in srgb, ${accent.color} 16%, #131926) 100%)`,
                            borderColor: `color-mix(in srgb, ${accent.color} 58%, rgba(255, 255, 255, 0.16))`,
                            boxShadow: `inset 0 1px 0 color-mix(in srgb, ${accent.color} 35%, rgba(255, 255, 255, 0.14)), 0 0 18px -5px color-mix(in srgb, ${accent.color} 55%, transparent), 0 4px 12px -3px rgba(0, 0, 0, 0.65)`,
                          }
                        : sample.color
                          ? {
                              backgroundImage: `linear-gradient(180deg, color-mix(in srgb, ${accent.color} 13%, #212838) 0%, color-mix(in srgb, ${accent.color} 7%, #171c28) 100%)`,
                              borderColor: `color-mix(in srgb, ${accent.color} 40%, rgba(255, 255, 255, 0.12))`,
                              boxShadow:
                                "inset 0 1px 0 rgba(255, 255, 255, 0.12), 0 4px 12px -3px rgba(0, 0, 0, 0.6)",
                            }
                          : {};
                      const cardStyle: React.CSSProperties = isKeyboardFocusedSample
                        ? {
                            ...baseCardStyle,
                            borderColor: "#34d399",
                            boxShadow:
                              "0 0 0 2px rgba(52, 211, 153, 0.85), 0 0 22px -3px rgba(52, 211, 153, 0.55)",
                          }
                        : baseCardStyle;

                      return (
                        <div
                          key={sample.id}
                          ref={(el) => {
                            if (el) {
                              sampleItemRefs.current.set(sample.id, el);
                            } else {
                              sampleItemRefs.current.delete(sample.id);
                            }
                          }}
                          role="button"
                          tabIndex={0}
                          onClick={() => void handleSelectSample(sample)}
                          onContextMenu={(e) => {
                            e.preventDefault();
                            e.stopPropagation();
                            setSongContextMenu(null);
                            setSampleContextMenu({
                              sample,
                              clientX: e.clientX,
                              clientY: e.clientY,
                            });
                          }}
                          onKeyDown={(e) => {
                            if (e.key === "Enter" || e.key === " ") {
                              e.preventDefault();
                              void handleSelectSample(sample);
                            }
                          }}
                          style={cardStyle}
                          className={cn(
                            "group/card @container relative flex cursor-pointer flex-col gap-2 overflow-hidden rounded-[12px] border px-2.5 py-2.5 select-none outline-none transition-all focus-visible:ring-1 focus-visible:ring-ring",
                            !isAuditioning &&
                              !sample.color &&
                              "border-white/[0.12] bg-[linear-gradient(180deg,#212838_0%,#171c28_100%)] shadow-[inset_0_1px_0_rgba(255,255,255,0.12),0_4px_12px_-3px_rgba(0,0,0,0.6)] hover:border-white/[0.24] hover:bg-[linear-gradient(180deg,#262f42_0%,#1b2130_100%)]",
                            isF1FocusedSample &&
                              "!border-sky-400 ring-2 ring-sky-400/75 shadow-[0_0_22px_-3px_rgba(56,189,248,0.6)]",
                            isKeyboardFocusedSample &&
                              "z-10 !border-emerald-400 ring-2 ring-emerald-400/80 shadow-[0_0_22px_-3px_rgba(52,211,153,0.55)]"
                          )}
                        >
                          {/* Row 1: Cover Art / Stem Glyph, Sample Title + Lyrics/Song Subtitle, Length/1-Shot Pill, Cue & Load */}
                          <div className="flex shrink-0 items-center gap-2">
                            <PickerCardCoverArt
                              artworkKey={selectedRow.artwork_key}
                              title={selectedRow.title}
                              stem={primaryStem}
                              accentColor={accent.color}
                            />
                            <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                              <div className="truncate text-[13px] font-bold leading-[1.15] tracking-[-0.01em] text-[#f8fafc]">
                                {displayLabel}
                              </div>
                              <div
                                className={cn(
                                  "truncate text-[10.5px] leading-[1.2]",
                                  sample.lyrics_text
                                    ? "italic text-[#a7b4c9]"
                                    : "text-[#8e9db5]"
                                )}
                              >
                                {sample.lyrics_text
                                  ? `“${sample.lyrics_text}”`
                                  : selectedRow.title}
                              </div>
                            </div>

                            <div className="flex shrink-0 items-center gap-1.5">
                              {/* Bar / One-Shot Pill matching SampleBank */}
                              {isOneShot ? (
                                <span
                                  className={cn(
                                    "inline-flex h-6 shrink-0 items-center gap-1 rounded-full font-mono text-[9.5px] font-extrabold tracking-[0.05em] uppercase leading-none select-none px-2",
                                    isAuditioning
                                      ? "border border-amber-400/65 bg-amber-500/20 text-amber-200"
                                      : "bg-[rgba(8,12,20,0.84)] text-amber-300 shadow-[inset_0_1px_3px_rgba(0,0,0,0.75),0_0_0_1px_rgba(251,191,36,0.36)]"
                                  )}
                                >
                                  <Zap className="size-2.5 shrink-0" />
                                  1-SHOT
                                </span>
                              ) : (
                                <span className="inline-flex h-6 shrink-0 items-center rounded-full bg-[rgba(8,12,20,0.84)] px-2 font-mono text-[10.5px] font-bold leading-none text-[#e2e8f0] shadow-[inset_0_1px_3px_rgba(0,0,0,0.75),0_0_0_1px_rgba(255,255,255,0.12)]">
                                  {lengthPillText}
                                </span>
                              )}

                              {/* Cue Audition Button */}
                              <button
                                type="button"
                                onClick={(e) => toggleAudition(e, sample)}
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

                          {/* Crisp Full-Width Horizontal Divider (matching SampleBank) */}
                          <div className="h-px w-full shrink-0 bg-white/[0.09]" />

                          {/* Row 2: Stem Chip / Multi-Stem Badges (Left) + BPM/Warp, Key & Load CTA (Right) */}
                          <div className="flex shrink-0 items-center justify-between gap-1.5 font-mono leading-none">
                            <div className="flex min-w-0 items-center gap-1">
                              {activeStems.length === 1 ? (
                                (() => {
                                  const stemMeta = STEM_META[activeStems[0]];
                                  return (
                                    <span
                                      className="inline-flex shrink-0 items-center rounded-[5px] border px-2 py-[3.5px] font-mono text-[10px] font-extrabold leading-none tracking-[0.06em] uppercase"
                                      style={{
                                        color: `color-mix(in srgb, ${stemMeta.color} 78%, #ffffff)`,
                                        backgroundColor: `color-mix(in srgb, ${stemMeta.color} 20%, rgba(10, 14, 24, 0.55))`,
                                        borderColor: `color-mix(in srgb, ${stemMeta.color} 28%, transparent)`,
                                      }}
                                    >
                                      {stemMeta.label}
                                    </span>
                                  );
                                })()
                              ) : (
                                <StemBadges stems={activeStems} mode="full" />
                              )}
                            </div>

                            <div className="flex shrink-0 items-center gap-1.5 text-[10.5px]">
                              {tempoWarp && (
                                <span
                                  className="inline-flex items-center gap-1 rounded-[5px] border border-white/[0.1] bg-black/30 px-1.5 py-[3px] font-mono text-[10px] text-zinc-200"
                                  title={
                                    hasFreeBounds
                                      ? `Original ${formatBpmCompact(tempoWarp.nativeBpm)} BPM (Free-bounds chop · native speed)`
                                      : tempoWarp.isWarped
                                        ? `${formatBpmCompact(tempoWarp.nativeBpm)} BPM → ${formatBpmCompact(tempoWarp.effectiveMasterBpm)} BPM (${tempoWarp.formattedDelta})`
                                        : `${formatBpmCompact(tempoWarp.nativeBpm)} BPM (Warp OFF)`
                                  }
                                >
                                  <span className="font-semibold">
                                    {formatBpmCompact(tempoWarp.nativeBpm)}
                                  </span>
                                  {tempoWarp.isWarped && Math.abs(tempoWarp.percentDelta) >= 0.05 && (
                                    <span
                                      className={cn(
                                        "text-[9.5px]",
                                        Math.abs(tempoWarp.percentDelta) > 8
                                          ? "text-amber-300"
                                          : "text-zinc-400"
                                      )}
                                    >
                                      {tempoWarp.formattedDelta}
                                    </span>
                                  )}
                                  {!tempoWarp.isWarped && !hasFreeBounds && (
                                    <span className="text-[9px] text-zinc-400">OFF</span>
                                  )}
                                </span>
                              )}

                              {sampleKey && (
                                <span className="inline-flex items-center gap-1 rounded-[5px] border border-white/[0.1] bg-black/30 px-1.5 py-[3px] font-mono text-[10px]">
                                  <span
                                    className="font-bold"
                                    style={{
                                      color:
                                        sample.key_sync === false
                                          ? undefined
                                          : CAMELOT_COLORS[sampleKey],
                                    }}
                                  >
                                    {sampleKey}
                                  </span>
                                  {hasPitched && semiDiff !== null && semiDiff !== 0 && (
                                    <span
                                      className={cn(
                                        "text-[9.5px] font-semibold",
                                        Math.abs(semiDiff) > 2
                                          ? "text-amber-300"
                                          : "text-sky-300"
                                      )}
                                    >
                                      {semiDiff > 0 ? `+${semiDiff}st` : `${semiDiff}st`}
                                    </span>
                                  )}
                                  {sample.key_sync === false && (
                                    <span className="text-[9px] text-zinc-400">OFF</span>
                                  )}
                                </span>
                              )}
                            </div>
                          </div>

                          {/* Row 3: Recessed Waveform Well (matching SampleBank) + Hover/F1 Load Badge */}
                          <div className="relative">
                            <SlotWaveform
                              peaks={vis?.peaks}
                              stemPeaks={vis?.stemPeaks}
                              activeStems={activeStems}
                              totalBeats={beatCount}
                              introBeats={vis?.introBeats ?? sample.intro_beats ?? 0}
                              outroBeats={vis?.outroBeats ?? sample.outro_beats ?? 0}
                              effectiveBpm={masterBpm}
                              playing={isAuditioning}
                              color={accent.color}
                              energyScore={sample.energy_score}
                              prepPlayheadMode={isAuditioning ? "loop" : null}
                              prepStartSec={vis?.startSec ?? 0}
                              prepEndSec={vis?.endSec ?? trackDurationSec}
                              prepLoopStartSec={vis?.loopStartSec}
                              prepLoopEndSec={vis?.loopEndSec}
                              prepOneShot={isOneShot}
                              className="h-[42px] shrink-0 rounded-[7px] border border-white/[0.08] bg-[rgba(7,10,17,0.88)] shadow-[inset_0_2px_5px_rgba(0,0,0,0.75)] ring-0"
                            />
                            <span
                              className={cn(
                                "pointer-events-none absolute right-1.5 bottom-1.5 inline-flex items-center gap-1 rounded-md px-2 py-0.5 font-mono text-[10px] font-bold shadow-md transition-opacity",
                                isAssigning
                                  ? "bg-primary text-primary-foreground opacity-100"
                                  : isF1FocusedSample
                                    ? "bg-sky-400 text-slate-950 opacity-100"
                                    : isKeyboardFocusedSample
                                      ? "bg-emerald-400 text-slate-950 opacity-100"
                                      : "bg-primary/90 text-primary-foreground opacity-0 group-hover/card:opacity-100"
                              )}
                            >
                              {isAssigning ? (
                                <Loader2 className="size-3 animate-spin" />
                              ) : (
                                <Check className="size-3" />
                              )}
                              {isAssigning
                                ? "Loading…"
                                : isF1FocusedSample
                                  ? "Push to Load"
                                  : isKeyboardFocusedSample
                                    ? "Enter · Load"
                                    : "Load"}
                            </span>
                          </div>
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>
            </>
          ) : (
            <div className="flex h-full items-center justify-center text-xs text-muted-foreground">
              Select a song to browse its samples
            </div>
          )}
        </div>
          </>
        )}
      </div>

      {f1BrowseActive ? (
        <div className="flex shrink-0 items-center justify-between gap-2 border-t border-sky-500/30 bg-sky-500/10 px-4 py-1.5 font-mono text-[10.5px] text-sky-200">
          <span className="font-bold tracking-wider uppercase text-sky-300">
            F1 Browse ·{" "}
            {source.kind === "midi"
              ? "MIDI Track"
              : browseStep === "songs"
                ? "Step 1: Song"
                : "Step 2: Sample"}
          </span>
          <span className="text-sky-200/85">
            {source.kind === "midi"
              ? "Turn Knob: Audition MIDI Track (Headphone Cue) · Push Knob: Load to Slot · Shift+Push: Back to Deck · Browse: Exit"
              : browseStep === "songs"
                ? "Turn Knob: Scroll Songs · Push Knob: Choose Sample · Shift+Push: Back to Deck · Browse: Exit"
                : "Turn Knob: Audition Sample (Headphone Cue) · Push Knob: Load Sample · Shift+Push: Back to Songs · Browse: Exit"}
          </span>
        </div>
      ) : (
        <div className="flex shrink-0 items-center justify-between gap-2 border-t border-white/[0.07] bg-[#101014] px-4 py-1 font-mono text-[10px] text-zinc-400">
          <span className="text-zinc-300">
            {keyboardPane === "sidebar"
              ? "Sidebar"
              : source.kind === "midi"
                ? "MIDI Tracks"
                : keyboardPane === "samples"
                  ? "Samples"
                  : "Songs"}
          </span>
          <span>
            {source.kind === "midi"
              ? keyboardPane === "sidebar"
                ? "↑↓ Source · → MIDI Tracks · Esc: Close"
                : "←↑↓→ Select MIDI Track · Space: Cue Preview · Enter: Load to Slot · ← Sidebar · Esc: Close"
              : keyboardPane === "samples"
                ? "←↑↓→ Select Sample · Space: Cue Preview · Enter: Load to Slot · ← Songs · Esc: Close"
                : keyboardPane === "sidebar"
                  ? "↑↓ Source · → Expand / Songs · ← Collapse · Esc: Close"
                  : "↑↓ Songs · → / Enter: Choose Sample · ← Sidebar · Esc: Close"}
          </span>
        </div>
      )}

      {/* Right-click Sample Card Context Menu */}
      <DropdownMenu
        open={Boolean(sampleContextMenu && sampleContextMenuAnchor)}
        onOpenChange={(nextOpen) => {
          if (!nextOpen) setSampleContextMenu(null);
        }}
      >
        {sampleContextMenu && sampleContextMenuAnchor && (
          <DropdownMenuContent
            anchor={sampleContextMenuAnchor}
            side="bottom"
            align="start"
            sideOffset={4}
            className="min-w-[216px]"
            onContextMenu={(e) => e.preventDefault()}
          >
            <div className="max-w-[220px] truncate px-2 py-1 font-mono text-[10px] font-semibold text-muted-foreground">
              {stripTrailingBarTag(sampleContextMenu.sample.label)}
            </div>
            <DropdownMenuItem
              onClick={() => {
                const s = sampleContextMenu.sample;
                setSampleContextMenu(null);
                void handleSelectSample(s);
              }}
            >
              <Plus className="size-3.5 text-sky-400" />
              <span>
                Load → {laneLabel} · {slotLabel}
              </span>
            </DropdownMenuItem>
            <DropdownMenuItem
              onClick={(e) => {
                const s = sampleContextMenu.sample;
                setSampleContextMenu(null);
                void toggleAudition(e, s);
              }}
            >
              {cuePreviewLoopId === sampleContextMenu.sample.id ? (
                <>
                  <Square className="size-3 fill-current text-sky-400" />
                  <span>Stop Cue Audition</span>
                </>
              ) : (
                <>
                  <Headphones className="size-3.5 text-zinc-300" />
                  <span>Audition in Headphones</span>
                </>
              )}
            </DropdownMenuItem>
            <DropdownMenuSeparator />
            <AddToSamplePackSubMenu
              target={{
                kind: "loop",
                loopId: sampleContextMenu.sample.id,
                trackId: sampleContextMenu.sample.track_id,
                label: stripTrailingBarTag(sampleContextMenu.sample.label),
              }}
              samplePacks={samplePacks}
              onRefreshLibrary={handleRefreshPacks}
              onNotify={onNotify}
              onAfterSelect={() => setSampleContextMenu(null)}
            />
          </DropdownMenuContent>
        )}
      </DropdownMenu>

      {/* Right-click Song Row Context Menu */}
      <DropdownMenu
        open={Boolean(songContextMenu && songContextMenuAnchor)}
        onOpenChange={(nextOpen) => {
          if (!nextOpen) setSongContextMenu(null);
        }}
      >
        {songContextMenu && songContextMenuAnchor && (
          <DropdownMenuContent
            anchor={songContextMenuAnchor}
            side="bottom"
            align="start"
            sideOffset={4}
            className="min-w-[216px]"
            onContextMenu={(e) => e.preventDefault()}
          >
            <div className="max-w-[220px] truncate px-2 py-1 font-mono text-[10px] font-semibold text-muted-foreground">
              {songContextMenu.row.title}
            </div>
            <DropdownMenuItem
              disabled={Boolean(songContextMenu.row.track_id?.startsWith("set_"))}
              title={
                songContextMenu.row.track_id?.startsWith("set_")
                  ? "Imported Sample Set clips don't include full-song stems for Prepare Mode — open them in Sample Editor instead."
                  : undefined
              }
              onClick={() => {
                const row = songContextMenu.row;
                setSongContextMenu(null);
                if (row.track_id?.startsWith("set_")) {
                  onNotify?.(
                    "Imported Sample Set clips don't include full-song stems for Prepare Mode — open them in Sample Editor instead."
                  );
                  return;
                }
                onPrepareSongForSlot(row.file_path, target);
                onClose();
              }}
            >
              <Wand2 className="size-3.5 text-primary" />
              <span>Open in Prepare Mode</span>
            </DropdownMenuItem>
            {songContextMenu.row.track_id && songContextMenu.row.analysis_status === "ready" && (
              <>
                <DropdownMenuSeparator />
                <AddToSamplePackSubMenu
                  target={{
                    kind: "track",
                    trackId: songContextMenu.row.track_id,
                    label: songContextMenu.row.title,
                  }}
                  samplePacks={samplePacks}
                  onRefreshLibrary={handleRefreshPacks}
                  onNotify={onNotify}
                  onAfterSelect={() => setSongContextMenu(null)}
                />
              </>
            )}
          </DropdownMenuContent>
        )}
      </DropdownMenu>
    </div>
  );
};
