import crypto from "crypto";
import { NextRequest, NextResponse } from "next/server";
import {
  getRawCatalogEntry,
  isValidPackId,
  listPublishedPacks,
  savePackManifest,
  sha256Hex,
  tokensMatch,
  toPublicSummary,
} from "@/lib/storage";
import type { PackManifest } from "@/lib/types";

export const dynamic = "force-dynamic";

const CORS_HEADERS = {
  "Access-Control-Allow-Origin": "*",
  "Access-Control-Allow-Methods": "GET, POST, OPTIONS",
  "Access-Control-Allow-Headers": "Content-Type, X-Pack-Token",
};

export function OPTIONS() {
  return new NextResponse(null, { status: 204, headers: CORS_HEADERS });
}

export async function GET(request: NextRequest) {
  try {
    const q = request.nextUrl.searchParams.get("q") ?? undefined;
    const packs = await listPublishedPacks(q);
    return NextResponse.json({ packs }, { headers: CORS_HEADERS });
  } catch (err) {
    console.error("GET /api/packs failed:", err);
    return NextResponse.json(
      { error: "Failed to list sample packs" },
      { status: 500, headers: CORS_HEADERS }
    );
  }
}

export async function POST(request: NextRequest) {
  try {
    const body = (await request.json()) as {
      manifest?: PackManifest;
    };
    const manifest = body?.manifest;
    if (!manifest || typeof manifest !== "object") {
      return NextResponse.json(
        { error: "Missing manifest object" },
        { status: 400, headers: CORS_HEADERS }
      );
    }

    if (!manifest.id || !isValidPackId(manifest.id)) {
      return NextResponse.json(
        { error: "Invalid pack id (must be 4-64 alphanumeric, _ or - chars)" },
        { status: 400, headers: CORS_HEADERS }
      );
    }

    if (!manifest.name?.trim()) {
      return NextResponse.json(
        { error: "Pack name is required" },
        { status: 400, headers: CORS_HEADERS }
      );
    }

    if (!Array.isArray(manifest.tracks) || manifest.tracks.length === 0) {
      return NextResponse.json(
        { error: "Pack must include at least one track" },
        { status: 400, headers: CORS_HEADERS }
      );
    }

    const existing = await getRawCatalogEntry(manifest.id);
    const providedToken = request.headers.get("x-pack-token")?.trim() ?? "";
    let deleteToken: string;
    let deleteTokenHash: string;

    if (existing) {
      if (!tokensMatch(providedToken, existing.delete_token_hash)) {
        return NextResponse.json(
          {
            error:
              "A pack with this ID already exists. Provide the valid owner token to update it.",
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
    const normalized: PackManifest = {
      ...manifest,
      format_version: manifest.format_version || 1,
      name: manifest.name.trim(),
      author: (manifest.author || "Unknown DJ").trim(),
      description: (manifest.description || "").trim(),
      tags: Array.isArray(manifest.tags)
        ? manifest.tags
            .map((t) => String(t).trim())
            .filter(Boolean)
            .slice(0, 12)
        : [],
      version: (manifest.version || "1.0.0").trim(),
      created_at: existing?.created_at || manifest.created_at || now,
      updated_at: now,
    };

    const stored = await savePackManifest(
      normalized,
      deleteTokenHash,
      existing?.installs ?? 0
    );

    const origin = request.nextUrl.origin;
    const shareUrl = `${origin}/pack/${normalized.id}`;
    const apiUrl = `${origin}/api/packs/${normalized.id}`;

    return NextResponse.json(
      {
        id: normalized.id,
        share_url: shareUrl,
        api_url: apiUrl,
        delete_token: deleteToken,
        summary: toPublicSummary(stored),
      },
      { status: existing ? 200 : 201, headers: CORS_HEADERS }
    );
  } catch (err) {
    console.error("POST /api/packs failed:", err);
    return NextResponse.json(
      { error: "Failed to publish sample pack" },
      { status: 500, headers: CORS_HEADERS }
    );
  }
}
