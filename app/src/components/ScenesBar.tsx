import React, { useState } from "react";
import { Camera, Columns2, FolderOpen, LayoutGrid, Save, Sparkles, Trash2, Zap } from "lucide-react";
import { api } from "@/api";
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
import { ScrollArea } from "@/components/ui/scroll-area";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { cn } from "@/lib/utils";
import { DragDeleteMorphOverlay } from "./DragDeleteMorphOverlay";
import {
  NUM_LANES,
  VISIBLE_LANE_COUNTS,
  isVisibleLaneCount,
  type MashupSceneDto,
  type MashupSetDto,
  type SlotPage,
  type VisibleLaneCount,
} from "@/types";

interface ScenesBarProps {
  scenes: MashupSceneDto[];
  sets: MashupSetDto[];
  visibleLaneCount: VisibleLaneCount;
  onChangeVisibleLaneCount: (count: VisibleLaneCount) => void;
  hiddenActiveCount: number;
  activePage: SlotPage | null;
  pageActiveCounts: [number, number];
  onChangeAllPages: (page: SlotPage) => void;
  compactMode: boolean;
  onToggleCompact: () => void;
  fxRackOpen: boolean;
  onToggleFxRack: () => void;
  fxActiveCount: number;
  onScenesChanged: (s: MashupSceneDto[]) => void;
  onSetsChanged: () => void;
  onNotify: (msg: string) => void;
  dragDeleteState?: {
    active: boolean;
    armed: boolean;
    sampleLabel: string;
    laneNumber: number;
  } | null;
  f1BrowseState?: {
    laneNumber: number;
    slotNumber: number;
    pageNumber: 1 | 2;
    onExit: () => void;
  } | null;
}

export const ScenesBar: React.FC<ScenesBarProps> = React.memo(({
  scenes,
  sets,
  visibleLaneCount,
  onChangeVisibleLaneCount,
  hiddenActiveCount,
  activePage,
  pageActiveCounts,
  onChangeAllPages,
  compactMode,
  onToggleCompact,
  fxRackOpen,
  onToggleFxRack,
  fxActiveCount,
  onScenesChanged,
  onSetsChanged,
  onNotify,
  dragDeleteState,
  f1BrowseState,
}) => {
  const [modalOpen, setModalOpen] = useState(false);
  const [setName, setSetName] = useState("");

  const handleCapture = async (idx: number) => {
    try {
      const updated = await api.captureScene(idx);
      onScenesChanged(updated);
      onNotify(`Captured active lanes into ${updated[idx]?.name ?? `Scene ${idx + 1}`}`);
    } catch (e) {
      onNotify(`Capture failed: ${String(e)}`);
    }
  };

  const handleTrigger = async (idx: number) => {
    try {
      await api.triggerScene(idx);
    } catch (e) {
      onNotify(`Trigger failed: ${String(e)}`);
    }
  };

  const handleSaveSet = async () => {
    if (!setName.trim()) return;
    try {
      const saved = await api.saveMashupSet(setName.trim());
      setSetName("");
      onSetsChanged();
      onNotify(`Saved Mashup Set "${saved.name}"`);
    } catch (e) {
      onNotify(`Save failed: ${String(e)}`);
    }
  };

  const handleLoadSet = async (id: string) => {
    try {
      const loaded = await api.loadMashupSet(id);
      onScenesChanged(loaded.scenes);
      setModalOpen(false);
      onNotify(
        `Loaded Mashup Set "${loaded.name}" (${loaded.master_bpm} BPM · ${loaded.master_camelot})`
      );
    } catch (e) {
      onNotify(`Load failed: ${String(e)}`);
    }
  };

  const isDragDeleteActive = Boolean(dragDeleteState?.active);
  const isDragDeleteArmed = Boolean(dragDeleteState?.armed);
  const isF1BrowseOverlayActive = Boolean(f1BrowseState) && !isDragDeleteActive;
  const isOverlayCovering = isDragDeleteActive || isF1BrowseOverlayActive;

  return (
    <>
      <div
        className={cn(
          "audio-body relative shrink-0 overflow-hidden rounded-xl border px-2.5 py-1.5 transition-colors duration-150",
          isDragDeleteArmed
            ? "border-destructive"
            : isDragDeleteActive
              ? "border-destructive/50"
              : isF1BrowseOverlayActive
                ? "border-sky-400/55"
                : "border-border"
        )}
      >
        <div
          className={cn(
            "flex w-full flex-wrap items-center gap-2 transition-opacity duration-150",
            isOverlayCovering && "pointer-events-none opacity-0"
          )}
          aria-hidden={isOverlayCovering || undefined}
        >
        <span className="audio-print font-bold">SCENES</span>

        <div className="flex flex-1 items-center gap-1.5 overflow-x-auto py-0.5">
          {scenes.map((sc) => {
            const count = sc.active_slots.filter((v) => v !== null).length;
            return (
              <div
                key={sc.index}
                className={cn(
                  "flex min-w-[104px] items-center gap-1 rounded-lg border px-1.5 py-0.5 transition-colors",
                  count > 0
                    ? "border-purple-500/50 bg-purple-500/12"
                    : "border-border bg-background/60"
                )}
              >
                <button
                  type="button"
                  onClick={() => handleTrigger(sc.index)}
                  title={`Trigger ${sc.name} across all 16 lanes (${count} active samples)`}
                  className="flex flex-1 items-center gap-1 truncate rounded px-1 py-0.5 text-left text-xs font-semibold text-foreground transition-colors hover:text-purple-300"
                >
                  <Zap className="size-3 shrink-0 text-purple-400" />
                  <span className="truncate">{sc.name}</span>
                  {count > 0 && (
                    <Badge
                      variant="secondary"
                      className="ml-auto h-4 bg-purple-500/20 px-1 font-mono text-[10px] text-purple-200"
                    >
                      {count}
                    </Badge>
                  )}
                </button>
                <Tooltip>
                  <TooltipTrigger
                    render={
                      <Button
                        size="icon-xs"
                        variant="ghost"
                        onClick={() => handleCapture(sc.index)}
                        className="size-5 text-muted-foreground hover:text-foreground"
                        aria-label={`Capture active 16-lane slots into ${sc.name}`}
                      />
                    }
                  >
                    <Camera className="size-3" />
                  </TooltipTrigger>
                  <TooltipContent>Capture active 16-lane slots into {sc.name}</TooltipContent>
                </Tooltip>
              </div>
            );
          })}
        </div>

        <div className="flex shrink-0 items-center gap-1.5">
          <ToggleGroup
            spacing={0}
            variant="outline"
            size="sm"
            value={activePage !== null ? [String(activePage)] : []}
            onValueChange={(vals) => {
              const next = vals[0];
              if (next === "0" || next === "1") {
                onChangeAllPages(Number(next) as SlotPage);
              }
            }}
            aria-label="Sample Bank slot page"
          >
            <ToggleGroupItem
              value="0"
              data-page-switch-target="all"
              data-page-value="0"
              className="h-6 gap-1 px-2 font-mono text-[11px] font-semibold data-pressed:bg-primary data-pressed:text-primary-foreground"
              title={
                pageActiveCounts[0] > 0
                  ? `Page 1 · Slots #1–#16 (${pageActiveCounts[0]} active) — PageUp`
                  : "Page 1 · Slots #1–#16 (PageUp)"
              }
            >
              P1
              {pageActiveCounts[0] > 0 && activePage !== 0 && (
                <span
                  className="inline-flex size-1.5 rounded-full bg-emerald-400"
                  aria-label={`${pageActiveCounts[0]} active on Page 1`}
                />
              )}
            </ToggleGroupItem>
            <ToggleGroupItem
              value="1"
              data-page-switch-target="all"
              data-page-value="1"
              className="h-6 gap-1 px-2 font-mono text-[11px] font-semibold data-pressed:bg-sky-500 data-pressed:text-slate-950"
              title={
                pageActiveCounts[1] > 0
                  ? `Page 2 · Slots #17–#32 (${pageActiveCounts[1]} active) — PageDown`
                  : "Page 2 · Slots #17–#32 (PageDown)"
              }
            >
              P2
              {pageActiveCounts[1] > 0 && activePage !== 1 && (
                <span
                  className="inline-flex size-1.5 rounded-full bg-emerald-400"
                  aria-label={`${pageActiveCounts[1]} active on Page 2`}
                />
              )}
            </ToggleGroupItem>
          </ToggleGroup>

          <Tooltip>
            <TooltipTrigger
              render={
                <Button
                  size="xs"
                  variant={fxRackOpen ? "secondary" : "outline"}
                  onClick={onToggleFxRack}
                  aria-pressed={fxRackOpen}
                  className={cn(
                    "h-6 gap-1 px-2 font-mono text-[11px] font-semibold",
                    fxActiveCount > 0 &&
                      "border-sky-500/70 bg-sky-500/15 text-sky-200 hover:bg-sky-500/25"
                  )}
                />
              }
            >
              <Sparkles className="size-3 text-sky-400" />
              FX
              {fxActiveCount > 0 && (
                <span className="ml-0.5 inline-flex size-1.5 rounded-full bg-sky-400" />
              )}
            </TooltipTrigger>
            <TooltipContent>
              {fxRackOpen ? "Hide Global Effects Bar (3 FX Slots)" : "Show Global Effects Bar (3 FX Slots)"}
            </TooltipContent>
          </Tooltip>

          <Select
            value={String(visibleLaneCount)}
            onValueChange={(val) => {
              const next = Number(val);
              if (isVisibleLaneCount(next)) {
                onChangeVisibleLaneCount(next);
              }
            }}
          >
            <SelectTrigger
              size="sm"
              aria-label="Visible sample bank lanes"
              title={
                hiddenActiveCount > 0
                  ? `${visibleLaneCount}-Lane Bank View (${hiddenActiveCount} active on Lanes ${visibleLaneCount + 1}–${NUM_LANES})`
                  : `${visibleLaneCount}-Lane Bank View (Lanes 1–${visibleLaneCount})`
              }
              className="data-[size=sm]:h-6 gap-1 rounded-md bg-background/70 px-2 py-0 font-mono text-[11px] font-medium text-foreground hover:bg-muted/60 [&>svg:last-child]:size-3"
            >
              <SelectValue>
                <span className="flex items-center gap-1">
                  {visibleLaneCount > 8 ? (
                    <LayoutGrid className="size-3 text-primary" />
                  ) : (
                    <Columns2 className="size-3 text-primary" />
                  )}
                  <span>{visibleLaneCount} Lanes</span>
                  {hiddenActiveCount > 0 && (
                    <span
                      className="ml-0.5 inline-flex size-1.5 rounded-full bg-emerald-400"
                      aria-label={`${hiddenActiveCount} active lane${hiddenActiveCount === 1 ? "" : "s"} on Lanes ${visibleLaneCount + 1}–${NUM_LANES}`}
                    />
                  )}
                </span>
              </SelectValue>
            </SelectTrigger>
            <SelectContent align="end" alignItemWithTrigger={false} className="min-w-[148px]">
              {VISIBLE_LANE_COUNTS.map((count) => {
                const Icon = count > 8 ? LayoutGrid : Columns2;
                return (
                  <SelectItem key={count} value={String(count)} className="font-mono text-xs">
                    <span className="flex flex-1 items-center gap-1.5">
                      <Icon className="size-3.5 text-muted-foreground" />
                      <span>{count} Lanes</span>
                      <span className="ml-auto text-[10px] text-muted-foreground">
                        L1–{count}
                      </span>
                    </span>
                  </SelectItem>
                );
              })}
            </SelectContent>
          </Select>

          {visibleLaneCount > 8 && (() => {
            const rowSize = visibleLaneCount / 2;
            const gridLabel = `2×${rowSize}`;
            const stripLabel = `${visibleLaneCount}×1`;
            return (
              <Tooltip>
                <TooltipTrigger
                  render={
                    <Button
                      size="xs"
                      variant="outline"
                      onClick={onToggleCompact}
                      className="h-6 gap-1 px-2 font-mono text-[11px] font-medium"
                      aria-label={
                        compactMode
                          ? `Switch ${visibleLaneCount}-lane view to ${gridLabel} grid`
                          : `Switch ${visibleLaneCount}-lane view to ${stripLabel} strip`
                      }
                    />
                  }
                >
                  {compactMode ? gridLabel : stripLabel}
                </TooltipTrigger>
                <TooltipContent>
                  {compactMode
                    ? `Show ${visibleLaneCount} lanes in two ${rowSize}-lane rows (${gridLabel})`
                    : `Show all ${visibleLaneCount} lanes side-by-side (${stripLabel} scrollable strip)`}
                </TooltipContent>
              </Tooltip>
            );
          })()}
        </div>

        <Button size="xs" variant="default" onClick={() => setModalOpen(true)} className="gap-1.5">
          <FolderOpen className="size-3" />
          Mashup Sets ({sets.length})
        </Button>
        </div>

        <div
          aria-hidden={!isF1BrowseOverlayActive || undefined}
          className={cn(
            "absolute inset-0 z-10 flex items-center justify-between gap-2 rounded-[11px] bg-sky-500/12 px-3 text-xs transition-opacity duration-150",
            isF1BrowseOverlayActive
              ? "pointer-events-auto opacity-100"
              : "pointer-events-none opacity-0"
          )}
        >
          {f1BrowseState && (
            <>
              <div className="flex min-w-0 items-center gap-2 font-mono">
                <span className="inline-flex shrink-0 items-center rounded bg-sky-500/25 px-1.5 py-0.5 text-[10px] font-bold tracking-wider uppercase text-sky-200 ring-1 ring-sky-400/50">
                  F1 Browse Mode
                </span>
                <span className="truncate font-semibold text-foreground">
                  Lane {f1BrowseState.laneNumber} · Slot #{f1BrowseState.slotNumber}
                </span>
                <span className="shrink-0 text-[11px] text-sky-200/80">
                  (Page {f1BrowseState.pageNumber})
                </span>
              </div>
              <div className="flex shrink-0 items-center gap-3 font-mono text-[10.5px] text-sky-200/85">
                <span className="hidden md:inline">
                  Turn Knob: Select Slot · Push Knob: Load Sample · Stop 1–4: Stems (D/B/M/V) · Browse: Exit
                </span>
                <button
                  type="button"
                  onClick={f1BrowseState.onExit}
                  className="cursor-pointer rounded border border-sky-400/45 bg-sky-500/20 px-2 py-0.5 text-[10px] font-bold text-sky-100 transition-colors hover:bg-sky-500/35"
                >
                  Exit
                </button>
              </div>
            </>
          )}
        </div>

        <DragDeleteMorphOverlay
          active={isDragDeleteActive}
          armed={isDragDeleteArmed}
          badge="EJECT"
          idleLabel="Drag here to remove sample from slot"
          armedLabel={
            dragDeleteState
              ? `Release to remove “${dragDeleteState.sampleLabel}” from Lane ${dragDeleteState.laneNumber}`
              : "Release to remove sample from slot"
          }
          className="rounded-[11px]"
        />
      </div>

      <Dialog open={modalOpen} onOpenChange={setModalOpen}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>Mashup Sets</DialogTitle>
            <DialogDescription>
              Save and recall all 16 Sample Bank lanes, 8 Global Scenes, Master BPM &amp; Camelot Key.
            </DialogDescription>
          </DialogHeader>

          <div className="flex gap-2">
            <Input
              placeholder="New Mashup Set name (e.g. Friday Peak Hour)..."
              value={setName}
              onChange={(e) => setSetName(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && handleSaveSet()}
            />
            <Button onClick={handleSaveSet} className="shrink-0 gap-1.5">
              <Save className="size-3.5" />
              Save
            </Button>
          </div>

          <ScrollArea className="max-h-72 pr-2">
            <div className="flex flex-col gap-2">
              {sets.length === 0 ? (
                <div className="rounded-lg border border-dashed border-border p-4 text-center text-xs text-muted-foreground">
                  No saved Mashup Sets yet. Load samples into the bank, capture Scenes, and save!
                </div>
              ) : (
                sets.map((s) => (
                  <div
                    key={s.id}
                    className="flex items-center gap-2 rounded-lg border border-border bg-card p-2.5"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-xs font-semibold text-foreground">{s.name}</div>
                      <div className="font-mono text-[11px] text-muted-foreground">
                        {s.master_bpm.toFixed(1)} BPM · {s.master_camelot} · {s.scenes.length} scenes
                      </div>
                    </div>
                    <Button size="xs" onClick={() => handleLoadSet(s.id)}>
                      Load
                    </Button>
                    <Button
                      size="icon-xs"
                      variant="destructive"
                      aria-label={`Delete ${s.name}`}
                      onClick={async () => {
                        await api.deleteMashupSet(s.id);
                        onSetsChanged();
                      }}
                    >
                      <Trash2 className="size-3" />
                    </Button>
                  </div>
                ))
              )}
            </div>
          </ScrollArea>
        </DialogContent>
      </Dialog>
    </>
  );
});
