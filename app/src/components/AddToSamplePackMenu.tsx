import React, { useEffect, useMemo, useState } from "react";
import { Check, Clock, Loader2, Package, PackagePlus, Plus } from "lucide-react";
import { api } from "@/api";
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
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
} from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  SAMPLE_PACK_ACCENT_SWATCHES,
  getSamplePackAccentHex,
  isSampleInPack,
  isTrackInPack,
  partitionSamplePacksForMenu,
  recordRecentSamplePack,
} from "@/lib/samplePacks";
import { cn } from "@/lib/utils";
import type { SamplePackDto } from "@/types";

export type AddToSamplePackTarget =
  | {
      kind: "loop";
      loopId: string;
      trackId?: string | null;
      label: string;
    }
  | {
      kind: "track";
      trackId: string;
      label: string;
    };

type QuickCreateListener = (target: AddToSamplePackTarget) => void;
const quickCreateListeners = new Set<QuickCreateListener>();

export function openQuickCreateSamplePack(target: AddToSamplePackTarget): void {
  for (const listener of quickCreateListeners) {
    listener(target);
  }
}

export async function addTargetToSamplePack(
  pack: SamplePackDto,
  target: AddToSamplePackTarget,
  opts: {
    onRefreshLibrary?: () => void;
    onNotify?: (msg: string) => void;
  }
): Promise<boolean> {
  const { onRefreshLibrary, onNotify } = opts;
  try {
    if (target.kind === "loop") {
      if (isSampleInPack(pack, target.loopId, target.trackId)) {
        onNotify?.(`“${target.label}” is already in “${pack.name}”`);
        return false;
      }
      const res = await api.addLoopsToSamplePack(pack.id, [target.loopId]);
      if (res.added_loop_ids.length === 0) {
        onNotify?.(`“${target.label}” is already in “${pack.name}”`);
        return false;
      }
      recordRecentSamplePack(pack.id);
      onRefreshLibrary?.();
      onNotify?.(`Added “${target.label}” to “${pack.name}”`);
      return true;
    } else {
      if (isTrackInPack(pack, target.trackId)) {
        onNotify?.(`“${target.label}” is already in “${pack.name}”`);
        return false;
      }
      await api.addTracksToSamplePack(pack.id, [target.trackId]);
      recordRecentSamplePack(pack.id);
      onRefreshLibrary?.();
      onNotify?.(`Added “${target.label}” to “${pack.name}”`);
      return true;
    }
  } catch (err) {
    onNotify?.(`Failed to add to pack: ${String(err)}`);
    return false;
  }
}

interface AddToSamplePackSubMenuProps {
  target: AddToSamplePackTarget;
  samplePacks: readonly SamplePackDto[];
  onRefreshLibrary?: () => void;
  onNotify?: (msg: string) => void;
  onAfterSelect?: () => void;
  /** Optional custom trigger label (defaults to "Add to Sample Pack"). */
  triggerLabel?: string;
}

export const AddToSamplePackSubMenu: React.FC<AddToSamplePackSubMenuProps> = ({
  target,
  samplePacks,
  onRefreshLibrary,
  onNotify,
  onAfterSelect,
  triggerLabel = "Add to Sample Pack",
}) => {
  const { recents, others } = useMemo(
    () => partitionSamplePacksForMenu(samplePacks, 4),
    [samplePacks]
  );

  const checkAlreadyIn = (pack: SamplePackDto): boolean =>
    target.kind === "loop"
      ? isSampleInPack(pack, target.loopId, target.trackId)
      : isTrackInPack(pack, target.trackId);

  const renderPackItem = (pack: SamplePackDto) => {
    const alreadyIn = checkAlreadyIn(pack);
    const accent = getSamplePackAccentHex(pack.accent_color);
    return (
      <DropdownMenuItem
        key={pack.id}
        disabled={alreadyIn}
        onClick={() => {
          onAfterSelect?.();
          void addTargetToSamplePack(pack, target, { onRefreshLibrary, onNotify });
        }}
        className="flex items-center gap-2 py-1.5"
      >
        {alreadyIn ? (
          <Check className="size-3.5 shrink-0 text-emerald-400" />
        ) : (
          <Package className="size-3.5 shrink-0" style={{ color: accent }} />
        )}
        <span className="min-w-0 flex-1 truncate">{pack.name}</span>
        {alreadyIn ? (
          <span className="shrink-0 rounded bg-emerald-500/15 px-1.5 py-0.5 font-mono text-[9.5px] font-semibold text-emerald-300">
            Added
          </span>
        ) : (
          <span className="shrink-0 font-mono text-[10px] text-muted-foreground">
            {pack.loop_count}
          </span>
        )}
      </DropdownMenuItem>
    );
  };

  return (
    <DropdownMenuSub>
      <DropdownMenuSubTrigger>
        <PackagePlus className="size-3.5 text-amber-400" />
        <span>{triggerLabel}</span>
      </DropdownMenuSubTrigger>
      <DropdownMenuSubContent className="min-w-[232px] max-w-[290px]">
        {samplePacks.length === 0 ? (
          <div className="px-2 py-2 text-[11px] text-muted-foreground">
            No sample packs yet
          </div>
        ) : (
          <>
            <DropdownMenuGroup>
              <DropdownMenuLabel className="flex items-center gap-1.5">
                <Clock className="size-3 text-sky-400" />
                <span>Recents</span>
              </DropdownMenuLabel>
              {recents.map(renderPackItem)}
            </DropdownMenuGroup>

            {others.length > 0 && (
              <>
                <DropdownMenuSeparator />
                <DropdownMenuGroup>
                  <DropdownMenuLabel>My Sample Packs</DropdownMenuLabel>
                  {others.map(renderPackItem)}
                </DropdownMenuGroup>
              </>
            )}
          </>
        )}

        <DropdownMenuSeparator />
        <DropdownMenuItem
          onClick={() => {
            onAfterSelect?.();
            openQuickCreateSamplePack(target);
          }}
        >
          <Plus className="size-3.5 text-sky-400" />
          <span>New Sample Pack…</span>
        </DropdownMenuItem>
      </DropdownMenuSubContent>
    </DropdownMenuSub>
  );
};

interface QuickCreateSamplePackDialogProps {
  onRefreshLibrary: () => void;
  onNotify: (msg: string) => void;
}

const ACCENT_IDS = Object.keys(SAMPLE_PACK_ACCENT_SWATCHES);

export const QuickCreateSamplePackDialog: React.FC<QuickCreateSamplePackDialogProps> = ({
  onRefreshLibrary,
  onNotify,
}) => {
  const [target, setTarget] = useState<AddToSamplePackTarget | null>(null);
  const [name, setName] = useState("");
  const [accent, setAccent] = useState("blue");
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    const handler: QuickCreateListener = (next) => {
      setTarget(next);
      setName("");
      setAccent("blue");
      setSaving(false);
    };
    quickCreateListeners.add(handler);
    return () => {
      quickCreateListeners.delete(handler);
    };
  }, []);

  const handleSubmit = async (e?: React.FormEvent) => {
    e?.preventDefault();
    if (!target || !name.trim() || saving) return;
    setSaving(true);
    try {
      const created = await api.createSamplePack({
        name: name.trim(),
        accent_color: accent,
        track_ids: target.kind === "track" ? [target.trackId] : [],
        loop_ids: target.kind === "loop" ? [target.loopId] : [],
      });
      recordRecentSamplePack(created.id);
      onRefreshLibrary();
      onNotify(`Created “${created.name}” and added “${target.label}”`);
      setTarget(null);
    } catch (err) {
      onNotify(`Could not create sample pack: ${String(err)}`);
    } finally {
      setSaving(false);
    }
  };

  return (
    <Dialog open={target !== null} onOpenChange={(open) => !open && setTarget(null)}>
      <DialogContent className="sm:max-w-sm">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <PackagePlus className="size-4 text-amber-400" />
            New Sample Pack
          </DialogTitle>
          <DialogDescription>
            {target
              ? `Create a new pack and add “${target.label}” to it.`
              : "Create a new sample pack."}
          </DialogDescription>
        </DialogHeader>

        <form onSubmit={(e) => void handleSubmit(e)} className="grid gap-3">
          <div className="space-y-1.5">
            <Label htmlFor="quick-pack-name" className="text-xs">
              Pack Name
            </Label>
            <Input
              id="quick-pack-name"
              autoFocus
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder="e.g. Festival Vocals, Tech House Drums…"
              className="h-8 text-xs"
            />
          </div>

          <div className="flex items-center gap-2">
            <Label className="text-xs">Accent</Label>
            <div className="flex items-center gap-1.5">
              {ACCENT_IDS.map((id) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => setAccent(id)}
                  aria-label={`Accent ${id}`}
                  className={cn(
                    "size-5 rounded-full transition-transform hover:scale-110",
                    accent === id && "ring-2 ring-white ring-offset-2 ring-offset-popover"
                  )}
                  style={{ backgroundColor: SAMPLE_PACK_ACCENT_SWATCHES[id] }}
                />
              ))}
            </div>
          </div>

          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => setTarget(null)}
            >
              Cancel
            </Button>
            <Button
              type="submit"
              size="sm"
              disabled={!name.trim() || saving}
              className="gap-1.5"
            >
              {saving && <Loader2 className="size-3.5 animate-spin" />}
              Create &amp; Add
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
};
