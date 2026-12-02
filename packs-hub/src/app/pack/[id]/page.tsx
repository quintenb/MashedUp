import type { Metadata } from "next";
import Link from "next/link";
import { headers } from "next/headers";
import { notFound } from "next/navigation";
import {
  ArrowLeft,
  Download,
  Layers,
  Music2,
  Sparkles,
} from "lucide-react";
import { PackShareActions } from "@/components/PackShareActions";
import { resolveRequestOrigin } from "@/lib/request";
import { getPackManifest, getRawCatalogEntry } from "@/lib/storage";
import { CAMELOT_COLORS, formatBytes, formatDuration } from "@/lib/types";
import { deduplicateTags } from "@/lib/validation";

export const dynamic = "force-dynamic";

export async function generateMetadata({
  params,
}: {
  params: Promise<{ id: string }>;
}): Promise<Metadata> {
  const { id } = await params;
  const [manifest, catalog] = await Promise.all([
    getPackManifest(id).catch(() => null),
    getRawCatalogEntry(id).catch(() => null),
  ]);
  if (!catalog || !manifest) {
    return { title: "Sample Pack Not Found · MashedUp" };
  }
  const desc =
    manifest.description ||
    `${manifest.tracks.length} multi-stem tracks ready to install in MashedUp.`;
  return {
    title: `${manifest.name} · MashedUp Sample Pack`,
    description: desc,
    openGraph: {
      title: `${manifest.name} (${manifest.tracks.length} Tracks) · MashedUp Sample Pack`,
      description: desc,
      images: manifest.cover_url ? [{ url: manifest.cover_url }] : undefined,
    },
  };
}

const STEM_BADGE: Record<string, { label: string; color: string }> = {
  drums: { label: "DRM", color: "#3b82f6" },
  instrumental: { label: "INS", color: "#f59e0b" },
  vocals: { label: "VOX", color: "#a855f7" },
  // Graceful fallback for older 4-stem published packs
  bass: { label: "BAS", color: "#14b8a6" },
  melody: { label: "MEL", color: "#f59e0b" },
  other: { label: "INS", color: "#f59e0b" },
};

export default async function PackDetailPage({
  params,
}: {
  params: Promise<{ id: string }>;
}) {
  const { id } = await params;
  const [manifest, catalog] = await Promise.all([
    getPackManifest(id),
    getRawCatalogEntry(id),
  ]);

  if (!catalog || !manifest) {
    notFound();
  }

  const hdrs = await headers();
  const origin = resolveRequestOrigin(hdrs, "mashedup-packs.vercel.app");
  const shareUrl = `${origin}/pack/${manifest.id}`;

  const totalSize = manifest.tracks.reduce(
    (sum, t) => sum + t.stems.reduce((s, st) => s + (st.size_bytes || 0), 0),
    0
  );
  const totalLoops = manifest.tracks.reduce(
    (sum, t) => sum + (t.loops ?? []).filter((l) => !l.is_hidden).length,
    0
  );
  const bpms = manifest.tracks
    .map((t) => t.avg_bpm)
    .filter((v): v is number => typeof v === "number" && v > 0);
  const bpmRange =
    bpms.length > 0
      ? Math.round(Math.min(...bpms)) === Math.round(Math.max(...bpms))
        ? `${Math.round(bpms[0])} BPM`
        : `${Math.round(Math.min(...bpms))}–${Math.round(Math.max(...bpms))} BPM`
      : null;

  const uniqueTags = deduplicateTags(manifest.tags, 12);

  return (
    <div className="space-y-6">
      <Link
        href="/"
        className="inline-flex items-center gap-1.5 text-xs font-medium text-zinc-400 transition-colors hover:text-white"
      >
        <ArrowLeft className="size-3.5" />
        All Sample Packs
      </Link>

      <div className="flex flex-col gap-6 rounded-2xl border border-white/[0.08] bg-[#121217] p-6 md:flex-row">
        <div className="size-44 shrink-0 overflow-hidden rounded-xl border border-white/10 bg-gradient-to-br from-sky-600/30 via-purple-600/20 to-zinc-900">
          {manifest.cover_url ? (
            <img
              src={manifest.cover_url}
              alt={manifest.name}
              className="h-full w-full object-cover"
            />
          ) : (
            <div className="flex h-full w-full items-center justify-center">
              <Music2 className="size-12 text-zinc-500" />
            </div>
          )}
        </div>

        <div className="flex min-w-0 flex-1 flex-col gap-3">
          <div className="flex flex-wrap items-center gap-2">
            <span className="inline-flex items-center gap-1 rounded-full border border-sky-500/30 bg-sky-500/10 px-2.5 py-0.5 text-[11px] font-medium text-sky-300">
              <Sparkles className="size-3" />
              MashedUp Sample Pack v{manifest.version}
            </span>
            <span className="inline-flex items-center gap-1 font-mono text-xs text-zinc-400">
              <Download className="size-3" />
              {catalog.installs}{" "}
              {catalog.installs === 1 ? "install" : "installs"}
            </span>
          </div>

          <div>
            <h1 className="text-2xl font-bold tracking-tight text-white">
              {manifest.name}
            </h1>
            <p className="text-sm text-zinc-400">by {manifest.author}</p>
          </div>

          {manifest.description && (
            <p className="max-w-2xl text-sm text-zinc-300">
              {manifest.description}
            </p>
          )}

          <div className="flex flex-wrap items-center gap-2 font-mono text-xs">
            <span className="rounded-md bg-white/[0.06] px-2.5 py-1 text-zinc-200">
              {manifest.tracks.length}{" "}
              {manifest.tracks.length === 1 ? "Track" : "Tracks"}
            </span>
            <span className="inline-flex items-center gap-1 rounded-md bg-white/[0.06] px-2.5 py-1 text-zinc-200">
              <Layers className="size-3.5 text-emerald-400" />
              {totalLoops} Smart Loops
            </span>
            {bpmRange && (
              <span className="rounded-md bg-white/[0.06] px-2.5 py-1 text-zinc-200">
                {bpmRange}
              </span>
            )}
            <span className="rounded-md bg-white/[0.06] px-2.5 py-1 text-zinc-400">
              {formatBytes(totalSize)}
            </span>
          </div>

          {uniqueTags.length > 0 && (
            <div className="flex flex-wrap gap-1.5">
              {uniqueTags.map((tag) => (
                <span
                  key={tag.toLowerCase()}
                  className="rounded-full bg-sky-500/10 px-2.5 py-0.5 text-[11px] text-sky-300"
                >
                  #{tag}
                </span>
              ))}
            </div>
          )}

          <div className="mt-1">
            <PackShareActions packId={manifest.id} shareUrl={shareUrl} />
          </div>
        </div>
      </div>

      <div className="rounded-xl border border-sky-500/20 bg-sky-500/[0.06] px-4 py-3 text-xs text-sky-200">
        <strong>How to install in MashedUp:</strong> Copy the install link above, open{" "}
        <strong>MashedUp → Sample Packs → Discover Hub</strong>, paste the link into{" "}
        <em>Install from Link or Pack ID</em>, and click <strong>Install Pack</strong>. All
        3-stem audio, beatgrids, and curated loops will be ready on your Remix Decks!
      </div>

      <div className="space-y-3">
        <h2 className="text-sm font-semibold tracking-wider text-zinc-300 uppercase">
          Included Tracks ({manifest.tracks.length})
        </h2>

        <div className="space-y-2.5">
          {manifest.tracks.map((track, idx) => {
            const visibleLoops = (track.loops ?? []).filter((l) => !l.is_hidden);
            const camColor = track.camelot_key
              ? CAMELOT_COLORS[track.camelot_key.toUpperCase()] ?? "#d4d4d8"
              : "#a1a1aa";
            const trackBytes = track.stems.reduce(
              (acc, s) => acc + (s.size_bytes || 0),
              0
            );

            return (
              <div
                key={track.track_key}
                className="rounded-xl border border-white/[0.08] bg-[#121217] p-4"
              >
                <div className="flex flex-wrap items-center gap-3">
                  <span className="w-6 text-center font-mono text-xs text-zinc-500">
                    {idx + 1}
                  </span>
                  {track.artwork_url ? (
                    <img
                      src={track.artwork_url}
                      alt={track.title}
                      className="size-11 shrink-0 rounded-md object-cover ring-1 ring-white/10"
                    />
                  ) : (
                    <div className="flex size-11 shrink-0 items-center justify-center rounded-md bg-zinc-800 text-zinc-500">
                      <Music2 className="size-5" />
                    </div>
                  )}

                  <div className="min-w-0 flex-1">
                    <div className="truncate text-sm font-semibold text-white">
                      {track.title}
                    </div>
                    <div className="truncate text-xs text-zinc-400">
                      {track.artist || "Unknown Artist"}
                    </div>
                  </div>

                  <div className="flex flex-wrap items-center gap-2 font-mono text-xs">
                    {track.avg_bpm != null && track.avg_bpm > 0 && (
                      <span className="rounded bg-white/[0.06] px-2 py-0.5 text-zinc-200">
                        {Math.round(track.avg_bpm)} BPM
                      </span>
                    )}
                    {track.camelot_key && (
                      <span
                        className="rounded border border-white/10 bg-black/40 px-2 py-0.5 font-semibold"
                        style={{ color: camColor }}
                      >
                        {track.camelot_key}
                      </span>
                    )}
                    <span className="text-zinc-400">
                      {formatDuration(track.duration_sec)}
                    </span>
                    <span className="text-zinc-500">
                      {track.stems.length} stems · {formatBytes(trackBytes)}
                    </span>
                  </div>
                </div>

                {visibleLoops.length > 0 && (
                  <div className="mt-3 flex flex-wrap gap-1.5 pl-9">
                    {visibleLoops.slice(0, 16).map((lp) => {
                      const badge = STEM_BADGE[lp.stem_type] ?? {
                        label: (lp.stem_type ?? "").toUpperCase().slice(0, 3),
                        color: "#a1a1aa",
                      };
                      return (
                        <span
                          key={lp.id}
                          className="inline-flex items-center gap-1 rounded border border-white/[0.08] bg-black/40 px-2 py-0.5 text-[11px] text-zinc-300"
                        >
                          <span
                            className="font-mono text-[10px] font-bold"
                            style={{ color: badge.color }}
                          >
                            {badge.label}
                          </span>
                          <span className="max-w-[180px] truncate">{lp.label}</span>
                        </span>
                      );
                    })}
                    {visibleLoops.length > 16 && (
                      <span className="rounded bg-white/[0.04] px-2 py-0.5 font-mono text-[10px] text-zinc-400">
                        +{visibleLoops.length - 16} more loops
                      </span>
                    )}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}
