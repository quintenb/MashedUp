import crypto from "crypto";
import { NextRequest, NextResponse } from "next/server";
import {
  BlobConflictError,
  BlobStorageError,
  cleanupUnreferencedAssets,
  getRawSetCatalogEntry,
  listPublishedSets,
  saveSetManifest,
  sha256Hex,
  tokensMatch,
  toPublicSetSummary,
} from "@/lib/storage";
import type { SetManifest } from "@/lib/types";
import {
  collectSetAssetUrls,
  deduplicateTags,
  validateSetManifestPayload,
} from "@/lib/validation";

export const dynamic = "force-dynamic";

const CORS_HEADERS = {
  "Access-Control-Allow-Origin": "*",
  "Access-Control-Allow-Methods": "GET, POST, OPTIONS",
  "Access-Control-Allow-Headers": "Content-Type, X-Pack-Token, X-Set-Token",
};

export function OPTIONS() {
  return new NextResponse(null, { status: 204, headers: CORS_HEADERS });
}

export async function GET(request: NextRequest) {
  try {
    const q = request.nextUrl.searchParams.get("q") ?? undefined;
    const sets = await listPublishedSets(q);
    return NextResponse.json({ sets }, { headers: CORS_HEADERS });
  } catch (err) {
    console.error("GET /api/sets failed:", err);
    return NextResponse.json(
      { error: "Failed to list sample sets" },
      { status: 500, headers: CORS_HEADERS }
    );
  }
}

export async function POST(request: NextRequest) {
  try {
    let body: { manifest?: unknown };
    try {
      body = (await request.json()) as { manifest?: unknown };
    } catch {
      return NextResponse.json(
        { error: "Invalid JSON body" },
        { status: 400, headers: CORS_HEADERS }
      );
    }

    const validation = validateSetManifestPayload(body?.manifest);
    if (!validation.ok) {
      return NextResponse.json(
        { error: validation.error },
        { status: 400, headers: CORS_HEADERS }
      );
    }
    const manifest = validation.manifest;

    const existing = await getRawSetCatalogEntry(manifest.id);
    const providedToken =
      request.headers.get("x-set-token")?.trim() ||
      request.headers.get("x-pack-token")?.trim() ||
      "";
    let deleteToken: string;
    let deleteTokenHash: string;

    if (existing) {
      if (!tokensMatch(providedToken, existing.delete_token_hash)) {
        return NextResponse.json(
          {
            error:
              "A sample set with this ID already exists. Provide the valid owner token to update it.",
          },
          { status: 403, headers: CORS_HEADERS }
        );
      }
      deleteToken = providedToken;
      deleteTokenHash = existing.delete_token_hash;
    } else {
      deleteToken =
        providedToken.length >= 16
          ? providedToken
          : crypto.randomBytes(24).toString("hex");
      deleteTokenHash = sha256Hex(deleteToken);
    }

    const now = new Date().toISOString();
    const normalized: SetManifest = {
      ...manifest,
      format_version: manifest.format_version || 1,
      name: manifest.name.trim(),
      author: (manifest.author ?? "").trim() || "Unknown DJ",
      description: (manifest.description ?? "").trim(),
      tags: deduplicateTags(manifest.tags, 12),
      version: (manifest.version ?? "").trim() || "1.0.0",
      master_bpm:
        typeof manifest.master_bpm === "number" &&
        Number.isFinite(manifest.master_bpm) &&
        manifest.master_bpm > 0
          ? manifest.master_bpm
          : 124,
      master_camelot: ((manifest.master_camelot ?? "").trim() || "8A").toUpperCase(),
      lanes_state: Array.isArray(manifest.lanes_state) ? manifest.lanes_state : [],
      scenes: Array.isArray(manifest.scenes) ? manifest.scenes : [],
      tracks: Array.isArray(manifest.tracks) ? manifest.tracks : [],
      created_at: existing?.created_at || manifest.created_at || now,
      updated_at: now,
    };

    const stored = await saveSetManifest(
      normalized,
      deleteTokenHash,
      existing?.installs ?? 0,
      Boolean(existing)
    );

    if (existing) {
      await cleanupUnreferencedAssets(
        "sets",
        normalized.id,
        collectSetAssetUrls(normalized)
      );
    }

    const origin = request.nextUrl.origin;
    const shareUrl = `${origin}/set/${normalized.id}`;
    const apiUrl = `${origin}/api/sets/${normalized.id}`;

    return NextResponse.json(
      {
        id: normalized.id,
        share_url: shareUrl,
        api_url: apiUrl,
        delete_token: deleteToken,
        summary: toPublicSetSummary(stored),
      },
      { status: existing ? 200 : 201, headers: CORS_HEADERS }
    );
  } catch (err) {
    console.error("POST /api/sets failed:", err);
    if (err instanceof BlobConflictError) {
      return NextResponse.json(
        {
          error:
            "A sample set with this ID already exists. Provide the valid owner token to update it.",
        },
        { status: 409, headers: CORS_HEADERS }
      );
    }
    if (err instanceof BlobStorageError) {
      return NextResponse.json(
        { error: "Storage temporarily unavailable, please retry" },
        { status: 503, headers: CORS_HEADERS }
      );
    }
    return NextResponse.json(
      { error: "Failed to publish sample set" },
      { status: 500, headers: CORS_HEADERS }
    );
  }
}
