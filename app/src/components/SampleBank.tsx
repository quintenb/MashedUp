import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  Check,
  ChevronDown,
  Crown,
  Keyboard,
  Link2,
  Pencil,
  Plus,
  RefreshCw,
  RotateCcw,
  SlidersHorizontal,
  Square,
  Trash2,
  Zap,
} from "lucide-react";
import { api, artworkUrl } from "@/api";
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
import { formatBeatSpanCompact } from "@/lib/beatgrid";
import { padCoordKey, type SampleKeyMap } from "@/lib/keyboardMapping";
import { liveMeters } from "@/lib/liveMeters";
import { cn } from "@/lib/utils";
import { FX_UNIT_STYLES } from "./FxRackBar";
import { SlotWaveform } from "./SlotWaveform";
import { StemBadges } from "./StemBadges";
import {
  BEAT_FX_META,
  CAMELOT_COLORS,
  CAMELOT_KEYS,
  COLOR_FX_LIST,
  COLOR_FX_META,
  SLOTS_PER_PAGE,
  STEM_META,
  STEM_TYPES,
  STOP_FX_BEAT_OPTIONS,
  STOP_FX_DECAY_PRESETS,
  STOP_FX_LIST,
  STOP_FX_META,
  TRACK_COLOR_PALETTE,
  camelotSemitoneDistance,
  canonicalizeActiveStems,
  computeSlotTempoWarp,
  formatActiveStemsShort,
  getBlockPageSlotRange,
  getBlockSlotNumber,
  isCamelotAdjacent,
  normalizeStemType,
  parseCamelotMode,
  resolveSampleAccentColor,
  transposeCamelotKey,
  type BlockPageState,
  type ColorFxKind,
  type FxUnitSnapshot,
  type KontrolF1UnitState,
  type LaneLayoutVariant,
  type LaneSnapshot,
  type SamplePlayMode,
  type SlotPage,
  type SlotPickerTarget,
  type SlotSnapshot,
  type SlotTempoWarpInfo,
  type StemType,
  type StopFxKind,
  type VisibleLaneCount,
} from "@/types";

interface SampleBankProps {
  lanes: LaneSnapshot[];
  fxUnits: FxUnitSnapshot[];
  visibleFxSlots: readonly number[];
  visibleLaneCount: VisibleLaneCount;
  layout: LaneLayoutVariant;
  masterBpm: number;
  masterCamelot: string;
  trackArtworkById?: ReadonlyMap<string, string | null>;
  f1Units: KontrolF1UnitState[];
  blockPages: readonly BlockPageState[];
  onSetBlockPage: (blockIdx: number, page: SlotPage) => void;
  onOpenSamplePicker: (target: SlotPickerTarget) => void;
  onOpenPrep?: (trackId: string) => void;
  onNotify: (msg: string) => void;
  dragSourceSlot?: { lane: number; slot: number } | null;
  dragTargetSlot?: { lane: number; slot: number; isSwap: boolean } | null;
  browseSlot?: SlotPickerTarget | null;
  onSlotPointerDown?: (laneIdx: number, slot: SlotSnapshot, e: React.PointerEvent) => void;
  sampleKeyMap?: SampleKeyMap;
  keyboardEnabled?: boolean;
  showKeyBadges?: boolean;
  pressedPads?: ReadonlySet<string>;
  learningPad?: { lane: number; rowInPage: number } | null;
  onStartKeyLearn?: (lane: number, rowInPage: number) => void;
  onClearCustomKey?: (lane: number, rowInPage: number) => void;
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

/** Purpose-built 12×12 solid micro-icons so compact channel buttons stay razor-sharp at 12px. */
const LaneVolumeIcon: React.FC<{ className?: string }> = ({ className }) => (
  <svg viewBox="0 0 12 12" fill="none" aria-hidden="true" className={className}>
    <path
      d="M1.5 4H3.5L6 2V10L3.5 8H1.5C1.22 8 1 7.78 1 7.5V4.5C1 4.22 1.22 4 1.5 4Z"
      fill="currentColor"
    />
    <path
      d="M8 3.75C9.6 5 9.6 7 8 8.25"
      stroke="currentColor"
      strokeWidth="1.4"
      strokeLinecap="round"
    />
  </svg>
);

const LaneMutedIcon: React.FC<{ className?: string }> = ({ className }) => (
  <svg viewBox="0 0 12 12" fill="none" aria-hidden="true" className={className}>
    <path
      d="M1.5 4H3.5L6 2V10L3.5 8H1.5C1.22 8 1 7.78 1 7.5V4.5C1 4.22 1.22 4 1.5 4Z"
      fill="currentColor"
    />
    <path
      d="M8 4.25L11 7.75M11 4.25L8 7.75"
      stroke="currentColor"
      strokeWidth="1.4"
      strokeLinecap="round"
    />
  </svg>
);

const LaneCueIcon: React.FC<{ className?: string }> = ({ className }) => (
  <svg viewBox="0 0 12 12" fill="none" aria-hidden="true" className={className}>
    <path
      d="M2 7V6A4 4 0 0 1 10 6V7"
      stroke="currentColor"
      strokeWidth="1.4"
      strokeLinecap="round"
    />
    <rect x="1" y="6" width="2.5" height="4" rx="1" fill="currentColor" />
    <rect x="8.5" y="6" width="2.5" height="4" rx="1" fill="currentColor" />
  </svg>
);

const LaneTrashIcon: React.FC<{ className?: string }> = ({ className }) => (
  <svg viewBox="0 0 12 12" fill="none" aria-hidden="true" className={className}>
    <path
      d="M4.5 1H7.5C7.78 1 8 1.22 8 1.5V2H10.5C10.78 2 11 2.22 11 2.5V3H1V2.5C1 2.22 1.22 2 1.5 2H4V1.5C4 1.22 4.22 1 4.5 1Z"
      fill="currentColor"
    />
    <path
      d="M2 4H10L9.35 10.15C9.29 10.63 8.88 11 8.4 11H3.6C3.12 11 2.71 10.63 2.65 10.15L2 4Z"
      fill="currentColor"
    />
  </svg>
);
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
          "audio-print inline-flex cursor-pointer items-center justify-center gap-0.5 rounded px-1 py-[1px] transition-colors outline-none hover:bg-white/10 focus-visible:ring-1 focus-visible:ring-ring",
          isCustom && "bg-white/[0.06] font-bold"
        )}
        style={isCustom ? { color: meta.accent } : undefined}
      >
        <span className="inline-grid place-items-center">
          {COLOR_FX_LIST.map((fxId) => (
            <span
              key={fxId}
              aria-hidden="true"
              className="invisible col-start-1 row-start-1 font-bold"
            >
              {COLOR_FX_META[fxId].short}
            </span>
          ))}
          <span className="col-start-1 row-start-1">{meta.short}</span>
        </span>
        <ChevronDown className="size-2 shrink-0 opacity-65" />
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

const formatSignedSemitones = (st: number) => (st > 0 ? `+${st}` : `${st}`);

const formatBpmCompact = (bpm: number) => {
  const rounded = Math.round(bpm * 10) / 10;
  return Number.isInteger(rounded) ? String(rounded) : rounded.toFixed(1);
};

const CAMELOT_NAME_MAP = new Map<string, string>(CAMELOT_KEYS.map((k) => [k.code, k.name]));

const SlotBpmBadgeDropdown: React.FC<{
  laneIdx: number;
  slot: SlotSnapshot;
  tempoWarp: SlotTempoWarpInfo;
  masterBpm: number;
  hasFreeBounds: boolean;
  isShortRow: boolean;
}> = React.memo(({ laneIdx, slot, tempoWarp, masterBpm, hasFreeBounds, isShortRow }) => {
  const [open, setOpen] = useState(false);

  const warpedPreview = useMemo(
    () => computeSlotTempoWarp(tempoWarp.nativeBpm, masterBpm, true) ?? tempoWarp,
    [tempoWarp, masterBpm]
  );

  const nativeBpmLabel = formatBpmCompact(tempoWarp.nativeBpm);
  const masterBpmLabel = formatBpmCompact(masterBpm);
  const effectiveBpmLabel = formatBpmCompact(tempoWarp.effectiveMasterBpm);
  const targetMasterBpm = Math.max(40, Math.min(240, Math.round(tempoWarp.nativeBpm * 10) / 10));
  const targetMasterBpmLabel = formatBpmCompact(targetMasterBpm);
  const isMasterAtOwnBpm = Math.abs(targetMasterBpm - masterBpm) < 0.05;

  const stopEvent = (e: React.SyntheticEvent) => {
    e.stopPropagation();
  };

  const handleMatchMaster = () => {
    api.setSlotWarpEnabled(laneIdx, slot.slot_order, true);
    setOpen(false);
  };

  const handleOriginalSpeed = () => {
    api.setSlotWarpEnabled(laneIdx, slot.slot_order, false);
    setOpen(false);
  };

  const handleSetMasterToOwn = () => {
    api.setMasterBpm(targetMasterBpm);
    setOpen(false);
  };

  const handleSetWarpMode = (mode: "beat_lock" | "bar_lock") => {
    api.setSlotWarpMode(laneIdx, slot.slot_order, mode);
  };

  const octaveTag =
    tempoWarp.octaveScale === 0.5 ? "½× " : tempoWarp.octaveScale === 2 ? "2× " : "";
  const previewOctaveTag =
    warpedPreview.octaveScale === 0.5 ? "½× " : warpedPreview.octaveScale === 2 ? "2× " : "";

  const badgeTitle = tempoWarp.isWarped
    ? `Synced to ${effectiveBpmLabel} BPM (Original ${nativeBpmLabel} BPM · ${octaveTag}${tempoWarp.formattedDelta} tempo warp) — click to match or set Master BPM`
    : `Original ${nativeBpmLabel} BPM (Tempo Warp OFF — playing at native speed) — click to match Master (${masterBpmLabel} BPM)`;

  const statusLine = tempoWarp.isWarped
    ? Math.abs(tempoWarp.percentDelta) < 0.05
      ? tempoWarp.octaveScale === 1
        ? `Matched to Master (${masterBpmLabel} BPM) · 0%`
        : `Synced ${octaveTag.trim()} to Master (${masterBpmLabel} BPM) · 0%`
      : `Playing ${effectiveBpmLabel} BPM (${octaveTag}${tempoWarp.formattedDelta})`
    : `Playing native speed (${nativeBpmLabel} BPM) · Warp off`;

  const matchMasterSubtitle =
    Math.abs(warpedPreview.percentDelta) < 0.05 && warpedPreview.octaveScale === 1
      ? "Exact match · 0%"
      : `Tempo Warp · ${previewOctaveTag}${warpedPreview.formattedDelta}`;

  return (
    <DropdownMenu open={open} onOpenChange={setOpen}>
      <DropdownMenuTrigger
        data-slot-control="true"
        onClick={stopEvent}
        onPointerDown={stopEvent}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.stopPropagation();
          }
        }}
        title={badgeTitle}
        aria-label={`Sample tempo ${nativeBpmLabel} BPM${
          tempoWarp.isWarped
            ? `, synced to ${effectiveBpmLabel} BPM (${tempoWarp.formattedDelta})`
            : ", tempo warp off"
        }. Open tempo match menu`}
        className={cn(
          "group/bpm inline-flex shrink-0 cursor-pointer items-center rounded-full border font-mono leading-none tabular-nums select-none outline-none transition-all hover:brightness-125 focus-visible:ring-1 focus-visible:ring-ring",
          isShortRow
            ? "gap-0.5 py-[1.5px] text-[10px]"
            : "gap-0.5 py-[2.5px] text-[11px] @[260px]:gap-1",
          tempoWarp.isWarped
            ? "border-transparent bg-transparent px-1 hover:border-white/15 hover:bg-white/[0.06]"
            : "border-dashed border-zinc-500/75 bg-zinc-900/75 px-1.5 hover:border-zinc-400",
          open && "border-white/25 bg-white/[0.09]"
        )}
      >
        <span
          className={cn(
            "font-bold text-[#f8fafc]",
            tempoWarp.isWarped &&
              (isShortRow ? "hidden @[230px]:inline" : "hidden @[260px]:inline")
          )}
        >
          {effectiveBpmLabel}
        </span>
        <span
          className={cn(
            "font-semibold tracking-tight text-[#8b99b1]",
            isShortRow
              ? "hidden text-[8.5px] @[255px]:inline"
              : "hidden text-[9.5px] @[285px]:inline"
          )}
        >
          BPM
        </span>
        <span
          className={cn(
            "text-white/25",
            isShortRow ? "hidden @[230px]:inline" : "hidden @[260px]:inline"
          )}
          aria-hidden="true"
        >
          ·
        </span>
        {tempoWarp.isWarped ? (
          <span
            className={cn(
              "font-bold",
              isShortRow ? "text-[9.5px]" : "text-[11px]",
              Math.abs(tempoWarp.percentDelta) < 0.05
                ? "text-emerald-400"
                : Math.abs(tempoWarp.percentDelta) <= 4
                  ? "text-sky-400"
                  : Math.abs(tempoWarp.percentDelta) <= 8
                    ? "text-amber-300"
                    : "text-rose-400"
            )}
          >
            {octaveTag}
            {tempoWarp.formattedDelta}
          </span>
        ) : (
          <span
            className={cn(
              "font-bold text-zinc-400",
              isShortRow
                ? "hidden text-[9px] @[230px]:inline"
                : "hidden text-[10px] @[260px]:inline"
            )}
          >
            RAW
          </span>
        )}
        <ChevronDown
          className={cn(
            "shrink-0 text-muted-foreground opacity-65 transition-transform group-hover/bpm:opacity-100",
            isShortRow ? "size-2.5" : "size-3",
            open && "rotate-180 opacity-100"
          )}
        />
      </DropdownMenuTrigger>

      <DropdownMenuContent
        align="start"
        sideOffset={5}
        className="w-60 p-1.5"
        onClick={stopEvent}
        onPointerDown={stopEvent}
        onKeyDown={stopEvent}
      >
        {/* Header: Sample Native BPM + Live Playing Status */}
        <div className="px-1.5 py-1">
          <div className="flex items-center justify-between gap-2">
            <span className="font-mono text-[9.5px] font-semibold tracking-wider text-muted-foreground uppercase">
              Sample Tempo
            </span>
            <span className="inline-flex items-center gap-1 font-mono text-[11px] font-bold text-foreground tabular-nums">
              <span>{nativeBpmLabel}</span>
              <span className="font-sans text-[10px] font-normal text-muted-foreground">BPM</span>
            </span>
          </div>
          <div className="mt-0.5 truncate font-mono text-[10px] text-muted-foreground">
            {statusLine}
          </div>
        </div>

        <DropdownMenuSeparator />

        <DropdownMenuGroup>
          <DropdownMenuItem
            onClick={handleMatchMaster}
            className={cn(
              "flex items-center gap-2 py-1.5 text-xs",
              tempoWarp.isWarped && "bg-accent/70"
            )}
          >
            <Link2 className="size-3.5 shrink-0 text-sky-400" />
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-1 font-semibold text-foreground">
                <span>Match Master</span>
                <span className="font-mono font-bold text-sky-400 tabular-nums">
                  {masterBpmLabel} BPM
                </span>
              </div>
              <div className="font-mono text-[10px] text-muted-foreground">
                {matchMasterSubtitle}
              </div>
            </div>
            {tempoWarp.isWarped && <Check className="size-3.5 shrink-0 text-emerald-400" />}
          </DropdownMenuItem>

          <DropdownMenuItem
            onClick={handleOriginalSpeed}
            className={cn(
              "flex items-center gap-2 py-1.5 text-xs",
              !tempoWarp.isWarped && "bg-accent/70"
            )}
          >
            <RotateCcw className="size-3.5 shrink-0 text-zinc-300" />
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-1 font-semibold text-foreground">
                <span>Original Speed</span>
                <span className="font-mono font-bold text-zinc-200 tabular-nums">
                  {nativeBpmLabel} BPM
                </span>
              </div>
              <div className="font-mono text-[10px] text-muted-foreground">
                Native tempo · RAW (Tempo Warp off)
              </div>
            </div>
            {!tempoWarp.isWarped && <Check className="size-3.5 shrink-0 text-emerald-400" />}
          </DropdownMenuItem>

          <DropdownMenuItem
            onClick={handleSetMasterToOwn}
            className={cn(
              "flex items-center gap-2 py-1.5 text-xs",
              isMasterAtOwnBpm && "bg-accent/45"
            )}
          >
            <Crown className="size-3.5 shrink-0 text-amber-400" />
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-1 font-semibold text-foreground">
                <span>Set Master to</span>
                <span className="font-mono font-bold text-amber-300 tabular-nums">
                  {targetMasterBpmLabel} BPM
                </span>
              </div>
              <div className="font-mono text-[10px] text-muted-foreground">
                {isMasterAtOwnBpm
                  ? `Session tempo already ${targetMasterBpmLabel} BPM`
                  : `Match session tempo (${masterBpmLabel} → ${targetMasterBpmLabel})`}
              </div>
            </div>
            {isMasterAtOwnBpm && <Check className="size-3.5 shrink-0 text-emerald-400" />}
          </DropdownMenuItem>
        </DropdownMenuGroup>

        {!hasFreeBounds && tempoWarp.isWarped && (
          <>
            <DropdownMenuSeparator />
            <div className="px-1 py-1">
              <div className="mb-1 flex items-center justify-between px-0.5 font-mono text-[9.5px] font-semibold tracking-wider text-muted-foreground uppercase">
                <span>Beatgrid Warp</span>
                <span className="text-[9px] font-normal normal-case text-muted-foreground">
                  {slot.warp_mode === "bar_lock" ? "Swing" : "Tight"}
                </span>
              </div>
              <div className="grid grid-cols-2 gap-1">
                <button
                  type="button"
                  onClick={() => handleSetWarpMode("beat_lock")}
                  className={cn(
                    "cursor-pointer rounded border py-1 font-mono text-[10px] font-semibold transition-colors",
                    slot.warp_mode === "beat_lock"
                      ? "border-primary bg-primary/20 text-foreground ring-1 ring-primary/50"
                      : "border-border/70 bg-background/60 text-muted-foreground hover:bg-accent hover:text-foreground"
                  )}
                  title="Beat-Lock: quantize every beat tightly to the Master Clock"
                >
                  Beat-Lock
                </button>
                <button
                  type="button"
                  onClick={() => handleSetWarpMode("bar_lock")}
                  className={cn(
                    "cursor-pointer rounded border py-1 font-mono text-[10px] font-semibold transition-colors",
                    slot.warp_mode === "bar_lock"
                      ? "border-primary bg-primary/20 text-foreground ring-1 ring-primary/50"
                      : "border-border/70 bg-background/60 text-muted-foreground hover:bg-accent hover:text-foreground"
                  )}
                  title="Bar-Lock: preserve micro-timing and swing inside each bar"
                >
                  Bar-Lock
                </button>
              </div>
            </div>
          </>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
});

const SlotKeyBadgeDropdown: React.FC<{
  laneIdx: number;
  slot: SlotSnapshot;
  nativeKey: string;
  masterCamelot: string;
  isShortRow: boolean;
}> = React.memo(({ laneIdx, slot, nativeKey, masterCamelot, isShortRow }) => {
  const [open, setOpen] = useState(false);

  const isKeySyncOff = slot.key_sync === false;
  const applied = slot.applied_semitones;
  const hasKeyShift = applied !== 0;
  const effectiveKey = hasKeyShift
    ? transposeCamelotKey(nativeKey, applied) ?? nativeKey
    : nativeKey;
  const nativeColor = CAMELOT_COLORS[nativeKey] ?? "#e4e4e7";
  const effectiveColor = CAMELOT_COLORS[effectiveKey] ?? nativeColor;
  const nativeName = CAMELOT_NAME_MAP.get(nativeKey) ?? "";
  const effectiveName = CAMELOT_NAME_MAP.get(effectiveKey) ?? "";
  const masterColor = CAMELOT_COLORS[masterCamelot] ?? "#38bdf8";

  const isMatchedMaster = !isKeySyncOff && slot.semitone_override === 0;
  const isOwnKeyActive = isKeySyncOff && slot.semitone_override === 0;
  const isAdjacentToMaster = isCamelotAdjacent(nativeKey, masterCamelot);
  const exactMasterShift = camelotSemitoneDistance(nativeKey, masterCamelot) ?? 0;
  const autoMasterShift = isAdjacentToMaster ? 0 : exactMasterShift;

  const mode = parseCamelotMode(nativeKey) ?? "A";
  const masterHour = masterCamelot.slice(0, -1);
  const modeKeys = useMemo(
    () =>
      CAMELOT_KEYS.filter((k) => k.code.endsWith(mode)).map((k) => ({
        code: k.code,
        name: k.name,
        color: CAMELOT_COLORS[k.code] ?? "#e4e4e7",
        dist: camelotSemitoneDistance(nativeKey, k.code) ?? 0,
      })),
    [mode, nativeKey]
  );

  const stopEvent = (e: React.SyntheticEvent) => {
    e.stopPropagation();
  };

  const handleMatchMaster = () => {
    api.setSlotKeySync(laneIdx, slot.slot_order, true);
    if (slot.semitone_override !== 0) {
      api.setSlotSemitoneOverride(laneIdx, slot.slot_order, 0);
    }
    setOpen(false);
  };

  const handleResetOwnKey = () => {
    api.setSlotKeySync(laneIdx, slot.slot_order, false);
    if (slot.semitone_override !== 0) {
      api.setSlotSemitoneOverride(laneIdx, slot.slot_order, 0);
    }
    setOpen(false);
  };

  const handleSetMasterToOwn = () => {
    api.setMasterCamelot(nativeKey);
    setOpen(false);
  };

  const handleTransposeToKey = (targetCode: string, dist: number) => {
    const matchesMasterHour = targetCode.slice(0, -1) === masterHour;
    if (targetCode === nativeKey) {
      api.setSlotKeySync(laneIdx, slot.slot_order, false);
      api.setSlotSemitoneOverride(laneIdx, slot.slot_order, 0);
    } else if (matchesMasterHour && !isAdjacentToMaster) {
      api.setSlotKeySync(laneIdx, slot.slot_order, true);
      api.setSlotSemitoneOverride(laneIdx, slot.slot_order, 0);
    } else {
      api.setSlotKeySync(laneIdx, slot.slot_order, false);
      api.setSlotSemitoneOverride(laneIdx, slot.slot_order, dist);
    }
    setOpen(false);
  };

  const handleNudgeSemitone = (delta: number) => {
    const next = Math.max(-24, Math.min(24, slot.semitone_override + delta));
    api.setSlotSemitoneOverride(laneIdx, slot.slot_order, next);
  };

  const handleResetOverride = () => {
    api.setSlotSemitoneOverride(laneIdx, slot.slot_order, 0);
  };

  const badgeTitle = hasKeyShift
    ? `Key: ${nativeKey}${nativeName ? ` (${nativeName})` : ""} → ${effectiveKey} (${formatSignedSemitones(applied)} st) — click to match or reset key`
    : isOwnKeyActive
      ? `Own Key: ${nativeKey}${nativeName ? ` (${nativeName})` : ""} (Key-Sync OFF) — click to match Master (${masterCamelot})`
      : `Key: ${nativeKey}${nativeName ? ` (${nativeName})` : ""} (Synced to Master ${masterCamelot}) — click to match or reset key`;

  const statusLine = hasKeyShift
    ? `Playing ${effectiveKey}${effectiveName ? ` · ${effectiveName}` : ""} (${formatSignedSemitones(applied)} st)`
    : isOwnKeyActive
      ? `Playing own key (${nativeKey}) · Key-Sync off`
      : nativeKey === masterCamelot
        ? `Matched to Master (${masterCamelot}) · 0 st`
        : `Harmonic with Master (${masterCamelot}) · 0 st`;

  const isAmberShift = hasKeyShift && (slot.key_distance_warning || Math.abs(applied) > 3);

  return (
    <DropdownMenu open={open} onOpenChange={setOpen}>
      <DropdownMenuTrigger
        data-slot-control="true"
        onClick={stopEvent}
        onPointerDown={stopEvent}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.stopPropagation();
          }
        }}
        title={badgeTitle}
        aria-label={`Sample key ${nativeKey}${hasKeyShift ? `, shifted ${formatSignedSemitones(applied)} semitones` : ""}. Open key match menu`}
        className={cn(
          "group/key inline-flex shrink-0 cursor-pointer items-center rounded-full border font-mono font-bold leading-none select-none outline-none transition-all hover:brightness-125 focus-visible:ring-1 focus-visible:ring-ring",
          isShortRow ? "gap-0.5 px-1.5 py-[1.5px] text-[10px]" : "gap-0.5 px-1.5 py-[2.5px] text-[10.5px]",
          isOwnKeyActive && "border-dashed border-zinc-500/75 bg-zinc-900/75 hover:border-zinc-400"
        )}
        style={
          isOwnKeyActive
            ? undefined
            : {
                color: effectiveColor,
                backgroundColor: `color-mix(in srgb, ${effectiveColor} 16%, rgba(8, 12, 20, 0.65))`,
                borderColor: isAmberShift
                  ? "rgba(251, 191, 36, 0.7)"
                  : `color-mix(in srgb, ${effectiveColor} 45%, transparent)`,
              }
        }
      >
        <span
          style={{
            color: isOwnKeyActive
              ? `color-mix(in srgb, ${nativeColor} 82%, #a1a1aa)`
              : nativeColor,
          }}
        >
          {nativeKey}
        </span>
        {hasKeyShift && (
          <span
            className={cn(
              "rounded-full px-1 py-[1px] font-mono font-extrabold leading-none",
              isShortRow ? "text-[9px]" : "text-[10.5px]",
              isAmberShift
                ? "bg-amber-500/25 text-amber-200"
                : "bg-white/15 text-foreground"
            )}
          >
            {formatSignedSemitones(applied)}
          </span>
        )}
        {isOwnKeyActive && (
          <span
            className={cn(
              "font-mono font-semibold tracking-tight text-zinc-400",
              isShortRow ? "text-[8.5px]" : "text-[9.5px]"
            )}
          >
            OWN
          </span>
        )}
        <ChevronDown
          className={cn(
            "shrink-0 opacity-75 transition-transform group-hover/key:opacity-100",
            isShortRow ? "size-2.5" : "size-3",
            open && "rotate-180 opacity-100"
          )}
        />
      </DropdownMenuTrigger>

      <DropdownMenuContent
        align="start"
        sideOffset={5}
        className="w-60 p-1.5"
        onClick={stopEvent}
        onPointerDown={stopEvent}
        onKeyDown={stopEvent}
      >
        {/* Header: Own Key + Live Playing Status */}
        <div className="px-1.5 py-1">
          <div className="flex items-center justify-between gap-2">
            <span className="font-mono text-[9.5px] font-semibold tracking-wider text-muted-foreground uppercase">
              Sample Key
            </span>
            <span className="inline-flex items-center gap-1 font-mono text-[11px] font-bold">
              <span style={{ color: nativeColor }}>{nativeKey}</span>
              {nativeName && (
                <span className="font-sans text-[10px] font-normal text-muted-foreground">
                  · {nativeName}
                </span>
              )}
            </span>
          </div>
          <div className="mt-0.5 truncate font-mono text-[10px] text-muted-foreground">
            {statusLine}
          </div>
        </div>

        <DropdownMenuSeparator />

        <DropdownMenuGroup>
          <DropdownMenuItem
            onClick={handleMatchMaster}
            className={cn("flex items-center gap-2 py-1.5 text-xs", isMatchedMaster && "bg-accent/70")}
          >
            <Link2 className="size-3.5 shrink-0 text-sky-400" />
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-1 font-semibold text-foreground">
                <span>Match Master</span>
                <span className="font-mono font-bold" style={{ color: masterColor }}>
                  {masterCamelot}
                </span>
              </div>
              <div className="font-mono text-[10px] text-muted-foreground">
                {autoMasterShift === 0
                  ? nativeKey === masterCamelot
                    ? "Exact match · 0 st"
                    : "Harmonic neighbor · 0 st"
                  : `Auto Key-Sync · ${formatSignedSemitones(autoMasterShift)} st`}
              </div>
            </div>
            {isMatchedMaster && <Check className="size-3.5 shrink-0 text-emerald-400" />}
          </DropdownMenuItem>

          <DropdownMenuItem
            onClick={handleResetOwnKey}
            className={cn("flex items-center gap-2 py-1.5 text-xs", isOwnKeyActive && "bg-accent/70")}
          >
            <RotateCcw className="size-3.5 shrink-0 text-zinc-300" />
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-1 font-semibold text-foreground">
                <span>Reset to Own Key</span>
                <span className="font-mono font-bold" style={{ color: nativeColor }}>
                  {nativeKey}
                </span>
              </div>
              <div className="font-mono text-[10px] text-muted-foreground">
                Original pitch · 0 st (Key-Sync off)
              </div>
            </div>
            {isOwnKeyActive && <Check className="size-3.5 shrink-0 text-emerald-400" />}
          </DropdownMenuItem>

          {nativeKey !== masterCamelot && (
            <DropdownMenuItem
              onClick={handleSetMasterToOwn}
              className="flex items-center gap-2 py-1.5 text-xs"
            >
              <Crown className="size-3.5 shrink-0 text-amber-400" />
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-1 font-semibold text-foreground">
                  <span>Set Master to</span>
                  <span className="font-mono font-bold" style={{ color: nativeColor }}>
                    {nativeKey}
                  </span>
                </div>
                <div className="font-mono text-[10px] text-muted-foreground">
                  Match session key ({masterCamelot} → {nativeKey})
                </div>
              </div>
            </DropdownMenuItem>
          )}
        </DropdownMenuGroup>

        <DropdownMenuSeparator />
        <div className="px-1 py-1">
          <div className="mb-1 flex items-center justify-between px-0.5 font-mono text-[9.5px] font-semibold tracking-wider text-muted-foreground uppercase">
            <span>Match Key ({mode === "A" ? "Minor" : "Major"})</span>
            <span className="text-[9px] font-normal normal-case">
              M = <span style={{ color: masterColor }}>{masterCamelot}</span>
            </span>
          </div>
          <div className="grid grid-cols-4 gap-1">
            {modeKeys.map((k) => {
              const isCurrent = effectiveKey === k.code;
              const isOwn = k.code === nativeKey;
              const isMasterHour =
                k.code === masterCamelot ||
                k.code.slice(0, -1) === masterCamelot.slice(0, -1);
              return (
                <button
                  key={k.code}
                  type="button"
                  onClick={() => handleTransposeToKey(k.code, k.dist)}
                  title={`${k.code} · ${k.name} (${formatSignedSemitones(k.dist)} st from ${nativeKey})${isOwn ? " — Own Key" : ""}${isMasterHour ? " — Master Key" : ""}`}
                  className={cn(
                    "relative flex cursor-pointer flex-col items-center justify-center rounded border px-1 py-1 font-mono leading-none transition-all hover:bg-accent/80",
                    isCurrent
                      ? "border-primary bg-primary/20 ring-1 ring-primary/60"
                      : isMasterHour
                        ? "border-sky-400/45 bg-sky-500/10"
                        : "border-border/60 bg-background/50"
                  )}
                >
                  <span
                    className="text-[10px] font-bold"
                    style={{ color: k.color }}
                  >
                    {k.code}
                  </span>
                  <span className="mt-0.5 text-[8.5px] text-muted-foreground">
                    {isOwn ? "own" : formatSignedSemitones(k.dist)}
                  </span>
                  {isMasterHour && (
                    <span
                      className="absolute top-0.5 right-0.5 text-[7px] font-extrabold leading-none"
                      style={{ color: masterColor }}
                    >
                      M
                    </span>
                  )}
                </button>
              );
            })}
          </div>
        </div>

        <DropdownMenuSeparator />

        {/* Fine Semitone Stepper (stays open for live nudging) */}
        <div className="px-1 py-1">
          <div className="mb-1 flex items-center justify-between px-0.5 font-mono text-[9.5px] font-semibold tracking-wider text-muted-foreground uppercase">
            <span>Pitch Shift</span>
            <span className="text-[9.5px] font-bold text-foreground">
              {formatSignedSemitones(applied)} st
            </span>
          </div>
          <div className="grid grid-cols-5 gap-1">
            <button
              type="button"
              onClick={() => handleNudgeSemitone(-12)}
              className="cursor-pointer rounded border border-border/70 bg-background/60 py-1 font-mono text-[10px] font-semibold text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
              title="Down 1 octave (-12 st)"
            >
              -12
            </button>
            <button
              type="button"
              onClick={() => handleNudgeSemitone(-1)}
              className="cursor-pointer rounded border border-border/70 bg-background/60 py-1 font-mono text-[10px] font-semibold text-foreground transition-colors hover:bg-accent"
              title="Down 1 semitone (-1 st)"
            >
              -1
            </button>
            <button
              type="button"
              onClick={handleResetOverride}
              disabled={slot.semitone_override === 0}
              className="cursor-pointer rounded border border-border/70 bg-secondary/70 py-1 font-mono text-[10px] font-bold text-foreground transition-colors hover:bg-accent disabled:cursor-default disabled:opacity-45"
              title="Reset manual semitone shift to 0"
            >
              0
            </button>
            <button
              type="button"
              onClick={() => handleNudgeSemitone(1)}
              className="cursor-pointer rounded border border-border/70 bg-background/60 py-1 font-mono text-[10px] font-semibold text-foreground transition-colors hover:bg-accent"
              title="Up 1 semitone (+1 st)"
            >
              +1
            </button>
            <button
              type="button"
              onClick={() => handleNudgeSemitone(12)}
              className="cursor-pointer rounded border border-border/70 bg-background/60 py-1 font-mono text-[10px] font-semibold text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
              title="Up 1 octave (+12 st)"
            >
              +12
            </button>
          </div>
        </div>
      </DropdownMenuContent>
    </DropdownMenu>
  );
});

const SlotCoverArt: React.FC<{
  artworkKey: string | null | undefined;
  title: string;
  stem: StemType;
  accentColor: string;
  compact: boolean;
}> = React.memo(({ artworkKey, title, stem, accentColor, compact }) => {
  const [failed, setFailed] = useState(false);
  const src = !failed ? artworkUrl(artworkKey) : null;

  useEffect(() => {
    setFailed(false);
  }, [artworkKey]);

  if (!src) {
    if (compact) return null;
    const glyph = STEM_META[normalizeStemType(stem)].short[0];
    return (
      <div
        className="flex size-[34px] shrink-0 items-center justify-center rounded-[7px] border font-sans text-[14px] font-extrabold leading-none text-white select-none"
        style={{
          background: `radial-gradient(circle at 38% 30%, color-mix(in srgb, ${accentColor} 62%, #ffffff) 0%, ${accentColor} 48%, color-mix(in srgb, ${accentColor} 35%, #0c1220) 100%)`,
          borderColor: `color-mix(in srgb, ${accentColor} 50%, rgba(255, 255, 255, 0.24))`,
          boxShadow: `0 2px 8px color-mix(in srgb, ${accentColor} 35%, rgba(0, 0, 0, 0.6)), inset 0 1px 0 rgba(255, 255, 255, 0.35)`,
          textShadow: "0 1px 3px rgba(0, 0, 0, 0.45)",
        }}
        aria-hidden="true"
      >
        {glyph}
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
        "shrink-0 bg-[#101622] object-cover select-none",
        compact
          ? "size-4 rounded-[4px] ring-1 ring-white/15"
          : "size-[34px] rounded-[7px] shadow-[0_2px_6px_rgba(0,0,0,0.45),0_0_0_1px_rgba(255,255,255,0.16)]"
      )}
    />
  );
});

interface F1LaneFocus {
  unitLabel: string;
  page: number; // 0 = Page 1, 1 = Page 2
  isBlockStart: boolean;
  badgeClass: string;
  browseMode: boolean;
}

export const SampleBank: React.FC<SampleBankProps> = React.memo(
  ({
    lanes,
    fxUnits,
    visibleFxSlots,
    visibleLaneCount,
    layout,
    masterBpm,
    masterCamelot,
    trackArtworkById,
    f1Units,
    blockPages,
    onSetBlockPage,
    onOpenSamplePicker,
    onOpenPrep,
    onNotify,
    dragSourceSlot = null,
    dragTargetSlot = null,
    browseSlot = null,
    onSlotPointerDown,
    sampleKeyMap,
    keyboardEnabled = true,
    showKeyBadges = true,
    pressedPads,
    learningPad = null,
    onStartKeyLearn,
    onClearCustomKey,
  }) => {
    const isShortRow = layout === "multi-row";
    const isStrip = layout === "strip";
    const isEightColGrid =
      (layout === "single-row" && visibleLaneCount === 8) ||
      (layout === "multi-row" && visibleLaneCount === 16);

    const bankSectionRef = useRef<HTMLElement | null>(null);

    useEffect(() => {
      if (!browseSlot || !bankSectionRef.current) return;
      const el = bankSectionRef.current.querySelector<HTMLElement>(
        `[data-drop-lane="${browseSlot.lane}"][data-drop-slot="${browseSlot.slot}"]`
      );
      el?.scrollIntoView({ block: "nearest", inline: "nearest" });
    }, [browseSlot?.lane, browseSlot?.slot]);

    const activeFxUnits = useMemo(
      () =>
        visibleFxSlots
          .map((slotIdx) => fxUnits.find((u) => u.unit === slotIdx))
          .filter((u): u is FxUnitSnapshot => Boolean(u)),
      [fxUnits, visibleFxSlots]
    );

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
        const badgeClass = isFirstPair
          ? "border-sky-400/50 bg-sky-500/20 text-sky-200"
          : "border-teal-400/50 bg-teal-500/20 text-teal-200";
        for (let offset = 0; offset < 4; offset++) {
          map.set(startLane + offset, {
            unitLabel,
            page: u.bank,
            isBlockStart: offset === 0,
            badgeClass,
            browseMode: Boolean(u.browse_mode),
          });
        }
      });
      return map;
    }, [f1Units]);

    const visibleLanes = useMemo(
      () => lanes.slice(0, visibleLaneCount),
      [lanes, visibleLaneCount]
    );

    const totalBankLoadedCount = useMemo(
      () =>
        lanes.reduce(
          (sum, l) => sum + l.slots.filter((s) => s.state !== "empty").length,
          0
        ),
      [lanes]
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
        onNotify(
          `Loaded sample into Lane ${laneIdx + 1} · Slot #${getBlockSlotNumber(laneIdx, slotIdx)}`
        );
      } catch (err) {
        onNotify(`Drop load failed: ${String(err)}`);
      }
    };

    const commitLaneLabel = (laneIdx: number) => {
      setEditingLaneIdx(null);
      const cleaned = laneLabelDraft.trim();
      api.setLaneLabel(laneIdx, cleaned || null);
    };

    const handleSetSlotColor = async (slot: SlotSnapshot, color: string | null) => {
      if (!slot.loop_id) return;
      setSlotMenuState(null);
      try {
        await api.updateLoop(
          color ? { id: slot.loop_id, color } : { id: slot.loop_id, clear_color: true }
        );
        setEditingSlot((prev) =>
          prev && prev.slot.loop_id === slot.loop_id
            ? { ...prev, slot: { ...prev.slot, color } }
            : prev
        );
      } catch (err) {
        onNotify(`Failed to update sample color: ${String(err)}`);
      }
    };

    const renderLane = (lane: LaneSnapshot) => {
      const laneIdx = lane.lane;
      const laneNum = laneIdx + 1;
      const blockIdx = Math.floor(laneIdx / 4);
      const isBlockStart = laneIdx % 4 === 0;
      const focus = f1FocusByLane.get(laneIdx) ?? null;
      const blockPage = blockPages[blockIdx] ?? {
        page: 0 as SlotPage,
        direction: "down" as const,
        revision: 0,
      };
      const activePage = blockPage.page;
      const pageStart = activePage * SLOTS_PER_PAGE;
      const [pagePadStart, pagePadEnd] = getBlockPageSlotRange(activePage);
      const visibleSlots = lane.slots.slice(pageStart, pageStart + SLOTS_PER_PAGE);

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
      const offPageActive =
        playingSlot && Math.floor(playingSlot.slot_order / SLOTS_PER_PAGE) !== activePage
          ? {
              slot: playingSlot,
              page: Math.floor(playingSlot.slot_order / SLOTS_PER_PAGE) as SlotPage,
              kind: "playing" as const,
            }
          : queuedSlot && Math.floor(queuedSlot.slot_order / SLOTS_PER_PAGE) !== activePage
            ? {
                slot: queuedSlot,
                page: Math.floor(queuedSlot.slot_order / SLOTS_PER_PAGE) as SlotPage,
                kind: "queued" as const,
              }
            : null;
      const offPageAccent = offPageActive
        ? resolveSampleAccentColor(
            offPageActive.slot.stem_type ?? "drums",
            offPageActive.slot.color
          ).color
        : null;

      const colFxKind: ColorFxKind = lane.color_fx ?? "filter";
      const colFxMeta = COLOR_FX_META[colFxKind] ?? COLOR_FX_META.filter;

      const p1LoadedCount = lane.slots
        .slice(0, SLOTS_PER_PAGE)
        .filter((s) => s.state !== "empty").length;
      const p2LoadedCount = lane.slots
        .slice(SLOTS_PER_PAGE)
        .filter((s) => s.state !== "empty").length;
      const laneLoadedCount = p1LoadedCount + p2LoadedCount;
      const visiblePageLoadedCount = activePage === 0 ? p1LoadedCount : p2LoadedCount;
      const hasBothPagesLoaded = p1LoadedCount > 0 && p2LoadedCount > 0;

      return (
        <div
          key={laneIdx}
          data-drop-lane={laneIdx}
          className={cn(
            "relative flex h-fit max-h-full min-h-0 min-w-0 flex-col gap-1.5 overflow-hidden rounded-xl border p-1.5 transition-colors",
            lane.muted
              ? "border-destructive/25 bg-destructive/[0.08]"
              : lane.cue
                ? "border-primary/30 bg-primary/[0.10]"
                : "border-white/[0.06] bg-white/[0.02]",
            isStrip && "w-[164px] shrink-0",
            // Subtle visual gap marker between F1 4-lane blocks in 8-col grids
            isEightColGrid && laneIdx % 4 === 0 && laneIdx % 8 !== 0 && "xl:ml-0.5"
          )}
        >
          {/* Flat Lane Header & Channel Strip */}
          <div className="@container relative z-20 -mx-1.5 -mt-1.5 flex shrink-0 flex-col">
            {/* Top Bar: Identity, Status LED, Editable Label, F1/Page/Off-Page Badges & Stop */}
            <div
              className={cn(
                "flex items-center justify-between gap-1 border-b border-white/[0.05] px-1.5 @[156px]:px-2",
                isShortRow ? "py-1" : "pt-1.5 pb-1"
              )}
            >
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
                    className="h-5 w-24 px-1 text-[10px]"
                  />
                ) : (
                  <button
                    type="button"
                    onClick={() => {
                      setLaneLabelDraft(lane.label ?? "");
                      setEditingLaneIdx(laneIdx);
                    }}
                    className="group inline-flex min-w-0 cursor-pointer items-center gap-1 truncate rounded px-0.5 text-left font-mono text-[10px] font-bold tracking-wider text-foreground/90 hover:bg-white/[0.06]"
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
                      focus.badgeClass,
                      focus.browseMode && "ring-1 ring-sky-300/80"
                    )}
                    title={`${focus.unitLabel} focused on Lanes ${laneNum}–${laneNum + 3} (Page ${activePage + 1})${focus.browseMode ? " · Browse Mode" : ""}`}
                  >
                    {focus.browseMode ? `${focus.unitLabel}·B` : focus.unitLabel}
                  </span>
                )}

                {isBlockStart && (
                  <button
                    key={`page-pill-${blockIdx}-${blockPage.revision}`}
                    type="button"
                    data-page-switch-target={String(blockIdx)}
                    data-page-value={String(activePage === 0 ? 1 : 0)}
                    onClick={() => onSetBlockPage(blockIdx, activePage === 0 ? 1 : 0)}
                    className={cn(
                      "shrink-0 cursor-pointer rounded border px-1 py-[1px] font-mono text-[8.5px] font-bold leading-none transition-colors",
                      activePage === 1
                        ? "border-sky-400/60 bg-sky-500/20 text-sky-200 hover:bg-sky-500/30"
                        : "border-border/80 bg-background/70 text-muted-foreground hover:border-foreground/30 hover:text-foreground",
                      blockPage.revision > 0 && "animate-page-pill-flash"
                    )}
                    title={`Lanes ${laneNum}–${laneNum + 3}: Page ${activePage + 1} (Slots #${pagePadStart}–#${pagePadEnd}) — click to switch to Page ${activePage === 0 ? 2 : 1}`}
                  >
                    P{activePage + 1}
                  </button>
                )}

                {offPageActive && offPageAccent && (
                  <button
                    type="button"
                    onClick={() => onSetBlockPage(blockIdx, offPageActive.page)}
                    className={cn(
                      "inline-flex shrink-0 cursor-pointer items-center gap-0.5 rounded border px-1 py-[1px] font-mono text-[8.5px] font-bold leading-none transition-opacity hover:opacity-100",
                      offPageActive.kind === "queued" && "animate-pulse"
                    )}
                    style={{
                      color: offPageAccent,
                      borderColor: `color-mix(in srgb, ${offPageAccent} 55%, transparent)`,
                      backgroundColor: `color-mix(in srgb, ${offPageAccent} 16%, transparent)`,
                    }}
                    title={`Slot #${getBlockSlotNumber(laneIdx, offPageActive.slot.slot_order)}${offPageActive.slot.label ? ` (${stripTrailingBarTag(offPageActive.slot.label)})` : ""} is ${offPageActive.kind} on Page ${offPageActive.page + 1} — click to view`}
                  >
                    <span>{offPageActive.kind === "playing" ? "▶" : "◷"}</span>
                    <span>#{getBlockSlotNumber(laneIdx, offPageActive.slot.slot_order)}</span>
                  </button>
                )}

                {lane.muted && (
                  <span className="rounded bg-destructive/20 px-1 py-[1px] font-mono text-[8.5px] font-bold leading-none text-destructive ring-1 ring-destructive/40">
                    M
                  </span>
                )}
              </div>

              <Button
                size="icon-xs"
                variant="ghost"
                className={cn(
                  "size-5 shrink-0 transition-colors",
                  lane.exiting_slot != null
                    ? "text-orange-400 hover:bg-destructive/20 hover:text-destructive"
                    : playingSlot || queuedSlot
                      ? "text-foreground/85 hover:bg-destructive/20 hover:text-destructive"
                      : "text-muted-foreground/55 hover:text-foreground"
                )}
                onClick={(e) => api.stopLane(laneIdx, e.shiftKey)}
                aria-label={`Stop Lane ${laneNum}`}
                title={`Stop Lane ${laneNum} (Click: play to end · Shift+Click: stop now)`}
              >
                <Square className="size-2 fill-current" />
              </Button>
            </div>

            {/* Channel Strip Bay: Single-Row Control Matrix (Color FX + Volume | Compact Mute/Cue/Clear & Beat FX A/B/C) */}
            <div
              className={cn(
                "flex items-center justify-between gap-1.5 px-1.5 @[200px]:gap-2 @[200px]:px-2",
                isShortRow ? "py-1" : "py-1.5"
              )}
            >
              {/* Left Cluster: Color FX & Metered Volume Knobs */}
              <div className="flex shrink-0 items-start gap-1 @[200px]:gap-1.5 @[248px]:gap-2">
                <div
                  className={cn("flex flex-col items-center", isShortRow ? "gap-0.5" : "gap-[2px]")}
                  style={
                    colFxKind !== "filter"
                      ? ({ "--audio-accent": colFxMeta.accent } as React.CSSProperties)
                      : undefined
                  }
                >
                  <Knob
                    aria-label={`Lane ${laneNum} ${colFxMeta.label}`}
                    size="xs"
                    className={isShortRow ? "size-7" : "size-7 @[190px]:size-8"}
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

                <div
                  className={cn("flex flex-col items-center", isShortRow ? "gap-0.5" : "gap-[2px]")}
                >
                  <VolumeKnob
                    aria-label={`Lane ${laneNum} Volume`}
                    size="xs"
                    className={isShortRow ? "size-7" : "size-7 @[190px]:size-8"}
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
                  <span className="audio-print py-[1px]">VOL</span>
                </div>
              </div>

              {/* Right Matrix: Compact Utility Row (Mute · Cue · Clear) + Beat FX Assign Row (A · B · C) */}
              <div
                className={cn(
                  "flex shrink-0 flex-col items-end justify-center",
                  isShortRow ? "gap-[3px]" : "gap-1"
                )}
              >
                <div className="flex items-center gap-1">
                  <button
                    type="button"
                    onClick={() => api.setLaneMute(laneIdx, !lane.muted)}
                    aria-label={`Mute Lane ${laneNum}`}
                    aria-pressed={lane.muted}
                    title={
                      lane.muted ? `Unmute Lane ${laneNum}` : `Mute / Punch-in Lane ${laneNum}`
                    }
                    className={cn(
                      "inline-flex w-6 shrink-0 cursor-pointer items-center justify-center rounded border transition-all outline-none focus-visible:ring-1 focus-visible:ring-ring",
                      isShortRow ? "h-[18px]" : "h-[20px] @[190px]:h-[22px]",
                      lane.muted
                        ? "border-destructive/80 bg-destructive text-destructive-foreground shadow-[0_0_8px_-2px_var(--destructive)]"
                        : "border-white/[0.14] bg-white/[0.05] text-foreground/80 hover:border-white/25 hover:bg-white/[0.10] hover:text-foreground"
                    )}
                  >
                    {lane.muted ? (
                      <LaneMutedIcon className={isShortRow ? "size-2.5" : "size-3"} />
                    ) : (
                      <LaneVolumeIcon className={isShortRow ? "size-2.5" : "size-3"} />
                    )}
                  </button>

                  <button
                    type="button"
                    onClick={() => api.setLaneCue(laneIdx, !lane.cue)}
                    aria-label={`Cue Lane ${laneNum}`}
                    aria-pressed={lane.cue}
                    title={
                      lane.cue
                        ? `Disable Cue on Lane ${laneNum}`
                        : `Lane ${laneNum} Headphone Cue`
                    }
                    className={cn(
                      "inline-flex w-6 shrink-0 cursor-pointer items-center justify-center rounded border transition-all outline-none focus-visible:ring-1 focus-visible:ring-ring",
                      isShortRow ? "h-[18px]" : "h-[20px] @[190px]:h-[22px]",
                      lane.cue
                        ? "border-primary/80 bg-primary text-primary-foreground shadow-[0_0_8px_-2px_var(--primary)]"
                        : "border-white/[0.14] bg-white/[0.05] text-foreground/80 hover:border-white/25 hover:bg-white/[0.10] hover:text-foreground"
                    )}
                  >
                    <LaneCueIcon className={isShortRow ? "size-2.5" : "size-3"} />
                  </button>

                  <DropdownMenu>
                    <DropdownMenuTrigger
                      disabled={totalBankLoadedCount === 0}
                      aria-label={`Clear slots in Lane ${laneNum}`}
                      title={
                        laneLoadedCount > 0
                          ? `Clear slots in Lane ${laneNum} (${laneLoadedCount} loaded)`
                          : totalBankLoadedCount > 0
                            ? `Lane ${laneNum} is empty — click to clear all lanes`
                            : "No loaded slots to clear"
                      }
                      className={cn(
                        "inline-flex w-6 shrink-0 cursor-pointer items-center justify-center rounded border transition-all outline-none focus-visible:ring-1 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-35",
                        isShortRow ? "h-[18px]" : "h-[20px] @[190px]:h-[22px]",
                        laneLoadedCount > 0
                          ? "border-white/[0.14] bg-white/[0.05] text-foreground/80 hover:border-destructive/50 hover:bg-destructive/15 hover:text-destructive data-popup-open:border-destructive/60 data-popup-open:bg-destructive/20 data-popup-open:text-destructive"
                          : "border-white/[0.10] bg-white/[0.03] text-muted-foreground/75 hover:border-destructive/40 hover:bg-destructive/10 hover:text-destructive data-popup-open:border-destructive/50 data-popup-open:bg-destructive/15 data-popup-open:text-destructive"
                      )}
                    >
                      <LaneTrashIcon className={isShortRow ? "size-2.5" : "size-3"} />
                    </DropdownMenuTrigger>
                    <DropdownMenuContent align="end" sideOffset={4} className="w-52">
                      <DropdownMenuGroup>
                        <DropdownMenuLabel className="font-mono text-[10px] tracking-wider text-muted-foreground uppercase">
                          Clear Slots · Lane {laneNum}
                        </DropdownMenuLabel>
                        <DropdownMenuItem
                          variant="destructive"
                          disabled={laneLoadedCount === 0}
                          onClick={() => {
                            void api
                              .clearLane(laneIdx)
                              .then((count) => {
                                if (count > 0) {
                                  onNotify(
                                    `Cleared ${count} ${count === 1 ? "slot" : "slots"} from Lane ${laneNum}`
                                  );
                                }
                              })
                              .catch((err) => onNotify(`Failed to clear lane: ${String(err)}`));
                          }}
                          className="flex items-center gap-2 py-1.5 text-xs"
                        >
                          <Trash2 className="size-3.5 shrink-0" />
                          <div className="min-w-0 flex-1">
                            <div className="font-semibold">Clear Lane {laneNum}</div>
                            <div className="font-mono text-[10px] opacity-75">
                              {laneLoadedCount === 0
                                ? "No loaded slots"
                                : hasBothPagesLoaded
                                  ? `${laneLoadedCount} slots (P1: ${p1LoadedCount} · P2: ${p2LoadedCount})`
                                  : `${laneLoadedCount} ${laneLoadedCount === 1 ? "slot" : "slots"}`}
                            </div>
                          </div>
                        </DropdownMenuItem>

                        {hasBothPagesLoaded && visiblePageLoadedCount > 0 && (
                          <DropdownMenuItem
                            variant="destructive"
                            onClick={() => {
                              void api
                                .clearLane(laneIdx, activePage)
                                .then((count) => {
                                  if (count > 0) {
                                    onNotify(
                                      `Cleared ${count} ${count === 1 ? "slot" : "slots"} from Lane ${laneNum} · Page ${activePage + 1}`
                                    );
                                  }
                                })
                                .catch((err) => onNotify(`Failed to clear page: ${String(err)}`));
                            }}
                            className="flex items-center gap-2 py-1.5 text-xs"
                          >
                            <Trash2 className="size-3.5 shrink-0 opacity-80" />
                            <div className="min-w-0 flex-1">
                              <div className="font-semibold">Clear Page {activePage + 1} Only</div>
                              <div className="font-mono text-[10px] opacity-75">
                                Slots #{pagePadStart}–#{pagePadEnd} (
                                {visiblePageLoadedCount}{" "}
                                {visiblePageLoadedCount === 1 ? "slot" : "slots"})
                              </div>
                            </div>
                          </DropdownMenuItem>
                        )}
                      </DropdownMenuGroup>

                      <DropdownMenuSeparator />

                      <DropdownMenuGroup>
                        <DropdownMenuItem
                          variant="destructive"
                          disabled={totalBankLoadedCount === 0}
                          onClick={() => {
                            void api
                              .clearAllLanes()
                              .then((count) => {
                                if (count > 0) {
                                  onNotify(
                                    `Cleared all ${count} ${count === 1 ? "slot" : "slots"} from Sample Bank`
                                  );
                                }
                              })
                              .catch((err) =>
                                onNotify(`Failed to clear all lanes: ${String(err)}`)
                              );
                          }}
                          className="flex items-center gap-2 py-1.5 text-xs"
                        >
                          <Trash2 className="size-3.5 shrink-0" />
                          <div className="min-w-0 flex-1">
                            <div className="font-semibold">Clear All Lanes</div>
                            <div className="font-mono text-[10px] opacity-75">
                              {totalBankLoadedCount}{" "}
                              {totalBankLoadedCount === 1 ? "slot" : "slots"} across bank
                            </div>
                          </div>
                        </DropdownMenuItem>
                      </DropdownMenuGroup>
                    </DropdownMenuContent>
                  </DropdownMenu>
                </div>

                {activeFxUnits.length > 0 && (
                  <div className="flex items-center gap-1">
                    <span className="audio-print hidden shrink-0 text-[9px] text-muted-foreground/80 @[210px]:inline">
                      FX
                    </span>
                    <div className="flex items-center gap-1">
                      {activeFxUnits.map((unit) => {
                        const style = FX_UNIT_STYLES[unit.unit] ?? FX_UNIT_STYLES[0];
                        const meta = BEAT_FX_META[unit.kind] ?? BEAT_FX_META.dub_delay;
                        const bit = 1 << laneIdx;
                        const isMaster = unit.master;
                        const isRouted = !isMaster && (unit.lane_mask & bit) !== 0;
                        const isLive = isRouted && unit.enabled;

                        const handleToggle = (e: React.MouseEvent<HTMLButtonElement>) => {
                          if (e.shiftKey) {
                            api.setFxUnitRouting(unit.unit, bit, false);
                            return;
                          }
                          const baseMask = isMaster ? 0 : unit.lane_mask;
                          api.setFxUnitRouting(unit.unit, baseMask ^ bit, false);
                        };

                        const title = isMaster
                          ? `${style.label} (${meta.label}) — Master Bus (all lanes) · Click to switch to per-lane routing on Lane ${laneNum}`
                          : isLive
                            ? `${style.label} (${meta.label}) — ACTIVE on Lane ${laneNum} · Click to remove, Shift+Click to solo`
                            : isRouted
                              ? `${style.label} (${meta.label}) — Assigned to Lane ${laneNum} (FX off) · Click to remove, Shift+Click to solo`
                              : `${style.label} (${meta.label}) — Click to assign to Lane ${laneNum} · Shift+Click to solo`;

                        return (
                          <button
                            key={unit.unit}
                            type="button"
                            onClick={handleToggle}
                            aria-label={`Route ${style.label} (${meta.label}) to Lane ${laneNum}`}
                            aria-pressed={isRouted}
                            title={title}
                            className={cn(
                              "inline-flex w-6 shrink-0 cursor-pointer items-center justify-center rounded border font-sans text-[10px] font-semibold leading-none transition-all outline-none focus-visible:ring-1 focus-visible:ring-ring",
                              isShortRow ? "h-[18px]" : "h-[20px] @[190px]:h-[22px]",
                              isMaster
                                ? unit.enabled
                                  ? style.laneMasterActive
                                  : style.laneMasterIdle
                                : isLive
                                  ? style.laneActive
                                  : isRouted
                                    ? style.laneAssigned
                                    : "border-white/[0.14] bg-white/[0.05] text-foreground/80 hover:border-white/25 hover:bg-white/[0.10] hover:text-foreground"
                            )}
                          >
                            {style.short}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                )}
              </div>
            </div>
          </div>

          {/* Active Page: 4 Sample Pads per lane (4-lane block Page 1: #1–#16, Page 2: #17–#32) */}
          <div
            data-slot-viewport="true"
            className={cn(
              "relative -m-1 flex min-h-0 flex-1 flex-col overflow-hidden transition-opacity",
              lane.muted && "opacity-55"
            )}
          >
            <div
              key={`p${activePage}-r${blockPage.revision}`}
              className={cn(
                "grid min-h-0 flex-1 content-start overflow-y-auto p-1 [scrollbar-width:thin]",
                isShortRow
                  ? "grid-rows-[repeat(4,minmax(78px,96px))] gap-1.5"
                  : "grid-rows-[repeat(4,minmax(122px,158px))] gap-2",
                blockPage.revision > 0 &&
                  (blockPage.direction === "down"
                    ? "animate-slot-page-in-down"
                    : "animate-slot-page-in-up")
              )}
            >
              {visibleSlots.map((slot) => {
                const isEmpty = slot.state === "empty";
                const slotNum = getBlockSlotNumber(laneIdx, slot.slot_order);
                const primaryStem: StemType = normalizeStemType(slot.stem_type ?? "drums");
                const sampleAccent = resolveSampleAccentColor(primaryStem, slot.color);
                const lengthInfo = isEmpty
                  ? null
                  : formatLoopLength(slot.beat_count, slot.bar_count);
                const displayLabel = slot.label ? stripTrailingBarTag(slot.label) : "";
                const trackTitle = slot.track_title?.trim() ?? "";
                const primaryTitle = trackTitle || displayLabel;
                const secondaryLabel = trackTitle && displayLabel ? displayLabel : null;
                const slotActiveStems = isEmpty
                  ? []
                  : canonicalizeActiveStems(primaryStem, slot.active_stems);
                const slotAvailableStems = isEmpty
                  ? []
                  : slot.available_stems && slot.available_stems.length > 0
                    ? STEM_TYPES.filter(
                        (st) =>
                          slot.available_stems!.some((a) => normalizeStemType(a) === st) ||
                          slotActiveStems.includes(st)
                      )
                    : slotActiveStems;
                const isOneShot = !isEmpty && slot.play_mode === "one_shot";
                const isKeySyncOff = !isEmpty && slot.key_sync === false;
                const stopFxKind: StopFxKind = (!isEmpty && slot.stop_fx) || "none";
                const stopFxMeta = STOP_FX_META[stopFxKind];
                const introBeats = !isEmpty ? Math.max(0, slot.intro_beats ?? 0) : 0;
                const outroBeats = !isEmpty ? Math.max(0, slot.outro_beats ?? 0) : 0;
                const isExiting =
                  !isEmpty &&
                  slot.state === "playing" &&
                  lane.exiting_slot === slot.slot_order;
                const isTailing =
                  !isEmpty &&
                  slot.state !== "playing" &&
                  lane.tailing_slot === slot.slot_order;
                const appliedSemitones = !isEmpty ? slot.applied_semitones : 0;
                const effectiveKey =
                  slot.camelot_key && appliedSemitones !== 0
                    ? transposeCamelotKey(slot.camelot_key, appliedSemitones) ?? slot.camelot_key
                    : slot.camelot_key;
                const hasFreeBounds =
                  typeof slot.start_sec === "number" &&
                  Number.isFinite(slot.start_sec) &&
                  typeof slot.end_sec === "number" &&
                  Number.isFinite(slot.end_sec) &&
                  slot.end_sec > slot.start_sec;
                const tempoWarp = isEmpty
                  ? null
                  : computeSlotTempoWarp(
                      slot.bpm,
                      masterBpm,
                      slot.warp_enabled !== false
                    );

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
                const isBrowseFocused =
                  !isDragTarget &&
                  browseSlot !== null &&
                  browseSlot.lane === laneIdx &&
                  browseSlot.slot === slot.slot_order;
                const rowInPage = slot.slot_order % SLOTS_PER_PAGE;
                const padKey = padCoordKey(laneIdx, rowInPage);
                const keyBinding = sampleKeyMap?.byPad.get(padKey) ?? null;
                const isKeyPressed = Boolean(pressedPads?.has(padKey));
                const isLearningKey =
                  learningPad !== null &&
                  learningPad.lane === laneIdx &&
                  learningPad.rowInPage === rowInPage;
                const showKeycap = Boolean(
                  isLearningKey || (keyboardEnabled && showKeyBadges && keyBinding)
                );

                return (
                  <div
                    key={slot.slot_order}
                    role="button"
                    tabIndex={0}
                    data-drop-lane={laneIdx}
                    data-drop-slot={slot.slot_order}
                    onDragOver={(e) => e.preventDefault()}
                    onDrop={(e) => handleDropOnSlot(e, laneIdx, slot.slot_order)}
                    onPointerDown={(e) => {
                      if (isEmpty || !onSlotPointerDown) return;
                      if (e.button !== 0) return;
                      if ((e.target as HTMLElement).closest("button, [data-slot-control='true']"))
                        return;
                      onSlotPointerDown(laneIdx, slot, e);
                    }}
                    onClick={(e) => {
                      if ((e.target as HTMLElement).closest("[data-slot-control='true']")) return;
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
                      if (isEmpty && !onStartKeyLearn) return;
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
                      if ((e.target as HTMLElement).closest("[data-slot-control='true']")) return;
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
                      "group/slot relative flex min-h-0 cursor-pointer flex-col border select-none outline-none transition-[background,border-color,box-shadow,transform] duration-150 focus-visible:ring-1 focus-visible:ring-ring",
                      !isEmpty && "@container overflow-hidden active:translate-y-[0.5px]",
                      isShortRow
                        ? "gap-1 rounded-lg px-1.5 py-1"
                        : "gap-2 rounded-[12px] px-2.5 py-2.5",
                      isEmpty &&
                        "items-center justify-center border-dashed border-white/[0.07] bg-black/15 hover:border-primary/45 hover:bg-primary/[0.05]",
                      slot.state === "loaded" &&
                        !slot.color &&
                        "border-white/[0.13] bg-[linear-gradient(180deg,#242c3e_0%,#181e2c_100%)] shadow-[inset_0_1px_0_rgba(255,255,255,0.14),0_1px_2px_rgba(0,0,0,0.55),0_6px_14px_-4px_rgba(0,0,0,0.68)] hover:border-white/[0.22] hover:bg-[linear-gradient(180deg,#2a3347_0%,#1d2434_100%)] hover:shadow-[inset_0_1px_0_rgba(255,255,255,0.18),0_2px_4px_rgba(0,0,0,0.6),0_8px_18px_-4px_rgba(0,0,0,0.75)]",
                      slot.state === "queued" &&
                        "animate-pad-queued border-[color:var(--slot-color)]",
                      isDragSource && "scale-[0.98] border-dashed opacity-40",
                      isMoveTarget &&
                        "!opacity-100 border-solid border-sky-400 bg-sky-500/15 ring-2 ring-sky-400/70",
                      isSwapTarget &&
                        "!opacity-100 border-solid border-amber-400 bg-amber-500/15 ring-2 ring-amber-400/70",
                      (isBrowseFocused || isLearningKey) &&
                        "z-10 !border-solid !border-sky-400 ring-2 ring-sky-400/80 shadow-[0_0_20px_-3px_rgba(56,189,248,0.65)]",
                      (isBrowseFocused || isLearningKey) && isEmpty && "bg-sky-500/15",
                      isKeyPressed && !isEmpty && "translate-y-[1px] brightness-115 ring-1 ring-white/55"
                    )}
                    style={
                      !isEmpty
                        ? ({
                            "--slot-color": sampleAccent.color,
                            "--slot-bg": sampleAccent.bg,
                              ...(isExiting && !isDragTarget
                                ? {
                                    backgroundImage: `linear-gradient(180deg, color-mix(in srgb, #fb923c 28%, #1f283b) 0%, color-mix(in srgb, #fb923c 16%, #151b29) 100%)`,
                                    borderColor: `color-mix(in srgb, #fb923c 78%, rgba(255, 255, 255, 0.2))`,
                                    boxShadow: `inset 0 1px 0 color-mix(in srgb, #fb923c 38%, rgba(255, 255, 255, 0.16)), 0 0 20px -4px rgba(251, 146, 60, 0.65), 0 1px 2px rgba(0, 0, 0, 0.55), 0 6px 14px -4px rgba(0, 0, 0, 0.7)`,
                                  }
                                : slot.state === "playing" && !isDragTarget
                                ? {
                                    backgroundImage: `linear-gradient(180deg, color-mix(in srgb, ${sampleAccent.color} 26%, #1f283b) 0%, color-mix(in srgb, ${sampleAccent.color} 16%, #151b29) 100%)`,
                                    borderColor: `color-mix(in srgb, ${sampleAccent.color} 58%, rgba(255, 255, 255, 0.18))`,
                                    boxShadow: `inset 0 1px 0 color-mix(in srgb, ${sampleAccent.color} 35%, rgba(255, 255, 255, 0.16)), 0 0 18px -5px color-mix(in srgb, ${sampleAccent.color} 55%, transparent), 0 1px 2px rgba(0, 0, 0, 0.55), 0 6px 14px -4px rgba(0, 0, 0, 0.7)`,
                                  }
                                : isTailing && !isDragTarget
                                  ? {
                                      backgroundImage: `linear-gradient(180deg, color-mix(in srgb, ${stopFxMeta.accent} 20%, #1f283b) 0%, color-mix(in srgb, ${stopFxMeta.accent} 10%, #151b29) 100%)`,
                                      borderColor: `color-mix(in srgb, ${stopFxMeta.accent} 62%, rgba(255, 255, 255, 0.18))`,
                                      boxShadow: `inset 0 1px 0 color-mix(in srgb, ${stopFxMeta.accent} 28%, rgba(255, 255, 255, 0.14)), 0 0 16px -4px color-mix(in srgb, ${stopFxMeta.accent} 55%, transparent), 0 1px 2px rgba(0, 0, 0, 0.55), 0 6px 14px -4px rgba(0, 0, 0, 0.7)`,
                                    }
                                  : slot.state === "loaded" && slot.color && !isDragTarget
                                    ? {
                                        backgroundImage: `linear-gradient(180deg, color-mix(in srgb, ${sampleAccent.color} 12%, #242c3e) 0%, color-mix(in srgb, ${sampleAccent.color} 7%, #181e2c) 100%)`,
                                        borderColor: `color-mix(in srgb, ${sampleAccent.color} 40%, rgba(255, 255, 255, 0.13))`,
                                        boxShadow:
                                          "inset 0 1px 0 rgba(255, 255, 255, 0.14), 0 1px 2px rgba(0, 0, 0, 0.55), 0 6px 14px -4px rgba(0, 0, 0, 0.68)",
                                      }
                                    : {}),
                          } as React.CSSProperties & Record<string, string>)
                        : undefined
                    }
                    title={
                      !isEmpty && primaryTitle && lengthInfo
                        ? `${primaryTitle}${secondaryLabel ? ` — ${secondaryLabel}` : ""}\nStems: ${formatActiveStemsShort(slotActiveStems)} · Mode: ${isOneShot ? "One-Shot" : `Loop (${lengthInfo.full})`}${
                            tempoWarp
                              ? `\nBPM: ${tempoWarp.nativeBpm.toFixed(1)} BPM${
                                  tempoWarp.isWarped
                                    ? ` → ${tempoWarp.effectiveMasterBpm.toFixed(1)} BPM (${tempoWarp.octaveScale === 0.5 ? "½× " : tempoWarp.octaveScale === 2 ? "2× " : ""}${tempoWarp.formattedDelta} pitch)`
                                    : " (Warp OFF)"
                                }`
                              : ""
                          }${
                            slot.camelot_key
                              ? ` · Key: ${slot.camelot_key}${
                                  appliedSemitones !== 0 && effectiveKey
                                    ? ` → ${effectiveKey} (${formatSignedSemitones(appliedSemitones)}st)`
                                    : isKeySyncOff
                                      ? " (Own Key · Sync OFF)"
                                      : ""
                                }`
                              : ""
                          }${
                            introBeats > 1e-4 || outroBeats > 1e-4
                              ? ` · ${[
                                  introBeats > 1e-4
                                    ? `Intro ${formatBeatSpanCompact(introBeats)}`
                                    : null,
                                  outroBeats > 1e-4
                                    ? `Outro ${formatBeatSpanCompact(outroBeats)}`
                                    : null,
                                ]
                                  .filter(Boolean)
                                  .join(" / ")}`
                              : ""
                          }${
                            stopFxKind !== "none"
                              ? ` · Stop FX: ${stopFxMeta.label}${stopFxMeta.showsBeats ? ` (${slot.stop_fx_beats ?? stopFxMeta.defaultBeats}b)` : ""}`
                              : ""
                          }\n${
                            isExiting
                              ? outroBeats > 1e-4
                                ? "Finishing loop → Outro · Click: keep looping · Shift+Click: stop now"
                                : "Playing to end · Click: keep looping · Shift+Click: stop now"
                              : isOneShot
                                ? "Left-click: trigger/restart · Shift+Click: stop now"
                                : slot.state === "playing"
                                  ? "Left-click: play to end · Shift+Click: stop now"
                                  : "Left-click: play · Shift+Click: play now"
                          } · Drag: move/swap · Right-click: Edit${
                            keyboardEnabled && keyBinding
                              ? `\nKeyboard: [${keyBinding.label}] trigger/toggle · [Shift+${keyBinding.label}] instant`
                              : ""
                          }`
                        : `Click to pick a sample for Lane ${laneNum} · Slot #${slotNum} (Page ${activePage + 1})${
                            keyboardEnabled && keyBinding ? ` · Key [${keyBinding.label}]` : ""
                          }`
                    }
                  >
                    {isEmpty ? (
                      <>
                        {showKeycap && (
                          <kbd
                            className={cn(
                              "pointer-events-none absolute inline-flex items-center justify-center rounded-[4px] border font-mono font-bold leading-none select-none transition-colors",
                              isShortRow
                                ? "top-1 left-1 min-w-[15px] px-1 py-[1.5px] text-[8.5px]"
                                : "top-1.5 left-1.5 min-w-[18px] px-1.5 py-[2px] text-[9.5px]",
                              isLearningKey
                                ? "animate-pulse border-sky-400 bg-sky-500/25 text-sky-200"
                                : "border-white/[0.1] bg-white/[0.04] text-muted-foreground/55 group-hover/slot:border-white/20 group-hover/slot:text-muted-foreground"
                            )}
                          >
                            {isLearningKey ? "KEY?" : keyBinding?.label}
                          </kbd>
                        )}
                        <div
                          className={cn(
                            "flex items-center gap-1 font-mono transition-colors",
                            isShortRow ? "text-[10px]" : "text-xs",
                            isDragTarget || isBrowseFocused || isLearningKey
                              ? "font-semibold text-sky-300"
                              : "text-muted-foreground/50 group-hover/slot:text-primary"
                          )}
                        >
                          {isDragTarget ? (
                            <span>Drop · #{slotNum}</span>
                          ) : isLearningKey ? (
                            <span>Press key…</span>
                          ) : isBrowseFocused ? (
                            <span>Push · #{slotNum}</span>
                          ) : (
                            <>
                              <Plus
                                className={cn(
                                  "text-muted-foreground/35 transition-colors group-hover/slot:text-primary",
                                  isShortRow ? "size-3" : "size-3.5"
                                )}
                              />
                              <span>#{slotNum}</span>
                            </>
                          )}
                        </div>
                      </>
                    ) : (
                      <>
                        {isBrowseFocused && (
                          <span className="pointer-events-none absolute right-1.5 bottom-1.5 z-10 rounded bg-sky-400 px-1.5 py-0.5 font-mono text-[8.5px] font-extrabold tracking-wider uppercase text-slate-950 shadow-md">
                            F1 · Push
                          </span>
                        )}
                        {isSwapTarget && (
                          <span className="pointer-events-none absolute right-1.5 bottom-1.5 z-10 rounded bg-amber-400 px-1.5 py-0.5 font-mono text-[8.5px] font-extrabold tracking-wider text-slate-950 shadow-sm">
                            SWAP
                          </span>
                        )}
                        {/* Row 1: Cover Art / Stem Glyph, Sharp Titles & Beat-LED Pill */}
                        {isShortRow ? (
                          <div className="flex shrink-0 items-center gap-1.5">
                            <SlotCoverArt
                              artworkKey={
                                slot.track_id ? trackArtworkById?.get(slot.track_id) : null
                              }
                              title={primaryTitle}
                              stem={primaryStem}
                              accentColor={sampleAccent.color}
                              compact={true}
                            />
                            <div className="min-w-0 flex-1 truncate text-[11px] font-bold leading-tight tracking-[-0.01em] text-[#f8fafc]">
                              {primaryTitle}
                            </div>
                            {isOneShot ? (
                              <SlotOneShotPill
                                playing={slot.state === "playing"}
                                queued={slot.state === "queued"}
                                quantized={Boolean(slot.quantize_oneshot)}
                                color={sampleAccent.color}
                                compact={true}
                              />
                            ) : (
                              lengthInfo && (
                                <SlotBeatCountdown
                                  laneIdx={laneIdx}
                                  totalBeats={lengthInfo.beats}
                                  barsLabel={`${lengthInfo.bars}b`}
                                  playing={slot.state === "playing"}
                                  queued={slot.state === "queued"}
                                  color={sampleAccent.color}
                                  compact={true}
                                />
                              )
                            )}
                          </div>
                        ) : (
                          <div className="flex shrink-0 items-center gap-2">
                            <SlotCoverArt
                              artworkKey={
                                slot.track_id ? trackArtworkById?.get(slot.track_id) : null
                              }
                              title={primaryTitle}
                              stem={primaryStem}
                              accentColor={sampleAccent.color}
                              compact={false}
                            />
                            <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                              <div className="truncate text-[13.5px] font-bold leading-[1.15] tracking-[-0.01em] text-[#f8fafc]">
                                {primaryTitle}
                              </div>
                              {secondaryLabel && (
                                <div className="truncate text-[11px] font-normal leading-[1.2] text-[#93a1b8]">
                                  {secondaryLabel}
                                </div>
                              )}
                            </div>
                            {isOneShot ? (
                              <SlotOneShotPill
                                playing={slot.state === "playing"}
                                queued={slot.state === "queued"}
                                quantized={Boolean(slot.quantize_oneshot)}
                                color={sampleAccent.color}
                                compact={false}
                              />
                            ) : (
                              lengthInfo && (
                                <SlotBeatCountdown
                                  laneIdx={laneIdx}
                                  totalBeats={lengthInfo.beats}
                                  barsLabel={`${lengthInfo.bars}b`}
                                  playing={slot.state === "playing"}
                                  queued={slot.state === "queued"}
                                  color={sampleAccent.color}
                                  compact={false}
                                />
                              )
                            )}
                          </div>
                        )}

                        {/* Crisp Full-Width Horizontal Divider */}
                        <div className="h-px w-full shrink-0 bg-white/[0.09]" />

                        {/* Row 2: Soft Stem Chip / Interactive Stem Lane Toggles (Left) + Sharp BPM, Delta & Key Dropdown (Right) */}
                        <div className="flex shrink-0 items-center justify-between gap-1 font-mono leading-none">
                          <div className="flex min-w-0 items-center gap-1 overflow-hidden">
                            {slotAvailableStems.length > 1 ? (
                              <div
                                data-slot-control="true"
                                className="inline-flex shrink-0 items-center gap-[3px]"
                                onPointerDown={(e) => e.stopPropagation()}
                                onClick={(e) => e.stopPropagation()}
                              >
                                {slotAvailableStems.map((stem) => {
                                  const meta = STEM_META[stem];
                                  const isOn = slotActiveStems.includes(stem);
                                  return (
                                    <button
                                      key={stem}
                                      type="button"
                                      data-slot-control="true"
                                      aria-pressed={isOn}
                                      aria-label={`${isOn ? "Mute" : "Enable"} ${meta.label} stem`}
                                      title={`${isOn ? "Turn OFF" : "Turn ON"} ${meta.label} stem (Option-click to solo)`}
                                      onClick={(e) => {
                                        e.stopPropagation();
                                        let next: StemType[];
                                        if (e.altKey) {
                                          next = [stem];
                                        } else if (isOn) {
                                          if (slotActiveStems.length <= 1) {
                                            onNotify("Keep at least one stem lane active");
                                            return;
                                          }
                                          next = slotActiveStems.filter((s) => s !== stem);
                                        } else {
                                          next = canonicalizeActiveStems(primaryStem, [
                                            ...slotActiveStems,
                                            stem,
                                          ]);
                                        }
                                        void api
                                          .setSlotActiveStems(laneIdx, slot.slot_order, next)
                                          .catch((err) =>
                                            onNotify(`Stem toggle failed: ${String(err)}`)
                                          );
                                      }}
                                      className={cn(
                                        "inline-flex cursor-pointer items-center justify-center rounded border font-mono font-bold leading-none transition-all",
                                        isShortRow
                                          ? "min-w-[16px] px-[4px] py-[2px] text-[9.5px]"
                                          : "min-w-[20px] px-[5px] py-[3px] text-[10.5px]",
                                        isOn
                                          ? "shadow-xs hover:brightness-115"
                                          : "border-white/[0.1] bg-white/[0.03] text-zinc-500 opacity-50 hover:border-white/25 hover:text-zinc-200 hover:opacity-85"
                                      )}
                                      style={
                                        isOn
                                          ? {
                                              backgroundColor: meta.bg,
                                              borderColor: meta.border,
                                              color: meta.color,
                                            }
                                          : undefined
                                      }
                                    >
                                      {meta.short[0]}
                                    </button>
                                  );
                                })}
                              </div>
                            ) : slotActiveStems.length === 1 ? (
                              (() => {
                                const stemMeta = STEM_META[slotActiveStems[0]];
                                return (
                                  <span
                                    className={cn(
                                      "inline-flex shrink-0 items-center rounded-[5px] border font-mono font-extrabold leading-none tracking-[0.06em] uppercase",
                                      isShortRow
                                        ? "px-1.5 py-[2px] text-[9px]"
                                        : "px-2 py-[3.5px] text-[10px]"
                                    )}
                                    style={{
                                      color: `color-mix(in srgb, ${stemMeta.color} 78%, #ffffff)`,
                                      backgroundColor: `color-mix(in srgb, ${stemMeta.color} 20%, rgba(10, 14, 24, 0.55))`,
                                      borderColor: `color-mix(in srgb, ${stemMeta.color} 28%, transparent)`,
                                    }}
                                  >
                                    {isShortRow ? (
                                      stemMeta.short
                                    ) : (
                                      <>
                                        <span className="hidden @[210px]:inline">
                                          {stemMeta.label}
                                        </span>
                                        <span className="@[210px]:hidden">{stemMeta.short}</span>
                                      </>
                                    )}
                                  </span>
                                );
                              })()
                            ) : (
                              <StemBadges stems={slotActiveStems} compact={isShortRow} />
                            )}
                          </div>

                          <div className="flex shrink-0 items-center gap-1 @[230px]:gap-1.5">
                            {tempoWarp && (
                              <SlotBpmBadgeDropdown
                                laneIdx={laneIdx}
                                slot={slot}
                                tempoWarp={tempoWarp}
                                masterBpm={masterBpm}
                                hasFreeBounds={hasFreeBounds}
                                isShortRow={isShortRow}
                              />
                            )}
                            {slot.camelot_key && (
                              <SlotKeyBadgeDropdown
                                laneIdx={laneIdx}
                                slot={slot}
                                nativeKey={slot.camelot_key}
                                masterCamelot={masterCamelot}
                                isShortRow={isShortRow}
                              />
                            )}
                          </div>
                        </div>

                        {/* Row 3: Recessed Waveform Well + Top-Right Exit / Stop FX Overlay */}
                        <div
                          className={cn(
                            "relative flex min-h-0 flex-1 shrink flex-col",
                            isShortRow ? "min-h-[18px]" : "min-h-[34px]"
                          )}
                        >
                          <SlotWaveform
                            peaks={slot.waveform_peaks}
                            stemPeaks={slot.stem_waveform_peaks}
                            activeStems={slotActiveStems}
                            laneIdx={laneIdx}
                            totalBeats={lengthInfo?.beats ?? Math.max(1, slot.bar_count) * 4}
                            introBeats={introBeats}
                            outroBeats={outroBeats}
                            effectiveBpm={masterBpm}
                            playing={slot.state === "playing"}
                            queued={slot.state === "queued"}
                            exiting={isExiting}
                            color={sampleAccent.color}
                            energyScore={slot.energy_score}
                            compact={isShortRow}
                            className={
                              isShortRow
                                ? "mt-0 h-auto min-h-[18px] flex-1 shrink rounded-[5px] border border-white/[0.08] bg-[rgba(7,10,17,0.88)] shadow-[inset_0_1px_3px_rgba(0,0,0,0.75)] ring-0"
                                : "mt-0 h-auto min-h-[34px] flex-1 shrink rounded-[7px] border border-white/[0.08] bg-[rgba(7,10,17,0.88)] shadow-[inset_0_2px_5px_rgba(0,0,0,0.75)] ring-0"
                            }
                          />
                          {showKeycap && (
                            <kbd
                              className={cn(
                                "pointer-events-none absolute left-1 z-10 inline-flex items-center justify-center rounded-[4px] border font-mono font-extrabold leading-none shadow-[0_1px_3px_rgba(0,0,0,0.75)] backdrop-blur-[2px] select-none transition-all",
                                isShortRow
                                  ? "top-1/2 min-w-[14px] -translate-y-1/2 px-1 py-[1.5px] text-[8px]"
                                  : "top-1 min-w-[18px] px-1.5 py-[2.5px] text-[9.5px]",
                                isLearningKey
                                  ? "animate-pulse border-sky-400 bg-sky-500/35 text-sky-100"
                                  : isKeyPressed
                                    ? "scale-110 border-white/85 bg-white text-slate-950"
                                    : slot.state === "playing"
                                      ? "bg-[#090e18]/88 text-white"
                                      : "border-white/20 bg-[#090e18]/82 text-zinc-200"
                              )}
                              style={
                                !isLearningKey && !isKeyPressed && slot.state === "playing"
                                  ? {
                                      borderColor: `color-mix(in srgb, ${sampleAccent.color} 72%, rgba(255, 255, 255, 0.25))`,
                                      color: `color-mix(in srgb, ${sampleAccent.color} 55%, #ffffff)`,
                                    }
                                  : undefined
                              }
                            >
                              {isLearningKey ? "KEY?" : keyBinding?.label}
                            </kbd>
                          )}
                          {(isExiting || stopFxKind !== "none") && (
                            <div
                              className={cn(
                                "pointer-events-none absolute right-1 z-10 flex items-center gap-1",
                                isShortRow ? "top-1/2 -translate-y-1/2" : "top-1"
                              )}
                            >
                              {isExiting && (
                                <span
                                  className={cn(
                                    "inline-flex shrink-0 animate-pulse items-center rounded-[4px] border border-orange-400/75 bg-orange-950/85 font-mono font-extrabold leading-none tracking-[0.05em] text-orange-200 uppercase shadow-[0_1px_4px_rgba(0,0,0,0.65)] backdrop-blur-[2px]",
                                    isShortRow
                                      ? "px-1 py-[1.5px] text-[7.5px]"
                                      : "px-1.5 py-[2.5px] text-[8.5px]"
                                  )}
                                  title={
                                    outroBeats > 1e-4
                                      ? "Finishing loop → Outro (click to keep looping · Shift+Click to stop now)"
                                      : "Playing to end of loop (click to keep looping · Shift+Click to stop now)"
                                  }
                                >
                                  {outroBeats > 1e-4 ? "OUTRO" : "END"}
                                </span>
                              )}
                              {stopFxKind !== "none" && (
                                <button
                                  type="button"
                                  data-slot-control="true"
                                  title={`Stop FX: ${stopFxMeta.label} — click to configure`}
                                  onPointerDown={(e) => e.stopPropagation()}
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    setEditingSlot({ laneIdx, slot });
                                  }}
                                  className={cn(
                                    "pointer-events-auto inline-flex shrink-0 cursor-pointer items-center rounded-[4px] border font-mono font-extrabold leading-none tracking-[0.05em] uppercase shadow-[0_1px_4px_rgba(0,0,0,0.65)] backdrop-blur-[2px] transition-all hover:brightness-125",
                                    isShortRow
                                      ? "px-1 py-[1.5px] text-[7.5px]"
                                      : "px-1.5 py-[2.5px] text-[8.5px]",
                                    isTailing && "animate-pulse"
                                  )}
                                  style={{
                                    color: isTailing
                                      ? "#ffffff"
                                      : `color-mix(in srgb, ${stopFxMeta.accent} 85%, #ffffff)`,
                                    backgroundColor: isTailing
                                      ? `color-mix(in srgb, ${stopFxMeta.accent} 48%, rgba(10, 14, 24, 0.88))`
                                      : `color-mix(in srgb, ${stopFxMeta.accent} 20%, rgba(10, 14, 24, 0.84))`,
                                    borderColor: isTailing
                                      ? stopFxMeta.accent
                                      : `color-mix(in srgb, ${stopFxMeta.accent} 48%, transparent)`,
                                  }}
                                >
                                  {stopFxMeta.short}
                                </button>
                              )}
                            </div>
                          )}
                        </div>
                      </>
                    )}
                  </div>
                );
              })}
            </div>
          </div>
        </div>
      );
    };

    const multiRowSplit = visibleLaneCount / 2;
    const multiRowGridClass =
      visibleLaneCount === 12
        ? "grid min-h-0 grid-cols-2 gap-1.5 sm:grid-cols-3 xl:grid-cols-6 xl:grid-rows-[minmax(0,1fr)]"
        : "grid min-h-0 grid-cols-2 gap-1.5 sm:grid-cols-4 xl:grid-cols-8 xl:grid-rows-[minmax(0,1fr)]";
    const singleRowGridClass =
      visibleLaneCount === 4
        ? "grid min-h-0 flex-1 grid-cols-2 gap-1.5 sm:grid-cols-4 sm:grid-rows-[minmax(0,1fr)]"
        : "grid min-h-0 flex-1 grid-cols-2 gap-1.5 sm:grid-cols-4 xl:grid-cols-8 xl:grid-rows-[minmax(0,1fr)]";

    return (
      <section
        ref={bankSectionRef}
        aria-label="Sample Bank"
        className="relative flex min-h-0 flex-1 flex-col"
      >
        {layout === "strip" ? (
          <div className="flex min-h-0 flex-1 items-start gap-1.5 overflow-x-auto pb-1 [scrollbar-width:thin]">
            {visibleLanes.map(renderLane)}
          </div>
        ) : layout === "multi-row" ? (
          <div className="grid min-h-0 flex-1 grid-cols-1 gap-2 lg:grid-rows-2">
            <div className={multiRowGridClass}>
              {visibleLanes.slice(0, multiRowSplit).map(renderLane)}
            </div>
            <div className={multiRowGridClass}>
              {visibleLanes.slice(multiRowSplit, visibleLaneCount).map(renderLane)}
            </div>
          </div>
        ) : (
          <div className={singleRowGridClass}>
            {visibleLanes.map(renderLane)}
          </div>
        )}

        {/* Right-click / … Floating Slot Context Menu */}
        {slotMenuState && (() => {
          const menuIsEmpty = slotMenuState.slot.state === "empty";
          const menuRowInPage = slotMenuState.slot.slot_order % SLOTS_PER_PAGE;
          const menuKeyBinding =
            sampleKeyMap?.byPad.get(padCoordKey(slotMenuState.laneIdx, menuRowInPage)) ?? null;
          return (
          <div
            role="menu"
            className="fixed z-50 min-w-[216px] rounded-lg border border-border bg-popover p-1 text-xs shadow-2xl"
            style={{
              left: Math.max(
                8,
                Math.min(
                  slotMenuState.x,
                  (typeof window !== "undefined" ? window.innerWidth : 1200) - 232
                )
              ),
              top: Math.max(
                8,
                Math.min(
                  slotMenuState.y,
                  (typeof window !== "undefined" ? window.innerHeight : 800) - (menuIsEmpty ? 120 : 280)
                )
              ),
            }}
            onPointerDown={(e) => e.stopPropagation()}
          >
            <div className="px-2 py-1 font-mono text-[10px] font-semibold text-muted-foreground">
              Lane {slotMenuState.laneIdx + 1} · Slot #
              {getBlockSlotNumber(slotMenuState.laneIdx, slotMenuState.slot.slot_order)}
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
              {menuIsEmpty ? (
                <>
                  <Plus className="size-3.5 text-sky-400" />
                  <span>Load Sample…</span>
                </>
              ) : (
                <>
                  <RefreshCw className="size-3.5 text-sky-400" />
                  <span>Replace Sample…</span>
                </>
              )}
            </button>
            {!menuIsEmpty && (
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
            )}
            {onOpenPrep && !menuIsEmpty && slotMenuState.slot.track_id && (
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
            {onStartKeyLearn && (
              <div className="flex items-center gap-1">
                <button
                  type="button"
                  className="flex min-w-0 flex-1 items-center gap-2 rounded-md px-2 py-1.5 text-left hover:bg-accent"
                  onClick={() => {
                    const { laneIdx } = slotMenuState;
                    setSlotMenuState(null);
                    onStartKeyLearn(laneIdx, menuRowInPage);
                  }}
                >
                  <Keyboard className="size-3.5 shrink-0 text-sky-400" />
                  <span className="truncate">
                    {menuKeyBinding ? "Change Key…" : "Assign Key…"}
                  </span>
                  {menuKeyBinding && (
                    <kbd className="ml-auto inline-flex min-w-[18px] items-center justify-center rounded border border-border bg-background/80 px-1 py-[1px] font-mono text-[10px] font-bold text-foreground">
                      {menuKeyBinding.label}
                    </kbd>
                  )}
                </button>
                {menuKeyBinding?.isCustom && onClearCustomKey && (
                  <button
                    type="button"
                    title="Reset pad key to default"
                    className="shrink-0 rounded-md px-1.5 py-1.5 font-mono text-[10px] text-muted-foreground hover:bg-accent hover:text-foreground"
                    onClick={() => {
                      const { laneIdx } = slotMenuState;
                      setSlotMenuState(null);
                      onClearCustomKey(laneIdx, menuRowInPage);
                    }}
                  >
                    <RotateCcw className="size-3" />
                  </button>
                )}
              </div>
            )}
            {slotMenuState.slot.loop_id && (
              <>
                <div className="my-1 h-px bg-border/70" />
                <div className="px-2 py-1.5">
                  <div className="mb-1.5 flex items-center justify-between">
                    <span className="font-mono text-[10px] font-semibold text-muted-foreground">
                      Color
                    </span>
                    {slotMenuState.slot.color && (
                      <button
                        type="button"
                        className="rounded px-1 py-0.5 font-mono text-[9.5px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
                        onClick={() => void handleSetSlotColor(slotMenuState.slot, null)}
                      >
                        Auto
                      </button>
                    )}
                  </div>
                  <div className="grid grid-cols-8 gap-1.5">
                    {TRACK_COLOR_PALETTE.map((c) => {
                      const isActive = slotMenuState.slot.color === c.id;
                      return (
                        <button
                          key={c.id}
                          type="button"
                          title={isActive ? `${c.label} (click to reset)` : c.label}
                          aria-label={`Set color to ${c.label}`}
                          aria-pressed={isActive}
                          onClick={() =>
                            void handleSetSlotColor(
                              slotMenuState.slot,
                              isActive ? null : c.id
                            )
                          }
                          className={cn(
                            "flex size-4.5 cursor-pointer items-center justify-center rounded-full transition-transform hover:scale-115 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring",
                            isActive && "ring-2 ring-white ring-offset-1 ring-offset-popover"
                          )}
                          style={{ backgroundColor: c.hex }}
                        >
                          {isActive && <Check className="size-2.5 stroke-[3] text-slate-950" />}
                        </button>
                      );
                    })}
                  </div>
                </div>
                <div className="my-1 h-px bg-border/70" />
                <div className="px-2 py-1.5">
                  <div className="mb-1.5 flex items-center justify-between">
                    <span className="font-mono text-[10px] font-semibold text-muted-foreground">
                      Stop FX
                    </span>
                    <span className="font-mono text-[9.5px] text-muted-foreground/80">
                      {STOP_FX_META[slotMenuState.slot.stop_fx ?? "none"].label}
                    </span>
                  </div>
                  <div className="grid grid-cols-3 gap-1">
                    {STOP_FX_LIST.map((kind) => {
                      const meta = STOP_FX_META[kind];
                      const isActive = (slotMenuState.slot.stop_fx ?? "none") === kind;
                      return (
                        <button
                          key={kind}
                          type="button"
                          title={meta.description}
                          onClick={() => {
                            const { laneIdx, slot } = slotMenuState;
                            const beats =
                              slot.stop_fx === kind
                                ? (slot.stop_fx_beats ?? meta.defaultBeats)
                                : meta.defaultBeats;
                            const decay =
                              slot.stop_fx === kind
                                ? (slot.stop_fx_decay ?? meta.defaultDecay)
                                : meta.defaultDecay;
                            api.setSlotStopFx(laneIdx, slot.slot_order, kind, beats, decay);
                            if (slot.loop_id) {
                              void api
                                .updateLoop({
                                  id: slot.loop_id,
                                  stop_fx: kind,
                                  stop_fx_beats: beats,
                                  stop_fx_decay: decay,
                                })
                                .catch((err) => {
                                  onNotify(`Failed to save Stop FX: ${String(err)}`);
                                });
                            }
                            setSlotMenuState({
                              ...slotMenuState,
                              slot: {
                                ...slot,
                                stop_fx: kind,
                                stop_fx_beats: beats,
                                stop_fx_decay: decay,
                              },
                            });
                          }}
                          className={cn(
                            "rounded border px-1.5 py-1 font-mono text-[9.5px] font-bold uppercase transition-colors",
                            isActive
                              ? "text-white"
                              : "border-border/60 bg-background/40 text-muted-foreground hover:border-border hover:text-foreground"
                          )}
                          style={
                            isActive
                              ? {
                                  backgroundColor: `color-mix(in srgb, ${meta.accent} 32%, #131926)`,
                                  borderColor: meta.accent,
                                }
                              : undefined
                          }
                        >
                          {meta.short}
                        </button>
                      );
                    })}
                  </div>
                </div>
              </>
            )}
            {!menuIsEmpty && (
              <>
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
              </>
            )}
          </div>
          );
        })()}

        {/* Per-Slot Sample Inspector Dialog */}
        <Dialog open={editingSlot !== null} onOpenChange={(open) => !open && setEditingSlot(null)}>
          <DialogContent className="sm:max-w-md">
            {editingSlot && (() => {
              const { laneIdx, slot } = editingSlot;
              const primaryStem: StemType = normalizeStemType(slot.stem_type ?? "drums");
              const accent = resolveSampleAccentColor(primaryStem, slot.color);
              const activeStems = canonicalizeActiveStems(primaryStem, slot.active_stems);
              const availableStems =
                slot.available_stems && slot.available_stems.length > 0
                  ? STEM_TYPES.filter(
                      (st) =>
                        slot.available_stems!.some((a) => normalizeStemType(a) === st) ||
                        activeStems.includes(st)
                    )
                  : activeStems;
              const isOneShot = slot.play_mode === "one_shot";
              const isKeySyncOn = slot.key_sync !== false;
              const hasFreeBounds =
                typeof slot.start_sec === "number" &&
                Number.isFinite(slot.start_sec) &&
                typeof slot.end_sec === "number" &&
                Number.isFinite(slot.end_sec) &&
                slot.end_sec > slot.start_sec;
              const isWarpOn = slot.warp_enabled !== false;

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
                        LANE {laneIdx + 1} · SLOT #{getBlockSlotNumber(laneIdx, slot.slot_order)}
                      </Badge>
                      <StemBadges stems={activeStems} mode="full" />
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

                    {/* Active Stem Lanes (turn individual stems on/off) */}
                    {availableStems.length > 1 && (
                      <div className="flex flex-col gap-1.5 rounded-lg border border-border/80 bg-card/60 p-2.5">
                        <div className="flex items-center justify-between">
                          <span className="text-[11px] font-medium text-muted-foreground">
                            Active Stem Lanes
                          </span>
                          {activeStems.length < availableStems.length && (
                            <button
                              type="button"
                              onClick={() => {
                                const allNext = [...availableStems];
                                void api
                                  .setSlotActiveStems(laneIdx, slot.slot_order, allNext)
                                  .catch((err) =>
                                    onNotify(`Stem update failed: ${String(err)}`)
                                  );
                                if (slot.loop_id) {
                                  void persistMetaUpdate({
                                    id: slot.loop_id,
                                    active_stems: allNext,
                                  });
                                }
                                setEditingSlot({
                                  ...editingSlot,
                                  slot: { ...slot, active_stems: allNext },
                                });
                              }}
                              className="cursor-pointer rounded px-1.5 py-0.5 font-mono text-[10px] font-bold text-sky-400 hover:bg-sky-500/15"
                            >
                              ALL ON
                            </button>
                          )}
                        </div>
                        <div className="grid grid-cols-3 gap-1.5">
                          {availableStems.map((stem) => {
                            const meta = STEM_META[stem];
                            const isOn = activeStems.includes(stem);
                            return (
                              <button
                                key={stem}
                                type="button"
                                aria-pressed={isOn}
                                title={`${isOn ? "Disable" : "Enable"} ${meta.label} (Option-click to solo)`}
                                onClick={(e) => {
                                  let next: StemType[];
                                  if (e.altKey) {
                                    next = [stem];
                                  } else if (isOn) {
                                    if (activeStems.length <= 1) {
                                      onNotify("Keep at least one stem lane active");
                                      return;
                                    }
                                    next = activeStems.filter((s) => s !== stem);
                                  } else {
                                    next = canonicalizeActiveStems(primaryStem, [
                                      ...activeStems,
                                      stem,
                                    ]);
                                  }
                                  void api
                                    .setSlotActiveStems(laneIdx, slot.slot_order, next)
                                    .catch((err) =>
                                      onNotify(`Stem update failed: ${String(err)}`)
                                    );
                                  if (slot.loop_id) {
                                    void persistMetaUpdate({
                                      id: slot.loop_id,
                                      active_stems: next,
                                    });
                                  }
                                  setEditingSlot({
                                    ...editingSlot,
                                    slot: { ...slot, active_stems: next },
                                  });
                                }}
                                className={cn(
                                  "flex h-7 cursor-pointer items-center justify-center gap-1 rounded border font-mono text-[10.5px] font-bold transition-all",
                                  isOn
                                    ? "shadow-xs"
                                    : "border-white/10 bg-white/[0.03] text-zinc-500 hover:border-white/25 hover:text-zinc-200"
                                )}
                                style={
                                  isOn
                                    ? {
                                        backgroundColor: meta.bg,
                                        borderColor: meta.border,
                                        color: meta.color,
                                      }
                                    : undefined
                                }
                              >
                                {isOn && <Check className="size-3" />}
                                <span>{meta.short}</span>
                              </button>
                            );
                          })}
                        </div>
                      </div>
                    )}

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
                          const autoEnableQuantize =
                            nextMode === "one_shot" && isWarpOn && !slot.quantize_oneshot;
                          api.setSlotPlayMode(laneIdx, slot.slot_order, nextMode);
                          if (autoEnableQuantize) {
                            api.setSlotQuantizeOneshot(laneIdx, slot.slot_order, true);
                          }
                          if (slot.loop_id) {
                            void persistMetaUpdate({
                              id: slot.loop_id,
                              play_mode: nextMode,
                              ...(autoEnableQuantize ? { quantize_oneshot: true } : {}),
                            });
                          }
                          setEditingSlot({
                            ...editingSlot,
                            slot: {
                              ...slot,
                              play_mode: nextMode,
                              ...(autoEnableQuantize ? { quantize_oneshot: true } : {}),
                            },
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

                    {/* One-Shot Quantize Option */}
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
                      </div>
                    )}

                    {/* Tempo Warp Toggle (Loops & One-Shots) */}
                    <div className="flex items-center justify-between rounded-lg border border-border bg-card/70 p-3">
                      <div>
                        <div className="text-xs font-medium text-foreground">
                          Tempo Warp to Master BPM ({formatBpmCompact(masterBpm)})
                        </div>
                        <div className="text-[10.5px] text-muted-foreground">
                          Off = plays at original native speed (RAW)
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

                    {/* Dynamic Beatgrid Warp (when warping enabled on beat-snapped clips) */}
                    {isWarpOn && !hasFreeBounds && (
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

                    {/* Per-Sample Stop FX (Echo Out / Reverb Out / Dub Wash / Soft Fade / Tape Stop) */}
                    {(() => {
                      const activeStopFx: StopFxKind = slot.stop_fx ?? "none";
                      const stopMeta = STOP_FX_META[activeStopFx];
                      const activeBeats = slot.stop_fx_beats ?? stopMeta.defaultBeats;
                      const activeDecay = slot.stop_fx_decay ?? stopMeta.defaultDecay;
                      const applyStopFx = (nextKind: StopFxKind, nextBeats: number, nextDecay: number) => {
                        api.setSlotStopFx(laneIdx, slot.slot_order, nextKind, nextBeats, nextDecay);
                        if (slot.loop_id) {
                          void persistMetaUpdate({
                            id: slot.loop_id,
                            stop_fx: nextKind,
                            stop_fx_beats: nextBeats,
                            stop_fx_decay: nextDecay,
                          });
                        }
                        setEditingSlot({
                          ...editingSlot,
                          slot: {
                            ...slot,
                            stop_fx: nextKind,
                            stop_fx_beats: nextBeats,
                            stop_fx_decay: nextDecay,
                          },
                        });
                      };
                      const nearestDecay = STOP_FX_DECAY_PRESETS.reduce((best, p) =>
                        Math.abs(p.value - activeDecay) < Math.abs(best.value - activeDecay)
                          ? p
                          : best
                      );
                      return (
                        <div className="flex flex-col gap-2.5 rounded-lg border border-border bg-card/70 p-3">
                          <div className="flex items-center justify-between gap-2">
                            <div>
                              <div className="text-xs font-medium text-foreground">
                                Stop Transition FX
                              </div>
                              <div className="text-[10.5px] text-muted-foreground">
                                {stopMeta.description}
                              </div>
                            </div>
                            <span
                              className="rounded border px-1.5 py-0.5 font-mono text-[10px] font-bold uppercase"
                              style={{
                                borderColor: `color-mix(in srgb, ${stopMeta.accent} 50%, transparent)`,
                                backgroundColor: `color-mix(in srgb, ${stopMeta.accent} 16%, transparent)`,
                                color:
                                  activeStopFx === "none"
                                    ? "var(--muted-foreground)"
                                    : stopMeta.accent,
                              }}
                            >
                              {stopMeta.label}
                            </span>
                          </div>

                          <div className="grid grid-cols-3 gap-1.5">
                            {STOP_FX_LIST.map((kind) => {
                              const m = STOP_FX_META[kind];
                              const selected = activeStopFx === kind;
                              return (
                                <button
                                  key={kind}
                                  type="button"
                                  onClick={() => {
                                    const nextBeats =
                                      kind === activeStopFx ? activeBeats : m.defaultBeats;
                                    const nextDecay =
                                      kind === activeStopFx ? activeDecay : m.defaultDecay;
                                    applyStopFx(kind, nextBeats, nextDecay);
                                  }}
                                  className={cn(
                                    "rounded-md border px-2 py-1.5 text-center font-mono text-[11px] font-semibold transition-colors",
                                    selected
                                      ? "text-white shadow-sm"
                                      : "border-border/70 bg-background/50 text-muted-foreground hover:border-border hover:text-foreground"
                                  )}
                                  style={
                                    selected
                                      ? {
                                          backgroundColor: `color-mix(in srgb, ${m.accent} 28%, #131926)`,
                                          borderColor: m.accent,
                                        }
                                      : undefined
                                  }
                                >
                                  {m.label}
                                </button>
                              );
                            })}
                          </div>

                          {(stopMeta.showsBeats || stopMeta.showsDecay) && (
                            <div className="flex flex-col gap-2 border-t border-border/60 pt-2">
                              {stopMeta.showsBeats && (
                                <div className="flex items-center justify-between gap-2">
                                  <span className="text-[11px] font-medium text-muted-foreground">
                                    {stopMeta.beatsLabel} (beats)
                                  </span>
                                  <div className="inline-flex gap-1">
                                    {STOP_FX_BEAT_OPTIONS.map((opt) => {
                                      const on = Math.abs(activeBeats - opt.value) < 0.05;
                                      return (
                                        <button
                                          key={opt.value}
                                          type="button"
                                          onClick={() => applyStopFx(activeStopFx, opt.value, activeDecay)}
                                          className={cn(
                                            "h-6 min-w-[30px] rounded border px-1.5 font-mono text-[10.5px] font-semibold transition-colors",
                                            on
                                              ? "border-primary bg-primary text-primary-foreground"
                                              : "border-border/70 bg-background/50 text-muted-foreground hover:text-foreground"
                                          )}
                                        >
                                          {opt.label}
                                        </button>
                                      );
                                    })}
                                  </div>
                                </div>
                              )}
                              {stopMeta.showsDecay && (
                                <div className="flex items-center justify-between gap-2">
                                  <span className="text-[11px] font-medium text-muted-foreground">
                                    {stopMeta.decayLabel}
                                  </span>
                                  <div className="inline-flex gap-1">
                                    {STOP_FX_DECAY_PRESETS.map((preset) => {
                                      const on = nearestDecay.value === preset.value;
                                      return (
                                        <button
                                          key={preset.label}
                                          type="button"
                                          onClick={() =>
                                            applyStopFx(activeStopFx, activeBeats, preset.value)
                                          }
                                          className={cn(
                                            "h-6 rounded border px-2 font-mono text-[10.5px] font-semibold transition-colors",
                                            on
                                              ? "border-primary bg-primary text-primary-foreground"
                                              : "border-border/70 bg-background/50 text-muted-foreground hover:text-foreground"
                                          )}
                                        >
                                          {preset.label}
                                        </button>
                                      );
                                    })}
                                  </div>
                                </div>
                              )}
                            </div>
                          )}
                        </div>
                      );
                    })()}

                    {/* Per-Sample Key-Sync Toggle & Semitone Override */}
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

const BEAT_DOT_INDICES = [0, 1, 2, 3] as const;

function computeBeatCountdownState(progress: number, totalBeats: number) {
  const safeTotal = Math.max(1, Math.round(totalBeats));
  const clamped = Math.max(0, Math.min(1, Number.isFinite(progress) ? progress : 0));
  const elapsedFloat = clamped * safeTotal;
  const elapsedBeat = Math.min(safeTotal - 1, Math.floor(elapsedFloat));
  const beatFrac = elapsedFloat - Math.floor(elapsedFloat);
  return {
    remaining: Math.max(0, safeTotal - 1 - elapsedBeat),
    beatInBar: elapsedBeat % 4,
    isPulse: beatFrac < 0.24,
  };
}

function splitPaddedCount(value: number, digits: number): { pad: string; num: string } {
  const num = String(Math.max(0, value));
  const padLen = Math.max(0, digits - num.length);
  return { pad: padLen > 0 ? "0".repeat(padLen) : "", num };
}

const SlotBeatCountdown: React.FC<{
  laneIdx: number;
  totalBeats: number;
  barsLabel?: string;
  playing: boolean;
  queued: boolean;
  color: string;
  compact?: boolean;
}> = React.memo(({ laneIdx, totalBeats, barsLabel, playing, queued, color, compact = false }) => {
  const dotRefs = useRef<(HTMLSpanElement | null)[]>([]);
  const padRef = useRef<HTMLSpanElement | null>(null);
  const numRef = useRef<HTMLSpanElement | null>(null);

  const safeTotal = Math.max(1, Math.round(totalBeats));
  const digits = Math.max(2, String(Math.max(0, safeTotal - 1)).length);

  useEffect(() => {
    if (!playing) return;
    let lastShown = -1;
    let lastBeatInBar = -1;
    let lastPulse = false;

    const activeGlow = `0 0 7px 1px ${color}, 0 0 2px color-mix(in srgb, ${color} 60%, #ffffff)`;
    const pulseBg = `color-mix(in srgb, ${color} 72%, #ffffff)`;

    const apply = (prog: number) => {
      const { remaining, beatInBar, isPulse } = computeBeatCountdownState(prog, safeTotal);

      if (beatInBar !== lastBeatInBar || isPulse !== lastPulse) {
        lastBeatInBar = beatInBar;
        lastPulse = isPulse;
        for (let i = 0; i < 4; i++) {
          const dot = dotRefs.current[i];
          if (!dot) continue;
          if (i === beatInBar) {
            dot.style.backgroundColor = isPulse ? pulseBg : color;
            dot.style.boxShadow = activeGlow;
            dot.style.transform = isPulse ? "scale(1.14)" : "";
          } else {
            dot.style.backgroundColor = "";
            dot.style.boxShadow = "";
            dot.style.transform = "";
          }
        }
      }

      if (remaining !== lastShown) {
        lastShown = remaining;
        const { pad, num } = splitPaddedCount(remaining, digits);
        if (padRef.current) padRef.current.textContent = pad;
        if (numRef.current) numRef.current.textContent = num;
      }
    };

    apply(liveMeters.getLaneProgress(laneIdx));
    return liveMeters.subscribeLaneProgress(laneIdx, apply);
  }, [laneIdx, playing, safeTotal, color, digits]);

  if (!playing) {
    if (queued) {
      return (
        <span
          className={cn(
            "inline-flex shrink-0 items-center gap-1 rounded-full border font-mono font-bold tracking-wider uppercase leading-none",
            compact ? "h-4 px-1.5 text-[8.5px]" : "h-6 px-2 text-[9.5px]"
          )}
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
    if (!compact && barsLabel) {
      return (
        <span
          className="inline-flex h-6 shrink-0 items-center gap-1.5 rounded-full bg-[rgba(8,12,20,0.84)] px-2 font-mono text-[10.5px] font-bold leading-none text-[#7c8aa3] tabular-nums select-none shadow-[inset_0_1px_3px_rgba(0,0,0,0.75),0_0_0_1px_rgba(255,255,255,0.11)]"
          title={`Loop length: ${barsLabel} (${totalBeats} ${totalBeats === 1 ? "beat" : "beats"})`}
        >
          <span
            className="hidden items-center gap-[3.5px] @[215px]:inline-flex"
            aria-hidden="true"
          >
            {BEAT_DOT_INDICES.map((i) => (
              <span
                key={i}
                className="size-[5px] shrink-0 rounded-full bg-slate-400/25"
              />
            ))}
          </span>
          <span
            className="hidden h-2.5 w-px shrink-0 bg-white/14 @[215px]:inline-block"
            aria-hidden="true"
          />
          <span>{barsLabel}</span>
        </span>
      );
    }
    return null;
  }

  const initial = computeBeatCountdownState(liveMeters.getLaneProgress(laneIdx), safeTotal);
  const initialSplit = splitPaddedCount(initial.remaining, digits);
  const isThreeDigit = digits >= 3;

  return (
    <span
      className={cn(
        "inline-flex shrink-0 items-center justify-between rounded-full bg-[rgba(8,12,20,0.84)] font-mono font-bold leading-none tabular-nums select-none shadow-[inset_0_1px_3px_rgba(0,0,0,0.75),0_0_0_1px_rgba(255,255,255,0.11)]",
        compact
          ? cn("h-4 px-[5px] text-[9.5px]", isThreeDigit ? "w-[66px]" : "w-[60px]")
          : cn("h-6 pl-[8px] pr-[8px] text-[10.5px]", isThreeDigit ? "w-[82px]" : "w-[76px]")
      )}
      title={`Beats remaining (of ${totalBeats})`}
    >
      <span
        className={cn("inline-flex items-center", compact ? "gap-[2.5px]" : "gap-[3.5px]")}
        aria-hidden="true"
      >
        {BEAT_DOT_INDICES.map((i) => {
          const isActive = i === initial.beatInBar;
          return (
            <span
              key={i}
              ref={(el) => {
                dotRefs.current[i] = el;
              }}
              className={cn(
                "shrink-0 rounded-full bg-slate-400/25 shadow-[inset_0_1px_1px_rgba(0,0,0,0.55)] transition-[background-color,box-shadow,transform] duration-75 motion-reduce:transition-none",
                compact ? "size-[5px]" : "size-[5px]"
              )}
              style={
                isActive
                  ? {
                      backgroundColor: initial.isPulse
                        ? `color-mix(in srgb, ${color} 72%, #ffffff)`
                        : color,
                      boxShadow: `0 0 7px 1px ${color}, 0 0 2px color-mix(in srgb, ${color} 60%, #ffffff)`,
                      transform: initial.isPulse ? "scale(1.14)" : undefined,
                    }
                  : undefined
              }
            />
          );
        })}
      </span>
      <span
        className={cn("w-px shrink-0 bg-white/14", compact ? "h-2" : "h-2.5")}
        aria-hidden="true"
      />
      <span
        className={cn(
          "text-right tracking-[-0.02em]",
          compact
            ? isThreeDigit
              ? "w-[20px]"
              : "w-[15px]"
            : isThreeDigit
              ? "w-[24px]"
              : "w-[18px]"
        )}
        style={{ color: `color-mix(in srgb, ${color} 84%, #ffffff)` }}
      >
        <span ref={padRef} className="opacity-35">
          {initialSplit.pad}
        </span>
        <span ref={numRef}>{initialSplit.num}</span>
      </span>
    </span>
  );
});

const SlotOneShotPill: React.FC<{
  playing: boolean;
  queued: boolean;
  quantized: boolean;
  color: string;
  compact?: boolean;
}> = React.memo(({ playing, queued, quantized, color, compact = false }) => {
  const modeTooltip = `One-Shot (${quantized ? "Quantized" : "Instant"}) — click to trigger/restart · Shift+Click to stop`;

  if (!playing && queued) {
    return (
      <span
        className={cn(
          "inline-flex shrink-0 items-center gap-1 rounded-full border font-mono font-bold tracking-wider uppercase leading-none select-none",
          compact ? "h-4 px-1.5 text-[8.5px]" : "h-6 px-2 text-[9.5px]"
        )}
        style={{
          color,
          backgroundColor: `color-mix(in srgb, ${color} 18%, rgba(9, 12, 18, 0.88))`,
          borderColor: `color-mix(in srgb, ${color} 60%, transparent)`,
        }}
        title="One-Shot queued on quantize grid — Shift+Click to stop"
      >
        <Zap
          className={cn("shrink-0 animate-pulse fill-current", compact ? "size-2.5" : "size-3")}
          aria-hidden="true"
        />
        NEXT
      </span>
    );
  }

  if (playing) {
    return (
      <span
        className={cn(
          "inline-flex shrink-0 items-center rounded-full border border-amber-400/65 bg-amber-500/20 font-mono font-extrabold uppercase leading-none text-amber-200 select-none shadow-[inset_0_1px_2px_rgba(0,0,0,0.4),0_0_10px_-2px_rgba(251,191,36,0.55)]",
          compact
            ? "h-4 gap-0.5 px-1.5 text-[8.5px] tracking-[0.04em]"
            : "h-6 gap-1 px-2 text-[9.5px] tracking-[0.06em]"
        )}
        title={modeTooltip}
      >
        <Zap
          className={cn(
            "shrink-0 fill-amber-300 text-amber-300",
            compact ? "size-2.5" : "size-3"
          )}
          aria-hidden="true"
        />
        {compact ? (
          <span className="hidden @[155px]:inline">1-SHOT</span>
        ) : (
          <>
            <span className="hidden @[215px]:inline">ONE-SHOT</span>
            <span className="@[215px]:hidden">1-SHOT</span>
          </>
        )}
      </span>
    );
  }

  return (
    <span
      className={cn(
        "inline-flex shrink-0 items-center rounded-full bg-[rgba(8,12,20,0.84)] font-mono font-extrabold uppercase leading-none text-amber-300 select-none shadow-[inset_0_1px_3px_rgba(0,0,0,0.75),0_0_0_1px_rgba(251,191,36,0.36)]",
        compact
          ? "h-4 gap-0.5 px-1.5 text-[8.5px] tracking-[0.04em]"
          : "h-6 gap-1 px-2 text-[9.5px] tracking-[0.06em]"
      )}
      title={modeTooltip}
    >
      <Zap
        className={cn("shrink-0 text-amber-400", compact ? "size-2.5" : "size-3")}
        aria-hidden="true"
      />
      {compact ? (
        <span className="hidden @[155px]:inline">1-SHOT</span>
      ) : (
        <>
          <span className="hidden @[215px]:inline">ONE-SHOT</span>
          <span className="@[215px]:hidden">1-SHOT</span>
        </>
      )}
    </span>
  );
});
