import React, { useCallback, useEffect, useMemo, useState } from "react";
import { Loader2, Piano, Plug, RefreshCw, Search, Sparkles, X } from "lucide-react";
import { api } from "@/api";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";
import type { PluginCategory, PluginDescriptor, PluginFormat } from "@/types";

export interface PluginPickerTarget {
  category: PluginCategory;
  title: string;
  subtitle?: string;
  currentPluginId?: string | null;
}

interface PluginPickerModalProps {
  target: PluginPickerTarget | null;
  onClose: () => void;
  onSelect: (plugin: PluginDescriptor) => Promise<void> | void;
}

export const PluginPickerModal: React.FC<PluginPickerModalProps> = ({
  target,
  onClose,
  onSelect,
}) => {
  const [plugins, setPlugins] = useState<PluginDescriptor[]>([]);
  const [loading, setLoading] = useState(false);
  const [loadingId, setLoadingId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [formatFilter, setFormatFilter] = useState<"all" | PluginFormat>("all");

  const fetchPlugins = useCallback(async (refresh = false) => {
    setLoading(true);
    setError(null);
    try {
      const list = await api.listAudioPlugins(refresh);
      setPlugins(list);
    } catch (err) {
      setError(String(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (!target) return;
    setQuery("");
    setFormatFilter("all");
    setLoadingId(null);
    void fetchPlugins(false);
  }, [target, fetchPlugins]);

  useEffect(() => {
    if (!target) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [target, onClose]);

  const categoryPlugins = useMemo(() => {
    if (!target) return [];
    return plugins.filter((p) => p.category === target.category);
  }, [plugins, target]);

  const counts = useMemo(() => {
    let au = 0;
    let vst3 = 0;
    for (const p of categoryPlugins) {
      if (p.format === "au") au++;
      else vst3++;
    }
    return { all: categoryPlugins.length, au, vst3 };
  }, [categoryPlugins]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return categoryPlugins.filter((p) => {
      if (formatFilter !== "all" && p.format !== formatFilter) return false;
      if (!q) return true;
      return (
        p.name.toLowerCase().includes(q) ||
        p.manufacturer.toLowerCase().includes(q) ||
        p.format.includes(q)
      );
    });
  }, [categoryPlugins, formatFilter, query]);

  if (!target) return null;

  const isInstrument = target.category === "instrument";

  const handleChoose = async (plugin: PluginDescriptor) => {
    setLoadingId(plugin.id);
    setError(null);
    try {
      await onSelect(plugin);
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setLoadingId(null);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-4 backdrop-blur-sm"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label={target.title}
        className="flex max-h-[82vh] w-full max-w-2xl flex-col overflow-hidden rounded-xl border border-white/[0.14] bg-[#141925] shadow-2xl"
      >
        {/* Header */}
        <div className="flex items-center justify-between gap-3 border-b border-white/[0.08] px-4 py-3">
          <div className="flex min-w-0 items-center gap-2.5">
            <div
              className={cn(
                "flex size-8 shrink-0 items-center justify-center rounded-lg border",
                isInstrument
                  ? "border-violet-400/45 bg-violet-500/20 text-violet-300"
                  : "border-sky-400/45 bg-sky-500/20 text-sky-300"
              )}
            >
              {isInstrument ? <Piano className="size-4" /> : <Sparkles className="size-4" />}
            </div>
            <div className="min-w-0">
              <h2 className="truncate text-sm font-bold text-foreground">{target.title}</h2>
              <p className="truncate text-[11px] text-muted-foreground">
                {target.subtitle ??
                  (isInstrument
                    ? "Select an AU or VST3 Instrument (e.g. Virtual Riot Superslicer, AUSampler, synths)"
                    : "Select an AU or VST3 Effect plugin for live real-time processing")}
              </p>
            </div>
          </div>

          <div className="flex items-center gap-1.5">
            <Button
              size="sm"
              variant="outline"
              disabled={loading}
              onClick={() => void fetchPlugins(true)}
              className="h-7 gap-1.5 border-white/[0.12] bg-white/[0.04] px-2.5 text-[11px]"
              title="Rescan macOS Audio Units and /Library/Audio/Plug-Ins/VST3"
            >
              <RefreshCw className={cn("size-3", loading && "animate-spin")} />
              Rescan
            </Button>
            <Button
              size="icon-xs"
              variant="ghost"
              onClick={onClose}
              aria-label="Close plugin picker"
            >
              <X className="size-4" />
            </Button>
          </div>
        </div>

        {/* Search & Format Tabs */}
        <div className="flex flex-wrap items-center gap-2 border-b border-white/[0.06] bg-black/20 px-4 py-2.5">
          <div className="relative min-w-[200px] flex-1">
            <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground" />
            <Input
              autoFocus
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={`Search ${isInstrument ? "instruments" : "effects"} by name or vendor…`}
              className="h-8 border-white/[0.12] bg-black/35 pl-8 text-xs"
            />
          </div>

          <div className="flex items-center gap-1 rounded-lg border border-white/[0.10] bg-black/30 p-0.5 font-mono text-[10.5px]">
            {(
              [
                { id: "all", label: `All (${counts.all})` },
                { id: "au", label: `AU (${counts.au})` },
                { id: "vst3", label: `VST3 (${counts.vst3})` },
              ] as const
            ).map((tab) => (
              <button
                key={tab.id}
                type="button"
                onClick={() => setFormatFilter(tab.id)}
                className={cn(
                  "cursor-pointer rounded-md px-2 py-1 font-semibold transition-colors",
                  formatFilter === tab.id
                    ? "bg-white/[0.14] text-foreground"
                    : "text-muted-foreground hover:text-foreground"
                )}
              >
                {tab.label}
              </button>
            ))}
          </div>
        </div>

        {/* Error banner */}
        {error && (
          <div className="border-b border-destructive/30 bg-destructive/15 px-4 py-2 text-xs text-destructive">
            {error}
          </div>
        )}

        {/* Plugin List */}
        <div className="min-h-[260px] flex-1 overflow-y-auto p-2 [scrollbar-width:thin]">
          {loading && plugins.length === 0 ? (
            <div className="flex h-52 flex-col items-center justify-center gap-2 text-xs text-muted-foreground">
              <Loader2 className="size-5 animate-spin text-sky-400" />
              <span>Scanning installed Audio Units &amp; VST3 plugins…</span>
            </div>
          ) : filtered.length === 0 ? (
            <div className="flex h-52 flex-col items-center justify-center gap-2 px-6 text-center">
              <Plug className="size-6 text-muted-foreground/50" />
              <div className="text-xs font-semibold text-foreground/85">
                No matching {isInstrument ? "instruments" : "effects"} found
              </div>
              <p className="max-w-md text-[11px] text-muted-foreground">
                {formatFilter === "vst3"
                  ? "Install macOS .vst3 plugins into /Library/Audio/Plug-Ins/VST3 or ~/Library/Audio/Plug-Ins/VST3 and click Rescan."
                  : "Try clearing your search filter or click Rescan after installing new AU/VST3 plugins."}
              </p>
            </div>
          ) : (
            <div className="grid grid-cols-1 gap-1 sm:grid-cols-2">
              {filtered.map((plugin) => {
                const isCurrent = target.currentPluginId === plugin.id;
                const isBusy = loadingId === plugin.id;
                return (
                  <button
                    key={plugin.id}
                    type="button"
                    disabled={loadingId !== null}
                    onClick={() => void handleChoose(plugin)}
                    className={cn(
                      "group flex w-full cursor-pointer items-center justify-between gap-2 rounded-lg border px-3 py-2 text-left transition-all outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-60",
                      isCurrent
                        ? isInstrument
                          ? "border-violet-400/70 bg-violet-500/15"
                          : "border-sky-400/70 bg-sky-500/15"
                        : "border-white/[0.08] bg-white/[0.025] hover:border-white/[0.20] hover:bg-white/[0.06]"
                    )}
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5">
                        <span className="truncate text-xs font-semibold text-foreground">
                          {plugin.name}
                        </span>
                        {isCurrent && (
                          <span className="shrink-0 rounded bg-emerald-500/20 px-1 py-0.5 font-mono text-[8.5px] font-bold text-emerald-300">
                            LOADED
                          </span>
                        )}
                      </div>
                      <div className="truncate text-[10.5px] text-muted-foreground">
                        {plugin.manufacturer || "Unknown Vendor"}
                        {plugin.version ? ` · v${plugin.version}` : ""}
                      </div>
                    </div>

                    <div className="flex shrink-0 items-center gap-1.5">
                      {isBusy ? (
                        <Loader2 className="size-3.5 animate-spin text-sky-400" />
                      ) : (
                        <span
                          className={cn(
                            "rounded border px-1.5 py-0.5 font-mono text-[9px] font-bold uppercase",
                            plugin.format === "vst3"
                              ? "border-amber-400/45 bg-amber-500/15 text-amber-300"
                              : "border-sky-400/45 bg-sky-500/15 text-sky-300"
                          )}
                        >
                          {plugin.format}
                        </span>
                      )}
                    </div>
                  </button>
                );
              })}
            </div>
          )}
        </div>

        {/* Footer tip */}
        <div className="flex items-center justify-between border-t border-white/[0.07] bg-black/25 px-4 py-2 text-[10.5px] text-muted-foreground">
          <span>
            {isInstrument
              ? "Tip: Hosted instruments sync automatically to Master BPM, Beat & Bar phase and accept MIDI."
              : "Tip: Hosted effects process routed lanes in real time with Wet/Dry mix and ON/HOLD."}
          </span>
          <span className="font-mono text-[10px]">
            {filtered.length} shown
          </span>
        </div>
      </div>
    </div>
  );
};
