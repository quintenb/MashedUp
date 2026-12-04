import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Check,
  Cloud,
  CloudOff,
  Copy,
  Disc3,
  Download,
  Edit3,
  FileArchive,
  Globe,
  Headphones,
  ImagePlus,
  Layers,
  Link2,
  Loader2,
  Music2,
  Package,
  PackagePlus,
  Pause,
  Play,
  Plus,
  RefreshCw,
  Search,
  Share2,
  Sliders,
  Square,
  Trash2,
  Upload,
  Wand2,
  X,
} from "lucide-react";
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
import { Label } from "@/components/ui/label";
import { Progress } from "@/components/ui/progress";
import { ScrollArea } from "@/components/ui/scroll-area";
import { Textarea } from "@/components/ui/textarea";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import { cn } from "@/lib/utils";
import { AddToSamplePackSubMenu } from "./AddToSamplePackMenu";
import { ImportSampleSetDialog } from "./SampleSetShareDialogs";
import {
  CAMELOT_COLORS,
  STEM_META,
  canonicalizeActiveStems,
  formatActiveStemsShort,
  getBlockSlotNumber,
  isMultiStemSelection,
  normalizeStemType,
  resolveSampleAccentColor,
  type HubPackDetailDto,
  type HubPackSummary,
  type HubSetDetailDto,
  type LoopDto,
  type PackManifest,
  type PackProgressEvent,
  type SamplePackDto,
  type TrackDto,
  type VisibleLaneCount,
} from "@/types";

interface SamplePacksViewProps {
  tracks: TrackDto[];
  samplePacks: SamplePackDto[];
  visibleLaneCount: VisibleLaneCount;
  cuePreviewLoopId?: string | null;
  trackPreviewTrackId: string | null;
  trackPreviewPlaying: boolean;
  onRefreshLibrary: () => void;
  onActiveSetChange?: (setId: string | null) => void;
  onEditSample?: (loopId: string, trackId: string) => void;
  onOpenPrep: (trackId: string) => void;
  onNotify: (msg: string) => void;
  /** Optional dock resize/close controls when rendered inside the PerformanceView bottom Library drawer. */
  dockControls?: React.ReactNode;
}

const LANE_BLOCK_TARGETS = [
  { startLane: 0, label: "1–4" },
  { startLane: 4, label: "5–8" },
  { startLane: 8, label: "9–12" },
  { startLane: 12, label: "13–16" },
] as const;

const ACCENT_OPTIONS: { id: string; label: string; swatch: string; gradient: string }[] = [
  { id: "blue", label: "Cobalt", swatch: "#3b82f6", gradient: "from-blue-600/35 via-sky-500/15 to-zinc-950" },
  { id: "purple", label: "Violet", swatch: "#a855f7", gradient: "from-purple-600/35 via-fuchsia-500/15 to-zinc-950" },
  { id: "teal", label: "Emerald", swatch: "#14b8a6", gradient: "from-teal-600/35 via-emerald-500/15 to-zinc-950" },
  { id: "amber", label: "Gold", swatch: "#f59e0b", gradient: "from-amber-600/35 via-orange-500/15 to-zinc-950" },
  { id: "rose", label: "Crimson", swatch: "#f43f5e", gradient: "from-rose-600/35 via-pink-500/15 to-zinc-950" },
  { id: "indigo", label: "Indigo", swatch: "#6366f1", gradient: "from-indigo-600/35 via-blue-500/15 to-zinc-950" },
];

function accentGradient(id: string | null | undefined): string {
  return (
    ACCENT_OPTIONS.find((a) => a.id === id)?.gradient ?? ACCENT_OPTIONS[0].gradient
  );
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB"];
  let val = bytes;
  let idx = 0;
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024;
    idx++;
  }
  return `${val >= 100 || idx === 0 ? val.toFixed(0) : val.toFixed(1)} ${units[idx]}`;
}

function formatDuration(sec: number): string {
  if (!Number.isFinite(sec) || sec <= 0) return "0:00";
  const total = Math.round(sec);
  const m = Math.floor(total / 60);
  const s = total % 60;
  return `${m}:${String(s).padStart(2, "0")}`;
}

function formatBpmRange(min: number | null, max: number | null): string | null {
  if (!min && !max) return null;
  const lo = Math.round(min ?? max ?? 0);
  const hi = Math.round(max ?? min ?? 0);
  if (lo <= 0) return null;
  return lo === hi ? `${lo} BPM` : `${lo}–${hi} BPM`;
}

type InspectPreviewState =
  | { kind: "hub"; detail: HubPackDetailDto }
  | { kind: "file"; filePath: string; manifest: PackManifest };

export const SamplePacksView: React.FC<SamplePacksViewProps> = React.memo(
  ({
    tracks,
    samplePacks,
    visibleLaneCount,
    cuePreviewLoopId = null,
    trackPreviewTrackId,
    trackPreviewPlaying,
    onRefreshLibrary,
    onActiveSetChange,
    onEditSample,
    onOpenPrep,
    onNotify,
    dockControls,
  }) => {
    const [tab, setTab] = useState<"mine" | "hub">(() =>
      samplePacks.length > 0 ? "mine" : "hub"
    );
    const [detailView, setDetailView] = useState<"samples" | "tracks">("samples");
    const [targetLane, setTargetLane] = useState<number>(0);
    const [selectedPackId, setSelectedPackId] = useState<string | null>(
      () => samplePacks[0]?.id ?? null
    );
    const [sampleContextMenu, setSampleContextMenu] = useState<{
      loop: LoopDto;
      clientX: number;
      clientY: number;
    } | null>(null);
    const [progress, setProgress] = useState<PackProgressEvent | null>(null);
    const [busyOp, setBusyOp] = useState<string | null>(null);

    // Hub browser state
    const [hubUrl, setHubUrl] = useState<string>("");
    const [cloudConfigured, setCloudConfigured] = useState<boolean>(false);
    const [hubPacks, setHubPacks] = useState<HubPackSummary[]>([]);
    const [hubLoading, setHubLoading] = useState(false);
    const [hubError, setHubError] = useState<string | null>(null);
    const [hubQuery, setHubQuery] = useState("");
    const [installLinkInput, setInstallLinkInput] = useState("");
    const [inspectPreview, setInspectPreview] = useState<InspectPreviewState | null>(null);
    const [inspectSetDetail, setInspectSetDetail] = useState<HubSetDetailDto | null>(null);
    const [copiedLink, setCopiedLink] = useState<string | null>(null);

    // Create / Edit Pack modal state
    const [editorOpen, setEditorOpen] = useState(false);
    const [editingPackId, setEditingPackId] = useState<string | null>(null);
    const [formName, setFormName] = useState("");
    const [formAuthor, setFormAuthor] = useState("");
    const [formDescription, setFormDescription] = useState("");
    const [formTags, setFormTags] = useState("");
    const [formVersion, setFormVersion] = useState("1.0.0");
    const [formAccent, setFormAccent] = useState("blue");
    const [formTrackIds, setFormTrackIds] = useState<string[]>([]);
    const [trackFilter, setTrackFilter] = useState("");

    // Delete confirm dialog
    const [deleteTarget, setDeleteTarget] = useState<SamplePackDto | null>(null);

    const visibleLaneBlocks = LANE_BLOCK_TARGETS.slice(0, visibleLaneCount / 4);
    const visibleLaneIndices = useMemo(
      () => Array.from({ length: visibleLaneCount }, (_, i) => i),
      [visibleLaneCount]
    );
    const effectiveTargetLane = targetLane < visibleLaneCount ? targetLane : 0;

    const pendingSelectIdRef = useRef<string | null>(null);
    const hubReqIdRef = useRef(0);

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

    const readyTracks = useMemo(
      () => tracks.filter((t) => t.analysis_status === "ready"),
      [tracks]
    );

    const selectedPack = useMemo(
      () => samplePacks.find((p) => p.id === selectedPackId) ?? samplePacks[0] ?? null,
      [samplePacks, selectedPackId]
    );

    useEffect(() => {
      if (pendingSelectIdRef.current) {
        if (samplePacks.some((p) => p.id === pendingSelectIdRef.current)) {
          const targetId = pendingSelectIdRef.current;
          pendingSelectIdRef.current = null;
          if (selectedPackId !== targetId) {
            setSelectedPackId(targetId);
          }
          return;
        }
        if (selectedPackId === pendingSelectIdRef.current) {
          return;
        }
        pendingSelectIdRef.current = null;
      }
      if (samplePacks.length === 0) {
        if (selectedPackId !== null) setSelectedPackId(null);
        return;
      }
      if (!selectedPackId || !samplePacks.some((p) => p.id === selectedPackId)) {
        setSelectedPackId(samplePacks[0].id);
      }
    }, [samplePacks, selectedPackId]);

    const installedByPublishedId = useMemo(() => {
      const map = new Map<string, SamplePackDto>();
      for (const p of samplePacks) {
        if (p.published_pack_id) {
          map.set(p.published_pack_id, p);
        }
      }
      return map;
    }, [samplePacks]);

    // Subscribe to pack export/publish/install progress events
    useEffect(() => {
      if (!isTauri()) return;
      api
        .getCloudStorageSettings()
        .then((s) => {
          setHubUrl(s.hub_url || "");
          setCloudConfigured(Boolean(s.configured));
        })
        .catch(() => {});
      const unlisten = api.onPackProgress((evt) => {
        setProgress(evt);
        if (evt.progress >= 1) {
          window.setTimeout(() => {
            setProgress((prev) => (prev && prev.progress >= 1 ? null : prev));
          }, 1600);
        }
      });
      return () => {
        unlisten.then((u) => u()).catch(() => {});
      };
    }, []);

    const fetchHubCatalog = useCallback(async (q?: string) => {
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
          setHubPacks([]);
          return;
        }
        const list = await api.listHubSamplePacks(q ?? null);
        if (hubReqIdRef.current !== reqId) return;
        setHubPacks(list);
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
        void fetchHubCatalog(hubQuery);
      }, 180);
      return () => window.clearTimeout(t);
    }, [tab, hubQuery, fetchHubCatalog]);

    const openCreateModal = () => {
      setEditingPackId(null);
      setFormName("");
      setFormAuthor("");
      setFormDescription("");
      setFormTags("");
      setFormVersion("1.0.0");
      setFormAccent("blue");
      setFormTrackIds([]);
      setTrackFilter("");
      setEditorOpen(true);
    };

    const openEditModal = (pack: SamplePackDto) => {
      setEditingPackId(pack.id);
      setFormName(pack.name);
      setFormAuthor(pack.author);
      setFormDescription(pack.description);
      setFormTags(pack.tags.join(", "));
      setFormVersion(pack.version);
      setFormAccent(pack.accent_color ?? "blue");
      setFormTrackIds(pack.track_ids);
      setTrackFilter("");
      setEditorOpen(true);
    };

    const handleSaveEditor = async () => {
      if (!formName.trim()) {
        onNotify("Please enter a sample pack name");
        return;
      }
      const parsedTags = formTags
        .split(",")
        .map((t) => t.trim().replace(/^#/, ""))
        .filter(Boolean);

      setBusyOp("save");
      try {
        if (editingPackId) {
          const updated = await api.updateSamplePack({
            id: editingPackId,
            name: formName.trim(),
            author: formAuthor.trim() || "Local Studio",
            description: formDescription.trim(),
            tags: parsedTags,
            version: formVersion.trim() || "1.0.0",
            accent_color: formAccent,
            track_ids: formTrackIds,
          });
          setSelectedPackId(updated.id);
          onNotify(`Updated sample pack "${updated.name}"`);
        } else {
          const created = await api.createSamplePack({
            name: formName.trim(),
            author: formAuthor.trim() || "Local Studio",
            description: formDescription.trim(),
            tags: parsedTags,
            version: formVersion.trim() || "1.0.0",
            accent_color: formAccent,
            track_ids: formTrackIds,
          });
          pendingSelectIdRef.current = created.id;
          setSelectedPackId(created.id);
          setTab("mine");
          onNotify(`Created sample pack "${created.name}" (${created.track_count} tracks)`);
        }
        setEditorOpen(false);
        onRefreshLibrary();
      } catch (e) {
        onNotify(`Save failed: ${String(e)}`);
      } finally {
        setBusyOp(null);
      }
    };

    const handlePickCover = async (pack: SamplePackDto) => {
      try {
        const img = await api.pickImageFile();
        if (!img) return;
        await api.setSamplePackCover(pack.id, img);
        onRefreshLibrary();
        onNotify(`Updated cover artwork for "${pack.name}"`);
      } catch (e) {
        onNotify(`Cover update failed: ${String(e)}`);
      }
    };

    const handleExportMupack = async (pack: SamplePackDto) => {
      if (pack.track_count === 0 && pack.loop_count === 0) {
        onNotify("Add at least one sample or track before exporting");
        return;
      }
      try {
        const dest = await api.pickSaveSamplePackPath(pack.name);
        if (!dest) return;
        setBusyOp("export");
        const savedPath = await api.exportSamplePack(pack.id, dest);
        onNotify(`Exported "${pack.name}" to ${savedPath}`);
      } catch (e) {
        onNotify(`Export failed: ${String(e)}`);
      } finally {
        setBusyOp(null);
      }
    };

    const handlePickAndInspectFile = async () => {
      try {
        const filePath = await api.pickSamplePackFile();
        if (!filePath) return;
        setBusyOp("inspect");
        const manifest = await api.inspectSamplePackFile(filePath);
        setInspectPreview({ kind: "file", filePath, manifest });
      } catch (e) {
        onNotify(`Could not read .mupack file: ${String(e)}`);
      } finally {
        setBusyOp(null);
      }
    };

    const handlePublishPack = async (pack: SamplePackDto) => {
      if (pack.track_count === 0 && pack.loop_count === 0) {
        onNotify("Add at least one sample or track before publishing online");
        return;
      }
      setBusyOp("publish");
      try {
        const res = await api.publishSamplePack(pack.id);
        onRefreshLibrary();
        try {
          await navigator.clipboard.writeText(res.share_url);
          onNotify(`Published "${pack.name}" online! Share link copied to clipboard.`);
        } catch {
          onNotify(`Published "${pack.name}" online: ${res.share_url}`);
        }
      } catch (e) {
        onNotify(`Publish failed: ${String(e)}`);
      } finally {
        setBusyOp(null);
      }
    };

    const handleUnpublishPack = async (pack: SamplePackDto) => {
      setBusyOp("unpublish");
      try {
        await api.unpublishSamplePack(pack.id);
        onRefreshLibrary();
        onNotify(`Removed "${pack.name}" from the Online Hub`);
      } catch (e) {
        onNotify(`Unpublish failed: ${String(e)}`);
      } finally {
        setBusyOp(null);
      }
    };

    const handleCopyText = async (text: string, label: string) => {
      try {
        await navigator.clipboard.writeText(text);
        setCopiedLink(text);
        window.setTimeout(() => setCopiedLink((p) => (p === text ? null : p)), 2000);
        onNotify(`Copied ${label}`);
      } catch {
        onNotify(text);
      }
    };

    const handleInspectHubLink = async (idOrUrl: string) => {
      const cleaned = idOrUrl.trim();
      if (!cleaned) return;
      setBusyOp("inspect");
      try {
        const looksLikeSetUrl =
          /\/(set|api\/sets)\//i.test(cleaned) || /install-set/i.test(cleaned);
        if (looksLikeSetUrl) {
          const setDetail = await api.fetchHubSampleSet(cleaned);
          setInspectSetDetail(setDetail);
          return;
        }
        try {
          const detail = await api.fetchHubSamplePack(cleaned);
          setInspectPreview({ kind: "hub", detail });
        } catch (packErr) {
          // If the user pasted a bare ID that belongs to a Sample Set, try set lookup as fallback!
          if (!/\/(pack|api\/packs)\//i.test(cleaned)) {
            try {
              const setDetail = await api.fetchHubSampleSet(cleaned);
              setInspectSetDetail(setDetail);
              return;
            } catch {
              // Fall through to report original pack error
            }
          }
          throw packErr;
        }
      } catch (e) {
        onNotify(`Lookup failed: ${String(e)}`);
      } finally {
        setBusyOp(null);
      }
    };

    const handleInstallFromPreview = async () => {
      if (!inspectPreview) return;
      setBusyOp("install");
      try {
        let installed: SamplePackDto;
        if (inspectPreview.kind === "file") {
          installed = await api.installSamplePackFile(inspectPreview.filePath);
        } else {
          installed = await api.installHubSamplePack(inspectPreview.detail.share_url);
        }
        setInspectPreview(null);
        setInstallLinkInput("");
        pendingSelectIdRef.current = installed.id;
        onRefreshLibrary();
        setSelectedPackId(installed.id);
        setTab("mine");
        onNotify(
          `Installed "${installed.name}" (${installed.track_count} tracks, ${installed.loop_count} loops)!`
        );
      } catch (e) {
        onNotify(`Install failed: ${String(e)}`);
      } finally {
        setBusyOp(null);
      }
    };

    const handleQuickInstallHubPack = async (idOrUrl: string) => {
      setBusyOp("install");
      try {
        const installed = await api.installHubSamplePack(idOrUrl);
        pendingSelectIdRef.current = installed.id;
        onRefreshLibrary();
        setSelectedPackId(installed.id);
        setTab("mine");
        onNotify(
          `Installed "${installed.name}" (${installed.track_count} tracks, ${installed.loop_count} loops)!`
        );
      } catch (e) {
        onNotify(`Install failed: ${String(e)}`);
      } finally {
        setBusyOp(null);
      }
    };

    const handleDeletePack = async (deleteTracks: boolean) => {
      if (!deleteTarget) return;
      setBusyOp("delete");
      try {
        const removedTracks = await api.deleteSamplePack(deleteTarget.id, deleteTracks);
        const name = deleteTarget.name;
        setDeleteTarget(null);
        onRefreshLibrary();
        onNotify(
          deleteTracks && removedTracks > 0
            ? `Uninstalled "${name}" and removed ${removedTracks} installed track(s)`
            : `Removed sample pack "${name}"`
        );
      } catch (e) {
        onNotify(`Delete failed: ${String(e)}`);
      } finally {
        setBusyOp(null);
      }
    };

    const handleLoadTrackToLanes = async (
      startLane: number,
      blockLabel: string,
      trackId: string,
      title: string
    ) => {
      try {
        const count = await api.loadTrackToLanes(startLane, trackId);
        onNotify(`Loaded ${count} stem loops from "${title}" into Lanes ${blockLabel}`);
      } catch (e) {
        onNotify(`Load error: ${String(e)}`);
      }
    };

    const handleToggleTrackPreview = async (trackId: string) => {
      const isPlaying = trackPreviewPlaying && trackPreviewTrackId === trackId;
      if (isPlaying) {
        await api.stopTrackPreview();
        return;
      }
      try {
        await api.playTrackPreview(trackId, 0);
      } catch (e) {
        onNotify(`Preview error: ${String(e)}`);
      }
    };

    const handleToggleLoopCue = async (loopId: string) => {
      if (cuePreviewLoopId === loopId) {
        await api.stopCuePreview();
        return;
      }
      try {
        await api.startCuePreview(loopId);
      } catch (e) {
        onNotify(`Cue preview error: ${String(e)}`);
      }
    };

    const handleLoadPackLoopToLane = async (lp: LoopDto, laneIdx: number) => {
      try {
        const telemetry = await api.getTelemetry();
        const lane = telemetry.lanes[laneIdx];
        const emptySlot = lane?.slots.find((s) => s.state === "empty");
        const slotIdx = emptySlot ? emptySlot.slot_order : 0;
        await api.loadSampleToSlot(laneIdx, slotIdx, lp.id);
        onNotify(
          `Loaded "${lp.label}" into Lane ${laneIdx + 1} · Slot #${getBlockSlotNumber(laneIdx, slotIdx)}`
        );
      } catch (e) {
        onNotify(`Load error: ${String(e)}`);
      }
    };

    const handleRemoveLoopFromSelectedPack = async (packId: string, lp: LoopDto) => {
      try {
        await api.removeLoopFromSamplePack(packId, lp.id);
        onRefreshLibrary();
        onNotify(`Removed "${lp.label}" from pack`);
      } catch (e) {
        onNotify(`Remove failed: ${String(e)}`);
      }
    };

    const filteredReadyTracks = useMemo(() => {
      const q = trackFilter.trim().toLowerCase();
      if (!q) return readyTracks;
      return readyTracks.filter(
        (t) =>
          t.title.toLowerCase().includes(q) ||
          (t.artist?.toLowerCase().includes(q) ?? false) ||
          (t.camelot_key?.toLowerCase().includes(q) ?? false)
      );
    }, [readyTracks, trackFilter]);

    return (
      <div className="flex min-h-0 flex-1 flex-col gap-2.5 overflow-hidden">
        {/* Top Bar */}
        <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 rounded-lg border border-white/[0.08] bg-[#101014] px-3 py-2">
          <div className="flex items-center gap-2">
            <div className="flex items-center rounded-md border border-white/[0.08] bg-[#18181d] p-0.5">
              <button
                type="button"
                onClick={() => setTab("mine")}
                className={cn(
                  "flex h-7 items-center gap-1.5 rounded px-2.5 text-xs font-medium transition-colors",
                  tab === "mine"
                    ? "bg-[#3b82f6] text-white"
                    : "text-zinc-300 hover:text-white"
                )}
              >
                <Package className="size-3.5" />
                My Packs
                <span className="rounded bg-black/25 px-1.5 font-mono text-[10px]">
                  {samplePacks.length}
                </span>
              </button>
              <button
                type="button"
                onClick={() => setTab("hub")}
                className={cn(
                  "flex h-7 items-center gap-1.5 rounded px-2.5 text-xs font-medium transition-colors",
                  tab === "hub"
                    ? "bg-[#3b82f6] text-white"
                    : "text-zinc-300 hover:text-white"
                )}
              >
                <Globe className="size-3.5" />
                Discover &amp; Install Hub
              </button>
            </div>
          </div>

          <div className="flex items-center gap-1.5">
            <Button
              size="xs"
              variant="outline"
              disabled={busyOp !== null}
              onClick={() => void handlePickAndInspectFile()}
              className="gap-1.5 text-xs"
            >
              <FileArchive className="size-3.5 text-amber-400" />
              Install .mupack
            </Button>

            <Button
              size="xs"
              variant="default"
              disabled={busyOp !== null}
              onClick={openCreateModal}
              className="gap-1.5 text-xs"
            >
              <PackagePlus className="size-3.5" />
              New Sample Pack
            </Button>

            {dockControls}
          </div>
        </div>

        {/* Live Transfer / Export Progress Banner */}
        {progress && (
          <div className="flex shrink-0 flex-col gap-1.5 rounded-lg border border-sky-500/35 bg-sky-500/10 px-3 py-2">
            <div className="flex items-center justify-between text-xs">
              <div className="flex items-center gap-2 font-medium text-sky-200">
                <Loader2 className="size-3.5 animate-spin text-sky-400" />
                <span>
                  {progress.pack_name}: {progress.stage}
                </span>
              </div>
              <span className="font-mono text-[11px] text-sky-300">
                {Math.round(progress.progress * 100)}%
                {progress.bytes_total > 0 &&
                  ` · ${formatBytes(progress.bytes_done)} / ${formatBytes(progress.bytes_total)}`}
              </span>
            </div>
            <Progress value={Math.round(progress.progress * 100)} className="h-1.5" />
          </div>
        )}

        {/* Main Body */}
        {tab === "mine" ? (
          <div className="flex min-h-0 flex-1 gap-2.5 overflow-hidden">
            {/* Left List of Local & Installed Packs */}
            <aside className="flex w-[300px] shrink-0 flex-col overflow-hidden rounded-lg border border-white/[0.08] bg-[#111115]">
              <div className="flex items-center justify-between border-b border-white/[0.08] px-3 py-2">
                <span className="text-xs font-semibold text-zinc-200">
                  Installed &amp; Created Packs
                </span>
                <span className="font-mono text-[11px] text-zinc-400">
                  {samplePacks.length}
                </span>
              </div>

              <div className="min-h-0 flex-1 overflow-y-auto p-2">
                {samplePacks.length === 0 ? (
                  <div className="flex flex-col items-center gap-2 rounded-lg border border-dashed border-white/10 p-6 text-center">
                    <Package className="size-8 text-zinc-600" />
                    <div className="text-xs font-medium text-zinc-300">
                      No sample packs yet
                    </div>
                    <p className="text-[11px] text-zinc-500">
                      Bundle multiple analyzed tracks into a shareable pack, or install
                      one from the Discover Hub.
                    </p>
                    <div className="mt-1 flex gap-1.5">
                      <Button size="xs" onClick={openCreateModal}>
                        Create Pack
                      </Button>
                      <Button
                        size="xs"
                        variant="outline"
                        onClick={() => setTab("hub")}
                      >
                        Browse Hub
                      </Button>
                    </div>
                  </div>
                ) : (
                  <div className="flex flex-col gap-1.5">
                    {samplePacks.map((pack) => {
                      const active = selectedPack?.id === pack.id;
                      const cover = artworkUrl(pack.cover_artwork_key);
                      const bpm = formatBpmRange(pack.bpm_min, pack.bpm_max);
                      return (
                        <button
                          key={pack.id}
                          type="button"
                          onClick={() => setSelectedPackId(pack.id)}
                          className={cn(
                            "flex items-center gap-2.5 rounded-lg border p-2 text-left transition-colors",
                            active
                              ? "border-sky-500/60 bg-sky-500/12"
                              : "border-white/[0.06] bg-[#16161b] hover:border-white/[0.14] hover:bg-[#1b1c22]"
                          )}
                        >
                          <div
                            className={cn(
                              "flex size-11 shrink-0 items-center justify-center overflow-hidden rounded-md bg-gradient-to-br ring-1 ring-white/10",
                              accentGradient(pack.accent_color)
                            )}
                          >
                            {cover ? (
                              <img
                                src={cover}
                                alt={pack.name}
                                className="size-full object-cover"
                              />
                            ) : (
                              <Package className="size-5 text-zinc-300" />
                            )}
                          </div>

                          <div className="min-w-0 flex-1">
                            <div className="flex items-center gap-1.5">
                              <span className="truncate text-xs font-semibold text-white">
                                {pack.name}
                              </span>
                              {pack.published_url && (
                                <span
                                  title="Published on Online Hub"
                                  className="inline-block size-1.5 shrink-0 rounded-full bg-emerald-400"
                                />
                              )}
                            </div>
                            <div className="truncate text-[11px] text-zinc-400">
                              {pack.author}
                            </div>
                            <div className="mt-0.5 flex items-center gap-1.5 font-mono text-[10px] text-zinc-400">
                              <span>
                                {pack.loop_count}{" "}
                                {pack.loop_count === 1 ? "sample" : "samples"}
                              </span>
                              <span>·</span>
                              <span>
                                {pack.track_count}{" "}
                                {pack.track_count === 1 ? "track" : "tracks"}
                              </span>
                              {bpm && (
                                <>
                                  <span>·</span>
                                  <span>{bpm}</span>
                                </>
                              )}
                            </div>
                          </div>
                        </button>
                      );
                    })}
                  </div>
                )}
              </div>
            </aside>

            {/* Right Detail Workspace */}
            <section className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden rounded-lg border border-white/[0.08] bg-[#0d0d10]">
              {!selectedPack ? (
                <div className="flex flex-1 flex-col items-center justify-center gap-2 p-8 text-center text-zinc-500">
                  <Package className="size-10 text-zinc-700" />
                  <p className="text-xs">
                    Select a sample pack or create a new one to package, share, and mix.
                  </p>
                </div>
              ) : (
                <>
                  {/* Pack Hero Header */}
                  <div
                    className={cn(
                      "flex shrink-0 flex-wrap items-start gap-4 border-b border-white/[0.08] bg-gradient-to-br p-4",
                      accentGradient(selectedPack.accent_color)
                    )}
                  >
                    <button
                      type="button"
                      onClick={() => void handlePickCover(selectedPack)}
                      title="Click to set custom pack cover image"
                      className="group relative flex size-24 shrink-0 items-center justify-center overflow-hidden rounded-xl border border-white/15 bg-black/40 shadow-lg"
                    >
                      {artworkUrl(selectedPack.cover_artwork_key) ? (
                        <img
                          src={artworkUrl(selectedPack.cover_artwork_key)!}
                          alt={selectedPack.name}
                          className="size-full object-cover"
                        />
                      ) : (
                        <Package className="size-9 text-zinc-400" />
                      )}
                      <span className="absolute inset-0 flex items-center justify-center bg-black/60 opacity-0 transition-opacity group-hover:opacity-100">
                        <ImagePlus className="size-5 text-white" />
                      </span>
                    </button>

                    <div className="flex min-w-0 flex-1 flex-col gap-2">
                      <div className="flex flex-wrap items-center gap-2">
                        <h2 className="truncate text-lg font-bold text-white">
                          {selectedPack.name}
                        </h2>
                        <Badge variant="secondary" className="h-5 font-mono text-[10px]">
                          v{selectedPack.version}
                        </Badge>
                        {selectedPack.source_kind === "installed_hub" && (
                          <Badge
                            variant="outline"
                            className="h-5 border-sky-500/40 bg-sky-500/15 text-[10px] text-sky-300"
                          >
                            Installed from Hub
                          </Badge>
                        )}
                        {selectedPack.source_kind === "installed_file" && (
                          <Badge
                            variant="outline"
                            className="h-5 border-amber-500/40 bg-amber-500/15 text-[10px] text-amber-300"
                          >
                            Installed .mupack
                          </Badge>
                        )}
                        {selectedPack.published_url && (
                          <Badge
                            variant="outline"
                            className="h-5 border-emerald-500/40 bg-emerald-500/15 text-[10px] text-emerald-300"
                          >
                            Live Online
                          </Badge>
                        )}
                      </div>

                      <div className="text-xs text-zinc-300">
                        by <span className="font-medium text-white">{selectedPack.author}</span>
                        {selectedPack.description && (
                          <span className="ml-2 text-zinc-400">
                            — {selectedPack.description}
                          </span>
                        )}
                      </div>

                      <div className="flex flex-wrap items-center gap-1.5 font-mono text-[11px]">
                        <span className="inline-flex items-center gap-1 rounded bg-black/40 px-2 py-0.5 text-zinc-200 ring-1 ring-white/10">
                          <Layers className="size-3 text-emerald-400" />
                          {selectedPack.loop_count}{" "}
                          {selectedPack.loop_count === 1 ? "sample" : "samples"}
                        </span>
                        <span className="rounded bg-black/40 px-2 py-0.5 text-zinc-200 ring-1 ring-white/10">
                          {selectedPack.track_count}{" "}
                          {selectedPack.track_count === 1 ? "track" : "tracks"}
                        </span>
                        {formatBpmRange(selectedPack.bpm_min, selectedPack.bpm_max) && (
                          <span className="rounded bg-black/40 px-2 py-0.5 text-zinc-200 ring-1 ring-white/10">
                            {formatBpmRange(selectedPack.bpm_min, selectedPack.bpm_max)}
                          </span>
                        )}
                        <span className="rounded bg-black/40 px-2 py-0.5 text-zinc-400 ring-1 ring-white/10">
                          {formatBytes(selectedPack.total_size_bytes)}
                        </span>
                        {selectedPack.camelot_keys.slice(0, 8).map((k) => (
                          <span
                            key={k}
                            className="rounded bg-black/50 px-1.5 py-0.5 font-semibold ring-1 ring-white/10"
                            style={{ color: CAMELOT_COLORS[k] ?? "#d4d4d8" }}
                          >
                            {k}
                          </span>
                        ))}
                      </div>

                      {selectedPack.tags.length > 0 && (
                        <div className="flex flex-wrap gap-1">
                          {selectedPack.tags.map((tag) => (
                            <span
                              key={tag}
                              className="rounded-full bg-white/[0.08] px-2 py-0.5 text-[10px] text-zinc-200"
                            >
                              #{tag}
                            </span>
                          ))}
                        </div>
                      )}

                      {/* Action Buttons */}
                      <div className="mt-1 flex flex-wrap items-center gap-1.5">
                        {selectedPack.published_url ? (
                          <>
                            <Button
                              size="xs"
                              variant="default"
                              onClick={() =>
                                void handleCopyText(
                                  selectedPack.published_url!,
                                  "share link"
                                )
                              }
                              className="gap-1.5 bg-emerald-600 text-white hover:bg-emerald-500"
                            >
                              {copiedLink === selectedPack.published_url ? (
                                <Check className="size-3" />
                              ) : (
                                <Link2 className="size-3" />
                              )}
                              Copy Share Link
                            </Button>

                            {selectedPack.has_publish_token && (
                              <>
                                <Button
                                  size="xs"
                                  variant="outline"
                                  disabled={busyOp !== null}
                                  onClick={() => void handlePublishPack(selectedPack)}
                                  className="gap-1.5"
                                >
                                  <Upload className="size-3" />
                                  Update Online
                                </Button>
                                <Button
                                  size="xs"
                                  variant="outline"
                                  disabled={busyOp !== null}
                                  onClick={() => void handleUnpublishPack(selectedPack)}
                                  className="gap-1.5 text-zinc-300"
                                >
                                  <CloudOff className="size-3" />
                                  Unpublish
                                </Button>
                              </>
                            )}
                          </>
                        ) : (
                          <Button
                            size="xs"
                            variant="default"
                            disabled={busyOp !== null || selectedPack.track_count === 0}
                            onClick={() => void handlePublishPack(selectedPack)}
                            className="gap-1.5"
                          >
                            {busyOp === "publish" ? (
                              <Loader2 className="size-3 animate-spin" />
                            ) : (
                              <Share2 className="size-3" />
                            )}
                            Publish &amp; Share Online
                          </Button>
                        )}

                        <Button
                          size="xs"
                          variant="outline"
                          disabled={busyOp !== null || selectedPack.track_count === 0}
                          onClick={() => void handleExportMupack(selectedPack)}
                          className="gap-1.5"
                        >
                          <FileArchive className="size-3 text-amber-400" />
                          Export .mupack
                        </Button>

                        <Button
                          size="xs"
                          variant="outline"
                          onClick={() => openEditModal(selectedPack)}
                          className="gap-1.5"
                        >
                          <Edit3 className="size-3" />
                          Edit / Tracks
                        </Button>

                        <Button
                          size="xs"
                          variant="destructive"
                          onClick={() => setDeleteTarget(selectedPack)}
                          className="ml-auto gap-1.5"
                        >
                          <Trash2 className="size-3" />
                          Remove
                        </Button>
                      </div>

                      {selectedPack.published_url && (
                        <div className="flex items-center gap-2 rounded-md border border-emerald-500/25 bg-black/40 px-2.5 py-1 font-mono text-[11px] text-emerald-300">
                          <Cloud className="size-3 shrink-0" />
                          <span className="min-w-0 flex-1 truncate">
                            {selectedPack.published_url}
                          </span>
                          <button
                            type="button"
                            onClick={() =>
                              void handleCopyText(selectedPack.published_url!, "share URL")
                            }
                            className="text-zinc-300 hover:text-white"
                            title="Copy share URL"
                          >
                            <Copy className="size-3" />
                          </button>
                        </div>
                      )}
                    </div>
                  </div>

                  {/* Pack Contents Header (Samples / Tracks toggle + Quick-Load Lane) */}
                  <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-white/[0.06] bg-[#111115] px-3 py-1.5">
                    <div className="flex items-center gap-1.5">
                      <div className="flex items-center rounded-md border border-white/[0.08] bg-[#18181d] p-0.5">
                        <button
                          type="button"
                          onClick={() => setDetailView("samples")}
                          className={cn(
                            "flex h-6 items-center gap-1.5 rounded px-2 text-[11px] font-semibold transition-colors",
                            detailView === "samples"
                              ? "bg-[#3b82f6] text-white"
                              : "text-zinc-400 hover:text-white"
                          )}
                        >
                          <Layers className="size-3" />
                          Samples ({selectedPack.loops?.length ?? 0})
                        </button>
                        <button
                          type="button"
                          onClick={() => setDetailView("tracks")}
                          className={cn(
                            "flex h-6 items-center gap-1.5 rounded px-2 text-[11px] font-semibold transition-colors",
                            detailView === "tracks"
                              ? "bg-[#3b82f6] text-white"
                              : "text-zinc-400 hover:text-white"
                          )}
                        >
                          <Music2 className="size-3" />
                          Tracks ({selectedPack.tracks.length})
                        </button>
                      </div>
                    </div>

                    <div className="flex items-center gap-2">
                      {detailView === "samples" && (
                        <div className="flex items-center gap-1.5">
                          <span className="text-[11px] text-zinc-400">Load Lane:</span>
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
                                className="h-6 px-1.5 font-mono text-[10.5px] data-pressed:bg-primary data-pressed:text-primary-foreground"
                                title={`Quick-load target: Lane ${laneIdx + 1}`}
                              >
                                {laneIdx + 1}
                              </ToggleGroupItem>
                            ))}
                          </ToggleGroup>
                        </div>
                      )}
                      <Button
                        size="xs"
                        variant="outline"
                        onClick={() => openEditModal(selectedPack)}
                        className="h-6 gap-1 text-[11px]"
                      >
                        <Plus className="size-3" />
                        Add / Manage Tracks
                      </Button>
                    </div>
                  </div>

                  <div className="min-h-0 flex-1 overflow-auto">
                    {detailView === "samples" ? (
                      (selectedPack.loops?.length ?? 0) === 0 ? (
                        <div className="flex flex-col items-center justify-center gap-2 py-12 text-center text-xs text-zinc-500">
                          <Layers className="size-8 text-zinc-700" />
                          <span>This pack has no samples yet.</span>
                          <span className="max-w-sm text-[11px] text-zinc-500">
                            Right-click any sample in Live View, Sample Picker, Prepare Mode, or
                            Library and choose <strong className="text-zinc-300">Add to Sample Pack</strong>.
                          </span>
                          <Button
                            size="xs"
                            variant="outline"
                            onClick={() => openEditModal(selectedPack)}
                          >
                            Or Add Analyzed Tracks
                          </Button>
                        </div>
                      ) : (
                        <table className="w-full border-collapse text-left text-xs">
                          <thead className="sticky top-0 z-10 bg-[#0d0d10] text-[11px] text-zinc-400">
                            <tr className="h-8 border-b border-white/[0.08]">
                              <th className="w-10 px-2 text-center font-normal">Cue</th>
                              <th className="px-2 font-normal">Sample</th>
                              <th className="w-[26%] px-2 font-normal">Source Track</th>
                              <th className="w-16 px-2 font-normal">BPM</th>
                              <th className="w-16 px-2 font-normal">Key</th>
                              <th className="w-36 px-2 text-right font-normal">Actions</th>
                            </tr>
                          </thead>
                          <tbody>
                            {selectedPack.loops.map((lp, idx) => {
                              const primaryStem = normalizeStemType(lp.stem_type);
                              const stemMeta = STEM_META[primaryStem] ?? STEM_META.instrumental;
                              const activeStems = canonicalizeActiveStems(
                                lp.stem_type,
                                lp.active_stems
                              );
                              const isMultiStem = isMultiStemSelection(lp.stem_type, activeStems);
                              const accent = resolveSampleAccentColor(primaryStem, lp.color);
                              const isPreviewing = cuePreviewLoopId === lp.id;
                              const effectiveBpm = lp.bpm ?? lp.track_bpm;
                              const effectiveKey = lp.camelot_key ?? lp.track_camelot;
                              const keyColor = effectiveKey
                                ? CAMELOT_COLORS[effectiveKey.toUpperCase()]
                                : undefined;
                              const art = artworkUrl(trackArtworkById.get(lp.track_id) ?? null);
                              const beats =
                                lp.end_beat > lp.start_beat
                                  ? lp.end_beat - lp.start_beat
                                  : Math.max(1, lp.bar_count) * 4;
                              const bars = Number((beats / 4).toFixed(2));
                              return (
                                <tr
                                  key={lp.id}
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
                                    "group h-12 border-b border-white/[0.04] transition-colors",
                                    idx % 2 === 0
                                      ? "bg-[#0a0a0d] hover:bg-[#17181f]"
                                      : "bg-[#111116] hover:bg-[#1a1b22]"
                                  )}
                                >
                                  <td className="px-2 text-center">
                                    <Button
                                      size="icon-xs"
                                      variant={isPreviewing ? "default" : "outline"}
                                      onClick={() => void handleToggleLoopCue(lp.id)}
                                      title={
                                        isPreviewing
                                          ? "Stop cue preview"
                                          : "Pre-listen in Headphone Cue"
                                      }
                                    >
                                      {isPreviewing ? (
                                        <Square className="size-2.5 fill-current" />
                                      ) : (
                                        <Headphones className="size-3" />
                                      )}
                                    </Button>
                                  </td>
                                  <td className="max-w-0 px-2">
                                    <div className="flex min-w-0 items-center gap-2">
                                      {art ? (
                                        <img
                                          src={art}
                                          alt={lp.track_title}
                                          className="size-8 shrink-0 rounded object-cover ring-1 ring-white/10"
                                        />
                                      ) : (
                                        <div className="flex size-8 shrink-0 items-center justify-center rounded bg-zinc-800 text-zinc-500">
                                          <Music2 className="size-3.5" />
                                        </div>
                                      )}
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
                                            className="truncate font-medium text-zinc-100"
                                            title={lp.label}
                                          >
                                            {lp.label}
                                          </span>
                                          <span className="shrink-0 font-mono text-[10px] text-zinc-500">
                                            {lp.play_mode === "one_shot" ? "1-SHOT" : `${bars}b`}
                                          </span>
                                        </div>
                                        {lp.lyrics_text && (
                                          <div
                                            className="truncate text-[11px] text-purple-300/90"
                                            title={lp.lyrics_text}
                                          >
                                            “{lp.lyrics_text}”
                                          </div>
                                        )}
                                      </div>
                                    </div>
                                  </td>
                                  <td className="max-w-0 px-2">
                                    <div
                                      className="truncate text-zinc-200"
                                      title={lp.track_title}
                                    >
                                      {lp.track_title}
                                    </div>
                                    {lp.track_artist && (
                                      <div
                                        className="truncate text-[11px] text-zinc-400"
                                        title={lp.track_artist}
                                      >
                                        {lp.track_artist}
                                      </div>
                                    )}
                                  </td>
                                  <td className="px-2 font-mono text-zinc-200">
                                    {effectiveBpm ? Math.round(effectiveBpm) : "—"}
                                  </td>
                                  <td
                                    className="px-2 font-mono font-semibold"
                                    style={{ color: keyColor }}
                                  >
                                    {effectiveKey ?? "—"}
                                  </td>
                                  <td className="px-2 text-right">
                                    <div className="flex items-center justify-end gap-1">
                                      <Button
                                        size="xs"
                                        onClick={() =>
                                          void handleLoadPackLoopToLane(lp, effectiveTargetLane)
                                        }
                                        className="h-6 px-2 font-mono text-[10.5px]"
                                        title={`Load into Lane ${effectiveTargetLane + 1}`}
                                      >
                                        → L{effectiveTargetLane + 1}
                                      </Button>
                                      {isSetClipOnlyTrack(lp.track_id) ? (
                                        onEditSample ? (
                                          <button
                                            type="button"
                                            onClick={() => onEditSample(lp.id, lp.track_id)}
                                            className="flex size-6 items-center justify-center rounded border border-white/10 bg-white/[0.04] text-zinc-400 hover:bg-white/10 hover:text-white"
                                            title="Open sample in Sample Editor (imported Sample Set clips don't include full-song stems for Prepare Mode)"
                                          >
                                            <Sliders className="size-3" />
                                          </button>
                                        ) : (
                                          <button
                                            type="button"
                                            disabled
                                            className="flex size-6 cursor-not-allowed items-center justify-center rounded border border-white/10 bg-white/[0.02] text-zinc-600 opacity-50"
                                            title="Imported Sample Set clips don't include full-song stems for Prepare Mode — open them in Sample Editor instead."
                                          >
                                            <Wand2 className="size-3" />
                                          </button>
                                        )
                                      ) : (
                                        <button
                                          type="button"
                                          onClick={() => onOpenPrep(lp.track_id)}
                                          className="flex size-6 items-center justify-center rounded border border-white/10 bg-white/[0.04] text-zinc-400 hover:bg-white/10 hover:text-white"
                                          title="Open song in Prepare Mode"
                                        >
                                          <Wand2 className="size-3" />
                                        </button>
                                      )}
                                      <button
                                        type="button"
                                        onClick={() =>
                                          void handleRemoveLoopFromSelectedPack(
                                            selectedPack.id,
                                            lp
                                          )
                                        }
                                        className="flex size-6 items-center justify-center rounded text-zinc-500 hover:bg-red-500/15 hover:text-red-400"
                                        title="Remove sample from this pack"
                                      >
                                        <X className="size-3" />
                                      </button>
                                    </div>
                                  </td>
                                </tr>
                              );
                            })}
                          </tbody>
                        </table>
                      )
                    ) : selectedPack.tracks.length === 0 ? (
                      <div className="flex flex-col items-center justify-center gap-2 py-12 text-center text-xs text-zinc-500">
                        <Music2 className="size-8 text-zinc-700" />
                        <span>This pack has no tracks yet.</span>
                        <Button
                          size="xs"
                          variant="outline"
                          onClick={() => openEditModal(selectedPack)}
                        >
                          Add Analyzed Tracks
                        </Button>
                      </div>
                    ) : (
                      <table className="w-full border-collapse text-left text-xs">
                        <thead className="sticky top-0 z-10 bg-[#0d0d10] text-[11px] text-zinc-400">
                          <tr className="h-8 border-b border-white/[0.08]">
                            <th className="w-10 px-2 text-center font-normal">#</th>
                            <th className="w-11 px-1.5 font-normal" />
                            <th className="px-2 font-normal">Track</th>
                            <th className="w-16 px-2 font-normal">BPM</th>
                            <th className="w-16 px-2 font-normal">Key</th>
                            <th className="w-16 px-2 font-normal">Time</th>
                            <th className="w-16 px-2 font-normal">Loops</th>
                            <th className="w-56 px-2 text-right font-normal">Load to Deck</th>
                          </tr>
                        </thead>
                        <tbody>
                          {selectedPack.tracks.map((trk, idx) => {
                            const isPlaying =
                              trackPreviewPlaying && trackPreviewTrackId === trk.id;
                            const art = artworkUrl(trk.artwork_key);
                            const keyColor = trk.camelot_key
                              ? CAMELOT_COLORS[trk.camelot_key.toUpperCase()]
                              : undefined;
                            return (
                              <tr
                                key={trk.id}
                                className={cn(
                                  "group h-12 border-b border-white/[0.04] transition-colors",
                                  idx % 2 === 0
                                    ? "bg-[#0a0a0d] hover:bg-[#17181f]"
                                    : "bg-[#111116] hover:bg-[#1a1b22]"
                                )}
                              >
                                <td className="px-2 text-center font-mono text-zinc-400">
                                  <button
                                    type="button"
                                    onClick={() => void handleToggleTrackPreview(trk.id)}
                                    className="mx-auto flex size-6 items-center justify-center rounded-full hover:bg-white/10"
                                    title={isPlaying ? "Stop preview" : "Preview stems"}
                                  >
                                    {isPlaying ? (
                                      <Pause className="size-3.5 fill-current text-sky-400" />
                                    ) : (
                                      <>
                                        <span className="group-hover:hidden">{idx + 1}</span>
                                        <Play className="hidden size-3.5 fill-current text-white group-hover:block" />
                                      </>
                                    )}
                                  </button>
                                </td>
                                <td className="px-1.5">
                                  {art ? (
                                    <img
                                      src={art}
                                      alt={trk.title}
                                      className="size-8 rounded object-cover ring-1 ring-white/10"
                                    />
                                  ) : (
                                    <div className="flex size-8 items-center justify-center rounded bg-zinc-800 text-zinc-500">
                                      <Music2 className="size-3.5" />
                                    </div>
                                  )}
                                </td>
                                <td className="max-w-0 px-2">
                                  <div className="truncate font-medium text-zinc-100">
                                    {trk.title}
                                  </div>
                                  {trk.artist && (
                                    <div className="truncate text-[11px] text-zinc-400">
                                      {trk.artist}
                                    </div>
                                  )}
                                </td>
                                <td className="px-2 font-mono text-zinc-200">
                                  {trk.avg_bpm ? Math.round(trk.avg_bpm) : "—"}
                                </td>
                                <td
                                  className="px-2 font-mono font-semibold"
                                  style={{ color: keyColor }}
                                >
                                  {trk.camelot_key ?? "—"}
                                </td>
                                <td className="px-2 font-mono text-zinc-400">
                                  {formatDuration(trk.duration_sec)}
                                </td>
                                <td className="px-2 font-mono text-zinc-300">
                                  {trk.loop_count}
                                </td>
                                <td className="px-2 text-right">
                                  <div className="flex items-center justify-end gap-1">
                                    {visibleLaneBlocks.map((b) => (
                                      <button
                                        key={b.startLane}
                                        type="button"
                                        onClick={() =>
                                          void handleLoadTrackToLanes(
                                            b.startLane,
                                            b.label,
                                            trk.id,
                                            trk.title
                                          )
                                        }
                                        className="h-6 rounded border border-white/10 bg-white/[0.05] px-1.5 font-mono text-[10px] font-semibold text-zinc-200 transition-colors hover:border-sky-500/60 hover:bg-sky-600 hover:text-white"
                                        title={`Load 3 stems into Lanes ${b.label}`}
                                      >
                                        L{b.label}
                                      </button>
                                    ))}
                                    <button
                                      type="button"
                                      disabled={isSetClipOnlyTrack(trk.id)}
                                      onClick={() => onOpenPrep(trk.id)}
                                      className={cn(
                                        "flex size-6 items-center justify-center rounded border border-white/10 bg-white/[0.04] text-zinc-400 hover:bg-white/10 hover:text-white",
                                        isSetClipOnlyTrack(trk.id) &&
                                          "cursor-not-allowed opacity-45 hover:bg-white/[0.04] hover:text-zinc-400"
                                      )}
                                      title={
                                        isSetClipOnlyTrack(trk.id)
                                          ? "Imported Sample Set clips don't include full-song stems for Prepare Mode — open them in Sample Editor instead."
                                          : "Open in Prep / Loop Editor"
                                      }
                                    >
                                      <Wand2 className="size-3" />
                                    </button>
                                    <button
                                      type="button"
                                      onClick={async () => {
                                        try {
                                          await api.removeTrackFromSamplePack(
                                            selectedPack.id,
                                            trk.id
                                          );
                                          onRefreshLibrary();
                                        } catch (e) {
                                          onNotify(`Remove failed: ${String(e)}`);
                                        }
                                      }}
                                      className="flex size-6 items-center justify-center rounded text-zinc-500 hover:bg-red-500/15 hover:text-red-400"
                                      title="Remove track from this pack"
                                    >
                                      <X className="size-3" />
                                    </button>
                                  </div>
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
        ) : (
          /* Discover & Install Hub Tab */
          <div className="flex min-h-0 flex-1 flex-col gap-2.5 overflow-hidden">
            {/* Install from Link + Search Toolbar */}
            <div className="flex shrink-0 flex-wrap items-center gap-2 rounded-lg border border-white/[0.08] bg-[#111116] p-2.5">
              <div className="flex min-w-[260px] flex-1 items-center gap-1.5">
                <div className="relative flex-1">
                  <Link2 className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-sky-400" />
                  <Input
                    value={installLinkInput}
                    onChange={(e) => setInstallLinkInput(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        void handleInspectHubLink(installLinkInput);
                      }
                    }}
                    placeholder={
                      hubUrl
                        ? `Paste share link (${hubUrl}/pack/... or manifest URL) or ID...`
                        : "Paste a pack/set manifest share URL or pack ID..."
                    }
                    className="h-8 bg-[#0b0b0e] pl-8 text-xs"
                  />
                </div>
                <Button
                  size="xs"
                  disabled={!installLinkInput.trim() || busyOp !== null}
                  onClick={() => void handleInspectHubLink(installLinkInput)}
                  className="h-8 gap-1.5 px-3"
                >
                  {busyOp === "inspect" ? (
                    <Loader2 className="size-3 animate-spin" />
                  ) : (
                    <Download className="size-3" />
                  )}
                  Inspect / Install
                </Button>
              </div>

              <div className="relative w-60">
                <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-zinc-500" />
                <Input
                  value={hubQuery}
                  onChange={(e) => setHubQuery(e.target.value)}
                  placeholder="Search your online packs..."
                  className="h-8 bg-[#0b0b0e] pl-8 text-xs"
                />
              </div>

              <Button
                size="icon-xs"
                variant="outline"
                onClick={() => void fetchHubCatalog(hubQuery)}
                disabled={hubLoading}
                className="size-8"
                title="Refresh Online Packs"
              >
                <RefreshCw className={cn("size-3.5", hubLoading && "animate-spin")} />
              </Button>
            </div>

            {/* Hub Catalog Grid */}
            <div className="min-h-0 flex-1 overflow-y-auto rounded-lg border border-white/[0.08] bg-[#0b0b0e] p-3">
              {!cloudConfigured && !hubLoading ? (
                <div className="flex flex-col items-center justify-center gap-2.5 py-16 text-center">
                  <Globe className="size-9 text-sky-400/70" />
                  <div className="text-xs font-semibold text-zinc-200">
                    Connect Your Own Vercel Blob Key
                  </div>
                  <div className="max-w-md text-[11px] leading-relaxed text-zinc-400">
                    Online Sample Packs use your own Vercel Blob store (no central server). Add your{" "}
                    <code className="rounded bg-white/[0.06] px-1 py-0.5 font-mono text-[10px] text-sky-300">
                      BLOB_READ_WRITE_TOKEN
                    </code>{" "}
                    in <strong className="text-zinc-200">Settings → Cloud Storage</strong> to
                    publish and browse your cloud packs — or paste any direct share link above to
                    install a pack.
                  </div>
                </div>
              ) : hubError ? (
                <div className="flex flex-col items-center justify-center gap-2 py-14 text-center">
                  <CloudOff className="size-8 text-red-400" />
                  <div className="text-xs font-medium text-red-300">
                    Could not reach Cloud Storage{hubUrl ? ` (${hubUrl})` : ""}
                  </div>
                  <div className="max-w-md font-mono text-[11px] text-zinc-500">
                    {hubError}
                  </div>
                  <Button
                    size="xs"
                    variant="outline"
                    onClick={() => void fetchHubCatalog(hubQuery)}
                  >
                    Retry
                  </Button>
                </div>
              ) : hubLoading && hubPacks.length === 0 ? (
                <div className="flex items-center justify-center gap-2 py-16 text-xs text-zinc-400">
                  <Loader2 className="size-4 animate-spin text-sky-400" />
                  Loading online sample packs...
                </div>
              ) : hubPacks.length === 0 ? (
                <div className="flex flex-col items-center justify-center gap-2 py-16 text-center text-xs text-zinc-400">
                  <Globe className="size-9 text-zinc-700" />
                  <span>No online packs published in your store yet.</span>
                  <span className="text-[11px] text-zinc-500">
                    Publish one of your local packs from My Packs to share it via your Vercel Blob
                    store{hubUrl ? ` (${hubUrl})` : ""}.
                  </span>
                </div>
              ) : (
                <div className="grid grid-cols-[repeat(auto-fill,minmax(min(100%,320px),1fr))] gap-4">
                  {hubPacks.map((pack) => {
                    const installedLocal = installedByPublishedId.get(pack.id);
                    const bpm = formatBpmRange(pack.bpm_min, pack.bpm_max);
                    const shareUrl =
                      (hubUrl ? `${hubUrl}/pack/${pack.id}` : null) ??
                      pack.manifest_url ??
                      pack.id;
                    const previewTracks = pack.tracks_preview.slice(0, 3);
                    const remainingTrackCount =
                      Math.max(pack.track_count, pack.tracks_preview.length) -
                      previewTracks.length;

                    return (
                      <div
                        key={pack.id}
                        className="group flex flex-col overflow-hidden rounded-xl border border-white/[0.08] bg-[#121218] transition-colors hover:border-sky-500/40"
                      >
                        <div
                          role="button"
                          tabIndex={0}
                          onClick={() => {
                            if (busyOp === null) void handleInspectHubLink(pack.id);
                          }}
                          onKeyDown={(e) => {
                            if (
                              busyOp === null &&
                              (e.key === "Enter" || e.key === " ")
                            ) {
                              e.preventDefault();
                              void handleInspectHubLink(pack.id);
                            }
                          }}
                          title="Inspect pack tracks"
                          className={cn(
                            "relative aspect-video w-full cursor-pointer overflow-hidden bg-gradient-to-br focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-sky-500/60",
                            accentGradient(pack.accent_color)
                          )}
                        >
                          {pack.cover_url ? (
                            <img
                              src={pack.cover_url}
                              alt={pack.name}
                              className="size-full object-cover object-[50%_20%] transition-transform duration-300 group-hover:scale-[1.03]"
                            />
                          ) : pack.tracks_preview.some((t) => t.artwork_url) ? (
                            <div className="grid size-full grid-cols-2 grid-rows-2 gap-0.5 bg-black/30">
                              {pack.tracks_preview.slice(0, 4).map((t) =>
                                t.artwork_url ? (
                                  <img
                                    key={t.track_key}
                                    src={t.artwork_url}
                                    alt=""
                                    className="size-full object-cover transition-transform duration-300 group-hover:scale-[1.03]"
                                  />
                                ) : (
                                  <div
                                    key={t.track_key}
                                    className="flex size-full items-center justify-center bg-black/40 text-zinc-500"
                                  >
                                    <Music2 className="size-6" />
                                  </div>
                                )
                              )}
                            </div>
                          ) : (
                            <div className="flex size-full items-center justify-center">
                              <Package className="size-11 text-zinc-500/80" />
                            </div>
                          )}
                          <div className="pointer-events-none absolute inset-x-0 bottom-0 h-10 bg-gradient-to-t from-[#121218]/90 via-[#121218]/25 to-transparent" />
                          {installedLocal && (
                            <span className="pointer-events-none absolute top-2.5 left-2.5 inline-flex items-center gap-1 rounded-full bg-emerald-600/90 px-2 py-0.5 text-[10px] font-semibold text-white shadow-sm ring-1 ring-black/20 backdrop-blur-md">
                              <Check className="size-3" />
                              Installed
                            </span>
                          )}
                          <span className="pointer-events-none absolute top-2.5 right-2.5 rounded-full bg-black/65 px-2 py-0.5 font-mono text-[10px] font-semibold text-zinc-100 ring-1 ring-white/15 backdrop-blur-md">
                            {pack.track_count}{" "}
                            {pack.track_count === 1 ? "track" : "tracks"}
                          </span>
                        </div>

                        <div className="flex flex-1 flex-col gap-2 p-3.5">
                          <div>
                            <div className="truncate text-[15px] font-bold tracking-tight text-white">
                              {pack.name}
                            </div>
                            <div className="text-[11px] text-zinc-400">
                              by {pack.author}
                            </div>
                            {pack.description && (
                              <p className="mt-1 line-clamp-2 text-[11.5px] leading-snug text-zinc-400">
                                {pack.description}
                              </p>
                            )}
                          </div>

                          <div className="flex flex-wrap items-center gap-1.5 font-mono text-[10.5px]">
                            {bpm && (
                              <span className="rounded-md bg-white/[0.06] px-1.5 py-0.5 text-zinc-200">
                                {bpm}
                              </span>
                            )}
                            <span className="inline-flex items-center gap-1 rounded-md bg-white/[0.06] px-1.5 py-0.5 text-zinc-300">
                              <Layers className="size-3 text-emerald-400" />
                              {pack.loop_count} loops
                            </span>
                            <span className="rounded-md bg-white/[0.06] px-1.5 py-0.5 text-zinc-400">
                              {formatBytes(pack.total_size_bytes)}
                            </span>
                          </div>

                          {previewTracks.length > 0 && (
                            <div className="flex flex-wrap items-center gap-1">
                              {previewTracks.map((t) => (
                                <span
                                  key={t.track_key}
                                  className="max-w-[130px] truncate rounded border border-white/[0.07] bg-black/35 px-1.5 py-0.5 text-[10px] text-zinc-300"
                                >
                                  {t.title}
                                </span>
                              ))}
                              {remainingTrackCount > 0 && (
                                <span className="rounded bg-white/[0.04] px-1.5 py-0.5 font-mono text-[10px] text-zinc-400">
                                  +{remainingTrackCount} more
                                </span>
                              )}
                            </div>
                          )}

                          <div className="mt-auto flex items-center gap-1.5 border-t border-white/[0.06] pt-2.5">
                            <Button
                              size="xs"
                              variant={installedLocal ? "secondary" : "default"}
                              disabled={busyOp !== null}
                              onClick={() => void handleQuickInstallHubPack(pack.id)}
                              className="flex-1 gap-1.5"
                            >
                              <Download className="size-3" />
                              {installedLocal ? "Re-install" : "Install Pack"}
                            </Button>
                            <Button
                              size="xs"
                              variant="outline"
                              disabled={busyOp !== null}
                              onClick={() => void handleInspectHubLink(pack.id)}
                            >
                              Tracks
                            </Button>
                            <Button
                              size="icon-xs"
                              variant="outline"
                              onClick={() => void handleCopyText(shareUrl, "share link")}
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
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          </div>
        )}

        {/* Create / Edit Sample Pack Modal */}
        <Dialog open={editorOpen} onOpenChange={setEditorOpen}>
          <DialogContent className="sm:max-w-xl">
            <DialogHeader>
              <DialogTitle>
                {editingPackId ? "Edit Sample Pack" : "Create Sample Pack"}
              </DialogTitle>
              <DialogDescription>
                Bundle multiple analyzed multi-stem tracks into a portable, shareable
                Sample Pack.
              </DialogDescription>
            </DialogHeader>

            <div className="grid gap-3">
              <div className="grid grid-cols-2 gap-2.5">
                <div className="space-y-1">
                  <Label className="text-xs">Pack Name *</Label>
                  <Input
                    value={formName}
                    onChange={(e) => setFormName(e.target.value)}
                    placeholder="e.g. Peak Hour Drums"
                    className="h-8 text-xs"
                  />
                </div>
                <div className="space-y-1">
                  <Label className="text-xs">Author / DJ Name</Label>
                  <Input
                    value={formAuthor}
                    onChange={(e) => setFormAuthor(e.target.value)}
                    placeholder="e.g. Your DJ Name"
                    className="h-8 text-xs"
                  />
                </div>
              </div>

              <div className="space-y-1">
                <Label className="text-xs">Description</Label>
                <Textarea
                  value={formDescription}
                  onChange={(e) => setFormDescription(e.target.value)}
                  placeholder="Describe the vibe, stems, BPM range, or mashup tips..."
                  className="min-h-[60px] text-xs"
                />
              </div>

              <div className="grid grid-cols-3 gap-2.5">
                <div className="col-span-2 space-y-1">
                  <Label className="text-xs">Tags (comma separated)</Label>
                  <Input
                    value={formTags}
                    onChange={(e) => setFormTags(e.target.value)}
                    placeholder="french-house, disco, vocals, stems"
                    className="h-8 text-xs"
                  />
                </div>
                <div className="space-y-1">
                  <Label className="text-xs">Version</Label>
                  <Input
                    value={formVersion}
                    onChange={(e) => setFormVersion(e.target.value)}
                    placeholder="1.0.0"
                    className="h-8 font-mono text-xs"
                  />
                </div>
              </div>

              <div className="flex items-center gap-2">
                <Label className="text-xs">Accent</Label>
                <div className="flex items-center gap-1.5">
                  {ACCENT_OPTIONS.map((a) => (
                    <button
                      key={a.id}
                      type="button"
                      title={a.label}
                      onClick={() => setFormAccent(a.id)}
                      className={cn(
                        "size-5 rounded-full transition-transform hover:scale-110",
                        formAccent === a.id &&
                          "ring-2 ring-white ring-offset-2 ring-offset-popover"
                      )}
                      style={{ backgroundColor: a.swatch }}
                    />
                  ))}
                </div>
              </div>

              {/* Analyzed Track Picker */}
              <div className="space-y-1.5">
                <div className="flex items-center justify-between">
                  <Label className="text-xs">
                    Included Analyzed Tracks ({formTrackIds.length} selected)
                  </Label>
                  <Input
                    value={trackFilter}
                    onChange={(e) => setTrackFilter(e.target.value)}
                    placeholder="Filter ready tracks..."
                    className="h-7 w-48 text-xs"
                  />
                </div>

                <ScrollArea className="h-48 rounded-lg border border-border bg-background/60 p-1.5">
                  {filteredReadyTracks.length === 0 ? (
                    <div className="py-10 text-center text-xs text-muted-foreground">
                      No analyzed tracks available. Analyze tracks in Library first!
                    </div>
                  ) : (
                    <div className="flex flex-col gap-1">
                      {filteredReadyTracks.map((trk) => {
                        const checked = formTrackIds.includes(trk.id);
                        return (
                          <button
                            key={trk.id}
                            type="button"
                            onClick={() =>
                              setFormTrackIds((prev) =>
                                prev.includes(trk.id)
                                  ? prev.filter((id) => id !== trk.id)
                                  : [...prev, trk.id]
                              )
                            }
                            className={cn(
                              "flex items-center gap-2 rounded-md border px-2 py-1.5 text-left text-xs transition-colors",
                              checked
                                ? "border-sky-500/60 bg-sky-500/15 text-white"
                                : "border-transparent bg-card/60 text-zinc-300 hover:bg-card"
                            )}
                          >
                            <span
                              className={cn(
                                "flex size-4 shrink-0 items-center justify-center rounded border",
                                checked
                                  ? "border-sky-400 bg-sky-500 text-white"
                                  : "border-zinc-600"
                              )}
                            >
                              {checked && <Check className="size-3" />}
                            </span>
                            <div className="min-w-0 flex-1">
                              <div className="truncate font-medium">{trk.title}</div>
                              {trk.artist && (
                                <div className="truncate text-[10.5px] text-zinc-400">
                                  {trk.artist}
                                </div>
                              )}
                            </div>
                            <span className="font-mono text-[10.5px] text-zinc-400">
                              {trk.avg_bpm ? `${Math.round(trk.avg_bpm)} BPM` : ""}
                            </span>
                            {trk.camelot_key && (
                              <span
                                className="font-mono text-[10.5px] font-semibold"
                                style={{
                                  color: CAMELOT_COLORS[trk.camelot_key.toUpperCase()],
                                }}
                              >
                                {trk.camelot_key}
                              </span>
                            )}
                          </button>
                        );
                      })}
                    </div>
                  )}
                </ScrollArea>
              </div>
            </div>

            <DialogFooter>
              <Button variant="outline" onClick={() => setEditorOpen(false)}>
                Cancel
              </Button>
              <Button
                disabled={!formName.trim() || busyOp !== null}
                onClick={() => void handleSaveEditor()}
              >
                {editingPackId ? "Save Changes" : "Create Pack"}
              </Button>
            </DialogFooter>
          </DialogContent>
        </Dialog>

        {/* Inspect & Install Preview Dialog (works for both Hub packs & local .mupack files) */}
        <Dialog
          open={inspectPreview !== null}
          onOpenChange={(open) => {
            if (!open) setInspectPreview(null);
          }}
        >
          <DialogContent className="sm:max-w-xl">
            {inspectPreview && (() => {
              const manifest =
                inspectPreview.kind === "hub"
                  ? inspectPreview.detail.manifest
                  : inspectPreview.manifest;
              const totalBytes = manifest.tracks.reduce(
                (acc, t) => acc + t.stems.reduce((s, st) => s + st.size_bytes, 0),
                0
              );
              const totalLoops = manifest.tracks.reduce(
                (acc, t) => acc + t.loops.filter((l) => !l.is_hidden).length,
                0
              );
              return (
                <>
                  <DialogHeader>
                    <DialogTitle className="flex items-center gap-2">
                      <Disc3 className="size-4 text-sky-400" />
                      {manifest.name}
                    </DialogTitle>
                    <DialogDescription>
                      by {manifest.author || "Unknown DJ"} · v{manifest.version} ·{" "}
                      {manifest.tracks.length} tracks · {totalLoops} loops ·{" "}
                      {formatBytes(totalBytes)}
                    </DialogDescription>
                  </DialogHeader>

                  {manifest.description && (
                    <p className="text-xs text-zinc-300">{manifest.description}</p>
                  )}

                  <ScrollArea className="max-h-72 rounded-lg border border-border bg-background/60 p-2">
                    <div className="flex flex-col gap-1.5">
                      {manifest.tracks.map((trk, i) => {
                        const camColor = trk.camelot_key
                          ? CAMELOT_COLORS[trk.camelot_key.toUpperCase()]
                          : undefined;
                        return (
                          <div
                            key={`${trk.track_key}_${i}`}
                            className="flex items-center gap-2.5 rounded-md border border-white/[0.06] bg-card px-2.5 py-2 text-xs"
                          >
                            <span className="w-5 font-mono text-[11px] text-zinc-500">
                              {i + 1}
                            </span>
                            <div className="min-w-0 flex-1">
                              <div className="truncate font-semibold text-zinc-100">
                                {trk.title}
                              </div>
                              <div className="truncate text-[11px] text-zinc-400">
                                {trk.artist || "Unknown Artist"} ·{" "}
                                {trk.loops.filter((l) => !l.is_hidden).length} loops ·{" "}
                                {trk.stems.length} stems
                              </div>
                            </div>
                            {trk.avg_bpm && (
                              <span className="font-mono text-[11px] text-zinc-300">
                                {Math.round(trk.avg_bpm)} BPM
                              </span>
                            )}
                            {trk.camelot_key && (
                              <span
                                className="font-mono text-[11px] font-semibold"
                                style={{ color: camColor }}
                              >
                                {trk.camelot_key}
                              </span>
                            )}
                          </div>
                        );
                      })}
                    </div>
                  </ScrollArea>

                  <DialogFooter>
                    <Button variant="outline" onClick={() => setInspectPreview(null)}>
                      Close
                    </Button>
                    <Button
                      disabled={busyOp !== null}
                      onClick={() => void handleInstallFromPreview()}
                      className="gap-1.5"
                    >
                      {busyOp === "install" ? (
                        <Loader2 className="size-3.5 animate-spin" />
                      ) : (
                        <Download className="size-3.5" />
                      )}
                      {inspectPreview.kind === "hub" &&
                      inspectPreview.detail.installed_pack_id
                        ? "Re-install Pack"
                        : "Install Pack"}
                    </Button>
                  </DialogFooter>
                </>
              );
            })()}
          </DialogContent>
        </Dialog>

        {/* Remove / Uninstall Confirmation Dialog */}
        <Dialog
          open={deleteTarget !== null}
          onOpenChange={(open) => {
            if (!open) setDeleteTarget(null);
          }}
        >
          <DialogContent className="sm:max-w-md">
            <DialogHeader>
              <DialogTitle>Remove Sample Pack</DialogTitle>
              <DialogDescription>
                Remove “{deleteTarget?.name}” from your Sample Packs?
              </DialogDescription>
            </DialogHeader>
            <DialogFooter className="flex-col sm:flex-row">
              <Button variant="outline" onClick={() => setDeleteTarget(null)}>
                Cancel
              </Button>
              <Button
                variant="secondary"
                disabled={busyOp !== null}
                onClick={() => void handleDeletePack(false)}
              >
                Remove Pack Only
              </Button>
              {deleteTarget && deleteTarget.source_kind !== "local" && (
                <Button
                  variant="destructive"
                  disabled={busyOp !== null}
                  onClick={() => void handleDeletePack(true)}
                >
                  Uninstall + Delete Tracks
                </Button>
              )}
            </DialogFooter>
          </DialogContent>
        </Dialog>

        {/* Right-click Sample Row Context Menu inside Sample Packs */}
        <DropdownMenu
          open={Boolean(sampleContextMenu && sampleContextMenuAnchor && selectedPack)}
          onOpenChange={(open) => {
            if (!open) setSampleContextMenu(null);
          }}
        >
          {sampleContextMenu && sampleContextMenuAnchor && selectedPack && (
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
                  void handleLoadPackLoopToLane(lp, effectiveTargetLane);
                }}
              >
                <Plus className="size-3.5 text-sky-400" />
                <span>Load → Lane {effectiveTargetLane + 1}</span>
              </DropdownMenuItem>
              <DropdownMenuItem
                onClick={() => {
                  const lp = sampleContextMenu.loop;
                  setSampleContextMenu(null);
                  void handleToggleLoopCue(lp.id);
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
              <DropdownMenuSeparator />
              <DropdownMenuItem
                variant="destructive"
                onClick={() => {
                  const lp = sampleContextMenu.loop;
                  const packId = selectedPack.id;
                  setSampleContextMenu(null);
                  void handleRemoveLoopFromSelectedPack(packId, lp);
                }}
              >
                <Trash2 className="size-3.5" />
                <span>Remove from “{selectedPack.name}”</span>
              </DropdownMenuItem>
            </DropdownMenuContent>
          )}
        </DropdownMenu>

        {/* Smart Sample Set URL Import Dialog (when user pastes a /set/ URL here) */}
        <ImportSampleSetDialog
          open={inspectSetDetail !== null}
          onOpenChange={(open) => {
            if (!open) setInspectSetDetail(null);
          }}
          initialDetail={inspectSetDetail}
          onImported={(installed, loadedIntoBank) => {
            setInspectSetDetail(null);
            setInstallLinkInput("");
            if (loadedIntoBank) {
              onActiveSetChange?.(installed.id);
            }
            onRefreshLibrary();
            onNotify(
              loadedIntoBank
                ? `Imported & loaded Sample Set "${installed.name}"!`
                : `Imported Sample Set "${installed.name}"!`
            );
          }}
          onNotify={onNotify}
        />
      </div>
    );
  }
);
