"use client";

import React, { useMemo, useState } from "react";
import Link from "next/link";
import {
  AlertTriangle,
  Check,
  Copy,
  Disc3,
  Download,
  Layers,
  Music2,
  Package,
  Search,
  Sliders,
  Sparkles,
} from "lucide-react";
import {
  CAMELOT_COLORS,
  formatBytes,
  type PackSummary,
  type SetSummary,
} from "@/lib/types";

interface PackHubBrowserProps {
  initialPacks: PackSummary[];
  initialSets: SetSummary[];
  origin: string;
  loadError?: string | null;
}

const ACCENT_GRADIENTS: Record<string, string> = {
  blue: "from-blue-600/40 via-sky-500/20 to-zinc-900",
  purple: "from-purple-600/40 via-fuchsia-500/20 to-zinc-900",
  teal: "from-teal-600/40 via-emerald-500/20 to-zinc-900",
  amber: "from-amber-600/40 via-orange-500/20 to-zinc-900",
  rose: "from-rose-600/40 via-pink-500/20 to-zinc-900",
  indigo: "from-indigo-600/40 via-blue-500/20 to-zinc-900",
};

type HubTab = "all" | "packs" | "sets";

function uniqueDisplayTags(tags: string[] | undefined, limit = 4): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of tags ?? []) {
    const trimmed = (raw ?? "").trim();
    if (!trimmed) continue;
    const key = trimmed.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(trimmed);
    if (out.length >= limit) break;
  }
  return out;
}

export const PackHubBrowser: React.FC<PackHubBrowserProps> = ({
  initialPacks,
  initialSets,
  origin,
  loadError = null,
}) => {
  const [tab, setTab] = useState<HubTab>("all");
  const [query, setQuery] = useState("");
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  const filteredPacks = useMemo(() => {
    const q = (query ?? "").trim().toLowerCase();
    if (!q) return initialPacks;
    return initialPacks.filter((p) => {
      if ((p.name ?? "").toLowerCase().includes(q)) return true;
      if ((p.author ?? "").toLowerCase().includes(q)) return true;
      if ((p.description ?? "").toLowerCase().includes(q)) return true;
      if ((p.tags ?? []).some((t) => (t ?? "").toLowerCase().includes(q))) return true;
      if ((p.camelot_keys ?? []).some((k) => (k ?? "").toLowerCase().includes(q)))
        return true;
      if (
        (p.tracks_preview ?? []).some(
          (t) =>
            (t.title ?? "").toLowerCase().includes(q) ||
            (t.artist ?? "").toLowerCase().includes(q)
        )
      ) {
        return true;
      }
      return false;
    });
  }, [initialPacks, query]);

  const filteredSets = useMemo(() => {
    const q = (query ?? "").trim().toLowerCase();
    if (!q) return initialSets;
    return initialSets.filter((s) => {
      if ((s.name ?? "").toLowerCase().includes(q)) return true;
      if ((s.author ?? "").toLowerCase().includes(q)) return true;
      if ((s.description ?? "").toLowerCase().includes(q)) return true;
      if ((s.master_camelot ?? "").toLowerCase().includes(q)) return true;
      if ((s.tags ?? []).some((t) => (t ?? "").toLowerCase().includes(q))) return true;
      if (
        (s.samples_preview ?? []).some(
          (smp) =>
            (smp.label ?? "").toLowerCase().includes(q) ||
            (smp.track_title ?? "").toLowerCase().includes(q) ||
            (smp.track_artist ?? "").toLowerCase().includes(q)
        )
      ) {
        return true;
      }
      return false;
    });
  }, [initialSets, query]);

  const showPacks = tab === "all" || tab === "packs";
  const showSets = tab === "all" || tab === "sets";
  const visibleCount =
    (showPacks ? filteredPacks.length : 0) + (showSets ? filteredSets.length : 0);

  const handleCopyShare = async (
    e: React.MouseEvent,
    kind: "pack" | "set",
    id: string
  ) => {
    e.preventDefault();
    e.stopPropagation();
    const url = `${origin || window.location.origin}/${kind}/${id}`;
    const key = `${kind}:${id}`;
    try {
      await navigator.clipboard.writeText(url);
      setCopiedKey(key);
      setTimeout(() => setCopiedKey((prev) => (prev === key ? null : prev)), 2000);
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
            Ready-to-mix multi-stem packs &amp; live sample sets
          </div>
          <h1 className="text-2xl font-bold tracking-tight text-white">
            MashedUp Sample Packs &amp; Sets
          </h1>
          <p className="max-w-xl text-sm text-zinc-400">
            Share and import curated multi-track stem packs or ready-to-play 16-lane
            Sample Sets directly into MashedUp with a single URL.
          </p>
        </div>

        <div className="flex w-full flex-col gap-2 sm:w-80">
          <div className="relative">
            <Search className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-zinc-500" />
            <input
              type="text"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Search packs, sets, tracks, tags, key..."
              className="h-10 w-full rounded-xl border border-white/10 bg-[#0b0b0e] pr-3 pl-9 text-sm text-zinc-100 placeholder:text-zinc-500 focus:border-sky-500/60 focus:outline-none"
            />
          </div>

          <div className="flex items-center rounded-xl border border-white/[0.08] bg-[#0b0b0e] p-1 text-xs">
            {(
              [
                {
                  id: "all",
                  label: "All",
                  count: filteredPacks.length + filteredSets.length,
                },
                { id: "packs", label: "Packs", count: filteredPacks.length },
                { id: "sets", label: "Sets", count: filteredSets.length },
              ] as const
            ).map((opt) => (
              <button
                key={opt.id}
                type="button"
                onClick={() => setTab(opt.id)}
                className={`flex flex-1 items-center justify-center gap-1.5 rounded-lg py-1.5 font-medium transition-colors ${
                  tab === opt.id
                    ? "bg-sky-600 text-white"
                    : "text-zinc-400 hover:text-zinc-200"
                }`}
              >
                <span>{opt.label}</span>
                <span className="rounded bg-black/25 px-1.5 font-mono text-[10px]">
                  {opt.count}
                </span>
              </button>
            ))}
          </div>
        </div>
      </div>

      {loadError && (
        <div
          role="alert"
          className="flex items-start gap-2.5 rounded-xl border border-amber-500/30 bg-amber-500/10 px-4 py-3 text-xs text-amber-200"
        >
          <AlertTriangle className="mt-0.5 size-4 shrink-0 text-amber-400" />
          <span>{loadError}</span>
        </div>
      )}

      {visibleCount === 0 ? (
        <div className="flex flex-col items-center justify-center rounded-2xl border border-dashed border-white/10 bg-[#101014] px-6 py-16 text-center">
          {loadError && !query.trim() ? (
            <>
              <AlertTriangle className="mb-3 size-10 text-amber-500/70" />
              <h2 className="text-base font-semibold text-zinc-200">
                Catalog temporarily unavailable
              </h2>
              <p className="mt-1 max-w-md text-xs text-zinc-400">{loadError}</p>
            </>
          ) : (
            <>
              <Package className="mb-3 size-10 text-zinc-600" />
              <h2 className="text-base font-semibold text-zinc-200">
                {initialPacks.length === 0 && initialSets.length === 0
                  ? "No sample packs or sets published yet"
                  : "Nothing matches your filter"}
              </h2>
              <p className="mt-1 max-w-md text-xs text-zinc-400">
                Publish a Sample Pack or Share a Sample Set inside the MashedUp desktop
                app to generate a shareable URL that anyone can import.
              </p>
            </>
          )}
        </div>
      ) : (
        <div className="space-y-8">
          {showSets && filteredSets.length > 0 && (
            <section className="space-y-3">
              {tab === "all" && (
                <div className="flex items-center justify-between">
                  <h2 className="flex items-center gap-2 text-sm font-semibold tracking-wider text-zinc-300 uppercase">
                    <Sliders className="size-4 text-emerald-400" />
                    Sample Sets ({filteredSets.length})
                  </h2>
                </div>
              )}

              <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3">
                {filteredSets.map((set) => {
                  const grad =
                    ACCENT_GRADIENTS[set.accent_color ?? "teal"] ??
                    ACCENT_GRADIENTS.teal;
                  const camColor =
                    CAMELOT_COLORS[(set.master_camelot ?? "").toUpperCase()] ??
                    "#d4d4d8";
                  const uniqueArtworks = Array.from(
                    new Set(
                      (set.samples_preview ?? [])
                        .map((s) => s.artwork_url)
                        .filter((u): u is string => Boolean(u))
                    )
                  ).slice(0, 4);
                  const displayTags = uniqueDisplayTags(set.tags, 4);
                  const copyKey = `set:${set.id}`;

                  return (
                    <article
                      key={set.id}
                      className="group relative flex flex-col overflow-hidden rounded-2xl border border-white/[0.08] bg-[#121217] transition-all hover:border-emerald-500/45 hover:bg-[#16171e]"
                    >
                      <div
                        className={`relative h-36 w-full overflow-hidden bg-gradient-to-br ${grad}`}
                      >
                        {set.cover_url ? (
                          <img
                            src={set.cover_url}
                            alt={set.name}
                            className="h-full w-full object-cover transition-transform duration-300 group-hover:scale-105"
                          />
                        ) : uniqueArtworks.length === 1 ? (
                          <img
                            src={uniqueArtworks[0]}
                            alt={set.name}
                            className="h-full w-full object-cover transition-transform duration-300 group-hover:scale-105"
                          />
                        ) : uniqueArtworks.length > 1 ? (
                          <div className="flex h-full w-full items-center justify-center">
                            <div className="grid grid-cols-2 gap-1.5 opacity-85">
                              {uniqueArtworks.map((url, i) => (
                                <img
                                  key={`${url}-${i}`}
                                  src={url}
                                  alt=""
                                  className="size-12 rounded-md object-cover ring-1 ring-white/15"
                                />
                              ))}
                            </div>
                          </div>
                        ) : (
                          <div className="flex h-full w-full items-center justify-center">
                            <Disc3 className="size-11 text-emerald-400/70" />
                          </div>
                        )}

                        <div className="absolute inset-x-0 bottom-0 h-16 bg-gradient-to-t from-[#121217] to-transparent" />
                        <div className="absolute top-2.5 left-2.5">
                          <span className="inline-flex items-center gap-1 rounded-md border border-emerald-500/40 bg-emerald-500/20 px-2 py-0.5 font-mono text-[10px] font-semibold text-emerald-200 backdrop-blur-sm">
                            <Sliders className="size-2.5" />
                            SET
                          </span>
                        </div>
                        <div className="absolute top-2.5 right-2.5">
                          <span className="rounded-md bg-black/70 px-2 py-0.5 font-mono text-[11px] font-semibold text-zinc-200 backdrop-blur-sm">
                            {set.sample_count}{" "}
                            {set.sample_count === 1 ? "sample" : "samples"}
                          </span>
                        </div>
                      </div>

                      <div className="flex flex-1 flex-col gap-3 p-4">
                        <div>
                          <h3 className="truncate text-base font-semibold text-white group-hover:text-emerald-300">
                            <Link
                              href={`/set/${set.id}`}
                              className="after:absolute after:inset-0 focus:outline-none"
                            >
                              {set.name}
                            </Link>
                          </h3>
                          <p className="text-xs text-zinc-400">by {set.author}</p>
                          {set.description && (
                            <p className="mt-1.5 line-clamp-2 text-xs text-zinc-400">
                              {set.description}
                            </p>
                          )}
                        </div>

                        <div className="flex flex-wrap items-center gap-1.5 font-mono text-[11px]">
                          <span className="rounded bg-white/[0.06] px-2 py-0.5 text-zinc-200">
                            {Math.round(set.master_bpm)} BPM
                          </span>
                          <span
                            className="rounded border border-white/10 bg-black/40 px-1.5 py-0.5 font-semibold"
                            style={{ color: camColor }}
                          >
                            {set.master_camelot}
                          </span>
                          <span className="rounded bg-white/[0.06] px-2 py-0.5 text-zinc-300">
                            {set.track_count}{" "}
                            {set.track_count === 1 ? "track" : "tracks"}
                          </span>
                          <span className="rounded bg-white/[0.06] px-2 py-0.5 text-zinc-400">
                            {formatBytes(set.total_size_bytes)}
                          </span>
                        </div>

                        {(set.samples_preview ?? []).length > 0 && (
                          <div className="flex flex-wrap gap-1">
                            {(set.samples_preview ?? []).slice(0, 4).map((smp) => (
                              <span
                                key={smp.sample_key}
                                className="max-w-[140px] truncate rounded border border-white/[0.07] bg-black/40 px-1.5 py-0.5 text-[10px] text-zinc-300"
                              >
                                {smp.label}
                              </span>
                            ))}
                            {(set.samples_preview ?? []).length > 4 && (
                              <span className="rounded bg-white/[0.04] px-1.5 py-0.5 font-mono text-[10px] text-zinc-400">
                                +{(set.samples_preview ?? []).length - 4} more
                              </span>
                            )}
                          </div>
                        )}

                        {displayTags.length > 0 && (
                          <div className="flex flex-wrap gap-1">
                            {displayTags.map((tag) => (
                              <span
                                key={tag.toLowerCase()}
                                className="rounded-full bg-emerald-500/10 px-2 py-0.5 text-[10px] text-emerald-300"
                              >
                                #{tag}
                              </span>
                            ))}
                          </div>
                        )}

                        <div className="mt-auto flex items-center justify-between border-t border-white/[0.06] pt-3">
                          <span className="inline-flex items-center gap-1 font-mono text-[11px] text-zinc-400">
                            <Download className="size-3" />
                            {set.installs}{" "}
                            {set.installs === 1 ? "import" : "imports"}
                          </span>

                          <button
                            type="button"
                            onClick={(e) => void handleCopyShare(e, "set", set.id)}
                            className="relative z-10 inline-flex items-center gap-1 rounded-md border border-white/10 bg-white/[0.05] px-2.5 py-1 text-[11px] font-medium text-zinc-200 transition-colors hover:border-emerald-500/50 hover:bg-emerald-500/15 hover:text-emerald-200"
                          >
                            {copiedKey === copyKey ? (
                              <>
                                <Check className="size-3 text-emerald-400" />
                                Copied Link
                              </>
                            ) : (
                              <>
                                <Copy className="size-3" />
                                Copy Import Link
                              </>
                            )}
                          </button>
                        </div>
                      </div>
                    </article>
                  );
                })}
              </div>
            </section>
          )}

          {showPacks && filteredPacks.length > 0 && (
            <section className="space-y-3">
              {tab === "all" && (
                <div className="flex items-center justify-between">
                  <h2 className="flex items-center gap-2 text-sm font-semibold tracking-wider text-zinc-300 uppercase">
                    <Package className="size-4 text-sky-400" />
                    Sample Packs ({filteredPacks.length})
                  </h2>
                </div>
              )}

              <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3">
                {filteredPacks.map((pack) => {
                  const grad =
                    ACCENT_GRADIENTS[pack.accent_color ?? "blue"] ??
                    ACCENT_GRADIENTS.blue;
                  const bpmText =
                    pack.bpm_min != null &&
                    pack.bpm_min > 0 &&
                    pack.bpm_max != null &&
                    pack.bpm_max > 0
                      ? Math.round(pack.bpm_min) === Math.round(pack.bpm_max)
                        ? `${Math.round(pack.bpm_min)} BPM`
                        : `${Math.round(pack.bpm_min)}–${Math.round(pack.bpm_max)} BPM`
                      : null;
                  const displayTags = uniqueDisplayTags(pack.tags, 4);
                  const copyKey = `pack:${pack.id}`;

                  return (
                    <article
                      key={pack.id}
                      className="group relative flex flex-col overflow-hidden rounded-2xl border border-white/[0.08] bg-[#121217] transition-all hover:border-sky-500/40 hover:bg-[#16171e]"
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
                              {(pack.tracks_preview ?? []).slice(0, 4).map((t) =>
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
                        <div className="absolute top-2.5 left-2.5">
                          <span className="inline-flex items-center gap-1 rounded-md border border-sky-500/40 bg-sky-500/20 px-2 py-0.5 font-mono text-[10px] font-semibold text-sky-200 backdrop-blur-sm">
                            <Package className="size-2.5" />
                            PACK
                          </span>
                        </div>
                        <div className="absolute top-2.5 right-2.5 flex items-center gap-1.5">
                          <span className="rounded-md bg-black/70 px-2 py-0.5 font-mono text-[11px] font-semibold text-zinc-200 backdrop-blur-sm">
                            {pack.track_count}{" "}
                            {pack.track_count === 1 ? "track" : "tracks"}
                          </span>
                        </div>
                      </div>

                      <div className="flex flex-1 flex-col gap-3 p-4">
                        <div>
                          <h3 className="truncate text-base font-semibold text-white group-hover:text-sky-300">
                            <Link
                              href={`/pack/${pack.id}`}
                              className="after:absolute after:inset-0 focus:outline-none"
                            >
                              {pack.name}
                            </Link>
                          </h3>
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

                        {(pack.camelot_keys ?? []).length > 0 && (
                          <div className="flex flex-wrap gap-1">
                            {(pack.camelot_keys ?? []).slice(0, 6).map((k) => (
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

                        {displayTags.length > 0 && (
                          <div className="flex flex-wrap gap-1">
                            {displayTags.map((tag) => (
                              <span
                                key={tag.toLowerCase()}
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
                            {pack.installs}{" "}
                            {pack.installs === 1 ? "install" : "installs"}
                          </span>

                          <button
                            type="button"
                            onClick={(e) => void handleCopyShare(e, "pack", pack.id)}
                            className="relative z-10 inline-flex items-center gap-1 rounded-md border border-white/10 bg-white/[0.05] px-2.5 py-1 text-[11px] font-medium text-zinc-200 transition-colors hover:border-sky-500/50 hover:bg-sky-500/15 hover:text-sky-200"
                          >
                            {copiedKey === copyKey ? (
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
                    </article>
                  );
                })}
              </div>
            </section>
          )}
        </div>
      )}

      <div className="flex items-center justify-between rounded-xl border border-white/[0.06] bg-[#101014] px-4 py-3 text-xs text-zinc-400">
        <div className="flex items-center gap-2">
          <Disc3 className="size-4 text-sky-400" />
          <span>
            In MashedUp, paste any <strong className="text-zinc-200">/pack/…</strong>{" "}
            or <strong className="text-zinc-200">/set/…</strong> link in{" "}
            <strong className="text-zinc-200">SETS → Load</strong> or{" "}
            <strong className="text-zinc-200">Sample Packs → Discover Hub</strong> for
            1-click import.
          </span>
        </div>
      </div>
    </div>
  );
};
