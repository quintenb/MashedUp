import crypto from "crypto";
import { del, list, put } from "@vercel/blob";
import type {
  PackManifest,
  PackSummary,
  StoredPackCatalogEntry,
} from "./types";

const PACK_ID_RE = /^[a-zA-Z0-9_-]{4,64}$/;

export function isValidPackId(id: string): boolean {
  return PACK_ID_RE.test(id);
}

export function sha256Hex(value: string): string {
  return crypto.createHash("sha256").update(value).digest("hex");
}

export function tokensMatch(rawToken: string, expectedHash: string): boolean {
  if (!rawToken || !expectedHash) return false;
  const candidate = sha256Hex(rawToken);
  const a = Buffer.from(candidate, "hex");
  const b = Buffer.from(expectedHash, "hex");
  if (a.length !== b.length) return false;
  return crypto.timingSafeEqual(a, b);
}

export function toPublicSummary(entry: StoredPackCatalogEntry): PackSummary {
  const {
    delete_token_hash: _hash,
    manifest_url: _manifestUrl,
    ...summary
  } = entry;
  return summary;
}

export function buildCatalogEntry(
  manifest: PackManifest,
  manifestUrl: string,
  deleteTokenHash: string,
  existingInstalls = 0
): StoredPackCatalogEntry {
  const bpms = manifest.tracks
    .map((t) => t.avg_bpm)
    .filter((v): v is number => typeof v === "number" && Number.isFinite(v) && v > 0);

  const keysSet = new Set<string>();
  let totalLoops = 0;
  let totalSizeBytes = 0;

  const tracksPreview = manifest.tracks.map((t) => {
    if (t.camelot_key) keysSet.add(t.camelot_key.toUpperCase());
    const visibleLoops = t.loops.filter((l) => !l.is_hidden).length;
    totalLoops += visibleLoops;
    for (const s of t.stems) {
      totalSizeBytes += Math.max(0, Number(s.size_bytes) || 0);
    }
    return {
      track_key: t.track_key,
      title: t.title,
      artist: t.artist ?? null,
      avg_bpm: t.avg_bpm ?? null,
      camelot_key: t.camelot_key ?? null,
      duration_sec: t.duration_sec ?? 0,
      loop_count: visibleLoops,
      artwork_url: t.artwork_url ?? null,
    };
  });

  return {
    id: manifest.id,
    name: manifest.name,
    author: manifest.author,
    description: manifest.description,
    tags: manifest.tags,
    version: manifest.version || "1.0.0",
    accent_color: manifest.accent_color ?? null,
    cover_url: manifest.cover_url ?? null,
    track_count: manifest.tracks.length,
    loop_count: totalLoops,
    bpm_min: bpms.length > 0 ? Math.min(...bpms) : null,
    bpm_max: bpms.length > 0 ? Math.max(...bpms) : null,
    camelot_keys: Array.from(keysSet).sort(),
    total_size_bytes: totalSizeBytes,
    installs: existingInstalls,
    created_at: manifest.created_at,
    updated_at: manifest.updated_at,
    tracks_preview: tracksPreview,
    delete_token_hash: deleteTokenHash,
    manifest_url: manifestUrl,
  };
}

async function fetchJsonBlob<T>(url: string): Promise<T | null> {
  try {
    const res = await fetch(url, { cache: "no-store" });
    if (!res.ok) return null;
    return (await res.json()) as T;
  } catch {
    return null;
  }
}

export async function getRawCatalogEntry(
  id: string
): Promise<StoredPackCatalogEntry | null> {
  if (!isValidPackId(id)) return null;
  const pathname = `catalog/packs/${id}.json`;
  const { blobs } = await list({ prefix: pathname, limit: 5 });
  const exact = blobs.find((b) => b.pathname === pathname);
  if (!exact) return null;
  return fetchJsonBlob<StoredPackCatalogEntry>(exact.url);
}

export async function getPackManifest(id: string): Promise<PackManifest | null> {
  if (!isValidPackId(id)) return null;
  const pathname = `packs/${id}/manifest.json`;
  const { blobs } = await list({ prefix: pathname, limit: 5 });
  const exact = blobs.find((b) => b.pathname === pathname);
  if (!exact) return null;
  return fetchJsonBlob<PackManifest>(exact.url);
}

export async function listPublishedPacks(query?: string): Promise<PackSummary[]> {
  const allBlobs: { pathname: string; url: string }[] = [];
  let cursor: string | undefined;

  do {
    const page = await list({
      prefix: "catalog/packs/",
      limit: 200,
      cursor,
    });
    for (const b of page.blobs) {
      if (b.pathname.endsWith(".json")) {
        allBlobs.push({ pathname: b.pathname, url: b.url });
      }
    }
    cursor = page.hasMore ? page.cursor : undefined;
  } while (cursor);

  const rawEntries = await Promise.all(
    allBlobs.map((b) => fetchJsonBlob<StoredPackCatalogEntry>(b.url))
  );

  let summaries = rawEntries
    .filter((e): e is StoredPackCatalogEntry => Boolean(e && e.id && e.name))
    .map(toPublicSummary);

  const q = query?.trim().toLowerCase();
  if (q) {
    summaries = summaries.filter((p) => {
      if (p.name.toLowerCase().includes(q)) return true;
      if (p.author.toLowerCase().includes(q)) return true;
      if (p.description.toLowerCase().includes(q)) return true;
      if (p.tags.some((t) => t.toLowerCase().includes(q))) return true;
      if (p.camelot_keys.some((k) => k.toLowerCase().includes(q))) return true;
      if (
        p.tracks_preview.some(
          (t) =>
            t.title.toLowerCase().includes(q) ||
            (t.artist?.toLowerCase().includes(q) ?? false)
        )
      ) {
        return true;
      }
      return false;
    });
  }

  summaries.sort((a, b) =>
    (b.updated_at || b.created_at || "").localeCompare(
      a.updated_at || a.created_at || ""
    )
  );

  return summaries;
}

export async function savePackManifest(
  manifest: PackManifest,
  deleteTokenHash: string,
  existingInstalls = 0
): Promise<StoredPackCatalogEntry> {
  const manifestBlob = await put(
    `packs/${manifest.id}/manifest.json`,
    JSON.stringify(manifest, null, 2),
    {
      access: "public",
      addRandomSuffix: false,
      allowOverwrite: true,
      contentType: "application/json",
      cacheControlMaxAge: 60,
    }
  );

  const catalogEntry = buildCatalogEntry(
    manifest,
    manifestBlob.url,
    deleteTokenHash,
    existingInstalls
  );

  await put(
    `catalog/packs/${manifest.id}.json`,
    JSON.stringify(catalogEntry, null, 2),
    {
      access: "public",
      addRandomSuffix: false,
      allowOverwrite: true,
      contentType: "application/json",
      cacheControlMaxAge: 30,
    }
  );

  return catalogEntry;
}

export async function incrementPackInstalls(id: string): Promise<number | null> {
  const existing = await getRawCatalogEntry(id);
  if (!existing) return null;
  const updated: StoredPackCatalogEntry = {
    ...existing,
    installs: (existing.installs || 0) + 1,
  };
  await put(
    `catalog/packs/${id}.json`,
    JSON.stringify(updated, null, 2),
    {
      access: "public",
      addRandomSuffix: false,
      allowOverwrite: true,
      contentType: "application/json",
      cacheControlMaxAge: 30,
    }
  );
  return updated.installs;
}

export async function deletePackCompletely(id: string): Promise<number> {
  const urlsToDelete: string[] = [];
  for (const prefix of [`packs/${id}/`, `catalog/packs/${id}.json`]) {
    let cursor: string | undefined;
    do {
      const page = await list({ prefix, limit: 200, cursor });
      for (const b of page.blobs) {
        urlsToDelete.push(b.url);
      }
      cursor = page.hasMore ? page.cursor : undefined;
    } while (cursor);
  }
  if (urlsToDelete.length > 0) {
    await del(urlsToDelete);
  }
  return urlsToDelete.length;
}
