import React, { useCallback, useEffect, useMemo, useState } from "react";
import {
  AudioWaveform,
  Check,
  Drum,
  Loader2,
  Piano,
  Plug,
  RefreshCw,
  Search,
  Sparkles,
  Volume2,
  X,
} from "lucide-react";
import { api } from "@/api";
import { StemBadges } from "@/components/StemBadges";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";
import {
  CAMELOT_COLORS,
  canonicalizeActiveStems,
  defaultRootNoteForCamelot,
  formatMidiPitchName,
  type BuiltInInstrumentInfo,
  type LoopDto,
  type PluginDescriptor,
  type StemType,
} from "@/types";

export interface SelectedInstrumentChoice {
  instrumentId: string;
  instrumentName: string;
  instrumentFormat: "builtin" | "sampler" | "au" | "vst3";
  isDrumKit: boolean;
  samplerRootNote?: number;
  samplerPreserveFormants?: boolean;
}

interface InstrumentPickerModalProps {
  open: boolean;
  title?: string;
  subtitle?: string;
  currentInstrumentId?: string | null;
  onClose: () => void;
  onSelect: (choice: SelectedInstrumentChoice) => Promise<void> | void;
}

function effectiveLoopCamelot(lp: LoopDto): string | null {
  return (lp.camelot_override || lp.camelot_key || lp.track_camelot || "").trim() || null;
}

function effectiveLoopBpm(lp: LoopDto): number | null {
  const b = lp.bpm_override ?? lp.bpm ?? lp.track_bpm;
  return typeof b === "number" && Number.isFinite(b) && b > 0 ? b : null;
}

function cleanSampleLabel(label: string): string {
  const stripped = label.replace(/\s*·\s*\d+b$/i, "").trim();
  return stripped || label;
}

function computeLoopSamplerDefaults(lp: LoopDto): {
  activeStems: StemType[];
  camelot: string | null;
  rootNote: number;
  preserveFormants: boolean;
} {
  const activeStems = canonicalizeActiveStems(lp.stem_type, lp.active_stems);
  const hasPitched = activeStems.some((s) => s !== "drums");
  const hasVocals = activeStems.includes("vocals");
  const camelot = effectiveLoopCamelot(lp);
  const rootNote = hasPitched ? defaultRootNoteForCamelot(camelot) : 60;
  return {
    activeStems,
    camelot,
    rootNote,
    preserveFormants: hasVocals,
  };
}

export const InstrumentPickerModal: React.FC<InstrumentPickerModalProps> = ({
  open,
  title = "Select MIDI Instrument",
  subtitle = "Choose a Built-in Synth, any Sample Library chop (key-mapped), or an installed AU / VST3 Instrument",
  currentInstrumentId,
  onClose,
  onSelect,
}) => {
  const [builtins, setBuiltins] = useState<BuiltInInstrumentInfo[]>([]);
  const [plugins, setPlugins] = useState<PluginDescriptor[]>([]);
  const [samples, setSamples] = useState<LoopDto[]>([]);
  const [loadingPlugins, setLoadingPlugins] = useState(false);
  const [loadingSamples, setLoadingSamples] = useState(false);
  const [selectingId, setSelectingId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [sourceTab, setSourceTab] = useState<"all" | "builtin" | "sampler" | "au" | "vst3">("all");
  const [sampleStemFilter, setSampleStemFilter] = useState<"all" | StemType>("all");

  const fetchAll = useCallback(async (refreshPlugins = false) => {
    setLoadingPlugins(true);
    setLoadingSamples(true);
    setError(null);
    try {
      const [bList, pList, sList] = await Promise.all([
        api.listBuiltinInstruments().catch(() => [] as BuiltInInstrumentInfo[]),
        api.listAudioPlugins(refreshPlugins).catch(() => [] as PluginDescriptor[]),
        api.queryLoops({}).catch(() => [] as LoopDto[]),
      ]);
      setBuiltins(bList);
      setPlugins(pList.filter((p) => p.category === "instrument"));
      setSamples(sList);
    } catch (err) {
      setError(String(err));
    } finally {
      setLoadingPlugins(false);
      setLoadingSamples(false);
    }
  }, []);

  useEffect(() => {
    if (!open) return;
    setQuery("");
    setSourceTab(currentInstrumentId?.startsWith("sample:") ? "sampler" : "all");
    setSampleStemFilter("all");
    setSelectingId(null);
    void fetchAll(false);
  }, [open, currentInstrumentId, fetchAll]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  const counts = useMemo(() => {
    let au = 0;
    let vst3 = 0;
    for (const p of plugins) {
      if (p.format === "au") au++;
      else vst3++;
    }
    return {
      all: builtins.length + samples.length + plugins.length,
      builtin: builtins.length,
      sampler: samples.length,
      au,
      vst3,
    };
  }, [builtins, samples, plugins]);

  const filteredBuiltins = useMemo(() => {
    if (sourceTab !== "all" && sourceTab !== "builtin") return [];
    const q = query.trim().toLowerCase();
    if (!q) return builtins;
    return builtins.filter(
      (b) =>
        b.name.toLowerCase().includes(q) ||
        b.category.toLowerCase().includes(q) ||
        b.description.toLowerCase().includes(q)
    );
  }, [builtins, sourceTab, query]);

  const filteredSamples = useMemo(() => {
    if (sourceTab !== "all" && sourceTab !== "sampler") return [];
    const q = query.trim().toLowerCase();
    return samples.filter((lp) => {
      if (sampleStemFilter !== "all") {
        const active = canonicalizeActiveStems(lp.stem_type, lp.active_stems);
        if (!active.includes(sampleStemFilter)) return false;
      }
      if (!q) return true;
      const cam = effectiveLoopCamelot(lp)?.toLowerCase() ?? "";
      return (
        lp.label.toLowerCase().includes(q) ||
        lp.track_title.toLowerCase().includes(q) ||
        (lp.track_artist ?? "").toLowerCase().includes(q) ||
        cam.includes(q) ||
        (lp.lyrics_text ?? "").toLowerCase().includes(q)
      );
    });
  }, [samples, sourceTab, sampleStemFilter, query]);

  const filteredPlugins = useMemo(() => {
    if (sourceTab === "builtin" || sourceTab === "sampler") return [];
    const q = query.trim().toLowerCase();
    return plugins.filter((p) => {
      if (sourceTab !== "all" && p.format !== sourceTab) return false;
      if (!q) return true;
      return (
        p.name.toLowerCase().includes(q) ||
        p.manufacturer.toLowerCase().includes(q) ||
        p.format.includes(q)
      );
    });
  }, [plugins, sourceTab, query]);

  if (!open) return null;

  const handleChoose = async (choice: SelectedInstrumentChoice) => {
    setSelectingId(choice.instrumentId);
    setError(null);
    try {
      await onSelect(choice);
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setSelectingId(null);
    }
  };

  const handlePreviewBuiltin = (b: BuiltInInstrumentInfo, e: React.MouseEvent) => {
    e.stopPropagation();
    const pitch = b.is_drum_kit ? 36 : 60;
    void api.auditionMidiNote({
      instrumentId: b.id,
      pitch,
      velocity: 108,
      noteOn: true,
    });
    window.setTimeout(() => {
      void api.auditionMidiNote({
        instrumentId: b.id,
        pitch,
        velocity: 0,
        noteOn: false,
      });
    }, 280);
  };

  const handlePreviewSample = (lp: LoopDto, e: React.MouseEvent) => {
    e.stopPropagation();
    const { rootNote, preserveFormants } = computeLoopSamplerDefaults(lp);
    const instrumentId = `sample:${lp.id}`;
    void api.auditionMidiNote({
      instrumentId,
      pitch: rootNote,
      velocity: 112,
      noteOn: true,
      samplerRootNote: rootNote,
      samplerPitchMode: "repitch",
      samplerPreserveFormants: preserveFormants,
      samplerOneShot: false,
    });
    window.setTimeout(() => {
      void api.auditionMidiNote({
        instrumentId,
        pitch: rootNote,
        velocity: 0,
        noteOn: false,
        samplerRootNote: rootNote,
        samplerPitchMode: "repitch",
        samplerPreserveFormants: preserveFormants,
        samplerOneShot: false,
      });
    }, 550);
  };

  const visibleSamples =
    sourceTab === "all" && !query.trim() ? filteredSamples.slice(0, 12) : filteredSamples.slice(0, 100);
  const totalShown = filteredBuiltins.length + visibleSamples.length + filteredPlugins.length;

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
        aria-label={title}
        className="flex max-h-[84vh] w-full max-w-2xl flex-col overflow-hidden rounded-xl border border-white/[0.14] bg-[#141925] shadow-2xl"
      >
        {/* Header */}
        <div className="flex items-center justify-between gap-3 border-b border-white/[0.08] px-4 py-3">
          <div className="flex min-w-0 items-center gap-2.5">
            <div className="flex size-8 shrink-0 items-center justify-center rounded-lg border border-violet-400/45 bg-violet-500/20 text-violet-300">
              <Piano className="size-4" />
            </div>
            <div className="min-w-0">
              <h2 className="truncate text-sm font-bold text-foreground">{title}</h2>
              <p className="truncate text-[11px] text-muted-foreground">{subtitle}</p>
            </div>
          </div>

          <div className="flex items-center gap-1.5">
            <Button
              size="sm"
              variant="outline"
              disabled={loadingPlugins}
              onClick={() => void fetchAll(true)}
              className="h-7 gap-1.5 border-white/[0.12] bg-white/[0.04] px-2.5 text-[11px]"
              title="Rescan installed macOS Audio Units & VST3 Instruments"
            >
              <RefreshCw className={cn("size-3", loadingPlugins && "animate-spin")} />
              Rescan
            </Button>
            <Button
              size="icon-xs"
              variant="ghost"
              onClick={onClose}
              aria-label="Close instrument picker"
            >
              <X className="size-4" />
            </Button>
          </div>
        </div>

        {/* Search & Source Tabs */}
        <div className="flex flex-wrap items-center gap-2 border-b border-white/[0.06] bg-black/20 px-4 py-2.5">
          <div className="relative min-w-[200px] flex-1">
            <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground" />
            <Input
              autoFocus
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Search synths, library samples, keys, AU or VST3…"
              className="h-8 border-white/[0.12] bg-black/35 pl-8 text-xs"
            />
          </div>

          <div className="flex items-center gap-1 rounded-lg border border-white/[0.10] bg-black/30 p-0.5 font-mono text-[10.5px]">
            {(
              [
                { id: "all", label: `All (${counts.all})` },
                { id: "builtin", label: `Built-in (${counts.builtin})` },
                { id: "sampler", label: `Sample Lib (${counts.sampler})` },
                { id: "au", label: `AU (${counts.au})` },
                { id: "vst3", label: `VST3 (${counts.vst3})` },
              ] as const
            ).map((tab) => (
              <button
                key={tab.id}
                type="button"
                onClick={() => setSourceTab(tab.id)}
                className={cn(
                  "cursor-pointer rounded-md px-2 py-1 font-semibold transition-colors",
                  sourceTab === tab.id
                    ? tab.id === "sampler"
                      ? "bg-emerald-500/25 text-emerald-200"
                      : "bg-white/[0.14] text-foreground"
                    : "text-muted-foreground hover:text-foreground"
                )}
              >
                {tab.label}
              </button>
            ))}
          </div>
        </div>

        {/* Stem filter sub-bar when browsing Sample Lib */}
        {sourceTab === "sampler" && (
          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-white/[0.06] bg-emerald-500/[0.04] px-4 py-1.5 font-mono text-[10px]">
            <div className="flex items-center gap-1">
              <span className="mr-1 text-muted-foreground uppercase">Stem</span>
              {(
                [
                  { id: "all", label: "All Stems" },
                  { id: "instrumental", label: "Instrumental" },
                  { id: "vocals", label: "Vocals" },
                  { id: "drums", label: "Drums" },
                ] as const
              ).map((st) => (
                <button
                  key={st.id}
                  type="button"
                  onClick={() => setSampleStemFilter(st.id)}
                  className={cn(
                    "cursor-pointer rounded border px-2 py-0.5 font-semibold transition-colors",
                    sampleStemFilter === st.id
                      ? "border-emerald-400/60 bg-emerald-500/20 text-emerald-200"
                      : "border-white/[0.08] bg-black/25 text-muted-foreground hover:text-foreground"
                  )}
                >
                  {st.label}
                </button>
              ))}
            </div>
            <span className="text-[10px] text-emerald-300/80">
              Auto root-mapped to each sample’s Camelot key
            </span>
          </div>
        )}

        {error && (
          <div className="border-b border-destructive/30 bg-destructive/15 px-4 py-2 text-xs text-destructive">
            {error}
          </div>
        )}

        {/* Instruments List */}
        <div className="min-h-[280px] flex-1 space-y-3 overflow-y-auto p-3 [scrollbar-width:thin]">
          {/* Built-in Synths & 808 Kit */}
          {filteredBuiltins.length > 0 && (
            <div className="space-y-1.5">
              <div className="flex items-center gap-1.5 px-1 font-mono text-[10px] font-bold tracking-wider text-violet-300/90 uppercase">
                <Sparkles className="size-3" />
                <span>Built-in Instruments (Instant · Zero Latency)</span>
              </div>
              <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
                {filteredBuiltins.map((b) => {
                  const isCurrent = currentInstrumentId === b.id;
                  const isBusy = selectingId === b.id;
                  return (
                    <div
                      key={b.id}
                      role="button"
                      tabIndex={0}
                      onClick={() =>
                        !selectingId &&
                        void handleChoose({
                          instrumentId: b.id,
                          instrumentName: b.name,
                          instrumentFormat: "builtin",
                          isDrumKit: b.is_drum_kit,
                        })
                      }
                      onKeyDown={(e) => {
                        if ((e.key === "Enter" || e.key === " ") && !selectingId) {
                          e.preventDefault();
                          void handleChoose({
                            instrumentId: b.id,
                            instrumentName: b.name,
                            instrumentFormat: "builtin",
                            isDrumKit: b.is_drum_kit,
                          });
                        }
                      }}
                      className={cn(
                        "group flex w-full cursor-pointer items-center justify-between gap-2 rounded-lg border px-3 py-2 text-left transition-all outline-none focus-visible:ring-2 focus-visible:ring-ring",
                        isCurrent
                          ? "border-violet-400/75 bg-violet-500/18"
                          : "border-white/[0.08] bg-white/[0.03] hover:border-violet-400/45 hover:bg-violet-500/10"
                      )}
                    >
                      <div className="flex min-w-0 flex-1 items-center gap-2">
                        <div className="flex size-7 shrink-0 items-center justify-center rounded-md border border-violet-400/35 bg-violet-500/15 text-violet-300">
                          {b.is_drum_kit ? (
                            <Drum className="size-3.5" />
                          ) : (
                            <Piano className="size-3.5" />
                          )}
                        </div>
                        <div className="min-w-0 flex-1">
                          <div className="flex items-center gap-1.5">
                            <span className="truncate text-xs font-semibold text-foreground">
                              {b.name}
                            </span>
                            {isCurrent && (
                              <Check className="size-3.5 shrink-0 text-emerald-400" />
                            )}
                          </div>
                          <div className="truncate text-[10px] text-muted-foreground">
                            {b.description}
                          </div>
                        </div>
                      </div>

                      <div className="flex shrink-0 items-center gap-1">
                        <button
                          type="button"
                          onClick={(e) => handlePreviewBuiltin(b, e)}
                          title={`Audition ${b.name}`}
                          className="inline-flex size-6 cursor-pointer items-center justify-center rounded-md border border-white/[0.12] bg-white/[0.05] text-muted-foreground transition-colors hover:border-violet-400/50 hover:bg-violet-500/20 hover:text-violet-200"
                        >
                          <Volume2 className="size-3" />
                        </button>
                        {isBusy ? (
                          <Loader2 className="size-3.5 animate-spin text-violet-300" />
                        ) : (
                          <span className="rounded border border-violet-400/40 bg-violet-500/15 px-1.5 py-0.5 font-mono text-[8.5px] font-bold uppercase text-violet-200">
                            {b.category}
                          </span>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>
          )}

          {/* Sample Library (Key-Aware Sampler) */}
          {(sourceTab === "all" || sourceTab === "sampler") && (
            <div className="space-y-1.5">
              <div className="flex items-center justify-between gap-2 px-1">
                <div className="flex items-center gap-1.5 font-mono text-[10px] font-bold tracking-wider text-emerald-300/90 uppercase">
                  <AudioWaveform className="size-3" />
                  <span>Sample Library Sampler (Key-Mapped · Repitch / Warp)</span>
                </div>
                {sourceTab === "all" && filteredSamples.length > visibleSamples.length && (
                  <button
                    type="button"
                    onClick={() => setSourceTab("sampler")}
                    className="cursor-pointer font-mono text-[10px] font-semibold text-emerald-300 hover:underline"
                  >
                    View all {filteredSamples.length} →
                  </button>
                )}
              </div>

              {loadingSamples && samples.length === 0 ? (
                <div className="flex h-24 flex-col items-center justify-center gap-2 text-xs text-muted-foreground">
                  <Loader2 className="size-4 animate-spin text-emerald-400" />
                  <span>Loading samples from your library…</span>
                </div>
              ) : visibleSamples.length === 0 ? (
                <div className="rounded-lg border border-dashed border-white/[0.08] bg-black/20 px-4 py-5 text-center text-[11px] text-muted-foreground">
                  No matching library samples found. Save samples from Prep Mode to play them on MIDI cards.
                </div>
              ) : (
                <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
                  {visibleSamples.map((lp) => {
                    const instId = `sample:${lp.id}`;
                    const isCurrent = currentInstrumentId === instId;
                    const isBusy = selectingId === instId;
                    const { activeStems, camelot, rootNote, preserveFormants } =
                      computeLoopSamplerDefaults(lp);
                    const bpm = effectiveLoopBpm(lp);
                    const cleanName = cleanSampleLabel(lp.label);
                    const displayName =
                      cleanName.toLowerCase() === lp.track_title.toLowerCase()
                        ? cleanName
                        : `${cleanName} · ${lp.track_title}`;

                    const chooseSample = () =>
                      void handleChoose({
                        instrumentId: instId,
                        instrumentName: displayName,
                        instrumentFormat: "sampler",
                        isDrumKit: false,
                        samplerRootNote: rootNote,
                        samplerPreserveFormants: preserveFormants,
                      });

                    return (
                      <div
                        key={lp.id}
                        role="button"
                        tabIndex={0}
                        onClick={() => !selectingId && chooseSample()}
                        onKeyDown={(e) => {
                          if ((e.key === "Enter" || e.key === " ") && !selectingId) {
                            e.preventDefault();
                            chooseSample();
                          }
                        }}
                        className={cn(
                          "group flex w-full cursor-pointer items-center justify-between gap-2 rounded-lg border px-2.5 py-2 text-left transition-all outline-none focus-visible:ring-2 focus-visible:ring-ring",
                          isCurrent
                            ? "border-emerald-400/75 bg-emerald-500/18"
                            : "border-white/[0.08] bg-white/[0.025] hover:border-emerald-400/45 hover:bg-emerald-500/10"
                        )}
                      >
                        <div className="min-w-0 flex-1 space-y-0.5">
                          <div className="flex items-center gap-1.5">
                            <span className="truncate text-xs font-semibold text-foreground">
                              {cleanName}
                            </span>
                            {isCurrent && (
                              <Check className="size-3.5 shrink-0 text-emerald-400" />
                            )}
                          </div>
                          <div className="flex items-center gap-1.5 truncate text-[10px] text-muted-foreground">
                            <span className="truncate">{lp.track_title}</span>
                            {bpm !== null && (
                              <span className="shrink-0 font-mono text-[9.5px] opacity-80">
                                · {Math.round(bpm)}
                              </span>
                            )}
                          </div>
                          <div className="flex flex-wrap items-center gap-1 pt-0.5">
                            <StemBadges
                              stems={activeStems}
                              mode="slot"
                              compact
                            />
                            {camelot && (
                              <span
                                className="rounded border border-white/[0.12] bg-black/35 px-1 py-[1px] font-mono text-[9px] font-bold leading-none"
                                style={{ color: CAMELOT_COLORS[camelot] ?? "#e2e8f0" }}
                              >
                                {camelot}
                              </span>
                            )}
                            <span
                              className="rounded border border-emerald-400/35 bg-emerald-500/12 px-1 py-[1px] font-mono text-[9px] font-semibold leading-none text-emerald-200"
                              title={`Sample native pitch maps to MIDI ${formatMidiPitchName(rootNote)}`}
                            >
                              Root {formatMidiPitchName(rootNote)}
                            </span>
                            {lp.play_mode === "one_shot" ? (
                              <span className="rounded border border-amber-400/35 bg-amber-500/12 px-1 py-[1px] font-mono text-[8.5px] font-bold leading-none text-amber-200">
                                1-SHOT
                              </span>
                            ) : (
                              <span className="font-mono text-[9px] text-muted-foreground">
                                {lp.bar_count}b
                              </span>
                            )}
                          </div>
                        </div>

                        <div className="flex shrink-0 items-center gap-1">
                          <button
                            type="button"
                            onClick={(e) => handlePreviewSample(lp, e)}
                            title={`Audition "${cleanName}" at ${formatMidiPitchName(rootNote)}`}
                            className="inline-flex size-6 cursor-pointer items-center justify-center rounded-md border border-white/[0.12] bg-white/[0.05] text-muted-foreground transition-colors hover:border-emerald-400/55 hover:bg-emerald-500/20 hover:text-emerald-200"
                          >
                            <Volume2 className="size-3" />
                          </button>
                          {isBusy && (
                            <Loader2 className="size-3.5 animate-spin text-emerald-300" />
                          )}
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          )}

          {/* AU & VST3 Plugins */}
          {sourceTab !== "builtin" && sourceTab !== "sampler" && (
            <div className="space-y-1.5">
              <div className="flex items-center gap-1.5 px-1 font-mono text-[10px] font-bold tracking-wider text-sky-300/90 uppercase">
                <Plug className="size-3" />
                <span>Installed AU &amp; VST3 Instrument Plugins</span>
              </div>

              {loadingPlugins && plugins.length === 0 ? (
                <div className="flex h-28 flex-col items-center justify-center gap-2 text-xs text-muted-foreground">
                  <Loader2 className="size-4 animate-spin text-sky-400" />
                  <span>Scanning installed Audio Units &amp; VST3 instruments…</span>
                </div>
              ) : filteredPlugins.length === 0 ? (
                <div className="rounded-lg border border-dashed border-white/[0.08] bg-black/20 px-4 py-5 text-center text-[11px] text-muted-foreground">
                  No matching AU / VST3 instrument plugins found.
                </div>
              ) : (
                <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
                  {filteredPlugins.map((plugin) => {
                    const isCurrent = currentInstrumentId === plugin.id;
                    const isBusy = selectingId === plugin.id;
                    return (
                      <button
                        key={plugin.id}
                        type="button"
                        disabled={selectingId !== null}
                        onClick={() =>
                          void handleChoose({
                            instrumentId: plugin.id,
                            instrumentName: plugin.name,
                            instrumentFormat: plugin.format,
                            isDrumKit: false,
                          })
                        }
                        className={cn(
                          "group flex w-full cursor-pointer items-center justify-between gap-2 rounded-lg border px-3 py-2 text-left transition-all outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-60",
                          isCurrent
                            ? "border-violet-400/75 bg-violet-500/15"
                            : "border-white/[0.08] bg-white/[0.025] hover:border-white/[0.20] hover:bg-white/[0.06]"
                        )}
                      >
                        <div className="min-w-0 flex-1">
                          <div className="flex items-center gap-1.5">
                            <span className="truncate text-xs font-semibold text-foreground">
                              {plugin.name}
                            </span>
                            {isCurrent && (
                              <Check className="size-3.5 shrink-0 text-emerald-400" />
                            )}
                          </div>
                          <div className="truncate text-[10px] text-muted-foreground">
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
          )}
        </div>

        <div className="flex items-center justify-between border-t border-white/[0.07] bg-black/25 px-4 py-2 text-[10.5px] text-muted-foreground">
          <span>
            Tip: Sample Library chops auto-align to their Camelot key and support live Repitch / Warp toggle in the MIDI Editor.
          </span>
          <span className="font-mono text-[10px]">{totalShown} shown</span>
        </div>
      </div>
    </div>
  );
};
