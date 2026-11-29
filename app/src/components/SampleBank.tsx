import React, { useEffect, useMemo, useRef, useState } from "react";
import {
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
  resolveSampleAccentColor,
  type ColorFxKind,
  type KontrolF1UnitState,
  type LaneLayoutVariant,
  type LaneSnapshot,
  type SamplePlayMode,
  type SlotPickerTarget,
  type SlotSnapshot,
  type StemType,
  type VisibleLaneCount,
} from "@/types";

interface SampleBankProps {
  lanes: LaneSnapshot[];
  visibleLaneCount: VisibleLaneCount;
  layout: LaneLayoutVariant;
  masterBpm: number;
  masterCamelot: string;
  f1Units: KontrolF1UnitState[];
  onOpenSamplePicker: (target: SlotPickerTarget) => void;
  onOpenPrep?: (trackId: string) => void;
  onNotify: (msg: string) => void;
  dragSourceSlot?: { lane: number; slot: number } | null;
  dragTargetSlot?: { lane: number; slot: number; isSwap: boolean } | null;
  onSlotPointerDown?: (laneIdx: number, slot: SlotSnapshot, e: React.PointerEvent) => void;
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

const SEMITONE_MARKS = [
  { label: "-12", value: -12 },
  -6,
  { label: "0", value: 0 },
  6,
  { label: "+12", value: 12 },
] as const;

const BLOCK_BADGE_STYLES = [
  "bg-sky-500/20 text-sky-300 ring-1 ring-sky-500/35",
  "bg-teal-500/20 text-teal-300 ring-1 ring-teal-500/35",
  "bg-amber-500/20 text-amber-300 ring-1 ring-amber-500/35",
  "bg-purple-500/20 text-purple-300 ring-1 ring-purple-500/35",
] as const;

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

interface F1LaneFocus {
  unitLabel: string;
  page: number; // 0 = Page 1, 1 = Page 2
  isBlockStart: boolean;
  topBorderClass: string;
  badgeClass: string;
}

export const SampleBank: React.FC<SampleBankProps> = React.memo(
  ({
    lanes,
    visibleLaneCount,
    layout,
    masterBpm,
    masterCamelot,
    f1Units,
    onOpenSamplePicker,
    onOpenPrep,
    onNotify,
    dragSourceSlot = null,
    dragTargetSlot = null,
    onSlotPointerDown,
  }) => {
    const isShortRow = layout === "sixteen-grid";
    const isStrip = layout === "sixteen-row";

    const [editingSlot, setEditingSlot] = useState<{
      laneIdx: number;
      slot: SlotSnapshot;
    } | null>(null);
    const [slotMenuState, setSlotMenuState] = useState<{
      laneIdx: number;
      slot: SlotSnapshot;
      x: number;
      y: number;
    } | null>(null);
    const [editingLaneIdx, setEditingLaneIdx] = useState<number | null>(null);
    const [laneLabelDraft, setLaneLabelDraft] = useState("");

    // Sample edit dialog local fields
    const [editLabelDraft, setEditLabelDraft] = useState("");
    const [editBpmDraft, setEditBpmDraft] = useState("");
    const [editKeyDraft, setEditKeyDraft] = useState("");

    useEffect(() => {
      if (!editingSlot) return;
      setEditLabelDraft(editingSlot.slot.label ?? "");
      setEditBpmDraft(editingSlot.slot.bpm ? editingSlot.slot.bpm.toFixed(1) : "");
      setEditKeyDraft(editingSlot.slot.camelot_key ?? "");
    }, [editingSlot?.slot.loop_id, editingSlot?.laneIdx, editingSlot?.slot.slot_order]);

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

    // Map each lane (0..15) to any connected Kontrol F1 unit currently focused on it
    const f1FocusByLane = useMemo(() => {
      const map = new Map<number, F1LaneFocus>();
      f1Units.forEach((u, idx) => {
        const isFirstPair = u.pair === "L1_4";
        const startLane = (isFirstPair ? 0 : 4) + (u.secondary_active ? 8 : 0);
        const unitLabel = f1Units.length > 1 ? `F1·${idx + 1}` : "F1";
        const topBorderClass = isFirstPair
          ? "border-t-2 border-t-sky-400/80"
          : "border-t-2 border-t-teal-400/80";
        const badgeClass = isFirstPair
          ? "border-sky-400/50 bg-sky-500/20 text-sky-200"
          : "border-teal-400/50 bg-teal-500/20 text-teal-200";
        for (let offset = 0; offset < 4; offset++) {
          map.set(startLane + offset, {
            unitLabel,
            page: u.bank,
            isBlockStart: offset === 0,
            topBorderClass,
            badgeClass,
          });
        }
      });
      return map;
    }, [f1Units]);

    const visibleLanes = useMemo(
      () => lanes.slice(0, visibleLaneCount),
      [lanes, visibleLaneCount]
    );

    const handleDropOnSlot = async (
      e: React.DragEvent,
      laneIdx: number,
      slotIdx: number
    ) => {
      e.preventDefault();
      const loopId = e.dataTransfer.getData("application/x-mashedup-loop-id");
      if (!loopId) return;
      try {
        await api.loadSampleToSlot(laneIdx, slotIdx, loopId);
        onNotify(`Loaded sample into Lane ${laneIdx + 1} · Slot ${slotIdx + 1}`);
      } catch (err) {
        onNotify(`Drop load failed: ${String(err)}`);
      }
    };

    const commitLaneLabel = (laneIdx: number) => {
      setEditingLaneIdx(null);
      const cleaned = laneLabelDraft.trim();
      api.setLaneLabel(laneIdx, cleaned || null);
    };

    const renderLane = (lane: LaneSnapshot) => {
      const laneIdx = lane.lane;
      const laneNum = laneIdx + 1;
      const blockIdx = Math.floor(laneIdx / 4);
      const focus = f1FocusByLane.get(laneIdx) ?? null;

      const playingSlot =
        lane.active_slot !== null
          ? lane.slots.find((s) => s.slot_order === lane.active_slot) ?? null
          : null;
      const queuedSlot =
        lane.queued_slot !== null
          ? lane.slots.find((s) => s.slot_order === lane.queued_slot) ?? null
          : null;
      const activeLedAccent = playingSlot
        ? resolveSampleAccentColor(playingSlot.stem_type ?? "drums", playingSlot.color).color
        : queuedSlot
          ? resolveSampleAccentColor(queuedSlot.stem_type ?? "drums", queuedSlot.color).color
          : null;

      const colFxKind: ColorFxKind = lane.color_fx ?? "filter";
      const colFxMeta = COLOR_FX_META[colFxKind] ?? COLOR_FX_META.filter;

      return (
        <div
          key={laneIdx}
          data-drop-lane={laneIdx}
          className={cn(
            "relative flex min-h-0 min-w-0 flex-col gap-1.5 overflow-hidden rounded-xl border border-border bg-card p-1.5 shadow-sm transition-colors",
            isStrip && "w-[164px] shrink-0",
            focus?.topBorderClass,
            // Subtle visual gap marker between F1 4-lane blocks in 8-col grids
            !isStrip && laneIdx % 4 === 0 && laneIdx % 8 !== 0 && "xl:ml-0.5"
          )}
        >
          {/* Lane Header: Active LED + Number + Editable Label + F1 Focus + Mute/Cue/Stop */}
          <div className="flex shrink-0 items-center justify-between gap-1 border-b border-border/60 pb-1">
            <div className="flex min-w-0 items-center gap-1">
              <span
                className={cn(
                  "size-1.5 shrink-0 rounded-full transition-all",
                  playingSlot
                    ? "opacity-100"
                    : queuedSlot
                      ? "animate-pulse opacity-90"
                      : "bg-muted-foreground/25"
                )}
                style={
                  activeLedAccent
                    ? {
                        backgroundColor: activeLedAccent,
                        boxShadow: `0 0 6px ${activeLedAccent}`,
                      }
                    : undefined
                }
              />

              {editingLaneIdx === laneIdx ? (
                <Input
                  autoFocus
                  value={laneLabelDraft}
                  onChange={(e) => setLaneLabelDraft(e.target.value)}
                  onBlur={() => commitLaneLabel(laneIdx)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") commitLaneLabel(laneIdx);
                    if (e.key === "Escape") setEditingLaneIdx(null);
                  }}
                  placeholder={`Lane ${laneNum}`}
                  className="h-5 w-20 px-1 text-[10px]"
                />
              ) : (
                <button
                  type="button"
                  onClick={() => {
                    setLaneLabelDraft(lane.label ?? "");
                    setEditingLaneIdx(laneIdx);
                  }}
                  className="group inline-flex min-w-0 items-center gap-1 truncate rounded px-0.5 text-left font-mono text-[10px] font-bold tracking-wider text-foreground/90 hover:bg-white/[0.05]"
                  title={`Lane ${laneNum}${lane.label ? ` · ${lane.label}` : ""} — click to rename`}
                >
                  <span
                    className={cn(
                      "inline-flex h-4 min-w-[18px] shrink-0 items-center justify-center rounded px-1 text-[10px] font-extrabold",
                      BLOCK_BADGE_STYLES[blockIdx]
                    )}
                  >
                    {laneNum}
                  </span>
                  {lane.label && (
                    <span className="truncate font-sans text-[10px] font-semibold tracking-normal text-muted-foreground">
                      {lane.label}
                    </span>
                  )}
                </button>
              )}

              {focus?.isBlockStart && (
                <span
                  className={cn(
                    "shrink-0 rounded border px-1 py-[1px] font-mono text-[8.5px] font-bold leading-none",
                    focus.badgeClass
                  )}
                  title={`${focus.unitLabel} focused on Lanes ${laneNum}–${laneNum + 3} (Page ${focus.page + 1})`}
                >
                  {focus.unitLabel}
                </span>
              )}

              {lane.muted && (
                <span className="rounded bg-destructive/20 px-1 py-[1px] font-mono text-[8.5px] font-bold leading-none text-destructive ring-1 ring-destructive/40">
                  M
                </span>
              )}
            </div>

            <div className="flex shrink-0 items-center gap-0.5">
              <Button
                size="icon-xs"
                variant={lane.muted ? "destructive" : "ghost"}
                className={cn(
                  "size-5",
                  !lane.muted && "text-muted-foreground hover:text-foreground"
                )}
                onClick={() => api.setLaneMute(laneIdx, !lane.muted)}
                aria-label={`Mute Lane ${laneNum}`}
                aria-pressed={lane.muted}
                title="Mute / Punch-in"
              >
                {lane.muted ? <VolumeX className="size-3" /> : <Volume2 className="size-3" />}
              </Button>
              <Button
                size="icon-xs"
                variant={lane.cue ? "default" : "ghost"}
                className={cn(
                  "size-5",
                  !lane.cue && "text-muted-foreground hover:text-foreground"
                )}
                onClick={() => api.setLaneCue(laneIdx, !lane.cue)}
                aria-label={`Cue Lane ${laneNum}`}
                aria-pressed={lane.cue}
                title="Lane Headphone Cue"
              >
                <Headphones className="size-3" />
              </Button>
              <Button
                size="icon-xs"
                variant="ghost"
                className="size-5 text-muted-foreground hover:text-foreground"
                onClick={() => api.stopLane(laneIdx)}
                aria-label={`Stop Lane ${laneNum}`}
                title={`Stop Lane ${laneNum}`}
              >
                <Square className="size-2 fill-current" />
              </Button>
            </div>
          </div>

          {/* 8 Sample Pads (Page 1: slots 1–4, Page 2: slots 5–8) */}
          <div
            data-slot-scroll="true"
            className={cn(
              "flex min-h-0 flex-1 flex-col gap-1 overflow-y-auto pr-0.5 transition-opacity [scrollbar-width:thin]",
              lane.muted && "opacity-55"
            )}
          >
            {lane.slots.map((slot, slotIdx) => {
              const isEmpty = slot.state === "empty";
              const primaryStem: StemType = slot.stem_type ?? "drums";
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
                dragSourceSlot.lane === laneIdx &&
                dragSourceSlot.slot === slot.slot_order;
              const isDragTarget =
                dragTargetSlot !== null &&
                dragTargetSlot.lane === laneIdx &&
                dragTargetSlot.slot === slot.slot_order;
              const isSwapTarget = isDragTarget && Boolean(dragTargetSlot?.isSwap);
              const isMoveTarget = isDragTarget && !isSwapTarget;

              return (
                <React.Fragment key={slot.slot_order}>
                  {slotIdx === 4 && (
                    <div
                      role="separator"
                      aria-label="Page 2 (Slots 5–8)"
                      title="Page 2 (Slots 5–8)"
                      className="my-0.5 flex shrink-0 items-center gap-1.5 px-0.5"
                    >
                      <span
                        className={cn(
                          "h-0 flex-1 border-t border-dashed",
                          focus?.page === 1
                            ? "border-sky-400/70"
                            : "border-muted-foreground/35"
                        )}
                      />
                      <span
                        className={cn(
                          "font-mono text-[9.5px] font-semibold tracking-wider whitespace-nowrap uppercase",
                          focus?.page === 1 ? "text-sky-300" : "text-muted-foreground"
                        )}
                      >
                        {isShortRow ? "P2" : "PAGE 2"}
                      </span>
                      <span
                        className={cn(
                          "h-0 flex-1 border-t border-dashed",
                          focus?.page === 1
                            ? "border-sky-400/70"
                            : "border-muted-foreground/35"
                        )}
                      />
                    </div>
                  )}
                  <div
                    role="button"
                    tabIndex={0}
                    data-drop-lane={laneIdx}
                    data-drop-slot={slot.slot_order}
                    onDragOver={(e) => e.preventDefault()}
                    onDrop={(e) => handleDropOnSlot(e, laneIdx, slot.slot_order)}
                    onPointerDown={(e) => {
                      if (isEmpty || !onSlotPointerDown) return;
                      if (e.button !== 0) return;
                      if ((e.target as HTMLElement).closest("button")) return;
                      onSlotPointerDown(laneIdx, slot, e);
                    }}
                    onClick={(e) => {
                      if (isEmpty) {
                        onOpenSamplePicker({
                          lane: laneIdx,
                          slot: slot.slot_order,
                        });
                        return;
                      }
                      api.toggleSlot(laneIdx, slot.slot_order, e.shiftKey);
                    }}
                    onContextMenu={(e) => {
                      if (isEmpty) return;
                      e.preventDefault();
                      e.stopPropagation();
                      setSlotMenuState({
                        laneIdx,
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
                          lane: laneIdx,
                          slot: slot.slot_order,
                        });
                        return;
                      }
                      api.toggleSlot(laneIdx, slot.slot_order, e.shiftKey);
                    }}
                    className={cn(
                      "group/slot @container relative flex shrink-0 cursor-pointer flex-col gap-0.5 overflow-hidden rounded-md border px-1.5 py-1 select-none outline-none transition-all focus-visible:ring-1 focus-visible:ring-ring",
                      isShortRow ? "h-[60px]" : "h-[84px]",
                      isEmpty &&
                        "items-center justify-center border-dashed border-border/70 bg-background/30 opacity-50 hover:border-primary/50 hover:bg-primary/[0.06] hover:opacity-100",
                      slot.state === "loaded" &&
                        "border-border border-l-[3px] bg-background/75 hover:border-border/90 hover:bg-accent/70",
                      slot.state === "playing" &&
                        "border-[color:var(--slot-color)] bg-[color:var(--slot-bg)] shadow-[0_0_12px_-3px_var(--slot-color)]",
                      slot.state === "queued" &&
                        "animate-pad-queued border-[color:var(--slot-color)]",
                      isDragSource && "scale-[0.98] border-dashed opacity-40",
                      isMoveTarget &&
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
                        ? `${displayLabel}${slot.track_title ? ` — ${slot.track_title}` : ""}\nStems: ${formatActiveStemsShort(slotActiveStems)} · Mode: ${isOneShot ? "One-Shot" : `Loop (${lengthInfo.full})`}${slot.bpm ? `\nNative: ${slot.bpm.toFixed(1)} BPM` : ""}${slot.camelot_key ? ` · ${slot.camelot_key}` : ""}${isKeySyncOff ? " (Key-Sync OFF)" : ` · Shift: ${slot.applied_semitones >= 0 ? "+" : ""}${slot.applied_semitones}st`}\nLeft-click: play/stop · Shift+Click: instant · Drag: move/swap · Right-click: Edit`
                        : `Click to pick a sample for Lane ${laneNum} · Slot ${slot.slot_order + 1}`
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
                              <span className="hidden shrink-0 font-mono text-[9.5px] tabular-nums text-muted-foreground @[132px]:inline">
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
                                laneIdx={laneIdx}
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
                                  laneIdx,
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
                          laneIdx={laneIdx}
                          totalBeats={lengthInfo?.beats ?? Math.max(1, slot.bar_count) * 4}
                          effectiveBpm={masterBpm}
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

          {/* Per-Lane Hardware Channel Strip: Color FX + Metered Volume */}
          <div className="@container audio-body flex shrink-0 flex-col rounded-md border border-border/70 px-1.5 py-1.5">
            <div className="flex w-full min-w-0 flex-col items-center justify-center gap-2 @[92px]:flex-row @[92px]:justify-evenly @[92px]:gap-2">
              <div
                className="flex flex-col items-center gap-1 pt-1"
                style={
                  colFxKind !== "filter"
                    ? ({ "--audio-accent": colFxMeta.accent } as React.CSSProperties)
                    : undefined
                }
              >
                <Knob
                  aria-label={`Lane ${laneNum} ${colFxMeta.label}`}
                  size="xs"
                  dragMode="vertical"
                  min={-1}
                  max={1}
                  step={0.01}
                  defaultValue={0}
                  anchor={0}
                  value={lane.filter}
                  valueLabel="auto"
                  formatValue={(v) => formatColorFxValue(colFxKind, v)}
                  onValueChange={(v) => api.setLaneFilter(laneIdx, v)}
                />
                <ColorFxPicker
                  kind={colFxKind}
                  ariaLabel={`Select Lane ${laneNum} Color FX`}
                  onChange={(next) => api.setLaneColorFx(laneIdx, next)}
                />
              </div>

              <div className="flex flex-col items-center gap-1 pt-1">
                <VolumeKnob
                  aria-label={`Lane ${laneNum} Volume`}
                  size="xs"
                  dragMode="vertical"
                  min={0}
                  max={1}
                  step={0.01}
                  defaultValue={0.9}
                  value={lane.volume}
                  valueLabel="auto"
                  formatValue={formatPercent}
                  onValueChange={(v) => api.setLaneVolume(laneIdx, v)}
                  source={liveMeters.lanes[laneIdx]}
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
    };

    return (
      <section aria-label="Sample Bank" className="relative flex min-h-0 flex-1 flex-col">
        {layout === "sixteen-row" ? (
          <div className="flex min-h-0 flex-1 gap-1.5 overflow-x-auto pb-1 [scrollbar-width:thin]">
            {visibleLanes.map(renderLane)}
          </div>
        ) : layout === "sixteen-grid" ? (
          <div className="grid min-h-0 flex-1 grid-cols-1 gap-2 lg:grid-rows-2">
            <div className="grid min-h-0 grid-cols-2 gap-1.5 sm:grid-cols-4 xl:grid-cols-8">
              {visibleLanes.slice(0, 8).map(renderLane)}
            </div>
            <div className="grid min-h-0 grid-cols-2 gap-1.5 sm:grid-cols-4 xl:grid-cols-8">
              {visibleLanes.slice(8, 16).map(renderLane)}
            </div>
          </div>
        ) : (
          <div className="grid min-h-0 flex-1 grid-cols-2 gap-1.5 sm:grid-cols-4 xl:grid-cols-8">
            {visibleLanes.map(renderLane)}
          </div>
        )}

        {/* Right-click / … Floating Slot Context Menu */}
        {slotMenuState && (
          <div
            className="fixed z-50 min-w-[180px] rounded-lg border border-border bg-popover p-1 text-xs shadow-2xl"
            style={{
              left: Math.min(
                slotMenuState.x,
                (typeof window !== "undefined" ? window.innerWidth : 1200) - 200
              ),
              top: Math.min(
                slotMenuState.y,
                (typeof window !== "undefined" ? window.innerHeight : 800) - 180
              ),
            }}
            onPointerDown={(e) => e.stopPropagation()}
          >
            <div className="px-2 py-1 font-mono text-[10px] font-semibold text-muted-foreground">
              Lane {slotMenuState.laneIdx + 1} · Slot {slotMenuState.slot.slot_order + 1}
            </div>
            <button
              type="button"
              className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left hover:bg-accent"
              onClick={() => {
                const { laneIdx, slot } = slotMenuState;
                setSlotMenuState(null);
                onOpenSamplePicker({ lane: laneIdx, slot: slot.slot_order });
              }}
            >
              <RefreshCw className="size-3.5 text-sky-400" />
              <span>Replace Sample…</span>
            </button>
            <button
              type="button"
              className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left hover:bg-accent"
              onClick={() => {
                const { laneIdx, slot } = slotMenuState;
                setSlotMenuState(null);
                setEditingSlot({ laneIdx, slot });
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
                const { laneIdx, slot } = slotMenuState;
                setSlotMenuState(null);
                api.clearSlot(laneIdx, slot.slot_order);
              }}
            >
              <Trash2 className="size-3.5" />
              <span>Clear Slot</span>
            </button>
          </div>
        )}

        {/* Per-Slot Sample Inspector Dialog */}
        <Dialog open={editingSlot !== null} onOpenChange={(open) => !open && setEditingSlot(null)}>
          <DialogContent className="sm:max-w-md">
            {editingSlot && (() => {
              const { laneIdx, slot } = editingSlot;
              const primaryStem: StemType = slot.stem_type ?? "drums";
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
                        LANE {laneIdx + 1} · SLOT #{slot.slot_order + 1}
                      </Badge>
                      <Badge variant="secondary" className="font-mono text-[10px]">
                        {formatActiveStemsShort(activeStems)}
                      </Badge>
                      <Badge variant="outline" className="font-mono text-[10px]">
                        {isOneShot
                          ? "ONE-SHOT"
                          : formatLoopLength(slot.beat_count, slot.bar_count).compact}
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
                              if (
                                slot.loop_id &&
                                Number.isFinite(val) &&
                                val >= 40 &&
                                val <= 240
                              ) {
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
                                void persistMetaUpdate({
                                  id: slot.loop_id,
                                  clear_bpm_override: true,
                                });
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
                              void persistMetaUpdate({
                                id: slot.loop_id,
                                camelot_override: val,
                              });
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
                      <span className="text-xs font-medium text-muted-foreground">
                        Playback Mode
                      </span>
                      <ToggleGroup
                        spacing={0}
                        variant="outline"
                        size="sm"
                        value={[isOneShot ? "one_shot" : "loop"]}
                        onValueChange={(vals) => {
                          const nextMode = vals[0] as SamplePlayMode | undefined;
                          if (!nextMode) return;
                          api.setSlotPlayMode(laneIdx, slot.slot_order, nextMode);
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
                              api.setSlotQuantizeOneshot(laneIdx, slot.slot_order, checked);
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
                              Tempo Warp to Master BPM ({masterBpm.toFixed(1)})
                            </div>
                            <div className="text-[10.5px] text-muted-foreground">
                              Off = plays at original native speed
                            </div>
                          </div>
                          <Switch
                            checked={isWarpOn}
                            onCheckedChange={(checked) => {
                              api.setSlotWarpEnabled(laneIdx, slot.slot_order, checked);
                              if (slot.loop_id) {
                                void persistMetaUpdate({
                                  id: slot.loop_id,
                                  warp_enabled: checked,
                                });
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
                            api.setSlotWarpMode(laneIdx, slot.slot_order, mode);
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
                              Auto Key-Sync to Master ({masterCamelot})
                            </div>
                            <div className="text-[10.5px] text-muted-foreground">
                              Turn off to keep original pitch (e.g. FX / unpitched chops)
                            </div>
                          </div>
                          <Switch
                            checked={isKeySyncOn}
                            onCheckedChange={(checked) => {
                              api.setSlotKeySync(laneIdx, slot.slot_order, checked);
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
                              api.setSlotSemitoneOverride(laneIdx, slot.slot_order, st);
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
                              api.setSlotSemitoneOverride(laneIdx, slot.slot_order, next);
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
                              api.setSlotSemitoneOverride(laneIdx, slot.slot_order, 0);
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
                              api.setSlotSemitoneOverride(laneIdx, slot.slot_order, next);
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
                              slot.color === c.id &&
                                "ring-2 ring-white ring-offset-1 ring-offset-background"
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
                            lane: laneIdx,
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
                          api.clearSlot(laneIdx, slot.slot_order);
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
  }
);

const RING_R = 5.5;
const RING_CIRC = 2 * Math.PI * RING_R;

function computeRemainingBeats(progress: number, totalBeats: number): number {
  const safeTotal = Math.max(1, Math.round(totalBeats));
  const clamped = Math.max(0, Math.min(1, Number.isFinite(progress) ? progress : 0));
  const elapsedBeats = Math.min(safeTotal - 1, Math.floor(clamped * safeTotal));
  return Math.max(0, safeTotal - 1 - elapsedBeats);
}

const SlotBeatCountdown: React.FC<{
  laneIdx: number;
  totalBeats: number;
  playing: boolean;
  queued: boolean;
  color: string;
}> = React.memo(({ laneIdx, totalBeats, playing, queued, color }) => {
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
    apply(liveMeters.getLaneProgress(laneIdx));
    return liveMeters.subscribeLaneProgress(laneIdx, apply);
  }, [laneIdx, playing, totalBeats]);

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
    liveMeters.getLaneProgress(laneIdx),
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
