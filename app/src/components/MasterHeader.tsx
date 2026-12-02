import React, { useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import {
  Headphones,
  Library,
  Pause,
  Play,
  Radio,
  Settings,
  Square,
} from "lucide-react";
import { api } from "@/api";
import { MashedUpLogo } from "@/components/MashedUpLogo";
import { Lcd } from "@/components/audio-ui/lcd";
import { Led } from "@/components/audio-ui/led";
import { Meter } from "@/components/audio-ui/meter";
import { ParameterField } from "@/components/audio-ui/parameter-field";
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
  type HardwareStatusDto,
  type QuantizeMode,
  type RecorderFormat,
} from "@/types";

export type AppView = "performance" | "library" | "hardware";

interface MasterHeaderProps {
  view: AppView;
  isLiveView?: boolean;
  onChangeView: (v: AppView) => void;
  onOpenHardwareSettings?: () => void;
  onOpenRecordings?: () => void;
  playing: boolean;
  masterBpm: number;
  masterCamelot: string;
  quantize: QuantizeMode;
  recording: boolean;
  hardware: HardwareStatusDto | null;
  activeIngestCount: number;
  onNotify: (msg: string) => void;
}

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

/** Isolated Master Lookahead Limiter gain-reduction indicator (zero MasterHeader re-renders!). */
const MasterLimiterBadge: React.FC<{ onClick?: () => void }> = React.memo(({ onClick }) => {
  const [grDb, setGrDb] = useState(() => liveMeters.getLimiterGrDb());

  useEffect(() => {
    return liveMeters.subscribeLimiterGr((next) => {
      setGrDb((prev) => (prev === next ? prev : next));
    });
  }, []);

  const active = grDb >= 0.1;
  const heavy = grDb >= 4.0;

  return (
    <Tooltip>
      <TooltipTrigger
        render={
          <button
            type="button"
            onClick={onClick}
            aria-label="Master Limiter Gain Reduction"
            className={cn(
              "audio-screen flex h-7 items-center gap-1 rounded-md px-1.5 font-mono text-[10px] font-semibold ring-1 transition-colors",
              heavy
                ? "text-destructive ring-destructive/60"
                : active
                  ? "text-amber-400 ring-amber-400/50"
                  : "text-muted-foreground ring-border/70 hover:text-foreground"
            )}
          />
        }
      >
        <Led
          size="sm"
          label="Master Limiter"
          tone={heavy ? "destructive" : "primary"}
          on={active}
          className={active && !heavy ? "text-amber-400" : undefined}
        />
        <span className="tabular-nums">{active ? `-${grDb.toFixed(1)}` : "LIM"}</span>
      </TooltipTrigger>
      <TooltipContent>
        {active
          ? `Master Limiter active: -${grDb.toFixed(1)} dB gain reduction (click for Headroom & Limiter settings)`
          : "Master Lookahead Limiter armed — prevents clipping when stacking beats (click for settings)"}
      </TooltipContent>
    </Tooltip>
  );
});

export const MasterHeader: React.FC<MasterHeaderProps> = React.memo(
  ({
    view,
    isLiveView = view === "performance",
    onChangeView,
    onOpenHardwareSettings,
    onOpenRecordings,
    playing,
    masterBpm,
    masterCamelot,
    quantize,
    recording,
    hardware,
    activeIngestCount,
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
          if (saved) {
            const fileName = saved.split(/[\\/]/).pop() ?? saved;
            toast.success("Saved recording", {
              description: fileName,
              action: onOpenRecordings
                ? {
                    label: "View",
                    onClick: onOpenRecordings,
                  }
                : undefined,
            });
          } else {
            onNotify("Recording stopped");
          }
        } else {
          const path = await api.startRecording(recFormat);
          const fileName = path.split(/[\\/]/).pop() ?? path;
          onNotify(`Recording ${recFormat.toUpperCase()}: ${fileName}`);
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
              <Radio className="size-3.5" />
              Live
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
            <TabsTrigger value="hardware" className="gap-1.5 px-2 text-xs">
              <Settings className="size-3.5" />
              Settings
            </TabsTrigger>
          </TabsList>
        </Tabs>

        {/* Master Clock: Transport, BPM, Tap Tempo, Master Key, Bar.Beat LCD & Beat LEDs */}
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
                  aria-label="Stop All Lanes"
                />
              }
            >
              <Square className="size-2.5 fill-current" />
            </TooltipTrigger>
            <TooltipContent>
              {isLiveView ? "Stop All Samples (Space)" : "Stop All Samples (Space in Live)"}
            </TooltipContent>
          </Tooltip>

          <ParameterField
            label="Master BPM"
            shortLabel="BPM"
            size="sm"
            min={50}
            max={220}
            step={0.5}
            smallStep={0.1}
            largeStep={5}
            precision={1}
            value={masterBpm}
            onValueChange={(bpm) => api.setMasterBpm(bpm)}
            className="w-[106px] bg-background/70"
          />

          <Tooltip>
            <TooltipTrigger
              render={
                <Button
                  size="xs"
                  variant="secondary"
                  onClick={handleTapTempo}
                  className="h-7 font-mono text-[11px] font-semibold"
                />
              }
            >
              TAP
            </TooltipTrigger>
            <TooltipContent>Tap Tempo for Master Clock</TooltipContent>
          </Tooltip>

          <Select
            value={masterCamelot}
            onValueChange={(val) => {
              if (val) api.setMasterCamelot(val);
            }}
          >
            <SelectTrigger
              size="sm"
              className="h-7 min-w-[66px] bg-background/70 font-mono text-xs font-bold"
              aria-label="Master Key"
              title={
                activeCamelot
                  ? `Master Key: ${activeCamelot.code} (${activeCamelot.name}) — all Key-Sync samples transpose to this key`
                  : `Master Key: ${masterCamelot}`
              }
            >
              <SelectValue>
                <span className="flex items-center gap-1">
                  <span className="text-[10px] font-semibold text-muted-foreground">KEY</span>
                  <span style={camelotColor ? { color: camelotColor } : undefined}>
                    {masterCamelot}
                  </span>
                </span>
              </SelectValue>
            </SelectTrigger>
            <SelectContent align="start">
              {CAMELOT_KEYS.map((k) => (
                <SelectItem key={k.code} value={k.code} className="text-xs">
                  <span
                    className="font-mono font-bold"
                    style={{ color: CAMELOT_COLORS[k.code] }}
                  >
                    {k.code}
                  </span>
                  <span className="ml-1.5 text-muted-foreground">{k.name}</span>
                </SelectItem>
              ))}
            </SelectContent>
          </Select>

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

          <MasterLimiterBadge
            onClick={() =>
              onOpenHardwareSettings ? onOpenHardwareSettings() : onChangeView("hardware")
            }
          />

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
              {hardware?.connected_midi_port
                ? hardware.connected_midi_port.toLowerCase().includes("flx10")
                  ? " · FLX10"
                  : " · MIDI"
                : ""}
            </TooltipTrigger>
            <TooltipContent>Open Controllers &amp; MIDI Settings</TooltipContent>
          </Tooltip>
        </div>
      </header>
    );
  }
);
