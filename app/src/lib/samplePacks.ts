import type { SamplePackDto } from "@/types";

const RECENT_PACKS_STORAGE_KEY = "mashedup.recentSamplePacks.v1";

export const SAMPLE_PACK_ACCENT_SWATCHES: Record<string, string> = {
  blue: "#3b82f6",
  purple: "#a855f7",
  teal: "#14b8a6",
  amber: "#f59e0b",
  rose: "#f43f5e",
  indigo: "#6366f1",
};

export function getSamplePackAccentHex(accentColor: string | null | undefined): string {
  if (!accentColor) return SAMPLE_PACK_ACCENT_SWATCHES.blue;
  if (accentColor.startsWith("#")) return accentColor;
  return SAMPLE_PACK_ACCENT_SWATCHES[accentColor] ?? SAMPLE_PACK_ACCENT_SWATCHES.blue;
}

function readLocalRecentMap(): Record<string, number> {
  try {
    const raw = window.localStorage.getItem(RECENT_PACKS_STORAGE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw);
    if (parsed && typeof parsed === "object") {
      const out: Record<string, number> = {};
      for (const [k, v] of Object.entries(parsed as Record<string, unknown>)) {
        if (typeof v === "number" && Number.isFinite(v) && v > 0) {
          out[k] = v;
        }
      }
      return out;
    }
  } catch {
    // Ignore storage errors
  }
  return {};
}

export function recordRecentSamplePack(packId: string): void {
  try {
    const map = readLocalRecentMap();
    map[packId] = Date.now();
    // Keep at most 40 entries in localStorage
    const entries = Object.entries(map)
      .sort((a, b) => b[1] - a[1])
      .slice(0, 40);
    window.localStorage.setItem(RECENT_PACKS_STORAGE_KEY, JSON.stringify(Object.fromEntries(entries)));
  } catch {
    // Ignore storage errors
  }
}

function parseIsoMs(iso: string | null | undefined): number {
  if (!iso) return 0;
  const ms = Date.parse(iso);
  return Number.isFinite(ms) ? ms : 0;
}

export interface PartitionedSamplePacks {
  recents: SamplePackDto[];
  others: SamplePackDto[];
}

/**
 * Partition sample packs into a "Recents" section on top (most recently added-to / updated first)
 * and the remaining packs sorted alphabetically below, with zero duplicate entries.
 */
export function partitionSamplePacksForMenu(
  packs: readonly SamplePackDto[],
  maxRecents = 4
): PartitionedSamplePacks {
  if (packs.length === 0) {
    return { recents: [], others: [] };
  }
  const localMap = readLocalRecentMap();

  const scored = packs.map((pack) => {
    const directMs = Math.max(localMap[pack.id] ?? 0, parseIsoMs(pack.last_added_at));
    const fallbackMs = Math.max(parseIsoMs(pack.updated_at), parseIsoMs(pack.created_at));
    return {
      pack,
      hasDirect: directMs > 0,
      directMs,
      fallbackMs,
    };
  });

  scored.sort((a, b) => {
    if (a.hasDirect !== b.hasDirect) return a.hasDirect ? -1 : 1;
    if (a.directMs !== b.directMs) return b.directMs - a.directMs;
    if (a.fallbackMs !== b.fallbackMs) return b.fallbackMs - a.fallbackMs;
    return a.pack.name.localeCompare(b.pack.name, undefined, { sensitivity: "base" });
  });

  const recentsCount = Math.min(Math.max(1, maxRecents), scored.length);
  const recents = scored.slice(0, recentsCount).map((s) => s.pack);
  const others = scored
    .slice(recentsCount)
    .map((s) => s.pack)
    .sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: "base" }));

  return { recents, others };
}

/**
 * Check whether an individual sample (`loopId`) is already included in `pack`
 * (either directly in `pack.loop_ids` or via its parent track in `pack.track_ids`).
 */
export function isSampleInPack(
  pack: SamplePackDto,
  loopId: string,
  trackId?: string | null
): boolean {
  if (pack.loop_ids?.includes(loopId)) return true;
  if (trackId && pack.track_ids?.includes(trackId)) return true;
  return false;
}

/**
 * Check whether an entire track (`trackId`) is already linked as a whole track in `pack`.
 */
export function isTrackInPack(pack: SamplePackDto, trackId: string): boolean {
  return Boolean(pack.track_ids?.includes(trackId));
}
