import React, { useCallback, useMemo, useRef, useState } from "react";
import {
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ExternalLink,
  Plug,
  Plus,
  Power,
  Trash2,
  Zap,
} from "lucide-react";
import { api } from "@/api";
import { Knob } from "@/components/audio-ui/knob";
import { Led } from "@/components/audio-ui/led";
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
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { cn } from "@/lib/utils";
import {
  BEAT_DIVISIONS,
  BEAT_FX_LIST,
  BEAT_FX_META,
  NUM_LANES,
  type BeatDivision,
  type BeatFxKind,
  type FxUnitSnapshot,
  type VisibleLaneCount,
} from "@/types";

interface FxRackBarProps {
  fxUnits: FxUnitSnapshot[];
  visibleSlots: readonly number[];
  visibleLaneCount: VisibleLaneCount;
  onAddFx: (slotIdx: number, kind?: BeatFxKind) => void;
  onRemoveFx: (unitIdx: number) => void;
  onPickPlugin: (unitIdx: number) => void;
}

const SLOT_INDICES = [0, 1, 2] as const;

export const FX_UNIT_STYLES = [
  {
    label: "FX A",
    short: "A",
    accent: "#38bdf8",
    badge: "bg-sky-500/20 text-sky-300 border-sky-500/50",
    activeRing: "border-sky-500/65 bg-sky-500/[0.06] shadow-[0_0_16px_-6px_rgba(56,189,248,0.5)]",
    onBtn:
      "border-sky-300/90 bg-sky-400 text-slate-950 shadow-[inset_0_1px_0_rgba(255,255,255,0.45),0_0_12px_-2px_rgba(56,189,248,0.85)] hover:bg-sky-300",
    holdBtn:
      "border-sky-400/50 bg-[linear-gradient(180deg,rgba(56,189,248,0.20)_0%,rgba(56,189,248,0.09)_100%)] text-sky-100 shadow-[inset_0_1px_0_rgba(186,230,253,0.22),0_1px_2px_rgba(0,0,0,0.45)] hover:border-sky-300/80 hover:bg-[linear-gradient(180deg,rgba(56,189,248,0.30)_0%,rgba(56,189,248,0.15)_100%)] hover:text-white",
    laneAssigned: "border-sky-500/55 bg-sky-500/18 text-sky-200 hover:bg-sky-500/28",
    laneActive:
      "border-sky-400 bg-sky-500 text-slate-950 shadow-[0_0_10px_-2px_rgba(56,189,248,0.8)] hover:bg-sky-400",
    laneMasterIdle:
      "border-dashed border-sky-500/40 bg-sky-500/[0.07] text-sky-300/75 hover:border-sky-400/70 hover:bg-sky-500/15",
    laneMasterActive:
      "border-dashed border-sky-400/85 bg-sky-500/25 text-sky-100 shadow-[0_0_8px_-2px_rgba(56,189,248,0.55)] hover:bg-sky-500/35",
    dotAssigned: "bg-sky-400",
  },
  {
    label: "FX B",
    short: "B",
    accent: "#f59e0b",
    badge: "bg-amber-500/20 text-amber-300 border-amber-500/50",
    activeRing: "border-amber-500/65 bg-amber-500/[0.06] shadow-[0_0_16px_-6px_rgba(245,158,11,0.5)]",
    onBtn:
      "border-amber-300/90 bg-amber-400 text-slate-950 shadow-[inset_0_1px_0_rgba(255,255,255,0.45),0_0_12px_-2px_rgba(245,158,11,0.85)] hover:bg-amber-300",
    holdBtn:
      "border-amber-400/50 bg-[linear-gradient(180deg,rgba(245,158,11,0.20)_0%,rgba(245,158,11,0.09)_100%)] text-amber-100 shadow-[inset_0_1px_0_rgba(253,230,138,0.22),0_1px_2px_rgba(0,0,0,0.45)] hover:border-amber-300/80 hover:bg-[linear-gradient(180deg,rgba(245,158,11,0.30)_0%,rgba(245,158,11,0.15)_100%)] hover:text-white",
    laneAssigned: "border-amber-500/55 bg-amber-500/18 text-amber-200 hover:bg-amber-500/28",
    laneActive:
      "border-amber-400 bg-amber-500 text-slate-950 shadow-[0_0_10px_-2px_rgba(245,158,11,0.8)] hover:bg-amber-400",
    laneMasterIdle:
      "border-dashed border-amber-500/40 bg-amber-500/[0.07] text-amber-300/75 hover:border-amber-400/70 hover:bg-amber-500/15",
    laneMasterActive:
      "border-dashed border-amber-400/85 bg-amber-500/25 text-amber-100 shadow-[0_0_8px_-2px_rgba(245,158,11,0.55)] hover:bg-amber-500/35",
    dotAssigned: "bg-amber-400",
  },
  {
    label: "FX C",
    short: "C",
    accent: "#10b981",
    badge: "bg-emerald-500/20 text-emerald-300 border-emerald-500/50",
    activeRing:
      "border-emerald-500/65 bg-emerald-500/[0.06] shadow-[0_0_16px_-6px_rgba(16,185,129,0.5)]",
    onBtn:
      "border-emerald-300/90 bg-emerald-400 text-slate-950 shadow-[inset_0_1px_0_rgba(255,255,255,0.45),0_0_12px_-2px_rgba(16,185,129,0.85)] hover:bg-emerald-300",
    holdBtn:
      "border-emerald-400/50 bg-[linear-gradient(180deg,rgba(16,185,129,0.20)_0%,rgba(16,185,129,0.09)_100%)] text-emerald-100 shadow-[inset_0_1px_0_rgba(167,243,208,0.22),0_1px_2px_rgba(0,0,0,0.45)] hover:border-emerald-300/80 hover:bg-[linear-gradient(180deg,rgba(16,185,129,0.30)_0%,rgba(16,185,129,0.15)_100%)] hover:text-white",
    laneAssigned: "border-emerald-500/55 bg-emerald-500/18 text-emerald-200 hover:bg-emerald-500/28",
    laneActive:
      "border-emerald-400 bg-emerald-500 text-slate-950 shadow-[0_0_10px_-2px_rgba(16,185,129,0.8)] hover:bg-emerald-400",
    laneMasterIdle:
      "border-dashed border-emerald-500/40 bg-emerald-500/[0.07] text-emerald-300/75 hover:border-emerald-400/70 hover:bg-emerald-500/15",
    laneMasterActive:
      "border-dashed border-emerald-400/85 bg-emerald-500/25 text-emerald-100 shadow-[0_0_8px_-2px_rgba(16,185,129,0.55)] hover:bg-emerald-500/35",
    dotAssigned: "bg-emerald-400",
  },
] as const;

const formatPercent = (v: number) => `${Math.round(v * 100)}%`;

const EmptyFxSlotCard: React.FC<{
  slotIdx: number;
  onAdd: (slotIdx: number, kind?: BeatFxKind) => void;
  onPickPlugin: (slotIdx: number) => void;
}> = React.memo(({ slotIdx, onAdd, onPickPlugin }) => {
  const style = FX_UNIT_STYLES[slotIdx] ?? FX_UNIT_STYLES[0];
  return (
    <div className="@container flex min-h-[54px] min-w-0 flex-col items-center justify-center gap-1.5 rounded-[12px] border border-dashed border-white/[0.08] bg-black/15 px-3 py-2 text-center transition-colors hover:border-primary/45 hover:bg-primary/[0.05] @[440px]:flex-row @[440px]:justify-between @[440px]:gap-2">
      <button
        type="button"
        onClick={() => onAdd(slotIdx)}
        className="group inline-flex shrink-0 cursor-pointer items-center gap-1.5 rounded-md border border-white/[0.12] bg-white/[0.04] px-2.5 py-1 text-xs font-semibold text-foreground/80 transition-colors hover:border-primary/50 hover:bg-white/[0.08] hover:text-foreground"
      >
        <Plus className="size-3.5 transition-transform group-hover:scale-110" style={{ color: style.accent }} />
        <span>Add Effect</span>
        <span className="font-mono text-[10px] text-muted-foreground">{style.label}</span>
      </button>
      <div className="flex flex-wrap items-center justify-center gap-1 @[440px]:justify-end">
        {BEAT_FX_LIST.map((fxId) => (
          <button
            key={fxId}
            type="button"
            onClick={() => onAdd(slotIdx, fxId)}
            className="cursor-pointer rounded px-1.5 py-0.5 font-mono text-[9.5px] text-muted-foreground/75 transition-colors hover:bg-white/[0.08] hover:text-foreground"
            title={`Add ${BEAT_FX_META[fxId].label} into ${style.label}`}
          >
            {BEAT_FX_META[fxId].label}
          </button>
        ))}
        <button
          type="button"
          onClick={() => onPickPlugin(slotIdx)}
          className="inline-flex cursor-pointer items-center gap-1 rounded border border-sky-400/35 bg-sky-500/12 px-1.5 py-0.5 font-mono text-[9.5px] font-semibold text-sky-300 transition-colors hover:border-sky-400/70 hover:bg-sky-500/20"
          title={`Load an installed AU or VST3 Effect plugin into ${style.label}`}
        >
          <Plug className="size-2.5" />
          AU/VST3
        </button>
      </div>
    </div>
  );
});

const FxModuleCard: React.FC<{
  unit: FxUnitSnapshot;
  visibleLaneCount: VisibleLaneCount;
  onContextMenu: (unitIdx: number, clientX: number, clientY: number) => void;
  onPickPlugin: (unitIdx: number) => void;
}> = React.memo(({ unit, visibleLaneCount, onContextMenu, onPickPlugin }) => {
  const holdActiveRef = useRef(false);
  const [isHolding, setIsHolding] = useState(false);
  const style = FX_UNIT_STYLES[unit.unit] ?? FX_UNIT_STYLES[0];
  const meta = BEAT_FX_META[unit.kind] ?? BEAT_FX_META.dub_delay;
  const plugin = unit.plugin ?? null;
  const displayTitle = plugin ? plugin.name : meta.label;
  const divIdx = Math.max(
    0,
    BEAT_DIVISIONS.findIndex((d) => d.id === unit.beat_div)
  );
  const divLabel = BEAT_DIVISIONS[divIdx]?.label ?? "3/4";
  const isMaster = unit.master;
  const isLatched = unit.enabled && !isHolding;

  const assignedLanes = useMemo(() => {
    const list: number[] = [];
    for (let i = 0; i < NUM_LANES; i++) {
      if ((unit.lane_mask & (1 << i)) !== 0) {
        list.push(i + 1);
      }
    }
    return list;
  }, [unit.lane_mask]);

  const routingSummary = useMemo(() => {
    if (isMaster) return "Master Bus";
    if (assignedLanes.length === 0) return "No lanes";
    const allVisibleAssigned =
      assignedLanes.length === visibleLaneCount &&
      assignedLanes.every((n) => n <= visibleLaneCount);
    if (allVisibleAssigned) return `L1–L${visibleLaneCount}`;
    if (assignedLanes.length <= 4) {
      return assignedLanes.map((n) => `L${n}`).join(" · ");
    }
    return `${assignedLanes.length} lanes`;
  }, [isMaster, assignedLanes, visibleLaneCount]);

  const routingTooltip = isMaster
    ? `${style.label} is routed to Master Bus (all lanes)`
    : assignedLanes.length === 0
      ? `No lanes assigned — toggle ${style.label} in any lane header below`
      : `Assigned to Lanes ${assignedLanes.join(", ")} — toggle per lane in the lane headers below`;

  const stepDivision = (delta: number) => {
    const nextIdx = (divIdx + delta + BEAT_DIVISIONS.length) % BEAT_DIVISIONS.length;
    api.setFxUnitBeatDiv(unit.unit, BEAT_DIVISIONS[nextIdx].id);
  };

  const toggleMaster = () => {
    api.setFxUnitRouting(unit.unit, unit.lane_mask, !isMaster);
  };

  const clearLanes = () => {
    api.setFxUnitRouting(unit.unit, 0, false);
  };

  const handleHoldStart = (e: React.PointerEvent<HTMLButtonElement>) => {
    if (e.button !== 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    holdActiveRef.current = true;
    setIsHolding(true);
    api.setFxUnitEnabled(unit.unit, true);
  };

  const handleHoldEnd = () => {
    if (!holdActiveRef.current) return;
    holdActiveRef.current = false;
    setIsHolding(false);
    api.setFxUnitEnabled(unit.unit, false);
  };

  return (
    <div
      onContextMenu={(e) => {
        e.preventDefault();
        e.stopPropagation();
        onContextMenu(unit.unit, e.clientX, e.clientY);
      }}
      className={cn(
        "@container flex min-h-[58px] min-w-0 flex-wrap items-center gap-x-2.5 gap-y-1.5 rounded-[12px] border px-2.5 py-1.5 transition-[background,border-color,box-shadow] duration-150 @[410px]:flex-nowrap",
        !unit.enabled &&
          "border-white/[0.13] bg-[linear-gradient(180deg,#242c3e_0%,#181e2c_100%)] shadow-[inset_0_1px_0_rgba(255,255,255,0.14),0_1px_2px_rgba(0,0,0,0.55),0_6px_14px_-4px_rgba(0,0,0,0.68)]"
      )}
      style={
        {
          "--audio-accent": style.accent,
          ...(unit.enabled
            ? {
                backgroundImage: `linear-gradient(180deg, color-mix(in srgb, ${style.accent} 20%, #1f283b) 0%, color-mix(in srgb, ${style.accent} 10%, #151b29) 100%)`,
                borderColor: `color-mix(in srgb, ${style.accent} 58%, rgba(255, 255, 255, 0.16))`,
                boxShadow: `inset 0 1px 0 color-mix(in srgb, ${style.accent} 32%, rgba(255, 255, 255, 0.16)), 0 0 18px -5px color-mix(in srgb, ${style.accent} 55%, transparent), 0 1px 2px rgba(0, 0, 0, 0.55), 0 6px 14px -4px rgba(0, 0, 0, 0.7)`,
              }
            : {}),
        } as React.CSSProperties
      }
    >
      {/* Left Cluster: Square FX A/B/C Badge + Stacked Effect Picker (top) & Timing/Routing (bottom) */}
      <div className="flex min-w-0 basis-full items-center gap-2 @[410px]:flex-1 @[410px]:basis-auto">
        <span
          className={cn(
            "relative inline-flex size-[48px] shrink-0 flex-col items-center justify-center gap-0.5 rounded-lg border font-mono leading-none select-none",
            style.badge
          )}
          title={`${style.label} · ${meta.label}`}
        >
          <Led
            size="sm"
            label={`${style.label} active`}
            on={unit.enabled}
            className="absolute top-1.5 right-1.5"
            style={{ color: style.accent }}
          />
          <span className="text-[8.5px] font-bold tracking-[0.12em] opacity-75">FX</span>
          <span className="text-[16px] font-extrabold leading-none">{style.short}</span>
        </span>

        <div className="flex min-w-0 flex-1 flex-col justify-center gap-1">
          <div className="flex min-w-0 items-center gap-1.5">
            <DropdownMenu>
              <DropdownMenuTrigger
                className={cn(
                  "group flex h-[22px] cursor-pointer items-center justify-between gap-1.5 rounded-[min(var(--radius-md),10px)] border border-white/[0.10] bg-[rgba(7,10,17,0.65)] px-2 py-0 text-[11px] font-semibold text-foreground shadow-[inset_0_1px_2px_rgba(0,0,0,0.5)] transition-colors outline-none select-none hover:border-white/20 hover:bg-[rgba(12,16,26,0.85)] focus-visible:border-ring focus-visible:ring-2 focus-visible:ring-ring/50 data-popup-open:border-white/25 data-popup-open:bg-[rgba(14,19,30,0.92)]",
                  plugin ? "w-[144px]" : "w-[116px]"
                )}
                aria-label={`${style.label} Effect`}
                title={
                  plugin
                    ? `${plugin.name} (${plugin.format.toUpperCase()} · ${plugin.manufacturer})`
                    : meta.description
                }
              >
                <span className="flex min-w-0 items-center gap-1">
                  {plugin && (
                    <span
                      className={cn(
                        "shrink-0 rounded px-1 py-px font-mono text-[8px] font-bold uppercase leading-none",
                        plugin.format === "vst3"
                          ? "bg-amber-500/20 text-amber-300"
                          : "bg-sky-500/20 text-sky-300"
                      )}
                    >
                      {plugin.format}
                    </span>
                  )}
                  <span className="truncate">{displayTitle}</span>
                </span>
                <ChevronDown className="size-3 shrink-0 text-muted-foreground transition-transform duration-150 group-data-popup-open:rotate-180" />
              </DropdownMenuTrigger>
              <DropdownMenuContent
                align="start"
                side="bottom"
                sideOffset={5}
                className="w-[248px] rounded-xl border border-white/[0.12] bg-[#141925]/98 p-1.5 shadow-[0_14px_36px_-6px_rgba(0,0,0,0.85),0_0_0_1px_rgba(255,255,255,0.04)] ring-0 backdrop-blur-md"
              >
                {plugin && (
                  <div
                    className={cn(
                      "mb-1 flex items-start gap-2 rounded-lg border px-2 py-1.5 select-none",
                      plugin.format === "vst3"
                        ? "border-amber-400/25 bg-amber-500/[0.08]"
                        : "border-sky-400/25 bg-sky-500/[0.08]"
                    )}
                  >
                    <span className="mt-[2px] flex w-3.5 shrink-0 items-center justify-center">
                      <Check
                        className="size-3.5 stroke-[2.5]"
                        style={{ color: style.accent }}
                      />
                    </span>
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-[12px] font-semibold leading-tight text-foreground">
                        {plugin.name}
                      </div>
                      {plugin.manufacturer && (
                        <div className="mt-0.5 truncate text-[10px] leading-tight text-muted-foreground/85">
                          {plugin.manufacturer}
                        </div>
                      )}
                    </div>
                    <span
                      className={cn(
                        "mt-[1px] inline-flex min-w-[46px] shrink-0 items-center justify-center rounded border px-1.5 py-[2px] font-mono text-[9px] font-bold uppercase leading-none",
                        plugin.format === "vst3"
                          ? "border-amber-400/35 bg-amber-500/20 text-amber-300"
                          : "border-sky-400/35 bg-sky-500/20 text-sky-300"
                      )}
                    >
                      {plugin.format}
                    </span>
                  </div>
                )}

                <DropdownMenuItem
                  onClick={() => onPickPlugin(unit.unit)}
                  className="flex cursor-pointer items-center gap-2 rounded-md px-2 py-1.5 text-[11.5px] font-medium text-sky-300 transition-colors data-highlighted:bg-sky-500/15 data-highlighted:text-sky-200"
                >
                  <Plug className="size-3.5 shrink-0 text-sky-400" />
                  <span className="min-w-0 flex-1 truncate">
                    {plugin ? "Change Plugin…" : "Load Plugin…"}
                  </span>
                  <span className="shrink-0 rounded border border-sky-400/25 bg-sky-500/10 px-1.5 py-[2px] font-mono text-[8.5px] font-semibold tracking-wide text-sky-300/85 uppercase leading-none">
                    AU / VST3
                  </span>
                </DropdownMenuItem>

                <DropdownMenuSeparator className="my-1.5 bg-white/[0.08]" />

                <DropdownMenuGroup>
                  <DropdownMenuLabel className="px-2 pt-0.5 pb-1 text-[9.5px] font-semibold tracking-[0.09em] text-muted-foreground/65 uppercase">
                    Built-in Effects
                  </DropdownMenuLabel>
                  {BEAT_FX_LIST.map((fxId) => {
                    const m = BEAT_FX_META[fxId];
                    const isSelected = !plugin && unit.kind === fxId;
                    return (
                      <DropdownMenuItem
                        key={fxId}
                        onClick={() => api.setFxUnitKind(unit.unit, fxId)}
                        className={cn(
                          "flex cursor-pointer items-center gap-2 rounded-md px-2 py-1.5 text-[12px] transition-colors data-highlighted:bg-white/[0.08] data-highlighted:text-foreground",
                          isSelected
                            ? "bg-white/[0.06] text-foreground"
                            : "text-foreground/85"
                        )}
                      >
                        <span className="flex w-3.5 shrink-0 items-center justify-center">
                          {isSelected && (
                            <Check
                              className="size-3.5 stroke-[2.5]"
                              style={{ color: style.accent }}
                            />
                          )}
                        </span>
                        <span
                          className={cn(
                            "min-w-0 flex-1 truncate",
                            isSelected ? "font-semibold" : "font-medium"
                          )}
                        >
                          {m.label}
                        </span>
                        <span
                          className={cn(
                            "inline-flex min-w-[46px] shrink-0 items-center justify-center rounded border px-1.5 py-[2px] font-mono text-[8.5px] font-semibold tracking-wider uppercase leading-none",
                            m.modeTag === "SEND"
                              ? "border-teal-400/20 bg-teal-500/[0.10] text-teal-300/85"
                              : "border-white/[0.09] bg-white/[0.04] text-muted-foreground/85"
                          )}
                        >
                          {m.modeTag}
                        </span>
                      </DropdownMenuItem>
                    );
                  })}
                </DropdownMenuGroup>
              </DropdownMenuContent>
            </DropdownMenu>
          </div>

          <div className="flex min-w-0 items-center gap-1.5">
            {plugin ? (
              <button
                type="button"
                onClick={() => {
                  if (plugin.editor_open) {
                    void api.closeFxPluginEditor(unit.unit);
                  } else {
                    void api.openFxPluginEditor(unit.unit);
                  }
                }}
                title={
                  plugin.editor_open
                    ? `Close ${plugin.name} window`
                    : `Open ${plugin.name} native floating UI`
                }
                className={cn(
                  "inline-flex h-[22px] shrink-0 cursor-pointer items-center gap-1 rounded border px-2 font-mono text-[9.5px] font-bold transition-colors",
                  plugin.editor_open
                    ? "border-emerald-400/80 bg-emerald-500/25 text-emerald-200 hover:bg-emerald-500/35"
                    : "border-sky-400/50 bg-sky-500/15 text-sky-200 hover:border-sky-400/80 hover:bg-sky-500/25"
                )}
              >
                <ExternalLink className="size-2.5" />
                {plugin.editor_open ? "UI OPEN" : "OPEN UI"}
              </button>
            ) : (
              /* Beat-Synced Division Stepper */
              <div className="audio-screen flex h-[22px] shrink-0 items-center rounded-md border border-white/[0.10] bg-[rgba(7,10,17,0.72)] px-0.5">
                <button
                  type="button"
                  onClick={() => stepDivision(-1)}
                  className="inline-flex size-4 cursor-pointer items-center justify-center rounded text-muted-foreground hover:bg-white/10 hover:text-foreground"
                  aria-label={`${style.label} shorter beat division`}
                  title="Shorter beat division"
                >
                  <ChevronLeft className="size-3" />
                </button>
                <Select
                  value={unit.beat_div}
                  onValueChange={(val) => {
                    if (val) api.setFxUnitBeatDiv(unit.unit, val as BeatDivision);
                  }}
                >
                  <SelectTrigger
                    size="sm"
                    hideIcon
                    className="w-[32px] cursor-pointer justify-center gap-0 rounded border-0 bg-transparent px-1 py-0 font-mono text-[10px] font-bold shadow-none hover:bg-white/10 focus-visible:ring-0 data-[size=sm]:h-[18px] data-[size=sm]:rounded dark:bg-transparent dark:hover:bg-white/10"
                    aria-label={`${style.label} Beat Division`}
                    title="Select beat division"
                  >
                    <SelectValue className="justify-center">{divLabel}</SelectValue>
                  </SelectTrigger>
                  <SelectContent align="center">
                    {BEAT_DIVISIONS.map((d) => (
                      <SelectItem key={d.id} value={d.id} className="font-mono text-xs">
                        {d.label} beat{d.id === "beat1" ? "" : "s"}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <button
                  type="button"
                  onClick={() => stepDivision(1)}
                  className="inline-flex size-4 cursor-pointer items-center justify-center rounded text-muted-foreground hover:bg-white/10 hover:text-foreground"
                  aria-label={`${style.label} longer beat division`}
                  title="Longer beat division"
                >
                  <ChevronRight className="size-3" />
                </button>
              </div>
            )}

            <button
              type="button"
              onClick={toggleMaster}
              aria-pressed={isMaster}
              title={`Apply ${style.label} to Master Bus (all lanes)`}
              className={cn(
                "inline-flex h-[22px] shrink-0 cursor-pointer items-center justify-center rounded border px-1.5 font-mono text-[9.5px] font-bold tracking-wide transition-colors",
                isMaster
                  ? "border-emerald-500/80 bg-emerald-500/25 text-emerald-200 shadow-[0_0_8px_-2px_rgba(16,185,129,0.45)]"
                  : "border-white/[0.14] bg-white/[0.05] text-foreground/80 hover:border-white/25 hover:bg-white/[0.10] hover:text-foreground"
              )}
            >
              MSTR
            </button>

            <span
              className={cn(
                "min-w-0 truncate font-mono text-[10px] @[410px]:hidden @[475px]:inline",
                isMaster
                  ? "font-semibold text-emerald-300/90"
                  : assignedLanes.length > 0
                    ? "text-foreground/85"
                    : "text-muted-foreground/65"
              )}
              title={routingTooltip}
            >
              {routingSummary}
            </span>

            {!isMaster && assignedLanes.length > 0 && (
              <button
                type="button"
                onClick={clearLanes}
                title={`Clear all lane assignments for ${style.label}`}
                className="inline-flex shrink-0 cursor-pointer rounded border border-white/[0.12] bg-white/[0.04] px-1.5 py-0.5 font-mono text-[9px] font-semibold text-muted-foreground transition-colors hover:border-white/25 hover:bg-white/10 hover:text-foreground @[410px]:hidden @[520px]:inline-flex"
              >
                Clear
              </button>
            )}
          </div>
        </div>
      </div>

      {/* Right Cluster: Knobs + Stacked Trigger/Power Pad */}
      <div className="flex w-full shrink-0 items-center justify-between gap-2 border-t border-white/[0.07] pt-1.5 @[410px]:w-auto @[410px]:justify-start @[410px]:border-t-0 @[410px]:border-l @[410px]:border-white/[0.08] @[410px]:pt-0 @[410px]:pl-2.5">
        <div className="flex shrink-0 items-center gap-2 px-0.5">
          <div className="flex flex-col items-center gap-[2px]">
            <Knob
              aria-label={`${style.label} Dry/Wet`}
              size="xs"
              className="size-7"
              dragMode="vertical"
              min={0}
              max={1}
              step={0.01}
              defaultValue={unit.unit === 0 || unit.unit === 2 ? 0.55 : 1.0}
              value={unit.wet}
              valueLabel="auto"
              formatValue={formatPercent}
              onValueChange={(v) => api.setFxUnitWet(unit.unit, v)}
            />
            <span className="audio-print text-[8.5px]">WET</span>
          </div>

          {!plugin && (
            <div className="flex flex-col items-center gap-[2px]">
              <Knob
                aria-label={`${style.label} ${meta.paramLabel}`}
                size="xs"
                className="size-7"
                dragMode="vertical"
                min={0}
                max={1}
                step={0.01}
                defaultValue={0.6}
                value={unit.param}
                valueLabel="auto"
                formatValue={formatPercent}
                onValueChange={(v) => api.setFxUnitParam(unit.unit, v)}
              />
              <span className="audio-print inline-grid place-items-center text-[8.5px]">
                {BEAT_FX_LIST.map((fxId) => (
                  <span
                    key={fxId}
                    aria-hidden="true"
                    className="invisible col-start-1 row-start-1"
                  >
                    {BEAT_FX_META[fxId].paramLabel}
                  </span>
                ))}
                <span className="col-start-1 row-start-1">{meta.paramLabel}</span>
              </span>
            </div>
          )}
        </div>

        <span className="hidden h-9 w-px shrink-0 bg-white/[0.08] @[410px]:block" aria-hidden="true" />

        {/* Stacked Latch Power + Momentary Hold */}
        <div className="flex w-[68px] shrink-0 flex-col gap-1">
          <Tooltip>
            <TooltipTrigger
              render={
                <button
                  type="button"
                  onClick={() => api.setFxUnitEnabled(unit.unit, !unit.enabled)}
                  aria-pressed={unit.enabled}
                  className={cn(
                    "inline-flex h-[22px] w-full cursor-pointer items-center justify-center gap-1 rounded-[6px] border px-1.5 font-mono text-[10px] font-extrabold tracking-wide transition-all outline-none select-none focus-visible:ring-2 focus-visible:ring-ring active:translate-y-px",
                    isLatched
                      ? style.onBtn
                      : "border-white/[0.24] bg-[linear-gradient(180deg,rgba(255,255,255,0.12)_0%,rgba(255,255,255,0.04)_100%)] text-slate-200 shadow-[inset_0_1px_0_rgba(255,255,255,0.16),0_1px_2px_rgba(0,0,0,0.45)] hover:border-white/40 hover:bg-[linear-gradient(180deg,rgba(255,255,255,0.18)_0%,rgba(255,255,255,0.08)_100%)] hover:text-white"
                  )}
                />
              }
            >
              <Power className={cn("size-2.5", isLatched ? "stroke-[2.5]" : "opacity-75")} />
              {isLatched ? "ON" : "OFF"}
            </TooltipTrigger>
            <TooltipContent>
              {isLatched ? "Turn off" : "Latch on"} {style.label} ({meta.label} · {meta.modeTag})
            </TooltipContent>
          </Tooltip>

          <Tooltip>
            <TooltipTrigger
              render={
                <button
                  type="button"
                  onPointerDown={handleHoldStart}
                  onPointerUp={handleHoldEnd}
                  onPointerCancel={handleHoldEnd}
                  onLostPointerCapture={handleHoldEnd}
                  aria-pressed={isHolding}
                  className={cn(
                    "inline-flex h-[22px] w-full cursor-pointer items-center justify-center gap-1 rounded-[6px] border px-1.5 font-mono text-[10px] font-extrabold tracking-wide transition-all outline-none select-none focus-visible:ring-2 focus-visible:ring-ring",
                    isHolding ? cn(style.onBtn, "translate-y-px scale-[0.97]") : style.holdBtn
                  )}
                />
              }
            >
              <Zap className={cn("size-2.5", isHolding ? "fill-current" : "opacity-85")} />
              HOLD
            </TooltipTrigger>
            <TooltipContent>Press &amp; hold for momentary {meta.label}</TooltipContent>
          </Tooltip>
        </div>
      </div>
    </div>
  );
});

export const FxRackBar: React.FC<FxRackBarProps> = React.memo(
  ({ fxUnits, visibleSlots, visibleLaneCount, onAddFx, onRemoveFx, onPickPlugin }) => {
    const [fxContextMenu, setFxContextMenu] = useState<{
      unitIdx: number;
      clientX: number;
      clientY: number;
    } | null>(null);

    const handleOpenContextMenu = useCallback(
      (unitIdx: number, clientX: number, clientY: number) => {
        setFxContextMenu({ unitIdx, clientX, clientY });
      },
      []
    );

    const fxContextMenuUnit = useMemo(() => {
      if (!fxContextMenu || !visibleSlots.includes(fxContextMenu.unitIdx)) return null;
      return fxUnits.find((u) => u.unit === fxContextMenu.unitIdx) ?? null;
    }, [fxContextMenu, visibleSlots, fxUnits]);

    const fxContextMenuAnchor = useMemo(() => {
      if (!fxContextMenu) return null;
      const x = Math.round(fxContextMenu.clientX);
      const y = Math.round(fxContextMenu.clientY);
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
    }, [fxContextMenu]);

    const fxContextMenuStyle = fxContextMenuUnit
      ? FX_UNIT_STYLES[fxContextMenuUnit.unit] ?? FX_UNIT_STYLES[0]
      : null;
    const fxContextMenuMeta = fxContextMenuUnit
      ? BEAT_FX_META[fxContextMenuUnit.kind] ?? BEAT_FX_META.dub_delay
      : null;

    return (
      <>
        <section
          aria-label="Global Effects Bar"
          className="grid shrink-0 grid-cols-1 gap-2 lg:grid-cols-3"
        >
          {SLOT_INDICES.map((slotIdx) => {
            const isPopulated = visibleSlots.includes(slotIdx);
            const unit = fxUnits.find((u) => u.unit === slotIdx);
            if (!isPopulated || !unit) {
              return (
                <EmptyFxSlotCard
                  key={`empty-${slotIdx}`}
                  slotIdx={slotIdx}
                  onAdd={onAddFx}
                  onPickPlugin={onPickPlugin}
                />
              );
            }
            return (
              <FxModuleCard
                key={unit.unit}
                unit={unit}
                visibleLaneCount={visibleLaneCount}
                onContextMenu={handleOpenContextMenu}
                onPickPlugin={onPickPlugin}
              />
            );
          })}
        </section>

        <DropdownMenu
          open={Boolean(fxContextMenuUnit && fxContextMenuAnchor)}
          onOpenChange={(open) => {
            if (!open) setFxContextMenu(null);
          }}
        >
          {fxContextMenuUnit && fxContextMenuAnchor && fxContextMenuStyle && fxContextMenuMeta && (
            <DropdownMenuContent
              anchor={fxContextMenuAnchor}
              align="start"
              side="bottom"
              sideOffset={4}
              className="min-w-44"
              onContextMenu={(e) => e.preventDefault()}
            >
              <div className="px-2 py-1 font-mono text-[10px] font-semibold text-muted-foreground">
                {fxContextMenuStyle.label} ·{" "}
                {fxContextMenuUnit.plugin ? fxContextMenuUnit.plugin.name : fxContextMenuMeta.label}
              </div>
              <DropdownMenuItem
                onClick={() => {
                  const unitIdx = fxContextMenuUnit.unit;
                  setFxContextMenu(null);
                  onPickPlugin(unitIdx);
                }}
              >
                <Plug className="size-3.5 text-sky-400" />
                <span>
                  {fxContextMenuUnit.plugin
                    ? "Change AU / VST3 Plugin…"
                    : "Load AU / VST3 Plugin…"}
                </span>
              </DropdownMenuItem>
              {fxContextMenuUnit.plugin && (
                <DropdownMenuItem
                  onClick={() => {
                    const unitIdx = fxContextMenuUnit.unit;
                    setFxContextMenu(null);
                    void api.unloadFxPlugin(unitIdx);
                  }}
                >
                  <Trash2 className="size-3.5" />
                  <span>Unload Plugin (Back to Built-in FX)</span>
                </DropdownMenuItem>
              )}
              <DropdownMenuSeparator />
              <DropdownMenuItem
                variant="destructive"
                onClick={() => {
                  const unitIdx = fxContextMenuUnit.unit;
                  setFxContextMenu(null);
                  onRemoveFx(unitIdx);
                }}
              >
                <Trash2 className="size-3.5" />
                <span>Remove {fxContextMenuStyle.label}</span>
              </DropdownMenuItem>
            </DropdownMenuContent>
          )}
        </DropdownMenu>
      </>
    );
  }
);
