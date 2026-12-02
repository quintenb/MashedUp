import { NextRequest, NextResponse } from "next/server";
import {
  BlobStorageError,
  deleteSetCompletely,
  getRawSetCatalogEntry,
  getSetManifest,
  isValidPackId,
  tokensMatch,
  toPublicSetSummary,
} from "@/lib/storage";

export const dynamic = "force-dynamic";

const CORS_HEADERS = {
  "Access-Control-Allow-Origin": "*",
  "Access-Control-Allow-Methods": "GET, DELETE, OPTIONS",
  "Access-Control-Allow-Headers": "Content-Type, X-Pack-Token, X-Set-Token",
};

export function OPTIONS() {
  return new NextResponse(null, { status: 204, headers: CORS_HEADERS });
}

export async function GET(
  _request: NextRequest,
  context: { params: Promise<{ id: string }> }
) {
  try {
    const { id } = await context.params;
    if (!isValidPackId(id)) {
      return NextResponse.json(
        { error: "Invalid set id" },
        { status: 400, headers: CORS_HEADERS }
      );
    }

    const [manifest, catalog] = await Promise.all([
      getSetManifest(id),
      getRawSetCatalogEntry(id),
    ]);

    if (!catalog || !manifest) {
      return NextResponse.json(
        { error: "Sample set not found" },
        { status: 404, headers: CORS_HEADERS }
      );
    }

    return NextResponse.json(
      {
        manifest,
        summary: toPublicSetSummary(catalog),
      },
      { headers: CORS_HEADERS }
    );
  } catch (err) {
    console.error("GET /api/sets/[id] failed:", err);
    if (err instanceof BlobStorageError) {
      return NextResponse.json(
        { error: "Storage temporarily unavailable, please retry" },
        { status: 503, headers: CORS_HEADERS }
      );
    }
    return NextResponse.json(
      { error: "Failed to load sample set" },
      { status: 500, headers: CORS_HEADERS }
    );
  }
}

export async function DELETE(
  request: NextRequest,
  context: { params: Promise<{ id: string }> }
) {
  try {
    const { id } = await context.params;
    if (!isValidPackId(id)) {
      return NextResponse.json(
        { error: "Invalid set id" },
        { status: 400, headers: CORS_HEADERS }
      );
    }

    const existing = await getRawSetCatalogEntry(id);
    if (!existing) {
      return NextResponse.json(
        { error: "Sample set not found" },
        { status: 404, headers: CORS_HEADERS }
      );
    }

    const providedToken =
      request.headers.get("x-set-token")?.trim() ||
      request.headers.get("x-pack-token")?.trim() ||
      "";
    if (!tokensMatch(providedToken, existing.delete_token_hash)) {
      return NextResponse.json(
        { error: "Invalid set owner token" },
        { status: 403, headers: CORS_HEADERS }
      );
    }

    const deletedCount = await deleteSetCompletely(id);
    return NextResponse.json(
      { ok: true, id, deleted_blobs: deletedCount },
      { headers: CORS_HEADERS }
    );
  } catch (err) {
    console.error("DELETE /api/sets/[id] failed:", err);
    if (err instanceof BlobStorageError) {
      return NextResponse.json(
        { error: "Storage temporarily unavailable, please retry" },
        { status: 503, headers: CORS_HEADERS }
      );
    }
    return NextResponse.json(
      { error: "Failed to delete sample set" },
      { status: 500, headers: CORS_HEADERS }
    );
  }
}
