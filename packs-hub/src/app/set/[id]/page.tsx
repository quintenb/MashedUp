import type { Metadata } from "next";
import Link from "next/link";
import { headers } from "next/headers";
import { notFound } from "next/navigation";
import {
  ArrowLeft,
  Disc3,
  Download,
  Layers,
  Music2,
  Sliders,
} from "lucide-react";
import { PackShareActions } from "@/components/PackShareActions";
import { resolveRequestOrigin } from "@/lib/request";
import { getRawSetCatalogEntry, getSetManifest } from "@/lib/storage";
import { CAMELOT_COLORS, formatBytes } from "@/lib/types";
import { deduplicateTags } from "@/lib/validation";

export const dynamic = "force-dynamic";

export async function generateMetadata({
  params,
}: {
  params: Promise<{ id: string }>;
}): Promise<Metadata> {
  const { id } = await params;
  const [manifest, catalog] = await Promise.all([
    getSetManifest(id).catch(() => null),
    getRawSetCatalogEntry(id).catch(() => null),
  ]);
  if (!catalog || !manifest) {
    return { title: "Sample Set Not Found · MashedUp" };
  }
  const desc =
    manifest.description ||
    `${manifest.samples.length} stem samples arranged at ${Math.round(manifest.master_bpm)} BPM (${manifest.master_camelot}) — ready to import in MashedUp.`;
  return {
    title: `${manifest.name} · MashedUp Sample Set`,
    description: desc,
    openGraph: {
      title: `${manifest.name} (${manifest.samples.length} Samples · ${Math.round(manifest.master_bpm)} BPM ${manifest.master_camelot}) · MashedUp Sample Set`,
      description: desc,
      images: manifest.cover_url ? [{ url: manifest.cover_url }] : undefined,
    },
  };
}

const STEM_BADGE: Record<string, { label: string; color: string }> = {
  drums: { label: "DRM", color: "#3b82f6" },
  instrumental: { label: "INS", color: "#f59e0b" },
  vocals: { label: "VOX", color: "#a855f7" },
  audio: { label: "AUD", color: "#10b981" },
};

export default async function SetDetailPage({
  params,
}: {
  params: Promise<{ id: string }>;
}) {
  const { id } = await params;
  const [manifest, catalog] = await Promise.all([
    getSetManifest(id),
    getRawSetCatalogEntry(id),
  ]);

  if (!catalog || !manifest) {
    notFound();
  }

  const hdrs = await headers();
  const origin = resolveRequestOrigin(hdrs, "mashedup-packs.vercel.app");
  const shareUrl = `${origin}/set/${manifest.id}`;

  const totalSize = manifest.samples.reduce(
    (sum, s) => sum + s.stems.reduce((stSum, st) => stSum + (st.size_bytes || 0), 0),
    0
  );
  const tracksByKey = new Map(manifest.tracks.map((t) => [t.track_key, t]));
  const samplesByKey = new Map(manifest.samples.map((s) => [s.sample_key, s]));
  const masterKeyColor =
    CAMELOT_COLORS[(manifest.master_camelot ?? "").toUpperCase()] ?? "#d4d4d8";

  // Build populated lane list from lanes_state
  const populatedLanes: {
    lane: number;
    slots: { slot: number; sampleKey: string }[];
  }[] = [];
  if (Array.isArray(manifest.lanes_state)) {
    for (let lane = 0; lane < manifest.lanes_state.length; lane++) {
      const row = manifest.lanes_state[lane];
      if (!Array.isArray(row)) continue;
      const slots: { slot: number; sampleKey: string }[] = [];
      for (let slot = 0; slot < row.length; slot++) {
        const key = row[slot];
        if (typeof key === "string" && key && samplesByKey.has(key)) {
          slots.push({ slot, sampleKey: key });
        }
      }
      if (slots.length > 0) {
        populatedLanes.push({ lane, slots });
      }
    }
  }

  const activeScenes = (manifest.scenes || []).filter(
    (sc) => Array.isArray(sc.active_slots) && sc.active_slots.some((v) => v !== null)
  );

  const previewArtworks = Array.from(
    new Set(
      manifest.tracks
        .map((t) => t.artwork_url)
        .filter((u): u is string => Boolean(u))
    )
  ).slice(0, 4);

  const uniqueTags = deduplicateTags(manifest.tags, 12);

  return (
    <div className="space-y-6">
      <Link
        href="/"
        className="inline-flex items-center gap-1.5 text-xs font-medium text-zinc-400 transition-colors hover:text-white"
      >
        <ArrowLeft className="size-3.5" />
        All Sample Packs &amp; Sets
      </Link>

      <div className="flex flex-col gap-6 rounded-2xl border border-white/[0.08] bg-[#121217] p-6 md:flex-row">
        <div className="size-44 shrink-0 overflow-hidden rounded-xl border border-white/10 bg-gradient-to-br from-emerald-600/30 via-sky-600/20 to-zinc-900">
          {manifest.cover_url ? (
            <img
              src={manifest.cover_url}
              alt={manifest.name}
              className="h-full w-full object-cover"
            />
          ) : previewArtworks.length === 1 ? (
            <img
              src={previewArtworks[0]}
              alt={manifest.name}
              className="h-full w-full object-cover"
            />
          ) : previewArtworks.length > 1 ? (
            <div
              className={`grid h-full w-full grid-cols-2 gap-0.5 bg-black/40 ${
                previewArtworks.length === 2 ? "grid-rows-1" : "grid-rows-2"
              }`}
            >
              {previewArtworks.map((url, idx) => (
                <img
                  key={`${url}-${idx}`}
                  src={url}
                  alt=""
                  className="h-full w-full object-cover"
                />
              ))}
            </div>
          ) : (
            <div className="flex h-full w-full items-center justify-center">
              <Disc3 className="size-12 text-emerald-400/80" />
            </div>
          )}
        </div>

        <div className="flex min-w-0 flex-1 flex-col gap-3">
          <div className="flex flex-wrap items-center gap-2">
            <span className="inline-flex items-center gap-1 rounded-full border border-emerald-500/35 bg-emerald-500/10 px-2.5 py-0.5 text-[11px] font-medium text-emerald-300">
              <Sliders className="size-3" />
              MashedUp Sample Set
            </span>
            <span className="inline-flex items-center gap-1 font-mono text-xs text-zinc-400">
              <Download className="size-3" />
              {catalog.installs}{" "}
              {catalog.installs === 1 ? "import" : "imports"}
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
            <span className="rounded-md bg-white/[0.06] px-2.5 py-1 text-zinc-100">
              {manifest.master_bpm.toFixed(1)} BPM
            </span>
            <span
              className="rounded-md border border-white/10 bg-black/40 px-2.5 py-1 font-semibold"
              style={{ color: masterKeyColor }}
            >
              {manifest.master_camelot}
            </span>
            <span className="inline-flex items-center gap-1 rounded-md bg-white/[0.06] px-2.5 py-1 text-zinc-200">
              <Layers className="size-3.5 text-emerald-400" />
              {manifest.samples.length}{" "}
              {manifest.samples.length === 1 ? "Sample" : "Samples"}
            </span>
            <span className="rounded-md bg-white/[0.06] px-2.5 py-1 text-zinc-200">
              {populatedLanes.length}{" "}
              {populatedLanes.length === 1 ? "Lane" : "Lanes"}
            </span>
            {activeScenes.length > 0 && (
              <span className="rounded-md bg-white/[0.06] px-2.5 py-1 text-zinc-300">
                {activeScenes.length}{" "}
                {activeScenes.length === 1 ? "Scene" : "Scenes"}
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
                  className="rounded-full bg-emerald-500/10 px-2.5 py-0.5 text-[11px] text-emerald-300"
                >
                  #{tag}
                </span>
              ))}
            </div>
          )}

          <div className="mt-1">
            <PackShareActions
              packId={manifest.id}
              shareUrl={shareUrl}
              copyLabel="Copy Share / Import Link"
              copiedLabel="Import Link Copied!"
            />
          </div>
        </div>
      </div>

      <div className="rounded-xl border border-emerald-500/20 bg-emerald-500/[0.06] px-4 py-3 text-xs text-emerald-200">
        <strong>How to import in MashedUp:</strong> Copy the share link above, open{" "}
        <strong>MashedUp</strong> → click <strong>SETS → Load</strong> (or{" "}
        <strong>Library → Sample Packs → Discover Hub</strong>), paste the link, and
        click <strong>Import &amp; Load Set</strong>. Every lane, pad, stem slice,
        Master BPM, and Camelot Key loads instantly!
      </div>

      <div className="space-y-3">
        <h2 className="text-sm font-semibold tracking-wider text-zinc-300 uppercase">
          Sample Bank Layout ({populatedLanes.length} Active Lanes ·{" "}
          {manifest.samples.length} Samples)
        </h2>

        {populatedLanes.length === 0 ? (
          <div className="space-y-3 rounded-xl border border-white/[0.08] bg-[#121217] p-5">
            <p className="text-xs text-zinc-400">
              No active lane assignments were recorded for this set&apos;s pad grid.
              {manifest.samples.length > 0
                ? " All included stem samples are still bundled and ready to import:"
                : ""}
            </p>
            {manifest.samples.length > 0 && (
              <div className="grid grid-cols-1 gap-2 md:grid-cols-2">
                {manifest.samples.map((smp) => {
                  const trk = tracksByKey.get(smp.track_key);
                  const stemsList =
                    smp.active_stems && smp.active_stems.length > 0
                      ? smp.active_stems
                      : [smp.stem_type];
                  const bpm = smp.bpm_override ?? trk?.avg_bpm;
                  const key = smp.camelot_override ?? trk?.camelot_key;
                  const camColor = key
                    ? CAMELOT_COLORS[key.toUpperCase()] ?? "#d4d4d8"
                    : "#a1a1aa";

                  return (
                    <div
                      key={smp.sample_key}
                      className="flex items-center gap-2.5 rounded-lg border border-white/[0.06] bg-black/40 p-2.5"
                    >
                      {trk?.artwork_url ? (
                        <img
                          src={trk.artwork_url}
                          alt={trk.title}
                          className="size-8 shrink-0 rounded object-cover ring-1 ring-white/10"
                        />
                      ) : (
                        <div className="flex size-8 shrink-0 items-center justify-center rounded bg-zinc-800 text-zinc-500">
                          <Music2 className="size-3.5" />
                        </div>
                      )}

                      <div className="min-w-0 flex-1">
                        <div className="truncate text-xs font-semibold text-white">
                          {smp.label}
                        </div>
                        <div className="truncate text-[11px] text-zinc-400">
                          {trk?.title ?? "Sample"}
                          {trk?.artist ? ` · ${trk.artist}` : ""}
                        </div>
                      </div>

                      <div className="flex shrink-0 flex-wrap items-center justify-end gap-1 font-mono text-[10px]">
                        {stemsList.map((st, stIdx) => {
                          const badge = STEM_BADGE[st] ?? {
                            label: (st ?? "").toUpperCase().slice(0, 3),
                            color: "#a1a1aa",
                          };
                          return (
                            <span
                              key={`${st}-${stIdx}`}
                              className="rounded border border-white/10 bg-white/[0.04] px-1.5 py-0.5 font-bold"
                              style={{ color: badge.color }}
                            >
                              {badge.label}
                            </span>
                          );
                        })}
                        {bpm != null && bpm > 0 && (
                          <span className="rounded bg-white/[0.06] px-1.5 py-0.5 text-zinc-300">
                            {Math.round(bpm)}
                          </span>
                        )}
                        {key && (
                          <span
                            className="rounded border border-white/10 bg-black/40 px-1.5 py-0.5 font-semibold"
                            style={{ color: camColor }}
                          >
                            {key}
                          </span>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        ) : (
          <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
            {populatedLanes.map(({ lane, slots }) => (
              <div
                key={lane}
                className="rounded-xl border border-white/[0.08] bg-[#121217] p-4"
              >
                <div className="mb-2.5 flex items-center justify-between">
                  <span className="font-mono text-xs font-bold tracking-wider text-zinc-200 uppercase">
                    Lane {lane + 1}
                  </span>
                  <span className="font-mono text-[11px] text-zinc-500">
                    {slots.length} {slots.length === 1 ? "pad" : "pads"}
                  </span>
                </div>

                <div className="space-y-2">
                  {slots.map(({ slot, sampleKey }) => {
                    const smp = samplesByKey.get(sampleKey)!;
                    const trk = tracksByKey.get(smp.track_key);
                    const stemsList =
                      smp.active_stems && smp.active_stems.length > 0
                        ? smp.active_stems
                        : [smp.stem_type];
                    const bpm = smp.bpm_override ?? trk?.avg_bpm;
                    const key = smp.camelot_override ?? trk?.camelot_key;
                    const camColor = key
                      ? CAMELOT_COLORS[key.toUpperCase()] ?? "#d4d4d8"
                      : "#a1a1aa";

                    return (
                      <div
                        key={`${lane}-${slot}-${sampleKey}`}
                        className="flex items-center gap-2.5 rounded-lg border border-white/[0.06] bg-black/40 p-2.5"
                      >
                        <span className="flex size-6 shrink-0 items-center justify-center rounded bg-white/[0.06] font-mono text-[10px] font-bold text-zinc-300">
                          S{slot + 1}
                        </span>

                        {trk?.artwork_url ? (
                          <img
                            src={trk.artwork_url}
                            alt={trk.title}
                            className="size-8 shrink-0 rounded object-cover ring-1 ring-white/10"
                          />
                        ) : (
                          <div className="flex size-8 shrink-0 items-center justify-center rounded bg-zinc-800 text-zinc-500">
                            <Music2 className="size-3.5" />
                          </div>
                        )}

                        <div className="min-w-0 flex-1">
                          <div className="truncate text-xs font-semibold text-white">
                            {smp.label}
                          </div>
                          <div className="truncate text-[11px] text-zinc-400">
                            {trk?.title ?? "Sample"}
                            {trk?.artist ? ` · ${trk.artist}` : ""}
                          </div>
                        </div>

                        <div className="flex shrink-0 flex-wrap items-center justify-end gap-1 font-mono text-[10px]">
                          {stemsList.map((st, stIdx) => {
                            const badge = STEM_BADGE[st] ?? {
                              label: (st ?? "").toUpperCase().slice(0, 3),
                              color: "#a1a1aa",
                            };
                            return (
                              <span
                                key={`${st}-${stIdx}`}
                                className="rounded border border-white/10 bg-white/[0.04] px-1.5 py-0.5 font-bold"
                                style={{ color: badge.color }}
                              >
                                {badge.label}
                              </span>
                            );
                          })}
                          {bpm != null && bpm > 0 && (
                            <span className="rounded bg-white/[0.06] px-1.5 py-0.5 text-zinc-300">
                              {Math.round(bpm)}
                            </span>
                          )}
                          {key && (
                            <span
                              className="rounded border border-white/10 bg-black/40 px-1.5 py-0.5 font-semibold"
                              style={{ color: camColor }}
                            >
                              {key}
                            </span>
                          )}
                        </div>
                      </div>
                    );
                  })}
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
