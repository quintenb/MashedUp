"use client";

import React, { useMemo, useState } from "react";
import Link from "next/link";
import {
  Check,
  Copy,
  Disc3,
  Download,
  Layers,
  Music2,
  Package,
  Search,
  Sparkles,
} from "lucide-react";
import { CAMELOT_COLORS, formatBytes, type PackSummary } from "@/lib/types";

interface PackHubBrowserProps {
  initialPacks: PackSummary[];
  origin: string;
}

const ACCENT_GRADIENTS: Record<string, string> = {
  blue: "from-blue-600/40 via-sky-500/20 to-zinc-900",
  purple: "from-purple-600/40 via-fuchsia-500/20 to-zinc-900",
  teal: "from-teal-600/40 via-emerald-500/20 to-zinc-900",
  amber: "from-amber-600/40 via-orange-500/20 to-zinc-900",
  rose: "from-rose-600/40 via-pink-500/20 to-zinc-900",
  indigo: "from-indigo-600/40 via-blue-500/20 to-zinc-900",
};

export const PackHubBrowser: React.FC<PackHubBrowserProps> = ({
  initialPacks,
  origin,
}) => {
  const [query, setQuery] = useState("");
  const [copiedId, setCopiedId] = useState<string | null>(null);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return initialPacks;
    return initialPacks.filter((p) => {
      if (p.name.toLowerCase().includes(q)) return true;
      if (p.author.toLowerCase().includes(q)) return true;
      if (p.description.toLowerCase().includes(q)) return true;
      if (p.tags.some((t) => t.toLowerCase().includes(q))) return true;
      if (p.camelot_keys.some((k) => k.toLowerCase().includes(q))) return true;
      if (
        p.tracks_preview.some(
          (t) =>
            t.title.toLowerCase().includes(q) ||
            (t.artist?.toLowerCase().includes(q) ?? false)
        )
      ) {
        return true;
      }
      return false;
    });
  }, [initialPacks, query]);

  const handleCopyShare = async (e: React.MouseEvent, id: string) => {
    e.preventDefault();
    e.stopPropagation();
    const url = `${origin || window.location.origin}/pack/${id}`;
    try {
      await navigator.clipboard.writeText(url);
      setCopiedId(id);
      setTimeout(() => setCopiedId((prev) => (prev === id ? null : prev)), 2000);
    } catch {
      // Ignore clipboard failures
    }
  };

  return (
    <div className="space-y-6">
      <div className="flex flex-col gap-4 rounded-2xl border border-white/[0.08] bg-gradient-to-br from-[#14151c] via-[#111116] to-[#0d0d11] p-6 sm:flex-row sm:items-center sm:justify-between">
        <div className="space-y-1.5">
          <div className="inline-flex items-center gap-1.5 rounded-full border border-sky-500/30 bg-sky-500/10 px-2.5 py-0.5 text-[11px] font-medium text-sky-300">
            <Sparkles className="size-3" />
            Ready-to-mix multi-track stem packs
          </div>
          <h1 className="text-2xl font-bold tracking-tight text-white">
            MashedUp Sample Packs
          </h1>
          <p className="max-w-xl text-sm text-zinc-400">
            Install curated multi-track stem packs directly into MashedUp — complete
            with 4-stem audio, dynamic beatgrids, Camelot keys, and smart loop slots.
          </p>
        </div>

        <div className="relative w-full sm:w-72">
          <Search className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-zinc-500" />
          <input
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Search packs, tracks, tags, key..."
            className="h-10 w-full rounded-xl border border-white/10 bg-[#0b0b0e] pr-3 pl-9 text-sm text-zinc-100 placeholder:text-zinc-500 focus:border-sky-500/60 focus:outline-none"
          />
        </div>
      </div>

      {filtered.length === 0 ? (
        <div className="flex flex-col items-center justify-center rounded-2xl border border-dashed border-white/10 bg-[#101014] px-6 py-16 text-center">
          <Package className="mb-3 size-10 text-zinc-600" />
          <h2 className="text-base font-semibold text-zinc-200">
            {initialPacks.length === 0
              ? "No sample packs published yet"
              : "No sample packs match your search"}
          </h2>
          <p className="mt-1 max-w-md text-xs text-zinc-400">
            Create a Sample Pack inside the MashedUp desktop app from your analyzed
            tracks and click <span className="font-semibold text-zinc-200">Publish Online</span>{" "}
            to share it here.
          </p>
        </div>
      ) : (
        <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3">
          {filtered.map((pack) => {
            const grad =
              ACCENT_GRADIENTS[pack.accent_color ?? "blue"] ??
              ACCENT_GRADIENTS.blue;
            const bpmText =
              pack.bpm_min && pack.bpm_max
                ? Math.round(pack.bpm_min) === Math.round(pack.bpm_max)
                  ? `${Math.round(pack.bpm_min)} BPM`
                  : `${Math.round(pack.bpm_min)}–${Math.round(pack.bpm_max)} BPM`
                : null;

            return (
              <Link
                key={pack.id}
                href={`/pack/${pack.id}`}
                className="group flex flex-col overflow-hidden rounded-2xl border border-white/[0.08] bg-[#121217] transition-all hover:border-sky-500/40 hover:bg-[#16171e]"
              >
                <div
                  className={`relative h-36 w-full overflow-hidden bg-gradient-to-br ${grad}`}
                >
                  {pack.cover_url ? (
                    <img
                      src={pack.cover_url}
                      alt={pack.name}
                      className="h-full w-full object-cover transition-transform duration-300 group-hover:scale-105"
                    />
                  ) : (
                    <div className="flex h-full w-full items-center justify-center">
                      <div className="grid grid-cols-2 gap-1.5 opacity-80">
                        {pack.tracks_preview.slice(0, 4).map((t) =>
                          t.artwork_url ? (
                            <img
                              key={t.track_key}
                              src={t.artwork_url}
                              alt=""
                              className="size-12 rounded-md object-cover ring-1 ring-white/15"
                            />
                          ) : (
                            <div
                              key={t.track_key}
                              className="flex size-12 items-center justify-center rounded-md bg-black/40 text-zinc-400 ring-1 ring-white/10"
                            >
                              <Music2 className="size-5" />
                            </div>
                          )
                        )}
                      </div>
                    </div>
                  )}

                  <div className="absolute inset-x-0 bottom-0 h-16 bg-gradient-to-t from-[#121217] to-transparent" />
                  <div className="absolute top-2.5 right-2.5 flex items-center gap-1.5">
                    <span className="rounded-md bg-black/70 px-2 py-0.5 font-mono text-[11px] font-semibold text-zinc-200 backdrop-blur-sm">
                      {pack.track_count} {pack.track_count === 1 ? "track" : "tracks"}
                    </span>
                  </div>
                </div>

                <div className="flex flex-1 flex-col gap-3 p-4">
                  <div>
                    <h2 className="truncate text-base font-semibold text-white group-hover:text-sky-300">
                      {pack.name}
                    </h2>
                    <p className="text-xs text-zinc-400">by {pack.author}</p>
                    {pack.description && (
                      <p className="mt-1.5 line-clamp-2 text-xs text-zinc-400">
                        {pack.description}
                      </p>
                    )}
                  </div>

                  <div className="flex flex-wrap items-center gap-1.5 font-mono text-[11px]">
                    {bpmText && (
                      <span className="rounded bg-white/[0.06] px-2 py-0.5 text-zinc-200">
                        {bpmText}
                      </span>
                    )}
                    <span className="inline-flex items-center gap-1 rounded bg-white/[0.06] px-2 py-0.5 text-zinc-300">
                      <Layers className="size-3 text-emerald-400" />
                      {pack.loop_count} loops
                    </span>
                    <span className="rounded bg-white/[0.06] px-2 py-0.5 text-zinc-400">
                      {formatBytes(pack.total_size_bytes)}
                    </span>
                  </div>

                  {pack.camelot_keys.length > 0 && (
                    <div className="flex flex-wrap gap-1">
                      {pack.camelot_keys.slice(0, 6).map((k) => (
                        <span
                          key={k}
                          className="rounded border border-white/10 bg-black/40 px-1.5 py-0.5 font-mono text-[10px] font-semibold"
                          style={{ color: CAMELOT_COLORS[k] ?? "#d4d4d8" }}
                        >
                          {k}
                        </span>
                      ))}
                    </div>
                  )}

                  {pack.tags.length > 0 && (
                    <div className="flex flex-wrap gap-1">
                      {pack.tags.slice(0, 4).map((tag) => (
                        <span
                          key={tag}
                          className="rounded-full bg-sky-500/10 px-2 py-0.5 text-[10px] text-sky-300"
                        >
                          #{tag}
                        </span>
                      ))}
                    </div>
                  )}

                  <div className="mt-auto flex items-center justify-between border-t border-white/[0.06] pt-3">
                    <span className="inline-flex items-center gap-1 font-mono text-[11px] text-zinc-400">
                      <Download className="size-3" />
                      {pack.installs} {pack.installs === 1 ? "install" : "installs"}
                    </span>

                    <button
                      type="button"
                      onClick={(e) => void handleCopyShare(e, pack.id)}
                      className="inline-flex items-center gap-1 rounded-md border border-white/10 bg-white/[0.05] px-2.5 py-1 text-[11px] font-medium text-zinc-200 transition-colors hover:border-sky-500/50 hover:bg-sky-500/15 hover:text-sky-200"
                    >
                      {copiedId === pack.id ? (
                        <>
                          <Check className="size-3 text-emerald-400" />
                          Copied Link
                        </>
                      ) : (
                        <>
                          <Copy className="size-3" />
                          Copy Install Link
                        </>
                      )}
                    </button>
                  </div>
                </div>
              </Link>
            );
          })}
        </div>
      )}

      <div className="flex items-center justify-between rounded-xl border border-white/[0.06] bg-[#101014] px-4 py-3 text-xs text-zinc-400">
        <div className="flex items-center gap-2">
          <Disc3 className="size-4 text-sky-400" />
          <span>
            In MashedUp, open the <strong className="text-zinc-200">Sample Packs</strong>{" "}
            tab → <strong className="text-zinc-200">Discover Hub</strong> to browse or
            paste any pack link for 1-click install.
          </span>
        </div>
      </div>
    </div>
  );
};
