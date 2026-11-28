import React, { useEffect, useRef, useState } from "react";
import {
  Disc3,
  Headphones,
  Library,
  Package,
  Pause,
  Play,
  Settings,
  Square,
  Wand2,
} from "lucide-react";
import { api } from "@/api";
import { MashedUpLogo } from "@/components/MashedUpLogo";
import { Lcd } from "@/components/audio-ui/lcd";
import { Led } from "@/components/audio-ui/led";
import { Meter } from "@/components/audio-ui/meter";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { liveMeters } from "@/lib/liveMeters";
import { cn } from "@/lib/utils";
import {
  CAMELOT_COLORS,
  CAMELOT_KEYS,
  type DeckId,
  type HardwareStatusDto,
  type QuantizeMode,
  type RecorderFormat,
} from "@/types";

export type AppView = "performance" | "library" | "packs" | "prep" | "hardware";

interface MasterHeaderProps {
  view: AppView;
  onChangeView: (v: AppView) => void;
  onOpenHardwareSettings?: () => void;
  playing: boolean;
  masterDeck: DeckId;
  masterBpm: number;
  masterCamelot: string;
  quantize: QuantizeMode;
  recording: boolean;
  hardware: HardwareStatusDto | null;
  activeIngestCount: number;
  samplePackCount: number;
  onNotify: (msg: string) => void;
}

const DECK_BADGE_COLORS: Record<DeckId, string> = {
  A: "bg-blue-600 text-white",
  B: "bg-teal-600 text-white",
  C: "bg-amber-600 text-white",
  D: "bg-purple-600 text-white",
};

const QUANTIZE_LABELS: Record<QuantizeMode, string> = {
  off: "Off",
  beat1: "1 Beat",
  bar1: "1 Bar",
  bar4: "4 Bars",
  phrase: "Phrase (8b)",
};

const fmtTime = (sec: number) => {
  const m = Math.floor(sec / 60);
  const s = Math.floor(sec % 60);
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
};

/** Isolated transport clock LCD + 4 beat LEDs so beat ticks never re-render MasterHeader! */
const TransportClock: React.FC<{ playing: boolean }> = React.memo(({ playing }) => {
  const [clock, setClock] = useState(() => {
    const s = liveMeters.getClockSnapshot();
    return { bar: s.bar_count, beat: s.beat_in_bar };
  });

  useEffect(() => {
    return liveMeters.subscribeClock((snap) => {
      setClock((prev) =>
        prev.bar === snap.bar_count && prev.beat === snap.beat_in_bar
          ? prev
          : { bar: snap.bar_count, beat: snap.beat_in_bar }
      );
    });
  }, []);

  return (
    <>
      <Lcd
        size="sm"
        className="audio-screen border border-border/60 bg-transparent px-2 py-0.5 text-xs font-semibold text-[color:var(--audio-screen-ink)]"
        title={`Bar ${clock.bar + 1} · Beat ${clock.beat + 1}`}
      >
        {String(clock.bar + 1).padStart(3, "0")}.{clock.beat + 1}
      </Lcd>

      <div
        className="flex items-center gap-1 rounded-md bg-background/70 px-1.5 py-1 ring-1 ring-border/70"
        title={`Bar ${clock.bar + 1} · Beat ${clock.beat + 1}`}
      >
        {[0, 1, 2, 3].map((b) => (
          <Led
            key={b}
            size="sm"
            label={b === 0 ? "Downbeat" : `Beat ${b + 1}`}
            on={playing && clock.beat === b}
            className={b === 0 ? "text-amber-400" : "text-sky-400"}
          />
        ))}
      </div>
    </>
  );
});

const RecTimerLabel: React.FC<{ recording: boolean }> = React.memo(({ recording }) => {
  const [sec, setSec] = useState(() => Math.floor(liveMeters.getClockSnapshot().recording_sec));

  useEffect(() => {
    if (!recording) {
      setSec(0);
      return;
    }
    return liveMeters.subscribeClock((snap) => {
      const next = Math.floor(snap.recording_sec);
      setSec((prev) => (prev === next ? prev : next));
    });
  }, [recording]);

  return <>{recording ? `REC ${fmtTime(sec)}` : "REC"}</>;
});

export const MasterHeader: React.FC<MasterHeaderProps> = React.memo(
  ({
    view,
    onChangeView,
    onOpenHardwareSettings,
    playing,
    masterDeck,
    masterBpm,
    masterCamelot,
    quantize,
    recording,
    hardware,
    activeIngestCount,
    samplePackCount,
    onNotify,
  }) => {
    const [recFormat, setRecFormat] = useState<RecorderFormat>("wav");
    const tapTimesRef = useRef<number[]>([]);

    const handleTapTempo = () => {
      const now = performance.now();
      const list = tapTimesRef.current;
      if (list.length > 0 && now - list[list.length - 1] > 2000) {
        list.length = 0;
      }
      list.push(now);
      if (list.length > 6) list.shift();
      if (list.length >= 2) {
        let sum = 0;
        for (let i = 1; i < list.length; i++) sum += list[i] - list[i - 1];
        const avgMs = sum / (list.length - 1);
        const bpm = Math.round((60000 / avgMs) * 10) / 10;
        if (bpm >= 50 && bpm <= 220) {
          api.setMasterBpm(bpm);
        }
      }
    };

    const handleToggleRecord = async () => {
      try {
        if (recording) {
          const saved = await api.stopRecording();
          onNotify(saved ? `Saved recording: ${saved}` : "Recording stopped");
        } else {
          const path = await api.startRecording(recFormat);
          onNotify(`Recording ${recFormat.toUpperCase()} to ${path}`);
        }
      } catch (e) {
        onNotify(`Recorder error: ${String(e)}`);
      }
    };

    const f1Count = hardware?.f1_units.length ?? 0;
    const activeCamelot = CAMELOT_KEYS.find((k) => k.code === masterCamelot);
    const camelotColor = CAMELOT_COLORS[masterCamelot];

    return (
      <header className="flex shrink-0 flex-wrap items-center gap-2 border-b border-border bg-card px-2.5 py-1.5">
        {/* Brand */}
        <div className="mr-0.5 flex items-center gap-2">
          <MashedUpLogo className="h-[18px] w-auto text-foreground" />
          <span className="text-sm font-bold tracking-wider text-foreground">MASHEDUP</span>
        </div>

        {/* Main Navigation Tabs */}
        <Tabs
          value={view}
          onValueChange={(next) => {
            if (next) onChangeView(next as AppView);
          }}
        >
          <TabsList className="h-8 bg-background/70 ring-1 ring-border">
            <TabsTrigger value="performance" className="gap-1.5 px-2 text-xs">
              <Disc3 className="size-3.5" />
              Performance
            </TabsTrigger>
            <TabsTrigger value="library" className="gap-1.5 px-2 text-xs">
              <Library className="size-3.5" />
              Library
              {activeIngestCount > 0 && (
                <Badge variant="secondary" className="h-4 px-1.5 text-[10px] font-semibold text-primary">
                  {activeIngestCount}
                </Badge>
              )}
            </TabsTrigger>
            <TabsTrigger value="packs" className="gap-1.5 px-2 text-xs">
              <Package className="size-3.5" />
              Sample Packs
              {samplePackCount > 0 && (
                <Badge variant="secondary" className="h-4 px-1.5 text-[10px] font-semibold text-sky-300">
                  {samplePackCount}
                </Badge>
              )}
            </TabsTrigger>
            <TabsTrigger value="prep" className="gap-1.5 px-2 text-xs">
              <Wand2 className="size-3.5" />
              Prep / Loop Editor
            </TabsTrigger>
            <TabsTrigger value="hardware" className="gap-1.5 px-2 text-xs">
              <Settings className="size-3.5" />
              Settings
            </TabsTrigger>
          </TabsList>
        </Tabs>

        {/* Master Transport, Active Master Deck Readout, Bar.Beat LCD & Beat LEDs */}
        <div className="audio-body flex items-center gap-1.5 rounded-lg border border-border px-1.5 py-1">
          <Tooltip>
            <TooltipTrigger
              render={
                <Button
                  size="icon-xs"
                  variant={playing ? "default" : "outline"}
                  onClick={() => api.setPlaying(!playing)}
                  aria-label="Play / Pause Master Clock"
                />
              }
            >
              {playing ? <Pause className="size-3" /> : <Play className="size-3" />}
            </TooltipTrigger>
            <TooltipContent>Play / Pause Master Clock</TooltipContent>
          </Tooltip>

          <Tooltip>
            <TooltipTrigger
              render={
                <Button
                  size="icon-xs"
                  variant="destructive"
                  onClick={() => api.stopAll()}
                  aria-label="Stop All Stems"
                />
              }
            >
              <Square className="size-2.5 fill-current" />
            </TooltipTrigger>
            <TooltipContent>Stop All Stems</TooltipContent>
          </Tooltip>

          <Tooltip>
            <TooltipTrigger
              render={
                <div className="audio-screen flex h-6.5 items-center gap-1.5 rounded-md border border-amber-500/40 px-2 font-mono text-[11px] font-semibold" />
              }
            >
              <span className="text-[10px] tracking-wider text-amber-400">MST</span>
              <span
                className={cn(
                  "inline-flex size-4 items-center justify-center rounded text-[10px] font-extrabold",
                  DECK_BADGE_COLORS[masterDeck]
                )}
              >
                {masterDeck}
              </span>
              <span className="tabular-nums text-foreground">{masterBpm.toFixed(1)}</span>
              <span className="text-muted-foreground">·</span>
              <span style={camelotColor ? { color: camelotColor } : undefined}>{masterCamelot}</span>
            </TooltipTrigger>
            <TooltipContent>
              Master Deck {masterDeck}: {masterBpm.toFixed(1)} BPM ·{" "}
              {activeCamelot ? `${activeCamelot.code} (${activeCamelot.name})` : masterCamelot}.
              Adjust BPM &amp; Key on Deck {masterDeck} or press MASTER on another deck.
            </TooltipContent>
          </Tooltip>

          <Tooltip>
            <TooltipTrigger
              render={
                <Button
                  size="xs"
                  variant="secondary"
                  onClick={handleTapTempo}
                  className="font-mono text-[11px] font-semibold"
                />
              }
            >
              TAP
            </TooltipTrigger>
            <TooltipContent>Tap Tempo for Master Deck {masterDeck}</TooltipContent>
          </Tooltip>

          <TransportClock playing={playing} />
        </div>

        {/* Global Quantize */}
        <div className="audio-body flex items-center gap-1.5 rounded-lg border border-border px-1.5 py-1">
          <span className="audio-print">QUANT</span>
          <Select
            value={quantize}
            onValueChange={(val) => {
              if (val) api.setQuantize(val as QuantizeMode);
            }}
          >
            <SelectTrigger size="sm" className="h-7 min-w-[78px] bg-background/70 text-xs font-medium">
              <SelectValue>{QUANTIZE_LABELS[quantize]}</SelectValue>
            </SelectTrigger>
            <SelectContent align="start">
              {(Object.keys(QUANTIZE_LABELS) as QuantizeMode[]).map((mode) => (
                <SelectItem key={mode} value={mode} className="text-xs">
                  {QUANTIZE_LABELS[mode]}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>

        {/* Master L/R Audio Meter, Live Recorder & Hardware Status */}
        <div className="audio-body ml-auto flex items-center gap-1.5 rounded-lg border border-border px-1.5 py-1">
          <div
            className="audio-screen flex h-7 w-14 flex-col justify-center rounded-md px-1.5 py-1 ring-1 ring-border/70"
            title="Master Output L/R"
          >
            <Meter
              aria-label="Master output"
              orientation="horizontal"
              size="sm"
              min={-60}
              max={6}
              warnThreshold={-12}
              clipThreshold={0}
              peakMarks="hidden"
              source={liveMeters.master}
              className="gap-0.5 [--meter-thickness:5px]"
            />
          </div>

          <Select
            value={recFormat}
            disabled={recording}
            onValueChange={(val) => {
              if (val) setRecFormat(val as RecorderFormat);
            }}
          >
            <SelectTrigger
              size="sm"
              className="h-7 w-[64px] bg-background/70 font-mono text-xs font-medium"
              aria-label="Recorder format"
            >
              <SelectValue>{recFormat.toUpperCase()}</SelectValue>
            </SelectTrigger>
            <SelectContent align="end">
              <SelectItem value="wav" className="font-mono text-xs">
                WAV
              </SelectItem>
              <SelectItem value="flac" className="font-mono text-xs">
                FLAC
              </SelectItem>
            </SelectContent>
          </Select>

          <Button
            size="xs"
            variant={recording ? "destructive" : "outline"}
            onClick={handleToggleRecord}
            className={cn(
              "gap-1.5 font-mono text-[11px] font-semibold",
              recording &&
                "border-destructive bg-destructive text-destructive-foreground hover:bg-destructive/90"
            )}
          >
            <Led
              size="sm"
              label="Recording"
              tone="destructive"
              blink={recording}
              on={recording}
            />
            <RecTimerLabel recording={recording} />
          </Button>

          <Tooltip>
            <TooltipTrigger
              render={
                <Button
                  size="xs"
                  variant="secondary"
                  onClick={() =>
                    onOpenHardwareSettings ? onOpenHardwareSettings() : onChangeView("hardware")
                  }
                  className="gap-1.5 font-mono text-[11px] font-semibold"
                />
              }
            >
              <Led
                size="sm"
                label="Hardware connected"
                on={f1Count > 0 || Boolean(hardware?.connected_midi_port)}
                className="text-emerald-400"
              />
              <Headphones className="size-3" />
              F1:{f1Count}
              {hardware?.connected_midi_port ? " · MIDI" : ""}
            </TooltipTrigger>
            <TooltipContent>Open Controllers &amp; MIDI Settings</TooltipContent>
          </Tooltip>
        </div>
      </header>
    );
  }
);
