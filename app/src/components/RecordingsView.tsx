import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowDown,
  ArrowUp,
  CircleDot,
  FolderOpen,
  Loader2,
  MoreHorizontal,
  Pause,
  Pencil,
  Play,
  RefreshCw,
  Search,
  Square,
  Trash2,
  Wand2,
  X,
} from "lucide-react";
import { api } from "@/api";
import { Led } from "@/components/audio-ui/led";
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
import { parseArrowDirection, stepListIndex } from "@/lib/keyboardSelection";
import { hasOpenOverlay, isTextEntryTarget } from "@/lib/keyboardShortcuts";
import { liveMeters } from "@/lib/liveMeters";
import { cn } from "@/lib/utils";
import type { RecordingDto } from "@/types";

interface RecordingsViewProps {
  isActive?: boolean;
  recordings: RecordingDto[];
  loading: boolean;
  recording: boolean;
  trackPreviewTrackId: string | null;
  trackPreviewPlaying: boolean;
  trackPreviewDurationSec: number;
  onRefreshRecordings: () => void;
  onOpenSongForPrepare?: (filePath: string) => void;
  onNotify: (msg: string) => void;
  dockControls?: React.ReactNode;
}

type SortField = "title" | "format" | "duration" | "size" | "created";
type SortDir = "asc" | "desc";

const SORT_COLLATOR = new Intl.Collator(undefined, { sensitivity: "base" });

function formatDuration(sec: number): string {
  if (!Number.isFinite(sec) || sec <= 0) return "00:00";
  const total = Math.floor(sec);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) {
    return `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  }
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "—";
  const units = ["B", "KB", "MB", "GB"];
  let val = bytes;
  let idx = 0;
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024;
    idx++;
  }
  return `${val >= 100 || idx === 0 ? val.toFixed(0) : val.toFixed(1)} ${units[idx]}`;
}

function formatDateTime(iso: string | null): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  const dd = String(d.getDate()).padStart(2, "0");
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const yyyy = d.getFullYear();
  const hh = String(d.getHours()).padStart(2, "0");
  const min = String(d.getMinutes()).padStart(2, "0");
  return `${dd}/${mm}/${yyyy} ${hh}:${min}`;
}

/** Live elapsed timer for an active recording row (subscribes to liveMeters without re-rendering table). */
const LiveRecordingDuration: React.FC<{ fallbackSec: number }> = React.memo(({ fallbackSec }) => {
  const [sec, setSec] = useState(() => {
    const live = liveMeters.getClockSnapshot().recording_sec;
    return live > 0 ? live : fallbackSec;
  });

  useEffect(() => {
    return liveMeters.subscribeClock((snap) => {
      const next = Math.floor(snap.recording_sec);
      setSec((prev) => (Math.floor(prev) === next ? prev : snap.recording_sec));
    });
  }, []);

  return <span className="text-rose-300">{formatDuration(sec)}</span>;
});

/** Compact audition scrubber bar synced to liveMeters when previewing a recording. */
const RecordingPreviewBar: React.FC<{
  item: RecordingDto;
  playing: boolean;
  durationSec: number;
  onTogglePlay: () => void;
  onStop: () => void;
  onSeek: (sec: number) => void;
}> = React.memo(({ item, playing, durationSec, onTogglePlay, onStop, onSeek }) => {
  const [posSec, setPosSec] = useState(
    () => liveMeters.getPlayheadSnapshot().track_preview_position_sec
  );
  const trackRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    setPosSec(liveMeters.getPlayheadSnapshot().track_preview_position_sec);
    return liveMeters.subscribePlayhead((snap) => {
      setPosSec((prev) =>
        Math.abs(prev - snap.track_preview_position_sec) < 0.05
          ? prev
          : snap.track_preview_position_sec
      );
    });
  }, [item.file_path]);

  const totalSec = durationSec > 0 ? durationSec : item.duration_sec;
  const pct = totalSec > 0 ? Math.min(100, Math.max(0, (posSec / totalSec) * 100)) : 0;

  const handleScrub = (e: React.MouseEvent<HTMLDivElement>) => {
    const el = trackRef.current;
    if (!el || totalSec <= 0) return;
    const rect = el.getBoundingClientRect();
    const ratio = Math.min(1, Math.max(0, (e.clientX - rect.left) / Math.max(1, rect.width)));
    const nextSec = ratio * totalSec;
    liveMeters.setTrackPlayheadPosition(nextSec);
    setPosSec(nextSec);
    onSeek(nextSec);
  };

  return (
    <div className="flex shrink-0 items-center gap-3 border-b border-white/[0.08] bg-[#13141a] px-3 py-1.5 text-xs">
      <div className="flex items-center gap-1">
        <button
          type="button"
          onClick={onTogglePlay}
          title={playing ? "Pause preview" : "Resume preview"}
          className="flex size-6 items-center justify-center rounded-full bg-[#3b82f6] text-white transition-colors hover:bg-[#2563eb]"
        >
          {playing ? (
            <Pause className="size-3 fill-current" />
          ) : (
            <Play className="ml-0.5 size-3 fill-current" />
          )}
        </button>
        <button
          type="button"
          onClick={onStop}
          title="Stop preview"
          className="flex size-6 items-center justify-center rounded-full border border-white/[0.1] bg-white/[0.04] text-zinc-300 transition-colors hover:bg-white/[0.1] hover:text-white"
        >
          <Square className="size-2.5 fill-current" />
        </button>
      </div>

      <div className="flex min-w-0 max-w-[260px] items-center gap-1.5">
        <span className="truncate font-medium text-white" title={item.file_name}>
          {item.title}
        </span>
        <span className="shrink-0 rounded bg-white/[0.07] px-1.5 py-0.5 font-mono text-[10px] text-zinc-300">
          {item.format}
        </span>
      </div>

      <div
        ref={trackRef}
        role="slider"
        aria-label="Recording playback position"
        aria-valuemin={0}
        aria-valuemax={Math.round(totalSec)}
        aria-valuenow={Math.round(posSec)}
        tabIndex={0}
        onClick={handleScrub}
        className="group relative flex h-4 min-w-[120px] flex-1 cursor-pointer items-center"
      >
        <div className="h-1.5 w-full overflow-hidden rounded-full bg-white/[0.1]">
          <div
            className="h-full rounded-full bg-[#3b82f6] transition-[width] duration-75"
            style={{ width: `${pct}%` }}
          />
        </div>
      </div>

      <span className="shrink-0 font-mono text-[11px] tabular-nums text-zinc-300">
        {formatDuration(posSec)} / {formatDuration(totalSec)}
      </span>
    </div>
  );
});

export const RecordingsView: React.FC<RecordingsViewProps> = React.memo(
  ({
    isActive = true,
    recordings,
    loading,
    recording,
    trackPreviewTrackId,
    trackPreviewPlaying,
    trackPreviewDurationSec,
    onRefreshRecordings,
    onOpenSongForPrepare,
    onNotify,
    dockControls,
  }) => {
    const [search, setSearch] = useState("");
    const [sortField, setSortField] = useState<SortField>("created");
    const [sortDir, setSortDir] = useState<SortDir>("desc");
    const [selectedPath, setSelectedPath] = useState<string | null>(null);
    const searchInputRef = useRef<HTMLInputElement | null>(null);
    const rowRefs = useRef<Map<string, HTMLTableRowElement | null>>(new Map());
    const [rowMenu, setRowMenu] = useState<{
      filePath: string;
      anchorEl: HTMLButtonElement;
    } | null>(null);
    const [renameTarget, setRenameTarget] = useState<RecordingDto | null>(null);
    const [renameValue, setRenameValue] = useState("");
    const [deleteTarget, setDeleteTarget] = useState<RecordingDto | null>(null);
    const [busy, setBusy] = useState(false);

    const toggleSort = (field: SortField) => {
      if (sortField === field) {
        setSortDir((prev) => (prev === "asc" ? "desc" : "asc"));
      } else {
        setSortField(field);
        setSortDir(field === "created" || field === "size" || field === "duration" ? "desc" : "asc");
      }
    };

    const renderSortIcon = (field: SortField) => {
      if (sortField !== field) return null;
      return sortDir === "asc" ? (
        <ArrowUp className="ml-1 inline size-3 text-zinc-400" />
      ) : (
        <ArrowDown className="ml-1 inline size-3 text-zinc-400" />
      );
    };

    const displayed = useMemo(() => {
      const q = search.trim().toLowerCase();
      const filtered = q
        ? recordings.filter(
            (r) =>
              r.title.toLowerCase().includes(q) ||
              r.file_name.toLowerCase().includes(q) ||
              r.format.toLowerCase().includes(q)
          )
        : recordings;

      const dir = sortDir === "asc" ? 1 : -1;
      return [...filtered].sort((a, b) => {
        if (a.is_recording !== b.is_recording) {
          return a.is_recording ? -1 : 1;
        }
        switch (sortField) {
          case "title":
            return SORT_COLLATOR.compare(a.title, b.title) * dir;
          case "format":
            return SORT_COLLATOR.compare(a.format, b.format) * dir;
          case "duration":
            return (a.duration_sec - b.duration_sec) * dir;
          case "size":
            return (a.file_size_bytes - b.file_size_bytes) * dir;
          case "created":
            return (a.created_at ?? "").localeCompare(b.created_at ?? "") * dir;
        }
      });
    }, [recordings, search, sortField, sortDir]);

    const totalSizeBytes = useMemo(
      () => recordings.reduce((acc, r) => acc + r.file_size_bytes, 0),
      [recordings]
    );

    const previewedRecording = useMemo(
      () =>
        trackPreviewTrackId
          ? recordings.find(
              (r) =>
                r.file_path === trackPreviewTrackId ||
                (r.track_id !== null && r.track_id === trackPreviewTrackId)
            ) ?? null
          : null,
      [recordings, trackPreviewTrackId]
    );

    const activeMenuRecording = useMemo(() => {
      if (!rowMenu) return null;
      return displayed.find((r) => r.file_path === rowMenu.filePath) ?? null;
    }, [rowMenu, displayed]);

    const handleTogglePreview = useCallback(
      async (item: RecordingDto) => {
        if (item.is_recording) {
          onNotify("Stop recording first to play it back");
          return;
        }
        const isLoaded =
          trackPreviewTrackId === item.file_path ||
          (item.track_id !== null && trackPreviewTrackId === item.track_id);

        try {
          if (isLoaded && trackPreviewPlaying) {
            await api.pauseTrackPreview();
          } else if (isLoaded) {
            await api.playFilePreview(item.file_path);
          } else {
            await api.playFilePreview(item.file_path, 0);
          }
        } catch (e) {
          onNotify(`Playback failed: ${String(e)}`);
        }
      },
      [trackPreviewTrackId, trackPreviewPlaying, onNotify]
    );

    const displayedRef = useRef(displayed);
    displayedRef.current = displayed;
    const selectedPathRef = useRef(selectedPath);
    selectedPathRef.current = selectedPath;
    const previewedRecordingRef = useRef(previewedRecording);
    previewedRecordingRef.current = previewedRecording;
    const handleTogglePreviewRef = useRef(handleTogglePreview);
    handleTogglePreviewRef.current = handleTogglePreview;
    const onOpenSongForPrepareRef = useRef(onOpenSongForPrepare);
    onOpenSongForPrepareRef.current = onOpenSongForPrepare;

    useEffect(() => {
      if (!isActive || !selectedPath) return;
      rowRefs.current.get(selectedPath)?.scrollIntoView({ block: "nearest" });
    }, [isActive, selectedPath]);

    useEffect(() => {
      if (!isActive) return;
      let spaceHandled = false;

      const onKeyDown = (e: KeyboardEvent) => {
        if (hasOpenOverlay()) return;
        const inSearch = e.target === searchInputRef.current;
        if (!inSearch && isTextEntryTarget(e.target)) return;

        if (e.key === "Escape") {
          if (inSearch && e.target instanceof HTMLElement) {
            e.preventDefault();
            e.stopPropagation();
            e.target.blur();
            return;
          }
          if (selectedPathRef.current !== null) {
            e.preventDefault();
            e.stopPropagation();
            selectedPathRef.current = null;
            setSelectedPath(null);
          }
          return;
        }

        const dir = parseArrowDirection(e.key);
        if ((dir === "up" || dir === "down") && !e.metaKey && !e.ctrlKey && !e.altKey) {
          const list = displayedRef.current;
          if (list.length === 0) return;
          e.preventDefault();
          e.stopPropagation();
          if (
            !inSearch &&
            document.activeElement instanceof HTMLElement &&
            !isTextEntryTarget(document.activeElement)
          ) {
            document.activeElement.blur();
          }
          const curIdx = selectedPathRef.current
            ? list.findIndex((r) => r.file_path === selectedPathRef.current)
            : -1;
          const nextIdx = stepListIndex(curIdx, dir === "down" ? 1 : -1, list.length);
          const nextItem = list[nextIdx];
          if (nextItem) {
            selectedPathRef.current = nextItem.file_path;
            setSelectedPath(nextItem.file_path);
          }
          return;
        }

        if (e.code === "Space" && !e.metaKey && !e.ctrlKey && !e.altKey) {
          if (inSearch) return;
          const selected = selectedPathRef.current
            ? displayedRef.current.find((r) => r.file_path === selectedPathRef.current) ?? null
            : null;
          const targetRec = selected ?? previewedRecordingRef.current;
          if (!targetRec) return;
          e.preventDefault();
          e.stopPropagation();
          spaceHandled = true;
          if (!e.repeat) {
            void handleTogglePreviewRef.current(targetRec);
          }
          return;
        }

        if (e.key === "Enter" && !e.metaKey && !e.ctrlKey && !e.altKey && !e.repeat) {
          if (!selectedPathRef.current) return;
          const selected = displayedRef.current.find(
            (r) => r.file_path === selectedPathRef.current
          );
          if (!selected) return;
          e.preventDefault();
          e.stopPropagation();
          if (inSearch && e.target instanceof HTMLElement) e.target.blur();
          if (!selected.is_recording && onOpenSongForPrepareRef.current) {
            onOpenSongForPrepareRef.current(selected.file_path);
          } else {
            void handleTogglePreviewRef.current(selected);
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
    }, [isActive]);

    const handleSeekPreview = useCallback(
      async (item: RecordingDto, sec: number) => {
        try {
          const id =
            trackPreviewTrackId === item.file_path ||
            (item.track_id !== null && trackPreviewTrackId === item.track_id)
              ? trackPreviewTrackId
              : item.file_path;
          if (id === trackPreviewTrackId) {
            await api.seekTrackPreview(id, sec);
          } else {
            await api.playFilePreview(item.file_path, sec);
          }
        } catch (e) {
          onNotify(`Seek failed: ${String(e)}`);
        }
      },
      [trackPreviewTrackId, onNotify]
    );

    const handleReveal = useCallback(
      async (path?: string | null) => {
        try {
          await api.revealInFinder(path ?? null);
        } catch (e) {
          onNotify(`Open Finder failed: ${String(e)}`);
        }
      },
      [onNotify]
    );

    const openRenameDialog = (item: RecordingDto) => {
      setRowMenu(null);
      setRenameTarget(item);
      setRenameValue(item.title);
    };

    const handleConfirmRename = async (e: React.FormEvent) => {
      e.preventDefault();
      if (!renameTarget || !renameValue.trim() || busy) return;
      setBusy(true);
      try {
        const updated = await api.renameRecording(renameTarget.file_path, renameValue.trim());
        onNotify(`Renamed recording to "${updated.file_name}"`);
        setRenameTarget(null);
        onRefreshRecordings();
      } catch (err) {
        onNotify(`Rename failed: ${String(err)}`);
      } finally {
        setBusy(false);
      }
    };

    const handleConfirmDelete = async () => {
      if (!deleteTarget || busy) return;
      setBusy(true);
      try {
        await api.deleteRecording(deleteTarget.file_path);
        onNotify(`Deleted "${deleteTarget.file_name}"`);
        setDeleteTarget(null);
        onRefreshRecordings();
      } catch (err) {
        onNotify(`Delete failed: ${String(err)}`);
      } finally {
        setBusy(false);
      }
    };

    return (
      <div className="flex min-h-0 flex-1 flex-col bg-[#0b0b0d]">
        {/* Slim Top Toolbar */}
        <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-white/[0.08] bg-[#101013] px-3 py-1.5">
          <div className="flex min-w-0 items-center gap-2">
            <CircleDot
              className={cn("size-3.5 shrink-0 text-rose-400", recording && "animate-pulse")}
            />
            <span className="truncate text-[13px] font-semibold text-white">Recordings</span>
            <span className="font-mono text-[11px] text-zinc-400">
              {loading ? "Loading…" : `${displayed.length}`}
            </span>
            {totalSizeBytes > 0 && (
              <span className="hidden font-mono text-[11px] text-zinc-500 sm:inline">
                · {formatBytes(totalSizeBytes)}
              </span>
            )}
          </div>

          <div className="relative ml-2 min-w-[160px] max-w-[280px] flex-1">
            <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-zinc-500" />
            <input
              ref={searchInputRef}
              type="text"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Filter recordings..."
              className="h-7 w-full rounded-md border border-white/[0.09] bg-[#18181c] pr-7 pl-8 text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-[#3b82f6]/60 focus:outline-none"
            />
            {search && (
              <button
                type="button"
                onClick={() => setSearch("")}
                className="absolute top-1/2 right-2 -translate-y-1/2 text-zinc-500 hover:text-zinc-200"
              >
                <X className="size-3" />
              </button>
            )}
          </div>

          <div className="ml-auto flex items-center gap-1.5">
            <button
              type="button"
              onClick={() => void handleReveal(null)}
              title="Open recordings folder in Finder"
              className="flex h-7 items-center gap-1 rounded-md border border-white/[0.09] bg-white/[0.04] px-2 text-[11px] font-medium text-zinc-200 transition-colors hover:bg-white/[0.09]"
            >
              <FolderOpen className="size-3 text-zinc-300" />
              Open Folder
            </button>
            <button
              type="button"
              onClick={onRefreshRecordings}
              disabled={loading}
              title="Refresh recordings list"
              className="flex h-7 items-center gap-1 rounded-md border border-white/[0.09] bg-white/[0.04] px-2 text-[11px] font-medium text-zinc-200 transition-colors hover:bg-white/[0.09] disabled:opacity-50"
            >
              <RefreshCw className={cn("size-3", loading && "animate-spin")} />
              Refresh
            </button>
            {dockControls}
          </div>
        </div>

        {/* Audition Scrubber Bar (shown while a recording is loaded/playing) */}
        {previewedRecording && (
          <RecordingPreviewBar
            item={previewedRecording}
            playing={trackPreviewPlaying}
            durationSec={trackPreviewDurationSec}
            onTogglePlay={() => void handleTogglePreview(previewedRecording)}
            onStop={() => void api.stopTrackPreview()}
            onSeek={(sec) => void handleSeekPreview(previewedRecording, sec)}
          />
        )}

        {/* Recordings Table */}
        <div
          className="min-h-0 flex-1 overflow-auto"
          onScroll={() => {
            if (rowMenu) setRowMenu(null);
          }}
        >
          <table className="w-full min-w-[640px] table-fixed border-collapse text-left">
            <thead className="sticky top-0 z-10 bg-[#0d0d0f] text-[12px] font-normal text-zinc-300 select-none">
              <tr className="h-[30px] border-b border-white/[0.08]">
                <th className="w-[44px] border-r border-white/[0.09] px-2 text-center font-normal">
                  #
                </th>
                <th
                  onClick={() => toggleSort("title")}
                  className="cursor-pointer border-r border-white/[0.09] px-3 font-normal hover:text-white"
                >
                  Recording{renderSortIcon("title")}
                </th>
                <th
                  onClick={() => toggleSort("format")}
                  className="w-[74px] cursor-pointer border-r border-white/[0.09] px-2.5 font-normal hover:text-white"
                >
                  Format{renderSortIcon("format")}
                </th>
                <th
                  onClick={() => toggleSort("duration")}
                  className="w-[86px] cursor-pointer border-r border-white/[0.09] px-2.5 font-normal hover:text-white"
                >
                  Time{renderSortIcon("duration")}
                </th>
                <th
                  onClick={() => toggleSort("size")}
                  className="w-[88px] cursor-pointer border-r border-white/[0.09] px-2.5 font-normal hover:text-white"
                >
                  Size{renderSortIcon("size")}
                </th>
                <th
                  onClick={() => toggleSort("created")}
                  className="w-[144px] cursor-pointer border-r border-white/[0.09] px-2.5 font-normal hover:text-white"
                >
                  Recorded{renderSortIcon("created")}
                </th>
                <th className="w-[120px] px-2.5 text-right font-normal text-zinc-400" />
              </tr>
            </thead>

            <tbody>
              {displayed.length === 0 ? (
                <tr>
                  <td colSpan={7} className="py-16 text-center text-xs text-zinc-500">
                    {loading ? (
                      <span className="inline-flex items-center gap-2 text-zinc-400">
                        <Loader2 className="size-4 animate-spin" />
                        Scanning recordings folder…
                      </span>
                    ) : search.trim() ? (
                      "No recordings match your search."
                    ) : (
                      <div className="flex flex-col items-center gap-2">
                        <CircleDot className="size-6 text-zinc-600" />
                        <p className="text-zinc-400">No recordings yet.</p>
                        <p className="text-[11px] text-zinc-500">
                          Click <span className="font-mono font-semibold text-zinc-300">REC</span> in
                          the top bar to record your live master mix as WAV or FLAC.
                        </p>
                      </div>
                    )}
                  </td>
                </tr>
              ) : (
                displayed.map((item, idx) => {
                  const isLoaded =
                    trackPreviewTrackId === item.file_path ||
                    (item.track_id !== null && trackPreviewTrackId === item.track_id);
                  const isPlaying = isLoaded && trackPreviewPlaying;
                  const isMenuOpen = rowMenu?.filePath === item.file_path;

                  const isSelected = selectedPath === item.file_path;

                  return (
                    <tr
                      key={item.file_path}
                      ref={(el) => {
                        if (el) {
                          rowRefs.current.set(item.file_path, el);
                        } else {
                          rowRefs.current.delete(item.file_path);
                        }
                      }}
                      onClick={() => setSelectedPath(item.file_path)}
                      onDoubleClick={() => void handleTogglePreview(item)}
                      className={cn(
                        "group h-[44px] cursor-pointer transition-colors",
                        isSelected
                          ? "bg-emerald-500/14 shadow-[inset_2px_0_0_#34d399]"
                          : isLoaded
                            ? "bg-[#232635]"
                            : idx % 2 === 0
                              ? "bg-[#0a0a0c] hover:bg-[#1a1b20]"
                              : "bg-[#141417] hover:bg-[#1e1f25]"
                      )}
                    >
                      {/* # / Play-Pause */}
                      <td className="w-[44px] px-2 text-center tabular-nums text-[13px] text-zinc-300">
                        {item.is_recording ? (
                          <span className="mx-auto flex size-6 items-center justify-center">
                            <Led size="sm" label="Recording" tone="destructive" on blink />
                          </span>
                        ) : (
                          <button
                            type="button"
                            onClick={() => void handleTogglePreview(item)}
                            title={isPlaying ? "Pause recording" : "Play recording"}
                            className="mx-auto flex size-6 items-center justify-center rounded-full transition-colors hover:bg-white/10"
                          >
                            {isPlaying ? (
                              <Pause className="size-3.5 fill-current text-[#3b82f6]" />
                            ) : (
                              <>
                                <span className="group-hover:hidden">{idx + 1}</span>
                                <Play className="hidden size-3.5 fill-current text-white group-hover:block" />
                              </>
                            )}
                          </button>
                        )}
                      </td>

                      {/* Name */}
                      <td className="max-w-0 px-3">
                        <div className="flex min-w-0 items-center gap-2">
                          <span
                            className="truncate text-[13.5px] text-[#f2f2f5]"
                            title={item.file_path}
                          >
                            {item.title}
                          </span>
                          {item.is_recording && (
                            <span className="shrink-0 rounded bg-rose-500/20 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-rose-300 ring-1 ring-rose-500/40">
                              RECORDING
                            </span>
                          )}
                          {item.analysis_status === "ready" && (
                            <span
                              title={`Stems ready · ${item.loop_count} loops`}
                              className="inline-block size-1.5 shrink-0 rounded-full bg-emerald-400"
                            />
                          )}
                        </div>
                      </td>

                      {/* Format */}
                      <td className="w-[74px] px-2.5">
                        <span
                          className={cn(
                            "inline-flex rounded px-1.5 py-0.5 font-mono text-[10.5px] font-medium",
                            item.format === "FLAC"
                              ? "bg-sky-500/15 text-sky-300"
                              : "bg-white/[0.07] text-zinc-300"
                          )}
                        >
                          {item.format}
                        </span>
                      </td>

                      {/* Duration */}
                      <td className="w-[86px] px-2.5 font-mono text-[12.5px] tabular-nums text-[#e2e2e7]">
                        {item.is_recording ? (
                          <LiveRecordingDuration fallbackSec={item.duration_sec} />
                        ) : (
                          formatDuration(item.duration_sec)
                        )}
                      </td>

                      {/* Size */}
                      <td className="w-[88px] px-2.5 font-mono text-[12px] tabular-nums text-zinc-400">
                        {formatBytes(item.file_size_bytes)}
                      </td>

                      {/* Recorded */}
                      <td className="w-[144px] px-2.5 font-mono text-[12px] tabular-nums text-[#d4d4d8]">
                        {formatDateTime(item.created_at)}
                      </td>

                      {/* Actions */}
                      <td className="w-[120px] px-2 text-right">
                        {!item.is_recording && (
                          <div className="flex items-center justify-end gap-1">
                            <button
                              type="button"
                              onClick={() => void handleReveal(item.file_path)}
                              title="Reveal in Finder"
                              className="flex size-6 shrink-0 items-center justify-center rounded text-zinc-400 opacity-0 transition-all group-hover:opacity-100 hover:bg-white/10 hover:text-white"
                            >
                              <FolderOpen className="size-3.5" />
                            </button>
                            {onOpenSongForPrepare && (
                              <button
                                type="button"
                                onClick={() => onOpenSongForPrepare(item.file_path)}
                                title="Open in Prepare Mode"
                                className="flex size-6 shrink-0 items-center justify-center rounded text-zinc-400 opacity-0 transition-all group-hover:opacity-100 hover:bg-white/10 hover:text-emerald-300"
                              >
                                <Wand2 className="size-3.5" />
                              </button>
                            )}
                            <button
                              type="button"
                              aria-label={`Options for ${item.title}`}
                              aria-haspopup="menu"
                              aria-expanded={isMenuOpen}
                              title="Recording options"
                              onClick={(e) => {
                                e.stopPropagation();
                                setRowMenu((prev) =>
                                  prev && prev.filePath === item.file_path
                                    ? null
                                    : { filePath: item.file_path, anchorEl: e.currentTarget }
                                );
                              }}
                              className={cn(
                                "flex size-6 shrink-0 items-center justify-center rounded text-zinc-400 transition-colors hover:bg-white/10 hover:text-white",
                                isMenuOpen && "bg-white/10 text-white"
                              )}
                            >
                              <MoreHorizontal className="size-3.5" />
                            </button>
                          </div>
                        )}
                      </td>
                    </tr>
                  );
                })
              )}
            </tbody>
          </table>
        </div>

        {/* Row Overflow Menu */}
        <DropdownMenu
          open={activeMenuRecording !== null}
          onOpenChange={(open) => {
            if (!open) setRowMenu(null);
          }}
        >
          {activeMenuRecording && rowMenu && (
            <DropdownMenuContent align="end" sideOffset={4} anchor={rowMenu.anchorEl}>
              <DropdownMenuItem onClick={() => void handleTogglePreview(activeMenuRecording)}>
                {trackPreviewPlaying && trackPreviewTrackId === activeMenuRecording.file_path ? (
                  <Pause className="text-sky-400" />
                ) : (
                  <Play className="text-zinc-300" />
                )}
                {trackPreviewPlaying && trackPreviewTrackId === activeMenuRecording.file_path
                  ? "Pause Preview"
                  : "Play Recording"}
              </DropdownMenuItem>
              {onOpenSongForPrepare && (
                <DropdownMenuItem
                  onClick={() => {
                    setRowMenu(null);
                    onOpenSongForPrepare(activeMenuRecording.file_path);
                  }}
                >
                  <Wand2 className="text-emerald-400" />
                  Open in Prepare Mode
                </DropdownMenuItem>
              )}
              <DropdownMenuSeparator />
              <DropdownMenuItem onClick={() => openRenameDialog(activeMenuRecording)}>
                <Pencil className="text-zinc-300" />
                Rename…
              </DropdownMenuItem>
              <DropdownMenuItem
                onClick={() => {
                  setRowMenu(null);
                  void handleReveal(activeMenuRecording.file_path);
                }}
              >
                <FolderOpen className="text-zinc-300" />
                Reveal in Finder
              </DropdownMenuItem>
              <DropdownMenuSeparator />
              <DropdownMenuItem
                variant="destructive"
                onClick={() => {
                  setRowMenu(null);
                  setDeleteTarget(activeMenuRecording);
                }}
              >
                <Trash2 />
                Delete Recording…
              </DropdownMenuItem>
            </DropdownMenuContent>
          )}
        </DropdownMenu>

        {/* Rename Dialog */}
        <Dialog
          open={renameTarget !== null}
          onOpenChange={(open) => {
            if (!open && !busy) setRenameTarget(null);
          }}
        >
          <DialogContent className="max-w-sm">
            <form onSubmit={handleConfirmRename}>
              <DialogHeader>
                <DialogTitle>Rename Recording</DialogTitle>
                <DialogDescription>
                  The <span className="font-mono">.{renameTarget?.format.toLowerCase()}</span>{" "}
                  extension will be preserved.
                </DialogDescription>
              </DialogHeader>
              <div className="py-3">
                <Input
                  autoFocus
                  value={renameValue}
                  onChange={(e) => setRenameValue(e.target.value)}
                  placeholder="Recording name"
                  disabled={busy}
                />
              </div>
              <DialogFooter>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={busy}
                  onClick={() => setRenameTarget(null)}
                >
                  Cancel
                </Button>
                <Button type="submit" size="sm" disabled={busy || !renameValue.trim()}>
                  {busy ? "Saving…" : "Rename"}
                </Button>
              </DialogFooter>
            </form>
          </DialogContent>
        </Dialog>

        {/* Delete Confirmation Dialog */}
        <Dialog
          open={deleteTarget !== null}
          onOpenChange={(open) => {
            if (!open && !busy) setDeleteTarget(null);
          }}
        >
          <DialogContent className="max-w-sm">
            <DialogHeader>
              <DialogTitle>Delete Recording?</DialogTitle>
              <DialogDescription>
                Permanently delete{" "}
                <span className="font-mono text-foreground">{deleteTarget?.file_name}</span> from
                disk? This cannot be undone.
              </DialogDescription>
            </DialogHeader>
            <DialogFooter>
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={busy}
                onClick={() => setDeleteTarget(null)}
              >
                Cancel
              </Button>
              <Button
                type="button"
                variant="destructive"
                size="sm"
                disabled={busy}
                onClick={() => void handleConfirmDelete()}
              >
                {busy ? "Deleting…" : "Delete"}
              </Button>
            </DialogFooter>
          </DialogContent>
        </Dialog>
      </div>
    );
  }
);
