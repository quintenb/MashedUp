import crypto from "crypto";
import { del, list, put } from "@vercel/blob";
import type {
  PackManifest,
  PackSummary,
  SetManifest,
  SetSamplePreview,
  SetSummary,
  StoredPackCatalogEntry,
  StoredSetCatalogEntry,
} from "./types";
import { isValidPackId } from "./validation";

export { isValidPackId };

export class BlobStorageError extends Error {
  readonly cause?: unknown;

  constructor(message: string, cause?: unknown) {
    super(message);
    this.name = "BlobStorageError";
    this.cause = cause;
  }
}

export class BlobConflictError extends Error {
  readonly cause?: unknown;

  constructor(message: string, cause?: unknown) {
    super(message);
    this.name = "BlobConflictError";
    this.cause = cause;
  }
}

function isAlreadyExistsError(err: unknown): boolean {
  const msg = err instanceof Error ? err.message : String(err ?? "");
  return /already exists|overwrite/i.test(msg);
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

function buildCacheBustedUrl(url: string, uploadedAt?: Date): string {
  const sep = url.includes("?") ? "&" : "?";
  const version = uploadedAt instanceof Date ? uploadedAt.getTime() : 0;
  return `${url}${sep}v=${version}&_t=${Date.now()}`;
}

async function fetchJsonBlobStrict<T>(
  url: string,
  uploadedAt?: Date,
  label = "blob"
): Promise<T> {
  let res: Response;
  try {
    res = await fetch(buildCacheBustedUrl(url, uploadedAt), {
      cache: "no-store",
    });
  } catch (err) {
    throw new BlobStorageError(`Network error fetching ${label}`, err);
  }

  if (!res.ok) {
    throw new BlobStorageError(
      `Failed to fetch ${label}: HTTP ${res.status}`
    );
  }

  try {
    const data = (await res.json()) as unknown;
    if (!data || typeof data !== "object") {
      throw new BlobStorageError(`Invalid JSON payload for ${label}`);
    }
    return data as T;
  } catch (err) {
    if (err instanceof BlobStorageError) throw err;
    throw new BlobStorageError(`Failed to parse JSON for ${label}`, err);
  }
}

async function fetchJsonBlobOptional<T>(
  url: string,
  uploadedAt?: Date
): Promise<T | null> {
  try {
    return await fetchJsonBlobStrict<T>(url, uploadedAt);
  } catch {
    return null;
  }
}

async function findExactBlob(pathname: string) {
  try {
    const { blobs } = await list({ prefix: pathname, limit: 5 });
    return blobs.find((b) => b.pathname === pathname) ?? null;
  } catch (err) {
    throw new BlobStorageError(`Failed to query blob index for ${pathname}`, err);
  }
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
  const tracks = Array.isArray(manifest.tracks) ? manifest.tracks : [];
  const bpms = tracks
    .map((t) => t.avg_bpm)
    .filter((v): v is number => typeof v === "number" && Number.isFinite(v) && v > 0);

  const keysSet = new Set<string>();
  let totalLoops = 0;
  let totalSizeBytes = 0;

  const tracksPreview = tracks.map((t) => {
    if (t.camelot_key) keysSet.add(t.camelot_key.toUpperCase());
    const loops = Array.isArray(t.loops) ? t.loops : [];
    const stems = Array.isArray(t.stems) ? t.stems : [];
    const visibleLoops = loops.filter((l) => !l.is_hidden).length;
    totalLoops += visibleLoops;
    for (const s of stems) {
      totalSizeBytes += Math.max(0, Number(s.size_bytes) || 0);
    }
    for (const lp of loops) {
      if (Array.isArray(lp.clip_stems)) {
        for (const cs of lp.clip_stems) {
          totalSizeBytes += Math.max(0, Number(cs.size_bytes) || 0);
        }
      }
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
    tags: Array.isArray(manifest.tags) ? manifest.tags : [],
    version: (manifest.version ?? "").trim() || "1.0.0",
    accent_color: manifest.accent_color ?? null,
    cover_url: manifest.cover_url ?? null,
    track_count: tracks.length,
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

export async function getRawCatalogEntry(
  id: string
): Promise<StoredPackCatalogEntry | null> {
  if (!isValidPackId(id)) return null;
  const pathname = `catalog/packs/${id}.json`;
  const exact = await findExactBlob(pathname);
  if (!exact) return null;
  return fetchJsonBlobStrict<StoredPackCatalogEntry>(
    exact.url,
    exact.uploadedAt,
    pathname
  );
}

export async function getPackManifest(id: string): Promise<PackManifest | null> {
  if (!isValidPackId(id)) return null;
  const pathname = `packs/${id}/manifest.json`;
  const exact = await findExactBlob(pathname);
  if (!exact) return null;
  return fetchJsonBlobStrict<PackManifest>(
    exact.url,
    exact.uploadedAt,
    pathname
  );
}

export async function listPublishedPacks(query?: string): Promise<PackSummary[]> {
  const allBlobs: { pathname: string; url: string; uploadedAt: Date }[] = [];
  let cursor: string | undefined;

  do {
    const page = await list({
      prefix: "catalog/packs/",
      limit: 200,
      cursor,
    });
    for (const b of page.blobs) {
      if (b.pathname.endsWith(".json")) {
        allBlobs.push({
          pathname: b.pathname,
          url: b.url,
          uploadedAt: b.uploadedAt,
        });
      }
    }
    cursor = page.hasMore ? page.cursor : undefined;
  } while (cursor);

  const rawEntries = await Promise.all(
    allBlobs.map((b) =>
      fetchJsonBlobOptional<StoredPackCatalogEntry>(b.url, b.uploadedAt)
    )
  );

  let summaries = rawEntries
    .filter((e): e is StoredPackCatalogEntry => Boolean(e && e.id && e.name))
    .map(toPublicSummary);

  const q = (query ?? "").trim().toLowerCase();
  if (q) {
    summaries = summaries.filter((p) => {
      if ((p.name ?? "").toLowerCase().includes(q)) return true;
      if ((p.author ?? "").toLowerCase().includes(q)) return true;
      if ((p.description ?? "").toLowerCase().includes(q)) return true;
      if ((p.tags ?? []).some((t) => (t ?? "").toLowerCase().includes(q))) return true;
      if ((p.camelot_keys ?? []).some((k) => (k ?? "").toLowerCase().includes(q)))
        return true;
      if (
        (p.tracks_preview ?? []).some(
          (t) =>
            (t.title ?? "").toLowerCase().includes(q) ||
            (t.artist ?? "").toLowerCase().includes(q)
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
  existingInstalls = 0,
  allowOverwrite = false
): Promise<StoredPackCatalogEntry> {
  // Compute catalog entry BEFORE writing manifest.json so any error aborts cleanly
  const catalogEntry = buildCatalogEntry(
    manifest,
    "",
    deleteTokenHash,
    existingInstalls
  );

  let manifestBlob;
  try {
    manifestBlob = await put(
      `packs/${manifest.id}/manifest.json`,
      JSON.stringify(manifest, null, 2),
      {
        access: "public",
        addRandomSuffix: false,
        allowOverwrite,
        contentType: "application/json",
        cacheControlMaxAge: 60,
      }
    );
  } catch (err) {
    if (!allowOverwrite && isAlreadyExistsError(err)) {
      throw new BlobConflictError("A pack with this ID already exists", err);
    }
    throw err;
  }

  const finalCatalogEntry: StoredPackCatalogEntry = {
    ...catalogEntry,
    manifest_url: manifestBlob.url,
  };

  try {
    await put(
      `catalog/packs/${manifest.id}.json`,
      JSON.stringify(finalCatalogEntry, null, 2),
      {
        access: "public",
        addRandomSuffix: false,
        allowOverwrite,
        contentType: "application/json",
        cacheControlMaxAge: 30,
      }
    );
  } catch (err) {
    if (!allowOverwrite) {
      await del(manifestBlob.url).catch((delErr) => {
        console.error(
          `Failed to roll back orphaned pack manifest for ${manifest.id}:`,
          delErr
        );
      });
      if (isAlreadyExistsError(err)) {
        throw new BlobConflictError("A pack with this ID already exists", err);
      }
    }
    throw err;
  }

  return finalCatalogEntry;
}

export async function incrementPackInstalls(id: string): Promise<number | null> {
  if (!isValidPackId(id)) return null;
  const catalogPath = `catalog/packs/${id}.json`;
  const manifestPath = `packs/${id}/manifest.json`;

  const [catalogBlob, manifestBlob] = await Promise.all([
    findExactBlob(catalogPath),
    findExactBlob(manifestPath),
  ]);
  if (!catalogBlob || !manifestBlob) return null;

  let current = await fetchJsonBlobStrict<StoredPackCatalogEntry>(
    catalogBlob.url,
    catalogBlob.uploadedAt,
    catalogPath
  );

  // Re-verify catalog & manifest still exist right before writing (prevents delete resurrection
  // and picks up any concurrent update if uploadedAt changed)
  const [latestCatalogBlob, latestManifestBlob] = await Promise.all([
    findExactBlob(catalogPath),
    findExactBlob(manifestPath),
  ]);
  if (!latestCatalogBlob || !latestManifestBlob) return null;

  if (latestCatalogBlob.uploadedAt.getTime() !== catalogBlob.uploadedAt.getTime()) {
    current = await fetchJsonBlobStrict<StoredPackCatalogEntry>(
      latestCatalogBlob.url,
      latestCatalogBlob.uploadedAt,
      catalogPath
    );
  }

  const updated: StoredPackCatalogEntry = {
    ...current,
    installs: (current.installs || 0) + 1,
  };
  await put(catalogPath, JSON.stringify(updated, null, 2), {
    access: "public",
    addRandomSuffix: false,
    allowOverwrite: true,
    contentType: "application/json",
    cacheControlMaxAge: 30,
  });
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

// ============================================================================
// Sample Sets (Vercel Blob Storage + Catalog)
// ============================================================================

export function toPublicSetSummary(entry: StoredSetCatalogEntry): SetSummary {
  const {
    delete_token_hash: _hash,
    manifest_url: _manifestUrl,
    ...summary
  } = entry;
  return summary;
}

export function buildSetCatalogEntry(
  manifest: SetManifest,
  manifestUrl: string,
  deleteTokenHash: string,
  existingInstalls = 0
): StoredSetCatalogEntry {
  const tracks = Array.isArray(manifest.tracks) ? manifest.tracks : [];
  const samples = Array.isArray(manifest.samples) ? manifest.samples : [];
  const tracksByKey = new Map(tracks.map((t) => [t.track_key, t]));

  // Map each sample_key to its first (lane, slot) placement in lanes_state
  const placementByKey = new Map<string, { lane: number; slot: number }>();
  if (Array.isArray(manifest.lanes_state)) {
    for (let lane = 0; lane < manifest.lanes_state.length; lane++) {
      const row = manifest.lanes_state[lane];
      if (!Array.isArray(row)) continue;
      for (let slot = 0; slot < row.length; slot++) {
        const key = row[slot];
        if (typeof key === "string" && key && !placementByKey.has(key)) {
          placementByKey.set(key, { lane, slot });
        }
      }
    }
  }

  let totalSizeBytes = 0;
  const samplesPreview: SetSamplePreview[] = samples.map((s) => {
    const stems = Array.isArray(s.stems) ? s.stems : [];
    for (const st of stems) {
      totalSizeBytes += Math.max(0, Number(st.size_bytes) || 0);
    }
    const trk = tracksByKey.get(s.track_key);
    const pos = placementByKey.get(s.sample_key);
    return {
      sample_key: s.sample_key,
      label: s.label,
      track_title: trk?.title ?? "Unknown Track",
      track_artist: trk?.artist ?? null,
      stem_type: s.stem_type,
      active_stems: Array.isArray(s.active_stems) ? s.active_stems : [s.stem_type],
      bpm: s.bpm_override ?? trk?.avg_bpm ?? null,
      camelot_key: s.camelot_override ?? trk?.camelot_key ?? null,
      bar_count: s.bar_count || 1,
      play_mode: s.play_mode || "loop",
      lane: pos ? pos.lane : null,
      slot: pos ? pos.slot : null,
      artwork_url: trk?.artwork_url ?? null,
    };
  });

  const sceneCount = Array.isArray(manifest.scenes)
    ? manifest.scenes.filter(
        (sc) => Array.isArray(sc.active_slots) && sc.active_slots.some((v) => v !== null)
      ).length
    : 0;

  return {
    id: manifest.id,
    name: manifest.name,
    author: manifest.author,
    description: manifest.description,
    tags: Array.isArray(manifest.tags) ? manifest.tags : [],
    version: (manifest.version ?? "").trim() || "1.0.0",
    accent_color: manifest.accent_color ?? null,
    cover_url: manifest.cover_url ?? null,
    master_bpm: Number.isFinite(manifest.master_bpm) ? manifest.master_bpm : 124,
    master_camelot: ((manifest.master_camelot ?? "").trim() || "8A").toUpperCase(),
    sample_count: samples.length,
    track_count: tracks.length,
    scene_count: sceneCount,
    total_size_bytes: totalSizeBytes,
    installs: existingInstalls,
    created_at: manifest.created_at,
    updated_at: manifest.updated_at,
    samples_preview: samplesPreview,
    delete_token_hash: deleteTokenHash,
    manifest_url: manifestUrl,
  };
}

export async function getRawSetCatalogEntry(
  id: string
): Promise<StoredSetCatalogEntry | null> {
  if (!isValidPackId(id)) return null;
  const pathname = `catalog/sets/${id}.json`;
  const exact = await findExactBlob(pathname);
  if (!exact) return null;
  return fetchJsonBlobStrict<StoredSetCatalogEntry>(
    exact.url,
    exact.uploadedAt,
    pathname
  );
}

export async function getSetManifest(id: string): Promise<SetManifest | null> {
  if (!isValidPackId(id)) return null;
  const pathname = `sets/${id}/manifest.json`;
  const exact = await findExactBlob(pathname);
  if (!exact) return null;
  return fetchJsonBlobStrict<SetManifest>(
    exact.url,
    exact.uploadedAt,
    pathname
  );
}

export async function listPublishedSets(query?: string): Promise<SetSummary[]> {
  const allBlobs: { pathname: string; url: string; uploadedAt: Date }[] = [];
  let cursor: string | undefined;

  do {
    const page = await list({
      prefix: "catalog/sets/",
      limit: 200,
      cursor,
    });
    for (const b of page.blobs) {
      if (b.pathname.endsWith(".json")) {
        allBlobs.push({
          pathname: b.pathname,
          url: b.url,
          uploadedAt: b.uploadedAt,
        });
      }
    }
    cursor = page.hasMore ? page.cursor : undefined;
  } while (cursor);

  const rawEntries = await Promise.all(
    allBlobs.map((b) =>
      fetchJsonBlobOptional<StoredSetCatalogEntry>(b.url, b.uploadedAt)
    )
  );

  let summaries = rawEntries
    .filter((e): e is StoredSetCatalogEntry => Boolean(e && e.id && e.name))
    .map(toPublicSetSummary);

  const q = (query ?? "").trim().toLowerCase();
  if (q) {
    summaries = summaries.filter((s) => {
      if ((s.name ?? "").toLowerCase().includes(q)) return true;
      if ((s.author ?? "").toLowerCase().includes(q)) return true;
      if ((s.description ?? "").toLowerCase().includes(q)) return true;
      if ((s.master_camelot ?? "").toLowerCase().includes(q)) return true;
      if ((s.tags ?? []).some((t) => (t ?? "").toLowerCase().includes(q))) return true;
      if (
        (s.samples_preview ?? []).some(
          (smp) =>
            (smp.label ?? "").toLowerCase().includes(q) ||
            (smp.track_title ?? "").toLowerCase().includes(q) ||
            (smp.track_artist ?? "").toLowerCase().includes(q)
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

export async function saveSetManifest(
  manifest: SetManifest,
  deleteTokenHash: string,
  existingInstalls = 0,
  allowOverwrite = false
): Promise<StoredSetCatalogEntry> {
  // Compute catalog entry BEFORE writing manifest.json so any error aborts cleanly
  const catalogEntry = buildSetCatalogEntry(
    manifest,
    "",
    deleteTokenHash,
    existingInstalls
  );

  let manifestBlob;
  try {
    manifestBlob = await put(
      `sets/${manifest.id}/manifest.json`,
      JSON.stringify(manifest, null, 2),
      {
        access: "public",
        addRandomSuffix: false,
        allowOverwrite,
        contentType: "application/json",
        cacheControlMaxAge: 60,
      }
    );
  } catch (err) {
    if (!allowOverwrite && isAlreadyExistsError(err)) {
      throw new BlobConflictError("A sample set with this ID already exists", err);
    }
    throw err;
  }

  const finalCatalogEntry: StoredSetCatalogEntry = {
    ...catalogEntry,
    manifest_url: manifestBlob.url,
  };

  try {
    await put(
      `catalog/sets/${manifest.id}.json`,
      JSON.stringify(finalCatalogEntry, null, 2),
      {
        access: "public",
        addRandomSuffix: false,
        allowOverwrite,
        contentType: "application/json",
        cacheControlMaxAge: 30,
      }
    );
  } catch (err) {
    if (!allowOverwrite) {
      await del(manifestBlob.url).catch((delErr) => {
        console.error(
          `Failed to roll back orphaned set manifest for ${manifest.id}:`,
          delErr
        );
      });
      if (isAlreadyExistsError(err)) {
        throw new BlobConflictError("A sample set with this ID already exists", err);
      }
    }
    throw err;
  }

  return finalCatalogEntry;
}

export async function incrementSetInstalls(id: string): Promise<number | null> {
  if (!isValidPackId(id)) return null;
  const catalogPath = `catalog/sets/${id}.json`;
  const manifestPath = `sets/${id}/manifest.json`;

  const [catalogBlob, manifestBlob] = await Promise.all([
    findExactBlob(catalogPath),
    findExactBlob(manifestPath),
  ]);
  if (!catalogBlob || !manifestBlob) return null;

  let current = await fetchJsonBlobStrict<StoredSetCatalogEntry>(
    catalogBlob.url,
    catalogBlob.uploadedAt,
    catalogPath
  );

  const [latestCatalogBlob, latestManifestBlob] = await Promise.all([
    findExactBlob(catalogPath),
    findExactBlob(manifestPath),
  ]);
  if (!latestCatalogBlob || !latestManifestBlob) return null;

  if (latestCatalogBlob.uploadedAt.getTime() !== catalogBlob.uploadedAt.getTime()) {
    current = await fetchJsonBlobStrict<StoredSetCatalogEntry>(
      latestCatalogBlob.url,
      latestCatalogBlob.uploadedAt,
      catalogPath
    );
  }

  const updated: StoredSetCatalogEntry = {
    ...current,
    installs: (current.installs || 0) + 1,
  };
  await put(catalogPath, JSON.stringify(updated, null, 2), {
    access: "public",
    addRandomSuffix: false,
    allowOverwrite: true,
    contentType: "application/json",
    cacheControlMaxAge: 30,
  });
  return updated.installs;
}

export async function deleteSetCompletely(id: string): Promise<number> {
  const urlsToDelete: string[] = [];
  for (const prefix of [`sets/${id}/`, `catalog/sets/${id}.json`]) {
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

/**
 * Best-effort cleanup of old asset blobs under `{kind}/{id}/` that are no longer
 * referenced by the newly published manifest (used on Update Online).
 */
export async function cleanupUnreferencedAssets(
  kind: "packs" | "sets",
  id: string,
  referencedUrls: Set<string>
): Promise<number> {
  try {
    const manifestPathname = `${kind}/${id}/manifest.json`;
    const referencedPathnames = new Set<string>([manifestPathname]);
    const normalizedUrls = new Set<string>();

    for (const rawUrl of referencedUrls) {
      normalizedUrls.add(rawUrl.split("?")[0]);
      try {
        const parsed = new URL(rawUrl);
        referencedPathnames.add(parsed.pathname.replace(/^\/+/, ""));
      } catch {
        // Ignore unparseable URLs
      }
    }

    const staleUrls: string[] = [];
    let cursor: string | undefined;
    do {
      const page = await list({ prefix: `${kind}/${id}/`, limit: 200, cursor });
      for (const b of page.blobs) {
        if (
          referencedPathnames.has(b.pathname) ||
          normalizedUrls.has(b.url.split("?")[0])
        ) {
          continue;
        }
        staleUrls.push(b.url);
      }
      cursor = page.hasMore ? page.cursor : undefined;
    } while (cursor);

    if (staleUrls.length > 0) {
      await del(staleUrls);
    }
    return staleUrls.length;
  } catch (err) {
    console.warn(`Best-effort asset cleanup failed for ${kind}/${id}:`, err);
    return 0;
  }
}
