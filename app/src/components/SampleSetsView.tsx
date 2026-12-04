import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Check,
  Cloud,
  CloudOff,
  Copy,
  Disc3,
  Download,
  Globe,
  Headphones,
  Layers,
  Link2,
  Loader2,
  Music2,
  Pencil,
  Radio,
  RefreshCw,
  RotateCcw,
  Search,
  Share2,
  Sliders,
  Square,
  Trash2,
  Wand2,
  X,
} from "lucide-react";
import { toast } from "sonner";
import { api, artworkUrl, isTauri } from "@/api";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
} from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import {
  countSetOccupiedLanes,
  countSetSamples,
  getSetLanesSignature,
} from "@/lib/sets";
import { cn } from "@/lib/utils";
import { AddToSamplePackSubMenu } from "./AddToSamplePackMenu";
import {
  ImportSampleSetDialog,
  ShareSampleSetDialog,
  formatBytesCompact,
} from "./SampleSetShareDialogs";
import {
  CAMELOT_COLORS,
  SLOTS_PER_PAGE,
  STEM_META,
  canonicalizeActiveStems,
  formatActiveStemsShort,
  getBlockSlotNumber,
  isMultiStemSelection,
  normalizeStemType,
  resolveSampleAccentColor,
  type HubSetDetailDto,
  type HubSetSummary,
  type LoopDto,
  type MashupSetDto,
  type MashupSetSampleDto,
  type SamplePackDto,
  type TrackDto,
} from "@/types";

interface SampleSetsViewProps {
  sets: MashupSetDto[];
  tracks: TrackDto[];
  samplePacks?: SamplePackDto[];
  activeSetId: string | null;
  cuePreviewLoopId: string | null;
  onActiveSetChange?: (id: string | null) => void;
  onSetsChanged?: () => void;
  onRefreshLibrary?: () => void;
  onEditSample?: (loopId: string, trackId: string) => void;
  onOpenPrep: (trackId: string) => void;
  onSwitchToLive?: () => void;
  onNotify: (msg: string) => void;
  dockControls?: React.ReactNode;
}

function formatDateShort(iso: string | null | undefined): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  const dd = String(d.getDate()).padStart(2, "0");
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const yyyy = d.getFullYear();
  return `${dd}/${mm}/${yyyy}`;
}

function formatBpmCompact(bpm: number | null | undefined): string {
  if (bpm == null || !Number.isFinite(bpm) || bpm <= 0) return "—";
  const rounded = Math.round(bpm * 10) / 10;
  return Number.isInteger(rounded) ? String(rounded) : rounded.toFixed(1);
}

function formatBarsShort(startBeat: number, endBeat: number, fallbackBars: number): string {
  const beats = endBeat > startBeat ? endBeat - startBeat : Math.max(1, fallbackBars) * 4;
  const bars = Number((beats / 4).toFixed(2));
  return `${bars}b`;
}

const SetSampleArtwork: React.FC<{
  artworkKey: string | null;
  title: string;
}> = React.memo(({ artworkKey, title }) => {
  const [failed, setFailed] = useState(false);
  const src = !failed ? artworkUrl(artworkKey) : null;

  useEffect(() => {
    setFailed(false);
  }, [artworkKey]);

  if (!src) {
    return (
      <div className="flex size-8 shrink-0 items-center justify-center rounded-[3px] bg-gradient-to-br from-zinc-800 to-zinc-900 text-zinc-500 ring-1 ring-white/[0.08]">
        <Music2 className="size-3.5" />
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
      className="pointer-events-none size-8 shrink-0 rounded-[3px] bg-zinc-900 object-cover ring-1 ring-white/[0.08]"
    />
  );
});

export const SampleSetsView: React.FC<SampleSetsViewProps> = React.memo(
  ({
    sets,
    tracks,
    samplePacks = [],
    activeSetId,
    cuePreviewLoopId,
    onActiveSetChange,
    onSetsChanged,
    onRefreshLibrary,
    onEditSample,
    onOpenPrep,
    onSwitchToLive,
    onNotify,
    dockControls,
  }) => {
    const [tab, setTab] = useState<"mine" | "hub">("mine");
    const [selectedSetId, setSelectedSetId] = useState<string | null>(
      () => activeSetId ?? sets[0]?.id ?? null
    );
    const [setSearch, setSetSearch] = useState("");
    const [sampleSearch, setSampleSearch] = useState("");
    const [laneFilter, setLaneFilter] = useState<number | "all">("all");
    const [samples, setSamples] = useState<MashupSetSampleDto[]>([]);
    const [loadingSamples, setLoadingSamples] = useState(false);
    const [loadingSetId, setLoadingSetId] = useState<string | null>(null);

    // Online Sharing & Discover Hub state
    const [hubUrl, setHubUrl] = useState("");
    const [cloudConfigured, setCloudConfigured] = useState(false);
    const [hubSets, setHubSets] = useState<HubSetSummary[]>([]);
    const [hubLoading, setHubLoading] = useState(false);
    const [hubError, setHubError] = useState<string | null>(null);
    const [hubQuery, setHubQuery] = useState("");
    const [importUrlInput, setImportUrlInput] = useState("");
    const [shareTargetId, setShareTargetId] = useState<string | null>(null);
    const [importOpen, setImportOpen] = useState(false);
    const [importInitialDetail, setImportInitialDetail] = useState<HubSetDetailDto | null>(null);
    const [copiedLink, setCopiedLink] = useState<string | null>(null);
    const [hubBusyId, setHubBusyId] = useState<string | null>(null);

    const [renameTarget, setRenameTarget] = useState<MashupSetDto | null>(null);
    const [renameValue, setRenameValue] = useState("");
    const [deleteTarget, setDeleteTarget] = useState<MashupSetDto | null>(null);
    const [busyMutation, setBusyMutation] = useState(false);
    const [sampleContextMenu, setSampleContextMenu] = useState<{
      loop: LoopDto;
      clientX: number;
      clientY: number;
    } | null>(null);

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

    const reqIdRef = useRef(0);
    const hubReqIdRef = useRef(0);
    const pendingSelectIdRef = useRef<string | null>(null);

    const trackById = useMemo(
      () => new Map<string, TrackDto>(tracks.map((t) => [t.id, t])),
      [tracks]
    );

    const isSetClipOnlyTrack = useCallback(
      (trackId: string): boolean => {
        if (!trackId.startsWith("set_")) return false;
        const trk = trackById.get(trackId);
        return !trk?.stems_dir;
      },
      [trackById]
    );

    const trackArtworkById = useMemo(
      () => new Map<string, string | null>(tracks.map((t) => [t.id, t.artwork_key])),
      [tracks]
    );

    const setMetaById = useMemo(() => {
      const map = new Map<string, { sampleCount: number; laneCount: number }>();
      for (const s of sets) {
        map.set(s.id, {
          sampleCount: countSetSamples(s),
          laneCount: countSetOccupiedLanes(s),
        });
      }
      return map;
    }, [sets]);

    const filteredSets = useMemo(() => {
      const q = setSearch.trim().toLowerCase();
      if (!q) return sets;
      return sets.filter((s) => {
        const bpmStr = formatBpmCompact(s.master_bpm).toLowerCase();
        return (
          s.name.toLowerCase().includes(q) ||
          s.master_camelot.toLowerCase().includes(q) ||
          bpmStr.includes(q)
        );
      });
    }, [sets, setSearch]);

    // Keep selection valid as sets list changes
    useEffect(() => {
      if (pendingSelectIdRef.current) {
        if (sets.some((s) => s.id === pendingSelectIdRef.current)) {
          const targetId = pendingSelectIdRef.current;
          pendingSelectIdRef.current = null;
          if (selectedSetId !== targetId) {
            setSelectedSetId(targetId);
          }
          return;
        }
        if (selectedSetId === pendingSelectIdRef.current) {
          return;
        }
        pendingSelectIdRef.current = null;
      }
      if (sets.length === 0) {
        setSelectedSetId(null);
        return;
      }
      if (!selectedSetId || !sets.some((s) => s.id === selectedSetId)) {
        const fallback =
          (activeSetId && sets.some((s) => s.id === activeSetId) ? activeSetId : null) ??
          sets[0].id;
        setSelectedSetId(fallback);
      }
    }, [sets, selectedSetId, activeSetId]);

    const selectedSet = useMemo(
      () => sets.find((s) => s.id === selectedSetId) ?? null,
      [sets, selectedSetId]
    );

    const selectedSetSignature = useMemo(
      () => (selectedSet ? getSetLanesSignature(selectedSet.lanes_state) : ""),
      [selectedSet]
    );

    // Reset lane/sample filters when switching sets
    useEffect(() => {
      setLaneFilter("all");
      setSampleSearch("");
    }, [selectedSetId]);

    // Fetch resolved samples for the selected set
    useEffect(() => {
      if (!selectedSet) {
        setSamples([]);
        setLoadingSamples(false);
        return;
      }
      if (!isTauri()) {
        setSamples([]);
        return;
      }

      const reqId = ++reqIdRef.current;
      setLoadingSamples(true);
      api
        .getMashupSetSamples(selectedSet.id, selectedSet.master_camelot)
        .then((res) => {
          if (reqIdRef.current === reqId) {
            setSamples(res);
          }
        })
        .catch((e) => {
          if (reqIdRef.current === reqId) {
            setSamples([]);
            console.error("Failed to fetch set samples:", e);
          }
        })
        .finally(() => {
          if (reqIdRef.current === reqId) {
            setLoadingSamples(false);
          }
        });
    }, [selectedSet?.id, selectedSet?.master_camelot, selectedSetSignature, tracks]);

    const laneCounts = useMemo(() => {
      const counts = new Map<number, number>();
      for (const item of samples) {
        counts.set(item.lane, (counts.get(item.lane) ?? 0) + 1);
      }
      return Array.from(counts.entries()).sort((a, b) => a[0] - b[0]);
    }, [samples]);

    const displayedSamples = useMemo(() => {
      const q = sampleSearch.trim().toLowerCase();
      return samples.filter((entry) => {
        if (laneFilter !== "all" && entry.lane !== laneFilter) {
          return false;
        }
        if (!q) return true;
        const lp = entry.sample;
        if (!lp) {
          return entry.loop_id.toLowerCase().includes(q);
        }
        const effectiveKey = (lp.camelot_key ?? lp.track_camelot ?? "").toLowerCase();
        return (
          lp.label.toLowerCase().includes(q) ||
          lp.track_title.toLowerCase().includes(q) ||
          (lp.track_artist?.toLowerCase().includes(q) ?? false) ||
          (lp.lyrics_text?.toLowerCase().includes(q) ?? false) ||
          lp.stem_type.toLowerCase().includes(q) ||
          effectiveKey.includes(q)
        );
      });
    }, [samples, laneFilter, sampleSearch]);

    const handleLoadSet = useCallback(
      async (set: MashupSetDto) => {
        if (loadingSetId) return;
        setLoadingSetId(set.id);
        try {
          const loaded = await api.loadMashupSet(set.id);
          onActiveSetChange?.(loaded.id);
          const count = countSetSamples(loaded);
          const summary = `${loaded.master_bpm.toFixed(1)} BPM · ${loaded.master_camelot} · ${count} ${count === 1 ? "sample" : "samples"}`;
          toast.success(`Loaded "${loaded.name}"`, {
            description: summary,
            action: onSwitchToLive
              ? {
                  label: "Open Live",
                  onClick: onSwitchToLive,
                }
              : undefined,
          });
        } catch (e) {
          onNotify(`Load failed: ${String(e)}`);
        } finally {
          setLoadingSetId(null);
        }
      },
      [loadingSetId, onActiveSetChange, onSwitchToLive, onNotify]
    );

    const toggleCuePreview = useCallback(
      async (loopId: string) => {
        if (cuePreviewLoopId === loopId) {
          await api.stopCuePreview();
        } else {
          try {
            await api.startCuePreview(loopId);
          } catch (e) {
            onNotify(`Cue audition failed: ${String(e)}`);
          }
        }
      },
      [cuePreviewLoopId, onNotify]
    );

    const handleSubmitRename = async () => {
      if (!renameTarget || busyMutation) return;
      const trimmed = renameValue.trim();
      if (!trimmed || trimmed === renameTarget.name) {
        setRenameTarget(null);
        return;
      }
      setBusyMutation(true);
      try {
        const updated = await api.renameMashupSet(renameTarget.id, trimmed);
        setRenameTarget(null);
        onSetsChanged?.();
        onNotify(`Renamed set to "${updated.name}"`);
      } catch (e) {
        onNotify(`Rename failed: ${String(e)}`);
      } finally {
        setBusyMutation(false);
      }
    };

    const handleConfirmDelete = async () => {
      if (!deleteTarget || busyMutation) return;
      setBusyMutation(true);
      try {
        await api.deleteMashupSet(deleteTarget.id);
        if (activeSetId === deleteTarget.id) {
          onActiveSetChange?.(null);
        }
        const deletedName = deleteTarget.name;
        setDeleteTarget(null);
        onSetsChanged?.();
        onNotify(`Deleted set "${deletedName}"`);
      } catch (e) {
        onNotify(`Delete failed: ${String(e)}`);
      } finally {
        setBusyMutation(false);
      }
    };

    const selectedIsActive = selectedSet !== null && selectedSet.id === activeSetId;
    const selectedIsLoading = selectedSet !== null && loadingSetId === selectedSet.id;
    const selectedMeta = selectedSet ? setMetaById.get(selectedSet.id) : null;
    const selectedCamColor = selectedSet
      ? CAMELOT_COLORS[selectedSet.master_camelot.toUpperCase()] ?? "#d4d4d8"
      : undefined;

    const shareTarget = useMemo(
      () => (shareTargetId ? sets.find((s) => s.id === shareTargetId) ?? null : null),
      [sets, shareTargetId]
    );

    const installedByPublishedId = useMemo(() => {
      const map = new Map<string, MashupSetDto>();
      for (const s of sets) {
        if (s.published_set_id) {
          map.set(s.published_set_id, s);
        }
      }
      return map;
    }, [sets]);

    useEffect(() => {
      if (!isTauri()) return;
      api
        .getCloudStorageSettings()
        .then((s) => {
          setHubUrl(s.hub_url || "");
          setCloudConfigured(Boolean(s.configured));
        })
        .catch(() => {});
    }, []);

    const fetchHubSets = useCallback(async (q?: string) => {
      if (!isTauri()) return;
      const reqId = ++hubReqIdRef.current;
      setHubLoading(true);
      setHubError(null);
      try {
        const cfg = await api.getCloudStorageSettings();
        if (hubReqIdRef.current !== reqId) return;
        setHubUrl(cfg.hub_url || "");
        setCloudConfigured(Boolean(cfg.configured));
        if (!cfg.configured) {
          setHubSets([]);
          return;
        }
        const list = await api.listHubSampleSets(q ?? null);
        if (hubReqIdRef.current !== reqId) return;
        setHubSets(list);
      } catch (e) {
        if (hubReqIdRef.current !== reqId) return;
        setHubError(String(e));
      } finally {
        if (hubReqIdRef.current === reqId) {
          setHubLoading(false);
        }
      }
    }, []);

    useEffect(() => {
      if (tab !== "hub") return;
      const t = window.setTimeout(() => {
        void fetchHubSets(hubQuery);
      }, 180);
      return () => window.clearTimeout(t);
    }, [tab, hubQuery, fetchHubSets]);

    const handleCopyShareLink = async (url: string) => {
      try {
        await navigator.clipboard.writeText(url);
        setCopiedLink(url);
        window.setTimeout(() => setCopiedLink((p) => (p === url ? null : p)), 2000);
        onNotify("Copied Sample Set share link!");
      } catch {
        onNotify(url);
      }
    };

    const handleInspectHubSet = async (idOrUrl: string) => {
      const cleaned = idOrUrl.trim();
      if (!cleaned) return;
      setHubBusyId(cleaned);
      try {
        const detail = await api.fetchHubSampleSet(cleaned);
        setImportInitialDetail(detail);
        setImportOpen(true);
      } catch (e) {
        onNotify(`Set lookup failed: ${String(e)}`);
      } finally {
        setHubBusyId(null);
      }
    };

    const handleQuickImportHubSet = async (idOrUrl: string, loadImmediately: boolean) => {
      setHubBusyId(idOrUrl);
      try {
        const installed = await api.installHubSampleSet(idOrUrl);
        if (loadImmediately) {
          await api.loadMashupSet(installed.id);
          onActiveSetChange?.(installed.id);
        }
        onSetsChanged?.();
        onRefreshLibrary?.();
        pendingSelectIdRef.current = installed.id;
        setSelectedSetId(installed.id);
        setTab("mine");
        onNotify(
          loadImmediately
            ? `Imported & loaded "${installed.name}" (${installed.master_bpm.toFixed(1)} BPM · ${installed.master_camelot})`
            : `Imported Sample Set "${installed.name}"!`
        );
      } catch (e) {
        onNotify(`Import failed: ${String(e)}`);
      } finally {
        setHubBusyId(null);
      }
    };

    return (
      <div className="flex min-h-0 flex-1 flex-col">
        {/* Top Toolbar */}
        <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-white/[0.08] bg-[#101013] px-3 py-1.5">
          <div className="flex items-center rounded-md border border-white/[0.08] bg-[#18181d] p-0.5">
            <button
              type="button"
              onClick={() => setTab("mine")}
              className={cn(
                "flex h-6.5 items-center gap-1.5 rounded px-2.5 text-xs font-medium transition-colors",
                tab === "mine"
                  ? "bg-violet-600 text-white"
                  : "text-zinc-300 hover:text-white"
              )}
            >
              <Disc3 className="size-3.5" />
              My Sets
              <span className="rounded bg-black/25 px-1.5 font-mono text-[10px]">
                {sets.length}
              </span>
            </button>
            <button
              type="button"
              onClick={() => setTab("hub")}
              className={cn(
                "flex h-6.5 items-center gap-1.5 rounded px-2.5 text-xs font-medium transition-colors",
                tab === "hub"
                  ? "bg-emerald-600 text-white"
                  : "text-zinc-300 hover:text-white"
              )}
            >
              <Globe className="size-3.5" />
              Discover &amp; Import Sets
            </button>
          </div>

          {tab === "mine" && (
            <div className="relative min-w-[180px] max-w-[280px] flex-1">
              <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-zinc-500" />
              <input
                type="text"
                value={setSearch}
                onChange={(e) => setSetSearch(e.target.value)}
                placeholder="Filter sets by name, BPM, key..."
                className="h-7 w-full rounded-md border border-white/[0.09] bg-[#18181c] pr-7 pl-8 text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-[#3b82f6]/60 focus:outline-none"
              />
              {setSearch && (
                <button
                  type="button"
                  onClick={() => setSetSearch("")}
                  aria-label="Clear set filter"
                  className="absolute top-1/2 right-2 -translate-y-1/2 text-zinc-500 hover:text-zinc-200"
                >
                  <X className="size-3" />
                </button>
              )}
            </div>
          )}

          <div className="ml-auto flex items-center gap-1.5">
            <Button
              size="xs"
              variant="outline"
              onClick={() => {
                setImportInitialDetail(null);
                setImportOpen(true);
              }}
              className="h-7 gap-1.5 border-emerald-500/35 bg-emerald-500/10 text-xs text-emerald-200 hover:bg-emerald-500/20 hover:text-emerald-100"
            >
              <Link2 className="size-3.5" />
              Import from URL
            </Button>
            {dockControls}
          </div>
        </div>

        {/* Master-Detail Body or Discover Hub */}
        {tab === "hub" ? (
          <div className="flex min-h-0 flex-1 flex-col gap-2.5 overflow-hidden p-2">
            <div className="flex shrink-0 flex-wrap items-center gap-2 rounded-lg border border-white/[0.08] bg-[#111116] p-2.5">
              <div className="flex min-w-[260px] flex-1 items-center gap-1.5">
                <div className="relative flex-1">
                  <Link2 className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-emerald-400" />
                  <Input
                    value={importUrlInput}
                    onChange={(e) => setImportUrlInput(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && importUrlInput.trim()) {
                        void handleInspectHubSet(importUrlInput);
                      }
                    }}
                    placeholder={
                      hubUrl
                        ? `Paste share link (e.g. ${hubUrl}/set/... or manifest URL) or set ID...`
                        : "Paste a set manifest share URL or set ID..."
                    }
                    className="h-8 bg-[#0b0b0e] pl-8 text-xs"
                  />
                </div>
                <Button
                  size="xs"
                  disabled={!importUrlInput.trim() || hubBusyId !== null}
                  onClick={() => void handleInspectHubSet(importUrlInput)}
                  className="h-8 gap-1.5 px-3"
                >
                  {hubBusyId === importUrlInput.trim() ? (
                    <Loader2 className="size-3 animate-spin" />
                  ) : (
                    <Download className="size-3" />
                  )}
                  Inspect / Import
                </Button>
              </div>

              <div className="relative w-56">
                <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-zinc-500" />
                <Input
                  value={hubQuery}
                  onChange={(e) => setHubQuery(e.target.value)}
                  placeholder="Search your online sets..."
                  className="h-8 bg-[#0b0b0e] pl-8 text-xs"
                />
              </div>

              <Button
                size="icon-xs"
                variant="outline"
                onClick={() => void fetchHubSets(hubQuery)}
                disabled={hubLoading}
                className="size-8"
                title="Refresh Online Sets"
              >
                <RefreshCw className={cn("size-3.5", hubLoading && "animate-spin")} />
              </Button>
            </div>

            <div className="min-h-0 flex-1 overflow-y-auto rounded-lg border border-white/[0.08] bg-[#0b0b0e] p-3">
              {!cloudConfigured && !hubLoading ? (
                <div className="flex flex-col items-center justify-center gap-2.5 py-16 text-center">
                  <Globe className="size-9 text-emerald-400/70" />
                  <div className="text-xs font-semibold text-zinc-200">
                    Connect Your Own Vercel Blob Key
                  </div>
                  <div className="max-w-md text-[11px] leading-relaxed text-zinc-400">
                    Online Sample Sets use your own Vercel Blob store (no central server). Add your{" "}
                    <code className="rounded bg-white/[0.06] px-1 py-0.5 font-mono text-[10px] text-emerald-300">
                      BLOB_READ_WRITE_TOKEN
                    </code>{" "}
                    in <strong className="text-zinc-200">Settings → Cloud Storage</strong> to
                    publish and browse your cloud sets — or paste any direct share link above to
                    import a set.
                  </div>
                </div>
              ) : hubError ? (
                <div className="flex flex-col items-center justify-center gap-2 py-14 text-center">
                  <CloudOff className="size-8 text-red-400" />
                  <div className="text-xs font-medium text-red-300">
                    Could not reach Cloud Storage{hubUrl ? ` (${hubUrl})` : ""}
                  </div>
                  <div className="max-w-md font-mono text-[11px] text-zinc-500">{hubError}</div>
                  <Button size="xs" variant="outline" onClick={() => void fetchHubSets(hubQuery)}>
                    Retry
                  </Button>
                </div>
              ) : hubLoading && hubSets.length === 0 ? (
                <div className="flex items-center justify-center gap-2 py-16 text-xs text-zinc-400">
                  <Loader2 className="size-4 animate-spin text-emerald-400" />
                  Loading online sample sets...
                </div>
              ) : hubSets.length === 0 ? (
                <div className="flex flex-col items-center justify-center gap-2 py-16 text-center text-xs text-zinc-400">
                  <Globe className="size-9 text-zinc-700" />
                  <span>No online sample sets published in your store yet.</span>
                  <span className="text-[11px] text-zinc-500">
                    Select any set in My Sets and click Share Online to publish via your Vercel Blob
                    store.
                  </span>
                </div>
              ) : (
                <div className="grid grid-cols-[repeat(auto-fill,minmax(min(100%,310px),1fr))] gap-3.5">
                  {hubSets.map((hs) => {
                    const installedLocal = installedByPublishedId.get(hs.id);
                    const shareUrl =
                      (hubUrl ? `${hubUrl}/set/${hs.id}` : null) ??
                      hs.manifest_url ??
                      hs.id;
                    const camColor =
                      CAMELOT_COLORS[hs.master_camelot.toUpperCase()] ?? "#d4d4d8";
                    const isBusy = hubBusyId === hs.id;

                    return (
                      <div
                        key={hs.id}
                        className="flex flex-col gap-2.5 rounded-xl border border-white/[0.08] bg-[#121218] p-3.5 transition-colors hover:border-emerald-500/40"
                      >
                        <div className="flex items-start justify-between gap-2">
                          <div className="min-w-0 flex-1">
                            <div className="flex items-center gap-1.5">
                              <Sliders className="size-3.5 shrink-0 text-emerald-400" />
                              <span className="truncate text-sm font-bold text-white">
                                {hs.name}
                              </span>
                            </div>
                            <div className="text-[11px] text-zinc-400">by {hs.author}</div>
                          </div>
                          {installedLocal && (
                            <Badge
                              variant="outline"
                              className="h-5 shrink-0 border-emerald-500/40 bg-emerald-500/15 px-1.5 text-[10px] text-emerald-300"
                            >
                              Imported
                            </Badge>
                          )}
                        </div>

                        {hs.description && (
                          <p className="line-clamp-2 text-[11.5px] leading-snug text-zinc-400">
                            {hs.description}
                          </p>
                        )}

                        <div className="flex flex-wrap items-center gap-1.5 font-mono text-[10.5px]">
                          <span className="rounded bg-white/[0.06] px-1.5 py-0.5 text-zinc-100">
                            {Math.round(hs.master_bpm)} BPM
                          </span>
                          <span
                            className="rounded border border-white/10 bg-black/40 px-1.5 py-0.5 font-semibold"
                            style={{ color: camColor }}
                          >
                            {hs.master_camelot}
                          </span>
                          <span className="inline-flex items-center gap-1 rounded bg-white/[0.06] px-1.5 py-0.5 text-zinc-300">
                            <Layers className="size-3 text-emerald-400" />
                            {hs.sample_count} samples
                          </span>
                          <span className="rounded bg-white/[0.06] px-1.5 py-0.5 text-zinc-400">
                            {formatBytesCompact(hs.total_size_bytes)}
                          </span>
                        </div>

                        {hs.samples_preview.length > 0 && (
                          <div className="flex flex-wrap gap-1">
                            {hs.samples_preview.slice(0, 4).map((smp) => (
                              <span
                                key={smp.sample_key}
                                className="max-w-[130px] truncate rounded border border-white/[0.07] bg-black/35 px-1.5 py-0.5 text-[10px] text-zinc-300"
                              >
                                {smp.label}
                              </span>
                            ))}
                            {hs.samples_preview.length > 4 && (
                              <span className="rounded bg-white/[0.04] px-1.5 py-0.5 font-mono text-[10px] text-zinc-400">
                                +{hs.samples_preview.length - 4} more
                              </span>
                            )}
                          </div>
                        )}

                        <div className="mt-auto flex items-center gap-1.5 border-t border-white/[0.06] pt-2.5">
                          <Button
                            size="xs"
                            variant={installedLocal ? "secondary" : "default"}
                            disabled={hubBusyId !== null}
                            onClick={() => void handleQuickImportHubSet(hs.id, true)}
                            className="flex-1 gap-1.5"
                          >
                            {isBusy ? (
                              <Loader2 className="size-3 animate-spin" />
                            ) : (
                              <Download className="size-3" />
                            )}
                            {installedLocal ? "Re-import & Load" : "Import & Load"}
                          </Button>
                          <Button
                            size="xs"
                            variant="outline"
                            disabled={hubBusyId !== null}
                            onClick={() => void handleInspectHubSet(hs.id)}
                          >
                            Preview
                          </Button>
                          <Button
                            size="icon-xs"
                            variant="outline"
                            onClick={() => void handleCopyShareLink(shareUrl)}
                            title="Copy share link"
                          >
                            {copiedLink === shareUrl ? (
                              <Check className="size-3 text-emerald-400" />
                            ) : (
                              <Link2 className="size-3" />
                            )}
                          </Button>
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          </div>
        ) : (
        <div className="flex min-h-0 flex-1 gap-2.5 overflow-hidden p-2">
          {/* Left Panel: List of All Sets */}
          <aside className="flex w-[290px] shrink-0 flex-col overflow-hidden rounded-lg border border-white/[0.08] bg-[#111115]">
            <div className="flex items-center justify-between border-b border-white/[0.08] px-3 py-2">
              <span className="text-xs font-semibold text-zinc-200">My Sets</span>
              <span className="font-mono text-[11px] text-zinc-400">
                {filteredSets.length}
                {setSearch.trim() ? ` / ${sets.length}` : ""}
              </span>
            </div>

            <div className="min-h-0 flex-1 overflow-y-auto p-2">
              {sets.length === 0 ? (
                <div className="flex flex-col items-center gap-2 rounded-lg border border-dashed border-white/10 p-6 text-center">
                  <Disc3 className="size-8 text-zinc-600" />
                  <div className="text-xs font-medium text-zinc-300">No saved sets yet</div>
                  <p className="text-[11px] text-zinc-500">
                    Load samples into the Sample Bank in Live view and click Save in the Sets bar to
                    create your first set.
                  </p>
                  {onSwitchToLive && (
                    <Button
                      size="xs"
                      variant="outline"
                      onClick={onSwitchToLive}
                      className="mt-1 gap-1.5"
                    >
                      <Radio className="size-3" />
                      Go to Live
                    </Button>
                  )}
                </div>
              ) : filteredSets.length === 0 ? (
                <div className="py-10 text-center text-xs text-zinc-500">
                  No sets match &ldquo;{setSearch}&rdquo;
                </div>
              ) : (
                <div className="flex flex-col gap-1.5">
                  {filteredSets.map((set) => {
                    const isSelected = selectedSet?.id === set.id;
                    const isActive = set.id === activeSetId;
                    const isLoading = loadingSetId === set.id;
                    const meta = setMetaById.get(set.id) ?? { sampleCount: 0, laneCount: 0 };
                    const camColor =
                      CAMELOT_COLORS[set.master_camelot.toUpperCase()] ?? "#d4d4d8";
                    const updatedStr = formatDateShort(set.updated_at);

                    return (
                      <button
                        key={set.id}
                        type="button"
                        onClick={() => setSelectedSetId(set.id)}
                        onDoubleClick={() => void handleLoadSet(set)}
                        title="Click to inspect samples · Double-click to load set"
                        className={cn(
                          "group flex items-start gap-2.5 rounded-lg border p-2.5 text-left transition-colors",
                          isSelected
                            ? "border-violet-500/60 bg-violet-500/12"
                            : "border-white/[0.06] bg-[#16161b] hover:border-white/[0.14] hover:bg-[#1b1c22]"
                        )}
                      >
                        <div
                          className={cn(
                            "flex size-9 shrink-0 items-center justify-center rounded-md ring-1",
                            isActive
                              ? "bg-emerald-500/15 text-emerald-300 ring-emerald-500/35"
                              : isSelected
                                ? "bg-violet-500/20 text-violet-300 ring-violet-400/40"
                                : "bg-white/[0.04] text-zinc-400 ring-white/[0.08]"
                          )}
                        >
                          {isLoading ? (
                            <Loader2 className="size-4 animate-spin text-violet-300" />
                          ) : (
                            <Disc3 className="size-4" />
                          )}
                        </div>

                        <div className="min-w-0 flex-1">
                          <div className="flex items-center gap-1.5">
                            <span className="truncate text-xs font-semibold text-white">
                              {set.name}
                            </span>
                            {set.published_url && (
                              <span
                                title="Shared online with URL"
                                className="inline-block size-1.5 shrink-0 rounded-full bg-emerald-400"
                              />
                            )}
                            {isActive && (
                              <Badge
                                variant="outline"
                                className="h-4 shrink-0 border-emerald-500/40 bg-emerald-500/15 px-1.5 text-[9.5px] font-semibold text-emerald-300"
                              >
                                Active
                              </Badge>
                            )}
                          </div>

                          <div className="mt-1 flex flex-wrap items-center gap-x-1.5 gap-y-0.5 font-mono text-[10.5px] text-zinc-400">
                            <span className="text-zinc-200">
                              {formatBpmCompact(set.master_bpm)} BPM
                            </span>
                            <span className="text-zinc-600">·</span>
                            <span className="font-semibold" style={{ color: camColor }}>
                              {set.master_camelot}
                            </span>
                            <span className="text-zinc-600">·</span>
                            <span>
                              {meta.sampleCount} {meta.sampleCount === 1 ? "sample" : "samples"}
                            </span>
                          </div>

                          {updatedStr && (
                            <div className="mt-0.5 flex items-center gap-1.5 font-mono text-[10px] text-zinc-500">
                              <span>
                                {meta.laneCount} {meta.laneCount === 1 ? "lane" : "lanes"}
                              </span>
                              <span>·</span>
                              <span>{updatedStr}</span>
                            </div>
                          )}
                        </div>
                      </button>
                    );
                  })}
                </div>
              )}
            </div>
          </aside>

          {/* Right Panel: Selected Set Details & Samples */}
          <section className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden rounded-lg border border-white/[0.08] bg-[#0d0d10]">
            {!selectedSet ? (
              <div className="flex flex-1 flex-col items-center justify-center gap-2 p-8 text-center text-zinc-500">
                <Disc3 className="size-10 text-zinc-700" />
                <p className="text-xs">
                  Select a set on the left to inspect its samples and load it into the Sample Bank.
                </p>
              </div>
            ) : (
              <>
                {/* Set Hero Header */}
                <div className="flex shrink-0 flex-wrap items-center justify-between gap-3 border-b border-white/[0.08] bg-gradient-to-r from-violet-600/15 via-[#131319] to-[#0f0f13] px-4 py-3">
                  <div className="flex min-w-0 flex-1 items-center gap-3">
                    <div
                      className={cn(
                        "flex size-11 shrink-0 items-center justify-center rounded-xl border shadow-sm",
                        selectedIsActive
                          ? "border-emerald-500/40 bg-emerald-500/15 text-emerald-300"
                          : "border-violet-500/35 bg-violet-500/15 text-violet-300"
                      )}
                    >
                      <Disc3 className="size-5" />
                    </div>

                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <h2 className="truncate text-base font-bold text-white">
                          {selectedSet.name}
                        </h2>
                        {selectedIsActive && (
                          <Badge
                            variant="outline"
                            className="h-5 border-emerald-500/40 bg-emerald-500/15 px-1.5 text-[10px] font-semibold text-emerald-300"
                          >
                            Loaded in Live
                          </Badge>
                        )}
                        {selectedSet.published_url && (
                          <Badge
                            variant="outline"
                            className="h-5 border-sky-500/40 bg-sky-500/15 px-1.5 text-[10px] font-semibold text-sky-300"
                          >
                            Live Online
                          </Badge>
                        )}
                      </div>

                      <div className="mt-0.5 flex flex-wrap items-center gap-2 font-mono text-[11px] text-zinc-400">
                        <span className="rounded bg-white/[0.06] px-1.5 py-0.5 text-zinc-200">
                          {selectedSet.master_bpm.toFixed(1)} BPM
                        </span>
                        <span
                          className="rounded bg-white/[0.06] px-1.5 py-0.5 font-semibold"
                          style={{ color: selectedCamColor }}
                        >
                          {selectedSet.master_camelot}
                        </span>
                        <span>
                          {selectedMeta?.sampleCount ?? samples.length}{" "}
                          {(selectedMeta?.sampleCount ?? samples.length) === 1
                            ? "sample"
                            : "samples"}
                        </span>
                        <span className="text-zinc-600">·</span>
                        <span>
                          {selectedMeta?.laneCount ?? laneCounts.length}{" "}
                          {(selectedMeta?.laneCount ?? laneCounts.length) === 1 ? "lane" : "lanes"}
                        </span>
                        {selectedSet.updated_at && (
                          <>
                            <span className="text-zinc-600">·</span>
                            <span className="text-zinc-500">
                              Saved {formatDateShort(selectedSet.updated_at)}
                            </span>
                          </>
                        )}
                      </div>

                      {selectedSet.published_url && (
                        <div className="mt-1.5 flex max-w-xl items-center gap-2 rounded-md border border-emerald-500/25 bg-black/45 px-2 py-1 font-mono text-[10.5px] text-emerald-300">
                          <Cloud className="size-3 shrink-0" />
                          <span className="min-w-0 flex-1 truncate">
                            {selectedSet.published_url}
                          </span>
                          <button
                            type="button"
                            onClick={() => void handleCopyShareLink(selectedSet.published_url!)}
                            className="shrink-0 text-zinc-300 hover:text-white"
                            title="Copy share URL"
                          >
                            {copiedLink === selectedSet.published_url ? (
                              <Check className="size-3 text-emerald-400" />
                            ) : (
                              <Copy className="size-3" />
                            )}
                          </button>
                        </div>
                      )}
                    </div>
                  </div>

                  {/* Primary Load + Share + Management Actions */}
                  <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                    <Button
                      size="sm"
                      variant={selectedIsActive ? "secondary" : "default"}
                      disabled={loadingSetId !== null}
                      onClick={() => void handleLoadSet(selectedSet)}
                      className="h-8 gap-1.5 px-3 text-xs font-semibold"
                    >
                      {selectedIsLoading ? (
                        <Loader2 className="size-3.5 animate-spin" />
                      ) : selectedIsActive ? (
                        <RotateCcw className="size-3.5" />
                      ) : (
                        <Disc3 className="size-3.5" />
                      )}
                      {selectedIsActive ? "Reload Set" : "Load Set"}
                    </Button>

                    {selectedSet.published_url ? (
                      <>
                        <Button
                          size="sm"
                          variant="default"
                          onClick={() => void handleCopyShareLink(selectedSet.published_url!)}
                          className="h-8 gap-1.5 bg-emerald-600 px-2.5 text-xs font-medium text-white hover:bg-emerald-500"
                        >
                          {copiedLink === selectedSet.published_url ? (
                            <Check className="size-3.5" />
                          ) : (
                            <Link2 className="size-3.5" />
                          )}
                          Copy Link
                        </Button>
                        <Button
                          size="sm"
                          variant="outline"
                          onClick={() => setShareTargetId(selectedSet.id)}
                          className="h-8 gap-1.5 px-2.5 text-xs font-medium"
                        >
                          <Share2 className="size-3.5" />
                          Share
                        </Button>
                      </>
                    ) : (
                      <Button
                        size="sm"
                        variant="outline"
                        disabled={(selectedMeta?.sampleCount ?? samples.length) === 0}
                        onClick={() => setShareTargetId(selectedSet.id)}
                        className="h-8 gap-1.5 border-emerald-500/35 bg-emerald-500/10 px-2.5 text-xs font-medium text-emerald-200 hover:bg-emerald-500/20 hover:text-emerald-100"
                      >
                        <Share2 className="size-3.5" />
                        Share Online
                      </Button>
                    )}

                    {selectedIsActive && onSwitchToLive && (
                      <Button
                        size="sm"
                        variant="outline"
                        onClick={onSwitchToLive}
                        className="h-8 gap-1.5 border-emerald-500/40 bg-emerald-500/10 px-2.5 text-xs font-medium text-emerald-200 hover:bg-emerald-500/20 hover:text-emerald-100"
                      >
                        <Radio className="size-3.5" />
                        Open Live
                      </Button>
                    )}

                    <Button
                      size="icon-sm"
                      variant="outline"
                      title="Rename set"
                      aria-label={`Rename ${selectedSet.name}`}
                      onClick={() => {
                        setRenameTarget(selectedSet);
                        setRenameValue(selectedSet.name);
                      }}
                      className="size-8"
                    >
                      <Pencil className="size-3.5" />
                    </Button>

                    <Button
                      size="icon-sm"
                      variant="outline"
                      title="Delete set"
                      aria-label={`Delete ${selectedSet.name}`}
                      onClick={() => setDeleteTarget(selectedSet)}
                      className="size-8 text-zinc-400 hover:border-destructive/50 hover:bg-destructive/15 hover:text-destructive"
                    >
                      <Trash2 className="size-3.5" />
                    </Button>
                  </div>
                </div>

                {/* Lane Filter Pills & Sample Search */}
                {samples.length > 0 && (
                  <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-white/[0.08] bg-[#111115] px-3 py-1.5">
                    <div className="flex min-w-0 flex-1 flex-wrap items-center gap-1">
                      <button
                        type="button"
                        onClick={() => setLaneFilter("all")}
                        className={cn(
                          "h-6 rounded-md border px-2 font-mono text-[11px] font-medium transition-colors",
                          laneFilter === "all"
                            ? "border-violet-500/60 bg-violet-500/20 text-violet-100"
                            : "border-white/[0.08] bg-white/[0.03] text-zinc-400 hover:bg-white/[0.07] hover:text-zinc-200"
                        )}
                      >
                        All ({samples.length})
                      </button>
                      {laneCounts.map(([laneIdx, count]) => (
                        <button
                          key={laneIdx}
                          type="button"
                          onClick={() =>
                            setLaneFilter((prev) => (prev === laneIdx ? "all" : laneIdx))
                          }
                          className={cn(
                            "h-6 rounded-md border px-2 font-mono text-[11px] font-medium transition-colors",
                            laneFilter === laneIdx
                              ? "border-violet-500/60 bg-violet-500/20 text-violet-100"
                              : "border-white/[0.08] bg-white/[0.03] text-zinc-400 hover:bg-white/[0.07] hover:text-zinc-200"
                          )}
                        >
                          L{laneIdx + 1} ({count})
                        </button>
                      ))}
                    </div>

                    <div className="relative w-[200px] shrink-0">
                      <Search className="pointer-events-none absolute top-1/2 left-2 size-3 -translate-y-1/2 text-zinc-500" />
                      <input
                        type="text"
                        value={sampleSearch}
                        onChange={(e) => setSampleSearch(e.target.value)}
                        placeholder="Filter samples..."
                        className="h-6.5 w-full rounded-md border border-white/[0.09] bg-[#18181c] pr-6 pl-7 text-[11.5px] text-zinc-100 placeholder:text-zinc-500 focus:border-[#3b82f6]/60 focus:outline-none"
                      />
                      {sampleSearch && (
                        <button
                          type="button"
                          onClick={() => setSampleSearch("")}
                          aria-label="Clear sample filter"
                          className="absolute top-1/2 right-1.5 -translate-y-1/2 text-zinc-500 hover:text-zinc-200"
                        >
                          <X className="size-3" />
                        </button>
                      )}
                    </div>
                  </div>
                )}

                {/* Samples Table */}
                <div className="min-h-0 flex-1 overflow-auto">
                  {loadingSamples ? (
                    <div className="flex h-48 items-center justify-center gap-2 text-xs text-zinc-400">
                      <Loader2 className="size-4 animate-spin text-violet-400" />
                      Loading samples in &ldquo;{selectedSet.name}&rdquo;…
                    </div>
                  ) : samples.length === 0 ? (
                    <div className="flex h-48 flex-col items-center justify-center gap-2 p-6 text-center text-zinc-500">
                      <Music2 className="size-8 text-zinc-700" />
                      <div className="text-xs font-medium text-zinc-300">
                        This set has no samples saved
                      </div>
                      <p className="max-w-xs text-[11px] text-zinc-500">
                        Load samples into the bank in Live view and overwrite this set to save them
                        here.
                      </p>
                    </div>
                  ) : displayedSamples.length === 0 ? (
                    <div className="py-12 text-center text-xs text-zinc-500">
                      No samples match the current filter.
                    </div>
                  ) : (
                    <table className="w-full min-w-[640px] table-fixed border-collapse text-left">
                      <thead className="sticky top-0 z-10 bg-[#0d0d0f] text-[11px] font-medium tracking-wider text-zinc-400 uppercase select-none">
                        <tr className="h-[30px] border-b border-white/[0.08]">
                          <th className="w-[46px] px-2 text-center">Cue</th>
                          <th className="w-[88px] px-2">Slot</th>
                          <th className="px-2.5">Sample</th>
                          <th className="w-[26%] px-2.5">Track</th>
                          <th className="w-[62px] px-2">BPM</th>
                          <th className="w-[86px] px-2">Key</th>
                          <th className="w-[74px] px-2 text-right">Prep</th>
                        </tr>
                      </thead>
                      <tbody>
                        {displayedSamples.map((entry, idx) => {
                          const lp = entry.sample;
                          const slotNumber = getBlockSlotNumber(entry.lane, entry.slot);
                          const pageNum = entry.slot >= SLOTS_PER_PAGE ? 2 : 1;

                          if (!lp) {
                            const isMidiEntry = entry.loop_id.startsWith("midi:");
                            return (
                              <tr
                                key={`${entry.lane}:${entry.slot}:${entry.loop_id}`}
                                className={cn(
                                  "h-[46px] border-b border-white/[0.04]",
                                  idx % 2 === 0 ? "bg-[#0a0a0c]" : "bg-[#121216]"
                                )}
                              >
                                <td className="px-2 text-center text-zinc-600">
                                  {isMidiEntry ? (
                                    <span className="inline-flex items-center rounded bg-violet-500/20 px-1.5 py-0.5 font-mono text-[9.5px] font-bold text-violet-300">
                                      MIDI
                                    </span>
                                  ) : (
                                    "—"
                                  )}
                                </td>
                                <td className="px-2">
                                  <span className="inline-flex items-center gap-1 rounded border border-white/[0.08] bg-white/[0.04] px-1.5 py-0.5 font-mono text-[10.5px] text-zinc-400">
                                    L{entry.lane + 1} · #{slotNumber}
                                  </span>
                                </td>
                                <td colSpan={5} className="px-2.5">
                                  {isMidiEntry ? (
                                    <div className="flex items-center gap-2 text-xs text-violet-200/90">
                                      <span className="truncate font-medium">
                                        MIDI Card ({entry.loop_id.slice(5, 13)})
                                      </span>
                                    </div>
                                  ) : (
                                    <div className="flex items-center gap-2 text-xs text-amber-300/80">
                                      <AlertTriangle className="size-3.5 shrink-0" />
                                      <span className="truncate">
                                        Sample missing from library ({entry.loop_id})
                                      </span>
                                    </div>
                                  )}
                                </td>
                              </tr>
                            );
                          }

                          const primaryStem = normalizeStemType(lp.stem_type);
                          const stemMeta = STEM_META[primaryStem] ?? STEM_META.instrumental;
                          const activeStems = canonicalizeActiveStems(lp.stem_type, lp.active_stems);
                          const isMultiStem = isMultiStemSelection(lp.stem_type, activeStems);
                          const accent = resolveSampleAccentColor(primaryStem, lp.color);
                          const hasPitchedStem =
                            activeStems.some((s) => s !== "drums") && lp.key_sync !== false;
                          const effectiveBpm = lp.bpm ?? lp.track_bpm;
                          const effectiveKey = lp.camelot_key ?? lp.track_camelot;
                          const camColor = effectiveKey
                            ? CAMELOT_COLORS[effectiveKey.toUpperCase()] ?? "#d4d4d8"
                            : undefined;
                          const isPreviewing = cuePreviewLoopId === lp.id;
                          const artworkKey =
                            entry.artwork_key ?? trackArtworkById.get(lp.track_id) ?? null;

                          return (
                            <tr
                              key={`${entry.lane}:${entry.slot}:${entry.loop_id}`}
                              onContextMenu={(e) => {
                                e.preventDefault();
                                e.stopPropagation();
                                setSampleContextMenu({
                                  loop: lp,
                                  clientX: e.clientX,
                                  clientY: e.clientY,
                                });
                              }}
                              className={cn(
                                "group h-[50px] border-b border-white/[0.04] transition-colors",
                                idx % 2 === 0
                                  ? "bg-[#0a0a0c] hover:bg-[#17181f]"
                                  : "bg-[#121216] hover:bg-[#1b1c24]"
                              )}
                            >
                              {/* Cue Audition */}
                              <td className="px-2 text-center">
                                <Button
                                  size="icon-xs"
                                  variant={isPreviewing ? "default" : "outline"}
                                  onClick={() => void toggleCuePreview(lp.id)}
                                  title={
                                    isPreviewing
                                      ? "Stop headphone cue preview"
                                      : "Pre-listen beat-synced & key-matched in Headphone Cue"
                                  }
                                >
                                  {isPreviewing ? (
                                    <Square className="size-2.5 fill-current" />
                                  ) : (
                                    <Headphones className="size-3" />
                                  )}
                                </Button>
                              </td>

                              {/* Lane & Slot */}
                              <td className="px-2">
                                <div className="flex items-center gap-1">
                                  <span
                                    className="inline-flex items-center gap-1 rounded border border-white/[0.1] bg-white/[0.04] px-1.5 py-0.5 font-mono text-[10.5px] font-medium text-zinc-200"
                                    title={`Lane ${entry.lane + 1}, Slot #${slotNumber} (Page ${pageNum})`}
                                  >
                                    <span>L{entry.lane + 1}</span>
                                    <span className="text-zinc-500">·</span>
                                    <span>#{slotNumber}</span>
                                  </span>
                                  {pageNum === 2 && (
                                    <span className="font-mono text-[9.5px] font-semibold text-sky-400">
                                      P2
                                    </span>
                                  )}
                                </div>
                              </td>

                              {/* Sample Artwork + Stem + Label */}
                              <td className="max-w-0 px-2.5">
                                <div className="flex min-w-0 items-center gap-2.5">
                                  <SetSampleArtwork
                                    artworkKey={artworkKey}
                                    title={lp.track_title}
                                  />
                                  <div className="min-w-0 flex-1">
                                    <div className="flex min-w-0 items-center gap-1.5">
                                      <span
                                        className="inline-flex h-4 shrink-0 items-center rounded border px-1 font-mono text-[9.5px] font-semibold"
                                        style={{
                                          backgroundColor: accent.bg,
                                          borderColor: accent.border,
                                          color: accent.color,
                                        }}
                                        title={`Active stems: ${formatActiveStemsShort(activeStems)}`}
                                      >
                                        {stemMeta.short}
                                      </span>
                                      {isMultiStem && (
                                        <span
                                          className="inline-flex shrink-0 items-center gap-[3px] rounded border border-white/10 bg-zinc-900/90 px-1 py-0.5"
                                          title={`Active stems: ${formatActiveStemsShort(activeStems)}`}
                                        >
                                          {activeStems.map((st) => (
                                            <span
                                              key={st}
                                              className="size-1.5 rounded-full"
                                              style={{ backgroundColor: STEM_META[st].color }}
                                            />
                                          ))}
                                        </span>
                                      )}
                                      <span
                                        className="truncate text-[13px] font-medium text-zinc-100"
                                        title={lp.label}
                                      >
                                        {lp.label}
                                      </span>
                                      <span className="shrink-0 font-mono text-[10px] text-zinc-500">
                                        {lp.play_mode === "one_shot"
                                          ? "1-SHOT"
                                          : formatBarsShort(
                                              lp.start_beat,
                                              lp.end_beat,
                                              lp.bar_count
                                            )}
                                      </span>
                                    </div>
                                    {lp.lyrics_text && (
                                      <div
                                        className="truncate text-[11px] text-purple-300/90"
                                        title={lp.lyrics_text}
                                      >
                                        &ldquo;{lp.lyrics_text}&rdquo;
                                      </div>
                                    )}
                                  </div>
                                </div>
                              </td>

                              {/* Track & Artist */}
                              <td className="max-w-0 px-2.5">
                                <div
                                  className="truncate text-xs text-zinc-200"
                                  title={lp.track_title}
                                >
                                  {lp.track_title}
                                </div>
                                {lp.track_artist && (
                                  <div
                                    className="truncate text-[11px] text-zinc-500"
                                    title={lp.track_artist}
                                  >
                                    {lp.track_artist}
                                  </div>
                                )}
                              </td>

                              {/* BPM */}
                              <td className="px-2 font-mono text-xs tabular-nums text-zinc-200">
                                {formatBpmCompact(effectiveBpm)}
                              </td>

                              {/* Camelot Key */}
                              <td className="px-2 font-mono text-xs">
                                <span className="font-semibold" style={{ color: camColor }}>
                                  {effectiveKey ?? "—"}
                                </span>
                                {hasPitchedStem &&
                                  lp.semitone_distance !== null &&
                                  lp.semitone_distance !== 0 && (
                                    <span
                                      className={cn(
                                        "ml-1 text-[10.5px]",
                                        Math.abs(lp.semitone_distance) > 3
                                          ? "text-amber-400"
                                          : "text-zinc-400"
                                      )}
                                      title={`Pitch shift to set master key (${selectedSet.master_camelot})`}
                                    >
                                      {lp.semitone_distance > 0 ? "+" : ""}
                                      {lp.semitone_distance}st
                                    </span>
                                  )}
                              </td>

                              {/* Open in Prepare Mode / Sample Editor */}
                              <td className="px-2 text-right">
                                {isSetClipOnlyTrack(lp.track_id) ? (
                                  onEditSample ? (
                                    <button
                                      type="button"
                                      onClick={() => onEditSample(lp.id, lp.track_id)}
                                      title="Open in Sample Editor (imported Sample Set clips don't include full-song stems for Prepare Mode)"
                                      className="inline-flex h-6 items-center gap-1 rounded border border-white/[0.08] bg-white/[0.03] px-2 text-[11px] font-medium text-zinc-300 opacity-75 transition-colors group-hover:opacity-100 hover:border-white/[0.16] hover:bg-white/[0.09] hover:text-white"
                                    >
                                      <Sliders className="size-3" />
                                      Edit
                                    </button>
                                  ) : (
                                    <button
                                      type="button"
                                      disabled
                                      title="Imported Sample Set clips don't include full-song stems for Prepare Mode — open them in Sample Editor instead."
                                      className="inline-flex h-6 cursor-not-allowed items-center gap-1 rounded border border-white/[0.06] bg-white/[0.02] px-2 text-[11px] font-medium text-zinc-500 opacity-50"
                                    >
                                      <Wand2 className="size-3" />
                                      Prep
                                    </button>
                                  )
                                ) : (
                                  <button
                                    type="button"
                                    onClick={() => onOpenPrep(lp.track_id)}
                                    title={`Open "${lp.track_title}" in Prepare Mode`}
                                    className="inline-flex h-6 items-center gap-1 rounded border border-white/[0.08] bg-white/[0.03] px-2 text-[11px] font-medium text-zinc-300 opacity-75 transition-colors group-hover:opacity-100 hover:border-white/[0.16] hover:bg-white/[0.09] hover:text-white"
                                  >
                                    <Wand2 className="size-3" />
                                    Prep
                                  </button>
                                )}
                              </td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  )}
                </div>
              </>
            )}
          </section>
        </div>
        )}

        {/* Share Sample Set Online Dialog */}
        <ShareSampleSetDialog
          set={shareTarget}
          open={shareTarget !== null}
          onOpenChange={(open) => {
            if (!open) setShareTargetId(null);
          }}
          onSetsChanged={() => {
            onSetsChanged?.();
            onRefreshLibrary?.();
          }}
          onNotify={onNotify}
        />

        {/* Import Sample Set from URL Dialog */}
        <ImportSampleSetDialog
          open={importOpen}
          onOpenChange={(open) => {
            setImportOpen(open);
            if (!open) setImportInitialDetail(null);
          }}
          initialDetail={importInitialDetail}
          onImported={(installed, loadedIntoBank) => {
            onSetsChanged?.();
            onRefreshLibrary?.();
            pendingSelectIdRef.current = installed.id;
            setSelectedSetId(installed.id);
            setTab("mine");
            setImportUrlInput("");
            if (loadedIntoBank) {
              onActiveSetChange?.(installed.id);
              onNotify(
                `Imported & loaded "${installed.name}" (${installed.master_bpm.toFixed(1)} BPM · ${installed.master_camelot})`
              );
            } else {
              onNotify(`Imported Sample Set "${installed.name}"!`);
            }
          }}
          onNotify={onNotify}
        />

        {/* Rename Set Dialog */}
        <Dialog
          open={renameTarget !== null}
          onOpenChange={(open) => {
            if (!open) setRenameTarget(null);
          }}
        >
          <DialogContent className="sm:max-w-sm">
            <DialogHeader>
              <DialogTitle>Rename Sample Set</DialogTitle>
              <DialogDescription>
                Choose a new name for &ldquo;{renameTarget?.name ?? ""}&rdquo;.
              </DialogDescription>
            </DialogHeader>
            <div className="flex gap-2">
              <Input
                autoFocus
                value={renameValue}
                onChange={(e) => setRenameValue(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    void handleSubmitRename();
                  }
                }}
                placeholder="Sample Set name..."
              />
              <Button
                disabled={!renameValue.trim() || busyMutation}
                onClick={() => void handleSubmitRename()}
                className="shrink-0"
              >
                Rename
              </Button>
            </div>
          </DialogContent>
        </Dialog>

        {/* Delete Set Confirmation Dialog */}
        <Dialog
          open={deleteTarget !== null}
          onOpenChange={(open) => {
            if (!open) setDeleteTarget(null);
          }}
        >
          <DialogContent className="sm:max-w-sm">
            <DialogHeader>
              <DialogTitle>Delete Sample Set</DialogTitle>
              <DialogDescription>
                Delete &ldquo;{deleteTarget?.name ?? ""}&rdquo;? Your tracks and samples in the
                library will not be removed.
              </DialogDescription>
            </DialogHeader>
            <DialogFooter>
              <Button
                variant="outline"
                size="sm"
                onClick={() => setDeleteTarget(null)}
                disabled={busyMutation}
              >
                Cancel
              </Button>
              <Button
                variant="destructive"
                size="sm"
                onClick={() => void handleConfirmDelete()}
                disabled={busyMutation}
              >
                Delete Set
              </Button>
            </DialogFooter>
          </DialogContent>
        </Dialog>

        {/* Right-click Sample Row Context Menu */}
        <DropdownMenu
          open={Boolean(sampleContextMenu && sampleContextMenuAnchor)}
          onOpenChange={(open) => {
            if (!open) setSampleContextMenu(null);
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
                {sampleContextMenu.loop.label}
              </div>
              <DropdownMenuItem
                onClick={() => {
                  const lp = sampleContextMenu.loop;
                  setSampleContextMenu(null);
                  void toggleCuePreview(lp.id);
                }}
              >
                {cuePreviewLoopId === sampleContextMenu.loop.id ? (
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
              {isSetClipOnlyTrack(sampleContextMenu.loop.track_id) ? (
                onEditSample ? (
                  <DropdownMenuItem
                    onClick={() => {
                      const lp = sampleContextMenu.loop;
                      setSampleContextMenu(null);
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
                    const tid = sampleContextMenu.loop.track_id;
                    setSampleContextMenu(null);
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
                  loopId: sampleContextMenu.loop.id,
                  trackId: sampleContextMenu.loop.track_id,
                  label: sampleContextMenu.loop.label,
                }}
                samplePacks={samplePacks}
                onRefreshLibrary={onRefreshLibrary}
                onNotify={onNotify}
                onAfterSelect={() => setSampleContextMenu(null)}
              />
            </DropdownMenuContent>
          )}
        </DropdownMenu>
      </div>
    );
  }
);
