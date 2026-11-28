import React, { useEffect, useState } from "react";
import {
  AudioWaveform,
  CheckCircle2,
  Eye,
  EyeOff,
  Gamepad2,
  Headphones,
  Loader2,
  Radio,
  RefreshCw,
  RotateCcw,
  Save,
  Sliders,
  Sparkles,
  Trash2,
  XCircle,
} from "lucide-react";
import { api } from "@/api";
import { Fader } from "@/components/audio-ui/fader";
import { Lcd } from "@/components/audio-ui/lcd";
import { Led } from "@/components/audio-ui/led";
import { RockerSwitch } from "@/components/audio-ui/rocker-switch";
import { ValueDisplay } from "@/components/audio-ui/value-display";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardAction, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Separator } from "@/components/ui/separator";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";
import { cn } from "@/lib/utils";
import type {
  AiSelectorSettingsDto,
  AudioDeviceInfo,
  AudioRoutingConfig,
  HardwareStatusDto,
  OpenRouterTestResultDto,
} from "@/types";

interface HardwareSettingsViewProps {
  audioRunning: boolean;
  activeDevice: string | null;
  hardware: HardwareStatusDto | null;
  onHardwareChanged: (h: HardwareStatusDto) => void;
  onNotify: (msg: string) => void;
}

const LEARNABLE_TARGETS: { label: string; target: Record<string, unknown> }[] = [
  { label: "Deck A Volume", target: { type: "deck_volume", deck: "A" } },
  { label: "Deck B Volume", target: { type: "deck_volume", deck: "B" } },
  { label: "Deck C Volume", target: { type: "deck_volume", deck: "C" } },
  { label: "Deck D Volume", target: { type: "deck_volume", deck: "D" } },
  { label: "Deck A Filter", target: { type: "deck_filter", deck: "A" } },
  { label: "Deck B Filter", target: { type: "deck_filter", deck: "B" } },
  { label: "Deck A Headphone Cue", target: { type: "deck_cue", deck: "A" } },
  { label: "Deck B Headphone Cue", target: { type: "deck_cue", deck: "B" } },
  { label: "Deck A Master", target: { type: "deck_master", deck: "A" } },
  { label: "Deck B Master", target: { type: "deck_master", deck: "B" } },
  { label: "Deck A Tempo", target: { type: "deck_tempo", deck: "A" } },
  { label: "Deck B Tempo", target: { type: "deck_tempo", deck: "B" } },
  { label: "Deck A BPM Sync", target: { type: "deck_sync", deck: "A" } },
  { label: "Deck B BPM Sync", target: { type: "deck_sync", deck: "B" } },
  { label: "Deck A Key Sync", target: { type: "deck_key_sync", deck: "A" } },
  { label: "Deck B Key Sync", target: { type: "deck_key_sync", deck: "B" } },
  { label: "Master Tempo (Active Master Deck)", target: { type: "master_tempo" } },
  { label: "Crossfader", target: { type: "crossfader" } },
  { label: "Headphone Cue/Master Mix", target: { type: "cue_mix" } },
  { label: "Global Scene 1 Trigger", target: { type: "trigger_scene", scene_index: 0 } },
  { label: "Global Scene 2 Trigger", target: { type: "trigger_scene", scene_index: 1 } },
];

const DEFAULT_DEVICE_VALUE = "__default__";
const DISCONNECTED_MIDI_VALUE = "__none__";
const CUSTOM_MODEL_VALUE = "__custom__";

const OPENROUTER_AUDIO_MODELS: { id: string; label: string }[] = [
  { id: "google/gemini-2.5-flash", label: "Gemini 2.5 Flash (Recommended · Fast & ~$0.01/track)" },
  { id: "google/gemini-2.5-pro", label: "Gemini 2.5 Pro (Highest accuracy · ~$0.03/track)" },
  { id: "google/gemini-3-flash-preview", label: "Gemini 3 Flash Preview (Audio)" },
  { id: "google/gemini-3.1-pro-preview", label: "Gemini 3.1 Pro Preview (Audio)" },
  { id: "openai/gpt-audio-mini", label: "OpenAI GPT-Audio Mini" },
  { id: "openai/gpt-audio", label: "OpenAI GPT-Audio" },
];

export const HardwareSettingsView: React.FC<HardwareSettingsViewProps> = React.memo(({
  audioRunning,
  activeDevice,
  hardware,
  onHardwareChanged,
  onNotify,
}) => {
  const [devices, setDevices] = useState<AudioDeviceInfo[]>([]);
  const [routing, setRouting] = useState<AudioRoutingConfig | null>(null);
  const [selectedLearnIdx, setSelectedLearnIdx] = useState(0);
  const [aiSettings, setAiSettings] = useState<AiSelectorSettingsDto | null>(null);
  const [showApiKey, setShowApiKey] = useState(false);
  const [savingAi, setSavingAi] = useState(false);
  const [testingAi, setTestingAi] = useState(false);
  const [aiTestResult, setAiTestResult] = useState<OpenRouterTestResultDto | null>(null);

  const loadAudio = async () => {
    try {
      const [devs, r, ai] = await Promise.all([
        api.listAudioDevices(),
        api.getAudioRouting(),
        api.getAiSelectorSettings(),
      ]);
      setDevices(devs);
      setRouting(r);
      setAiSettings(ai);
    } catch (e) {
      console.error(e);
    }
  };

  useEffect(() => {
    loadAudio();
  }, []);

  const saveAiSettings = async (next: AiSelectorSettingsDto, quiet = false) => {
    setAiSettings(next);
    setSavingAi(true);
    try {
      const saved = await api.setAiSelectorSettings({
        enabled: next.enabled,
        api_key: next.api_key,
        model: next.model,
        update_sections: next.update_sections,
      });
      setAiSettings(saved);
      if (!quiet) {
        onNotify(`Saved OpenRouter AI sample selection settings (${saved.model})`);
      }
    } catch (e) {
      onNotify(`Failed to save AI settings: ${String(e)}`);
    } finally {
      setSavingAi(false);
    }
  };

  const handleTestOpenRouter = async () => {
    if (!aiSettings) return;
    setTestingAi(true);
    setAiTestResult(null);
    try {
      const res = await api.testOpenrouterConnection(aiSettings.api_key, aiSettings.model);
      setAiTestResult(res);
      onNotify(res.message);
    } catch (e) {
      const msg = String(e);
      setAiTestResult({
        ok: false,
        model: aiSettings.model,
        supports_audio: false,
        key_label: null,
        message: msg,
      });
      onNotify(`OpenRouter test failed: ${msg}`);
    } finally {
      setTestingAi(false);
    }
  };

  const isPresetModel = aiSettings
    ? OPENROUTER_AUDIO_MODELS.some((m) => m.id === aiSettings.model)
    : true;
  const aiConfigured = Boolean(
    aiSettings && (aiSettings.api_key.trim().length > 0 || aiSettings.env_key_present)
  );

  const applyRouting = async (next: AudioRoutingConfig) => {
    setRouting(next);
    try {
      await api.setAudioRouting(next);
      onNotify("Updated CoreAudio Master & Headphone Cue routing");
    } catch (e) {
      onNotify(`Audio routing error: ${String(e)}`);
    }
  };

  const selectedDevice =
    devices.find((d) => d.name === routing?.device_name) ?? devices.find((d) => d.is_default);
  const maxPairs = Math.max(2, Math.floor((selectedDevice?.channels ?? 4) / 2));
  const pairOptions = Array.from(
    { length: maxPairs },
    (_, i) => [i * 2, i * 2 + 1] as [number, number]
  );

  return (
    <div className="grid min-h-0 flex-1 grid-cols-1 gap-3 overflow-y-auto lg:grid-cols-2">
      {/* 0. OpenRouter AI Sample Selection */}
      <Card size="sm" className="border border-border lg:col-span-2">
        <CardHeader className="border-b border-border pb-2.5">
          <CardTitle className="flex items-center gap-2 text-xs font-bold tracking-wider uppercase">
            <Sparkles className="size-4 text-amber-400" />
            AI Sample Selection (OpenRouter Multimodal Audio)
            {aiSettings && (
              <Badge
                variant="outline"
                className={cn(
                  "h-4.5 px-1.5 font-mono text-[10px]",
                  aiSettings.enabled && aiConfigured
                    ? "border-emerald-500/60 bg-emerald-500/15 text-emerald-200"
                    : "border-border bg-secondary text-muted-foreground"
                )}
              >
                {aiSettings.enabled && aiConfigured
                  ? "ACTIVE"
                  : aiSettings.enabled
                    ? "NEEDS API KEY"
                    : "DISABLED (DSP FALLBACK)"}
              </Badge>
            )}
          </CardTitle>
          <CardAction className="flex gap-1.5">
            <Button
              size="xs"
              variant="outline"
              disabled={!aiSettings || testingAi}
              onClick={handleTestOpenRouter}
              className="gap-1"
            >
              {testingAi ? (
                <Loader2 className="size-3 animate-spin" />
              ) : (
                <Sparkles className="size-3 text-amber-400" />
              )}
              {testingAi ? "Testing…" : "Test Connection"}
            </Button>
            <Button
              size="xs"
              disabled={!aiSettings || savingAi}
              onClick={() => aiSettings && saveAiSettings(aiSettings)}
              className="gap-1"
            >
              {savingAi ? <Loader2 className="size-3 animate-spin" /> : <Save className="size-3" />}
              Save
            </Button>
          </CardAction>
        </CardHeader>

        <CardContent className="flex flex-col gap-3">
          <p className="text-xs leading-relaxed text-muted-foreground">
            Sends a compact mono MP3 of the track along with the exact beatgrid bar map and per-bar
            4-stem activity levels to an audio-capable model on{" "}
            <strong className="text-foreground">OpenRouter</strong> so it listens to the actual
            music and picks iconic vocal hooks, choruses, basslines, synth riffs, and clean drum
            grooves—then snaps every pick onto the exact beatgrid. Falls back to local DSP when
            disabled or unconfigured.
          </p>

          {aiSettings && (
            <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
              <div className="flex flex-col gap-1.5">
                <div className="flex items-center justify-between">
                  <label className="text-xs font-medium text-foreground">
                    OpenRouter API Key
                  </label>
                  {aiSettings.env_key_present && !aiSettings.api_key && (
                    <Badge
                      variant="outline"
                      className="h-4.5 border-sky-500/50 bg-sky-500/10 px-1.5 font-mono text-[10px] text-sky-300"
                    >
                      Using OPENROUTER_API_KEY env
                    </Badge>
                  )}
                </div>
                <div className="flex gap-1.5">
                  <Input
                    type={showApiKey ? "text" : "password"}
                    className="h-8 bg-background/80 font-mono text-xs"
                    placeholder="sk-or-v1-..."
                    value={aiSettings.api_key}
                    onChange={(e) =>
                      setAiSettings((prev) =>
                        prev ? { ...prev, api_key: e.target.value } : prev
                      )
                    }
                  />
                  <Button
                    size="icon-sm"
                    variant="outline"
                    className="h-8 w-8 shrink-0"
                    onClick={() => setShowApiKey((v) => !v)}
                    aria-label={showApiKey ? "Hide API key" : "Show API key"}
                  >
                    {showApiKey ? <EyeOff className="size-3.5" /> : <Eye className="size-3.5" />}
                  </Button>
                </div>
              </div>

              <div className="flex flex-col gap-1.5">
                <label className="text-xs font-medium text-foreground">
                  Audio-Capable Model
                </label>
                <div className="flex gap-1.5">
                  <Select
                    value={isPresetModel ? aiSettings.model : CUSTOM_MODEL_VALUE}
                    onValueChange={(val) => {
                      if (!val) return;
                      if (val === CUSTOM_MODEL_VALUE) {
                        if (isPresetModel) {
                          setAiSettings((prev) => (prev ? { ...prev, model: "" } : prev));
                        }
                        return;
                      }
                      void saveAiSettings({ ...aiSettings, model: val }, true);
                    }}
                  >
                    <SelectTrigger size="sm" className="h-8 flex-1 bg-background/80 text-xs">
                      <SelectValue>
                        {OPENROUTER_AUDIO_MODELS.find((m) => m.id === aiSettings.model)?.label ??
                          "Custom OpenRouter Model ID"}
                      </SelectValue>
                    </SelectTrigger>
                    <SelectContent align="start">
                      {OPENROUTER_AUDIO_MODELS.map((m) => (
                        <SelectItem key={m.id} value={m.id} className="text-xs">
                          {m.label}
                        </SelectItem>
                      ))}
                      <SelectItem value={CUSTOM_MODEL_VALUE} className="text-xs">
                        Custom Model ID…
                      </SelectItem>
                    </SelectContent>
                  </Select>
                </div>
                {!isPresetModel && (
                  <Input
                    className="h-7 bg-background/80 font-mono text-xs"
                    placeholder="e.g. google/gemini-3.6-flash"
                    value={aiSettings.model}
                    onChange={(e) =>
                      setAiSettings((prev) =>
                        prev ? { ...prev, model: e.target.value } : prev
                      )
                    }
                  />
                )}
              </div>

              <div className="flex items-center justify-between gap-3 rounded-lg border border-border/70 bg-background/50 px-3 py-2">
                <div className="flex flex-col">
                  <span className="text-xs font-medium text-foreground">
                    Use AI on Track Ingest
                  </span>
                  <span className="text-[11px] text-muted-foreground">
                    Automatically curate samples via OpenRouter when adding tracks
                  </span>
                </div>
                <RockerSwitch
                  aria-label="Enable OpenRouter AI Sample Selection"
                  orientation="horizontal"
                  size="sm"
                  offLabel="OFF"
                  onLabel="ON"
                  checked={aiSettings.enabled}
                  onCheckedChange={(checked) =>
                    void saveAiSettings({ ...aiSettings, enabled: checked }, true)
                  }
                />
              </div>

              <div className="flex items-center justify-between gap-3 rounded-lg border border-border/70 bg-background/50 px-3 py-2">
                <div className="flex flex-col">
                  <span className="text-xs font-medium text-foreground">
                    Refine Song Sections
                  </span>
                  <span className="text-[11px] text-muted-foreground">
                    Update intro / verse / break / chorus / drop markers from AI
                  </span>
                </div>
                <RockerSwitch
                  aria-label="Refine Song Sections with AI"
                  orientation="horizontal"
                  size="sm"
                  offLabel="OFF"
                  onLabel="ON"
                  checked={aiSettings.update_sections}
                  onCheckedChange={(checked) =>
                    void saveAiSettings({ ...aiSettings, update_sections: checked }, true)
                  }
                />
              </div>
            </div>
          )}

          {aiTestResult && (
            <div
              className={cn(
                "flex items-center gap-2 rounded-lg border px-3 py-2 text-xs",
                aiTestResult.ok
                  ? "border-emerald-500/50 bg-emerald-500/10 text-emerald-200"
                  : "border-destructive/60 bg-destructive/10 text-red-200"
              )}
            >
              {aiTestResult.ok ? (
                <CheckCircle2 className="size-4 shrink-0 text-emerald-400" />
              ) : (
                <XCircle className="size-4 shrink-0 text-destructive" />
              )}
              <span>{aiTestResult.message}</span>
            </div>
          )}
        </CardContent>
      </Card>

      {/* 1. CoreAudio Multi-Channel Audio Routing */}
      <Card size="sm" className="border border-border">
        <CardHeader className="border-b border-border pb-2.5">
          <CardTitle className="flex items-center gap-2 text-xs font-bold tracking-wider uppercase">
            <AudioWaveform className="size-4 text-sky-400" />
            CoreAudio Multi-Channel Routing
          </CardTitle>
          <CardAction>
            <Button size="xs" variant="outline" onClick={loadAudio} className="gap-1">
              <RefreshCw className="size-3" />
              Refresh
            </Button>
          </CardAction>
        </CardHeader>

        <CardContent className="flex flex-col gap-3">
          <div className="audio-screen flex items-center justify-between rounded-lg border border-border/70 px-3 py-2">
            <div className="flex items-center gap-2">
              <Led
                label="CoreAudio stream"
                on={audioRunning}
                className={audioRunning ? "text-emerald-400" : "text-amber-400"}
              />
              <span className="text-xs text-muted-foreground">Active Stream</span>
            </div>
            <span
              className={cn(
                "font-mono text-xs font-bold",
                audioRunning ? "text-emerald-400" : "text-amber-400"
              )}
            >
              {audioRunning ? activeDevice ?? "Running" : "Standby"}
            </span>
          </div>

          {routing && (
            <div className="flex flex-col divide-y divide-border/60">
              <div className="flex items-center justify-between gap-3 py-2.5">
                <span className="text-xs text-foreground">Audio Interface (CoreAudio)</span>
                <Select
                  value={routing.device_name ?? DEFAULT_DEVICE_VALUE}
                  onValueChange={(val) => {
                    if (!val) return;
                    applyRouting({
                      ...routing,
                      device_name: val === DEFAULT_DEVICE_VALUE ? null : val,
                    });
                  }}
                >
                  <SelectTrigger size="sm" className="h-7 min-w-[210px] bg-background/80 text-xs">
                    <SelectValue>
                      {routing.device_name ?? "System Default Output"}
                    </SelectValue>
                  </SelectTrigger>
                  <SelectContent align="end">
                    <SelectItem value={DEFAULT_DEVICE_VALUE} className="text-xs">
                      System Default Output
                    </SelectItem>
                    {devices.map((d) => (
                      <SelectItem key={d.name} value={d.name} className="text-xs">
                        {d.name} ({d.channels} ch · {d.default_sample_rate} Hz)
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>

              <div className="flex items-center justify-between gap-3 py-2.5">
                <span className="text-xs text-foreground">Master Bus Output</span>
                <Select
                  value={`${routing.master_channels[0]}-${routing.master_channels[1]}`}
                  onValueChange={(val) => {
                    if (!val) return;
                    const [a, b] = val.split("-").map(Number);
                    applyRouting({ ...routing, master_channels: [a, b] });
                  }}
                >
                  <SelectTrigger size="sm" className="h-7 min-w-[160px] bg-background/80 text-xs">
                    <SelectValue>
                      Ch {routing.master_channels[0] + 1}–{routing.master_channels[1] + 1} (Main Out)
                    </SelectValue>
                  </SelectTrigger>
                  <SelectContent align="end">
                    {pairOptions.map(([a, b]) => (
                      <SelectItem key={`${a}-${b}`} value={`${a}-${b}`} className="text-xs">
                        Ch {a + 1}–{b + 1} (Main Out)
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>

              <div className="flex items-center justify-between gap-3 py-2.5">
                <span className="text-xs text-foreground">Headphone Cue Bus Output</span>
                <Select
                  value={`${routing.cue_channels[0]}-${routing.cue_channels[1]}`}
                  onValueChange={(val) => {
                    if (!val) return;
                    const [a, b] = val.split("-").map(Number);
                    applyRouting({ ...routing, cue_channels: [a, b] });
                  }}
                >
                  <SelectTrigger size="sm" className="h-7 min-w-[160px] bg-background/80 text-xs">
                    <SelectValue>
                      Ch {routing.cue_channels[0] + 1}–{routing.cue_channels[1] + 1} (Cue Out)
                    </SelectValue>
                  </SelectTrigger>
                  <SelectContent align="end">
                    {pairOptions.map(([a, b]) => (
                      <SelectItem key={`${a}-${b}`} value={`${a}-${b}`} className="text-xs">
                        Ch {a + 1}–{b + 1} (Cue Out)
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>

              <div className="flex items-center justify-between gap-3 py-2.5">
                <div className="flex items-center gap-1.5 text-xs text-foreground">
                  <Headphones className="size-3.5 text-muted-foreground" />
                  <span>Headphone Cue / Master Mix</span>
                  <ValueDisplay
                    kind="percent"
                    size="sm"
                    value={routing.cue_mix}
                    className="ml-1 text-xs text-primary"
                  />
                </div>
                <div className="w-40">
                  <Fader
                    aria-label="Headphone Cue / Master Mix"
                    orientation="horizontal"
                    size="sm"
                    min={0}
                    max={1}
                    step={0.02}
                    defaultValue={0.25}
                    value={routing.cue_mix}
                    valueLabel="auto"
                    formatValue={(v) => `${Math.round(v * 100)}% Master`}
                    onValueChange={(v) => applyRouting({ ...routing, cue_mix: v })}
                  />
                </div>
              </div>

              <div className="flex items-center justify-between gap-3 py-2.5">
                <div className="flex flex-col">
                  <span className="text-xs text-foreground">Split Cue</span>
                  <span className="text-[11px] text-muted-foreground">
                    Cue Mono L / Master Mono R
                  </span>
                </div>
                <div className="flex items-center gap-2">
                  <span className="font-mono text-[11px] text-muted-foreground">
                    {routing.split_cue ? "SPLIT" : "STEREO"}
                  </span>
                  <RockerSwitch
                    aria-label="Split Cue"
                    orientation="horizontal"
                    size="sm"
                    offLabel="ST"
                    onLabel="SP"
                    checked={routing.split_cue}
                    onCheckedChange={(checked) => applyRouting({ ...routing, split_cue: checked })}
                  />
                </div>
              </div>

              <div className="flex items-center justify-between gap-3 py-2.5">
                <span className="text-xs text-foreground">CoreAudio Buffer Size</span>
                <Select
                  value={String(routing.buffer_size ?? 256)}
                  onValueChange={(val) => {
                    if (!val) return;
                    applyRouting({ ...routing, buffer_size: parseInt(val, 10) });
                  }}
                >
                  <SelectTrigger size="sm" className="h-7 min-w-[180px] bg-background/80 font-mono text-xs">
                    <SelectValue>
                      {routing.buffer_size ?? 256} samples (~
                      {(((routing.buffer_size ?? 256) / (routing.sample_rate || 44100)) * 1000).toFixed(1)}
                      ms)
                    </SelectValue>
                  </SelectTrigger>
                  <SelectContent align="end">
                    {[128, 256, 512, 1024].map((bs) => (
                      <SelectItem key={bs} value={String(bs)} className="font-mono text-xs">
                        {bs} samples (~{((bs / (routing.sample_rate || 44100)) * 1000).toFixed(1)}ms)
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
            </div>
          )}
        </CardContent>
      </Card>

      {/* 2. Native USB HID: 2× NI Traktor Kontrol F1 */}
      <Card size="sm" className="border border-border">
        <CardHeader className="border-b border-border pb-2.5">
          <CardTitle className="flex items-center gap-2 text-xs font-bold tracking-wider uppercase">
            <Gamepad2 className="size-4 text-purple-400" />
            2× NI Traktor Kontrol F1 (Native USB HID)
          </CardTitle>
          <CardAction className="flex gap-1.5">
            <Button
              size="xs"
              variant="outline"
              onClick={async () => {
                const st = await api.rescanHardware();
                onHardwareChanged(st);
                onNotify(`Scanned USB HID: ${st.f1_units.length} Kontrol F1 unit(s) detected`);
              }}
              className="gap-1"
            >
              <RefreshCw className="size-3" />
              Rescan USB
            </Button>
            <Button
              size="xs"
              variant="secondary"
              disabled={!hardware || hardware.f1_units.length === 0}
              onClick={async () => {
                const st = await api.swapF1DeckPairs();
                onHardwareChanged(st);
                onNotify("Swapped Kontrol F1 Deck A/C <-> B/D assignment");
              }}
            >
              Swap A/C ↔ B/D
            </Button>
          </CardAction>
        </CardHeader>

        <CardContent className="flex flex-col gap-3">
          {!hardware || hardware.f1_units.length === 0 ? (
            <div className="rounded-lg border border-dashed border-border bg-background/60 p-3.5 text-xs leading-relaxed text-muted-foreground">
              No Native Instruments Traktor Kontrol F1 detected via USB HID (
              <code className="font-mono text-foreground">0x17CC:0x1120</code>).
              <br />
              Plug in 1 or 2 Kontrol F1 units and click{" "}
              <strong className="text-foreground">Rescan USB</strong> — MashedUp distinguishes them
              by USB serial number (
              <code className="font-mono text-foreground">F1 #1 → Deck A/C</code>,{" "}
              <code className="font-mono text-foreground">F1 #2 → Deck B/D</code>), drives all 16
              RGB pads (dim = loaded, bright = playing, blinking = queued), and renders active Deck
              + Bank on the 7-segment display.
            </div>
          ) : (
            <div className="flex flex-col gap-2">
              {hardware.f1_units.map((u, idx) => {
                const activeDeck =
                  u.pair === "AC"
                    ? u.secondary_active
                      ? "C"
                      : "A"
                    : u.secondary_active
                      ? "D"
                      : "B";
                return (
                  <div
                    key={u.serial}
                    className="flex items-center justify-between gap-3 rounded-lg border border-border bg-background/70 p-2.5"
                  >
                    <div className="flex flex-col gap-1">
                      <div className="flex items-center gap-2">
                        <Led
                          size="sm"
                          label={`Kontrol F1 ${idx + 1} connected`}
                          on={u.connected}
                          className="text-emerald-400"
                        />
                        <strong className="text-xs text-foreground">
                          Kontrol F1 #{idx + 1} · Serial {u.serial}
                        </strong>
                        <Badge
                          variant="outline"
                          className="h-4.5 border-emerald-500/60 bg-emerald-500/15 px-1.5 font-mono text-[10px] text-emerald-200"
                        >
                          CONNECTED
                        </Badge>
                      </div>
                      <div className="text-xs text-muted-foreground">
                        Assigned Pair:{" "}
                        <strong className="text-foreground">
                          Deck {u.pair === "AC" ? "A / C" : "B / D"}
                        </strong>{" "}
                        · Slots {u.bank === 0 ? "1–4" : "5–8"}
                      </div>
                    </div>

                    <Lcd
                      size="sm"
                      label="7-SEG"
                      className="audio-screen border border-border/70 bg-transparent text-primary"
                    >
                      {activeDeck}.{u.bank + 1}
                    </Lcd>
                  </div>
                );
              })}
            </div>
          )}

          <Separator />

          <p className="text-xs leading-relaxed text-muted-foreground">
            <strong className="text-foreground">Hardware Mapping:</strong> 4×4 RGB Pads = 4 Stem
            Columns × 4 visible slots · Browse Encoder = Bank 1 (Slots 1–4) / Bank 2 (Slots 5–8) ·
            Browse Push = Deck A↔C / B↔D · 4 Faders = Stem Volumes · 4 Knobs = Bipolar HP/LP Filters
            · 4 Stop Buttons = Mute/Punch-in · Quant / Sync / Capture = Global Quantize, Deck Sync
            &amp; Scene Capture.
          </p>
        </CardContent>
      </Card>

      {/* 3. Pioneer DDJ-FLX10 + Generic MIDI-Learn Engine */}
      <Card size="sm" className="border border-border lg:col-span-2">
        <CardHeader className="border-b border-border pb-2.5">
          <CardTitle className="flex items-center gap-2 text-xs font-bold tracking-wider uppercase">
            <Sliders className="size-4 text-amber-400" />
            Pioneer DDJ-FLX10 &amp; Generic MIDI-Learn (CoreMIDI)
          </CardTitle>
          <CardAction>
            <Button
              size="xs"
              variant="outline"
              onClick={async () => {
                await api.resetDdjFlx10Preset();
                const st = await api.getHardwareStatus();
                onHardwareChanged(st);
                onNotify("Restored bundled Pioneer DDJ-FLX10 4-channel + Scenes preset");
              }}
              className="gap-1.5"
            >
              <RotateCcw className="size-3" />
              Load DDJ-FLX10 Preset
            </Button>
          </CardAction>
        </CardHeader>

        <CardContent className="flex flex-col gap-3">
          <div className="audio-body flex flex-wrap items-center gap-2.5 rounded-lg border border-border p-2.5">
            <span className="audio-print font-bold">MIDI PORT</span>
            <Select
              value={hardware?.connected_midi_port ?? DISCONNECTED_MIDI_VALUE}
              onValueChange={async (val) => {
                if (!val) return;
                const port = val === DISCONNECTED_MIDI_VALUE ? "" : val;
                try {
                  const st = port ? await api.connectMidiPort(port) : await api.disconnectMidi();
                  onHardwareChanged(st);
                  onNotify(port ? `Connected MIDI: ${port}` : "Disconnected MIDI");
                } catch (err) {
                  onNotify(`MIDI connect error: ${String(err)}`);
                }
              }}
            >
              <SelectTrigger size="sm" className="h-7 min-w-[200px] bg-background/80 text-xs">
                <SelectValue>{hardware?.connected_midi_port ?? "(Not connected)"}</SelectValue>
              </SelectTrigger>
              <SelectContent align="start">
                <SelectItem value={DISCONNECTED_MIDI_VALUE} className="text-xs">
                  (Not connected)
                </SelectItem>
                {(hardware?.midi_ports ?? []).map((p) => (
                  <SelectItem key={p} value={p} className="text-xs">
                    {p}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>

            <span className="audio-print ml-2 font-bold">LEARN TARGET</span>
            <Select
              value={String(selectedLearnIdx)}
              onValueChange={(val) => {
                if (val !== null) setSelectedLearnIdx(parseInt(val, 10));
              }}
            >
              <SelectTrigger size="sm" className="h-7 min-w-[200px] bg-background/80 text-xs">
                <SelectValue>{LEARNABLE_TARGETS[selectedLearnIdx]?.label}</SelectValue>
              </SelectTrigger>
              <SelectContent align="start">
                {LEARNABLE_TARGETS.map((t, i) => (
                  <SelectItem key={t.label} value={String(i)} className="text-xs">
                    {t.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>

            {hardware?.learning_label ? (
              <Button
                size="sm"
                variant="destructive"
                className="gap-1.5 bg-destructive text-xs text-destructive-foreground"
                onClick={async () => {
                  const st = await api.cancelMidiLearn();
                  onHardwareChanged(st);
                }}
              >
                <Led size="sm" label="MIDI Learn armed" tone="destructive" blink on />
                <Radio className="size-3.5" />
                Waiting for MIDI ({hardware.learning_label}) — Cancel
              </Button>
            ) : (
              <Button
                size="sm"
                className="gap-1.5 text-xs"
                onClick={async () => {
                  const item = LEARNABLE_TARGETS[selectedLearnIdx];
                  const st = await api.armMidiLearn(item.target, item.label);
                  onHardwareChanged(st);
                  onNotify(`MIDI-Learn armed for "${item.label}" — move any knob/fader/pad now`);
                }}
              >
                <Radio className="size-3.5" />
                Arm MIDI-Learn
              </Button>
            )}
          </div>

          <div className="max-h-60 overflow-auto rounded-lg border border-border bg-background/50">
            <Table className="text-xs">
              <TableHeader className="sticky top-0 z-10 bg-card">
                <TableRow>
                  <TableHead className="text-[11px] uppercase">Mapping Label</TableHead>
                  <TableHead className="w-16 text-[11px] uppercase">Ch</TableHead>
                  <TableHead className="w-20 text-[11px] uppercase">Type</TableHead>
                  <TableHead className="w-32 text-[11px] uppercase">CC / Note</TableHead>
                  <TableHead className="w-24 text-[11px] uppercase">Mode</TableHead>
                  <TableHead className="w-12" />
                </TableRow>
              </TableHeader>
              <TableBody>
                {(hardware?.midi_bindings ?? []).map((b) => (
                  <TableRow key={b.id}>
                    <TableCell className="font-semibold text-foreground">{b.label}</TableCell>
                    <TableCell className="font-mono">{b.channel + 1}</TableCell>
                    <TableCell>
                      <Badge variant="secondary" className="h-5 px-1.5 font-mono text-[11px]">
                        {b.kind === "control_change" ? "CC" : "Note"}
                      </Badge>
                    </TableCell>
                    <TableCell className="font-mono">
                      0x{b.number.toString(16).toUpperCase().padStart(2, "0")} ({b.number})
                    </TableCell>
                    <TableCell className="font-mono text-muted-foreground">{b.mode}</TableCell>
                    <TableCell className="text-right">
                      <Button
                        size="icon-xs"
                        variant="destructive"
                        aria-label={`Remove ${b.label}`}
                        onClick={async () => {
                          const st = await api.removeMidiBinding(b.id);
                          onHardwareChanged(st);
                        }}
                      >
                        <Trash2 className="size-3" />
                      </Button>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </div>
        </CardContent>
      </Card>
    </div>
  );
});
