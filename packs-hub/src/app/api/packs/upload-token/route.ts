import { generateClientTokenFromReadWriteToken } from "@vercel/blob/client";
import { NextRequest, NextResponse } from "next/server";
import { getRawCatalogEntry, isValidPackId, tokensMatch } from "@/lib/storage";

export const dynamic = "force-dynamic";

const CORS_HEADERS = {
  "Access-Control-Allow-Origin": "*",
  "Access-Control-Allow-Methods": "POST, OPTIONS",
  "Access-Control-Allow-Headers": "Content-Type, X-Pack-Token",
};

const ALLOWED_EXTENSIONS = new Set([
  "flac",
  "wav",
  "aiff",
  "aif",
  "mp3",
  "m4a",
  "ogg",
  "jpg",
  "jpeg",
  "png",
  "webp",
  "json",
]);

const ALLOWED_CONTENT_TYPES = [
  "audio/flac",
  "audio/x-flac",
  "audio/wav",
  "audio/x-wav",
  "audio/wave",
  "audio/aiff",
  "audio/mpeg",
  "audio/mp4",
  "audio/ogg",
  "image/jpeg",
  "image/png",
  "image/webp",
  "application/json",
  "application/octet-stream",
];

export function OPTIONS() {
  return new NextResponse(null, { status: 204, headers: CORS_HEADERS });
}

export async function POST(request: NextRequest) {
  try {
    const body = (await request.json()) as {
      pack_id?: string;
      pathname?: string;
      content_type?: string;
    };

    const packId = body.pack_id?.trim() ?? "";
    const pathname = body.pathname?.trim().replace(/^\/+/, "") ?? "";

    if (!isValidPackId(packId)) {
      return NextResponse.json(
        { error: "Invalid pack_id" },
        { status: 400, headers: CORS_HEADERS }
      );
    }

    const expectedPrefix = `packs/${packId}/`;
    if (
      !pathname.startsWith(expectedPrefix) ||
      pathname.includes("..") ||
      pathname.includes("//") ||
      !/^[a-zA-Z0-9/_\-.]+$/.test(pathname)
    ) {
      return NextResponse.json(
        { error: "Invalid asset pathname" },
        { status: 400, headers: CORS_HEADERS }
      );
    }

    const ext = pathname.split(".").pop()?.toLowerCase() ?? "";
    if (!ALLOWED_EXTENSIONS.has(ext)) {
      return NextResponse.json(
        { error: `Unsupported file extension: .${ext}` },
        { status: 400, headers: CORS_HEADERS }
      );
    }

    // If this pack already exists, require its owner token before issuing overwrite upload tokens
    const existing = await getRawCatalogEntry(packId);
    if (existing) {
      const providedToken = request.headers.get("x-pack-token")?.trim() ?? "";
      if (!tokensMatch(providedToken, existing.delete_token_hash)) {
        return NextResponse.json(
          { error: "Owner token required to upload assets to an existing pack" },
          { status: 403, headers: CORS_HEADERS }
        );
      }
    }

    const clientToken = await generateClientTokenFromReadWriteToken({
      pathname,
      allowedContentTypes: ALLOWED_CONTENT_TYPES,
      maximumSizeInBytes: 500 * 1024 * 1024, // 500 MB per file
      validUntil: Date.now() + 30 * 60 * 1000, // 30 minutes
      addRandomSuffix: false,
      allowOverwrite: true,
    });

    return NextResponse.json(
      {
        client_token: clientToken,
        pathname,
        api_version: "11",
        blob_api_url: "https://vercel.com/api/blob",
      },
      { headers: CORS_HEADERS }
    );
  } catch (err) {
    console.error("POST /api/packs/upload-token failed:", err);
    return NextResponse.json(
      { error: "Failed to generate upload token" },
      { status: 500, headers: CORS_HEADERS }
    );
  }
}
