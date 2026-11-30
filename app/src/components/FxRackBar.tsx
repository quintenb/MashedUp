import React, { useMemo, useRef } from "react";
import { ChevronLeft, ChevronRight, Plus, Power, Sparkles, X } from "lucide-react";
import { api } from "@/api";
import { Knob } from "@/components/audio-ui/knob";
import { Led } from "@/components/audio-ui/led";
import { Button } from "@/components/ui/button";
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
}

const SLOT_INDICES = [0, 1, 2] as const;

export const FX_UNIT_STYLES = [
  {
    label: "FX 1",
    accent: "#38bdf8",
    badge: "bg-sky-500/20 text-sky-300 border-sky-500/50",
    activeRing: "border-sky-500/65 bg-sky-500/[0.06] shadow-[0_0_16px_-6px_rgba(56,189,248,0.5)]",
    onBtn: "border-sky-400/80 bg-sky-500 text-slate-950 hover:bg-sky-400",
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
    label: "FX 2",
    accent: "#f59e0b",
    badge: "bg-amber-500/20 text-amber-300 border-amber-500/50",
    activeRing: "border-amber-500/65 bg-amber-500/[0.06] shadow-[0_0_16px_-6px_rgba(245,158,11,0.5)]",
    onBtn: "border-amber-400/80 bg-amber-500 text-slate-950 hover:bg-amber-400",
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
    label: "FX 3",
    accent: "#10b981",
    badge: "bg-emerald-500/20 text-emerald-300 border-emerald-500/50",
    activeRing:
      "border-emerald-500/65 bg-emerald-500/[0.06] shadow-[0_0_16px_-6px_rgba(16,185,129,0.5)]",
    onBtn: "border-emerald-400/80 bg-emerald-500 text-slate-950 hover:bg-emerald-400",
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
}> = React.memo(({ slotIdx, onAdd }) => {
  const style = FX_UNIT_STYLES[slotIdx] ?? FX_UNIT_STYLES[0];
  return (
    <div className="flex min-h-[92px] min-w-0 flex-col items-center justify-center gap-1.5 rounded-lg border border-dashed border-border/75 bg-background/25 px-3 py-2 text-center transition-colors hover:border-border hover:bg-background/45">
      <button
        type="button"
        onClick={() => onAdd(slotIdx)}
        className="group flex items-center gap-1.5 rounded-md border border-border/80 bg-background/70 px-2.5 py-1 text-xs font-semibold text-muted-foreground transition-colors hover:border-primary/50 hover:bg-accent/70 hover:text-foreground"
      >
        <Plus className="size-3.5 transition-transform group-hover:scale-110" style={{ color: style.accent }} />
        <span>Add Effect</span>
        <span className="font-mono text-[10px] text-muted-foreground/75">{style.label}</span>
      </button>
      <div className="flex flex-wrap items-center justify-center gap-1">
        {BEAT_FX_LIST.map((fxId) => (
          <button
            key={fxId}
            type="button"
            onClick={() => onAdd(slotIdx, fxId)}
            className="rounded px-1.5 py-0.5 font-mono text-[9.5px] text-muted-foreground/70 transition-colors hover:bg-white/[0.07] hover:text-foreground"
            title={`Add ${BEAT_FX_META[fxId].label} into ${style.label}`}
          >
            {BEAT_FX_META[fxId].label}
          </button>
        ))}
      </div>
    </div>
  );
});

const FxModuleCard: React.FC<{
  unit: FxUnitSnapshot;
  visibleLaneCount: VisibleLaneCount;
  onRemove: (unitIdx: number) => void;
}> = React.memo(({ unit, visibleLaneCount, onRemove }) => {
  const holdActiveRef = useRef(false);
  const style = FX_UNIT_STYLES[unit.unit] ?? FX_UNIT_STYLES[0];
  const meta = BEAT_FX_META[unit.kind] ?? BEAT_FX_META.dub_delay;
  const divIdx = Math.max(
    0,
    BEAT_DIVISIONS.findIndex((d) => d.id === unit.beat_div)
  );
  const divLabel = BEAT_DIVISIONS[divIdx]?.label ?? "3/4";
  const isMaster = unit.master;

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
    api.setFxUnitEnabled(unit.unit, true);
  };

  const handleHoldEnd = () => {
    if (!holdActiveRef.current) return;
    holdActiveRef.current = false;
    api.setFxUnitEnabled(unit.unit, false);
  };

  return (
    <div
      className={cn(
        "flex min-h-[92px] min-w-0 flex-col justify-between gap-1.5 rounded-lg border border-border/80 bg-background/55 px-2 py-1.5 transition-all",
        unit.enabled && style.activeRing
      )}
      style={{ "--audio-accent": style.accent } as React.CSSProperties}
    >
      {/* Top Row: Badge + Effect Picker + Beat Division | HOLD + ON + Remove */}
      <div className="flex items-center justify-between gap-1">
        <div className="flex min-w-0 items-center gap-1">
          <span
            className={cn(
              "inline-flex h-6 shrink-0 items-center gap-1 rounded-md border px-1.5 font-mono text-[10px] font-bold tracking-wider",
              style.badge
            )}
          >
            <Led
              size="sm"
              label={`${style.label} active`}
              on={unit.enabled}
              style={{ color: style.accent }}
            />
            {style.label}
          </span>

          <Select
            value={unit.kind}
            onValueChange={(val) => {
              if (val) api.setFxUnitKind(unit.unit, val as BeatFxKind);
            }}
          >
            <SelectTrigger
              size="sm"
              className="h-6 w-[124px] bg-background/85 px-1.5 text-[11px] font-semibold"
              aria-label={`${style.label} Effect`}
              title={meta.description}
            >
              <SelectValue>
                <span className="flex items-center gap-1 truncate">
                  <Sparkles className="size-3 shrink-0" style={{ color: style.accent }} />
                  <span className="truncate">{meta.label}</span>
                </span>
              </SelectValue>
            </SelectTrigger>
            <SelectContent align="start">
              {BEAT_FX_LIST.map((fxId) => {
                const m = BEAT_FX_META[fxId];
                return (
                  <SelectItem key={fxId} value={fxId} className="text-xs">
                    <span className="font-semibold">{m.label}</span>
                    <span className="ml-auto rounded bg-secondary px-1 font-mono text-[9px] text-muted-foreground">
                      {m.modeTag}
                    </span>
                  </SelectItem>
                );
              })}
            </SelectContent>
          </Select>

          {/* Beat-Synced Division Stepper */}
          <div className="audio-screen flex h-6 shrink-0 items-center rounded-md border border-border/70 px-0.5">
            <button
              type="button"
              onClick={() => stepDivision(-1)}
              className="inline-flex size-4 items-center justify-center rounded text-muted-foreground hover:bg-white/10 hover:text-foreground"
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
                className="h-5 w-[54px] justify-center border-0 bg-transparent px-0.5 font-mono text-[10.5px] font-bold shadow-none focus-visible:ring-0"
                aria-label={`${style.label} Beat Division`}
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
              className="inline-flex size-4 items-center justify-center rounded text-muted-foreground hover:bg-white/10 hover:text-foreground"
              aria-label={`${style.label} longer beat division`}
              title="Longer beat division"
            >
              <ChevronRight className="size-3" />
            </button>
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-1">
          <Tooltip>
            <TooltipTrigger
              render={
                <Button
                  size="xs"
                  variant="outline"
                  onPointerDown={handleHoldStart}
                  onPointerUp={handleHoldEnd}
                  onPointerCancel={handleHoldEnd}
                  onLostPointerCapture={handleHoldEnd}
                  className="h-6 px-1.5 font-mono text-[10px] font-bold tracking-wide select-none active:scale-95"
                />
              }
            >
              HOLD
            </TooltipTrigger>
            <TooltipContent>Press &amp; hold for momentary {meta.label}</TooltipContent>
          </Tooltip>

          <Tooltip>
            <TooltipTrigger
              render={
                <Button
                  size="xs"
                  variant={unit.enabled ? "default" : "outline"}
                  onClick={() => api.setFxUnitEnabled(unit.unit, !unit.enabled)}
                  aria-pressed={unit.enabled}
                  className={cn(
                    "h-6 gap-1 px-1.5 font-mono text-[10px] font-extrabold tracking-wide",
                    unit.enabled && style.onBtn
                  )}
                />
              }
            >
              <Power className="size-2.5" />
              ON
            </TooltipTrigger>
            <TooltipContent>
              Toggle {style.label} ({meta.label} · {meta.modeTag})
            </TooltipContent>
          </Tooltip>

          <Tooltip>
            <TooltipTrigger
              render={
                <Button
                  size="icon-xs"
                  variant="ghost"
                  onClick={() => onRemove(unit.unit)}
                  aria-label={`Remove ${style.label}`}
                  className="size-6 text-muted-foreground/70 hover:text-destructive"
                />
              }
            >
              <X className="size-3" />
            </TooltipTrigger>
            <TooltipContent>Remove {style.label}</TooltipContent>
          </Tooltip>
        </div>
      </div>

      {/* Bottom Row: Knobs | Master Bus Toggle & Live Lane Assignment Summary */}
      <div className="flex items-center gap-2 border-t border-border/50 pt-1.5">
        <div className="flex shrink-0 items-center gap-2">
          <div className="flex flex-col items-center gap-0.5">
            <Knob
              aria-label={`${style.label} Dry/Wet`}
              size="xs"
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

          <div className="flex flex-col items-center gap-0.5">
            <Knob
              aria-label={`${style.label} ${meta.paramLabel}`}
              size="xs"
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
        </div>

        <span className="h-8 w-px shrink-0 bg-border/75" aria-hidden="true" />

        <div className="flex min-w-0 flex-1 items-center justify-between gap-1.5">
          <div className="flex min-w-0 items-center gap-1.5">
            <button
              type="button"
              onClick={toggleMaster}
              aria-pressed={isMaster}
              title={`Apply ${style.label} to Master Bus (all lanes)`}
              className={cn(
                "inline-flex h-6 shrink-0 cursor-pointer items-center justify-center rounded border px-2 font-mono text-[10px] font-bold tracking-wide transition-colors",
                isMaster
                  ? "border-emerald-500/80 bg-emerald-500/25 text-emerald-200 shadow-[0_0_8px_-2px_rgba(16,185,129,0.45)]"
                  : "border-border/60 bg-background/70 text-muted-foreground hover:bg-white/5 hover:text-foreground"
              )}
            >
              MSTR
            </button>

            <span
              className={cn(
                "truncate font-mono text-[10px]",
                isMaster
                  ? "font-semibold text-emerald-300/90"
                  : assignedLanes.length > 0
                    ? "text-foreground/80"
                    : "text-muted-foreground/65"
              )}
              title={routingTooltip}
            >
              {routingSummary}
            </span>
          </div>

          {!isMaster && assignedLanes.length > 0 && (
            <button
              type="button"
              onClick={clearLanes}
              title={`Clear all lane assignments for ${style.label}`}
              className="shrink-0 cursor-pointer rounded border border-border/50 bg-background/60 px-1.5 py-0.5 font-mono text-[9px] font-semibold text-muted-foreground transition-colors hover:border-white/20 hover:bg-white/10 hover:text-foreground"
            >
              Clear
            </button>
          )}
        </div>
      </div>
    </div>
  );
});

export const FxRackBar: React.FC<FxRackBarProps> = React.memo(
  ({ fxUnits, visibleSlots, visibleLaneCount, onAddFx, onRemoveFx }) => {
    return (
      <section
        aria-label="Global Effects Bar"
        className="audio-body grid shrink-0 grid-cols-1 gap-2 rounded-xl border border-border p-1.5 lg:grid-cols-3"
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
              />
            );
          }
          return (
            <FxModuleCard
              key={unit.unit}
              unit={unit}
              visibleLaneCount={visibleLaneCount}
              onRemove={onRemoveFx}
            />
          );
        })}
      </section>
    );
  }
);
