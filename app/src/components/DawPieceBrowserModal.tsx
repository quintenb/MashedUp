import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Disc3,
  Headphones,
  Layers,
  Library,
  Music2,
  Plus,
  Scissors,
  Search,
  Sparkles,
  Square,
} from "lucide-react";
import { api, isTauri } from "@/api";
import { StemBadges } from "@/components/StemBadges";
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
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { createDawClipId, getLoopBeatCount } from "@/lib/sampleDaw";
import { cn } from "@/lib/utils";
import {
  CAMELOT_COLORS,
  STEM_META,
  STEM_TYPES,
  canonicalizeActiveStems,
  normalizeStemType,
  type DawClip,
  type DawLane,
  type LoopDto,
  type StemType,
  type TrackDetailDto,
} from "@/types";

interface DawPieceBrowserModalProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  targetLoopId: string;
  targetLoopLabel: string;
  targetLoopBeats: number;
  targetLoopBpm: number;
  targetLoopActiveStems: StemType[];
  availableStems: StemType[];
  trackDetail: TrackDetailDto | null;
  lanes: DawLane[];
  defaultLaneIdx: number;
  insertAtBeat: number;
  arrangementLengthBeats: number;
  masterCamelot: string;
  cuePreviewLoopId: string | null;
  onCueAuditionStart?: () => void;
  onAddClip: (clip: DawClip) => void;
}

type BrowserTab = "this_sample" | "same_song" | "library";

export const DawPieceBrowserModal: React.FC<DawPieceBrowserModalProps> = ({
  open,
  onOpenChange,
  targetLoopId,
  targetLoopLabel,
  targetLoopBeats,
  targetLoopBpm,
  targetLoopActiveStems,
  availableStems,
  trackDetail,
  lanes,
  defaultLaneIdx,
  insertAtBeat,
  arrangementLengthBeats,
  masterCamelot,
  cuePreviewLoopId,
  onCueAuditionStart,
  onAddClip,
}) => {
  const [tab, setTab] = useState<BrowserTab>("this_sample");
  const [selectedLane, setSelectedLane] = useState<number>(defaultLaneIdx);
  const [selectedStems, setSelectedStems] = useState<StemType[]>(targetLoopActiveStems);
  const [searchText, setSearchText] = useState("");
  const [stemFilter, setStemFilter] = useState<"all" | StemType>("all");
  const [compatibleOnly, setCompatibleOnly] = useState(false);
  const [libraryLoops, setLibraryLoops] = useState<LoopDto[]>([]);
  const [loadingLibrary, setLoadingLibrary] = useState(false);

  const wasOpenRef = useRef(false);
  const startedCueRef = useRef(false);

  const stopModalCueIfStarted = useCallback(() => {
    if (startedCueRef.current) {
      startedCueRef.current = false;
      void api.stopCuePreview(false).catch(() => {});
    }
  }, []);

  useEffect(() => {
    const wasOpen = wasOpenRef.current;
    wasOpenRef.current = open;
    if (open && !wasOpen) {
      setSelectedLane(Math.max(0, Math.min(3, defaultLaneIdx)));
      setSelectedStems(
        targetLoopActiveStems.length > 0 ? targetLoopActiveStems : [...availableStems]
      );
    } else if (!open && wasOpen) {
      stopModalCueIfStarted();
    }
  }, [open, defaultLaneIdx, targetLoopActiveStems, availableStems, stopModalCueIfStarted]);

  // Always clean up Cue Preview if this modal started it and unmounts
  useEffect(() => {
    return () => {
      stopModalCueIfStarted();
    };
  }, [stopModalCueIfStarted]);

  // Query library samples when browsing Library tab
  useEffect(() => {
    if (!open || tab !== "library" || !isTauri()) return;
    let cancelled = false;
    setLoadingLibrary(true);
    const timer = window.setTimeout(async () => {
      try {
        const res = await api.queryLoops({
          stem_type: stemFilter === "all" ? null : stemFilter,
          master_camelot: masterCamelot || null,
          compatible_only: compatibleOnly,
          search_text: searchText.trim() || null,
        });
        if (!cancelled) {
          setLibraryLoops(res.slice(0, 80));
        }
      } catch (err) {
        console.error("Failed to query library loops for DAW browser:", err);
      } finally {
        if (!cancelled) setLoadingLibrary(false);
      }
    }, 120);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [open, tab, searchText, stemFilter, compatibleOnly, masterCamelot]);

  const clampedInsertBeat = Math.max(
    0,
    Math.min(Math.max(0, arrangementLengthBeats - 0.5), insertAtBeat)
  );

  const toggleStemChoice = (st: StemType) => {
    setSelectedStems((prev) => {
      if (prev.includes(st)) {
        if (prev.length <= 1) return prev;
        return prev.filter((x) => x !== st);
      }
      return canonicalizeActiveStems(st, [...prev, st]);
    });
  };

  const addSelfSlice = (sourceStartBeat: number, durationBeats: number, sliceLabel: string) => {
    stopModalCueIfStarted();
    const dur = Math.min(
      Math.max(0.25, durationBeats),
      Math.max(0.25, targetLoopBeats - sourceStartBeat)
    );
    const clip: DawClip = {
      id: createDawClipId(),
      lane: selectedLane,
      label: sliceLabel,
      source_kind: "self",
      source_loop_id: targetLoopId,
      source_track_id: trackDetail?.track.id ?? null,
      source_start_beat: sourceStartBeat,
      source_total_beats: targetLoopBeats,
      source_bpm: targetLoopBpm,
      timeline_start_beat: clampedInsertBeat,
      duration_beats: Math.min(dur, Math.max(0.25, arrangementLengthBeats - clampedInsertBeat)),
      active_stems: selectedStems.length > 0 ? selectedStems : [...availableStems],
      gain: 1.0,
      fade_in_beats: 0,
      fade_out_beats: 0,
      pitch_semitones: 0,
      reverse: false,
      muted: false,
      color: null,
    };
    onAddClip(clip);
    onOpenChange(false);
  };

  const addTrackSectionSlice = (
    startBeat: number,
    sectionSpanBeats: number,
    takeBeats: number,
    label: string
  ) => {
    if (!trackDetail) return;
    stopModalCueIfStarted();
    const totalTrackBeats = Math.max(
      sectionSpanBeats,
      trackDetail.beat_times.length > 1 ? trackDetail.beat_times.length - 1 : 256
    );
    const dur = Math.min(
      Math.max(0.5, takeBeats),
      Math.max(0.5, arrangementLengthBeats - clampedInsertBeat)
    );
    const clip: DawClip = {
      id: createDawClipId(),
      lane: selectedLane,
      label,
      source_kind: "track_region",
      source_loop_id: null,
      source_track_id: trackDetail.track.id,
      source_start_beat: Math.max(0, startBeat),
      source_total_beats: totalTrackBeats,
      source_bpm: trackDetail.track.avg_bpm ?? targetLoopBpm,
      timeline_start_beat: clampedInsertBeat,
      duration_beats: dur,
      active_stems: selectedStems.length > 0 ? selectedStems : [...availableStems],
      gain: 1.0,
      fade_in_beats: 0,
      fade_out_beats: 0,
      pitch_semitones: 0,
      reverse: false,
      muted: false,
      color: null,
    };
    onAddClip(clip);
    onOpenChange(false);
  };

  const addLibraryLoop = (lp: LoopDto) => {
    stopModalCueIfStarted();
    const loopBeats = getLoopBeatCount(lp);
    const lpStems = canonicalizeActiveStems(normalizeStemType(lp.stem_type), lp.active_stems);
    const clip: DawClip = {
      id: createDawClipId(),
      lane: selectedLane,
      label: lp.label,
      source_kind: lp.id === targetLoopId ? "self" : "loop",
      source_loop_id: lp.id,
      source_track_id: lp.track_id,
      source_start_beat: 0,
      source_total_beats: loopBeats,
      source_bpm: lp.bpm ?? lp.track_bpm ?? targetLoopBpm,
      timeline_start_beat: clampedInsertBeat,
      duration_beats: Math.min(
        loopBeats,
        Math.max(0.5, arrangementLengthBeats - clampedInsertBeat)
      ),
      active_stems: lpStems,
      gain: 1.0,
      fade_in_beats: 0,
      fade_out_beats: 0,
      pitch_semitones: 0,
      reverse: false,
      muted: false,
      color: lp.color ?? null,
    };
    onAddClip(clip);
    onOpenChange(false);
  };

  const sampleBars = useMemo(() => {
    const count = Math.max(1, Math.ceil(targetLoopBeats / 4));
    return Array.from({ length: Math.min(count, 16) }, (_, idx) => {
      const startBeat = idx * 4;
      const span = Math.min(4, targetLoopBeats - startBeat);
      return { barNum: idx + 1, startBeat, span };
    });
  }, [targetLoopBeats]);

  const sameSongOtherLoops = useMemo(
    () => (trackDetail?.loops ?? []).filter((l) => l.id !== targetLoopId && !l.is_hidden),
    [trackDetail?.loops, targetLoopId]
  );

  const hasTrackStems = Boolean(trackDetail?.track.stems_dir);

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="audio-body flex max-h-[82vh] w-full flex-col gap-3 border-border/90 bg-[#0d121d] p-4 sm:max-w-[680px]">
        <DialogHeader className="gap-1">
          <DialogTitle className="flex items-center gap-2 text-sm font-bold tracking-tight">
            <Plus className="size-4 text-primary" />
            Add Piece to Mini DAW
          </DialogTitle>
          <DialogDescription className="text-xs text-muted-foreground">
            Drop a chop of this sample, another section from the same song, or any sample from your
            library onto Lane {selectedLane + 1}.
          </DialogDescription>
        </DialogHeader>

        {/* Target Lane & Stem Selection Bar */}
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-white/[0.08] bg-background/50 px-3 py-2">
          <div className="flex items-center gap-1.5">
            <span className="font-mono text-[10px] font-semibold text-muted-foreground uppercase">
              Target
            </span>
            <div className="inline-flex gap-1">
              {lanes.map((lane) => {
                const active = selectedLane === lane.index;
                return (
                  <button
                    key={lane.index}
                    type="button"
                    onClick={() => setSelectedLane(lane.index)}
                    className={cn(
                      "inline-flex h-6 cursor-pointer items-center gap-1 rounded border px-2 font-mono text-[10px] font-bold transition-colors",
                      active
                        ? "border-primary bg-primary/20 text-foreground"
                        : "border-white/[0.08] bg-white/[0.03] text-muted-foreground hover:text-foreground"
                    )}
                  >
                    <span
                      className="size-1.5 rounded-full"
                      style={{ backgroundColor: lane.color ?? "#38bdf8" }}
                    />
                    L{lane.index + 1}
                  </button>
                );
              })}
            </div>
          </div>

          {tab !== "library" && availableStems.length > 1 && (
            <div className="flex items-center gap-1">
              <span className="font-mono text-[10px] font-semibold text-muted-foreground uppercase">
                Stems
              </span>
              {STEM_TYPES.map((st) => {
                const meta = STEM_META[st];
                const avail = availableStems.includes(st);
                const on = selectedStems.includes(st);
                return (
                  <button
                    key={st}
                    type="button"
                    disabled={!avail}
                    onClick={() => toggleStemChoice(st)}
                    className={cn(
                      "h-6 cursor-pointer rounded border px-1.5 font-mono text-[9.5px] font-bold transition-colors disabled:opacity-35",
                      on ? "" : "border-white/[0.08] bg-white/[0.02] text-muted-foreground"
                    )}
                    style={
                      on
                        ? {
                            backgroundColor: meta.bg,
                            borderColor: meta.border,
                            color: meta.color,
                          }
                        : undefined
                    }
                  >
                    {meta.short}
                  </button>
                );
              })}
            </div>
          )}
        </div>

        <Tabs
          value={tab}
          onValueChange={(v) => setTab(v as BrowserTab)}
          className="flex min-h-0 flex-1 flex-col gap-2.5 overflow-hidden"
        >
          <TabsList className="grid h-9 w-full grid-cols-3 rounded-lg border border-border/80 bg-background/60 p-0.5">
            <TabsTrigger value="this_sample" className="gap-1.5 text-xs font-semibold">
              <Scissors className="size-3.5 text-sky-400" />
              This Sample
            </TabsTrigger>
            <TabsTrigger value="same_song" className="gap-1.5 text-xs font-semibold">
              <Disc3 className="size-3.5 text-amber-400" />
              Same Song
            </TabsTrigger>
            <TabsTrigger value="library" className="gap-1.5 text-xs font-semibold">
              <Library className="size-3.5 text-purple-400" />
              Library Samples
            </TabsTrigger>
          </TabsList>

          {/* TAB 1: Pieces of THIS Sample */}
          <TabsContent
            value="this_sample"
            className="mt-0 flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto pr-1 [scrollbar-width:thin]"
          >
            {/* Full Original Clip */}
            <div className="flex flex-col gap-1.5">
              <span className="font-mono text-[10px] font-bold tracking-wider text-muted-foreground uppercase">
                Full Sample &amp; Stem Layers
              </span>
              <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                <button
                  type="button"
                  onClick={() => addSelfSlice(0, targetLoopBeats, targetLoopLabel)}
                  className="flex cursor-pointer flex-col items-start gap-1 rounded-lg border border-primary/40 bg-primary/10 p-2.5 text-left transition-colors hover:bg-primary/20"
                >
                  <span className="text-xs font-bold text-foreground">Full Sample</span>
                  <span className="font-mono text-[10px] text-muted-foreground">
                    {targetLoopBeats} beats · Selected stems
                  </span>
                </button>
                {STEM_TYPES.filter((s) => availableStems.includes(s)).map((st) => {
                  const meta = STEM_META[st];
                  return (
                    <button
                      key={st}
                      type="button"
                      onClick={() => {
                        stopModalCueIfStarted();
                        const clip: DawClip = {
                          id: createDawClipId(),
                          lane: selectedLane,
                          label: `${targetLoopLabel} · ${meta.short}`,
                          source_kind: "self",
                          source_loop_id: targetLoopId,
                          source_track_id: trackDetail?.track.id ?? null,
                          source_start_beat: 0,
                          source_total_beats: targetLoopBeats,
                          source_bpm: targetLoopBpm,
                          timeline_start_beat: clampedInsertBeat,
                          duration_beats: Math.min(
                            targetLoopBeats,
                            Math.max(0.5, arrangementLengthBeats - clampedInsertBeat)
                          ),
                          active_stems: [st],
                          gain: 1.0,
                          fade_in_beats: 0,
                          fade_out_beats: 0,
                          pitch_semitones: 0,
                          reverse: false,
                          muted: false,
                          color: null,
                        };
                        onAddClip(clip);
                        onOpenChange(false);
                      }}
                      className="flex cursor-pointer flex-col items-start gap-1 rounded-lg border p-2.5 text-left transition-colors hover:brightness-125"
                      style={{
                        borderColor: meta.border,
                        backgroundColor: meta.bg,
                      }}
                    >
                      <span className="font-mono text-xs font-bold" style={{ color: meta.color }}>
                        {meta.label}
                      </span>
                      <span className="font-mono text-[10px] text-muted-foreground">
                        Isolated {targetLoopBeats}b
                      </span>
                    </button>
                  );
                })}
              </div>
            </div>

            {/* Bar-by-Bar Quick Chops */}
            <div className="flex flex-col gap-1.5">
              <span className="font-mono text-[10px] font-bold tracking-wider text-muted-foreground uppercase">
                Bar Chops (from this sample)
              </span>
              <div className="grid grid-cols-2 gap-1.5 sm:grid-cols-4">
                {sampleBars.map((b) => (
                  <button
                    key={b.barNum}
                    type="button"
                    onClick={() =>
                      addSelfSlice(b.startBeat, b.span, `${targetLoopLabel} · Bar ${b.barNum}`)
                    }
                    className="flex cursor-pointer items-center justify-between rounded-lg border border-white/[0.08] bg-white/[0.03] px-2.5 py-2 text-left transition-colors hover:border-primary/50 hover:bg-primary/10"
                  >
                    <div className="flex flex-col">
                      <span className="font-mono text-xs font-bold text-foreground">
                        Bar {b.barNum}
                      </span>
                      <span className="font-mono text-[10px] text-muted-foreground">
                        Beat {b.startBeat + 1}–{b.startBeat + b.span}
                      </span>
                    </div>
                    <Plus className="size-3.5 text-primary" />
                  </button>
                ))}
              </div>
            </div>

            {/* Beat-by-Beat Stutter / One-Beat Chops (first 8 beats) */}
            <div className="flex flex-col gap-1.5">
              <span className="font-mono text-[10px] font-bold tracking-wider text-muted-foreground uppercase">
                Single-Beat Hits &amp; Stutters
              </span>
              <div className="grid grid-cols-4 gap-1.5 sm:grid-cols-8">
                {Array.from({ length: Math.min(8, Math.floor(targetLoopBeats)) }, (_, i) => (
                  <button
                    key={i}
                    type="button"
                    onClick={() => addSelfSlice(i, 1, `Beat ${i + 1} Chop`)}
                    className="flex cursor-pointer flex-col items-center justify-center rounded-md border border-white/[0.08] bg-white/[0.03] py-1.5 font-mono text-[10.5px] font-bold text-foreground transition-colors hover:border-sky-400/60 hover:bg-sky-500/15"
                  >
                    <span>B{i + 1}</span>
                    <span className="text-[9px] font-normal text-muted-foreground">1 bt</span>
                  </button>
                ))}
              </div>
            </div>
          </TabsContent>

          {/* TAB 2: Pieces from the SAME SONG */}
          <TabsContent
            value="same_song"
            className="mt-0 flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto pr-1 [scrollbar-width:thin]"
          >
            {trackDetail && trackDetail.sections.length > 0 && (
              <div className="flex flex-col gap-1.5">
                <div className="flex items-center justify-between">
                  <span className="font-mono text-[10px] font-bold tracking-wider text-muted-foreground uppercase">
                    Song Sections — {trackDetail.track.title}
                  </span>
                  {!hasTrackStems && (
                    <Badge
                      variant="outline"
                      className="h-4.5 border-amber-500/40 text-[9.5px] text-amber-300"
                    >
                      Uses original audio file
                    </Badge>
                  )}
                </div>
                <div className="flex flex-col gap-1.5">
                  {trackDetail.sections.map((sec, idx) => {
                    const span = Math.max(4, sec.end_beat - sec.start_beat);
                    const bars = Math.round(span / 4);
                    return (
                      <div
                        key={`${sec.label}-${idx}`}
                        className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-white/[0.08] bg-white/[0.03] px-3 py-2"
                      >
                        <div className="flex items-center gap-2">
                          <Sparkles className="size-3.5 text-amber-400" />
                          <div>
                            <div className="text-xs font-semibold text-foreground">{sec.label}</div>
                            <div className="font-mono text-[10px] text-muted-foreground">
                              Beat {sec.start_beat + 1}–{sec.end_beat} · {bars} bars
                            </div>
                          </div>
                        </div>
                        <div className="flex items-center gap-1">
                          {[4, 8, 16].map((beats) => (
                            <Button
                              key={beats}
                              size="xs"
                              variant="outline"
                              className="h-6 px-2 font-mono text-[10px]"
                              onClick={() =>
                                addTrackSectionSlice(
                                  sec.start_beat,
                                  span,
                                  Math.min(beats, span),
                                  `${sec.label} (${beats / 4}b)`
                                )
                              }
                            >
                              +{beats / 4} Bar{beats > 4 ? "s" : ""}
                            </Button>
                          ))}
                        </div>
                      </div>
                    );
                  })}
                </div>
              </div>
            )}

            <div className="flex flex-col gap-1.5">
              <span className="font-mono text-[10px] font-bold tracking-wider text-muted-foreground uppercase">
                Other Saved Samples from This Song ({sameSongOtherLoops.length})
              </span>
              {sameSongOtherLoops.length === 0 ? (
                <div className="rounded-lg border border-dashed border-white/10 p-4 text-center text-xs text-muted-foreground">
                  No other saved samples on this song yet. Use the Song Sections above or Library
                  Samples tab!
                </div>
              ) : (
                <div className="flex flex-col gap-1.5">
                  {sameSongOtherLoops.map((lp) => {
                    const isCue = cuePreviewLoopId === lp.id;
                    const lpBeats = getLoopBeatCount(lp);
                    return (
                      <div
                        key={lp.id}
                        className="flex items-center justify-between gap-2 rounded-lg border border-white/[0.08] bg-white/[0.03] px-3 py-2 hover:border-white/20"
                      >
                        <div className="flex min-w-0 items-center gap-2">
                          <StemBadges
                            stems={canonicalizeActiveStems(lp.stem_type, lp.active_stems)}
                            mode="slot"
                          />
                          <div className="min-w-0">
                            <div className="truncate text-xs font-semibold text-foreground">
                              {lp.label}
                            </div>
                            <div className="font-mono text-[10px] text-muted-foreground">
                              {(lpBeats / 4).toFixed(lpBeats % 4 === 0 ? 0 : 1)} bars · {lpBeats}{" "}
                              beats
                            </div>
                          </div>
                        </div>
                        <div className="flex shrink-0 items-center gap-1">
                          <Button
                            size="icon-xs"
                            variant={isCue ? "secondary" : "ghost"}
                            className="h-7 w-7"
                            title={isCue ? "Stop Cue" : "Audition in Cue"}
                            onClick={() => {
                              if (isCue) {
                                startedCueRef.current = false;
                                void api.stopCuePreview(false).catch(() => {});
                              } else {
                                startedCueRef.current = true;
                                onCueAuditionStart?.();
                                void api.startCuePreview(lp.id, false, true).catch(() => {});
                              }
                            }}
                          >
                            {isCue ? (
                              <Square className="size-3 fill-current text-sky-400" />
                            ) : (
                              <Headphones className="size-3.5 text-muted-foreground" />
                            )}
                          </Button>
                          <Button
                            size="xs"
                            variant="default"
                            className="h-7 gap-1 px-2.5 text-xs"
                            onClick={() => addLibraryLoop(lp)}
                          >
                            <Plus className="size-3" />
                            Add
                          </Button>
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          </TabsContent>

          {/* TAB 3: Pieces from ENTIRE LIBRARY */}
          <TabsContent
            value="library"
            className="mt-0 flex min-h-0 flex-1 flex-col gap-2.5 overflow-hidden"
          >
            <div className="flex flex-wrap items-center gap-1.5">
              <div className="relative min-w-[180px] flex-1">
                <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground" />
                <Input
                  value={searchText}
                  onChange={(e) => setSearchText(e.target.value)}
                  placeholder="Search songs, sample names, lyrics…"
                  className="h-8 bg-background/70 pl-8 text-xs"
                />
              </div>
              <div className="inline-flex items-center gap-0.5 rounded-md border border-border/80 bg-background/60 p-0.5">
                {(["all", ...STEM_TYPES] as const).map((st) => (
                  <button
                    key={st}
                    type="button"
                    onClick={() => setStemFilter(st)}
                    className={cn(
                      "h-6 cursor-pointer rounded px-2 font-mono text-[10px] font-bold uppercase transition-colors",
                      stemFilter === st
                        ? "bg-primary/20 text-primary"
                        : "text-muted-foreground hover:text-foreground"
                    )}
                  >
                    {st === "all" ? "All" : STEM_META[st].short}
                  </button>
                ))}
              </div>
              <button
                type="button"
                onClick={() => setCompatibleOnly((v) => !v)}
                className={cn(
                  "inline-flex h-8 cursor-pointer items-center gap-1 rounded-md border px-2 font-mono text-[10px] font-bold transition-colors",
                  compatibleOnly
                    ? "border-emerald-500/60 bg-emerald-500/15 text-emerald-300"
                    : "border-border/80 bg-background/60 text-muted-foreground hover:text-foreground"
                )}
                title={`Filter to keys harmonically compatible with ${masterCamelot}`}
              >
                <Music2 className="size-3" />
                Key {masterCamelot}
              </button>
            </div>

            <div className="min-h-0 flex-1 overflow-y-auto pr-1 [scrollbar-width:thin]">
              {loadingLibrary ? (
                <div className="py-10 text-center font-mono text-xs text-muted-foreground">
                  Searching library samples…
                </div>
              ) : libraryLoops.length === 0 ? (
                <div className="py-10 text-center text-xs text-muted-foreground">
                  No matching library samples found.
                </div>
              ) : (
                <div className="flex flex-col gap-1.5">
                  {libraryLoops.map((lp) => {
                    const isCue = cuePreviewLoopId === lp.id;
                    const lpBeats = getLoopBeatCount(lp);
                    const cam = lp.camelot_key ?? lp.track_camelot;
                    const bpm = lp.bpm ?? lp.track_bpm;
                    return (
                      <div
                        key={lp.id}
                        className="flex items-center justify-between gap-2 rounded-lg border border-white/[0.08] bg-white/[0.03] px-2.5 py-2 hover:border-white/20"
                      >
                        <div className="flex min-w-0 items-center gap-2">
                          <StemBadges
                            stems={canonicalizeActiveStems(lp.stem_type, lp.active_stems)}
                            mode="slot"
                          />
                          <div className="min-w-0">
                            <div className="flex items-center gap-1.5">
                              <span className="truncate text-xs font-semibold text-foreground">
                                {lp.label}
                              </span>
                              {lp.id === targetLoopId && (
                                <Badge variant="outline" className="h-4 px-1 font-mono text-[9px]">
                                  CURRENT
                                </Badge>
                              )}
                            </div>
                            <div className="flex items-center gap-1.5 truncate text-[10.5px] text-muted-foreground">
                              <span className="truncate">{lp.track_title}</span>
                              <span className="text-white/20">·</span>
                              <span className="font-mono">
                                {(lpBeats / 4).toFixed(lpBeats % 4 === 0 ? 0 : 1)}b
                              </span>
                              {bpm && (
                                <>
                                  <span className="text-white/20">·</span>
                                  <span className="font-mono">{Math.round(bpm)} BPM</span>
                                </>
                              )}
                              {cam && (
                                <>
                                  <span className="text-white/20">·</span>
                                  <span
                                    className="font-mono font-bold"
                                    style={{ color: CAMELOT_COLORS[cam] ?? "#e4e4e7" }}
                                  >
                                    {cam}
                                  </span>
                                </>
                              )}
                            </div>
                          </div>
                        </div>

                        <div className="flex shrink-0 items-center gap-1">
                          <Button
                            size="icon-xs"
                            variant={isCue ? "secondary" : "ghost"}
                            className="h-7 w-7"
                            title={isCue ? "Stop Cue" : "Audition in Cue"}
                            onClick={() => {
                              if (isCue) {
                                startedCueRef.current = false;
                                void api.stopCuePreview(false).catch(() => {});
                              } else {
                                startedCueRef.current = true;
                                onCueAuditionStart?.();
                                void api.startCuePreview(lp.id, false, true).catch(() => {});
                              }
                            }}
                          >
                            {isCue ? (
                              <Square className="size-3 fill-current text-sky-400" />
                            ) : (
                              <Headphones className="size-3.5 text-muted-foreground" />
                            )}
                          </Button>
                          <Button
                            size="xs"
                            variant="default"
                            className="h-7 gap-1 px-2.5 text-xs"
                            onClick={() => addLibraryLoop(lp)}
                          >
                            <Layers className="size-3" />
                            Add L{selectedLane + 1}
                          </Button>
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          </TabsContent>
        </Tabs>
      </DialogContent>
    </Dialog>
  );
};
