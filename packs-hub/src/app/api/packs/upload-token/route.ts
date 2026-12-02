import { generateClientTokenFromReadWriteToken } from "@vercel/blob/client";
import { NextRequest, NextResponse } from "next/server";
import {
  BlobStorageError,
  getRawCatalogEntry,
  isValidPackId,
  tokensMatch,
} from "@/lib/storage";
import { validateUploadAssetRequest } from "@/lib/validation";

export const dynamic = "force-dynamic";

const CORS_HEADERS = {
  "Access-Control-Allow-Origin": "*",
  "Access-Control-Allow-Methods": "POST, OPTIONS",
  "Access-Control-Allow-Headers": "Content-Type, X-Pack-Token",
};

const MAX_PACK_ASSET_BYTES = 250 * 1024 * 1024; // 250 MB per asset

export function OPTIONS() {
  return new NextResponse(null, { status: 204, headers: CORS_HEADERS });
}

export async function POST(request: NextRequest) {
  try {
    let body: {
      pack_id?: string;
      pathname?: string;
      content_type?: string;
    };
    try {
      body = (await request.json()) as typeof body;
    } catch {
      return NextResponse.json(
        { error: "Invalid JSON body" },
        { status: 400, headers: CORS_HEADERS }
      );
    }

    const packId = typeof body?.pack_id === "string" ? body.pack_id.trim() : "";

    if (!isValidPackId(packId)) {
      return NextResponse.json(
        { error: "Invalid pack_id" },
        { status: 400, headers: CORS_HEADERS }
      );
    }

    const pathCheck = validateUploadAssetRequest({
      kind: "packs",
      id: packId,
      rawPathname: typeof body?.pathname === "string" ? body.pathname : "",
      rawContentType: body?.content_type,
    });
    if (!pathCheck.ok) {
      return NextResponse.json(
        { error: pathCheck.error },
        { status: 400, headers: CORS_HEADERS }
      );
    }

    // If this pack already exists, require its owner token before issuing upload tokens.
    // Transient Blob fetch failures throw BlobStorageError and fail CLOSED (HTTP 503).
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
      pathname: pathCheck.pathname,
      allowedContentTypes: pathCheck.allowedContentTypes,
      maximumSizeInBytes: MAX_PACK_ASSET_BYTES,
      validUntil: Date.now() + 30 * 60 * 1000, // 30 minutes
      addRandomSuffix: true,
      allowOverwrite: false,
    });

    return NextResponse.json(
      {
        client_token: clientToken,
        pathname: pathCheck.pathname,
        api_version: "11",
        blob_api_url: "https://vercel.com/api/blob",
      },
      { headers: CORS_HEADERS }
    );
  } catch (err) {
    console.error("POST /api/packs/upload-token failed:", err);
    if (err instanceof BlobStorageError) {
      return NextResponse.json(
        { error: "Storage temporarily unavailable, please retry" },
        { status: 503, headers: CORS_HEADERS }
      );
    }
    return NextResponse.json(
      { error: "Failed to generate upload token" },
      { status: 500, headers: CORS_HEADERS }
    );
  }
}
