import React, { useMemo, useRef, useState } from "react";
import {
  Check,
  Disc3,
  Download,
  Link2,
  Loader2,
  Pencil,
  RotateCcw,
  Save,
  Share2,
  Trash2,
} from "lucide-react";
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
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
} from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { ScrollArea } from "@/components/ui/scroll-area";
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
import {
  padCoordKey,
  type KeyboardMappingConfig,
  type KeyboardMappingMode,
  type SampleKeyMap,
} from "@/lib/keyboardMapping";
import { STEM_SHORTCUT_KEYS } from "@/lib/keyboardSelection";
import { countSetSamples, extractSetSlotIds } from "@/lib/sets";
import { cn } from "@/lib/utils";
import { DragDeleteMorphOverlay } from "./DragDeleteMorphOverlay";
import { ImportSampleSetDialog, ShareSampleSetDialog } from "./SampleSetShareDialogs";
import {
  NUM_LANES,
  SLOTS_PER_LANE,
  STEM_META,
  VISIBLE_LANE_COUNTS,
  isVisibleLaneCount,
  type LaneSnapshot,
  type MashupSetDto,
  type SlotPage,
  type StemType,
  type VisibleLaneCount,
} from "@/types";

/** Purpose-built 12×12 solid micro-icons so compact Sets Bar controls stay razor-sharp at 12px. */
const BarDiscIcon: React.FC<{ className?: string }> = ({ className }) => (
  <svg viewBox="0 0 12 12" fill="none" aria-hidden="true" className={className}>
    <path
      fillRule="evenodd"
      clipRule="evenodd"
      d="M6 1a5 5 0 1 0 0 10A5 5 0 0 0 6 1ZM6 4a2 2 0 1 1 0 4 2 2 0 0 1 0-4Z"
      fill="currentColor"
    />
    <circle cx="6" cy="6" r="0.9" fill="currentColor" />
  </svg>
);

const BarSaveIcon: React.FC<{ className?: string }> = ({ className }) => (
  <svg viewBox="0 0 12 12" fill="none" aria-hidden="true" className={className}>
    <path
      fillRule="evenodd"
      clipRule="evenodd"
      d="M2 1C1.45 1 1 1.45 1 2V10C1 10.55 1.45 11 2 11H10C10.55 11 11 10.55 11 10V3.5L8.5 1H2ZM3 1H7V4H3V1ZM3 6H9V10H3V6Z"
      fill="currentColor"
    />
  </svg>
);

const BarPlusIcon: React.FC<{ className?: string }> = ({ className }) => (
  <svg viewBox="0 0 12 12" fill="none" aria-hidden="true" className={className}>
    <rect x="5.25" y="2" width="1.5" height="8" rx="0.75" fill="currentColor" />
    <rect x="2" y="5.25" width="8" height="1.5" rx="0.75" fill="currentColor" />
  </svg>
);

const BarFolderIcon: React.FC<{ className?: string }> = ({ className }) => (
  <svg viewBox="0 0 12 12" fill="none" aria-hidden="true" className={className}>
    <path
      d="M2 2C1.45 2 1 2.45 1 3V4H11V3.5C11 3.22 10.78 3 10.5 3H5.5L4.5 2H2Z"
      fill="currentColor"
      fillOpacity="0.65"
    />
    <rect x="1" y="5" width="10" height="5" rx="1" fill="currentColor" />
  </svg>
);

const BarFxIcon: React.FC<{ className?: string }> = ({ className }) => (
  <svg viewBox="0 0 12 12" fill="none" aria-hidden="true" className={className}>
    <path
      d="M5.5 1L6.7 4.3L10 5.5L6.7 6.7L5.5 10L4.3 6.7L1 5.5L4.3 4.3L5.5 1Z"
      fill="currentColor"
    />
    <path
      d="M9.75 7.5L10.35 9.15L12 9.75L10.35 10.35L9.75 12L9.15 10.35L7.5 9.75L9.15 9.15L9.75 7.5Z"
      fill="currentColor"
      fillOpacity="0.8"
    />
  </svg>
);

const BarKeysIcon: React.FC<{ className?: string }> = ({ className }) => (
  <svg viewBox="0 0 12 12" fill="none" aria-hidden="true" className={className}>
    <path
      fillRule="evenodd"
      clipRule="evenodd"
      d="M2 2.5C1.45 2.5 1 2.95 1 3.5V8.5C1 9.05 1.45 9.5 2 9.5H10C10.55 9.5 11 9.05 11 8.5V3.5C11 2.95 10.55 2.5 10 2.5H2ZM2.5 4H4V5.5H2.5V4ZM5.25 4H6.75V5.5H5.25V4ZM8 4H9.5V5.5H8V4ZM3.5 6.75H8.5V8H3.5V6.75Z"
      fill="currentColor"
    />
  </svg>
);

const BarColumnsIcon: React.FC<{ className?: string }> = ({ className }) => (
  <svg viewBox="0 0 12 12" fill="none" aria-hidden="true" className={className}>
    <rect x="1" y="2" width="4" height="8" rx="1" fill="currentColor" />
    <rect x="7" y="2" width="4" height="8" rx="1" fill="currentColor" />
  </svg>
);

const BarGridIcon: React.FC<{ className?: string }> = ({ className }) => (
  <svg viewBox="0 0 12 12" fill="none" aria-hidden="true" className={className}>
    <rect x="1" y="1" width="4" height="4" rx="1" fill="currentColor" />
    <rect x="7" y="1" width="4" height="4" rx="1" fill="currentColor" />
    <rect x="1" y="7" width="4" height="4" rx="1" fill="currentColor" />
    <rect x="7" y="7" width="4" height="4" rx="1" fill="currentColor" />
  </svg>
);

function buildBankSignature(
  slotIds: (string | null)[][],
  masterBpm: number,
  masterCamelot: string
): string {
  const bpmKey = Math.round(masterBpm * 10);
  const camKey = masterCamelot.trim().toUpperCase();
  const flat = slotIds
    .map((lane) => lane.map((id) => id ?? "").join(","))
    .join("|");
  return `${bpmKey}#${camKey}#${flat}`;
}

interface SampleSetsBarProps {
  sets: MashupSetDto[];
  activeSetId: string | null;
  onActiveSetChange: (id: string | null) => void;
  lanes: LaneSnapshot[];
  masterBpm: number;
  masterCamelot: string;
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
  keyboardConfig: KeyboardMappingConfig;
  sampleKeyMap: SampleKeyMap;
  onSetKeyboardEnabled: (enabled: boolean) => void;
  onSetShowKeyBadges: (show: boolean) => void;
  onSetKeyboardMode: (mode: KeyboardMappingMode) => void;
  onResetCustomKeys: () => void;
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
  keyLearnState?: {
    laneNumber: number;
    slotNumber: number;
    onCancel: () => void;
  } | null;
  keyboardSelectState?: {
    laneNumber: number;
    slotNumber: number;
    pageNumber: 1 | 2;
    isEmpty: boolean;
    isPlaying: boolean;
    isQueued: boolean;
    title: string | null;
    activeStems: StemType[];
    availableStems: StemType[];
    onToggleStem: (stem: StemType, solo?: boolean) => void;
    onFullMix: () => void;
    onTrigger: () => void;
    onDeselect: () => void;
  } | null;
}

export const SampleSetsBar: React.FC<SampleSetsBarProps> = React.memo(({
  sets,
  activeSetId,
  onActiveSetChange,
  lanes,
  masterBpm,
  masterCamelot,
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
  keyboardConfig,
  sampleKeyMap,
  onSetKeyboardEnabled,
  onSetShowKeyBadges,
  onSetKeyboardMode,
  onResetCustomKeys,
  onSetsChanged,
  onNotify,
  dragDeleteState,
  f1BrowseState,
  keyLearnState,
  keyboardSelectState,
}) => {
  const [manageOpen, setManageOpen] = useState(false);
  const [savePopoverOpen, setSavePopoverOpen] = useState(false);
  const [newConfirmOpen, setNewConfirmOpen] = useState(false);
  const [newSetName, setNewSetName] = useState("");
  const [manageSetName, setManageSetName] = useState("");
  const [quickSaveName, setQuickSaveName] = useState("");
  const [loadingSetId, setLoadingSetId] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const [renameTarget, setRenameTarget] = useState<MashupSetDto | null>(null);
  const [renameValue, setRenameValue] = useState("");
  const renameInputRef = useRef<HTMLInputElement | null>(null);

  const [shareTargetId, setShareTargetId] = useState<string | null>(null);
  const [importSetOpen, setImportSetOpen] = useState(false);

  const shareTarget = useMemo(
    () => (shareTargetId ? sets.find((s) => s.id === shareTargetId) ?? null : null),
    [sets, shareTargetId]
  );

  const [setContextMenu, setSetContextMenu] = useState<{
    setId: string;
    clientX: number;
    clientY: number;
  } | null>(null);

  const setContextMenuTarget = useMemo(
    () => (setContextMenu ? sets.find((s) => s.id === setContextMenu.setId) ?? null : null),
    [sets, setContextMenu]
  );

  const setContextMenuAnchor = useMemo(() => {
    if (!setContextMenu) return null;
    const x = Math.round(setContextMenu.clientX);
    const y = Math.round(setContextMenu.clientY);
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
  }, [setContextMenu]);

  const activeSet = useMemo(
    () => (activeSetId ? sets.find((s) => s.id === activeSetId) ?? null : null),
    [sets, activeSetId]
  );

  const { bankLoadedCount, currentBankSignature } = useMemo(() => {
    let loaded = 0;
    const grid: (string | null)[][] = Array.from({ length: NUM_LANES }, (_, laneIdx) => {
      const lane = lanes[laneIdx];
      return Array.from({ length: SLOTS_PER_LANE }, (_, slotIdx) => {
        const slot = lane?.slots[slotIdx];
        const lid =
          slot?.slot_kind === "midi" && slot.midi_clip_id
            ? `midi:${slot.midi_clip_id}`
            : (slot?.loop_id ?? null);
        if (lid !== null) loaded++;
        return lid;
      });
    });
    return {
      bankLoadedCount: loaded,
      currentBankSignature: buildBankSignature(grid, masterBpm, masterCamelot),
    };
  }, [lanes, masterBpm, masterCamelot]);

  const isActiveSetDirty = useMemo(() => {
    if (!activeSet) return false;
    const savedSig = buildBankSignature(
      extractSetSlotIds(activeSet.lanes_state),
      activeSet.master_bpm,
      activeSet.master_camelot
    );
    return savedSig !== currentBankSignature;
  }, [activeSet, currentBankSignature]);

  const setCountsById = useMemo(() => {
    const map = new Map<string, number>();
    for (const s of sets) {
      map.set(s.id, countSetSamples(s));
    }
    return map;
  }, [sets]);

  const hasUnsavedWork = activeSet ? isActiveSetDirty : bankLoadedCount > 0;

  const handleLoadSet = async (set: MashupSetDto, forceReload = false) => {
    if (loadingSetId) return;
    if (!forceReload && set.id === activeSetId) {
      return;
    }
    setLoadingSetId(set.id);
    try {
      const loaded = await api.loadMashupSet(set.id);
      onActiveSetChange(loaded.id);
      setManageOpen(false);
      const count = countSetSamples(loaded);
      onNotify(
        `Loaded "${loaded.name}" (${loaded.master_bpm.toFixed(1)} BPM · ${loaded.master_camelot} · ${count} ${count === 1 ? "sample" : "samples"})`
      );
    } catch (e) {
      onNotify(`Load failed: ${String(e)}`);
    } finally {
      setLoadingSetId(null);
    }
  };

  const handleSaveNewSet = async (rawName: string): Promise<MashupSetDto | null> => {
    const trimmed = rawName.trim();
    if (!trimmed || saving) return null;
    setSaving(true);
    try {
      const saved = await api.saveMashupSet(trimmed);
      onActiveSetChange(saved.id);
      onSetsChanged();
      onNotify(`Saved Sample Set "${saved.name}"`);
      return saved;
    } catch (e) {
      onNotify(`Save failed: ${String(e)}`);
      return null;
    } finally {
      setSaving(false);
    }
  };

  const handleUpdateSet = async (target: MashupSetDto): Promise<MashupSetDto | null> => {
    if (saving) return null;
    setSaving(true);
    try {
      const saved = await api.saveMashupSet(target.name, target.id);
      onActiveSetChange(saved.id);
      onSetsChanged();
      onNotify(`Updated "${saved.name}"`);
      return saved;
    } catch (e) {
      onNotify(`Update failed: ${String(e)}`);
      return null;
    } finally {
      setSaving(false);
    }
  };

  const handleDeleteSet = async (target: MashupSetDto) => {
    try {
      await api.deleteMashupSet(target.id);
      if (activeSetId === target.id) {
        onActiveSetChange(null);
      }
      onSetsChanged();
      onNotify(`Deleted "${target.name}"`);
    } catch (e) {
      onNotify(`Delete failed: ${String(e)}`);
    }
  };

  const handleOpenRename = (target: MashupSetDto) => {
    setRenameTarget(target);
    setRenameValue(target.name);
  };

  const handleSubmitRename = async () => {
    if (!renameTarget) return;
    const trimmed = renameValue.trim();
    if (!trimmed || trimmed === renameTarget.name) {
      setRenameTarget(null);
      return;
    }
    try {
      const updated = await api.renameMashupSet(renameTarget.id, trimmed);
      setRenameTarget(null);
      onSetsChanged();
      onNotify(`Renamed set to "${updated.name}"`);
    } catch (e) {
      onNotify(`Rename failed: ${String(e)}`);
    }
  };

  const performStartNewSong = async () => {
    try {
      await api.stopAll();
      await api.clearAllLanes();
      onActiveSetChange(null);
      setNewConfirmOpen(false);
      setNewSetName("");
      onNotify("Started a new empty Sample Set");
    } catch (e) {
      onNotify(`Failed to clear bank: ${String(e)}`);
    }
  };

  const handleSaveAndNew = async () => {
    if (activeSet && isActiveSetDirty) {
      const saved = await handleUpdateSet(activeSet);
      if (saved) {
        await performStartNewSong();
      }
      return;
    }
    const saved = await handleSaveNewSet(newSetName);
    if (saved) {
      await performStartNewSong();
    }
  };

  const isDragDeleteActive = Boolean(dragDeleteState?.active);
  const isDragDeleteArmed = Boolean(dragDeleteState?.armed);
  const isKeyLearnOverlayActive = Boolean(keyLearnState) && !isDragDeleteActive;
  const isF1BrowseOverlayActive =
    Boolean(f1BrowseState) && !isDragDeleteActive && !isKeyLearnOverlayActive;
  const isKeyboardSelectOverlayActive =
    Boolean(keyboardSelectState) &&
    !isDragDeleteActive &&
    !isKeyLearnOverlayActive &&
    !isF1BrowseOverlayActive;
  const isOverlayCovering =
    isDragDeleteActive ||
    isKeyLearnOverlayActive ||
    isF1BrowseOverlayActive ||
    isKeyboardSelectOverlayActive;
  const customKeyCount = Object.keys(keyboardConfig.customBindings).length;
  const previewLaneCount = Math.min(8, visibleLaneCount);

  return (
    <>
      <div
        className={cn(
          "audio-body relative shrink-0 overflow-hidden rounded-xl border px-2.5 py-1.5 transition-colors duration-150",
          isDragDeleteArmed
            ? "border-destructive"
            : isDragDeleteActive
              ? "border-destructive/50"
              : isKeyLearnOverlayActive || isF1BrowseOverlayActive
                ? "border-sky-400/55"
                : isKeyboardSelectOverlayActive
                  ? "border-emerald-400/60"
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
          <span className="audio-print shrink-0 font-bold">SETS</span>

          {/* Quick-swap Sample Sets strip + inline Save/New empty pill */}
          <div className="flex min-w-0 flex-1 items-center gap-1.5">
            {sets.length > 0 && (
              <div className="flex min-w-0 items-center gap-1.5 overflow-x-auto py-0.5">
                {sets.map((set) => {
                  const isActive = set.id === activeSetId;
                  const isLoading = loadingSetId === set.id;
                  const sampleCount = setCountsById.get(set.id) ?? 0;
                  const dirtyHere = isActive && isActiveSetDirty;

                  return (
                    <Tooltip key={set.id}>
                      <TooltipTrigger
                        render={
                          <button
                            type="button"
                            disabled={loadingSetId !== null}
                            onClick={() => void handleLoadSet(set)}
                            onContextMenu={(e) => {
                              e.preventDefault();
                              setSetContextMenu({
                                setId: set.id,
                                clientX: e.clientX,
                                clientY: e.clientY,
                              });
                            }}
                            className={cn(
                              "group flex shrink-0 cursor-pointer items-center gap-1.5 rounded-lg border px-2 py-1 text-left text-xs font-semibold transition-colors outline-none focus-visible:ring-1 focus-visible:ring-ring disabled:opacity-60",
                              isActive
                                ? dirtyHere
                                  ? "border-amber-400/65 bg-amber-500/12 text-foreground"
                                  : "border-primary/65 bg-primary/15 text-foreground"
                                : "border-border bg-background/60 text-foreground/85 hover:border-border/90 hover:bg-muted/40 hover:text-foreground"
                            )}
                          />
                        }
                      >
                        <span className="inline-flex size-3 shrink-0 items-center justify-center">
                          {isLoading ? (
                            <Loader2 className="size-3 animate-spin text-primary" />
                          ) : isActive ? (
                            <span
                              className={cn(
                                "size-1.5 rounded-full",
                                dirtyHere ? "bg-amber-400" : "bg-emerald-400"
                              )}
                            />
                          ) : (
                            <BarDiscIcon className="size-3 text-muted-foreground group-hover:text-foreground/80" />
                          )}
                        </span>
                        <span className="max-w-[132px] truncate">{set.name}</span>
                        <span className="shrink-0 font-mono text-[10px] font-medium tabular-nums text-muted-foreground">
                          {Math.round(set.master_bpm)}·{set.master_camelot}
                        </span>
                      </TooltipTrigger>
                      <TooltipContent>
                        <div className="flex flex-col gap-0.5">
                          <span className="font-semibold">{set.name}</span>
                          <span className="font-mono text-[11px] opacity-80">
                            {set.master_bpm.toFixed(1)} BPM · {set.master_camelot} · {sampleCount}{" "}
                            {sampleCount === 1 ? "sample" : "samples"}
                          </span>
                          <span className="text-[10px] opacity-70">
                            {isActive
                              ? dirtyHere
                                ? "Active set (unsaved changes) · Right-click for options"
                                : "Currently loaded · Right-click for options"
                              : "Click to load · Right-click for options"}
                          </span>
                        </div>
                      </TooltipContent>
                    </Tooltip>
                  );
                })}
              </div>
            )}

            {/* Empty-slot action pill for Save + Start New Song */}
            <div
              className={cn(
                "flex shrink-0 items-center gap-0.5 rounded-lg border border-dashed px-1 py-0.5 transition-colors",
                isActiveSetDirty
                  ? "border-amber-400/55 bg-amber-500/[0.08]"
                  : "border-border/80 bg-background/25 hover:border-border hover:bg-background/45"
              )}
            >
              <Popover
                open={savePopoverOpen}
                onOpenChange={(open) => {
                  setSavePopoverOpen(open);
                  if (open) setQuickSaveName("");
                }}
              >
                <PopoverTrigger
                  render={
                    <button
                      type="button"
                      className={cn(
                        "inline-flex cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 text-xs font-semibold transition-colors outline-none focus-visible:ring-1 focus-visible:ring-ring",
                        isActiveSetDirty
                          ? "bg-amber-500/15 text-amber-200 hover:bg-amber-500/25 aria-expanded:bg-amber-500/25"
                          : "text-muted-foreground hover:bg-muted/60 hover:text-foreground aria-expanded:bg-muted/60 aria-expanded:text-foreground"
                      )}
                      title={
                        activeSet
                          ? `Save updates to "${activeSet.name}" or save as a new Sample Set`
                          : "Save current Sample Bank as a Sample Set"
                      }
                    />
                  }
                >
                  <BarSaveIcon className="size-3 shrink-0" />
                  <span>Save</span>
                </PopoverTrigger>
                <PopoverContent align="start" className="w-72 p-3">
                  <div className="flex flex-col gap-2.5">
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-xs font-semibold text-foreground">Save Sample Set</span>
                      <span className="font-mono text-[10px] text-muted-foreground">
                        {bankLoadedCount} {bankLoadedCount === 1 ? "sample" : "samples"} ·{" "}
                        {masterBpm.toFixed(1)} BPM · {masterCamelot}
                      </span>
                    </div>

                    {activeSet && (
                      <>
                        <Button
                          size="xs"
                          variant={isActiveSetDirty ? "default" : "secondary"}
                          disabled={saving}
                          onClick={async () => {
                            const saved = await handleUpdateSet(activeSet);
                            if (saved) setSavePopoverOpen(false);
                          }}
                          className="w-full justify-between gap-2"
                        >
                          <span className="flex min-w-0 items-center gap-1.5">
                            <Check className="size-3 shrink-0" />
                            <span className="truncate">Update “{activeSet.name}”</span>
                          </span>
                          {isActiveSetDirty && (
                            <Badge
                              variant="secondary"
                              className="h-4 bg-black/20 px-1 font-mono text-[9px]"
                            >
                              Modified
                            </Badge>
                          )}
                        </Button>
                        <div className="flex items-center gap-2 text-[10px] tracking-wider text-muted-foreground uppercase">
                          <span className="h-px flex-1 bg-border" />
                          <span>or save as new</span>
                          <span className="h-px flex-1 bg-border" />
                        </div>
                      </>
                    )}

                    <div className="flex gap-1.5">
                      <Input
                        autoFocus={!activeSet}
                        placeholder="New song / set name..."
                        value={quickSaveName}
                        onChange={(e) => setQuickSaveName(e.target.value)}
                        onKeyDown={async (e) => {
                          if (e.key === "Enter" && quickSaveName.trim()) {
                            const saved = await handleSaveNewSet(quickSaveName);
                            if (saved) {
                              setQuickSaveName("");
                              setSavePopoverOpen(false);
                            }
                          }
                        }}
                        className="h-7 text-xs"
                      />
                      <Button
                        size="xs"
                        disabled={!quickSaveName.trim() || saving}
                        onClick={async () => {
                          const saved = await handleSaveNewSet(quickSaveName);
                          if (saved) {
                            setQuickSaveName("");
                            setSavePopoverOpen(false);
                          }
                        }}
                        className="h-7 shrink-0 px-2.5"
                      >
                        Save
                      </Button>
                    </div>
                  </div>
                </PopoverContent>
              </Popover>

              <span className="h-3 w-px shrink-0 bg-border/60" aria-hidden="true" />

              <Popover
                open={newConfirmOpen}
                onOpenChange={(nextOpen) => {
                  if (nextOpen) {
                    if (!hasUnsavedWork) {
                      if (bankLoadedCount === 0 && activeSetId === null) {
                        onNotify("Sample Bank is already empty — ready for a new song");
                      } else {
                        void performStartNewSong();
                      }
                      return;
                    }
                    setNewSetName("");
                  }
                  setNewConfirmOpen(nextOpen);
                }}
              >
                <PopoverTrigger
                  render={
                    <button
                      type="button"
                      className="inline-flex cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 text-xs font-semibold text-muted-foreground transition-colors outline-none hover:bg-muted/60 hover:text-foreground focus-visible:ring-1 focus-visible:ring-ring aria-expanded:bg-muted/60 aria-expanded:text-foreground"
                      title="Clear all lanes to start a new song"
                    />
                  }
                >
                  <BarPlusIcon className="size-3 shrink-0" />
                  <span>New</span>
                </PopoverTrigger>
                <PopoverContent align="start" className="w-72 p-3">
                  <div className="flex flex-col gap-2.5">
                    <div>
                      <div className="text-xs font-semibold text-foreground">Start a new song?</div>
                      <p className="mt-0.5 text-[11px] text-muted-foreground">
                        {activeSet && isActiveSetDirty
                          ? `“${activeSet.name}” has unsaved changes. Save before clearing all lanes?`
                          : `You have ${bankLoadedCount} ${bankLoadedCount === 1 ? "sample" : "samples"} loaded. Save them as a set before clearing?`}
                      </p>
                    </div>

                    {!activeSet && (
                      <Input
                        autoFocus
                        placeholder="Set name to save first..."
                        value={newSetName}
                        onChange={(e) => setNewSetName(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter" && newSetName.trim()) {
                            void handleSaveAndNew();
                          }
                        }}
                        className="h-7 text-xs"
                      />
                    )}

                    <div className="flex items-center justify-end gap-1.5">
                      <Button
                        size="xs"
                        variant="ghost"
                        onClick={() => void performStartNewSong()}
                        className="text-destructive hover:bg-destructive/15 hover:text-destructive"
                      >
                        Discard &amp; Clear
                      </Button>
                      <Button
                        size="xs"
                        disabled={saving || (!activeSet && !newSetName.trim())}
                        onClick={() => void handleSaveAndNew()}
                        className="gap-1"
                      >
                        <BarSaveIcon className="size-3" />
                        {activeSet ? "Save & New" : "Save & New"}
                      </Button>
                    </div>
                  </div>
                </PopoverContent>
              </Popover>

              <span className="h-3 w-px shrink-0 bg-border/60" aria-hidden="true" />

              <Tooltip>
                <TooltipTrigger
                  render={
                    <button
                      type="button"
                      onClick={() => setManageOpen(true)}
                      className="inline-flex cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 text-xs font-semibold text-muted-foreground transition-colors outline-none hover:bg-muted/60 hover:text-foreground focus-visible:ring-1 focus-visible:ring-ring"
                      aria-label={`Load or manage Sample Sets (${sets.length})`}
                    />
                  }
                >
                  <BarFolderIcon className="size-3 shrink-0" />
                  <span>Load</span>
                  {sets.length > 0 && (
                    <span className="font-mono text-[10px] font-medium opacity-70">
                      {sets.length}
                    </span>
                  )}
                </TooltipTrigger>
                <TooltipContent>Load &amp; manage all Sample Sets ({sets.length})</TooltipContent>
              </Tooltip>
            </div>

            {sets.length === 0 && (
              <span className="truncate px-1 text-xs text-muted-foreground/75">
                No saved sets yet — save current bank to swap songs fast
              </span>
            )}
          </div>

          <div className="h-4 w-px shrink-0 bg-border/80" aria-hidden="true" />

          {/* Bank layout & page controls */}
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
                <BarFxIcon className="size-3 text-sky-400" />
                FX
                {fxActiveCount > 0 && (
                  <span className="ml-0.5 inline-flex size-1.5 rounded-full bg-sky-400" />
                )}
              </TooltipTrigger>
              <TooltipContent>
                {fxRackOpen
                  ? "Hide Global Effects Bar (3 FX Slots)"
                  : "Show Global Effects Bar (3 FX Slots)"}
              </TooltipContent>
            </Tooltip>

            <Popover>
              <PopoverTrigger
                render={
                  <Button
                    size="xs"
                    variant={keyboardConfig.enabled ? "secondary" : "outline"}
                    className={cn(
                      "h-6 gap-1 px-2 font-mono text-[11px] font-semibold",
                      keyboardConfig.enabled &&
                        "border-emerald-500/55 bg-emerald-500/12 text-emerald-200 hover:bg-emerald-500/20"
                    )}
                    title={
                      keyboardConfig.enabled
                        ? "Keyboard Sample Mapping ON (QWERTYUIOP… · Space: Stop All)"
                        : "Keyboard Sample Mapping OFF — click to configure"
                    }
                    aria-label="Keyboard sample mapping settings"
                  />
                }
              >
                <BarKeysIcon
                  className={cn(
                    "size-3",
                    keyboardConfig.enabled ? "text-emerald-400" : "text-muted-foreground"
                  )}
                />
                Keys
                {keyboardConfig.enabled && (
                  <span className="ml-0.5 inline-flex size-1.5 rounded-full bg-emerald-400" />
                )}
              </PopoverTrigger>
              <PopoverContent align="end" className="w-[300px] p-3">
                <div className="flex flex-col gap-3">
                  <div className="flex items-center justify-between gap-2">
                    <div>
                      <div className="text-xs font-semibold text-foreground">
                        Keyboard Sample Mapping
                      </div>
                      <div className="text-[10.5px] text-muted-foreground">
                        Play samples from your computer keyboard
                      </div>
                    </div>
                    <Switch
                      checked={keyboardConfig.enabled}
                      onCheckedChange={onSetKeyboardEnabled}
                      aria-label="Enable keyboard sample mapping"
                    />
                  </div>

                  <div className="flex items-center justify-between gap-2">
                    <span className="text-[11px] text-muted-foreground">
                      Show key badges on pads
                    </span>
                    <Switch
                      checked={keyboardConfig.showBadges}
                      disabled={!keyboardConfig.enabled}
                      onCheckedChange={onSetShowKeyBadges}
                      aria-label="Show keyboard key badges on pads"
                    />
                  </div>

                  <div className="flex flex-col gap-1.5">
                    <div className="flex items-center justify-between">
                      <span className="font-mono text-[10px] font-semibold tracking-wider text-muted-foreground uppercase">
                        Key Layout
                      </span>
                      {customKeyCount > 0 && (
                        <button
                          type="button"
                          onClick={onResetCustomKeys}
                          className="inline-flex cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 font-mono text-[10px] font-semibold text-amber-300 transition-colors hover:bg-amber-500/15"
                        >
                          <RotateCcw className="size-2.5" />
                          Reset ({customKeyCount})
                        </button>
                      )}
                    </div>
                    <div className="grid grid-cols-3 gap-1">
                      {(
                        [
                          { id: "sequential", label: "QWERTY…", hint: "Row by row" },
                          { id: "grid", label: "Grid Rows", hint: "1 / Q / A / Z" },
                          { id: "lanes", label: "By Lane", hint: "Down lanes" },
                        ] as const
                      ).map((opt) => {
                        const active = keyboardConfig.mode === opt.id;
                        return (
                          <button
                            key={opt.id}
                            type="button"
                            disabled={!keyboardConfig.enabled}
                            onClick={() => onSetKeyboardMode(opt.id)}
                            className={cn(
                              "flex cursor-pointer flex-col items-center rounded-md border px-1.5 py-1.5 text-center transition-colors disabled:cursor-not-allowed disabled:opacity-45",
                              active
                                ? "border-emerald-400/70 bg-emerald-500/15 text-foreground"
                                : "border-border/70 bg-background/50 text-muted-foreground hover:border-border hover:text-foreground"
                            )}
                          >
                            <span className="font-mono text-[10px] font-bold leading-tight">
                              {opt.label}
                            </span>
                            <span className="mt-0.5 text-[9px] opacity-75">{opt.hint}</span>
                          </button>
                        );
                      })}
                    </div>
                  </div>

                  {/* Live Key Map Preview */}
                  <div className="rounded-lg border border-border/70 bg-background/60 p-2">
                    <div className="mb-1.5 flex items-center justify-between font-mono text-[9.5px] text-muted-foreground">
                      <span>
                        Lanes 1–{previewLaneCount} (Active Page)
                      </span>
                      <span>{sampleKeyMap.byCode.size} keys</span>
                    </div>
                    <div className="flex flex-col gap-1">
                      {[0, 1, 2, 3].map((rowIdx) => (
                        <div
                          key={rowIdx}
                          className="grid gap-1"
                          style={{
                            gridTemplateColumns: `repeat(${previewLaneCount}, minmax(0, 1fr))`,
                          }}
                        >
                          {Array.from({ length: previewLaneCount }, (_, laneIdx) => {
                            const b = sampleKeyMap.byPad.get(padCoordKey(laneIdx, rowIdx));
                            return (
                              <kbd
                                key={laneIdx}
                                className={cn(
                                  "inline-flex h-5 items-center justify-center rounded border font-mono text-[10px] font-bold leading-none",
                                  b
                                    ? b.isCustom
                                      ? "border-sky-400/60 bg-sky-500/15 text-sky-200"
                                      : "border-white/15 bg-white/[0.06] text-foreground"
                                    : "border-dashed border-white/[0.08] bg-transparent text-muted-foreground/35"
                                )}
                              >
                                {b ? b.label : "·"}
                              </kbd>
                            );
                          })}
                        </div>
                      ))}
                    </div>
                  </div>

                  <div className="flex flex-col gap-1 border-t border-border/70 pt-2 font-mono text-[10px] text-muted-foreground">
                    <div className="flex items-center justify-between">
                      <span>Trigger / Toggle</span>
                      <span className="text-foreground">Key</span>
                    </div>
                    <div className="flex items-center justify-between">
                      <span>Instant Play / Stop</span>
                      <span className="text-foreground">Shift + Key</span>
                    </div>
                    <div className="flex items-center justify-between">
                      <span>Select Slot / Sample</span>
                      <span className="text-foreground">← ↑ ↓ →</span>
                    </div>
                    <div className="flex items-center justify-between">
                      <span>Toggle Stems (Selected)</span>
                      <span className="text-foreground">1–4 / D I V</span>
                    </div>
                    <div className="flex items-center justify-between">
                      <span>Play Selected / Stop All</span>
                      <span className="text-foreground">Space</span>
                    </div>
                    <div className="flex items-center justify-between">
                      <span>Remove Selected Sample</span>
                      <span className="text-foreground">Backspace</span>
                    </div>
                    <div className="flex items-center justify-between">
                      <span>Deselect Slot</span>
                      <span className="text-foreground">Esc</span>
                    </div>
                    <div className="flex items-center justify-between">
                      <span>Switch Page 1 / 2</span>
                      <span className="text-foreground">PgUp / PgDn</span>
                    </div>
                    <div className="mt-0.5 text-[9.5px] opacity-75">
                      Right-click any pad to assign a custom key.
                    </div>
                  </div>
                </div>
              </PopoverContent>
            </Popover>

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
                      <BarGridIcon className="size-3 text-primary" />
                    ) : (
                      <BarColumnsIcon className="size-3 text-primary" />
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
                  const Icon = count > 8 ? BarGridIcon : BarColumnsIcon;
                  return (
                    <SelectItem key={count} value={String(count)} className="font-mono text-xs">
                      <span className="flex flex-1 items-center gap-1.5">
                        <Icon className="size-3 text-muted-foreground" />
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

            {visibleLaneCount > 8 &&
              (() => {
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
        </div>

        {/* Keyboard Key-Learn overlay */}
        <div
          aria-hidden={!isKeyLearnOverlayActive || undefined}
          className={cn(
            "absolute inset-0 z-10 flex items-center justify-between gap-2 rounded-[11px] bg-sky-500/14 px-3 text-xs transition-opacity duration-150",
            isKeyLearnOverlayActive
              ? "pointer-events-auto opacity-100"
              : "pointer-events-none opacity-0"
          )}
        >
          {keyLearnState && (
            <>
              <div className="flex min-w-0 items-center gap-2 font-mono">
                <span className="inline-flex shrink-0 animate-pulse items-center rounded bg-sky-500/25 px-1.5 py-0.5 text-[10px] font-bold tracking-wider uppercase text-sky-200 ring-1 ring-sky-400/50">
                  Key Learn
                </span>
                <span className="truncate font-semibold text-foreground">
                  Press any key for Lane {keyLearnState.laneNumber} · Slot #
                  {keyLearnState.slotNumber}
                </span>
              </div>
              <div className="flex shrink-0 items-center gap-3 font-mono text-[10.5px] text-sky-200/85">
                <span className="hidden md:inline">Backspace: Unbind · Esc: Cancel</span>
                <button
                  type="button"
                  onClick={keyLearnState.onCancel}
                  className="cursor-pointer rounded border border-sky-400/45 bg-sky-500/20 px-2 py-0.5 text-[10px] font-bold text-sky-100 transition-colors hover:bg-sky-500/35"
                >
                  Cancel
                </button>
              </div>
            </>
          )}
        </div>

        {/* F1 Browse Mode overlay */}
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
                  Turn Knob: Select Slot · Push Knob: Load Sample · Stop 1–4: Stems (D/I/V/Full Mix)
                  · Browse: Exit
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

        {/* Keyboard Slot Selection overlay */}
        <div
          aria-hidden={!isKeyboardSelectOverlayActive || undefined}
          className={cn(
            "absolute inset-0 z-10 flex items-center justify-between gap-2 rounded-[11px] bg-emerald-500/12 px-3 text-xs transition-opacity duration-150",
            isKeyboardSelectOverlayActive
              ? "pointer-events-auto opacity-100"
              : "pointer-events-none opacity-0"
          )}
        >
          {keyboardSelectState && (
            <>
              <div className="flex min-w-0 items-center gap-2 font-mono">
                <span className="inline-flex shrink-0 items-center rounded bg-emerald-500/25 px-1.5 py-0.5 text-[10px] font-bold tracking-wider uppercase text-emerald-200 ring-1 ring-emerald-400/50">
                  Selected
                </span>
                <span className="shrink-0 font-semibold text-foreground">
                  L{keyboardSelectState.laneNumber} · #{keyboardSelectState.slotNumber}
                </span>
                <span className="truncate text-[11px] text-emerald-100/85">
                  {keyboardSelectState.isEmpty ? "Empty Slot" : keyboardSelectState.title}
                </span>
                {!keyboardSelectState.isEmpty && keyboardSelectState.availableStems.length > 0 && (
                  <div className="ml-1 flex shrink-0 items-center gap-1">
                    {keyboardSelectState.availableStems.map((stem) => {
                      const meta = STEM_META[stem];
                      const keyHint = STEM_SHORTCUT_KEYS[stem];
                      const isOn = keyboardSelectState.activeStems.includes(stem);
                      return (
                        <button
                          key={stem}
                          type="button"
                          onClick={(e) => keyboardSelectState.onToggleStem(stem, e.altKey)}
                          title={`${isOn ? "Turn OFF" : "Turn ON"} ${meta.label} stem — [${keyHint.digit}] or [${keyHint.letter}] (Alt to solo)`}
                          className={cn(
                            "inline-flex cursor-pointer items-center gap-1 rounded border px-1.5 py-0.5 font-mono text-[10px] font-bold leading-none transition-all",
                            isOn
                              ? "shadow-xs hover:brightness-115"
                              : "border-white/15 bg-black/25 text-zinc-500 opacity-65 line-through hover:border-white/30 hover:text-zinc-200 hover:opacity-95"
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
                          <span className="opacity-75">
                            {keyHint.digit}/{keyHint.letter}
                          </span>
                          <span>{meta.short}</span>
                        </button>
                      );
                    })}
                    {keyboardSelectState.availableStems.length > 1 &&
                      keyboardSelectState.activeStems.length <
                        keyboardSelectState.availableStems.length && (
                        <button
                          type="button"
                          onClick={keyboardSelectState.onFullMix}
                          title="Enable all stem lanes — press [4]"
                          className="inline-flex cursor-pointer items-center gap-1 rounded border border-emerald-400/40 bg-emerald-500/15 px-1.5 py-0.5 font-mono text-[10px] font-bold leading-none text-emerald-200 transition-colors hover:bg-emerald-500/30"
                        >
                          <span className="opacity-75">4</span>
                          <span>ALL</span>
                        </button>
                      )}
                  </div>
                )}
              </div>
              <div className="flex shrink-0 items-center gap-2 font-mono text-[10.5px] text-emerald-200/85">
                <span className="hidden lg:inline">
                  {keyboardSelectState.isEmpty
                    ? "Arrows: Move · Enter/Space: Load Sample"
                    : "Arrows: Move · 1–4 / D I V: Stems · ⌫ Remove · Shift+Space: Instant"}
                </span>
                <button
                  type="button"
                  onClick={keyboardSelectState.onTrigger}
                  className="cursor-pointer rounded border border-emerald-400/50 bg-emerald-500/20 px-2 py-0.5 text-[10px] font-bold text-emerald-100 transition-colors hover:bg-emerald-500/35"
                >
                  {keyboardSelectState.isEmpty
                    ? "Enter · Load"
                    : keyboardSelectState.isPlaying
                      ? "Space · Stop"
                      : keyboardSelectState.isQueued
                        ? "Space · Cancel"
                        : "Space · Start"}
                </button>
                <button
                  type="button"
                  onClick={keyboardSelectState.onDeselect}
                  className="cursor-pointer rounded border border-white/20 bg-white/10 px-2 py-0.5 text-[10px] font-bold text-foreground transition-colors hover:bg-white/20"
                >
                  Esc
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

      {/* Right-click context menu for Sample Set pills */}
      <DropdownMenu
        open={Boolean(setContextMenuTarget && setContextMenuAnchor)}
        onOpenChange={(open) => {
          if (!open) setSetContextMenu(null);
        }}
      >
        {setContextMenuTarget && setContextMenuAnchor && (
          <DropdownMenuContent
            anchor={setContextMenuAnchor}
            align="start"
            side="bottom"
            sideOffset={4}
            className="min-w-48"
            onContextMenu={(e) => e.preventDefault()}
          >
            <DropdownMenuItem
              onClick={() => {
                const target = setContextMenuTarget;
                setSetContextMenu(null);
                void handleLoadSet(target, true);
              }}
            >
              {setContextMenuTarget.id === activeSetId ? (
                <>
                  <RotateCcw className="size-3.5" />
                  Reload Saved Version
                </>
              ) : (
                <>
                  <Disc3 className="size-3.5" />
                  Load Sample Set
                </>
              )}
            </DropdownMenuItem>
            <DropdownMenuItem
              onClick={() => {
                const target = setContextMenuTarget;
                setSetContextMenu(null);
                void handleUpdateSet(target);
              }}
            >
              <Save className="size-3.5" />
              Overwrite with Current Bank
            </DropdownMenuItem>
            <DropdownMenuItem
              onClick={() => {
                const target = setContextMenuTarget;
                setSetContextMenu(null);
                handleOpenRename(target);
              }}
            >
              <Pencil className="size-3.5" />
              Rename…
            </DropdownMenuItem>
            <DropdownMenuSeparator />
            {setContextMenuTarget.published_url && (
              <DropdownMenuItem
                onClick={async () => {
                  const url = setContextMenuTarget.published_url!;
                  setSetContextMenu(null);
                  try {
                    await navigator.clipboard.writeText(url);
                    onNotify("Copied Sample Set share link!");
                  } catch {
                    onNotify(url);
                  }
                }}
              >
                <Link2 className="size-3.5 text-emerald-400" />
                Copy Share Link
              </DropdownMenuItem>
            )}
            <DropdownMenuItem
              onClick={() => {
                const target = setContextMenuTarget;
                setSetContextMenu(null);
                setShareTargetId(target.id);
              }}
            >
              <Share2 className="size-3.5 text-emerald-400" />
              {setContextMenuTarget.published_url ? "Manage Online Share…" : "Share Online…"}
            </DropdownMenuItem>
            <DropdownMenuSeparator />
            <DropdownMenuItem
              variant="destructive"
              onClick={() => {
                const target = setContextMenuTarget;
                setSetContextMenu(null);
                void handleDeleteSet(target);
              }}
            >
              <Trash2 className="size-3.5" />
              Delete Set
            </DropdownMenuItem>
          </DropdownMenuContent>
        )}
      </DropdownMenu>

      {/* Manage Sample Sets Dialog */}
      <Dialog open={manageOpen} onOpenChange={setManageOpen}>
        <DialogContent className="sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>Sample Sets</DialogTitle>
            <DialogDescription>
              Save, organize, and swap all 16 Sample Bank lanes, Master BPM &amp; Camelot Key to
              jump between songs.
            </DialogDescription>
          </DialogHeader>

          <div className="flex min-w-0 gap-2">
            <Input
              className="min-w-0 flex-1"
              placeholder="New Sample Set name (e.g. Friday Peak Hour)..."
              value={manageSetName}
              onChange={(e) => setManageSetName(e.target.value)}
              onKeyDown={async (e) => {
                if (e.key === "Enter" && manageSetName.trim()) {
                  const saved = await handleSaveNewSet(manageSetName);
                  if (saved) setManageSetName("");
                }
              }}
            />
            <Button
              disabled={!manageSetName.trim() || saving}
              onClick={async () => {
                const saved = await handleSaveNewSet(manageSetName);
                if (saved) setManageSetName("");
              }}
              className="shrink-0 gap-1.5"
            >
              <Save className="size-3.5" />
              Save
            </Button>
          </div>

          <div className="flex min-w-0 items-center justify-between gap-2 rounded-lg border border-emerald-500/25 bg-emerald-500/[0.06] px-2.5 py-2">
            <span className="min-w-0 text-[11px] text-emerald-200/90">
              Have a Sample Set share URL from another DJ?
            </span>
            <Button
              size="xs"
              variant="outline"
              onClick={() => {
                setManageOpen(false);
                setImportSetOpen(true);
              }}
              className="shrink-0 gap-1.5 border-emerald-500/40 bg-emerald-500/10 text-emerald-200 hover:bg-emerald-500/20 hover:text-emerald-100"
            >
              <Download className="size-3" />
              Import from URL
            </Button>
          </div>

          <ScrollArea className="max-h-72 pr-2">
            <div className="flex flex-col gap-2">
              {sets.length === 0 ? (
                <div className="rounded-lg border border-dashed border-border p-4 text-center text-xs text-muted-foreground">
                  No saved Sample Sets yet. Load samples into the bank and save a set to start
                  swapping between songs!
                </div>
              ) : (
                sets.map((s) => {
                  const isActive = s.id === activeSetId;
                  const sampleCount = setCountsById.get(s.id) ?? 0;
                  return (
                    <div
                      key={s.id}
                      className={cn(
                        "flex min-w-0 items-center gap-2 rounded-lg border p-2.5 transition-colors",
                        isActive
                          ? "border-primary/60 bg-primary/10"
                          : "border-border bg-card"
                      )}
                    >
                      <div className="min-w-0 flex-1">
                        <div className="flex min-w-0 items-center gap-1.5">
                          <span className="truncate text-xs font-semibold text-foreground">
                            {s.name}
                          </span>
                          {isActive && (
                            <Badge variant="secondary" className="h-4 shrink-0 px-1.5 text-[10px]">
                              Active
                            </Badge>
                          )}
                          {s.published_url && (
                            <Badge
                              variant="outline"
                              className="h-4 shrink-0 border-emerald-500/40 bg-emerald-500/15 px-1.5 text-[9.5px] text-emerald-300"
                            >
                              Shared
                            </Badge>
                          )}
                        </div>
                        <div className="truncate font-mono text-[11px] text-muted-foreground">
                          {s.master_bpm.toFixed(1)} BPM · {s.master_camelot} · {sampleCount}{" "}
                          {sampleCount === 1 ? "sample" : "samples"}
                        </div>
                      </div>
                      <div className="flex shrink-0 items-center gap-1">
                        <Button
                          size="xs"
                          variant={isActive ? "secondary" : "default"}
                          disabled={loadingSetId !== null}
                          onClick={() => void handleLoadSet(s, true)}
                        >
                          {isActive ? "Reload" : "Load"}
                        </Button>
                        <Button
                          size="icon-xs"
                          variant="ghost"
                          aria-label={`Share ${s.name} online`}
                          title={s.published_url ? "Manage online share / copy link" : "Share online with URL"}
                          onClick={() => setShareTargetId(s.id)}
                          className={cn(s.published_url && "text-emerald-400 hover:text-emerald-300")}
                        >
                          <Share2 className="size-3" />
                        </Button>
                        <Button
                          size="icon-xs"
                          variant="ghost"
                          aria-label={`Overwrite ${s.name} with current bank`}
                          title="Overwrite with current bank"
                          disabled={saving}
                          onClick={() => void handleUpdateSet(s)}
                        >
                          <Save className="size-3" />
                        </Button>
                        <Button
                          size="icon-xs"
                          variant="ghost"
                          aria-label={`Rename ${s.name}`}
                          title="Rename"
                          onClick={() => handleOpenRename(s)}
                        >
                          <Pencil className="size-3" />
                        </Button>
                        <Button
                          size="icon-xs"
                          variant="destructive"
                          aria-label={`Delete ${s.name}`}
                          onClick={() => void handleDeleteSet(s)}
                        >
                          <Trash2 className="size-3" />
                        </Button>
                      </div>
                    </div>
                  );
                })
              )}
            </div>
          </ScrollArea>
        </DialogContent>
      </Dialog>

      {/* Rename Sample Set Dialog */}
      <Dialog
        open={renameTarget !== null}
        onOpenChange={(open) => {
          if (!open) setRenameTarget(null);
        }}
      >
        <DialogContent className="sm:max-w-sm">
          <DialogHeader>
            <DialogTitle>Rename Sample Set</DialogTitle>
            <DialogDescription>
              Choose a new name for “{renameTarget?.name ?? ""}”.
            </DialogDescription>
          </DialogHeader>
          <div className="flex gap-2">
            <Input
              ref={renameInputRef}
              autoFocus
              value={renameValue}
              onChange={(e) => setRenameValue(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  void handleSubmitRename();
                }
              }}
              placeholder="Sample Set name..."
            />
            <Button
              disabled={!renameValue.trim()}
              onClick={() => void handleSubmitRename()}
              className="shrink-0"
            >
              Rename
            </Button>
          </div>
        </DialogContent>
      </Dialog>
      {/* Share Sample Set Online Dialog */}
      <ShareSampleSetDialog
        set={shareTarget}
        open={shareTarget !== null}
        onOpenChange={(open) => {
          if (!open) setShareTargetId(null);
        }}
        onSetsChanged={onSetsChanged}
        onNotify={onNotify}
      />

      {/* Import Sample Set from URL Dialog */}
      <ImportSampleSetDialog
        open={importSetOpen}
        onOpenChange={setImportSetOpen}
        onImported={(installed, loadedIntoBank) => {
          onSetsChanged();
          if (loadedIntoBank) {
            onActiveSetChange(installed.id);
            onNotify(
              `Imported & loaded "${installed.name}" (${installed.master_bpm.toFixed(1)} BPM · ${installed.master_camelot})`
            );
          } else {
            onNotify(`Imported Sample Set "${installed.name}"!`);
          }
        }}
        onNotify={onNotify}
      />
    </>
  );
});
