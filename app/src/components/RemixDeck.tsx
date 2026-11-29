import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  Headphones,
  Music2,
  SlidersHorizontal,
  Square,
  Volume2,
  VolumeX,
  Wand2,
} from "lucide-react";
import { api, artworkUrl } from "@/api";
import { Fader } from "@/components/audio-ui/fader";
import { Knob } from "@/components/audio-ui/knob";
import { Led } from "@/components/audio-ui/led";
import { ParameterField } from "@/components/audio-ui/parameter-field";
import { ValueDisplay } from "@/components/audio-ui/value-display";
import { VolumeKnob } from "@/components/audio-ui/volume-knob";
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
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { liveMeters } from "@/lib/liveMeters";
import { partitionTracksByAnalysis } from "@/lib/tracks";
import { cn } from "@/lib/utils";
import { SlotWaveform } from "./SlotWaveform";
import {
  CAMELOT_COLORS,
  CAMELOT_KEYS,
  COLOR_FX_LIST,
  COLOR_FX_META,
  STEM_META,
  canonicalizeActiveStems,
  formatActiveStemsShort,
  isCamelotAdjacent,
  isMultiStemSelection,
  type ColorFxKind,
  type ColumnSnapshot,
  type DeckId,
  type DeckLayoutVariant,
  type DeckSnapshot,
  type SlotSnapshot,
  type StemType,
  type TrackDto,
} from "@/types";

interface RemixDeckProps {
  deck: DeckSnapshot;
  deckIdx: number;
  tracks: TrackDto[];
  layout: DeckLayoutVariant;
  masterDeck: DeckId;
  masterBpm: number;
  masterCamelot: string;
  onOpenPrep: (trackId: string) => void;
  onNotify: (msg: string) => void;
  isDropTarget?: boolean;
  dropTargetKind?: "load" | "pending" | "instant" | "unanalyzed" | "loop" | null;
  dropTargetTitle?: string | null;
  dropTargetSlot?: { stem: StemType; slot: number } | null;
}

interface DeckTrackInfo {
  id: string;
  title: string;
  artist: string | null;
  artworkKey: string | null;
  nativeBpm: number | null;
  camelotKey: string | null;
  musicalKey: string | null;
  autoSemitones: number;
  keyDistanceWarning: boolean;
  playingCount: number;
  otherTrackCount: number;
}

function getDeckPrimaryTrack(
  deck: DeckSnapshot,
  tracks: TrackDto[]
): DeckTrackInfo | null {
  const knownById = new Map(tracks.map((t) => [t.id, t]));
  const counts = new Map<
    string,
    {
      count: number;
      playingCount: number;
      queuedCount: number;
      title: string;
      camelotKey: string | null;
      autoSemitones: number;
      keyDistanceWarning: boolean;
      hasPitchedSync: boolean;
    }
  >();

  for (const col of deck.columns) {
    for (const slot of col.slots) {
      if (slot.state === "empty" || !slot.track_id) continue;
      if (tracks.length > 0 && !knownById.has(slot.track_id)) continue;
      const slotStems = canonicalizeActiveStems(col.stem_type, slot.active_stems);
      const isPitched = slotStems.some((s) => s !== "drums");
      const existing = counts.get(slot.track_id);
      const isPlaying = slot.state === "playing";
      const isQueued = slot.state === "queued";
      if (existing) {
        existing.count += 1;
        if (isPlaying) existing.playingCount += 1;
        if (isQueued) existing.queuedCount += 1;
        if (!existing.camelotKey && slot.camelot_key) {
          existing.camelotKey = slot.camelot_key;
        }
        if (isPitched && (!existing.hasPitchedSync || isPlaying)) {
          existing.autoSemitones = slot.auto_semitones;
          existing.keyDistanceWarning = slot.key_distance_warning;
          existing.hasPitchedSync = true;
        }
      } else {
        const track = knownById.get(slot.track_id);
        counts.set(slot.track_id, {
          count: 1,
          playingCount: isPlaying ? 1 : 0,
          queuedCount: isQueued ? 1 : 0,
          title: track?.title ?? slot.track_title ?? "Track",
          camelotKey: track?.camelot_key ?? slot.camelot_key ?? null,
          autoSemitones: isPitched ? slot.auto_semitones : 0,
          keyDistanceWarning: isPitched ? slot.key_distance_warning : false,
          hasPitchedSync: isPitched,
        });
      }
    }
  }

  let best: {
    id: string;
    title: string;
    count: number;
    playingCount: number;
    queuedCount: number;
    camelotKey: string | null;
    autoSemitones: number;
    keyDistanceWarning: boolean;
  } | null = null;
  for (const [id, info] of counts) {
    if (
      !best ||
      info.playingCount > best.playingCount ||
      (info.playingCount === best.playingCount && info.queuedCount > best.queuedCount) ||
      (info.playingCount === best.playingCount &&
        info.queuedCount === best.queuedCount &&
        info.count > best.count)
    ) {
      best = { id, ...info };
    }
  }

  if (!best) return null;
  const track = knownById.get(best.id);
  const camelotKey = best.camelotKey;
  const musicalKey =
    track?.musical_key ??
    (camelotKey ? CAMELOT_KEYS.find((k) => k.code === camelotKey)?.name ?? null : null);

  return {
    id: best.id,
    title: best.title,
    artist: track?.artist ?? null,
    artworkKey: track?.artwork_key ?? null,
    nativeBpm: track?.avg_bpm ?? null,
    camelotKey,
    musicalKey,
    autoSemitones: best.autoSemitones,
    keyDistanceWarning: best.keyDistanceWarning,
    playingCount: best.playingCount,
    otherTrackCount: Math.max(0, counts.size - 1),
  };
}

const DeckTrackArt: React.FC<{
  artworkKey: string | null;
  title: string;
  sizeClass: string;
  iconClass?: string;
  activeRingClass?: string;
}> = React.memo(({ artworkKey, title, sizeClass, iconClass = "size-4", activeRingClass }) => {
  const [failed, setFailed] = useState(false);
  const src = !failed ? artworkUrl(artworkKey) : null;

  useEffect(() => {
    setFailed(false);
  }, [artworkKey]);

  if (!src) {
    return (
      <div
        className={cn(
          sizeClass,
          "flex shrink-0 items-center justify-center rounded-md bg-gradient-to-br from-zinc-800 to-zinc-900 text-zinc-500 ring-1 ring-white/12 transition-shadow",
          activeRingClass
        )}
      >
        <Music2 className={iconClass} />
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
        "shrink-0 rounded-md bg-zinc-900 object-cover ring-1 ring-white/15 transition-shadow",
        activeRingClass
      )}
    />
  );
});

interface FormattedLoopLength {
  beats: number;
  bars: number;
  full: string;
  medium: string;
  compact: string;
}

function formatLoopLength(beatCount: number, fallbackBarCount: number): FormattedLoopLength {
  const beats = beatCount > 0 ? beatCount : Math.max(1, fallbackBarCount) * 4;
  const bars = Number((beats / 4).toFixed(2));
  const barWord = bars === 1 ? "bar" : "bars";
  const beatWord = beats === 1 ? "beat" : "beats";
  return {
    beats,
    bars,
    full: `${bars} ${barWord} · ${beats} ${beatWord}`,
    medium: `${bars} ${barWord} · ${beats} bt`,
    compact: `${bars}b · ${beats}bt`,
  };
}

function stripTrailingBarTag(label: string): string {
  const cleaned = label.replace(/\s*·\s*\d+b$/i, "").trim();
  return cleaned || label;
}

const DECK_BADGE_STYLES: Record<DeckId, string> = {
  A: "bg-blue-600 text-white",
  B: "bg-teal-600 text-white",
  C: "bg-amber-600 text-white",
  D: "bg-purple-600 text-white",
};

const DECK_PLAYING_ART_RING: Record<DeckId, string> = {
  A: "ring-blue-400/80 shadow-[0_0_12px_-2px_rgba(59,130,246,0.65)]",
  B: "ring-teal-400/80 shadow-[0_0_12px_-2px_rgba(20,184,166,0.65)]",
  C: "ring-amber-400/80 shadow-[0_0_12px_-2px_rgba(245,158,11,0.65)]",
  D: "ring-purple-400/80 shadow-[0_0_12px_-2px_rgba(168,85,247,0.65)]",
};

const DECK_DROP_STYLES: Record<
  DeckId,
  { ring: string; overlay: string; pillBorder: string }
> = {
  A: {
    ring: "border-blue-500 ring-2 ring-blue-500/45 shadow-[0_0_24px_-4px_rgba(59,130,246,0.55)]",
    overlay: "bg-blue-950/55",
    pillBorder: "border-blue-400/60",
  },
  B: {
    ring: "border-teal-500 ring-2 ring-teal-500/45 shadow-[0_0_24px_-4px_rgba(20,184,166,0.55)]",
    overlay: "bg-teal-950/55",
    pillBorder: "border-teal-400/60",
  },
  C: {
    ring: "border-amber-500 ring-2 ring-amber-500/45 shadow-[0_0_24px_-4px_rgba(245,158,11,0.55)]",
    overlay: "bg-amber-950/55",
    pillBorder: "border-amber-400/60",
  },
  D: {
    ring: "border-purple-500 ring-2 ring-purple-500/45 shadow-[0_0_24px_-4px_rgba(168,85,247,0.55)]",
    overlay: "bg-purple-950/55",
    pillBorder: "border-purple-400/60",
  },
};

const SEMITONE_MARKS = [
  { label: "-12", value: -12 },
  -6,
  { label: "0", value: 0 },
  6,
  { label: "+12", value: 12 },
] as const;

const formatEqPercent = (v: number) => `${Math.round((v - 0.5) * 200)}%`;
const formatPercent = (v: number) => `${Math.round(v * 100)}%`;
const formatColorFxValue = (kind: ColorFxKind, v: number) => {
  if (Math.abs(v) < 0.03) return "OFF";
  const m = COLOR_FX_META[kind] ?? COLOR_FX_META.filter;
  return v < 0
    ? `${m.leftLabel} ${Math.round(Math.abs(v) * 100)}%`
    : `${m.rightLabel} ${Math.round(v * 100)}%`;
};

const ColorFxPicker: React.FC<{
  kind: ColorFxKind;
  ariaLabel: string;
  onChange: (next: ColorFxKind) => void;
}> = React.memo(({ kind, ariaLabel, onChange }) => {
  const meta = COLOR_FX_META[kind] ?? COLOR_FX_META.filter;
  const isCustom = kind !== "filter";
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        aria-label={ariaLabel}
        title={`${meta.label}: ${meta.description} (click to switch Color FX)`}
        className={cn(
          "audio-print inline-flex items-center gap-0.5 rounded px-1 py-[1px] transition-colors outline-none hover:bg-white/10 focus-visible:ring-1 focus-visible:ring-ring",
          isCustom && "bg-white/[0.06] font-bold"
        )}
        style={isCustom ? { color: meta.accent } : undefined}
      >
        <span>{meta.short}</span>
        <ChevronDown className="size-2 opacity-65" />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="center" sideOffset={4} className="w-48">
        <DropdownMenuGroup>
          <DropdownMenuLabel className="font-mono text-[10px] tracking-wider text-muted-foreground uppercase">
            Color FX (Bipolar)
          </DropdownMenuLabel>
          {COLOR_FX_LIST.map((fxId) => {
            const item = COLOR_FX_META[fxId];
            const selected = fxId === kind;
            return (
              <DropdownMenuItem
                key={fxId}
                onClick={() => onChange(fxId)}
                className={cn("flex items-center gap-2 py-1.5 text-xs", selected && "bg-accent/70")}
              >
                <span
                  className="size-2 shrink-0 rounded-full"
                  style={{ backgroundColor: item.accent }}
                />
                <div className="min-w-0 flex-1">
                  <div className="font-semibold text-foreground">{item.label}</div>
                  <div className="font-mono text-[10px] text-muted-foreground">
                    {item.leftLabel} ← 0 → {item.rightLabel}
                  </div>
                </div>
                {selected && <Check className="size-3 shrink-0 text-emerald-400" />}
              </DropdownMenuItem>
            );
          })}
        </DropdownMenuGroup>
      </DropdownMenuContent>
    </DropdownMenu>
  );
});

export const RemixDeck: React.FC<RemixDeckProps> = React.memo(
  ({
    deck,
    deckIdx,
    tracks,
    layout,
    masterDeck,
    masterBpm,
    masterCamelot,
    onOpenPrep,
    onNotify,
    isDropTarget = false,
    dropTargetKind = null,
    dropTargetTitle = null,
    dropTargetSlot = null,
  }) => {
  const isTwoDeck = layout === "two-deck";
  const isNarrow = layout === "four-compact";
  const isShortRow = layout === "four-grid";
  const dropStyle = DECK_DROP_STYLES[deck.deck_id];
  const [editingSlot, setEditingSlot] = useState<{ stem: StemType; slot: SlotSnapshot } | null>(
    null
  );

  const loadedTrack = useMemo(() => getDeckPrimaryTrack(deck, tracks), [deck, tracks]);
  const { analyzed: analyzedTracks, toBeAnalyzed: toBeAnalyzedTracks } = useMemo(
    () => partitionTracksByAnalysis(tracks),
    [tracks]
  );

  const activeCamelot = useMemo(
    () => CAMELOT_KEYS.find((k) => k.code === deck.effective_camelot),
    [deck.effective_camelot]
  );
  const effectiveCamelotColor = CAMELOT_COLORS[deck.effective_camelot];
  const isBpmSynced = !deck.is_master && deck.sync;
  const isKeySynced = !deck.is_master && deck.key_sync;
  const isAdjacentToMaster =
    !deck.is_master &&
    deck.effective_camelot !== masterCamelot &&
    isCamelotAdjacent(deck.effective_camelot, masterCamelot);

  const stemActivity = useMemo(() => {
    const items = deck.columns.map((col) => {
      const playingSlot =
        col.active_slot !== null
          ? col.slots.find((s) => s.slot_order === col.active_slot) ?? null
          : null;
      const queuedSlot =
        col.queued_slot !== null
          ? col.slots.find((s) => s.slot_order === col.queued_slot) ?? null
          : null;
      const hasLoaded = col.slots.some((s) => s.state !== "empty");
      return {
        stem: col.stem_type,
        meta: STEM_META[col.stem_type],
        playing: playingSlot !== null,
        queued: queuedSlot !== null,
        hasLoaded,
        activeLabel: playingSlot?.label ? stripTrailingBarTag(playingSlot.label) : null,
      };
    });
    const playingItems = items.filter((i) => i.playing);
    return {
      items,
      isPlaying: playingItems.length > 0,
      playingCount: playingItems.length,
      tooltip:
        playingItems.length > 0
          ? `Running: ${playingItems
              .map((i) => (i.activeLabel ? `${i.meta.short} (${i.activeLabel})` : i.meta.short))
              .join(" · ")}`
          : loadedTrack
            ? `Deck ${deck.deck_id} loaded — trigger a loop pad to play`
            : `Deck ${deck.deck_id} empty`,
    };
  }, [deck.columns, deck.deck_id, loadedTrack]);

  const handleLoadTrack = async (trackId: string | null) => {
    if (!trackId) return;
    try {
      const count = await api.loadTrackToDeck(deck.deck_id, trackId);
      onNotify(`Loaded ${count} stem loops into Deck ${deck.deck_id}`);
    } catch (e) {
      onNotify(`Load failed: ${String(e)}`);
    }
  };

  const handleDropOnSlot = async (
    e: React.DragEvent,
    stem: StemType,
    slotIdx: number
  ) => {
    e.preventDefault();
    const loopId = e.dataTransfer.getData("application/x-mashedup-loop-id");
    if (!loopId) return;
    try {
      await api.loadLoopToSlot(deck.deck_id, slotIdx, loopId);
      onNotify(`Loaded loop into Deck ${deck.deck_id} ${stem.toUpperCase()} Slot ${slotIdx + 1}`);
    } catch (err) {
      onNotify(`Drop load failed: ${String(err)}`);
    }
  };

  return (
    <section
      data-drop-deck={deck.deck_id}
      className={cn(
        "relative flex min-h-0 flex-col overflow-hidden rounded-xl border border-border bg-card shadow-sm transition-shadow",
        isTwoDeck ? "gap-2 p-2.5" : isShortRow ? "gap-1.5 p-1.5" : "gap-1.5 p-2",
        isDropTarget &&
          (dropTargetKind === "unanalyzed"
            ? "ring-2 ring-amber-500/60"
            : dropTargetKind === "instant"
              ? "ring-2 ring-emerald-400/70"
              : dropStyle.ring)
      )}
    >
      {isDropTarget && dropTargetKind && !dropTargetSlot && (
        <div
          className={cn(
            "pointer-events-none absolute inset-0 z-20 flex items-center justify-center rounded-xl backdrop-blur-[2px]",
            dropTargetKind === "unanalyzed"
              ? "bg-amber-500/10"
              : dropTargetKind === "instant"
                ? "bg-emerald-500/10"
                : dropStyle.overlay
          )}
        >
          <div
            className={cn(
              "flex max-w-[85%] items-center gap-2.5 rounded-xl border bg-[#0e1015]/95 px-4 py-2.5 shadow-2xl",
              dropTargetKind === "unanalyzed"
                ? "border-amber-500/50"
                : dropTargetKind === "instant"
                  ? "border-emerald-400/60"
                  : dropStyle.pillBorder
            )}
          >
            <span
              className={cn(
                "inline-flex size-7 shrink-0 items-center justify-center rounded-md text-sm font-extrabold",
                dropTargetKind === "unanalyzed"
                  ? "bg-amber-500/20 text-amber-300 ring-1 ring-amber-500/40"
                  : dropTargetKind === "instant"
                    ? "bg-emerald-500/20 text-emerald-300 ring-1 ring-emerald-400/50"
                    : DECK_BADGE_STYLES[deck.deck_id]
              )}
            >
              {dropTargetKind === "unanalyzed"
                ? "!"
                : dropTargetKind === "instant"
                  ? "⚡"
                  : deck.deck_id}
            </span>
            <div className="min-w-0">
              <div
                className={cn(
                  "text-xs font-bold tracking-wide uppercase",
                  dropTargetKind === "unanalyzed"
                    ? "text-amber-200"
                    : dropTargetKind === "instant"
                      ? "text-emerald-200"
                      : "text-white"
                )}
              >
                {dropTargetKind === "unanalyzed"
                  ? "Extract Stems First"
                  : dropTargetKind === "instant"
                    ? `Split & Load into Deck ${deck.deck_id}`
                    : dropTargetKind === "pending"
                      ? `Load into Deck ${deck.deck_id} When Ready`
                      : dropTargetKind === "loop"
                        ? `Drop Loop into Deck ${deck.deck_id}`
                        : `Drop to Load into Deck ${deck.deck_id}`}
              </div>
              {dropTargetTitle && (
                <div className="truncate text-[11px] text-zinc-300">
                  {dropTargetKind === "unanalyzed"
                    ? `${dropTargetTitle} — click Analyze in Library`
                    : dropTargetKind === "instant"
                      ? `${dropTargetTitle} · Instant 4-stem split`
                      : dropTargetTitle}
                </div>
              )}
            </div>
          </div>
        </div>
      )}
      {/* Deck Header — djay Pro-inspired Track Banner */}
      <div
        className={cn(
          "flex shrink-0 items-center justify-between gap-2 border-b border-border/80",
          isShortRow ? "pb-1.5" : "pb-2"
        )}
      >
        {/* Left: Artwork + Deck Badge + Two-Line Track Title / Artist | BPM | Key */}
        <DropdownMenu>
          <DropdownMenuTrigger
            className={cn(
              "group flex min-w-0 flex-1 items-center rounded-lg px-1 py-0.5 text-left transition-colors outline-none hover:bg-white/[0.04] focus-visible:ring-2 focus-visible:ring-ring/60",
              isTwoDeck ? "gap-2.5" : "gap-2"
            )}
            aria-label={`Load track into Deck ${deck.deck_id}`}
            title={
              loadedTrack
                ? `${loadedTrack.title}${loadedTrack.artist ? ` — ${loadedTrack.artist}` : ""}${loadedTrack.nativeBpm ? ` · Native ${loadedTrack.nativeBpm.toFixed(1)} BPM` : ""} (click to switch track)`
                : `Load a track into Deck ${deck.deck_id}`
            }
          >
            {/* Album Artwork with Anchored Deck Letter Badge */}
            <div className="relative mt-0.5 ml-0.5 shrink-0">
              <DeckTrackArt
                artworkKey={loadedTrack?.artworkKey ?? null}
                title={loadedTrack?.title ?? `Deck ${deck.deck_id}`}
                sizeClass={isTwoDeck ? "size-10" : "size-9"}
                iconClass={isTwoDeck ? "size-4" : "size-3.5"}
                activeRingClass={
                  stemActivity.isPlaying ? DECK_PLAYING_ART_RING[deck.deck_id] : undefined
                }
              />
              <span
                className={cn(
                  "absolute -top-1.5 -left-1.5 inline-flex size-[18px] items-center justify-center rounded-[5px] text-[10px] font-extrabold leading-none shadow-sm ring-2 ring-card",
                  DECK_BADGE_STYLES[deck.deck_id]
                )}
              >
                {deck.deck_id}
              </span>
            </div>

            {/* Two-Line Track Title & Metadata */}
            {loadedTrack ? (
              <div className="flex min-w-0 flex-1 flex-col justify-center gap-0.5">
                <div className="flex min-w-0 items-center gap-1.5">
                  <span
                    className={cn(
                      "truncate font-semibold tracking-[-0.01em] text-foreground",
                      isTwoDeck
                        ? "text-[15px] leading-snug"
                        : isNarrow
                          ? "text-[13px] leading-tight"
                          : "text-[14px] leading-snug"
                    )}
                  >
                    {loadedTrack.title}
                  </span>
                  {loadedTrack.otherTrackCount > 0 && (
                    <span
                      className="shrink-0 rounded bg-white/[0.08] px-1 py-0.5 font-mono text-[10px] font-medium leading-none text-muted-foreground"
                      title={`Loops from ${loadedTrack.otherTrackCount + 1} tracks loaded on this deck`}
                    >
                      +{loadedTrack.otherTrackCount}
                    </span>
                  )}
                  <ChevronDown className="size-3.5 shrink-0 text-muted-foreground/45 transition-colors group-hover:text-foreground" />
                </div>

                <div
                  className={cn(
                    "flex min-w-0 items-center gap-1.5 leading-tight text-muted-foreground",
                    isNarrow ? "text-[11px]" : "text-xs"
                  )}
                >
                  {loadedTrack.artist && (
                    <>
                      <span className="truncate">{loadedTrack.artist}</span>
                      <span className="h-2.5 w-px shrink-0 bg-white/20" aria-hidden="true" />
                    </>
                  )}
                  <span className="shrink-0 font-mono tabular-nums text-muted-foreground/95">
                    {deck.effective_bpm.toFixed(1)}
                  </span>
                  {!isNarrow && (
                    <>
                      <span className="h-2.5 w-px shrink-0 bg-white/20" aria-hidden="true" />
                      <span
                        className="shrink-0 font-mono font-semibold"
                        style={effectiveCamelotColor ? { color: effectiveCamelotColor } : undefined}
                      >
                        {deck.effective_camelot}
                      </span>
                    </>
                  )}
                  {isNarrow && stemActivity.isPlaying && (
                    <span className="ml-0.5 inline-flex shrink-0 items-center gap-0.5">
                      {stemActivity.items.map((item) => (
                        <span
                          key={item.stem}
                          className="size-1.5 rounded-full"
                          style={{
                            backgroundColor: item.playing
                              ? item.meta.color
                              : "rgba(255,255,255,0.14)",
                          }}
                        />
                      ))}
                    </span>
                  )}
                </div>
              </div>
            ) : (
              <div className="flex min-w-0 flex-1 flex-col justify-center gap-0.5">
                <div className="flex min-w-0 items-center gap-1">
                  <span
                    className={cn(
                      "truncate font-medium text-muted-foreground transition-colors group-hover:text-foreground",
                      isTwoDeck ? "text-sm" : "text-xs"
                    )}
                  >
                    Load Track…
                  </span>
                  <ChevronDown className="size-3.5 shrink-0 text-muted-foreground/50 transition-colors group-hover:text-foreground" />
                </div>
                {!isNarrow && (
                  <span className="truncate text-[11px] leading-tight text-muted-foreground/60">
                    Click to choose or drag from Library
                  </span>
                )}
              </div>
            )}
          </DropdownMenuTrigger>

          <DropdownMenuContent align="start" sideOffset={6} className="max-h-[360px] w-[340px]">
            {analyzedTracks.length === 0 ? (
              <div className="px-2.5 py-2 text-xs text-muted-foreground">No tracks analyzed</div>
            ) : (
              <DropdownMenuGroup>
                <DropdownMenuLabel className="flex items-center gap-1.5 font-mono text-[10px] font-semibold tracking-wider text-emerald-400 uppercase">
                  <span className="inline-block size-1.5 rounded-full bg-emerald-400" />
                  Analyzed ({analyzedTracks.length})
                </DropdownMenuLabel>
                {analyzedTracks.map((t) => {
                  const isCurrent = loadedTrack?.id === t.id;
                  const keyColor = t.camelot_key ? CAMELOT_COLORS[t.camelot_key] : undefined;
                  return (
                    <DropdownMenuItem
                      key={t.id}
                      onClick={() => handleLoadTrack(t.id)}
                      className={cn("flex items-center gap-2 py-1.5", isCurrent && "bg-accent/60")}
                    >
                      <DeckTrackArt
                        artworkKey={t.artwork_key}
                        title={t.title}
                        sizeClass="size-7"
                        iconClass="size-3"
                      />
                      <div className="min-w-0 flex-1">
                        <div className="truncate text-xs font-medium text-foreground">
                          {t.title}
                        </div>
                        {t.artist && (
                          <div className="truncate text-[11px] text-muted-foreground">
                            {t.artist}
                          </div>
                        )}
                      </div>
                      <div className="flex shrink-0 items-center gap-1.5 font-mono text-[11px]">
                        <span className="tabular-nums text-muted-foreground">
                          {t.avg_bpm?.toFixed(0) ?? "?"}
                        </span>
                        <span
                          className="w-6 text-right font-semibold"
                          style={keyColor ? { color: keyColor } : undefined}
                        >
                          {t.camelot_key ?? "—"}
                        </span>
                        {isCurrent && <Check className="size-3 text-emerald-400" />}
                      </div>
                    </DropdownMenuItem>
                  );
                })}
              </DropdownMenuGroup>
            )}
            {toBeAnalyzedTracks.length > 0 && (
              <>
                <DropdownMenuSeparator />
                <div className="px-2 py-1 font-mono text-[11px] text-muted-foreground">
                  {toBeAnalyzedTracks.length} to be analyzed in Library
                </div>
              </>
            )}
          </DropdownMenuContent>
        </DropdownMenu>

        {/* Right: Live 4-Stem Activity | Prep | Master, Cue & Stop */}
        <div className="flex shrink-0 items-center gap-1.5">
          {!isNarrow && (
            <>
              <Tooltip>
                <TooltipTrigger
                  render={
                    <div
                      className={cn(
                        "flex h-6 items-end gap-[3px] rounded-md px-1.5 py-1 transition-colors",
                        stemActivity.isPlaying ? "bg-white/[0.05]" : "opacity-55"
                      )}
                      aria-label={stemActivity.tooltip}
                    />
                  }
                >
                  {stemActivity.items.map((item, idx) => (
                    <span
                      key={item.stem}
                      className={cn(
                        "w-[3px] rounded-full transition-all",
                        item.playing
                          ? "h-3.5 animate-stem-eq"
                          : item.queued
                            ? "h-2.5 animate-pulse"
                            : item.hasLoaded
                              ? "h-1.5 bg-white/20"
                              : "h-1 bg-white/10"
                      )}
                      style={
                        item.playing || item.queued
                          ? {
                              backgroundColor: item.meta.color,
                              animationDelay: `${idx * 140}ms`,
                            }
                          : undefined
                      }
                    />
                  ))}
                </TooltipTrigger>
                <TooltipContent>{stemActivity.tooltip}</TooltipContent>
              </Tooltip>

              <span className="h-5 w-px bg-border/80" aria-hidden="true" />
            </>
          )}

          <Tooltip>
            <TooltipTrigger render={<span className="inline-flex shrink-0" />}>
              <Button
                size="icon-xs"
                variant="ghost"
                className="size-6 text-muted-foreground hover:text-foreground"
                disabled={!loadedTrack}
                onClick={() => {
                  if (loadedTrack) onOpenPrep(loadedTrack.id);
                }}
                aria-label={
                  loadedTrack
                    ? `Open ${loadedTrack.title} in Prep mode`
                    : `Open Deck ${deck.deck_id} track in Prep mode`
                }
              >
                <Wand2 className="size-3.5" />
              </Button>
            </TooltipTrigger>
            <TooltipContent>
              {loadedTrack
                ? `Open "${loadedTrack.title}" in Prep / Loop Editor`
                : `Load a track into Deck ${deck.deck_id} to open Prep mode`}
            </TooltipContent>
          </Tooltip>

          <span className="h-5 w-px bg-border/80" aria-hidden="true" />

          <div className="flex shrink-0 items-center gap-1">
            <Tooltip>
              <TooltipTrigger
                render={
                  <Button
                    size="xs"
                    variant={deck.is_master ? "secondary" : "outline"}
                    className={cn(
                      "h-6 gap-1 px-1.5 font-mono text-[10px] font-bold tracking-wide",
                      deck.is_master &&
                        "border-amber-500/80 bg-amber-500/20 text-amber-200 hover:bg-amber-500/25"
                    )}
                    onClick={() => {
                      if (!deck.is_master) api.setMasterDeck(deck.deck_id);
                    }}
                    aria-pressed={deck.is_master}
                  />
                }
              >
                <Led
                  size="sm"
                  label={`Deck ${deck.deck_id} Master`}
                  on={deck.is_master}
                  className={deck.is_master ? "text-amber-400" : "text-muted-foreground"}
                />
                {isNarrow ? "MST" : "MASTER"}
              </TooltipTrigger>
              <TooltipContent>
                {deck.is_master
                  ? `Deck ${deck.deck_id} is the Master Deck — synced decks follow its BPM (${deck.effective_bpm.toFixed(1)}) & Key (${deck.effective_camelot})`
                  : `Make Deck ${deck.deck_id} the Master Deck`}
              </TooltipContent>
            </Tooltip>

            <Tooltip>
              <TooltipTrigger
                render={
                  <Button
                    size="icon-xs"
                    variant={deck.cue ? "default" : "outline"}
                    className="size-6"
                    onClick={() => api.setDeckCue(deck.deck_id, !deck.cue)}
                    aria-label={`Deck ${deck.deck_id} Headphone Cue`}
                  />
                }
              >
                <Headphones className="size-3" />
              </TooltipTrigger>
              <TooltipContent>Route entire deck to Headphone Cue</TooltipContent>
            </Tooltip>

            <Tooltip>
              <TooltipTrigger
                render={
                  <Button
                    size="icon-xs"
                    variant="destructive"
                    className={cn("size-6", !stemActivity.isPlaying && "opacity-70 hover:opacity-100")}
                    onClick={() => api.stopDeck(deck.deck_id)}
                    aria-label={`Stop Deck ${deck.deck_id}`}
                  />
                }
              >
                <Square className="size-2.5 fill-current" />
              </TooltipTrigger>
              <TooltipContent>Stop Deck {deck.deck_id}</TooltipContent>
            </Tooltip>
          </div>
        </div>
      </div>

      {/* Per-Deck Tempo (BPM + Sync) & Harmonic Key (Key + Key Sync) Strip */}
      <div
        className={cn(
          "audio-body flex shrink-0 flex-wrap items-center justify-between gap-1.5 rounded-lg border px-2",
          isShortRow ? "py-1" : "py-1",
          deck.is_master ? "border-amber-500/40" : "border-border/80"
        )}
      >
        {/* BPM & BPM Sync */}
        <div className="flex items-center gap-1">
          <Tooltip>
            <TooltipTrigger render={<div className="inline-flex" />}>
              <ParameterField
                label={`Deck ${deck.deck_id} BPM`}
                hideLabel
                unit="BPM"
                size="sm"
                min={50}
                max={220}
                step={0.5}
                largeStep={5}
                smallStep={0.1}
                precision={1}
                value={Number(deck.effective_bpm.toFixed(1))}
                onValueChange={(v) => api.setDeckBpm(deck.deck_id, v)}
                className={cn(
                  "h-6 bg-background/80 [&_input]:text-[11px]",
                  isNarrow ? "w-[78px]" : "w-[92px]",
                  deck.is_master && "border-amber-500/50",
                  isBpmSynced && "border-sky-500/50"
                )}
              />
            </TooltipTrigger>
            <TooltipContent>
              {deck.is_master
                ? `Master Deck ${deck.deck_id} BPM: ${deck.bpm.toFixed(1)}${loadedTrack?.nativeBpm ? ` (track native: ${loadedTrack.nativeBpm.toFixed(1)})` : ""} — drag BPM to scrub`
                : isBpmSynced
                  ? `Synced to Master Deck ${masterDeck} (${masterBpm.toFixed(1)} BPM) · Deck own BPM: ${deck.bpm.toFixed(1)} — edit to unlock`
                  : `Independent Deck ${deck.deck_id} BPM: ${deck.bpm.toFixed(1)}${loadedTrack?.nativeBpm ? ` (track native: ${loadedTrack.nativeBpm.toFixed(1)})` : ""} — drag BPM to scrub`}
            </TooltipContent>
          </Tooltip>

          <Tooltip>
            <TooltipTrigger render={<span className="inline-flex" />}>
              <Button
                size="xs"
                variant={isBpmSynced ? "default" : "outline"}
                disabled={deck.is_master}
                className="h-6 gap-1 px-1.5 font-mono text-[10px] font-semibold"
                onClick={() => api.setDeckSync(deck.deck_id, !deck.sync)}
                aria-pressed={isBpmSynced}
              >
                <Led
                  size="sm"
                  label={`Deck ${deck.deck_id} BPM Sync`}
                  on={isBpmSynced}
                  className={isBpmSynced ? "text-emerald-300" : "text-muted-foreground"}
                />
                SYNC
              </Button>
            </TooltipTrigger>
            <TooltipContent>
              {deck.is_master
                ? `Deck ${deck.deck_id} is Master — other decks sync BPM to this deck`
                : isBpmSynced
                  ? `BPM synced to Master Deck ${masterDeck} (${masterBpm.toFixed(1)} BPM) — click to unlock`
                  : `Sync Deck ${deck.deck_id} BPM to Master Deck ${masterDeck} (${masterBpm.toFixed(1)} BPM)`}
            </TooltipContent>
          </Tooltip>
        </div>

        {/* Key & Key Sync */}
        <div className="flex items-center gap-1">
          {!isNarrow && <span className="audio-print">KEY</span>}
          <Select
            value={deck.effective_camelot}
            onValueChange={(val) => {
              if (val) api.setDeckCamelot(deck.deck_id, val);
            }}
          >
            <SelectTrigger
              size="sm"
              className={cn(
                "h-6 bg-background/80 px-1.5 font-mono text-[11px] font-semibold",
                isNarrow ? "min-w-[54px]" : "min-w-[104px]",
                loadedTrack?.keyDistanceWarning &&
                  "border-amber-500/70 bg-amber-500/15 text-amber-200",
                !loadedTrack?.keyDistanceWarning && isKeySynced && "border-sky-500/50",
                !loadedTrack?.keyDistanceWarning && deck.is_master && "border-amber-500/50"
              )}
              aria-label={`Deck ${deck.deck_id} Key`}
              title={
                loadedTrack
                  ? `Deck ${deck.deck_id} Key: ${deck.effective_camelot}${activeCamelot ? ` (${activeCamelot.name})` : ""} · Track native: ${loadedTrack.camelotKey ?? "?"}${loadedTrack.autoSemitones !== 0 ? ` (${loadedTrack.autoSemitones > 0 ? "+" : ""}${loadedTrack.autoSemitones} st)` : isAdjacentToMaster ? ` (Adjacent to Master ${masterCamelot} · 0 st)` : " (In Key)"}`
                  : `Deck ${deck.deck_id} Key: ${deck.effective_camelot}`
              }
            >
              <SelectValue>
                <span className="inline-flex items-center gap-1 truncate">
                  {loadedTrack?.keyDistanceWarning && (
                    <AlertTriangle className="size-3 shrink-0 text-amber-300" />
                  )}
                  <span
                    className="font-bold"
                    style={
                      !loadedTrack?.keyDistanceWarning && effectiveCamelotColor
                        ? { color: effectiveCamelotColor }
                        : undefined
                    }
                  >
                    {deck.effective_camelot}
                  </span>
                  {!isNarrow && activeCamelot && (
                    <span className="truncate font-sans text-[11px] font-normal text-muted-foreground">
                      · {activeCamelot.name}
                    </span>
                  )}
                  {loadedTrack && loadedTrack.autoSemitones !== 0 && (
                    <span
                      className={cn(
                        "text-[10px] font-bold",
                        loadedTrack.keyDistanceWarning ? "text-amber-200" : "text-primary"
                      )}
                    >
                      {loadedTrack.autoSemitones > 0
                        ? `+${loadedTrack.autoSemitones}`
                        : loadedTrack.autoSemitones}
                    </span>
                  )}
                </span>
              </SelectValue>
            </SelectTrigger>
            <SelectContent align="end">
              {CAMELOT_KEYS.map((k) => {
                const isNative = loadedTrack?.camelotKey === k.code;
                return (
                  <SelectItem key={k.code} value={k.code} className="text-xs">
                    <span
                      className="font-mono font-bold"
                      style={{ color: CAMELOT_COLORS[k.code] }}
                    >
                      {k.code}
                    </span>
                    <span className="text-muted-foreground">· {k.name}</span>
                    {isNative && (
                      <span className="ml-auto rounded bg-secondary px-1 font-mono text-[10px] text-secondary-foreground">
                        Native
                      </span>
                    )}
                  </SelectItem>
                );
              })}
            </SelectContent>
          </Select>

          <Tooltip>
            <TooltipTrigger render={<span className="inline-flex" />}>
              <Button
                size="xs"
                variant={isKeySynced ? "default" : "outline"}
                disabled={deck.is_master}
                className="h-6 gap-1 px-1.5 font-mono text-[10px] font-semibold"
                onClick={() => api.setDeckKeySync(deck.deck_id, !deck.key_sync)}
                aria-pressed={isKeySynced}
              >
                <Led
                  size="sm"
                  label={`Deck ${deck.deck_id} Key Sync`}
                  on={isKeySynced}
                  className={isKeySynced ? "text-emerald-300" : "text-muted-foreground"}
                />
                {isNarrow ? "KEY" : "KEY SYNC"}
              </Button>
            </TooltipTrigger>
            <TooltipContent>
              {deck.is_master
                ? `Deck ${deck.deck_id} is Key Master — other decks sync key to ${deck.effective_camelot}`
                : isKeySynced
                  ? isAdjacentToMaster
                    ? `Harmonic match with Master Deck ${masterDeck} (${masterCamelot}) — ${deck.effective_camelot} is adjacent on the Camelot wheel (no pitch shift needed) — click to unlock`
                    : `Key synced to Master Deck ${masterDeck} (${masterCamelot}) with relative major/minor & vocal formants — click to unlock`
                  : isAdjacentToMaster
                    ? `${deck.effective_camelot} is already adjacent to Master Deck ${masterDeck} (${masterCamelot}) on the Camelot wheel — no pitch shift needed (click to enable Key Sync)`
                    : `Sync Deck ${deck.deck_id} key to Master Deck ${masterDeck} (${masterCamelot})`}
            </TooltipContent>
          </Tooltip>
        </div>
      </div>

      {/* Deck Hardware Mixer Strip: 3-Band EQ + Bipolar Filter Knobs + Deck Volume Knob & Stereo Meter */}
      <div
        className={cn(
          "audio-body flex shrink-0 items-center justify-between gap-2 rounded-lg border border-border/80 px-2.5",
          isShortRow ? "py-1" : "py-1.5"
        )}
      >
        <div
          className={cn(
            "flex items-center pt-1 pl-0.5",
            isTwoDeck ? "gap-4" : isNarrow ? "gap-2.5" : "gap-3.5"
          )}
        >
          <div
            className="flex flex-col items-center gap-1.5"
            style={{ "--audio-accent": "#f59e0b" } as React.CSSProperties}
          >
            <Knob
              aria-label={`Deck ${deck.deck_id} High EQ`}
              size="xs"
              dragMode="vertical"
              min={0}
              max={1}
              step={0.01}
              defaultValue={0.5}
              anchor={0.5}
              value={deck.eq_high}
              valueLabel="auto"
              formatValue={formatEqPercent}
              onValueChange={(v) => api.setDeckEq(deck.deck_id, deck.eq_low, deck.eq_mid, v)}
            />
            <span className="audio-print">HI</span>
          </div>

          <div
            className="flex flex-col items-center gap-1.5"
            style={{ "--audio-accent": "#38bdf8" } as React.CSSProperties}
          >
            <Knob
              aria-label={`Deck ${deck.deck_id} Mid EQ`}
              size="xs"
              dragMode="vertical"
              min={0}
              max={1}
              step={0.01}
              defaultValue={0.5}
              anchor={0.5}
              value={deck.eq_mid}
              valueLabel="auto"
              formatValue={formatEqPercent}
              onValueChange={(v) => api.setDeckEq(deck.deck_id, deck.eq_low, v, deck.eq_high)}
            />
            <span className="audio-print">MID</span>
          </div>

          <div
            className="flex flex-col items-center gap-1.5"
            style={{ "--audio-accent": "#14b8a6" } as React.CSSProperties}
          >
            <Knob
              aria-label={`Deck ${deck.deck_id} Low EQ`}
              size="xs"
              dragMode="vertical"
              min={0}
              max={1}
              step={0.01}
              defaultValue={0.5}
              anchor={0.5}
              value={deck.eq_low}
              valueLabel="auto"
              formatValue={formatEqPercent}
              onValueChange={(v) => api.setDeckEq(deck.deck_id, v, deck.eq_mid, deck.eq_high)}
            />
            <span className="audio-print">LOW</span>
          </div>

          {(() => {
            const deckFxKind: ColorFxKind = deck.color_fx ?? "filter";
            const deckFxMeta = COLOR_FX_META[deckFxKind] ?? COLOR_FX_META.filter;
            return (
              <div
                className="flex flex-col items-center gap-1"
                style={{ "--audio-accent": deckFxMeta.accent } as React.CSSProperties}
              >
                <Knob
                  aria-label={`Deck ${deck.deck_id} ${deckFxMeta.label}`}
                  size="xs"
                  dragMode="vertical"
                  min={-1}
                  max={1}
                  step={0.01}
                  defaultValue={0}
                  anchor={0}
                  value={deck.filter}
                  valueLabel="auto"
                  formatValue={(v) => formatColorFxValue(deckFxKind, v)}
                  onValueChange={(v) => api.setDeckFilter(deck.deck_id, v)}
                />
                <ColorFxPicker
                  kind={deckFxKind}
                  ariaLabel={`Select Deck ${deck.deck_id} Color FX`}
                  onChange={(next) => api.setDeckColorFx(deck.deck_id, next)}
                />
              </div>
            );
          })()}
        </div>

        {/* Deck Volume Knob with Integrated Live Level Meter Ring */}
        <div className="flex shrink-0 flex-col items-center gap-1.5 pt-1 pr-0.5">
          <VolumeKnob
            aria-label={`Deck ${deck.deck_id} Volume`}
            size="xs"
            dragMode="vertical"
            min={0}
            max={1}
            step={0.01}
            defaultValue={0.9}
            value={deck.volume}
            valueLabel="auto"
            formatValue={formatPercent}
            onValueChange={(v) => api.setDeckVolume(deck.deck_id, v)}
            source={liveMeters.decks[deckIdx]}
            meterMin={-60}
            meterMax={6}
            warnThreshold={-12}
            clipThreshold={0}
          />
          <span className="audio-print">VOL</span>
        </div>
      </div>

      {/* 4 Stem Columns × 8 Energy Slots */}
      <div
        className={cn(
          "grid min-h-0 flex-1 grid-cols-4 overflow-hidden",
          isTwoDeck ? "gap-2" : "gap-1.5"
        )}
      >
        {deck.columns.map((col: ColumnSnapshot, colIdx: number) => {
          const meta = STEM_META[col.stem_type];
          const isColPlaying = col.active_slot !== null;
          return (
            <div
              key={col.stem_type}
              className={cn(
                "flex min-h-0 min-w-0 flex-col gap-1 overflow-hidden rounded-lg border transition-colors",
                col.muted
                  ? "border-destructive/60 bg-destructive/[0.04]"
                  : "border-border bg-background/80",
                isTwoDeck ? "p-2" : "p-1.5"
              )}
              style={
                {
                  "--stem-color": meta.color,
                  "--stem-bg": meta.bg,
                  "--audio-accent": meta.color,
                } as React.CSSProperties
              }
            >
              {/* Stem Header */}
              <div className="flex shrink-0 flex-wrap items-center justify-between gap-x-1 gap-y-0.5">
                <span className="flex items-center gap-1 text-[10px] font-bold tracking-wider">
                  <Led
                    size="sm"
                    label={`${meta.label} active`}
                    on={isColPlaying && !col.muted}
                    style={{ color: meta.color }}
                  />
                  <span style={{ color: meta.color }}>{meta.short}</span>
                  {col.muted && (
                    <span className="rounded bg-destructive/20 px-1 py-[1px] font-mono text-[9px] font-bold leading-none text-destructive ring-1 ring-destructive/40">
                      MUTE
                    </span>
                  )}
                </span>
                <div className="flex shrink-0 items-center gap-0.5">
                  <Button
                    size="icon-xs"
                    variant={col.muted ? "destructive" : "ghost"}
                    className={cn(
                      isNarrow ? "size-4.5" : "size-5",
                      !col.muted && "text-muted-foreground hover:text-foreground"
                    )}
                    onClick={() => api.setColumnMute(deck.deck_id, col.stem_type, !col.muted)}
                    aria-label={`Mute Deck ${deck.deck_id} ${meta.label}`}
                    aria-pressed={col.muted}
                    title="Mute / Punch-in"
                  >
                    {col.muted ? <VolumeX className="size-3" /> : <Volume2 className="size-3" />}
                  </Button>
                  <Button
                    size="icon-xs"
                    variant={col.cue ? "default" : "ghost"}
                    className={cn(
                      isNarrow ? "size-4.5" : "size-5",
                      !col.cue && "text-muted-foreground hover:text-foreground"
                    )}
                    onClick={() => api.setColumnCue(deck.deck_id, col.stem_type, !col.cue)}
                    aria-label={`Cue Deck ${deck.deck_id} ${meta.label}`}
                    aria-pressed={col.cue}
                    title="Column Headphone Cue"
                  >
                    <Headphones className="size-3" />
                  </Button>
                  <Button
                    size="icon-xs"
                    variant="ghost"
                    className={cn(
                      isNarrow ? "size-4.5" : "size-5",
                      "text-muted-foreground hover:text-foreground"
                    )}
                    onClick={() => api.stopColumn(deck.deck_id, col.stem_type)}
                    aria-label={`Stop Deck ${deck.deck_id} ${meta.label}`}
                    title={`Stop ${meta.label}`}
                  >
                    <Square className="size-2 fill-current" />
                  </Button>
                </div>
              </div>

              {/* Loop Pads: Slots 1–8 with visual separation before Page 2 (rows 5–8) */}
              <div
                className={cn(
                  "flex min-h-0 flex-1 flex-col gap-1 overflow-y-auto pr-0.5 transition-opacity [scrollbar-width:thin]",
                  col.muted && "opacity-55"
                )}
              >
                {col.slots.map((slot, slotIdx) => {
                  const lengthInfo =
                    slot.state === "empty"
                      ? null
                      : formatLoopLength(slot.beat_count, slot.bar_count);
                  const displayLabel = slot.label ? stripTrailingBarTag(slot.label) : "";
                  const slotActiveStems =
                    slot.state === "empty"
                      ? []
                      : canonicalizeActiveStems(col.stem_type, slot.active_stems);
                  const isMultiStem =
                    slot.state !== "empty" &&
                    isMultiStemSelection(col.stem_type, slotActiveStems);
                  const slotHasPitched = slotActiveStems.some((s) => s !== "drums");
                  const hasKeyMismatch = Boolean(
                    slotHasPitched &&
                      slot.camelot_key &&
                      loadedTrack?.camelotKey &&
                      slot.camelot_key !== loadedTrack.camelotKey
                  );
                  const hasManualPitch = slotHasPitched && slot.semitone_override !== 0;
                  const isSlotDropTarget =
                    dropTargetSlot !== null &&
                    dropTargetSlot.stem === col.stem_type &&
                    dropTargetSlot.slot === slot.slot_order;

                  return (
                    <React.Fragment key={slot.slot_order}>
                      {slotIdx === 4 && (
                        <div
                          role="separator"
                          aria-label="Page 2 (Slots 5–8)"
                          title="Page 2 (Slots 5–8)"
                          className="my-1 flex shrink-0 items-center gap-1.5 px-0.5"
                        >
                          <span className="h-0 flex-1 border-t border-dashed border-muted-foreground/40" />
                          <span className="font-mono text-[10px] font-semibold tracking-wider whitespace-nowrap text-muted-foreground uppercase">
                            {isNarrow ? "P2" : "PAGE 2"}
                          </span>
                          <span className="h-0 flex-1 border-t border-dashed border-muted-foreground/40" />
                        </div>
                      )}
                      <div
                        role="button"
                        tabIndex={slot.state === "empty" ? -1 : 0}
                        data-drop-deck={deck.deck_id}
                        data-drop-stem={col.stem_type}
                        data-drop-slot={slot.slot_order}
                        onDragOver={(e) => e.preventDefault()}
                        onDrop={(e) => handleDropOnSlot(e, col.stem_type, slot.slot_order)}
                        onClick={() => {
                          if (slot.state === "empty") return;
                          api.toggleSlot(deck.deck_id, col.stem_type, slot.slot_order);
                        }}
                        onKeyDown={(e) => {
                          if (e.key !== "Enter" && e.key !== " ") return;
                          if (slot.state === "empty") return;
                          e.preventDefault();
                          api.toggleSlot(deck.deck_id, col.stem_type, slot.slot_order);
                        }}
                        className={cn(
                          "@container relative flex shrink-0 cursor-pointer flex-col gap-0.5 overflow-hidden rounded-md border px-1.5 py-1 transition-all",
                          isShortRow ? "h-[64px]" : "h-[88px]",
                          slot.state === "empty" &&
                            "items-center justify-center border-dashed border-border/70 bg-card/30 opacity-40 hover:opacity-65",
                          slot.state === "loaded" &&
                            "border-border border-l-[3px] bg-card/90 hover:border-border/90 hover:bg-accent/70",
                          slot.state === "playing" &&
                            "border-[color:var(--stem-color)] bg-[color:var(--stem-bg)] shadow-[0_0_12px_-3px_var(--stem-color)]",
                          slot.state === "queued" &&
                            "animate-pad-queued border-[color:var(--stem-color)]",
                          isSlotDropTarget &&
                            "!opacity-100 border-solid border-[color:var(--stem-color)] bg-[color:var(--stem-bg)] ring-2 ring-[color:var(--stem-color)]"
                        )}
                        style={
                          slot.state === "loaded"
                            ? { borderLeftColor: meta.color }
                            : undefined
                        }
                        title={
                          slot.label && lengthInfo
                            ? `${displayLabel} (${lengthInfo.full})${isMultiStem ? `\nStems: ${formatActiveStemsShort(slotActiveStems)}` : ""}${slot.lyrics_text ? `\n“${slot.lyrics_text}”` : ""}\nWarp: ${slot.warp_mode}${slot.camelot_key ? ` · Key: ${slot.camelot_key}` : ""} · Shift: ${slot.applied_semitones >= 0 ? "+" : ""}${slot.applied_semitones}st`
                            : "Drag a loop here from Library"
                        }
                      >
                        {slot.state === "empty" ? (
                          <span className="font-mono text-[10px] text-muted-foreground">
                            #{slot.slot_order + 1}
                          </span>
                        ) : (
                          <>
                            <div className="flex items-center justify-between gap-1 font-mono text-[10px] text-muted-foreground">
                              <div className="flex min-w-0 items-center gap-1 overflow-hidden">
                                <span className="shrink-0">#{slot.slot_order + 1}</span>
                                {isMultiStem && (
                                  <span
                                    className="inline-flex shrink-0 items-center gap-[3px] rounded bg-background/80 px-1 py-[2px] ring-1 ring-white/12"
                                    title={`Multi-stem loop: ${formatActiveStemsShort(slotActiveStems)}`}
                                  >
                                    {slotActiveStems.map((st) => (
                                      <span
                                        key={st}
                                        className="size-1.5 rounded-full"
                                        style={{ backgroundColor: STEM_META[st].color }}
                                      />
                                    ))}
                                  </span>
                                )}
                                {isShortRow && lengthInfo && (
                                  <span
                                    className="inline-flex shrink-0 items-center rounded bg-secondary/90 px-1 py-0.5 font-mono text-[10px] font-semibold leading-none text-secondary-foreground"
                                    title={`Loop length: ${lengthInfo.full}`}
                                  >
                                    <span className="hidden @[160px]:inline">
                                      {lengthInfo.medium}
                                    </span>
                                    <span className="@[160px]:hidden">{lengthInfo.compact}</span>
                                  </span>
                                )}
                                {isShortRow && hasKeyMismatch && slot.camelot_key && (
                                  <span
                                    className={cn(
                                      "inline-flex shrink-0 items-center rounded px-1 py-0.5 font-mono text-[10px] font-semibold leading-none",
                                      slot.key_distance_warning
                                        ? "border border-amber-500/70 bg-amber-500/20 text-amber-200"
                                        : "border border-border/70 bg-background/70 text-muted-foreground"
                                    )}
                                    title={`Different track key: ${slot.camelot_key}`}
                                  >
                                    {slot.key_distance_warning && (
                                      <AlertTriangle className="mr-0.5 size-2.5" />
                                    )}
                                    {slot.camelot_key}
                                  </span>
                                )}
                                {isShortRow && hasManualPitch && (
                                  <span
                                    className="shrink-0 rounded bg-primary/20 px-1 py-0.5 font-mono text-[10px] font-semibold leading-none text-primary"
                                    title={`Manual pitch override: ${slot.semitone_override > 0 ? "+" : ""}${slot.semitone_override} semitones`}
                                  >
                                    {slot.semitone_override > 0
                                      ? `+${slot.semitone_override}`
                                      : slot.semitone_override}
                                    st
                                  </span>
                                )}
                                {isShortRow && slot.warp_mode === "bar_lock" && (
                                  <span className="shrink-0 rounded bg-secondary px-1 py-0.5 font-mono text-[10px] font-semibold leading-none text-secondary-foreground">
                                    BAR
                                  </span>
                                )}
                              </div>
                              <div className="flex shrink-0 items-center gap-0.5">
                                {lengthInfo && (
                                  <SlotBeatCountdown
                                    deckIdx={deckIdx}
                                    colIdx={colIdx}
                                    totalBeats={lengthInfo.beats}
                                    playing={slot.state === "playing"}
                                    queued={slot.state === "queued"}
                                    color={meta.color}
                                  />
                                )}
                                <button
                                  type="button"
                                  className="inline-flex size-4 items-center justify-center rounded bg-background/60 text-muted-foreground hover:bg-background hover:text-foreground"
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    setEditingSlot({ stem: col.stem_type, slot });
                                  }}
                                  title="Warp mode (Beat-Lock / Bar-Lock) & Semitone override"
                                >
                                  <SlidersHorizontal className="size-2.5" />
                                </button>
                              </div>
                            </div>

                            <div className="truncate text-[11px] leading-snug font-semibold text-foreground">
                              {displayLabel}
                            </div>

                            {!isShortRow && lengthInfo && (
                              <div className="flex flex-nowrap items-center gap-1 overflow-hidden">
                                <span
                                  className="inline-flex shrink-0 items-center rounded bg-secondary/90 px-1 py-0.5 font-mono text-[10px] font-semibold leading-none text-secondary-foreground"
                                  title={`Loop length: ${lengthInfo.full}`}
                                >
                                  <span className="hidden @[126px]:inline">{lengthInfo.full}</span>
                                  <span className="hidden @[102px]:inline @[126px]:hidden">
                                    {lengthInfo.medium}
                                  </span>
                                  <span className="@[102px]:hidden">{lengthInfo.compact}</span>
                                </span>
                                {hasKeyMismatch && slot.camelot_key && (
                                  <span
                                    className={cn(
                                      "inline-flex shrink-0 items-center rounded px-1 py-0.5 font-mono text-[10px] font-semibold leading-none",
                                      slot.key_distance_warning
                                        ? "border border-amber-500/70 bg-amber-500/20 text-amber-200"
                                        : "border border-border/70 bg-background/70 text-muted-foreground"
                                    )}
                                    title={`Different track key: ${slot.camelot_key}`}
                                  >
                                    {slot.key_distance_warning && (
                                      <AlertTriangle className="mr-0.5 size-2.5" />
                                    )}
                                    {slot.camelot_key}
                                  </span>
                                )}
                                {hasManualPitch && (
                                  <span
                                    className="shrink-0 rounded bg-primary/20 px-1 py-0.5 font-mono text-[10px] font-semibold leading-none text-primary"
                                    title={`Manual pitch override: ${slot.semitone_override > 0 ? "+" : ""}${slot.semitone_override} semitones`}
                                  >
                                    {slot.semitone_override > 0
                                      ? `+${slot.semitone_override}`
                                      : slot.semitone_override}
                                    st
                                  </span>
                                )}
                                {slot.warp_mode === "bar_lock" && (
                                  <span className="shrink-0 rounded bg-secondary px-1 py-0.5 font-mono text-[10px] font-semibold leading-none text-secondary-foreground">
                                    BAR
                                  </span>
                                )}
                                {slot.pickup_ms > 5 && (
                                  <span className="shrink-0 rounded bg-secondary px-1 py-0.5 font-mono text-[10px] leading-none text-muted-foreground">
                                    +{Math.round(slot.pickup_ms)}ms
                                  </span>
                                )}
                              </div>
                            )}

                            <SlotWaveform
                              peaks={slot.waveform_peaks}
                              deckIdx={deckIdx}
                              colIdx={colIdx}
                              totalBeats={lengthInfo?.beats ?? Math.max(1, slot.bar_count) * 4}
                              effectiveBpm={deck.effective_bpm}
                              playing={slot.state === "playing"}
                              queued={slot.state === "queued"}
                              color={meta.color}
                              energyScore={slot.energy_score}
                              compact={isShortRow}
                            />
                          </>
                        )}
                      </div>
                    </React.Fragment>
                  );
                })}
              </div>

              {/* Per-column Hardware Channel Strip: FLT + Metered VOL Knobs */}
              <div
                className={cn(
                  "@container audio-body flex shrink-0 flex-col rounded-md border border-border/70",
                  isTwoDeck ? "px-2 py-2" : "px-1.5 py-1.5"
                )}
              >
                <div className="flex w-full min-w-0 flex-col items-center justify-center gap-2 @[88px]:flex-row @[88px]:justify-evenly @[88px]:gap-3">
                  {(() => {
                    const colFxKind: ColorFxKind = col.color_fx ?? "filter";
                    const colFxMeta = COLOR_FX_META[colFxKind] ?? COLOR_FX_META.filter;
                    return (
                      <div
                        className="flex flex-col items-center gap-1 pt-1.5"
                        style={
                          colFxKind !== "filter"
                            ? ({ "--audio-accent": colFxMeta.accent } as React.CSSProperties)
                            : undefined
                        }
                      >
                        <Knob
                          aria-label={`Deck ${deck.deck_id} ${meta.label} ${colFxMeta.label}`}
                          size="xs"
                          dragMode="vertical"
                          min={-1}
                          max={1}
                          step={0.01}
                          defaultValue={0}
                          anchor={0}
                          value={col.filter}
                          valueLabel="auto"
                          formatValue={(v) => formatColorFxValue(colFxKind, v)}
                          onValueChange={(v) =>
                            api.setColumnFilter(deck.deck_id, col.stem_type, v)
                          }
                        />
                        <ColorFxPicker
                          kind={colFxKind}
                          ariaLabel={`Select Deck ${deck.deck_id} ${meta.label} Color FX`}
                          onChange={(next) =>
                            api.setColumnColorFx(deck.deck_id, col.stem_type, next)
                          }
                        />
                      </div>
                    );
                  })()}

                  <div className="flex flex-col items-center gap-1 pt-1.5">
                    <VolumeKnob
                      aria-label={`Deck ${deck.deck_id} ${meta.label} Volume`}
                      size="xs"
                      dragMode="vertical"
                      min={0}
                      max={1}
                      step={0.01}
                      defaultValue={0.9}
                      value={col.volume}
                      valueLabel="auto"
                      formatValue={formatPercent}
                      onValueChange={(v) => api.setColumnVolume(deck.deck_id, col.stem_type, v)}
                      source={liveMeters.cols[deckIdx][colIdx]}
                      meterMin={-60}
                      meterMax={6}
                      warnThreshold={-12}
                      clipThreshold={0}
                    />
                    <span className="audio-print">VOL</span>
                  </div>
                </div>
              </div>
            </div>
          );
        })}
      </div>

      {/* Per-Slot Warp & Key Override Dialog */}
      <Dialog open={editingSlot !== null} onOpenChange={(open) => !open && setEditingSlot(null)}>
        <DialogContent className="sm:max-w-sm">
          {editingSlot && (
            <>
              <DialogHeader>
                <div className="flex flex-wrap items-center gap-1.5">
                  <Badge
                    variant="outline"
                    style={{
                      color: STEM_META[editingSlot.stem].color,
                      borderColor: STEM_META[editingSlot.stem].border,
                      background: STEM_META[editingSlot.stem].bg,
                    }}
                  >
                    DECK {deck.deck_id} · {editingSlot.stem.toUpperCase()} #{editingSlot.slot.slot_order + 1}
                  </Badge>
                  {(() => {
                    const activeStems = canonicalizeActiveStems(
                      editingSlot.stem,
                      editingSlot.slot.active_stems
                    );
                    if (!isMultiStemSelection(editingSlot.stem, activeStems)) return null;
                    return (
                      <div className="flex items-center gap-1">
                        {activeStems.map((st) => (
                          <Badge
                            key={st}
                            variant="outline"
                            className="h-5 px-1.5 font-mono text-[10px]"
                            style={{
                              color: STEM_META[st].color,
                              borderColor: STEM_META[st].border,
                              background: STEM_META[st].bg,
                            }}
                          >
                            {STEM_META[st].short}
                          </Badge>
                        ))}
                      </div>
                    );
                  })()}
                  <Badge variant="secondary" className="font-mono text-[11px]">
                    {formatLoopLength(editingSlot.slot.beat_count, editingSlot.slot.bar_count).full}
                  </Badge>
                  {editingSlot.slot.camelot_key && (
                    <Badge variant="outline" className="font-mono text-[11px]">
                      {editingSlot.slot.camelot_key}
                    </Badge>
                  )}
                </div>
                <DialogTitle className="text-sm">
                  {editingSlot.slot.label ? stripTrailingBarTag(editingSlot.slot.label) : ""}
                </DialogTitle>
                <DialogDescription className="text-xs">
                  Configure dynamic beatgrid warp behavior and manual pitch override for this pad.
                </DialogDescription>
              </DialogHeader>

              <div className="flex flex-col gap-4 py-1">
                <div className="flex items-center justify-between gap-2">
                  <span className="text-xs font-medium text-muted-foreground">
                    Dynamic Beatgrid Warp
                  </span>
                  <ToggleGroup
                    spacing={0}
                    variant="outline"
                    size="sm"
                    value={[editingSlot.slot.warp_mode]}
                    onValueChange={(vals) => {
                      const mode = vals[0] as "beat_lock" | "bar_lock" | undefined;
                      if (!mode) return;
                      api.setSlotWarpMode(
                        deck.deck_id,
                        editingSlot.stem,
                        editingSlot.slot.slot_order,
                        mode
                      );
                      setEditingSlot({
                        ...editingSlot,
                        slot: { ...editingSlot.slot, warp_mode: mode },
                      });
                    }}
                  >
                    <ToggleGroupItem
                      value="beat_lock"
                      className="h-7 px-2.5 text-xs data-pressed:bg-primary data-pressed:text-primary-foreground"
                    >
                      Beat-Lock
                    </ToggleGroupItem>
                    <ToggleGroupItem
                      value="bar_lock"
                      className="h-7 px-2.5 text-xs data-pressed:bg-primary data-pressed:text-primary-foreground"
                    >
                      Bar-Lock (Swing)
                    </ToggleGroupItem>
                  </ToggleGroup>
                </div>

                {canonicalizeActiveStems(
                  editingSlot.stem,
                  editingSlot.slot.active_stems
                ).some((s) => s !== "drums") && (
                  <div className="flex flex-col gap-3 rounded-lg border border-border bg-card/70 p-3">
                    <div className="flex items-center justify-between">
                      <span className="text-xs font-medium text-muted-foreground">
                        Manual Semitone Override
                      </span>
                      <ValueDisplay
                        kind="semitones"
                        size="sm"
                        value={editingSlot.slot.semitone_override}
                        className="font-bold text-primary"
                      />
                    </div>

                    <div className="px-1">
                      <Fader
                        aria-label="Manual Semitone Override"
                        orientation="horizontal"
                        size="sm"
                        min={-12}
                        max={12}
                        step={1}
                        anchor={0}
                        defaultValue={0}
                        marks={SEMITONE_MARKS}
                        value={Math.max(-12, Math.min(12, editingSlot.slot.semitone_override))}
                        formatValue={(v) => `${v > 0 ? "+" : ""}${v} st`}
                        onValueChange={(st) => {
                          api.setSlotSemitoneOverride(
                            deck.deck_id,
                            editingSlot.stem,
                            editingSlot.slot.slot_order,
                            st
                          );
                          setEditingSlot({
                            ...editingSlot,
                            slot: { ...editingSlot.slot, semitone_override: st },
                          });
                        }}
                      />
                    </div>

                    <div className="flex items-center justify-end gap-1.5">
                      <Button
                        size="xs"
                        variant="outline"
                        onClick={() => {
                          const next = Math.max(-24, editingSlot.slot.semitone_override - 12);
                          api.setSlotSemitoneOverride(
                            deck.deck_id,
                            editingSlot.stem,
                            editingSlot.slot.slot_order,
                            next
                          );
                          setEditingSlot({
                            ...editingSlot,
                            slot: { ...editingSlot.slot, semitone_override: next },
                          });
                        }}
                      >
                        -12 (Oct)
                      </Button>
                      <Button
                        size="xs"
                        variant="secondary"
                        onClick={() => {
                          api.setSlotSemitoneOverride(
                            deck.deck_id,
                            editingSlot.stem,
                            editingSlot.slot.slot_order,
                            0
                          );
                          setEditingSlot({
                            ...editingSlot,
                            slot: { ...editingSlot.slot, semitone_override: 0 },
                          });
                        }}
                      >
                        Reset
                      </Button>
                      <Button
                        size="xs"
                        variant="outline"
                        onClick={() => {
                          const next = Math.min(24, editingSlot.slot.semitone_override + 12);
                          api.setSlotSemitoneOverride(
                            deck.deck_id,
                            editingSlot.stem,
                            editingSlot.slot.slot_order,
                            next
                          );
                          setEditingSlot({
                            ...editingSlot,
                            slot: { ...editingSlot.slot, semitone_override: next },
                          });
                        }}
                      >
                        +12 (Oct)
                      </Button>
                    </div>
                  </div>
                )}
              </div>

              <DialogFooter className="sm:justify-between">
                <Button
                  size="sm"
                  variant="destructive"
                  onClick={() => {
                    api.clearSlot(deck.deck_id, editingSlot.stem, editingSlot.slot.slot_order);
                    setEditingSlot(null);
                  }}
                >
                  Clear Slot
                </Button>
                <Button size="sm" onClick={() => setEditingSlot(null)}>
                  Done
                </Button>
              </DialogFooter>
            </>
          )}
        </DialogContent>
      </Dialog>
    </section>
  );
});

const RING_R = 5.5;
const RING_CIRC = 2 * Math.PI * RING_R;

function computeRemainingBeats(progress: number, totalBeats: number): number {
  const safeTotal = Math.max(1, Math.round(totalBeats));
  const clamped = Math.max(0, Math.min(1, Number.isFinite(progress) ? progress : 0));
  const elapsedBeats = Math.min(safeTotal - 1, Math.floor(clamped * safeTotal));
  return Math.max(0, safeTotal - 1 - elapsedBeats);
}

/**
 * Corner beat badge:
 * - When not playing: displays total beats in the loop (e.g. `32`).
 * - When playing: displays a live SVG progress ring + zero-React-render beat countdown going down to `0` on each beat.
 */
const SlotBeatCountdown: React.FC<{
  deckIdx: number;
  colIdx: number;
  totalBeats: number;
  playing: boolean;
  queued: boolean;
  color: string;
}> = React.memo(({ deckIdx, colIdx, totalBeats, playing, queued, color }) => {
  const circleRef = useRef<SVGCircleElement | null>(null);
  const countRef = useRef<HTMLSpanElement | null>(null);

  useEffect(() => {
    if (!playing) return;
    let lastShown = -1;
    const apply = (prog: number) => {
      const clamped = Math.max(0, Math.min(1, Number.isFinite(prog) ? prog : 0));
      const circleEl = circleRef.current;
      if (circleEl) {
        circleEl.style.strokeDashoffset = String(RING_CIRC * (1 - clamped));
      }
      const remaining = computeRemainingBeats(clamped, totalBeats);
      if (remaining !== lastShown) {
        lastShown = remaining;
        const countEl = countRef.current;
        if (countEl) {
          countEl.textContent = String(remaining);
        }
      }
    };
    apply(liveMeters.getColProgress(deckIdx, colIdx));
    return liveMeters.subscribeColProgress(deckIdx, colIdx, apply);
  }, [deckIdx, colIdx, playing, totalBeats]);

  if (!playing) {
    return (
      <span
        className={cn(
          "inline-flex h-4 shrink-0 items-center rounded bg-background/60 px-1 font-mono text-[10px] font-semibold leading-none tabular-nums",
          queued ? "text-foreground/90" : "text-muted-foreground"
        )}
        title={`${totalBeats} ${totalBeats === 1 ? "beat" : "beats"}`}
      >
        {totalBeats}
      </span>
    );
  }

  const initialRemaining = computeRemainingBeats(
    liveMeters.getColProgress(deckIdx, colIdx),
    totalBeats
  );

  return (
    <span
      className="inline-flex h-4 shrink-0 items-center gap-1 rounded bg-background/75 px-1 font-mono text-[10px] font-bold leading-none tabular-nums ring-1 ring-white/10"
      title={`Beats remaining (of ${totalBeats})`}
    >
      <svg width={11} height={11} viewBox="0 0 14 14" aria-hidden="true" className="shrink-0">
        <circle
          cx={7}
          cy={7}
          r={RING_R}
          fill="none"
          stroke="currentColor"
          className="text-border"
          strokeWidth={2}
        />
        <circle
          ref={circleRef}
          cx={7}
          cy={7}
          r={RING_R}
          fill="none"
          stroke={color}
          strokeWidth={2}
          strokeDasharray={RING_CIRC}
          strokeDashoffset={RING_CIRC}
          transform="rotate(-90 7 7)"
        />
      </svg>
      <span ref={countRef} style={{ color }}>
        {initialRemaining}
      </span>
    </span>
  );
});
