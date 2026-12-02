import { NextRequest, NextResponse } from "next/server";
import {
  BlobStorageError,
  incrementSetInstalls,
  isValidPackId,
} from "@/lib/storage";

export const dynamic = "force-dynamic";

const CORS_HEADERS = {
  "Access-Control-Allow-Origin": "*",
  "Access-Control-Allow-Methods": "POST, OPTIONS",
  "Access-Control-Allow-Headers": "Content-Type",
};

export function OPTIONS() {
  return new NextResponse(null, { status: 204, headers: CORS_HEADERS });
}

export async function POST(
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
    const installs = await incrementSetInstalls(id);
    if (installs === null) {
      return NextResponse.json(
        { error: "Sample set not found" },
        { status: 404, headers: CORS_HEADERS }
      );
    }
    return NextResponse.json({ ok: true, installs }, { headers: CORS_HEADERS });
  } catch (err) {
    console.error("POST /api/sets/[id]/install-hit failed:", err);
    if (err instanceof BlobStorageError) {
      return NextResponse.json(
        { error: "Storage temporarily unavailable, please retry" },
        { status: 503, headers: CORS_HEADERS }
      );
    }
    return NextResponse.json(
      { error: "Failed to record install" },
      { status: 500, headers: CORS_HEADERS }
    );
  }
}
