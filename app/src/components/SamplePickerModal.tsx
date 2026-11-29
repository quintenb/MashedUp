import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  Check,
  FolderOpen,
  Headphones,
  Layers,
  Loader2,
  Music2,
  Plus,
  Search,
  Sparkles,
  Square,
  Wand2,
  Zap,
} from "lucide-react";
import { api, artworkUrl } from "@/api";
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
  planLoadSongSamplesByColor,
  type SongColorLoadPlan,
} from "@/lib/samplePlacement";
import { cn } from "@/lib/utils";
import { StemBadges } from "./StemBadges";
import {
  CAMELOT_COLORS,
  camelotSemitoneDistance,
  canonicalizeActiveStems,
  getBlockSlotNumber,
  isCamelotAdjacent,
  resolveSampleAccentColor,
  type BlockPageState,
  type FolderNodeDto,
  type LaneSnapshot,
  type LibraryRowDto,
  type LoopDto,
  type SlotPickerTarget,
  type VisibleLaneCount,
} from "@/types";

interface SamplePickerModalProps {
  target: SlotPickerTarget | null;
  lane: LaneSnapshot | null;
  lanes: LaneSnapshot[];
  visibleLaneCount: VisibleLaneCount;
  blockPages?: readonly BlockPageState[];
  masterBpm: number;
  masterCamelot: string;
  cuePreviewLoopId: string | null;
  onClose: () => void;
  onPickSample: (target: SlotPickerTarget, sample: LoopDto) => Promise<void>;
  onPickAllSamples: (songTitle: string, plan: SongColorLoadPlan) => Promise<void>;
  onPrepareSongForSlot: (filePath: string, target: SlotPickerTarget) => void;
}

type SongScope = "all" | "with_samples" | string; // string = folder path

const SongThumb: React.FC<{ artworkKey: string | null; title: string }> = React.memo(
  ({ artworkKey, title }) => {
    const [failed, setFailed] = useState(false);
    const src = !failed ? artworkUrl(artworkKey) : null;
    useEffect(() => {
      setFailed(false);
    }, [artworkKey]);

    if (!src) {
      return (
        <div className="flex size-8 shrink-0 items-center justify-center rounded bg-zinc-800/90 text-zinc-500 ring-1 ring-white/10">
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
        className="size-8 shrink-0 rounded bg-zinc-900 object-cover ring-1 ring-white/10"
      />
    );
  }
);

export const SamplePickerModal: React.FC<SamplePickerModalProps> = ({
  target,
  lane,
  lanes,
  visibleLaneCount,
  blockPages,
  masterBpm,
  masterCamelot,
  cuePreviewLoopId,
  onClose,
  onPickSample,
  onPickAllSamples,
  onPrepareSongForSlot,
}) => {
  const open = target !== null;
  const [folders, setFolders] = useState<FolderNodeDto[]>([]);
  const [scope, setScope] = useState<SongScope>("all");
  const [rows, setRows] = useState<LibraryRowDto[]>([]);
  const [loadingRows, setLoadingRows] = useState(false);
  const [search, setSearch] = useState("");
  const [selectedRow, setSelectedRow] = useState<LibraryRowDto | null>(null);
  const [samples, setSamples] = useState<LoopDto[]>([]);
  const [loadingSamples, setLoadingSamples] = useState(false);
  const [assigningId, setAssigningId] = useState<string | null>(null);
  const [loadingAll, setLoadingAll] = useState(false);
  const wasOpenRef = useRef(open);
  const didAuditionRef = useRef(false);

  // Load library folders & songs when modal opens or scope changes
  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    api
      .listLibraryFolders()
      .then((list) => {
        if (!cancelled) setFolders(list);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    setLoadingRows(true);
    const load = async () => {
      try {
        let fetched: LibraryRowDto[];
        if (scope === "all" || scope === "with_samples") {
          fetched = await api.listLibraryRows();
          // Also include songs from root library folders if listLibraryRows only has DB tracks
          const rootFolders = await api.listLibraryFolders().catch(() => [] as FolderNodeDto[]);
          if (rootFolders.length > 0 && scope === "all") {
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
          if (scope === "with_samples") {
            fetched = fetched.filter((r) => r.loop_count > 0);
          }
        } else {
          fetched = await api.scanFolderTracks(scope, true);
        }
        // Sort songs with samples first, then alphabetically
        fetched.sort((a, b) => {
          const aHas = a.loop_count > 0 ? 0 : 1;
          const bHas = b.loop_count > 0 ? 0 : 1;
          if (aHas !== bHas) return aHas - bHas;
          return a.title.localeCompare(b.title, undefined, { sensitivity: "base" });
        });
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
  }, [open, scope]);

  // Load samples whenever the selected song changes
  useEffect(() => {
    if (!open || !selectedRow) {
      setSamples([]);
      return;
    }
    if (!selectedRow.track_id) {
      setSamples([]);
      setLoadingSamples(false);
      return;
    }
    let cancelled = false;
    setLoadingSamples(true);
    api
      .getTrackDetail(selectedRow.track_id)
      .then((detail) => {
        if (!cancelled) {
          const visible = detail.loops.filter((l) => !l.is_hidden);
          visible.sort((a, b) => {
            const aSlot = typeof a.prep_slot === "number" ? a.prep_slot : Number.MAX_SAFE_INTEGER;
            const bSlot = typeof b.prep_slot === "number" ? b.prep_slot : Number.MAX_SAFE_INTEGER;
            if (aSlot !== bSlot) return aSlot - bSlot;
            return a.slot_order - b.slot_order;
          });
          setSamples(visible);
        }
      })
      .catch(() => {
        if (!cancelled) setSamples([]);
      })
      .finally(() => {
        if (!cancelled) setLoadingSamples(false);
      });
    return () => {
      cancelled = true;
    };
  }, [open, selectedRow]);

  // Stop cue preview only when closing a modal session that started an audition
  // (never interfere with cue previews started in PrepEditorView or LibraryView while this modal is closed!)
  useEffect(() => {
    const wasOpen = wasOpenRef.current;
    wasOpenRef.current = open;
    if (wasOpen && !open && didAuditionRef.current) {
      didAuditionRef.current = false;
      api.stopCuePreview().catch(() => {});
    }
  }, [open]);

  const filteredRows = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return rows;
    return rows.filter((r) => {
      if (r.title.toLowerCase().includes(q)) return true;
      if (r.artist && r.artist.toLowerCase().includes(q)) return true;
      if (r.camelot_key && r.camelot_key.toLowerCase().includes(q)) return true;
      if (r.bpm && String(Math.round(r.bpm)).includes(q)) return true;
      return false;
    });
  }, [rows, search]);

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
        loadAllPlan.skipped > 0 ? ` (${loadAllPlan.skipped} skipped — bank full)` : ""
      }`;
    }
    const laneList = loadAllPlan.lanesUsed.map((l) => l + 1).join(", ");
    return `Load ${count} ${sampleWord} grouped by color into Lanes ${laneList}${
      loadAllPlan.expandToLaneCount ? ` (expands to ${loadAllPlan.expandToLaneCount} lanes)` : ""
    }${loadAllPlan.skipped > 0 ? ` (${loadAllPlan.skipped} skipped — bank full)` : ""}`;
  }, [loadAllPlan]);

  const handleSelectSample = async (sample: LoopDto) => {
    if (!target || assigningId || loadingAll) return;
    setAssigningId(sample.id);
    try {
      if (didAuditionRef.current || cuePreviewLoopId) {
        didAuditionRef.current = false;
        await api.stopCuePreview().catch(() => {});
      }
      await onPickSample(target, sample);
      onClose();
    } finally {
      setAssigningId(null);
    }
  };

  const handleLoadAllSamples = async () => {
    if (!target || !selectedRow || !loadAllPlan || loadAllPlan.placements.length === 0) return;
    if (assigningId || loadingAll) return;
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
      didAuditionRef.current = false;
      api.stopCuePreview().catch(() => {});
    } else {
      didAuditionRef.current = true;
      api.startCuePreview(sample.id, false, true).catch(() => {
        didAuditionRef.current = false;
      });
    }
  };

  const laneLabel = target
    ? lane?.label?.trim()
      ? `Lane ${target.lane + 1} (${lane.label.trim()})`
      : `Lane ${target.lane + 1}`
    : "";
  const slotLabel = target ? `Slot #${getBlockSlotNumber(target.lane, target.slot)}` : "";
  const targetKey = masterCamelot || null;
  const targetBpm = masterBpm || null;

  return (
    <Dialog
      open={open}
      onOpenChange={(nextOpen) => {
        if (!nextOpen) onClose();
      }}
    >
      <DialogContent className="flex h-[min(82vh,680px)] max-w-[920px] flex-col gap-0 overflow-hidden border-border/80 bg-[#121318] p-0 sm:max-w-[920px]">
        {/* Header */}
        <DialogHeader className="shrink-0 border-b border-border/70 bg-background/50 px-4 py-3">
          <div className="flex flex-wrap items-center justify-between gap-2 pr-6">
            <div className="flex items-center gap-2">
              <span className="inline-flex h-6 items-center rounded bg-primary/20 px-2 font-mono text-xs font-bold text-primary ring-1 ring-primary/40">
                {laneLabel} · {slotLabel}
              </span>
              <DialogTitle className="text-sm font-semibold">Pick Sample from Library</DialogTitle>
            </div>
            {targetBpm && targetKey && (
              <div className="flex items-center gap-1.5 rounded-md border border-border/70 bg-background/70 px-2 py-0.5 font-mono text-[11px]">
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
          </div>
          <DialogDescription className="text-xs text-muted-foreground">
            Select a song on the left to browse its samples, audition in Cue, or prepare new samples on the fly.
          </DialogDescription>
        </DialogHeader>

        {/* Two-Pane Songs -> Samples Body */}
        <div className="grid min-h-0 flex-1 grid-cols-[minmax(280px,1.05fr)_minmax(320px,1.25fr)] divide-x divide-border/70">
          {/* LEFT PANE: SONGS */}
          <div className="flex min-h-0 flex-col bg-background/20">
            <div className="shrink-0 space-y-2 border-b border-border/60 p-2.5">
              <div className="relative">
                <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground" />
                <Input
                  value={search}
                  onChange={(e) => setSearch(e.target.value)}
                  placeholder="Search songs by title, artist, BPM, key..."
                  className="h-8 bg-background/80 pl-8 text-xs"
                  autoFocus
                />
              </div>
              <div className="flex flex-wrap items-center gap-1">
                <button
                  type="button"
                  onClick={() => setScope("all")}
                  className={cn(
                    "rounded px-2 py-0.5 text-[10.5px] font-medium transition-colors",
                    scope === "all"
                      ? "bg-primary/20 text-primary ring-1 ring-primary/40"
                      : "bg-white/[0.04] text-muted-foreground hover:bg-white/[0.08] hover:text-foreground"
                  )}
                >
                  All Songs
                </button>
                <button
                  type="button"
                  onClick={() => setScope("with_samples")}
                  className={cn(
                    "rounded px-2 py-0.5 text-[10.5px] font-medium transition-colors",
                    scope === "with_samples"
                      ? "bg-emerald-500/20 text-emerald-300 ring-1 ring-emerald-500/40"
                      : "bg-white/[0.04] text-muted-foreground hover:bg-white/[0.08] hover:text-foreground"
                  )}
                >
                  With Samples
                </button>
                {folders.map((f) => (
                  <button
                    key={f.path}
                    type="button"
                    onClick={() => setScope(f.path)}
                    className={cn(
                      "inline-flex max-w-[130px] items-center gap-1 truncate rounded px-2 py-0.5 text-[10.5px] font-medium transition-colors",
                      scope === f.path
                        ? "bg-sky-500/20 text-sky-300 ring-1 ring-sky-500/40"
                        : "bg-white/[0.04] text-muted-foreground hover:bg-white/[0.08] hover:text-foreground"
                    )}
                    title={f.path}
                  >
                    <FolderOpen className="size-2.5 shrink-0" />
                    <span className="truncate">{f.name}</span>
                  </button>
                ))}
              </div>
            </div>

            <div className="min-h-0 flex-1 overflow-y-auto p-1.5">
              {loadingRows ? (
                <div className="flex h-36 items-center justify-center gap-2 text-xs text-muted-foreground">
                  <Loader2 className="size-4 animate-spin" />
                  <span>Loading library...</span>
                </div>
              ) : filteredRows.length === 0 ? (
                <div className="flex h-36 flex-col items-center justify-center gap-1 text-center text-xs text-muted-foreground">
                  <Music2 className="size-5 opacity-40" />
                  <span>No matching songs found</span>
                </div>
              ) : (
                <div className="space-y-0.5">
                  {filteredRows.map((row) => {
                    const isSelected = selectedRow?.file_path === row.file_path;
                    const camColor = row.camelot_key ? CAMELOT_COLORS[row.camelot_key] : undefined;
                    return (
                      <button
                        key={row.file_path}
                        type="button"
                        onClick={() => setSelectedRow(row)}
                        className={cn(
                          "flex w-full items-center gap-2.5 rounded-md border px-2 py-1.5 text-left transition-colors",
                          isSelected
                            ? "border-primary/50 bg-primary/12 text-foreground"
                            : "border-transparent hover:bg-white/[0.04]"
                        )}
                      >
                        <SongThumb artworkKey={row.artwork_key} title={row.title} />
                        <div className="min-w-0 flex-1">
                          <div className="truncate text-xs font-medium text-foreground">
                            {row.title}
                          </div>
                          <div className="flex items-center gap-1.5 truncate text-[10.5px] text-muted-foreground">
                            {row.artist && <span className="truncate">{row.artist}</span>}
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
                </div>
              )}
            </div>
          </div>

          {/* RIGHT PANE: SAMPLES FOR SELECTED SONG */}
          <div className="flex min-h-0 flex-col bg-[#0e0f14]">
            {selectedRow ? (
              <>
                <div className="flex shrink-0 items-center justify-between gap-2 border-b border-border/60 bg-background/30 px-3.5 py-2.5">
                  <div className="flex min-w-0 items-center gap-2.5">
                    <SongThumb artworkKey={selectedRow.artwork_key} title={selectedRow.title} />
                    <div className="min-w-0">
                      <div className="truncate text-xs font-semibold text-foreground">
                        {selectedRow.title}
                      </div>
                      <div className="flex items-center gap-1.5 font-mono text-[10.5px] text-muted-foreground">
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
                      </div>
                    </div>
                  </div>
                  {target && (
                    <div className="flex shrink-0 items-center gap-1.5">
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
                          className="h-7 shrink-0 gap-1 border-emerald-500/40 bg-emerald-500/15 px-2 text-[11px] font-semibold text-emerald-300 hover:bg-emerald-500/25"
                          onClick={() => void handleLoadAllSamples()}
                        >
                          {loadingAll ? (
                            <Loader2 className="size-3 animate-spin" />
                          ) : (
                            <Layers className="size-3" />
                          )}
                          Load All{samples.length > 1 ? ` (${samples.length})` : ""}
                        </Button>
                      )}
                      <Button
                        type="button"
                        size="xs"
                        variant="outline"
                        disabled={loadingAll}
                        className="h-7 shrink-0 gap-1 border-primary/40 bg-primary/10 px-2 text-[11px] font-semibold text-primary hover:bg-primary/20"
                        onClick={() => {
                          onPrepareSongForSlot(selectedRow.file_path, target);
                          onClose();
                        }}
                      >
                        <Wand2 className="size-3" />
                        Prepare New
                      </Button>
                    </div>
                  )}
                </div>

                <div className="min-h-0 flex-1 overflow-y-auto p-3">
                  {loadingSamples ? (
                    <div className="flex h-40 items-center justify-center gap-2 text-xs text-muted-foreground">
                      <Loader2 className="size-4 animate-spin" />
                      <span>Loading samples...</span>
                    </div>
                  ) : samples.length === 0 ? (
                    <div className="flex h-full min-h-[240px] flex-col items-center justify-center gap-3 rounded-lg border border-dashed border-border/70 bg-background/20 p-6 text-center">
                      <div className="flex size-10 items-center justify-center rounded-full bg-primary/15 text-primary">
                        <Sparkles className="size-5" />
                      </div>
                      <div className="space-y-1">
                        <p className="text-xs font-semibold text-foreground">
                          No samples created for this song yet
                        </p>
                        <p className="max-w-xs text-[11px] text-muted-foreground">
                          Open it in Prepare Mode to quickly separate the 4 stems, drag a timeframe, and drop it right into{" "}
                          <span className="font-mono font-semibold text-foreground">
                            {laneLabel} · {slotLabel}
                          </span>
                          .
                        </p>
                      </div>
                      {target && (
                        <Button
                          size="sm"
                          className="gap-1.5 text-xs font-semibold"
                          onClick={() => {
                            onPrepareSongForSlot(selectedRow.file_path, target);
                            onClose();
                          }}
                        >
                          <Plus className="size-3.5" />
                          Prepare song &amp; add to {laneLabel} · {slotLabel}
                        </Button>
                      )}
                    </div>
                  ) : (
                    <div className="space-y-1.5">
                      {samples.map((sample) => {
                        const activeStems = canonicalizeActiveStems(
                          sample.stem_type,
                          sample.active_stems
                        );
                        const accent = resolveSampleAccentColor(
                          activeStems[0] ?? sample.stem_type,
                          sample.color
                        );
                        const isAuditioning = cuePreviewLoopId === sample.id;
                        const isOneShot = sample.play_mode === "one_shot";
                        const sampleBpm = sample.bpm ?? sample.track_bpm;
                        const sampleKey = sample.camelot_key ?? sample.track_camelot;
                        const hasPitched =
                          activeStems.some((s) => s !== "drums") && sample.key_sync !== false;
                        const semiDiff =
                          hasPitched && sampleKey && targetKey
                            ? isCamelotAdjacent(sampleKey, targetKey)
                              ? 0
                              : camelotSemitoneDistance(sampleKey, targetKey)
                            : 0;
                        const isAssigning = assigningId === sample.id;

                        return (
                          <div
                            key={sample.id}
                            role="button"
                            tabIndex={0}
                            onClick={() => handleSelectSample(sample)}
                            onKeyDown={(e) => {
                              if (e.key === "Enter" || e.key === " ") {
                                e.preventDefault();
                                void handleSelectSample(sample);
                              }
                            }}
                            className={cn(
                              "group flex cursor-pointer items-center gap-2.5 rounded-lg border px-2.5 py-2 transition-all hover:bg-white/[0.06]",
                              isAuditioning
                                ? "border-sky-400/70 bg-sky-500/10"
                                : "border-border/70 bg-background/45"
                            )}
                          >
                            {/* Stem Color Accent Bar */}
                            <div
                              className="h-9 w-1 shrink-0 rounded-full"
                              style={{ backgroundColor: accent.color }}
                            />

                            {/* Cue Audition Button */}
                            <Button
                              type="button"
                              size="icon-xs"
                              variant={isAuditioning ? "default" : "outline"}
                              className={cn(
                                "size-7 shrink-0",
                                isAuditioning && "bg-sky-500 text-slate-950 hover:bg-sky-400"
                              )}
                              onClick={(e) => toggleAudition(e, sample)}
                              title={isAuditioning ? "Stop Cue Audition" : "Audition in Headphone Cue"}
                            >
                              {isAuditioning ? (
                                <Square className="size-3 fill-current" />
                              ) : (
                                <Headphones className="size-3.5" />
                              )}
                            </Button>

                            {/* Sample Info */}
                            <div className="min-w-0 flex-1">
                              <div className="flex items-center gap-1.5">
                                <StemBadges stems={activeStems} mode="full" />
                                <span className="truncate text-xs font-semibold text-foreground">
                                  {sample.label}
                                </span>
                                {isOneShot && (
                                  <span className="inline-flex shrink-0 items-center gap-0.5 rounded border border-amber-500/40 bg-amber-500/15 px-1 py-0.5 font-mono text-[9px] font-bold leading-none text-amber-300">
                                    <Zap className="size-2.5" />
                                    1-SHOT
                                  </span>
                                )}
                              </div>
                              <div className="mt-0.5 flex flex-wrap items-center gap-1.5 font-mono text-[10px] text-muted-foreground">
                                <span>
                                  {sample.start_sec != null && sample.end_sec != null
                                    ? `${(sample.end_sec - sample.start_sec).toFixed(1)}s`
                                    : `${sample.bar_count}b`}
                                </span>
                                {sampleBpm && <span>· {sampleBpm.toFixed(1)} BPM</span>}
                                {sampleKey && (
                                  <span
                                    className="font-bold"
                                    style={{ color: CAMELOT_COLORS[sampleKey] }}
                                  >
                                    · {sampleKey}
                                  </span>
                                )}
                                {hasPitched && semiDiff !== null && semiDiff !== 0 && (
                                  <span
                                    className={cn(
                                      "rounded px-1 text-[9.5px] font-semibold",
                                      Math.abs(semiDiff) > 2
                                        ? "bg-amber-500/15 text-amber-300"
                                        : "bg-sky-500/15 text-sky-300"
                                    )}
                                  >
                                    {semiDiff > 0 ? `+${semiDiff}st` : `${semiDiff}st`}
                                  </span>
                                )}
                                {sample.key_sync === false && (
                                  <span className="rounded bg-zinc-800 px-1 text-[9.5px] text-zinc-400">
                                    KEY OFF
                                  </span>
                                )}
                                {sample.lyrics_text && (
                                  <span className="truncate font-sans text-[10.5px] italic text-muted-foreground/80">
                                    “{sample.lyrics_text}”
                                  </span>
                                )}
                              </div>
                            </div>

                            {/* Load Button */}
                            <Button
                              type="button"
                              size="xs"
                              variant="secondary"
                              disabled={isAssigning || loadingAll || assigningId !== null}
                              className="h-7 shrink-0 gap-1 px-2 text-[11px] font-semibold opacity-85 group-hover:opacity-100"
                              onClick={(e) => {
                                e.stopPropagation();
                                void handleSelectSample(sample);
                              }}
                            >
                              {isAssigning ? (
                                <Loader2 className="size-3 animate-spin" />
                              ) : (
                                <Check className="size-3" />
                              )}
                              Load
                            </Button>
                          </div>
                        );
                      })}
                    </div>
                  )}
                </div>
              </>
            ) : (
              <div className="flex h-full items-center justify-center text-xs text-muted-foreground">
                Select a song on the left
              </div>
            )}
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );
};
