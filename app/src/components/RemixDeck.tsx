import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  Headphones,
  MoreHorizontal,
  Pencil,
  Plus,
  RefreshCw,
  SlidersHorizontal,
  Square,
  Trash2,
  Volume2,
  VolumeX,
  Zap,
} from "lucide-react";
import { api } from "@/api";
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
import { Input } from "@/components/ui/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Switch } from "@/components/ui/switch";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { liveMeters } from "@/lib/liveMeters";
import { cn } from "@/lib/utils";
import { SlotWaveform } from "./SlotWaveform";
import {
  CAMELOT_COLORS,
  CAMELOT_KEYS,
  COLOR_FX_LIST,
  COLOR_FX_META,
  STEM_META,
  TRACK_COLOR_PALETTE,
  canonicalizeActiveStems,
  formatActiveStemsShort,
  isCamelotAdjacent,
  resolveSampleAccentColor,
  type ColorFxKind,
  type ColumnSnapshot,
  type DeckId,
  type DeckLayoutVariant,
  type DeckSnapshot,
  type SamplePlayMode,
  type SlotPickerTarget,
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
  onOpenSamplePicker: (target: SlotPickerTarget) => void;
  onOpenPrep?: (trackId: string) => void;
  onNotify: (msg: string) => void;
  isDropTarget?: boolean;
  dropTargetKind?: "load" | "pending" | "instant" | "unanalyzed" | "loop" | null;
  dropTargetTitle?: string | null;
  dropTargetSlot?: { stem: StemType; slot: number } | null;
  dragSourceSlot?: { col: number; slot: number } | null;
  dragTargetSlot?: { col: number; slot: number; isSwap: boolean } | null;
  onSlotPointerDown?: (
    deckId: DeckId,
    colIdx: number,
    slot: SlotSnapshot,
    fallbackStem: StemType,
    e: React.PointerEvent
  ) => void;
}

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
    layout,
    masterDeck,
    masterBpm,
    masterCamelot,
    onOpenSamplePicker,
    onOpenPrep,
    onNotify,
    isDropTarget = false,
    dropTargetKind = null,
    dropTargetTitle = null,
    dropTargetSlot = null,
    dragSourceSlot = null,
    dragTargetSlot = null,
    onSlotPointerDown,
  }) => {
  const isTwoDeck = layout === "two-deck";
  const isNarrow = layout === "four-compact";
  const isShortRow = layout === "four-grid";
  const dropStyle = DECK_DROP_STYLES[deck.deck_id];
  const [editingSlot, setEditingSlot] = useState<{
    colIdx: number;
    stem: StemType;
    slot: SlotSnapshot;
  } | null>(null);
  const [slotMenuState, setSlotMenuState] = useState<{
    colIdx: number;
    stem: StemType;
    slot: SlotSnapshot;
    x: number;
    y: number;
  } | null>(null);
  const [editingDeckName, setEditingDeckName] = useState(false);
  const [deckNameDraft, setDeckNameDraft] = useState("");
  const [editingColIdx, setEditingColIdx] = useState<number | null>(null);
  const [colLabelDraft, setColLabelDraft] = useState("");

  // Sample edit dialog local fields
  const [editLabelDraft, setEditLabelDraft] = useState("");
  const [editBpmDraft, setEditBpmDraft] = useState("");
  const [editKeyDraft, setEditKeyDraft] = useState("");

  useEffect(() => {
    if (!editingSlot) return;
    setEditLabelDraft(editingSlot.slot.label ?? "");
    setEditBpmDraft(editingSlot.slot.bpm ? editingSlot.slot.bpm.toFixed(1) : "");
    setEditKeyDraft(editingSlot.slot.camelot_key ?? "");
  }, [editingSlot?.slot.loop_id, editingSlot?.colIdx, editingSlot?.slot.slot_order]);

  useEffect(() => {
    if (!slotMenuState) return;
    const close = () => setSlotMenuState(null);
    window.addEventListener("pointerdown", close);
    window.addEventListener("keydown", close);
    return () => {
      window.removeEventListener("pointerdown", close);
      window.removeEventListener("keydown", close);
    };
  }, [slotMenuState]);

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

  const deckStats = useMemo(() => {
    let loadedCount = 0;
    let playingCount = 0;
    const items = deck.columns.map((col, idx) => {
      const playingSlot =
        col.active_slot !== null
          ? col.slots.find((s) => s.slot_order === col.active_slot) ?? null
          : null;
      const queuedSlot =
        col.queued_slot !== null
          ? col.slots.find((s) => s.slot_order === col.queued_slot) ?? null
          : null;
      const colLoaded = col.slots.filter((s) => s.state !== "empty").length;
      loadedCount += colLoaded;
      if (playingSlot) playingCount += 1;
      const accent = playingSlot
        ? resolveSampleAccentColor(playingSlot.stem_type ?? col.stem_type, playingSlot.color)
        : queuedSlot
          ? resolveSampleAccentColor(queuedSlot.stem_type ?? col.stem_type, queuedSlot.color)
          : { color: "#38bdf8", bg: "rgba(56,189,248,0.16)", border: "rgba(56,189,248,0.5)" };
      return {
        colIdx: idx,
        colNum: idx + 1,
        label: col.label?.trim() || `Col ${idx + 1}`,
        color: accent.color,
        playing: playingSlot !== null,
        queued: queuedSlot !== null,
        hasLoaded: colLoaded > 0,
        activeLabel: playingSlot?.label ? stripTrailingBarTag(playingSlot.label) : null,
      };
    });
    const playingItems = items.filter((i) => i.playing);
    return {
      items,
      loadedCount,
      playingCount,
      isPlaying: playingCount > 0,
      tooltip:
        playingItems.length > 0
          ? `Playing: ${playingItems
              .map((i) => (i.activeLabel ? `${i.label} (${i.activeLabel})` : i.label))
              .join(" · ")}`
          : loadedCount > 0
            ? `${loadedCount} ${loadedCount === 1 ? "sample" : "samples"} loaded — click a pad to play`
            : `Deck ${deck.deck_id} empty — click any slot to pick a sample`,
    };
  }, [deck.columns, deck.deck_id]);

  const handleDropOnSlot = async (
    e: React.DragEvent,
    colIdx: number,
    slotIdx: number
  ) => {
    e.preventDefault();
    const loopId = e.dataTransfer.getData("application/x-mashedup-loop-id");
    if (!loopId) return;
    try {
      await api.loadSampleToSlot(deck.deck_id, colIdx, slotIdx, loopId);
      onNotify(`Loaded sample into Deck ${deck.deck_id} · Col ${colIdx + 1} · Slot ${slotIdx + 1}`);
    } catch (err) {
      onNotify(`Drop load failed: ${String(err)}`);
    }
  };

  const commitDeckName = () => {
    setEditingDeckName(false);
    const cleaned = deckNameDraft.trim();
    const defaultName = `Deck ${deck.deck_id}`;
    api.setDeckName(deck.deck_id, !cleaned || cleaned === defaultName ? null : cleaned);
  };

  const commitColLabel = (colIdx: number) => {
    setEditingColIdx(null);
    const cleaned = colLabelDraft.trim();
    api.setColumnLabel(deck.deck_id, colIdx, cleaned || null);
  };

  const deckDisplayName = deck.name?.trim() || `Deck ${deck.deck_id}`;

  return (
    <section
      data-drop-deck={deck.deck_id}
      className={cn(
        "relative flex min-h-0 flex-col overflow-hidden rounded-xl border border-border bg-card shadow-sm transition-shadow",
        isTwoDeck ? "gap-2 p-2.5" : isShortRow ? "gap-1.5 p-1.5" : "gap-1.5 p-2",
        isDropTarget && dropStyle.ring
      )}
    >
      {isDropTarget && dropTargetKind === "loop" && !dropTargetSlot && (
        <div
          className={cn(
            "pointer-events-none absolute inset-0 z-20 flex items-center justify-center rounded-xl backdrop-blur-[2px]",
            dropStyle.overlay
          )}
        >
          <div
            className={cn(
              "flex max-w-[85%] items-center gap-2.5 rounded-xl border bg-[#0e1015]/95 px-4 py-2.5 shadow-2xl",
              dropStyle.pillBorder
            )}
          >
            <span
              className={cn(
                "inline-flex size-7 shrink-0 items-center justify-center rounded-md text-sm font-extrabold",
                DECK_BADGE_STYLES[deck.deck_id]
              )}
            >
              {deck.deck_id}
            </span>
            <div className="min-w-0">
              <div className="text-xs font-bold tracking-wide text-white uppercase">
                Drop Sample onto a Slot in {deckDisplayName}
              </div>
              {dropTargetTitle && (
                <div className="truncate text-[11px] text-zinc-300">{dropTargetTitle}</div>
              )}
            </div>
          </div>
        </div>
      )}

      {/* Deck Header — Sample Deck Name + Loaded/Playing Count + Master, Cue & Stop */}
      <div
        className={cn(
          "flex shrink-0 items-center justify-between gap-2 border-b border-border/80",
          isShortRow ? "pb-1.5" : "pb-2"
        )}
      >
        {/* Left: Deck Badge + Editable Deck Name + Sample Count */}
        <div className="flex min-w-0 flex-1 items-center gap-2">
          <span
            className={cn(
              "inline-flex shrink-0 items-center justify-center rounded-md font-extrabold shadow-sm ring-1 ring-white/15",
              isTwoDeck ? "size-8 text-sm" : "size-7 text-xs",
              DECK_BADGE_STYLES[deck.deck_id],
              deckStats.isPlaying && DECK_PLAYING_ART_RING[deck.deck_id]
            )}
          >
            {deck.deck_id}
          </span>

          <div className="flex min-w-0 flex-1 flex-col justify-center">
            {editingDeckName ? (
              <Input
                value={deckNameDraft}
                onChange={(e) => setDeckNameDraft(e.target.value)}
                onBlur={commitDeckName}
                onKeyDown={(e) => {
                  if (e.key === "Enter") commitDeckName();
                  if (e.key === "Escape") setEditingDeckName(false);
                }}
                className="h-6 max-w-[180px] bg-background/90 px-1.5 text-xs font-semibold"
                autoFocus
                maxLength={28}
              />
            ) : (
              <button
                type="button"
                onClick={() => {
                  setDeckNameDraft(deck.name?.trim() || `Deck ${deck.deck_id}`);
                  setEditingDeckName(true);
                }}
                className="group inline-flex min-w-0 max-w-full items-center gap-1 text-left"
                title="Click to rename deck"
              >
                <span
                  className={cn(
                    "truncate font-semibold tracking-[-0.01em] text-foreground",
                    isTwoDeck ? "text-sm" : "text-xs"
                  )}
                >
                  {deckDisplayName}
                </span>
                <Pencil className="size-2.5 shrink-0 text-muted-foreground/40 opacity-0 transition-opacity group-hover:opacity-100" />
              </button>
            )}

            <div className="flex min-w-0 items-center gap-1.5 font-mono text-[10.5px] leading-tight text-muted-foreground">
              {deckStats.loadedCount > 0 ? (
                <>
                  <span>
                    {deckStats.loadedCount} {deckStats.loadedCount === 1 ? "sample" : "samples"}
                  </span>
                  {deckStats.playingCount > 0 && (
                    <span className="font-semibold text-emerald-400">
                      · {deckStats.playingCount} playing
                    </span>
                  )}
                </>
              ) : (
                <span className="truncate text-muted-foreground/65">
                  Click any empty slot to add a sample
                </span>
              )}
            </div>
          </div>
        </div>

        {/* Right: Live 4-Column Activity | Master, Cue & Stop */}
        <div className="flex shrink-0 items-center gap-1.5">
          {!isNarrow && (
            <>
              <Tooltip>
                <TooltipTrigger
                  render={
                    <div
                      className={cn(
                        "flex h-6 items-end gap-[3px] rounded-md px-1.5 py-1 transition-colors",
                        deckStats.isPlaying ? "bg-white/[0.05]" : "opacity-55"
                      )}
                      aria-label={deckStats.tooltip}
                    />
                  }
                >
                  {deckStats.items.map((item, idx) => (
                    <span
                      key={item.colIdx}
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
                              backgroundColor: item.color,
                              animationDelay: `${idx * 140}ms`,
                            }
                          : undefined
                      }
                    />
                  ))}
                </TooltipTrigger>
                <TooltipContent>{deckStats.tooltip}</TooltipContent>
              </Tooltip>

              <span className="h-5 w-px bg-border/80" aria-hidden="true" />
            </>
          )}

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
                  ? `${deckDisplayName} is the Master Deck — synced decks follow its BPM (${deck.effective_bpm.toFixed(1)}) & Key (${deck.effective_camelot})`
                  : `Make ${deckDisplayName} the Master Deck`}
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
                    className={cn("size-6", !deckStats.isPlaying && "opacity-70 hover:opacity-100")}
                    onClick={() => api.stopDeck(deck.deck_id)}
                    aria-label={`Stop Deck ${deck.deck_id}`}
                  />
                }
              >
                <Square className="size-2.5 fill-current" />
              </TooltipTrigger>
              <TooltipContent>Stop {deckDisplayName}</TooltipContent>
            </Tooltip>
          </div>
        </div>
      </div>

      {/* Per-Deck Master BPM (+ Sync) & Master Key (+ Key Sync) Strip */}
      <div
        className={cn(
          "audio-body flex shrink-0 flex-wrap items-center justify-between gap-1.5 rounded-lg border px-2 py-1",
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
                ? `Master ${deckDisplayName} BPM: ${deck.bpm.toFixed(1)} — all samples on this deck sync to this BPM`
                : isBpmSynced
                  ? `Synced to Master Deck ${masterDeck} (${masterBpm.toFixed(1)} BPM) — edit to unlock`
                  : `${deckDisplayName} BPM: ${deck.bpm.toFixed(1)} — all samples on this deck sync to this BPM`}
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
                ? `${deckDisplayName} is Master — other decks sync BPM to this deck`
                : isBpmSynced
                  ? `BPM synced to Master Deck ${masterDeck} (${masterBpm.toFixed(1)} BPM) — click to unlock`
                  : `Sync ${deckDisplayName} BPM to Master Deck ${masterDeck} (${masterBpm.toFixed(1)} BPM)`}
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
                isKeySynced && "border-sky-500/50",
                deck.is_master && "border-amber-500/50"
              )}
              aria-label={`Deck ${deck.deck_id} Key`}
              title={`${deckDisplayName} Master Key: ${deck.effective_camelot}${activeCamelot ? ` (${activeCamelot.name})` : ""} — pitched samples sync to this key`}
            >
              <SelectValue>
                <span className="inline-flex items-center gap-1 truncate">
                  <span
                    className="font-bold"
                    style={effectiveCamelotColor ? { color: effectiveCamelotColor } : undefined}
                  >
                    {deck.effective_camelot}
                  </span>
                  {!isNarrow && activeCamelot && (
                    <span className="truncate font-sans text-[11px] font-normal text-muted-foreground">
                      · {activeCamelot.name}
                    </span>
                  )}
                </span>
              </SelectValue>
            </SelectTrigger>
            <SelectContent align="end">
              {CAMELOT_KEYS.map((k) => (
                <SelectItem key={k.code} value={k.code} className="text-xs">
                  <span
                    className="font-mono font-bold"
                    style={{ color: CAMELOT_COLORS[k.code] }}
                  >
                    {k.code}
                  </span>
                  <span className="text-muted-foreground">· {k.name}</span>
                </SelectItem>
              ))}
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
                ? `${deckDisplayName} is Key Master — other decks sync key to ${deck.effective_camelot}`
                : isKeySynced
                  ? isAdjacentToMaster
                    ? `Harmonic match with Master Deck ${masterDeck} (${masterCamelot}) — click to unlock`
                    : `Key synced to Master Deck ${masterDeck} (${masterCamelot}) — click to unlock`
                  : `Sync ${deckDisplayName} key to Master Deck ${masterDeck} (${masterCamelot})`}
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

      {/* 4 Numbered Columns (1–4) × 8 Sample Slots */}
      <div
        className={cn(
          "grid min-h-0 flex-1 grid-cols-4 overflow-hidden",
          isTwoDeck ? "gap-2" : "gap-1.5"
        )}
      >
        {deck.columns.map((col: ColumnSnapshot, colIdx: number) => {
          const colNum = colIdx + 1;
          const isColPlaying = col.active_slot !== null;
          const activeSlotObj =
            col.active_slot !== null
              ? col.slots.find((s) => s.slot_order === col.active_slot) ?? null
              : null;
          const colAccentColor = activeSlotObj
            ? resolveSampleAccentColor(
                activeSlotObj.stem_type ?? col.stem_type,
                activeSlotObj.color
              ).color
            : "#38bdf8";
          const isLaneDropTarget =
            dragTargetSlot !== null &&
            dragTargetSlot.col === colIdx &&
            !(dragSourceSlot && dragSourceSlot.col === colIdx);

          return (
            <div
              key={colIdx}
              data-drop-deck={deck.deck_id}
              data-drop-col={colIdx}
              className={cn(
                "flex min-h-0 min-w-0 flex-col gap-1 overflow-hidden rounded-lg border transition-colors",
                isLaneDropTarget
                  ? dragTargetSlot?.isSwap
                    ? "border-amber-400/60 bg-amber-500/[0.04]"
                    : "border-sky-400/60 bg-sky-500/[0.04]"
                  : col.muted
                    ? "border-destructive/60 bg-destructive/[0.04]"
                    : "border-border bg-background/80",
                isTwoDeck ? "p-2" : "p-1.5"
              )}
              style={
                {
                  "--audio-accent": colAccentColor,
                } as React.CSSProperties
              }
            >
              {/* Numbered Column Header (1..4 + optional custom label) */}
              <div className="flex shrink-0 flex-wrap items-center justify-between gap-x-1 gap-y-0.5">
                <div className="flex min-w-0 flex-1 items-center gap-1">
                  <Led
                    size="sm"
                    label={`Column ${colNum} active`}
                    on={isColPlaying && !col.muted}
                    style={{ color: colAccentColor }}
                  />
                  {editingColIdx === colIdx ? (
                    <Input
                      value={colLabelDraft}
                      onChange={(e) => setColLabelDraft(e.target.value)}
                      onBlur={() => commitColLabel(colIdx)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") commitColLabel(colIdx);
                        if (e.key === "Escape") setEditingColIdx(null);
                      }}
                      placeholder={`Col ${colNum}`}
                      className="h-4.5 min-w-0 flex-1 bg-background px-1 font-mono text-[10px]"
                      autoFocus
                      maxLength={14}
                    />
                  ) : (
                    <button
                      type="button"
                      onClick={() => {
                        setColLabelDraft(col.label ?? "");
                        setEditingColIdx(colIdx);
                      }}
                      className="group inline-flex min-w-0 items-center gap-1 truncate rounded px-0.5 text-left font-mono text-[10px] font-bold tracking-wider text-foreground/90 hover:bg-white/[0.05]"
                      title={`Column ${colNum}${col.label ? ` · ${col.label}` : ""} — click to set custom label`}
                    >
                      <span className="inline-flex size-4 shrink-0 items-center justify-center rounded bg-white/[0.08] text-[10px] font-extrabold text-foreground">
                        {colNum}
                      </span>
                      {col.label && (
                        <span className="truncate font-sans text-[10px] font-semibold tracking-normal text-muted-foreground">
                          {col.label}
                        </span>
                      )}
                    </button>
                  )}
                  {col.muted && (
                    <span className="rounded bg-destructive/20 px-1 py-[1px] font-mono text-[9px] font-bold leading-none text-destructive ring-1 ring-destructive/40">
                      MUTE
                    </span>
                  )}
                </div>
                <div className="flex shrink-0 items-center gap-0.5">
                  <Button
                    size="icon-xs"
                    variant={col.muted ? "destructive" : "ghost"}
                    className={cn(
                      isNarrow ? "size-4.5" : "size-5",
                      !col.muted && "text-muted-foreground hover:text-foreground"
                    )}
                    onClick={() => api.setColumnMute(deck.deck_id, col.stem_type, !col.muted)}
                    aria-label={`Mute Deck ${deck.deck_id} Column ${colNum}`}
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
                    aria-label={`Cue Deck ${deck.deck_id} Column ${colNum}`}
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
                    aria-label={`Stop Deck ${deck.deck_id} Column ${colNum}`}
                    title={`Stop Column ${colNum}`}
                  >
                    <Square className="size-2 fill-current" />
                  </Button>
                </div>
              </div>

              {/* Sample Pads: Slots 1–8 with visual separation before Page 2 (rows 5–8) */}
              <div
                data-slot-scroll="true"
                className={cn(
                  "flex min-h-0 flex-1 flex-col gap-1 overflow-y-auto pr-0.5 transition-opacity [scrollbar-width:thin]",
                  col.muted && "opacity-55"
                )}
              >
                {col.slots.map((slot, slotIdx) => {
                  const isEmpty = slot.state === "empty";
                  const primaryStem = slot.stem_type ?? col.stem_type;
                  const sampleAccent = resolveSampleAccentColor(primaryStem, slot.color);
                  const lengthInfo = isEmpty
                    ? null
                    : formatLoopLength(slot.beat_count, slot.bar_count);
                  const displayLabel = slot.label ? stripTrailingBarTag(slot.label) : "";
                  const slotActiveStems = isEmpty
                    ? []
                    : canonicalizeActiveStems(primaryStem, slot.active_stems);
                  const isOneShot = !isEmpty && slot.play_mode === "one_shot";
                  const isKeySyncOff = !isEmpty && slot.key_sync === false;
                  const slotHasPitched =
                    slotActiveStems.some((s) => s !== "drums") && !isKeySyncOff;
                  const hasKeyShift = slotHasPitched && slot.applied_semitones !== 0;
                  const isDragSource =
                    dragSourceSlot !== null &&
                    dragSourceSlot.col === colIdx &&
                    dragSourceSlot.slot === slot.slot_order;
                  const isDragTarget =
                    dragTargetSlot !== null &&
                    dragTargetSlot.col === colIdx &&
                    dragTargetSlot.slot === slot.slot_order;
                  const isSwapTarget = isDragTarget && Boolean(dragTargetSlot?.isSwap);
                  const isSlotDropTarget =
                    (dropTargetSlot !== null &&
                      dropTargetSlot.stem === col.stem_type &&
                      dropTargetSlot.slot === slot.slot_order) ||
                    (isDragTarget && !isSwapTarget);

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
                        tabIndex={0}
                        data-drop-deck={deck.deck_id}
                        data-drop-stem={col.stem_type}
                        data-drop-col={colIdx}
                        data-drop-slot={slot.slot_order}
                        onDragOver={(e) => e.preventDefault()}
                        onDrop={(e) => handleDropOnSlot(e, colIdx, slot.slot_order)}
                        onPointerDown={(e) => {
                          if (isEmpty || !onSlotPointerDown) return;
                          if (e.button !== 0) return;
                          if ((e.target as HTMLElement).closest("button")) return;
                          onSlotPointerDown(deck.deck_id, colIdx, slot, col.stem_type, e);
                        }}
                        onClick={(e) => {
                          if (isEmpty) {
                            onOpenSamplePicker({
                              deck: deck.deck_id,
                              col: colIdx,
                              slot: slot.slot_order,
                            });
                            return;
                          }
                          api.toggleSlot(deck.deck_id, col.stem_type, slot.slot_order, e.shiftKey);
                        }}
                        onContextMenu={(e) => {
                          if (isEmpty) return;
                          e.preventDefault();
                          e.stopPropagation();
                          setSlotMenuState({
                            colIdx,
                            stem: col.stem_type,
                            slot,
                            x: e.clientX,
                            y: e.clientY,
                          });
                        }}
                        onKeyDown={(e) => {
                          if (e.key !== "Enter" && e.key !== " ") return;
                          e.preventDefault();
                          if (isEmpty) {
                            onOpenSamplePicker({
                              deck: deck.deck_id,
                              col: colIdx,
                              slot: slot.slot_order,
                            });
                            return;
                          }
                          api.toggleSlot(deck.deck_id, col.stem_type, slot.slot_order, e.shiftKey);
                        }}
                        className={cn(
                          "group/slot @container relative flex shrink-0 cursor-pointer flex-col gap-0.5 overflow-hidden rounded-md border px-1.5 py-1 select-none outline-none transition-all focus-visible:ring-1 focus-visible:ring-ring",
                          isShortRow ? "h-[64px]" : "h-[88px]",
                          isEmpty &&
                            "items-center justify-center border-dashed border-border/70 bg-card/30 opacity-50 hover:border-primary/50 hover:bg-primary/[0.06] hover:opacity-100",
                          slot.state === "loaded" &&
                            "border-border border-l-[3px] bg-card/90 hover:border-border/90 hover:bg-accent/70",
                          slot.state === "playing" &&
                            "border-[color:var(--slot-color)] bg-[color:var(--slot-bg)] shadow-[0_0_12px_-3px_var(--slot-color)]",
                          slot.state === "queued" &&
                            "animate-pad-queued border-[color:var(--slot-color)]",
                          isDragSource && "scale-[0.98] border-dashed opacity-40",
                          isSlotDropTarget &&
                            "!opacity-100 border-solid border-sky-400 bg-sky-500/15 ring-2 ring-sky-400/70",
                          isSwapTarget &&
                            "!opacity-100 border-solid border-amber-400 bg-amber-500/15 ring-2 ring-amber-400/70"
                        )}
                        style={
                          !isEmpty
                            ? ({
                                "--slot-color": sampleAccent.color,
                                "--slot-bg": sampleAccent.bg,
                                ...(slot.state === "loaded"
                                  ? { borderLeftColor: sampleAccent.color }
                                  : {}),
                              } as React.CSSProperties)
                            : undefined
                        }
                        title={
                          !isEmpty && slot.label && lengthInfo
                            ? `${displayLabel}${slot.track_title ? ` — ${slot.track_title}` : ""}\nStems: ${formatActiveStemsShort(slotActiveStems)} · Mode: ${isOneShot ? "One-Shot" : `Loop (${lengthInfo.full})`}${slot.bpm ? `\nNative: ${slot.bpm.toFixed(1)} BPM` : ""}${slot.camelot_key ? ` · ${slot.camelot_key}` : ""}${isKeySyncOff ? " (Key-Sync OFF)" : ` · Shift: ${slot.applied_semitones >= 0 ? "+" : ""}${slot.applied_semitones}st`}\nLeft-click: play/stop · Drag: move/swap lane · Right-click or …: Replace / Edit / Clear`
                            : `Click to pick a sample for Deck ${deck.deck_id} · Col ${colNum} · Slot ${slot.slot_order + 1}`
                        }
                      >
                        {isEmpty ? (
                          <div
                            className={cn(
                              "flex items-center gap-1 font-mono text-[10px] transition-colors",
                              isDragTarget
                                ? "font-semibold text-sky-300"
                                : "text-muted-foreground group-hover/slot:text-primary"
                            )}
                          >
                            {isDragTarget ? (
                              <span>Drop · #{slot.slot_order + 1}</span>
                            ) : (
                              <>
                                <Plus className="size-3 opacity-60 group-hover/slot:opacity-100" />
                                <span>#{slot.slot_order + 1}</span>
                              </>
                            )}
                          </div>
                        ) : (
                          <>
                            {isSwapTarget && (
                              <span className="pointer-events-none absolute right-1.5 bottom-1.5 z-10 rounded bg-amber-400 px-1.5 py-0.5 font-mono text-[8.5px] font-extrabold tracking-wider text-slate-950 shadow-sm">
                                SWAP
                              </span>
                            )}
                            <div className="flex items-center justify-between gap-1 font-mono text-[10px] text-muted-foreground">
                              <div className="flex min-w-0 items-center gap-1 overflow-hidden">
                                <span
                                  className="inline-flex shrink-0 items-center rounded border px-1 py-[1px] font-mono text-[8.5px] font-bold leading-none"
                                  style={{
                                    backgroundColor: sampleAccent.bg,
                                    borderColor: sampleAccent.border,
                                    color: sampleAccent.color,
                                  }}
                                >
                                  {slotActiveStems.length === 4
                                    ? "MIX"
                                    : slotActiveStems.length > 1
                                      ? slotActiveStems
                                          .map((s) => STEM_META[s].short[0])
                                          .join("+")
                                      : STEM_META[primaryStem].short}
                                </span>
                                {isOneShot && (
                                  <span className="inline-flex shrink-0 items-center rounded bg-amber-500/20 px-1 py-[1px] font-mono text-[8.5px] font-bold leading-none text-amber-300">
                                    1S
                                  </span>
                                )}
                                {slot.bpm && (
                                  <span className="hidden shrink-0 font-mono text-[9.5px] tabular-nums text-muted-foreground @[135px]:inline">
                                    {Math.round(slot.bpm)}
                                  </span>
                                )}
                                {slot.camelot_key && (
                                  <span
                                    className="shrink-0 font-mono text-[9.5px] font-bold"
                                    style={{
                                      color: isKeySyncOff
                                        ? undefined
                                        : CAMELOT_COLORS[slot.camelot_key],
                                    }}
                                  >
                                    {slot.camelot_key}
                                  </span>
                                )}
                                {hasKeyShift && (
                                  <span
                                    className={cn(
                                      "shrink-0 rounded px-0.5 font-mono text-[9px] font-bold leading-none",
                                      slot.key_distance_warning
                                        ? "bg-amber-500/20 text-amber-200"
                                        : "bg-primary/20 text-primary"
                                    )}
                                  >
                                    {slot.applied_semitones > 0
                                      ? `+${slot.applied_semitones}`
                                      : slot.applied_semitones}
                                  </span>
                                )}
                                {isKeySyncOff && (
                                  <span className="shrink-0 rounded bg-zinc-800 px-1 py-[1px] font-mono text-[8.5px] leading-none text-zinc-400">
                                    OFF
                                  </span>
                                )}
                              </div>
                              <div className="flex shrink-0 items-center gap-0.5">
                                {lengthInfo && !isOneShot && (
                                  <SlotBeatCountdown
                                    deckIdx={deckIdx}
                                    colIdx={colIdx}
                                    totalBeats={lengthInfo.beats}
                                    playing={slot.state === "playing"}
                                    queued={slot.state === "queued"}
                                    color={sampleAccent.color}
                                  />
                                )}
                                <button
                                  type="button"
                                  className="inline-flex size-4 items-center justify-center rounded bg-background/60 text-muted-foreground opacity-0 transition-opacity hover:bg-background hover:text-foreground group-hover/slot:opacity-100 focus:opacity-100"
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    const rect = e.currentTarget.getBoundingClientRect();
                                    setSlotMenuState({
                                      colIdx,
                                      stem: col.stem_type,
                                      slot,
                                      x: rect.left,
                                      y: rect.bottom + 4,
                                    });
                                  }}
                                  title="Replace, Edit, or Clear sample"
                                >
                                  <MoreHorizontal className="size-3" />
                                </button>
                              </div>
                            </div>

                            <div className="truncate text-[11px] leading-snug font-semibold text-foreground">
                              {displayLabel}
                            </div>

                            {!isShortRow && (
                              <div className="flex flex-nowrap items-center gap-1 overflow-hidden">
                                {slot.track_title && (
                                  <span className="truncate text-[10px] text-muted-foreground/80">
                                    {slot.track_title}
                                  </span>
                                )}
                                {lengthInfo && (
                                  <span className="ml-auto inline-flex shrink-0 items-center rounded bg-secondary/80 px-1 py-0.5 font-mono text-[9.5px] font-semibold leading-none text-secondary-foreground">
                                    {isOneShot && slot.start_sec != null && slot.end_sec != null
                                      ? `${(slot.end_sec - slot.start_sec).toFixed(1)}s`
                                      : `${lengthInfo.bars}b`}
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
                              color={sampleAccent.color}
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
                          aria-label={`Deck ${deck.deck_id} Column ${colNum} ${colFxMeta.label}`}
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
                          ariaLabel={`Select Deck ${deck.deck_id} Column ${colNum} Color FX`}
                          onChange={(next) =>
                            api.setColumnColorFx(deck.deck_id, col.stem_type, next)
                          }
                        />
                      </div>
                    );
                  })()}

                  <div className="flex flex-col items-center gap-1 pt-1.5">
                    <VolumeKnob
                      aria-label={`Deck ${deck.deck_id} Column ${colNum} Volume`}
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

      {/* Right-click / … Floating Slot Context Menu */}
      {slotMenuState && (
        <div
          className="fixed z-50 min-w-[180px] rounded-lg border border-border bg-popover p-1 text-xs shadow-2xl"
          style={{
            left: Math.min(slotMenuState.x, (typeof window !== "undefined" ? window.innerWidth : 1200) - 200),
            top: Math.min(slotMenuState.y, (typeof window !== "undefined" ? window.innerHeight : 800) - 180),
          }}
          onPointerDown={(e) => e.stopPropagation()}
        >
          <div className="px-2 py-1 font-mono text-[10px] font-semibold text-muted-foreground">
            {deckDisplayName} · Col {slotMenuState.colIdx + 1} · Slot {slotMenuState.slot.slot_order + 1}
          </div>
          <button
            type="button"
            className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left hover:bg-accent"
            onClick={() => {
              const { colIdx, slot } = slotMenuState;
              setSlotMenuState(null);
              onOpenSamplePicker({ deck: deck.deck_id, col: colIdx, slot: slot.slot_order });
            }}
          >
            <RefreshCw className="size-3.5 text-sky-400" />
            <span>Replace Sample…</span>
          </button>
          <button
            type="button"
            className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left hover:bg-accent"
            onClick={() => {
              const { colIdx, stem, slot } = slotMenuState;
              setSlotMenuState(null);
              setEditingSlot({ colIdx, stem, slot });
            }}
          >
            <SlidersHorizontal className="size-3.5 text-primary" />
            <span>Edit Sample…</span>
          </button>
          {onOpenPrep && slotMenuState.slot.track_id && (
            <button
              type="button"
              className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left hover:bg-accent"
              onClick={() => {
                const tid = slotMenuState.slot.track_id;
                setSlotMenuState(null);
                if (tid) onOpenPrep(tid);
              }}
            >
              <Pencil className="size-3.5 text-muted-foreground" />
              <span>Open Song in Prepare</span>
            </button>
          )}
          <div className="my-1 h-px bg-border/70" />
          <button
            type="button"
            className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-destructive hover:bg-destructive/15"
            onClick={() => {
              const { stem, slot } = slotMenuState;
              setSlotMenuState(null);
              api.clearSlot(deck.deck_id, stem, slot.slot_order);
            }}
          >
            <Trash2 className="size-3.5" />
            <span>Clear Slot</span>
          </button>
        </div>
      )}

      {/* Per-Slot Sample Inspector Dialog (BPM, Key, Key-Sync, Loop vs One-Shot, Warp, Pitch, Color) */}
      <Dialog open={editingSlot !== null} onOpenChange={(open) => !open && setEditingSlot(null)}>
        <DialogContent className="sm:max-w-md">
          {editingSlot && (() => {
            const { colIdx, stem, slot } = editingSlot;
            const primaryStem = slot.stem_type ?? stem;
            const accent = resolveSampleAccentColor(primaryStem, slot.color);
            const activeStems = canonicalizeActiveStems(primaryStem, slot.active_stems);
            const isOneShot = slot.play_mode === "one_shot";
            const isKeySyncOn = slot.key_sync !== false;
            const isWarpOn = slot.warp_enabled !== false;
            const isPitchedSample = activeStems.some((s) => s !== "drums");

            const persistMetaUpdate = async (patch: Parameters<typeof api.updateLoop>[0]) => {
              if (!slot.loop_id) return;
              try {
                await api.updateLoop(patch);
              } catch (err) {
                onNotify(`Failed to update sample: ${String(err)}`);
              }
            };

            return (
              <>
                <DialogHeader>
                  <div className="flex flex-wrap items-center gap-1.5">
                    <Badge
                      variant="outline"
                      style={{
                        color: accent.color,
                        borderColor: accent.border,
                        background: accent.bg,
                      }}
                    >
                      {deckDisplayName} · COL {colIdx + 1} · SLOT #{slot.slot_order + 1}
                    </Badge>
                    <Badge variant="secondary" className="font-mono text-[10px]">
                      {formatActiveStemsShort(activeStems)}
                    </Badge>
                    <Badge variant="outline" className="font-mono text-[10px]">
                      {isOneShot ? "ONE-SHOT" : formatLoopLength(slot.beat_count, slot.bar_count).compact}
                    </Badge>
                  </div>
                  <DialogTitle className="text-sm">Edit Sample</DialogTitle>
                  <DialogDescription className="text-xs">
                    {slot.track_title
                      ? `From “${slot.track_title}” — changes update this sample's BPM, Key & playback rules.`
                      : "Configure this sample's BPM, Key, Key-Sync, and Loop / One-Shot behavior."}
                  </DialogDescription>
                </DialogHeader>

                <div className="flex flex-col gap-3.5 py-1">
                  {/* Label */}
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-xs font-medium text-muted-foreground">Name</span>
                    <Input
                      value={editLabelDraft}
                      onChange={(e) => setEditLabelDraft(e.target.value)}
                      onBlur={() => {
                        const clean = editLabelDraft.trim();
                        if (clean && clean !== slot.label && slot.loop_id) {
                          void persistMetaUpdate({ id: slot.loop_id, label: clean });
                          setEditingSlot({
                            ...editingSlot,
                            slot: { ...slot, label: clean },
                          });
                        }
                      }}
                      className="h-7 w-[220px] text-xs"
                    />
                  </div>

                  {/* Per-Sample BPM & Key Overrides */}
                  <div className="grid grid-cols-2 gap-2.5 rounded-lg border border-border/80 bg-card/60 p-2.5">
                    <div className="space-y-1">
                      <span className="text-[11px] font-medium text-muted-foreground">
                        Sample BPM
                      </span>
                      <div className="flex items-center gap-1">
                        <Input
                          type="number"
                          step="0.1"
                          min={40}
                          max={240}
                          value={editBpmDraft}
                          onChange={(e) => setEditBpmDraft(e.target.value)}
                          onBlur={() => {
                            const val = Number(editBpmDraft);
                            if (slot.loop_id && Number.isFinite(val) && val >= 40 && val <= 240) {
                              void persistMetaUpdate({ id: slot.loop_id, bpm_override: val });
                              setEditingSlot({
                                ...editingSlot,
                                slot: { ...slot, bpm: val },
                              });
                            }
                          }}
                          className="h-7 font-mono text-xs"
                        />
                        <Button
                          size="xs"
                          variant="ghost"
                          className="h-7 px-1.5 text-[10px] text-muted-foreground"
                          title="Reset to song BPM"
                          onClick={() => {
                            if (slot.loop_id) {
                              void persistMetaUpdate({ id: slot.loop_id, clear_bpm_override: true });
                            }
                          }}
                        >
                          Auto
                        </Button>
                      </div>
                    </div>

                    <div className="space-y-1">
                      <span className="text-[11px] font-medium text-muted-foreground">
                        Sample Key
                      </span>
                      <Select
                        value={editKeyDraft || "__auto__"}
                        onValueChange={(val) => {
                          if (!val || !slot.loop_id) return;
                          if (val === "__auto__") {
                            setEditKeyDraft("");
                            void persistMetaUpdate({
                              id: slot.loop_id,
                              clear_camelot_override: true,
                            });
                          } else {
                            setEditKeyDraft(val);
                            void persistMetaUpdate({ id: slot.loop_id, camelot_override: val });
                            setEditingSlot({
                              ...editingSlot,
                              slot: { ...slot, camelot_key: val },
                            });
                          }
                        }}
                      >
                        <SelectTrigger size="sm" className="h-7 font-mono text-xs">
                          <SelectValue>
                            {editKeyDraft ? (
                              <span
                                className="font-bold"
                                style={{ color: CAMELOT_COLORS[editKeyDraft] }}
                              >
                                {editKeyDraft}
                              </span>
                            ) : (
                              "Song Key"
                            )}
                          </SelectValue>
                        </SelectTrigger>
                        <SelectContent>
                          <SelectItem value="__auto__" className="text-xs">
                            Inherit Song Key
                          </SelectItem>
                          {CAMELOT_KEYS.map((k) => (
                            <SelectItem key={k.code} value={k.code} className="text-xs">
                              <span
                                className="font-mono font-bold"
                                style={{ color: CAMELOT_COLORS[k.code] }}
                              >
                                {k.code}
                              </span>{" "}
                              <span className="text-muted-foreground">· {k.name}</span>
                            </SelectItem>
                          ))}
                        </SelectContent>
                      </Select>
                    </div>
                  </div>

                  {/* Playback Mode: Loop vs One-Shot */}
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-xs font-medium text-muted-foreground">Playback Mode</span>
                    <ToggleGroup
                      spacing={0}
                      variant="outline"
                      size="sm"
                      value={[isOneShot ? "one_shot" : "loop"]}
                      onValueChange={(vals) => {
                        const nextMode = vals[0] as SamplePlayMode | undefined;
                        if (!nextMode) return;
                        api.setSlotPlayMode(deck.deck_id, stem, slot.slot_order, nextMode);
                        if (slot.loop_id) {
                          void persistMetaUpdate({ id: slot.loop_id, play_mode: nextMode });
                        }
                        setEditingSlot({
                          ...editingSlot,
                          slot: { ...slot, play_mode: nextMode },
                        });
                      }}
                    >
                      <ToggleGroupItem
                        value="loop"
                        className="h-7 px-2.5 text-xs data-pressed:bg-primary data-pressed:text-primary-foreground"
                      >
                        Loop
                      </ToggleGroupItem>
                      <ToggleGroupItem
                        value="one_shot"
                        className="h-7 gap-1 px-2.5 text-xs data-pressed:bg-amber-500 data-pressed:text-slate-950"
                      >
                        <Zap className="size-3" />
                        One-Shot
                      </ToggleGroupItem>
                    </ToggleGroup>
                  </div>

                  {/* One-Shot Options (Quantize + Warp) */}
                  {isOneShot && (
                    <div className="flex flex-col gap-2 rounded-lg border border-amber-500/30 bg-amber-500/[0.06] p-2.5">
                      <div className="flex items-center justify-between">
                        <div>
                          <div className="text-xs font-medium text-foreground">
                            Quantize One-Shot Trigger
                          </div>
                          <div className="text-[10.5px] text-muted-foreground">
                            Off = fires immediately; On = waits for global Quantize grid
                          </div>
                        </div>
                        <Switch
                          checked={Boolean(slot.quantize_oneshot)}
                          onCheckedChange={(checked) => {
                            api.setSlotQuantizeOneshot(deck.deck_id, stem, slot.slot_order, checked);
                            if (slot.loop_id) {
                              void persistMetaUpdate({
                                id: slot.loop_id,
                                quantize_oneshot: checked,
                              });
                            }
                            setEditingSlot({
                              ...editingSlot,
                              slot: { ...slot, quantize_oneshot: checked },
                            });
                          }}
                        />
                      </div>
                      <div className="flex items-center justify-between">
                        <div>
                          <div className="text-xs font-medium text-foreground">
                            Tempo Warp to Deck BPM
                          </div>
                          <div className="text-[10.5px] text-muted-foreground">
                            Off = plays at original native speed
                          </div>
                        </div>
                        <Switch
                          checked={isWarpOn}
                          onCheckedChange={(checked) => {
                            api.setSlotWarpEnabled(deck.deck_id, stem, slot.slot_order, checked);
                            if (slot.loop_id) {
                              void persistMetaUpdate({ id: slot.loop_id, warp_enabled: checked });
                            }
                            setEditingSlot({
                              ...editingSlot,
                              slot: { ...slot, warp_enabled: checked },
                            });
                          }}
                        />
                      </div>
                    </div>
                  )}

                  {/* Dynamic Beatgrid Warp (when warping enabled) */}
                  {isWarpOn && (
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-xs font-medium text-muted-foreground">
                        Beatgrid Warp
                      </span>
                      <ToggleGroup
                        spacing={0}
                        variant="outline"
                        size="sm"
                        value={[slot.warp_mode]}
                        onValueChange={(vals) => {
                          const mode = vals[0] as "beat_lock" | "bar_lock" | undefined;
                          if (!mode) return;
                          api.setSlotWarpMode(deck.deck_id, stem, slot.slot_order, mode);
                          if (slot.loop_id) {
                            void persistMetaUpdate({ id: slot.loop_id, warp_mode: mode });
                          }
                          setEditingSlot({
                            ...editingSlot,
                            slot: { ...slot, warp_mode: mode },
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
                  )}

                  {/* Per-Sample Key-Sync Toggle & Semitone Override */}
                  {isPitchedSample && (
                    <div className="flex flex-col gap-3 rounded-lg border border-border bg-card/70 p-3">
                      <div className="flex items-center justify-between">
                        <div>
                          <div className="text-xs font-medium text-foreground">
                            Auto Key-Sync to Deck ({deck.effective_camelot})
                          </div>
                          <div className="text-[10.5px] text-muted-foreground">
                            Turn off to keep original pitch (e.g. FX / unpitched chops)
                          </div>
                        </div>
                        <Switch
                          checked={isKeySyncOn}
                          onCheckedChange={(checked) => {
                            api.setSlotKeySync(deck.deck_id, stem, slot.slot_order, checked);
                            if (slot.loop_id) {
                              void persistMetaUpdate({ id: slot.loop_id, key_sync: checked });
                            }
                            setEditingSlot({
                              ...editingSlot,
                              slot: { ...slot, key_sync: checked },
                            });
                          }}
                        />
                      </div>

                      <div className="flex items-center justify-between">
                        <span className="text-xs font-medium text-muted-foreground">
                          Manual Semitone Override
                        </span>
                        <ValueDisplay
                          kind="semitones"
                          size="sm"
                          value={slot.semitone_override}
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
                          value={Math.max(-12, Math.min(12, slot.semitone_override))}
                          formatValue={(v) => `${v > 0 ? "+" : ""}${v} st`}
                          onValueChange={(st) => {
                            api.setSlotSemitoneOverride(deck.deck_id, stem, slot.slot_order, st);
                            setEditingSlot({
                              ...editingSlot,
                              slot: { ...slot, semitone_override: st },
                            });
                          }}
                        />
                      </div>

                      <div className="flex items-center justify-end gap-1.5">
                        <Button
                          size="xs"
                          variant="outline"
                          onClick={() => {
                            const next = Math.max(-24, slot.semitone_override - 12);
                            api.setSlotSemitoneOverride(deck.deck_id, stem, slot.slot_order, next);
                            setEditingSlot({
                              ...editingSlot,
                              slot: { ...slot, semitone_override: next },
                            });
                          }}
                        >
                          -12 (Oct)
                        </Button>
                        <Button
                          size="xs"
                          variant="secondary"
                          onClick={() => {
                            api.setSlotSemitoneOverride(deck.deck_id, stem, slot.slot_order, 0);
                            setEditingSlot({
                              ...editingSlot,
                              slot: { ...slot, semitone_override: 0 },
                            });
                          }}
                        >
                          Reset
                        </Button>
                        <Button
                          size="xs"
                          variant="outline"
                          onClick={() => {
                            const next = Math.min(24, slot.semitone_override + 12);
                            api.setSlotSemitoneOverride(deck.deck_id, stem, slot.slot_order, next);
                            setEditingSlot({
                              ...editingSlot,
                              slot: { ...slot, semitone_override: next },
                            });
                          }}
                        >
                          +12 (Oct)
                        </Button>
                      </div>
                    </div>
                  )}

                  {/* Custom Pad & LED Color */}
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-xs font-medium text-muted-foreground">
                      Pad &amp; F1 LED Color
                    </span>
                    <div className="flex items-center gap-1">
                      <button
                        type="button"
                        onClick={() => {
                          if (slot.loop_id) {
                            void persistMetaUpdate({ id: slot.loop_id, clear_color: true });
                          }
                          setEditingSlot({
                            ...editingSlot,
                            slot: { ...slot, color: null },
                          });
                        }}
                        className={cn(
                          "rounded border px-1.5 py-0.5 font-mono text-[10px]",
                          !slot.color
                            ? "border-primary bg-primary/20 text-primary"
                            : "border-border text-muted-foreground hover:text-foreground"
                        )}
                      >
                        Auto
                      </button>
                      {TRACK_COLOR_PALETTE.map((c) => (
                        <button
                          key={c.id}
                          type="button"
                          title={c.label}
                          onClick={() => {
                            if (slot.loop_id) {
                              void persistMetaUpdate({ id: slot.loop_id, color: c.id });
                            }
                            setEditingSlot({
                              ...editingSlot,
                              slot: { ...slot, color: c.id },
                            });
                          }}
                          className={cn(
                            "size-4 rounded-full transition-transform hover:scale-110",
                            slot.color === c.id && "ring-2 ring-white ring-offset-1 ring-offset-background"
                          )}
                          style={{ backgroundColor: c.hex }}
                        />
                      ))}
                    </div>
                  </div>
                </div>

                <DialogFooter className="sm:justify-between">
                  <div className="flex items-center gap-1.5">
                    <Button
                      size="sm"
                      variant="outline"
                      onClick={() => {
                        setEditingSlot(null);
                        onOpenSamplePicker({
                          deck: deck.deck_id,
                          col: colIdx,
                          slot: slot.slot_order,
                        });
                      }}
                    >
                      Replace…
                    </Button>
                    <Button
                      size="sm"
                      variant="destructive"
                      onClick={() => {
                        api.clearSlot(deck.deck_id, stem, slot.slot_order);
                        setEditingSlot(null);
                      }}
                    >
                      Clear Slot
                    </Button>
                  </div>
                  <Button size="sm" onClick={() => setEditingSlot(null)}>
                    Done
                  </Button>
                </DialogFooter>
              </>
            );
          })()}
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
    if (queued) {
      return (
        <span
          className="inline-flex h-4 shrink-0 items-center gap-1 rounded border px-1 font-mono text-[9px] font-bold tracking-wider uppercase leading-none"
          style={{
            color,
            backgroundColor: `color-mix(in srgb, ${color} 18%, rgba(9, 12, 18, 0.88))`,
            borderColor: `color-mix(in srgb, ${color} 60%, transparent)`,
          }}
          title={`Queued next (${totalBeats} ${totalBeats === 1 ? "beat" : "beats"}) — Shift+Click to start directly`}
        >
          <span
            className="size-1.5 rounded-full animate-pulse"
            style={{ backgroundColor: color }}
          />
          NEXT
        </span>
      );
    }
    return (
      <span
        className="inline-flex h-4 shrink-0 items-center rounded bg-background/60 px-1 font-mono text-[10px] font-semibold leading-none tabular-nums text-muted-foreground"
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
