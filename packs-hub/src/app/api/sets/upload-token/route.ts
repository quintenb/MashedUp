import { generateClientTokenFromReadWriteToken } from "@vercel/blob/client";
import { NextRequest, NextResponse } from "next/server";
import {
  BlobStorageError,
  getRawSetCatalogEntry,
  isValidPackId,
  tokensMatch,
} from "@/lib/storage";
import { validateUploadAssetRequest } from "@/lib/validation";

export const dynamic = "force-dynamic";

const CORS_HEADERS = {
  "Access-Control-Allow-Origin": "*",
  "Access-Control-Allow-Methods": "POST, OPTIONS",
  "Access-Control-Allow-Headers": "Content-Type, X-Pack-Token, X-Set-Token",
};

const MAX_SET_ASSET_BYTES = 100 * 1024 * 1024; // 100 MB per asset

export function OPTIONS() {
  return new NextResponse(null, { status: 204, headers: CORS_HEADERS });
}

export async function POST(request: NextRequest) {
  try {
    let body: {
      set_id?: string;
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

    const setId =
      typeof body?.set_id === "string"
        ? body.set_id.trim()
        : typeof body?.pack_id === "string"
          ? body.pack_id.trim()
          : "";

    if (!isValidPackId(setId)) {
      return NextResponse.json(
        { error: "Invalid set_id" },
        { status: 400, headers: CORS_HEADERS }
      );
    }

    const pathCheck = validateUploadAssetRequest({
      kind: "sets",
      id: setId,
      rawPathname: typeof body?.pathname === "string" ? body.pathname : "",
      rawContentType: body?.content_type,
    });
    if (!pathCheck.ok) {
      return NextResponse.json(
        { error: pathCheck.error },
        { status: 400, headers: CORS_HEADERS }
      );
    }

    // If this set already exists, require its owner token before issuing upload tokens.
    // Transient Blob fetch failures throw BlobStorageError and fail CLOSED (HTTP 503).
    const existing = await getRawSetCatalogEntry(setId);
    if (existing) {
      const providedToken =
        request.headers.get("x-set-token")?.trim() ||
        request.headers.get("x-pack-token")?.trim() ||
        "";
      if (!tokensMatch(providedToken, existing.delete_token_hash)) {
        return NextResponse.json(
          { error: "Owner token required to upload assets to an existing sample set" },
          { status: 403, headers: CORS_HEADERS }
        );
      }
    }

    const clientToken = await generateClientTokenFromReadWriteToken({
      pathname: pathCheck.pathname,
      allowedContentTypes: pathCheck.allowedContentTypes,
      maximumSizeInBytes: MAX_SET_ASSET_BYTES,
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
    console.error("POST /api/sets/upload-token failed:", err);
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
