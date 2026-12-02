import type { PackManifest, SetManifest } from "./types";

export const PACK_ID_RE = /^[a-zA-Z0-9_-]{4,64}$/;

export function isValidPackId(id: string): boolean {
  return PACK_ID_RE.test(id);
}

/**
 * Allowed asset extensions mapped to their permitted MIME types.
 * JSON / manifest uploads are strictly excluded from client upload tokens.
 */
export const EXTENSION_CONTENT_TYPES: Readonly<Record<string, readonly string[]>> = {
  flac: ["audio/flac", "audio/x-flac"],
  wav: ["audio/wav", "audio/x-wav", "audio/wave"],
  aiff: ["audio/aiff", "audio/x-aiff"],
  aif: ["audio/aiff", "audio/x-aiff"],
  mp3: ["audio/mpeg"],
  m4a: ["audio/mp4", "audio/x-m4a"],
  ogg: ["audio/ogg"],
  jpg: ["image/jpeg"],
  jpeg: ["image/jpeg"],
  png: ["image/png"],
  webp: ["image/webp"],
};

export interface UploadPathValidationResult {
  ok: true;
  pathname: string;
  ext: string;
  allowedContentTypes: string[];
}

export interface ValidationErrorResult {
  ok: false;
  error: string;
}

export function validateUploadAssetRequest(params: {
  kind: "packs" | "sets";
  id: string;
  rawPathname?: string;
  rawContentType?: unknown;
}): UploadPathValidationResult | ValidationErrorResult {
  const { kind, id, rawPathname, rawContentType } = params;
  const pathname = (rawPathname ?? "").trim().replace(/^\/+/, "");
  const expectedPrefix = `${kind}/${id}/`;

  if (
    !pathname.startsWith(expectedPrefix) ||
    pathname.length <= expectedPrefix.length ||
    pathname.includes("..") ||
    pathname.includes("//") ||
    pathname.includes("\\") ||
    !/^[a-zA-Z0-9/_\-.]+$/.test(pathname)
  ) {
    return { ok: false, error: "Invalid asset pathname" };
  }

  const lowerPath = pathname.toLowerCase();
  if (lowerPath.endsWith("/manifest.json") || lowerPath.endsWith(".json")) {
    return { ok: false, error: "Uploading JSON or manifest files is not permitted" };
  }

  const lastSlash = pathname.lastIndexOf("/");
  const filename = pathname.slice(lastSlash + 1);
  const dotIdx = filename.lastIndexOf(".");
  if (dotIdx <= 0 || dotIdx === filename.length - 1) {
    return { ok: false, error: "Asset pathname must include a valid file extension" };
  }

  const ext = filename.slice(dotIdx + 1).toLowerCase();
  const allowedForExt = EXTENSION_CONTENT_TYPES[ext];
  if (!allowedForExt) {
    return { ok: false, error: `Unsupported file extension: .${ext}` };
  }

  if (rawContentType !== undefined && rawContentType !== null) {
    if (typeof rawContentType !== "string") {
      return { ok: false, error: "Invalid content_type" };
    }
    const normalizedMime = rawContentType.split(";")[0]?.trim().toLowerCase() ?? "";
    if (!normalizedMime || !allowedForExt.includes(normalizedMime)) {
      return {
        ok: false,
        error: `Content type "${rawContentType}" is not allowed for .${ext} files`,
      };
    }
  }

  return {
    ok: true,
    pathname,
    ext,
    allowedContentTypes: [...allowedForExt],
  };
}

function isAllowedBlobHost(hostname: string): boolean {
  const lower = hostname.toLowerCase();
  const defaultSuffix = ".public.blob.vercel-storage.com";
  if (lower.endsWith(defaultSuffix) && lower.length > defaultSuffix.length) {
    return true;
  }

  const extraHosts = process.env.ALLOWED_BLOB_HOSTS;
  if (extraHosts) {
    for (const rawEntry of extraHosts.split(",")) {
      const entry = rawEntry.trim().toLowerCase();
      if (!entry) continue;
      if (entry.startsWith(".")) {
        if (lower.endsWith(entry) && lower.length > entry.length) {
          return true;
        }
      } else if (lower === entry) {
        return true;
      }
    }
  }

  return false;
}

export function isValidManifestAssetUrl(
  value: unknown,
  kind: "packs" | "sets",
  id: string
): value is string {
  if (typeof value !== "string" || !value.trim()) return false;
  let parsed: URL;
  try {
    parsed = new URL(value);
  } catch {
    return false;
  }

  if (parsed.protocol !== "https:") return false;
  if (parsed.username || parsed.password || parsed.port) return false;
  if (!isAllowedBlobHost(parsed.hostname)) return false;

  const expectedPrefix = `/${kind}/${id}/`;
  if (!parsed.pathname.startsWith(expectedPrefix)) return false;
  if (parsed.pathname.length <= expectedPrefix.length) return false;
  if (parsed.pathname.includes("//") || parsed.pathname.includes("\\")) return false;

  let decodedPathname: string;
  try {
    decodedPathname = decodeURIComponent(parsed.pathname);
  } catch {
    return false;
  }

  if (
    !decodedPathname.startsWith(expectedPrefix) ||
    decodedPathname.includes("..") ||
    decodedPathname.includes("//") ||
    decodedPathname.includes("\\")
  ) {
    return false;
  }

  const lowerDecoded = decodedPathname.toLowerCase();
  if (lowerDecoded.endsWith("/manifest.json") || lowerDecoded.endsWith(".json")) {
    return false;
  }

  return true;
}

export function deduplicateTags(rawTags: unknown, maxCount = 12): string[] {
  if (!Array.isArray(rawTags)) return [];
  const seen = new Set<string>();
  const result: string[] = [];
  for (const item of rawTags) {
    if (typeof item !== "string" && typeof item !== "number") continue;
    const trimmed = String(item).trim();
    if (!trimmed) continue;
    const key = trimmed.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    result.push(trimmed);
    if (result.length >= maxCount) break;
  }
  return result;
}

function isPlainObject(val: unknown): val is Record<string, unknown> {
  return typeof val === "object" && val !== null && !Array.isArray(val);
}

function isNonEmptyString(val: unknown): val is string {
  return typeof val === "string" && val.trim().length > 0;
}

function validateStemObject(
  stem: unknown,
  kind: "packs" | "sets",
  id: string,
  contextLabel: string
): string | null {
  if (!isPlainObject(stem)) {
    return `${contextLabel} must be an object`;
  }
  if (!isNonEmptyString(stem.stem_type)) {
    return `${contextLabel} is missing a valid stem_type`;
  }
  if (!isValidManifestAssetUrl(stem.url, kind, id)) {
    return `${contextLabel} has an invalid or disallowed asset URL`;
  }
  if (
    typeof stem.size_bytes !== "number" ||
    !Number.isFinite(stem.size_bytes) ||
    stem.size_bytes < 0
  ) {
    return `${contextLabel} has an invalid size_bytes value`;
  }
  return null;
}

export function validatePackManifestPayload(
  raw: unknown
): { ok: true; manifest: PackManifest } | ValidationErrorResult {
  if (!isPlainObject(raw)) {
    return { ok: false, error: "Missing manifest object" };
  }

  const id = typeof raw.id === "string" ? raw.id : "";
  if (!id || !isValidPackId(id)) {
    return {
      ok: false,
      error: "Invalid pack id (must be 4-64 alphanumeric, _ or - chars)",
    };
  }

  if (!isNonEmptyString(raw.name)) {
    return { ok: false, error: "Pack name is required" };
  }

  if (raw.author !== undefined && raw.author !== null && typeof raw.author !== "string") {
    return { ok: false, error: "Pack author must be a string" };
  }
  if (
    raw.description !== undefined &&
    raw.description !== null &&
    typeof raw.description !== "string"
  ) {
    return { ok: false, error: "Pack description must be a string" };
  }
  if (raw.version !== undefined && raw.version !== null && typeof raw.version !== "string") {
    return { ok: false, error: "Pack version must be a string" };
  }
  if (
    raw.accent_color !== undefined &&
    raw.accent_color !== null &&
    typeof raw.accent_color !== "string"
  ) {
    return { ok: false, error: "Pack accent_color must be a string or null" };
  }
  if (raw.tags !== undefined && !Array.isArray(raw.tags)) {
    return { ok: false, error: "Pack tags must be an array" };
  }

  if (raw.cover_url !== undefined && raw.cover_url !== null) {
    if (!isValidManifestAssetUrl(raw.cover_url, "packs", id)) {
      return { ok: false, error: "Invalid cover_url" };
    }
  }

  if (!Array.isArray(raw.tracks) || raw.tracks.length === 0) {
    return { ok: false, error: "Pack must include at least one track" };
  }

  for (let i = 0; i < raw.tracks.length; i++) {
    const track = raw.tracks[i];
    if (!isPlainObject(track)) {
      return { ok: false, error: `tracks[${i}] must be an object` };
    }
    if (!isNonEmptyString(track.track_key)) {
      return { ok: false, error: `tracks[${i}].track_key must be a non-empty string` };
    }
    if (!isNonEmptyString(track.title)) {
      return { ok: false, error: `tracks[${i}].title must be a non-empty string` };
    }
    if (track.artwork_url !== undefined && track.artwork_url !== null) {
      if (!isValidManifestAssetUrl(track.artwork_url, "packs", id)) {
        return { ok: false, error: `tracks[${i}].artwork_url is invalid or disallowed` };
      }
    }
    if (track.loops !== undefined && !Array.isArray(track.loops)) {
      return { ok: false, error: `tracks[${i}].loops must be an array` };
    }
    if (Array.isArray(track.loops)) {
      for (let k = 0; k < track.loops.length; k++) {
        const lp = track.loops[k];
        if (!isPlainObject(lp)) {
          return { ok: false, error: `tracks[${i}].loops[${k}] must be an object` };
        }
        if (lp.clip_stems !== undefined) {
          if (!Array.isArray(lp.clip_stems)) {
            return {
              ok: false,
              error: `tracks[${i}].loops[${k}].clip_stems must be an array`,
            };
          }
          for (let c = 0; c < lp.clip_stems.length; c++) {
            const clipStemErr = validateStemObject(
              lp.clip_stems[c],
              "packs",
              id,
              `tracks[${i}].loops[${k}].clip_stems[${c}]`
            );
            if (clipStemErr) return { ok: false, error: clipStemErr };
          }
        }
      }
    }
    if (!Array.isArray(track.stems) || track.stems.length === 0) {
      return { ok: false, error: `tracks[${i}].stems must be a non-empty array` };
    }
    for (let j = 0; j < track.stems.length; j++) {
      const stemErr = validateStemObject(
        track.stems[j],
        "packs",
        id,
        `tracks[${i}].stems[${j}]`
      );
      if (stemErr) return { ok: false, error: stemErr };
    }
  }

  return { ok: true, manifest: raw as unknown as PackManifest };
}

export function validateSetManifestPayload(
  raw: unknown
): { ok: true; manifest: SetManifest } | ValidationErrorResult {
  if (!isPlainObject(raw)) {
    return { ok: false, error: "Missing manifest object" };
  }

  const id = typeof raw.id === "string" ? raw.id : "";
  if (!id || !isValidPackId(id)) {
    return {
      ok: false,
      error: "Invalid set id (must be 4-64 alphanumeric, _ or - chars)",
    };
  }

  if (!isNonEmptyString(raw.name)) {
    return { ok: false, error: "Sample set name is required" };
  }

  if (raw.author !== undefined && raw.author !== null && typeof raw.author !== "string") {
    return { ok: false, error: "Sample set author must be a string" };
  }
  if (
    raw.description !== undefined &&
    raw.description !== null &&
    typeof raw.description !== "string"
  ) {
    return { ok: false, error: "Sample set description must be a string" };
  }
  if (raw.version !== undefined && raw.version !== null && typeof raw.version !== "string") {
    return { ok: false, error: "Sample set version must be a string" };
  }
  if (
    raw.accent_color !== undefined &&
    raw.accent_color !== null &&
    typeof raw.accent_color !== "string"
  ) {
    return { ok: false, error: "Sample set accent_color must be a string or null" };
  }
  if (
    raw.master_camelot !== undefined &&
    raw.master_camelot !== null &&
    typeof raw.master_camelot !== "string"
  ) {
    return { ok: false, error: "Sample set master_camelot must be a string" };
  }
  if (raw.tags !== undefined && !Array.isArray(raw.tags)) {
    return { ok: false, error: "Sample set tags must be an array" };
  }
  if (raw.lanes_state !== undefined && !Array.isArray(raw.lanes_state)) {
    return { ok: false, error: "Sample set lanes_state must be an array" };
  }
  if (raw.scenes !== undefined && !Array.isArray(raw.scenes)) {
    return { ok: false, error: "Sample set scenes must be an array" };
  }

  if (raw.cover_url !== undefined && raw.cover_url !== null) {
    if (!isValidManifestAssetUrl(raw.cover_url, "sets", id)) {
      return { ok: false, error: "Invalid cover_url" };
    }
  }

  if (raw.tracks !== undefined) {
    if (!Array.isArray(raw.tracks)) {
      return { ok: false, error: "Sample set tracks must be an array" };
    }
    for (let i = 0; i < raw.tracks.length; i++) {
      const track = raw.tracks[i];
      if (!isPlainObject(track)) {
        return { ok: false, error: `tracks[${i}] must be an object` };
      }
      if (!isNonEmptyString(track.track_key)) {
        return { ok: false, error: `tracks[${i}].track_key must be a non-empty string` };
      }
      if (!isNonEmptyString(track.title)) {
        return { ok: false, error: `tracks[${i}].title must be a non-empty string` };
      }
      if (track.artwork_url !== undefined && track.artwork_url !== null) {
        if (!isValidManifestAssetUrl(track.artwork_url, "sets", id)) {
          return { ok: false, error: `tracks[${i}].artwork_url is invalid or disallowed` };
        }
      }
    }
  }

  if (!Array.isArray(raw.samples) || raw.samples.length === 0) {
    return { ok: false, error: "Sample set must include at least one sample" };
  }

  for (let i = 0; i < raw.samples.length; i++) {
    const sample = raw.samples[i];
    if (!isPlainObject(sample)) {
      return { ok: false, error: `samples[${i}] must be an object` };
    }
    if (!isNonEmptyString(sample.sample_key)) {
      return { ok: false, error: `samples[${i}].sample_key must be a non-empty string` };
    }
    if (typeof sample.track_key !== "string") {
      return { ok: false, error: `samples[${i}].track_key must be a string` };
    }
    if (typeof sample.label !== "string") {
      return { ok: false, error: `samples[${i}].label must be a string` };
    }
    if (!Array.isArray(sample.stems) || sample.stems.length === 0) {
      return { ok: false, error: `samples[${i}].stems must be a non-empty array` };
    }
    for (let j = 0; j < sample.stems.length; j++) {
      const stemErr = validateStemObject(
        sample.stems[j],
        "sets",
        id,
        `samples[${i}].stems[${j}]`
      );
      if (stemErr) return { ok: false, error: stemErr };
    }
  }

  return { ok: true, manifest: raw as unknown as SetManifest };
}

export function collectPackAssetUrls(manifest: PackManifest): Set<string> {
  const urls = new Set<string>();
  if (manifest.cover_url) urls.add(manifest.cover_url);
  for (const track of manifest.tracks) {
    if (track.artwork_url) urls.add(track.artwork_url);
    for (const stem of track.stems) {
      if (stem.url) urls.add(stem.url);
    }
    if (Array.isArray(track.loops)) {
      for (const lp of track.loops) {
        if (Array.isArray(lp.clip_stems)) {
          for (const cs of lp.clip_stems) {
            if (cs.url) urls.add(cs.url);
          }
        }
      }
    }
  }
  return urls;
}

export function collectSetAssetUrls(manifest: SetManifest): Set<string> {
  const urls = new Set<string>();
  if (manifest.cover_url) urls.add(manifest.cover_url);
  for (const track of manifest.tracks) {
    if (track.artwork_url) urls.add(track.artwork_url);
  }
  for (const sample of manifest.samples) {
    for (const stem of sample.stems) {
      if (stem.url) urls.add(stem.url);
    }
  }
  return urls;
}
