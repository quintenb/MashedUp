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
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { cn } from "@/lib/utils";
import type { MashupSceneDto, MashupSetDto, VisibleLaneCount } from "@/types";

interface ScenesBarProps {
  scenes: MashupSceneDto[];
  sets: MashupSetDto[];
  visibleLaneCount: VisibleLaneCount;
  onChangeVisibleLaneCount: (count: VisibleLaneCount) => void;
  hiddenActiveCount: number;
  compactMode: boolean;
  onToggleCompact: () => void;
  fxRackOpen: boolean;
  onToggleFxRack: () => void;
  fxActiveCount: number;
  onScenesChanged: (s: MashupSceneDto[]) => void;
  onSetsChanged: () => void;
  onNotify: (msg: string) => void;
}

export const ScenesBar: React.FC<ScenesBarProps> = React.memo(({
  scenes,
  sets,
  visibleLaneCount,
  onChangeVisibleLaneCount,
  hiddenActiveCount,
  compactMode,
  onToggleCompact,
  fxRackOpen,
  onToggleFxRack,
  fxActiveCount,
  onScenesChanged,
  onSetsChanged,
  onNotify,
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

  return (
    <>
      <div className="audio-body flex shrink-0 flex-wrap items-center gap-2 rounded-xl border border-border px-2.5 py-1.5">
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

          <ToggleGroup
            spacing={0}
            variant="outline"
            size="sm"
            value={[String(visibleLaneCount)]}
            onValueChange={(vals) => {
              const next = vals[0];
              if (next === "8" || next === "16") {
                onChangeVisibleLaneCount(Number(next) as VisibleLaneCount);
              }
            }}
            aria-label="Visible sample bank lanes"
          >
            <ToggleGroupItem
              value="8"
              className="h-6 gap-1 px-2 font-mono text-[11px] font-medium data-pressed:bg-primary data-pressed:text-primary-foreground"
              title="8-Lane Bank View (Lanes 1–8)"
            >
              <Columns2 className="size-3" />
              8 Lanes
            </ToggleGroupItem>
            <ToggleGroupItem
              value="16"
              className="h-6 gap-1 px-2 font-mono text-[11px] font-medium data-pressed:bg-primary data-pressed:text-primary-foreground"
              title={
                hiddenActiveCount > 0
                  ? `16-Lane Bank View (${hiddenActiveCount} active on Lanes 9–16)`
                  : "16-Lane Bank View (Lanes 1–16)"
              }
            >
              <LayoutGrid className="size-3" />
              16 Lanes
              {hiddenActiveCount > 0 && (
                <span
                  className="ml-0.5 inline-flex size-1.5 rounded-full bg-emerald-400"
                  aria-label={`${hiddenActiveCount} active lane${hiddenActiveCount === 1 ? "" : "s"} on Lanes 9–16`}
                />
              )}
            </ToggleGroupItem>
          </ToggleGroup>

          {visibleLaneCount === 16 && (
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
                        ? "Switch 16-lane view to 2×8 grid"
                        : "Switch 16-lane view to 16×1 strip"
                    }
                  />
                }
              >
                {compactMode ? "2×8" : "16×1"}
              </TooltipTrigger>
              <TooltipContent>
                {compactMode
                  ? "Show 16 lanes in two 8-lane rows (2×8)"
                  : "Show all 16 lanes side-by-side (16×1 scrollable strip)"}
              </TooltipContent>
            </Tooltip>
          )}
        </div>

        <Button size="xs" variant="default" onClick={() => setModalOpen(true)} className="gap-1.5">
          <FolderOpen className="size-3" />
          Mashup Sets ({sets.length})
        </Button>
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
