import React, { useMemo, useState } from "react";
import {
  ChevronLeft,
  ChevronRight,
  ExternalLink,
  FolderOutput,
  LayoutGrid,
  Piano,
  Plug,
  Power,
  RefreshCw,
  Trash2,
  VolumeX,
} from "lucide-react";
import { api } from "@/api";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { cn } from "@/lib/utils";
import type { LaneSnapshot } from "@/types";

interface InstrumentLaneBodyProps {
  lane: LaneSnapshot;
  allLanes: LaneSnapshot[];
  isShortRow: boolean;
  onOpenPluginPicker: (laneIdx: number) => void;
  onNotify: (msg: string) => void;
}

const CHROMATIC_OFFSETS = [0, 1, 2, 3, 4, 5, 6, 7] as const;
const SCALE_OFFSETS = [0, 2, 4, 5, 7, 9, 11, 12] as const;
const NOTE_NAMES = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"] as const;

function formatMidiNote(midi: number): string {
  const octave = Math.floor(midi / 12) - 1;
  const name = NOTE_NAMES[((midi % 12) + 12) % 12];
  return `${name}${octave}`;
}

export const InstrumentLaneBody: React.FC<InstrumentLaneBodyProps> = React.memo(
  ({ lane, allLanes, isShortRow, onOpenPluginPicker, onNotify }) => {
    const [baseOctave, setBaseOctave] = useState(3); // C3 = MIDI 48 (standard slicer/sampler root)
    const [padScale, setPadScale] = useState<"chromatic" | "scale">("chromatic");
    const [heldNotes, setHeldNotes] = useState<ReadonlySet<number>>(() => new Set());
    const [exportingLoopId, setExportingLoopId] = useState<string | null>(null);

    const inst = lane.instrument ?? null;
    const isEnabled = lane.instrument_enabled ?? true;
    const rootMidi = (baseOctave + 1) * 12;

    const pads = useMemo(() => {
      const offsets = padScale === "chromatic" ? CHROMATIC_OFFSETS : SCALE_OFFSETS;
      return offsets.map((semi, idx) => {
        const midi = Math.max(0, Math.min(127, rootMidi + semi));
        return { idx, midi, label: formatMidiNote(midi) };
      });
    }, [padScale, rootMidi]);

    // Collect all currently loaded audio samples across the 16-lane bank for 1-click export to plugin!
    const bankSamples = useMemo(() => {
      const seen = new Set<string>();
      const out: { loopId: string; title: string; laneNum: number; bpm?: number | null }[] = [];
      for (const l of allLanes) {
        for (const s of l.slots) {
          if (s.state !== "empty" && s.loop_id && !seen.has(s.loop_id)) {
            seen.add(s.loop_id);
            out.push({
              loopId: s.loop_id,
              title: s.label || s.track_title || "Sample",
              laneNum: l.lane + 1,
              bpm: s.bpm,
            });
          }
        }
      }
      return out;
    }, [allLanes]);

    const handleNoteDown = (midi: number, e: React.PointerEvent<HTMLButtonElement>) => {
      if (e.button !== 0 || !inst) return;
      e.currentTarget.setPointerCapture(e.pointerId);
      setHeldNotes((prev) => {
        const next = new Set(prev);
        next.add(midi);
        return next;
      });
      api.sendLaneMidiNote(lane.lane, midi, 112, true);
    };

    const handleNoteUp = (midi: number) => {
      setHeldNotes((prev) => {
        if (!prev.has(midi)) return prev;
        const next = new Set(prev);
        next.delete(midi);
        return next;
      });
      api.sendLaneMidiNote(lane.lane, midi, 0, false);
    };

    const handleAllNotesOff = () => {
      setHeldNotes(new Set());
      api.sendLaneMidiCc(lane.lane, 123, 0);
    };

    const handleToggleEditor = async () => {
      if (!inst) return;
      try {
        if (inst.editor_open) {
          await api.closeLaneInstrumentEditor(lane.lane);
        } else {
          await api.openLaneInstrumentEditor(lane.lane);
        }
      } catch (err) {
        onNotify(`Could not open plugin UI: ${String(err)}`);
      }
    };

    const handleExportSample = async (loopId: string, title: string) => {
      setExportingLoopId(loopId);
      try {
        const res = await api.exportSampleForPlugin(loopId, true);
        onNotify(
          `Exported clean WAV "${res.filename}" (${Math.round(res.bpm)} BPM) — drag from Finder into ${inst?.name ?? "your plugin"}!`
        );
      } catch (err) {
        onNotify(`Failed to export "${title}": ${String(err)}`);
      } finally {
        setExportingLoopId(null);
      }
    };

    const handleUnloadInstrument = async () => {
      if (!inst) return;
      try {
        await api.unloadLaneInstrument(lane.lane);
        onNotify(`Unloaded ${inst.name} from Lane ${lane.lane + 1}`);
      } catch (err) {
        onNotify(`Failed to unload instrument: ${String(err)}`);
      }
    };

    const handleSwitchToSamplePads = async () => {
      try {
        await api.setLaneMode(lane.lane, "sample");
      } catch (err) {
        onNotify(`Failed to switch Lane ${lane.lane + 1} to Sample Pads: ${String(err)}`);
      }
    };

    if (!inst) {
      return (
        <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-2.5 rounded-xl border border-dashed border-violet-400/35 bg-violet-500/[0.05] p-3 text-center">
          <div className="flex size-9 items-center justify-center rounded-lg border border-violet-400/40 bg-violet-500/15 text-violet-300">
            <Piano className="size-4" />
          </div>
          <div className="space-y-0.5">
            <div className="text-xs font-bold text-foreground">Live Instrument Lane</div>
            <p className="text-[10.5px] leading-snug text-muted-foreground">
              Host any AU or VST3 instrument (Superslicer, AUSampler, synths) synced to Master BPM.
            </p>
          </div>
          <div className="flex w-full max-w-[190px] flex-col items-stretch gap-1.5">
            <button
              type="button"
              onClick={() => onOpenPluginPicker(lane.lane)}
              className="inline-flex cursor-pointer items-center justify-center gap-1.5 rounded-md border border-violet-400/60 bg-violet-500/25 px-3 py-1.5 text-[11px] font-bold text-violet-100 transition-colors hover:bg-violet-500/35"
            >
              <Plug className="size-3.5 shrink-0" />
              Load AU / VST3 Instrument
            </button>
            <button
              type="button"
              onClick={() => void handleSwitchToSamplePads()}
              className="inline-flex cursor-pointer items-center justify-center gap-1.5 rounded-md border border-white/[0.12] bg-white/[0.04] px-2.5 py-1 text-[10.5px] font-semibold text-muted-foreground transition-colors hover:border-white/25 hover:bg-white/[0.08] hover:text-foreground"
            >
              <LayoutGrid className="size-3 shrink-0" />
              Back to Sample Pads
            </button>
          </div>
        </div>
      );
    }

    return (
      <div className="flex min-h-0 flex-1 flex-col gap-1.5 overflow-y-auto p-0.5 [scrollbar-width:thin]">
        {/* Loaded Instrument Module Card */}
        <div
          className={cn(
            "flex flex-col gap-1.5 rounded-[11px] border px-2 py-2 transition-colors",
            isEnabled
              ? "border-violet-400/55 bg-[linear-gradient(180deg,rgba(139,92,246,0.20)_0%,rgba(21,27,41,0.92)_100%)] shadow-[inset_0_1px_0_rgba(196,181,253,0.22),0_4px_14px_-4px_rgba(139,92,246,0.35)]"
              : "border-white/[0.12] bg-[linear-gradient(180deg,#222a3c_0%,#171d2b_100%)] opacity-80"
          )}
        >
          <div className="flex items-start justify-between gap-1.5">
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-1">
                <span
                  className={cn(
                    "shrink-0 rounded border px-1 py-[1px] font-mono text-[8.5px] font-bold uppercase leading-none",
                    inst.format === "vst3"
                      ? "border-amber-400/50 bg-amber-500/15 text-amber-300"
                      : "border-sky-400/50 bg-sky-500/15 text-sky-300"
                  )}
                >
                  {inst.format}
                </span>
                <span className="truncate text-[11.5px] font-bold text-foreground" title={inst.name}>
                  {inst.name}
                </span>
              </div>
              <div className="mt-0.5 truncate text-[9.5px] text-muted-foreground">
                {inst.manufacturer}
                {inst.latency_samples > 0 ? ` · ${inst.latency_samples}smp` : ""}
              </div>
            </div>

            <button
              type="button"
              onClick={() => api.setLaneInstrumentEnabled(lane.lane, !isEnabled)}
              title={isEnabled ? "Mute/Disarm instrument (sends All Notes Off)" : "Enable/Arm instrument"}
              className={cn(
                "inline-flex h-6 shrink-0 cursor-pointer items-center gap-1 rounded-md border px-1.5 font-mono text-[9.5px] font-bold transition-colors",
                isEnabled
                  ? "border-violet-300/80 bg-violet-400 text-slate-950 hover:bg-violet-300"
                  : "border-white/[0.18] bg-white/[0.06] text-muted-foreground hover:text-foreground"
              )}
            >
              <Power className="size-2.5" />
              {isEnabled ? "RUN" : "OFF"}
            </button>
          </div>

          {/* Primary Actions: Open Plugin UI, Swap, Unload */}
          <div className="flex items-center gap-1">
            <button
              type="button"
              onClick={() => void handleToggleEditor()}
              className={cn(
                "inline-flex h-6 flex-1 cursor-pointer items-center justify-center gap-1 rounded-md border px-2 text-[10px] font-semibold transition-colors",
                inst.editor_open
                  ? "border-emerald-400/70 bg-emerald-500/20 text-emerald-200 hover:bg-emerald-500/30"
                  : "border-white/[0.16] bg-white/[0.06] text-foreground/90 hover:border-violet-400/50 hover:bg-violet-500/15"
              )}
              title={inst.editor_open ? "Close floating plugin window" : "Open native floating plugin GUI"}
            >
              <ExternalLink className="size-3" />
              {inst.editor_open ? "UI Open" : "Open UI"}
            </button>

            <button
              type="button"
              onClick={() => onOpenPluginPicker(lane.lane)}
              aria-label="Swap instrument plugin"
              title="Swap instrument plugin"
              className="inline-flex size-6 shrink-0 cursor-pointer items-center justify-center rounded-md border border-white/[0.14] bg-white/[0.05] text-muted-foreground hover:border-white/25 hover:text-foreground"
            >
              <RefreshCw className="size-3" />
            </button>

            <button
              type="button"
              onClick={() => void handleUnloadInstrument()}
              aria-label="Unload instrument"
              title="Unload instrument"
              className="inline-flex size-6 shrink-0 cursor-pointer items-center justify-center rounded-md border border-white/[0.14] bg-white/[0.05] text-muted-foreground hover:border-destructive/50 hover:bg-destructive/15 hover:text-destructive"
            >
              <Trash2 className="size-3" />
            </button>
          </div>

          {/* Sample → Plugin Export Helper (ideal for dragging trimmed loops into Superslicer) */}
          <DropdownMenu>
            <DropdownMenuTrigger
              disabled={exportingLoopId !== null}
              className="inline-flex h-6 w-full cursor-pointer items-center justify-center gap-1.5 rounded-md border border-dashed border-sky-400/40 bg-sky-500/[0.08] px-2 text-[10px] font-semibold text-sky-200 transition-colors hover:border-sky-400/70 hover:bg-sky-500/15 disabled:opacity-50"
              title="Export any loaded MashedUp sample as a clean trimmed WAV in Finder to drag straight into Superslicer or any sampler plugin"
            >
              <FolderOutput className="size-3 shrink-0" />
              <span className="truncate">
                {exportingLoopId ? "Exporting WAV…" : "Send Sample → Plugin"}
              </span>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="start" sideOffset={4} className="max-h-64 w-60 overflow-y-auto">
              <DropdownMenuGroup>
                <DropdownMenuLabel className="font-mono text-[9.5px] uppercase text-muted-foreground">
                  Export Clean Trimmed WAV for Plugin
                </DropdownMenuLabel>
                {bankSamples.length === 0 ? (
                  <div className="px-2 py-2 text-[11px] text-muted-foreground">
                    Load a sample into any Sample Lane first to export a clean loop WAV.
                  </div>
                ) : (
                  bankSamples.map((s) => (
                    <DropdownMenuItem
                      key={s.loopId}
                      onClick={() => void handleExportSample(s.loopId, s.title)}
                      className="flex items-center justify-between gap-2 text-xs"
                    >
                      <span className="truncate font-medium">{s.title}</span>
                      <span className="shrink-0 font-mono text-[9.5px] text-muted-foreground">
                        L{s.laneNum}
                        {s.bpm ? ` · ${Math.round(s.bpm)}` : ""}
                      </span>
                    </DropdownMenuItem>
                  ))
                )}
              </DropdownMenuGroup>
            </DropdownMenuContent>
          </DropdownMenu>
        </div>

        {/* Interactive 8-Pad Live MIDI Trigger / Slice Grid */}
        <div className="flex min-h-0 flex-1 flex-col gap-1 rounded-[10px] border border-white/[0.08] bg-black/25 p-1.5">
          <div className="flex items-center justify-between gap-1">
            <div className="flex items-center gap-0.5 font-mono text-[9.5px]">
              <button
                type="button"
                onClick={() => setBaseOctave((o) => Math.max(0, o - 1))}
                className="inline-flex size-4 cursor-pointer items-center justify-center rounded border border-white/[0.12] bg-white/[0.04] text-muted-foreground hover:text-foreground"
                title="Octave down"
              >
                <ChevronLeft className="size-2.5" />
              </button>
              <span className="min-w-[26px] text-center font-bold text-foreground/90">
                C{baseOctave}
              </span>
              <button
                type="button"
                onClick={() => setBaseOctave((o) => Math.min(6, o + 1))}
                className="inline-flex size-4 cursor-pointer items-center justify-center rounded border border-white/[0.12] bg-white/[0.04] text-muted-foreground hover:text-foreground"
                title="Octave up"
              >
                <ChevronRight className="size-2.5" />
              </button>
            </div>

            <div className="flex items-center gap-1">
              <button
                type="button"
                onClick={() => setPadScale((m) => (m === "chromatic" ? "scale" : "chromatic"))}
                className="cursor-pointer rounded border border-white/[0.12] bg-white/[0.04] px-1.5 py-0.5 font-mono text-[8.5px] font-semibold text-muted-foreground hover:text-foreground"
                title="Switch between Chromatic (best for Superslicer slices) and Major Scale pads"
              >
                {padScale === "chromatic" ? "SLICE" : "SCALE"}
              </button>
              <button
                type="button"
                onClick={handleAllNotesOff}
                className="inline-flex size-4 cursor-pointer items-center justify-center rounded border border-white/[0.12] bg-white/[0.04] text-muted-foreground hover:border-destructive/50 hover:text-destructive"
                title="MIDI Panic (All Notes Off)"
              >
                <VolumeX className="size-2.5" />
              </button>
            </div>
          </div>

          <div
            className={cn(
              "grid flex-1 grid-cols-2 gap-1",
              isShortRow ? "min-h-[110px]" : "min-h-[160px]"
            )}
          >
            {pads.map((pad) => {
              const active = heldNotes.has(pad.midi);
              return (
                <button
                  key={pad.idx}
                  type="button"
                  onPointerDown={(e) => handleNoteDown(pad.midi, e)}
                  onPointerUp={() => handleNoteUp(pad.midi)}
                  onPointerCancel={() => handleNoteUp(pad.midi)}
                  onLostPointerCapture={() => handleNoteUp(pad.midi)}
                  className={cn(
                    "flex cursor-pointer flex-col items-center justify-center rounded-md border font-mono transition-all select-none",
                    active
                      ? "translate-y-px border-violet-300 bg-violet-400 text-slate-950 shadow-[0_0_14px_-2px_rgba(167,139,250,0.85)]"
                      : "border-white/[0.10] bg-white/[0.04] text-foreground/85 hover:border-violet-400/45 hover:bg-violet-500/15"
                  )}
                >
                  <span className="text-[10.5px] font-bold leading-none">{pad.label}</span>
                  <span className={cn("mt-0.5 text-[8px]", active ? "text-slate-900/80" : "text-muted-foreground/75")}>
                    Pad {pad.idx + 1}
                  </span>
                </button>
              );
            })}
          </div>
        </div>
      </div>
    );
  }
);
