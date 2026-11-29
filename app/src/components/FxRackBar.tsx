import React, { useCallback, useEffect, useRef, useState } from "react";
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
  FX_ALL_LANES_MASK,
  FX_FIRST_8_LANES_MASK,
  type BeatDivision,
  type BeatFxKind,
  type FxUnitSnapshot,
  type VisibleLaneCount,
} from "@/types";

interface FxRackBarProps {
  fxUnits: FxUnitSnapshot[];
  visibleLaneCount: VisibleLaneCount;
}

const VISIBLE_SLOTS_STORAGE_KEY = "mashedup.fxVisibleSlots.v2";
const SLOT_INDICES = [0, 1, 2] as const;
const FIRST_8_LANES = [0, 1, 2, 3, 4, 5, 6, 7] as const;
const SECOND_8_LANES = [8, 9, 10, 11, 12, 13, 14, 15] as const;

function readInitialVisibleSlots(): number[] {
  try {
    const raw = window.localStorage.getItem(VISIBLE_SLOTS_STORAGE_KEY);
    if (raw) {
      const parsed = JSON.parse(raw);
      if (Array.isArray(parsed)) {
        return parsed
          .filter((n): n is number => typeof n === "number" && n >= 0 && n <= 2)
          .filter((n, idx, arr) => arr.indexOf(n) === idx);
      }
    }
  } catch {
    // Ignore storage errors
  }
  return [0, 1];
}

function laneBlockPillClass(laneIdx: number): string {
  const block = Math.floor(laneIdx / 4);
  switch (block) {
    case 0:
      return "border-sky-500/80 bg-sky-600 text-white shadow-[0_0_8px_-2px_rgba(56,189,248,0.65)]";
    case 1:
      return "border-teal-500/80 bg-teal-600 text-white shadow-[0_0_8px_-2px_rgba(20,184,166,0.65)]";
    case 2:
      return "border-amber-500/80 bg-amber-600 text-white shadow-[0_0_8px_-2px_rgba(245,158,11,0.65)]";
    default:
      return "border-purple-500/80 bg-purple-600 text-white shadow-[0_0_8px_-2px_rgba(168,85,247,0.65)]";
  }
}

const UNIT_STYLES = [
  {
    label: "FX 1",
    accent: "#38bdf8",
    badge: "bg-sky-500/20 text-sky-300 border-sky-500/50",
    activeRing: "border-sky-500/65 bg-sky-500/[0.06] shadow-[0_0_16px_-6px_rgba(56,189,248,0.5)]",
    onBtn: "border-sky-400/80 bg-sky-500 text-slate-950 hover:bg-sky-400",
  },
  {
    label: "FX 2",
    accent: "#f59e0b",
    badge: "bg-amber-500/20 text-amber-300 border-amber-500/50",
    activeRing: "border-amber-500/65 bg-amber-500/[0.06] shadow-[0_0_16px_-6px_rgba(245,158,11,0.5)]",
    onBtn: "border-amber-400/80 bg-amber-500 text-slate-950 hover:bg-amber-400",
  },
  {
    label: "FX 3",
    accent: "#10b981",
    badge: "bg-emerald-500/20 text-emerald-300 border-emerald-500/50",
    activeRing:
      "border-emerald-500/65 bg-emerald-500/[0.06] shadow-[0_0_16px_-6px_rgba(16,185,129,0.5)]",
    onBtn: "border-emerald-400/80 bg-emerald-500 text-slate-950 hover:bg-emerald-400",
  },
] as const;

const formatPercent = (v: number) => `${Math.round(v * 100)}%`;

const EmptyFxSlotCard: React.FC<{
  slotIdx: number;
  onAdd: (slotIdx: number, kind?: BeatFxKind) => void;
}> = React.memo(({ slotIdx, onAdd }) => {
  const style = UNIT_STYLES[slotIdx] ?? UNIT_STYLES[0];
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
  const style = UNIT_STYLES[unit.unit] ?? UNIT_STYLES[0];
  const meta = BEAT_FX_META[unit.kind] ?? BEAT_FX_META.dub_delay;
  const divIdx = Math.max(
    0,
    BEAT_DIVISIONS.findIndex((d) => d.id === unit.beat_div)
  );
  const divLabel = BEAT_DIVISIONS[divIdx]?.label ?? "3/4";
  const isMaster = unit.master;
  const showUpperLanes = visibleLaneCount === 16 || (unit.lane_mask & 0xff00) !== 0;
  const targetAllMask = visibleLaneCount === 16 ? FX_ALL_LANES_MASK : FX_FIRST_8_LANES_MASK;
  const isAllLanes = !isMaster && (unit.lane_mask & targetAllMask) === targetAllMask;

  const stepDivision = (delta: number) => {
    const nextIdx = (divIdx + delta + BEAT_DIVISIONS.length) % BEAT_DIVISIONS.length;
    api.setFxUnitBeatDiv(unit.unit, BEAT_DIVISIONS[nextIdx].id);
  };

  const toggleLane = (laneIdx: number) => {
    const bit = 1 << laneIdx;
    const baseMask = isMaster ? 0 : unit.lane_mask;
    const nextMask = baseMask ^ bit;
    api.setFxUnitRouting(unit.unit, nextMask, false);
  };

  const toggleMaster = () => {
    if (isMaster) {
      const restored = unit.lane_mask !== 0 ? unit.lane_mask : FX_FIRST_8_LANES_MASK;
      api.setFxUnitRouting(unit.unit, restored, false);
    } else {
      api.setFxUnitRouting(unit.unit, unit.lane_mask, true);
    }
  };

  const selectAllLanes = () => {
    api.setFxUnitRouting(unit.unit, targetAllMask, false);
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
              className="h-6 min-w-[98px] bg-background/85 px-1.5 text-[11px] font-semibold"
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
                className="h-5 min-w-[34px] justify-center border-0 bg-transparent px-0.5 font-mono text-[10.5px] font-bold shadow-none focus-visible:ring-0"
                aria-label={`${style.label} Beat Division`}
              >
                <SelectValue>{divLabel}</SelectValue>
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

      {/* Bottom Row: Knobs | Lane Routing Matrix (MSTR / ALL / Lanes 1–8 / 9–16) */}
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
            <span className="audio-print text-[8.5px]">{meta.paramLabel}</span>
          </div>
        </div>

        <span className="h-8 w-px shrink-0 bg-border/75" aria-hidden="true" />

        {/* Per-Lane & Master Routing Matrix */}
        <div className="flex min-w-0 flex-1 flex-col gap-1">
          <div className="flex flex-wrap items-center gap-0.5">
            <button
              type="button"
              onClick={toggleMaster}
              aria-pressed={isMaster}
              title={`Apply ${style.label} to Master Bus (all lanes)`}
              className={cn(
                "inline-flex h-5 items-center justify-center rounded border px-1.5 font-mono text-[9.5px] font-bold tracking-wide transition-colors",
                isMaster
                  ? "border-emerald-500/80 bg-emerald-500/25 text-emerald-200"
                  : "border-border/60 bg-background/70 text-muted-foreground hover:bg-white/5 hover:text-foreground"
              )}
            >
              MSTR
            </button>
            <button
              type="button"
              onClick={selectAllLanes}
              aria-pressed={isAllLanes}
              title={`Route ${style.label} to Lanes 1–${visibleLaneCount}`}
              className={cn(
                "inline-flex h-5 items-center justify-center rounded border px-1 font-mono text-[9px] font-bold transition-colors",
                isAllLanes
                  ? "border-white/25 bg-white/15 text-foreground"
                  : "border-border/50 bg-background/60 text-muted-foreground hover:bg-white/5 hover:text-foreground"
              )}
            >
              ALL
            </button>
            {FIRST_8_LANES.map((laneIdx) => {
              const active = !isMaster && (unit.lane_mask & (1 << laneIdx)) !== 0;
              return (
                <button
                  key={laneIdx}
                  type="button"
                  onClick={() => toggleLane(laneIdx)}
                  aria-pressed={active}
                  title={`Apply ${style.label} to Lane ${laneIdx + 1}`}
                  className={cn(
                    "inline-flex h-5 min-w-[20px] items-center justify-center rounded border px-1 font-mono text-[10px] font-bold transition-colors",
                    active
                      ? laneBlockPillClass(laneIdx)
                      : "border-border/60 bg-background/70 text-muted-foreground hover:bg-white/5 hover:text-foreground"
                  )}
                >
                  {laneIdx + 1}
                </button>
              );
            })}
          </div>

          {showUpperLanes && (
            <div className="flex flex-wrap items-center gap-0.5">
              <span className="mr-0.5 font-mono text-[8.5px] font-semibold text-muted-foreground/70">
                9–16
              </span>
              {SECOND_8_LANES.map((laneIdx) => {
                const active = !isMaster && (unit.lane_mask & (1 << laneIdx)) !== 0;
                return (
                  <button
                    key={laneIdx}
                    type="button"
                    onClick={() => toggleLane(laneIdx)}
                    aria-pressed={active}
                    title={`Apply ${style.label} to Lane ${laneIdx + 1}`}
                    className={cn(
                      "inline-flex h-4.5 min-w-[20px] items-center justify-center rounded border px-0.5 font-mono text-[9.5px] font-bold transition-colors",
                      active
                        ? laneBlockPillClass(laneIdx)
                        : "border-border/60 bg-background/70 text-muted-foreground hover:bg-white/5 hover:text-foreground"
                    )}
                  >
                    {laneIdx + 1}
                  </button>
                );
              })}
            </div>
          )}
        </div>
      </div>
    </div>
  );
});

export const FxRackBar: React.FC<FxRackBarProps> = React.memo(({ fxUnits, visibleLaneCount }) => {
  const [visibleSlots, setVisibleSlots] = useState<number[]>(readInitialVisibleSlots);

  // If hardware enables a hidden slot (0..2), reveal it automatically
  useEffect(() => {
    setVisibleSlots((prev) => {
      const toReveal = fxUnits
        .filter((u) => u.unit <= 2 && u.enabled && !prev.includes(u.unit))
        .map((u) => u.unit);
      if (toReveal.length === 0) return prev;
      const next = [...prev, ...toReveal].sort((a, b) => a - b);
      try {
        window.localStorage.setItem(VISIBLE_SLOTS_STORAGE_KEY, JSON.stringify(next));
      } catch {
        // Ignore storage errors
      }
      return next;
    });
  }, [fxUnits]);

  const handleAddFx = useCallback(
    (slotIdx: number, kind?: BeatFxKind) => {
      if (kind) {
        api.setFxUnitKind(slotIdx, kind);
      }
      setVisibleSlots((prev) => {
        if (prev.includes(slotIdx)) return prev;
        const next = [...prev, slotIdx].sort((a, b) => a - b);
        try {
          window.localStorage.setItem(VISIBLE_SLOTS_STORAGE_KEY, JSON.stringify(next));
        } catch {
          // Ignore storage errors
        }
        return next;
      });
    },
    []
  );

  const handleRemoveFx = useCallback(
    (unitIdx: number) => {
      api.setFxUnitEnabled(unitIdx, false);
      setVisibleSlots((prev) => {
        const next = prev.filter((i) => i !== unitIdx);
        try {
          window.localStorage.setItem(VISIBLE_SLOTS_STORAGE_KEY, JSON.stringify(next));
        } catch {
          // Ignore storage errors
        }
        return next;
      });
    },
    []
  );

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
              onAdd={handleAddFx}
            />
          );
        }
        return (
          <FxModuleCard
            key={unit.unit}
            unit={unit}
            visibleLaneCount={visibleLaneCount}
            onRemove={handleRemoveFx}
          />
        );
      })}
    </section>
  );
});
