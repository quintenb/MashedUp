import React, { useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  AudioWaveform,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  CircleDot,
  Cloud,
  Cpu,
  Eye,
  EyeOff,
  Gamepad2,
  Gauge,
  Headphones,
  Layers,
  Loader2,
  Radio,
  RefreshCw,
  RotateCcw,
  Save,
  Sliders,
  Sparkles,
  Trash2,
  XCircle,
  Zap,
} from "lucide-react";
import { api } from "@/api";
import { IngestRuntimeCard } from "@/components/IngestRuntimeBanner";
import { Fader } from "@/components/audio-ui/fader";
import { Lcd } from "@/components/audio-ui/lcd";
import { Led } from "@/components/audio-ui/led";
import { RockerSwitch } from "@/components/audio-ui/rocker-switch";
import { ValueDisplay } from "@/components/audio-ui/value-display";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardAction,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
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
  CloudStorageSettingsDto,
  CloudStorageTestResultDto,
  HardwareStatusDto,
  IngestRuntimeStatusDto,
  LalalAiExtractionLevel,
  LalalAiSplitter,
  LalalAiTestResultDto,
  MusicAiTestResultDto,
  OpenRouterTestResultDto,
  RecorderFormat,
  StemSeparatorBackend,
  StemSeparatorSettingsDto,
} from "@/types";

export type SettingsSection = "audio" | "stems" | "ai" | "cloud" | "controllers";

interface HardwareSettingsViewProps {
  audioRunning: boolean;
  activeDevice: string | null;
  recording: boolean;
  recordingFormat: RecorderFormat;
  onChangeRecordingFormat: (format: RecorderFormat) => void | Promise<void>;
  hardware: HardwareStatusDto | null;
  runtimeStatus?: IngestRuntimeStatusDto | null;
  onStartRuntimeInstall?: (force?: boolean) => void;
  onCancelRuntimeInstall?: () => void;
  section?: SettingsSection;
  onChangeSection?: (section: SettingsSection) => void;
  onHardwareChanged: (h: HardwareStatusDto) => void;
  onNotify: (msg: string) => void;
}

const LEARNABLE_TARGETS: { label: string; target: Record<string, unknown> }[] = [
  ...Array.from({ length: 8 }, (_, i) => ({
    label: `Lane ${i + 1} Volume`,
    target: { type: "lane_volume", lane: i },
  })),
  ...Array.from({ length: 8 }, (_, i) => ({
    label: `Lane ${i + 1} Filter / Color FX`,
    target: { type: "lane_filter", lane: i },
  })),
  ...Array.from({ length: 8 }, (_, i) => ({
    label: `Lane ${i + 1} Cycle Color FX Mode`,
    target: { type: "lane_color_fx_next", lane: i },
  })),
  ...Array.from({ length: 8 }, (_, i) => ({
    label: `Lane ${i + 1} Mute`,
    target: { type: "lane_mute", lane: i },
  })),
  ...Array.from({ length: 8 }, (_, i) => ({
    label: `Lane ${i + 1} Headphone Cue`,
    target: { type: "lane_cue", lane: i },
  })),
  ...Array.from({ length: 8 }, (_, i) => ({
    label: `Lane ${i + 1} Stop`,
    target: { type: "lane_stop", lane: i },
  })),
  { label: "FX A On / Off Toggle", target: { type: "fx_unit_toggle", unit: 0 } },
  { label: "FX A Dry / Wet", target: { type: "fx_unit_wet", unit: 0 } },
  { label: "FX A Parameter (Fbk/Decay/Gate)", target: { type: "fx_unit_param", unit: 0 } },
  { label: "FX A Cycle Effect", target: { type: "fx_unit_kind_next", unit: 0 } },
  { label: "FX A Beat Division Prev", target: { type: "fx_unit_beat_div_prev", unit: 0 } },
  { label: "FX A Beat Division Next", target: { type: "fx_unit_beat_div_next", unit: 0 } },
  { label: "FX B On / Off Toggle", target: { type: "fx_unit_toggle", unit: 1 } },
  { label: "FX B Dry / Wet", target: { type: "fx_unit_wet", unit: 1 } },
  { label: "FX B Parameter (Fbk/Decay/Gate)", target: { type: "fx_unit_param", unit: 1 } },
  { label: "FX B Cycle Effect", target: { type: "fx_unit_kind_next", unit: 1 } },
  { label: "FX B Beat Division Prev", target: { type: "fx_unit_beat_div_prev", unit: 1 } },
  { label: "FX B Beat Division Next", target: { type: "fx_unit_beat_div_next", unit: 1 } },
  { label: "FX C On / Off Toggle", target: { type: "fx_unit_toggle", unit: 2 } },
  { label: "FX C Dry / Wet", target: { type: "fx_unit_wet", unit: 2 } },
  { label: "FX C Parameter (Fbk/Decay/Gate)", target: { type: "fx_unit_param", unit: 2 } },
  { label: "Master Clock Tempo", target: { type: "master_tempo" } },
  { label: "Master Clock Play / Pause", target: { type: "play_pause" } },
  { label: "Stop All Lanes", target: { type: "stop_all" } },
  { label: "Cycle Global Quantize", target: { type: "quantize_next" } },
  { label: "Headphone Cue/Master Mix", target: { type: "cue_mix" } },
  { label: "Recorder Start / Stop", target: { type: "record_toggle" } },
  ...Array.from({ length: 8 }, (_, i) => ({
    label: `Global Scene ${i + 1} Trigger`,
    target: { type: "trigger_scene", scene_index: i },
  })),
  ...Array.from({ length: 8 }, (_, i) => ({
    label: `Capture Global Scene ${i + 1}`,
    target: { type: "capture_scene", scene_index: i },
  })),
];

const DEFAULT_DEVICE_VALUE = "__default__";
const DISCONNECTED_MIDI_VALUE = "__none__";
const CUSTOM_MODEL_VALUE = "__custom__";

const OPENROUTER_AUDIO_MODELS: { id: string; label: string; meta: string }[] = [
  { id: "google/gemini-2.5-flash", label: "Gemini 2.5 Flash", meta: "Recommended · ~$0.01/track" },
  { id: "google/gemini-2.5-pro", label: "Gemini 2.5 Pro", meta: "High accuracy · ~$0.03/track" },
  { id: "google/gemini-3-flash-preview", label: "Gemini 3 Flash Preview", meta: "Fast · ~$0.015/track" },
  { id: "google/gemini-3.1-pro-preview", label: "Gemini 3.1 Pro Preview", meta: "Highest accuracy · ~$0.05/track" },
  { id: "openai/gpt-audio-mini", label: "OpenAI GPT-Audio Mini", meta: "~$0.03/track" },
  { id: "openai/gpt-audio", label: "OpenAI GPT-Audio", meta: "~$0.09/track" },
];

const LALALAI_SPLITTERS: { id: LalalAiSplitter; label: string; detail: string }[] = [
  { id: "andromeda", label: "Andromeda v6", detail: "Recommended · 3-pass cascade" },
  { id: "perseus", label: "Perseus v5", detail: "Fast 1-pass multistem" },
  { id: "orion", label: "Orion v4", detail: "Vintage / noisy tracks" },
  { id: "phoenix", label: "Phoenix v3", detail: "Classic multistem" },
];

const LALALAI_EXTRACTION_LEVELS: { id: LalalAiExtractionLevel; label: string }[] = [
  { id: "deep_extraction", label: "Deep Extraction (Richer detail)" },
  { id: "clear_cut", label: "Clear Cut (Minimal bleed)" },
];

interface F1MappingRow {
  control: string;
  entries: {
    label?: string;
    action: string;
    shift?: string;
  }[];
}

interface F1MappingGroup {
  title: string;
  items: F1MappingRow[];
}

const F1_MAPPING_GROUPS: F1MappingGroup[] = [
  {
    title: "Pads & Navigation",
    items: [
      {
        control: "4×4 RGB Pads",
        entries: [
          { label: "Loops", action: "Queue / stop", shift: "Start directly" },
          { label: "One-Shots", action: "Trigger / restart", shift: "Stop" },
        ],
      },
      {
        control: "Browse",
        entries: [
          {
            action: "Toggle Browse Mode (pick slots, songs & samples with knob)",
            shift: "Switch 4-lane block (Lanes 1–4 ↔ 9–12 or 5–8 ↔ 13–16)",
          },
        ],
      },
      {
        control: "Browse Encoder",
        entries: [
          { label: "Normal", action: "Switch Page 1 (Slots 1–4) / Page 2 (Slots 5–8)" },
          { label: "Browse", action: "Scroll this F1's 4-lane slots → songs → samples" },
        ],
      },
      {
        control: "Browse Push",
        entries: [
          { label: "Normal", action: "Switch 4-lane block (Lanes 1–4 ↔ 9–12 or 5–8 ↔ 13–16)" },
          {
            label: "Browse",
            action: "Open Load Sample → pick song → load sample",
            shift: "Go back / exit",
          },
        ],
      },
    ],
  },
  {
    title: "Mixer & Color FX",
    items: [
      {
        control: "4 Faders",
        entries: [{ action: "Direct lane volumes for the focused 4-lane block" }],
      },
      {
        control: "4 Knobs",
        entries: [{ action: "Direct bipolar Color FX (Filter / Space / Dub / Crush / Jet)" }],
      },
      {
        control: "4 Stop Buttons",
        entries: [
          { label: "Normal", action: "Toggle lane mute", shift: "Cycle lane's Color FX" },
          {
            label: "Browse",
            action: "Toggle selected sample stems (Drums / Instrumental / Vocals / Full Mix)",
          },
        ],
      },
      {
        control: "Type",
        entries: [{ action: "Cycle Color FX across the focused 4-lane block" }],
      },
    ],
  },
  {
    title: "Beat FX & Transport",
    items: [
      {
        control: "Size",
        entries: [{ action: "Cycle FX A Beat Division", shift: "FX B Beat Division" }],
      },
      {
        control: "Reverse",
        entries: [{ action: "Toggle FX A On / Off", shift: "FX B On / Off" }],
      },
      {
        control: "Sync",
        entries: [{ action: "Toggle Master Play", shift: "Stop focused 4-lane block" }],
      },
      {
        control: "Quant",
        entries: [{ action: "Cycle global Quantize" }],
      },
      {
        control: "Capture",
        entries: [{ action: "Capture active lanes into Scene" }],
      },
    ],
  },
];

const FLX10_MAPPING_GROUPS: F1MappingGroup[] = [
  {
    title: "4-Channel Mixer (Lanes 1–4)",
    items: [
      {
        control: "CH 1–4 Faders",
        entries: [{ action: "14-bit Lane 1–4 Volume (with live Channel VU meters)" }],
      },
      {
        control: "CH 1–4 Color",
        entries: [{ action: "14-bit bipolar Color FX / Filter for Lanes 1–4" }],
      },
      {
        control: "Color FX Btns",
        entries: [
          { action: "Select Space / Dub Echo / Crush / Noise (Jet) / Filter across Lanes 1–4" },
        ],
      },
      {
        control: "CH 1–4 Cue",
        entries: [{ action: "Toggle Headphone Cue (Lane 1–4)", shift: "Toggle Lane Mute" }],
      },
      {
        control: "Phones Mix",
        entries: [{ action: "14-bit Headphone Cue / Master Mix" }],
      },
    ],
  },
  {
    title: "Transport & Beat FX",
    items: [
      {
        control: "Play / Pause",
        entries: [{ action: "Toggle Master Clock Play / Pause (Deck 1 or Deck 2)" }],
      },
      {
        control: "Cue (Deck 1/2)",
        entries: [{ action: "Stop All Lanes" }],
      },
      {
        control: "Quantize",
        entries: [{ action: "Cycle global Quantize (Off → 1 Beat → 1 Bar → 4 Bars → Phrase)" }],
      },
      {
        control: "D1 Tempo",
        entries: [{ action: "14-bit Master Clock BPM (85–165 BPM, 0.1 BPM steps)" }],
      },
      {
        control: "Beat FX Strip",
        entries: [
          { label: "On / Off", action: "Toggle FX A On / Off", shift: "Toggle FX B On / Off" },
          { label: "Level / Depth", action: "14-bit FX A Dry / Wet mix" },
          { label: "Beat ◄ / ►", action: "Step FX A Beat Division shorter / longer" },
          { label: "FX & Ch Select", action: "Pick FX A effect type & route (Ch 1–4 / Master / Sampler → L1–4)" },
        ],
      },
    ],
  },
  {
    title: "Performance Pads (Vertical Lanes · Matches F1 #1 & F1 #2)",
    items: [
      {
        control: "Hot Cue Pads",
        entries: [
          {
            label: "Deck 1 (Left)",
            action: "Vertical Lanes 1–4 (Top row = Slot 1, Bottom row = Slot 2)",
            shift: "Immediate trigger / stop",
          },
          {
            label: "Deck 2 (Right)",
            action: "Vertical Lanes 5–8 (Top row = Slot 1, Bottom row = Slot 2)",
            shift: "Immediate trigger / stop",
          },
          {
            label: "Page ◄ / ►",
            action: "Switch between Slots 1–2 (Page 1) and Slots 3–4 (Page 2)",
          },
          {
            label: "Deck 3 / 4",
            action: "Switch decks to trigger Lanes 9–12 (Left) & Lanes 13–16 (Right)",
          },
        ],
      },
      {
        control: "Pad FX 1 Pads",
        entries: [
          {
            action: "Sample Bank Page 2 — Slots 5–6 (Page 1) & Slots 7–8 (Page 2) for Lanes 1–8",
            shift: "Immediate trigger / stop",
          },
        ],
      },
      {
        control: "Sampler Pads",
        entries: [
          {
            action: "Pads 1–8 trigger Global Mashup Scenes 1–8 (Deck 1 or Deck 2)",
            shift: "Capture Scene 1–8 (Deck 1)",
          },
        ],
      },
    ],
  },
];

const STEM_PROVIDERS: {
  id: StemSeparatorBackend;
  title: string;
  cost: string;
  summary: string;
  icon: React.ComponentType<{ className?: string }>;
  accent: string;
}[] = [
  {
    id: "local_mlx_fast",
    title: "Local MLX Fast",
    cost: "Free · ~3s / track",
    summary: "Apple Silicon MLX htdemucs (~49× RT). Near-instant 3-stem splits.",
    icon: Zap,
    accent: "text-emerald-400",
  },
  {
    id: "local_mlx_ft",
    title: "Local MLX High",
    cost: "Free · ~13s / track",
    summary: "Apple Silicon MLX htdemucs_ft 4-model ensemble (~12× RT).",
    icon: Gauge,
    accent: "text-sky-400",
  },
  {
    id: "local",
    title: "Local Studio",
    cost: "Free · ~1.5–3 min",
    summary: "2-stage RoFormer + optional Apollo restoration for studio acapellas.",
    icon: Cpu,
    accent: "text-amber-400",
  },
  {
    id: "lalalai",
    title: "LALAL.AI",
    cost: "~$0.48–0.64 / track",
    summary: "Cloud API v1 using Andromeda cascade or multistem splitters.",
    icon: Cloud,
    accent: "text-cyan-400",
  },
  {
    id: "musicai",
    title: "Music.ai (Moises)",
    cost: "~$0.28 / track",
    summary: "Single-pass cloud 3-stem, 4-stem, or 6-stem Moises workflows.",
    icon: Cloud,
    accent: "text-violet-400",
  },
];

function SettingRow({
  label,
  description,
  badge,
  children,
  align = "center",
}: {
  label: string;
  description?: string;
  badge?: React.ReactNode;
  children: React.ReactNode;
  align?: "center" | "start";
}) {
  return (
    <div
      className={cn(
        "flex flex-col justify-between gap-2.5 py-3 first:pt-0 last:pb-0 sm:flex-row sm:gap-4",
        align === "center" ? "sm:items-center" : "sm:items-start"
      )}
    >
      <div className="flex min-w-0 flex-col gap-0.5">
        <div className="flex flex-wrap items-center gap-2">
          <span className="text-xs font-medium text-foreground">{label}</span>
          {badge}
        </div>
        {description && (
          <span className="text-[11px] leading-relaxed text-muted-foreground">{description}</span>
        )}
      </div>
      <div className="shrink-0 sm:w-72">{children}</div>
    </div>
  );
}

function TestResultBanner({
  ok,
  message,
  tone,
}: {
  ok: boolean;
  message: string;
  tone?: "success" | "warn" | "error";
}) {
  const resolvedTone = tone ?? (ok ? "success" : "error");
  return (
    <div
      className={cn(
        "flex items-start gap-2 rounded-lg border px-3 py-2 text-xs leading-relaxed",
        resolvedTone === "success" && "border-emerald-500/40 bg-emerald-500/10 text-emerald-200",
        resolvedTone === "warn" && "border-amber-500/40 bg-amber-500/10 text-amber-200",
        resolvedTone === "error" && "border-destructive/50 bg-destructive/10 text-red-200"
      )}
    >
      {resolvedTone === "success" ? (
        <CheckCircle2 className="mt-0.5 size-3.5 shrink-0 text-emerald-400" />
      ) : resolvedTone === "warn" ? (
        <AlertTriangle className="mt-0.5 size-3.5 shrink-0 text-amber-400" />
      ) : (
        <XCircle className="mt-0.5 size-3.5 shrink-0 text-destructive" />
      )}
      <span>{message}</span>
    </div>
  );
}

export const HardwareSettingsView: React.FC<HardwareSettingsViewProps> = React.memo(
  ({
    audioRunning,
    activeDevice,
    recording,
    recordingFormat,
    onChangeRecordingFormat,
    hardware,
    runtimeStatus,
    onStartRuntimeInstall,
    onCancelRuntimeInstall,
    section,
    onChangeSection,
    onHardwareChanged,
    onNotify,
  }) => {
    const [internalSection, setInternalSection] = useState<SettingsSection>(section ?? "audio");
    const activeSection = section ?? internalSection;
    const setActiveSection = (next: SettingsSection) => {
      setInternalSection(next);
      onChangeSection?.(next);
    };

    const [devices, setDevices] = useState<AudioDeviceInfo[]>([]);
    const [routing, setRouting] = useState<AudioRoutingConfig | null>(null);
    const [selectedLearnIdx, setSelectedLearnIdx] = useState(0);
    const [showF1Reference, setShowF1Reference] = useState(false);
    const [showFlx10Reference, setShowFlx10Reference] = useState(true);

    const [aiSettings, setAiSettings] = useState<AiSelectorSettingsDto | null>(null);
    const [savedAiSettings, setSavedAiSettings] = useState<AiSelectorSettingsDto | null>(null);
    const [showApiKey, setShowApiKey] = useState(false);
    const [savingAi, setSavingAi] = useState(false);
    const [testingAi, setTestingAi] = useState(false);
    const [aiTestResult, setAiTestResult] = useState<OpenRouterTestResultDto | null>(null);

    const [stemSettings, setStemSettings] = useState<StemSeparatorSettingsDto | null>(null);
    const [savedStemSettings, setSavedStemSettings] = useState<StemSeparatorSettingsDto | null>(
      null
    );
    const [showLalalKey, setShowLalalKey] = useState(false);
    const [showMusicAiKey, setShowMusicAiKey] = useState(false);
    const [savingStems, setSavingStems] = useState(false);
    const [testingLalal, setTestingLalal] = useState(false);
    const [lalalTestResult, setLalalTestResult] = useState<LalalAiTestResultDto | null>(null);
    const [testingMusicAi, setTestingMusicAi] = useState(false);
    const [musicAiTestResult, setMusicAiTestResult] = useState<MusicAiTestResultDto | null>(null);

    const [cloudSettings, setCloudSettings] = useState<CloudStorageSettingsDto | null>(null);
    const [savedCloudSettings, setSavedCloudSettings] = useState<CloudStorageSettingsDto | null>(
      null
    );
    const [showBlobToken, setShowBlobToken] = useState(false);
    const [savingCloud, setSavingCloud] = useState(false);
    const [testingCloud, setTestingCloud] = useState(false);
    const [cloudTestResult, setCloudTestResult] = useState<CloudStorageTestResultDto | null>(null);

    const loadSettings = async () => {
      try {
        const [devs, r, ai, st, cloud] = await Promise.all([
          api.listAudioDevices(),
          api.getAudioRouting(),
          api.getAiSelectorSettings(),
          api.getStemSeparatorSettings(),
          api.getCloudStorageSettings(),
        ]);
        setDevices(devs);
        setRouting(r);
        setAiSettings(ai);
        setSavedAiSettings(ai);
        setStemSettings(st);
        setSavedStemSettings(st);
        setCloudSettings(cloud);
        setSavedCloudSettings(cloud);
      } catch (e) {
        console.error(e);
      }
    };

    useEffect(() => {
      loadSettings();
    }, []);

    // Keep device list & sample rate in sync when macOS switches output devices or headphones connect
    useEffect(() => {
      let cancelled = false;
      Promise.all([api.listAudioDevices(), api.getAudioRouting()])
        .then(([devs, r]) => {
          if (cancelled) return;
          setDevices(devs);
          setRouting(r);
        })
        .catch(() => {});
      return () => {
        cancelled = true;
      };
    }, [activeDevice, audioRunning]);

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
        setSavedAiSettings(saved);
        if (!quiet) {
          onNotify(`Saved AI sample selection settings (${saved.model})`);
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

    const saveStemSettings = async (next: StemSeparatorSettingsDto, quiet = false) => {
      setStemSettings(next);
      setSavingStems(true);
      try {
        const saved = await api.setStemSeparatorSettings({
          backend: next.backend,
          local_apollo_restore: next.local_apollo_restore,
          instant_deck_split: next.instant_deck_split,
          instant_deck_fast_mlx: next.instant_deck_fast_mlx,
          lalalai_api_key: next.lalalai_api_key,
          lalalai_splitter: next.lalalai_splitter,
          lalalai_extraction_level: next.lalalai_extraction_level,
          lalalai_dereverb: next.lalalai_dereverb,
          musicai_api_key: next.musicai_api_key,
          musicai_workflow: next.musicai_workflow,
        });
        setStemSettings(saved);
        setSavedStemSettings(saved);
        window.dispatchEvent(new CustomEvent("mashedup:stem-settings-changed", { detail: saved }));
        if (!quiet) {
          const backendLabel =
            saved.backend === "local_mlx_fast"
              ? "Local MLX Fast (htdemucs · ~3s)"
              : saved.backend === "local_mlx_ft"
                ? "Local MLX High (htdemucs_ft · ~13s)"
                : saved.backend === "lalalai"
                  ? `LALAL.AI (${saved.lalalai_splitter})`
                  : saved.backend === "musicai"
                    ? `Music.ai${saved.musicai_workflow ? ` (${saved.musicai_workflow})` : ""}`
                    : "Local Studio (RoFormer)";
          onNotify(`Saved stem separation settings: ${backendLabel}`);
        }
      } catch (e) {
        onNotify(`Failed to save stem separation settings: ${String(e)}`);
      } finally {
        setSavingStems(false);
      }
    };

    const handleTestLalalAi = async () => {
      if (!stemSettings) return;
      setTestingLalal(true);
      setLalalTestResult(null);
      try {
        const res = await api.testLalalAiConnection(stemSettings.lalalai_api_key);
        setLalalTestResult(res);
        onNotify(res.message);
      } catch (e) {
        const msg = String(e);
        setLalalTestResult({
          ok: false,
          minutes_left: null,
          estimated_tracks_3min: null,
          message: msg,
        });
        onNotify(`LALAL.AI test failed: ${msg}`);
      } finally {
        setTestingLalal(false);
      }
    };

    const handleTestMusicAi = async () => {
      if (!stemSettings) return;
      setTestingMusicAi(true);
      setMusicAiTestResult(null);
      try {
        const res = await api.testMusicAiConnection(
          stemSettings.musicai_api_key,
          stemSettings.musicai_workflow
        );
        setMusicAiTestResult(res);
        onNotify(res.message);
      } catch (e) {
        const msg = String(e);
        setMusicAiTestResult({
          ok: false,
          application_name: null,
          workflow: stemSettings.musicai_workflow,
          workflow_found: false,
          available_workflows: [],
          message: msg,
        });
        onNotify(`Music.ai test failed: ${msg}`);
      } finally {
        setTestingMusicAi(false);
      }
    };

    const applyRouting = async (next: AudioRoutingConfig) => {
      setRouting(next);
      try {
        await api.setAudioRouting(next);
        const [devs, effective] = await Promise.all([
          api.listAudioDevices(),
          api.getAudioRouting(),
        ]);
        setDevices(devs);
        setRouting(effective);
        onNotify(
          effective.device_name
            ? `Audio output switched to ${effective.device_name}`
            : "Audio output set to System Default (follows macOS Sound Output)"
        );
      } catch (e) {
        const current = await api.getAudioRouting().catch(() => null);
        if (current) setRouting(current);
        onNotify(`Audio routing error: ${String(e)}`);
      }
    };

    const isPresetModel = aiSettings
      ? OPENROUTER_AUDIO_MODELS.some((m) => m.id === aiSettings.model)
      : true;
    const aiConfigured = Boolean(
      aiSettings && (aiSettings.api_key.trim().length > 0 || aiSettings.env_key_present)
    );
    const lalalConfigured = Boolean(
      stemSettings &&
        (stemSettings.lalalai_api_key.trim().length > 0 || stemSettings.env_key_present)
    );
    const musicAiConfigured = Boolean(
      stemSettings &&
        (stemSettings.musicai_api_key.trim().length > 0 || stemSettings.musicai_env_key_present)
    );
    const lalalUsesCascade =
      stemSettings?.lalalai_splitter === "andromeda" || stemSettings?.lalalai_splitter === "auto";

    const saveCloudSettings = async (next: CloudStorageSettingsDto) => {
      setCloudSettings(next);
      setSavingCloud(true);
      setCloudTestResult(null);
      try {
        const saved = await api.setCloudStorageSettings(next.vercel_blob_token, next.hub_url);
        setCloudSettings(saved);
        setSavedCloudSettings(saved);
        onNotify(
          saved.configured
            ? "Cloud storage settings saved."
            : "Cloud storage cleared (offline .mupack / .muset export still available)."
        );
      } catch (e) {
        onNotify(`Failed saving cloud storage settings: ${String(e)}`);
      } finally {
        setSavingCloud(false);
      }
    };

    const handleTestCloud = async () => {
      if (!cloudSettings) return;
      setTestingCloud(true);
      setCloudTestResult(null);
      try {
        const res = await api.testVercelBlobConnection(cloudSettings.vercel_blob_token);
        setCloudTestResult(res);
        onNotify(res.message);
      } catch (e) {
        const msg = String(e);
        setCloudTestResult({ ok: false, message: msg });
        onNotify(`Vercel Blob test failed: ${msg}`);
      } finally {
        setTestingCloud(false);
      }
    };

    const cloudConfigured = Boolean(cloudSettings?.configured);
    const cloudDirty = useMemo(() => {
      if (!cloudSettings || !savedCloudSettings) return false;
      return (
        cloudSettings.vercel_blob_token !== savedCloudSettings.vercel_blob_token ||
        cloudSettings.hub_url !== savedCloudSettings.hub_url
      );
    }, [cloudSettings, savedCloudSettings]);

    const stemDirty = useMemo(() => {
      if (!stemSettings || !savedStemSettings) return false;
      return (
        stemSettings.lalalai_api_key !== savedStemSettings.lalalai_api_key ||
        stemSettings.musicai_api_key !== savedStemSettings.musicai_api_key ||
        stemSettings.musicai_workflow !== savedStemSettings.musicai_workflow
      );
    }, [stemSettings, savedStemSettings]);

    const aiDirty = useMemo(() => {
      if (!aiSettings || !savedAiSettings) return false;
      return (
        aiSettings.api_key !== savedAiSettings.api_key ||
        aiSettings.model !== savedAiSettings.model
      );
    }, [aiSettings, savedAiSettings]);

    const selectedDevice =
      (routing?.device_name
        ? devices.find((d) => d.name === routing.device_name)
        : devices.find((d) => d.name === activeDevice) ?? devices.find((d) => d.is_default)) ??
      devices.find((d) => d.is_default);
    const deviceChannels = selectedDevice?.channels ?? 4;
    const maxPairs = Math.max(2, Math.floor(deviceChannels / 2));
    const pairOptions = Array.from(
      { length: maxPairs },
      (_, i) => [i * 2, i * 2 + 1] as [number, number]
    );

    const f1Count = hardware?.f1_units.length ?? 0;
    const midiConnected = Boolean(hardware?.connected_midi_port);
    const midiBindings = hardware?.midi_bindings ?? [];

    const navItems: {
      id: SettingsSection;
      label: string;
      status: string;
      dot: "ok" | "warn" | "muted";
      icon: React.ComponentType<{ className?: string }>;
    }[] = [
      {
        id: "audio",
        label: "Audio & Recording",
        status: audioRunning ? activeDevice ?? "Running" : "Standby",
        dot: audioRunning ? "ok" : "warn",
        icon: AudioWaveform,
      },
      {
        id: "stems",
        label: "Stem Separation",
        status:
          stemSettings?.backend === "local_mlx_fast"
            ? "Local MLX Fast (~3s)"
            : stemSettings?.backend === "local_mlx_ft"
              ? "Local MLX High (~13s)"
              : stemSettings?.backend === "lalalai"
                ? lalalConfigured
                  ? "LALAL.AI"
                  : "LALAL.AI · Needs key"
                : stemSettings?.backend === "musicai"
                  ? musicAiConfigured
                    ? "Music.ai"
                    : "Music.ai · Needs key"
                  : "Local Studio (RoFormer)",
        dot:
          stemSettings?.backend === "lalalai"
            ? lalalConfigured
              ? "ok"
              : "warn"
            : stemSettings?.backend === "musicai"
              ? musicAiConfigured
                ? "ok"
                : "warn"
              : "ok",
        icon: Layers,
      },
      {
        id: "ai",
        label: "AI Curation",
        status: aiSettings?.enabled
          ? aiConfigured
            ? "Active"
            : "Needs API key"
          : "Off (DSP fallback)",
        dot: aiSettings?.enabled ? (aiConfigured ? "ok" : "warn") : "muted",
        icon: Sparkles,
      },
      {
        id: "cloud",
        label: "Cloud Storage",
        status: cloudConfigured
          ? cloudSettings?.vercel_blob_token.trim() || cloudSettings?.env_token_present
            ? "Vercel Blob ready"
            : "Custom Hub URL"
          : "Offline only",
        dot: cloudConfigured ? "ok" : "muted",
        icon: Cloud,
      },
      {
        id: "controllers",
        label: "Controllers & MIDI",
        status:
          f1Count > 0 || midiConnected
            ? [f1Count > 0 ? `${f1Count}× F1` : null, midiConnected ? "MIDI" : null]
                .filter(Boolean)
                .join(" · ")
            : "None connected",
        dot: f1Count > 0 || midiConnected ? "ok" : "muted",
        icon: Gamepad2,
      },
    ];

    const currentLatencyMs = routing
      ? (((routing.buffer_size ?? 256) / (routing.sample_rate || 44100)) * 1000).toFixed(1)
      : "5.8";

    return (
      <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-hidden md:flex-row">
        {/* Left Navigation Sidebar */}
        <aside className="flex shrink-0 flex-col gap-1.5 rounded-xl border border-border bg-card/80 p-2 md:w-60">
          <div className="hidden items-center justify-between px-2.5 pt-1 pb-1.5 md:flex">
            <span className="text-[11px] font-semibold tracking-wider text-muted-foreground uppercase">
              Settings
            </span>
          </div>

          <nav
            aria-label="Settings sections"
            className="flex gap-1 overflow-x-auto md:flex-col md:overflow-x-visible"
          >
            {navItems.map((item) => {
              const Icon = item.icon;
              const isActive = activeSection === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  onClick={() => setActiveSection(item.id)}
                  className={cn(
                    "group flex shrink-0 items-center gap-2.5 rounded-lg border px-2.5 py-2 text-left transition-colors md:w-full",
                    isActive
                      ? "border-primary/40 bg-primary/10 text-foreground"
                      : "border-transparent text-muted-foreground hover:bg-muted/50 hover:text-foreground"
                  )}
                >
                  <Icon
                    className={cn(
                      "size-4 shrink-0 transition-colors",
                      isActive ? "text-primary" : "text-muted-foreground group-hover:text-foreground"
                    )}
                  />
                  <div className="flex min-w-0 flex-1 flex-col">
                    <span className="truncate text-xs font-medium">{item.label}</span>
                    <span className="hidden items-center gap-1.5 truncate text-[11px] text-muted-foreground md:flex">
                      <span
                        className={cn(
                          "size-1.5 shrink-0 rounded-full",
                          item.dot === "ok" && "bg-emerald-400",
                          item.dot === "warn" && "bg-amber-400",
                          item.dot === "muted" && "bg-muted-foreground/45"
                        )}
                      />
                      <span className="truncate">{item.status}</span>
                    </span>
                  </div>
                </button>
              );
            })}
          </nav>
        </aside>

        {/* Main Content Area */}
        <div className="min-h-0 flex-1 overflow-y-auto pr-0.5">
          <div className="mx-auto flex w-full max-w-3xl flex-col gap-4 pb-6">
            {/* ===================== 1. AUDIO OUTPUT ===================== */}
            {activeSection === "audio" && (
              <>
                <div className="flex flex-wrap items-start justify-between gap-3 px-0.5 pt-1">
                  <div>
                    <h2 className="text-base font-semibold tracking-tight text-foreground">
                      Audio Output &amp; Recording
                    </h2>
                    <p className="mt-0.5 text-xs text-muted-foreground">
                      Select your CoreAudio interface, map master and headphone channels, tune
                      buffer latency, and configure live set recording.
                    </p>
                  </div>
                  <Button size="sm" variant="outline" onClick={loadSettings} className="gap-1.5">
                    <RefreshCw className="size-3.5" />
                    Refresh Devices
                  </Button>
                </div>

                {/* Live Audio Engine Status */}
                <div className="audio-screen flex flex-wrap items-center justify-between gap-3 rounded-xl border border-border/80 px-4 py-3">
                  <div className="flex items-center gap-2.5">
                    <Led
                      label="CoreAudio stream"
                      on={audioRunning}
                      className={audioRunning ? "text-emerald-400" : "text-amber-400"}
                    />
                    <div className="flex flex-col">
                      <span className="text-xs font-semibold text-foreground">
                        {audioRunning ? activeDevice ?? "Audio Engine Running" : "Audio Standby"}
                      </span>
                      <span className="text-[11px] text-muted-foreground">
                        {audioRunning ? "CoreAudio stream active" : "Waiting for audio output"}
                      </span>
                    </div>
                  </div>
                  {routing && (
                    <div className="flex items-center gap-2 font-mono text-[11px] text-muted-foreground">
                      <Badge variant="outline" className="h-5 font-mono text-[10px]">
                        {Math.round((routing.sample_rate || 44100) / 100) / 10} kHz
                      </Badge>
                      <Badge variant="outline" className="h-5 font-mono text-[10px]">
                        {routing.buffer_size ?? 256} smp · ~{currentLatencyMs} ms
                      </Badge>
                    </div>
                  )}
                </div>

                {routing && (
                  <>
                    {/* Interface & Latency */}
                    <Card className="border border-border">
                      <CardHeader className="border-b border-border/70 pb-3">
                        <CardTitle className="text-sm font-semibold">
                          Interface &amp; Performance
                        </CardTitle>
                        <CardDescription className="text-xs">
                          Choose the hardware output device and CoreAudio buffer size.
                        </CardDescription>
                      </CardHeader>
                      <CardContent className="divide-y divide-border/60">
                        <SettingRow
                          label="Audio Interface"
                          description={
                            routing.device_name === null
                              ? activeDevice
                                ? `Follows macOS Sound Output automatically · Active: ${activeDevice} (${selectedDevice?.channels ?? 2} ch · ${routing.sample_rate || selectedDevice?.default_sample_rate || 48000} Hz)`
                                : "Follows macOS Sound Output automatically (Speakers, Headphones, AirPods)."
                              : activeDevice && activeDevice !== routing.device_name
                                ? `Waiting for ${routing.device_name} · Fallback active: ${activeDevice}`
                                : selectedDevice
                                  ? `Pinned to ${selectedDevice.name} · ${selectedDevice.channels} output channels · ${selectedDevice.default_sample_rate} Hz`
                                  : "CoreAudio output device"
                          }
                        >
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
                            <SelectTrigger size="sm" className="h-8 w-full bg-background/80 text-xs">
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
                        </SettingRow>

                        <SettingRow
                          label="Buffer Size"
                          description="Lower reduces latency; raise if you hear clicks or dropouts."
                        >
                          <Select
                            value={String(routing.buffer_size ?? 256)}
                            onValueChange={(val) => {
                              if (!val) return;
                              applyRouting({ ...routing, buffer_size: parseInt(val, 10) });
                            }}
                          >
                            <SelectTrigger
                              size="sm"
                              className="h-8 w-full bg-background/80 font-mono text-xs"
                            >
                              <SelectValue>
                                {routing.buffer_size ?? 256} samples (~{currentLatencyMs} ms)
                              </SelectValue>
                            </SelectTrigger>
                            <SelectContent align="end">
                              {[128, 256, 512, 1024].map((bs) => (
                                <SelectItem key={bs} value={String(bs)} className="font-mono text-xs">
                                  {bs} samples (~
                                  {((bs / (routing.sample_rate || 44100)) * 1000).toFixed(1)} ms)
                                </SelectItem>
                              ))}
                            </SelectContent>
                          </Select>
                        </SettingRow>
                      </CardContent>
                    </Card>

                    {/* Output Channels & Headphone Monitoring */}
                    <Card className="border border-border">
                      <CardHeader className="border-b border-border/70 pb-3">
                        <CardTitle className="flex items-center gap-2 text-sm font-semibold">
                          <Headphones className="size-4 text-sky-400" />
                          Channels &amp; Headphone Cue
                        </CardTitle>
                        <CardDescription className="text-xs">
                          Route main speakers and pre-fader headphone cue to separate stereo pairs.
                        </CardDescription>
                      </CardHeader>
                      <CardContent className="divide-y divide-border/60">
                        <SettingRow
                          label="Master Output"
                          description="Stereo channel pair sent to your main speakers."
                        >
                          <Select
                            value={`${routing.master_channels[0]}-${routing.master_channels[1]}`}
                            onValueChange={(val) => {
                              if (!val) return;
                              const [a, b] = val.split("-").map(Number);
                              applyRouting({ ...routing, master_channels: [a, b] });
                            }}
                          >
                            <SelectTrigger size="sm" className="h-8 w-full bg-background/80 text-xs">
                              <SelectValue>
                                Channels {routing.master_channels[0] + 1}–
                                {routing.master_channels[1] + 1}
                              </SelectValue>
                            </SelectTrigger>
                            <SelectContent align="end">
                              {pairOptions.map(([a, b]) => (
                                <SelectItem key={`${a}-${b}`} value={`${a}-${b}`} className="text-xs">
                                  Channels {a + 1}–{b + 1}
                                </SelectItem>
                              ))}
                            </SelectContent>
                          </Select>
                        </SettingRow>

                        <SettingRow
                          label="Headphone Cue Output"
                          description={
                            deviceChannels < 4
                              ? "Use a 4+ channel interface to separate cue from master."
                              : "Stereo channel pair for pre-listening decks and loops."
                          }
                        >
                          <Select
                            value={`${routing.cue_channels[0]}-${routing.cue_channels[1]}`}
                            onValueChange={(val) => {
                              if (!val) return;
                              const [a, b] = val.split("-").map(Number);
                              applyRouting({ ...routing, cue_channels: [a, b] });
                            }}
                          >
                            <SelectTrigger size="sm" className="h-8 w-full bg-background/80 text-xs">
                              <SelectValue>
                                Channels {routing.cue_channels[0] + 1}–
                                {routing.cue_channels[1] + 1}
                              </SelectValue>
                            </SelectTrigger>
                            <SelectContent align="end">
                              {pairOptions.map(([a, b]) => (
                                <SelectItem key={`${a}-${b}`} value={`${a}-${b}`} className="text-xs">
                                  Channels {a + 1}–{b + 1}
                                </SelectItem>
                              ))}
                            </SelectContent>
                          </Select>
                        </SettingRow>

                        <SettingRow
                          label="Cue / Master Blend"
                          description="Balance between cued stems and the live master mix in headphones."
                          badge={
                            <ValueDisplay
                              kind="percent"
                              size="sm"
                              value={routing.cue_mix}
                              className="text-xs text-primary"
                            />
                          }
                        >
                          <div className="flex items-center gap-2.5">
                            <span className="font-mono text-[10px] font-semibold text-muted-foreground">
                              CUE
                            </span>
                            <div className="flex-1">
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
                            <span className="font-mono text-[10px] font-semibold text-muted-foreground">
                              MST
                            </span>
                          </div>
                        </SettingRow>

                        <SettingRow
                          label="Split Cue"
                          description="Monitor Cue in the left ear and Master in the right ear (mono)."
                        >
                          <div className="flex items-center justify-end gap-2.5">
                            <span className="font-mono text-[11px] text-muted-foreground">
                              {routing.split_cue ? "Split Mono" : "Stereo Blend"}
                            </span>
                            <RockerSwitch
                              aria-label="Split Cue"
                              orientation="horizontal"
                              size="sm"
                              offLabel="ST"
                              onLabel="SP"
                              checked={routing.split_cue}
                              onCheckedChange={(checked) =>
                                applyRouting({ ...routing, split_cue: checked })
                              }
                            />
                          </div>
                        </SettingRow>
                      </CardContent>
                    </Card>

                    <Card className="border-border/80 bg-card/80">
                      <CardHeader className="border-b border-border/60 pb-3">
                        <CardTitle className="flex items-center gap-2 text-sm">
                          <Gauge className="size-4 text-primary" />
                          Master Bus Headroom &amp; Limiter
                        </CardTitle>
                        <CardDescription>
                          Prevent digital clipping and harsh distortion when stacking multiple
                          beat-synced loops, stems, and FX sends simultaneously.
                        </CardDescription>
                      </CardHeader>
                      <CardContent className="divide-y divide-border/50 px-4 py-0">
                        <SettingRow
                          label="Master Headroom"
                          description="Pre-limiter summing trim applied to Master & synced Cue buses. -6 dB leaves clean room for 2+ simultaneous beats."
                        >
                          <Select
                            value={String(Math.round(routing.master_headroom_db ?? -6))}
                            onValueChange={(val) => {
                              if (!val) return;
                              applyRouting({
                                ...routing,
                                master_headroom_db: Number(val),
                              });
                            }}
                          >
                            <SelectTrigger size="sm" className="h-8 w-full bg-background/80 text-xs">
                              <SelectValue>
                                {Math.round(routing.master_headroom_db ?? -6) === 0
                                  ? "0 dB (Off)"
                                  : Math.round(routing.master_headroom_db ?? -6) === -6
                                    ? "-6 dB (Recommended)"
                                    : `${Math.round(routing.master_headroom_db ?? -6)} dB`}
                              </SelectValue>
                            </SelectTrigger>
                            <SelectContent align="end">
                              <SelectItem value="0" className="text-xs">
                                0 dB (Off — loudest single loop)
                              </SelectItem>
                              <SelectItem value="-3" className="text-xs">
                                -3 dB (Light headroom)
                              </SelectItem>
                              <SelectItem value="-6" className="text-xs">
                                -6 dB (Recommended for multi-beat mashups)
                              </SelectItem>
                              <SelectItem value="-9" className="text-xs">
                                -9 dB (Extra headroom for 4+ layered loops)
                              </SelectItem>
                            </SelectContent>
                          </Select>
                        </SettingRow>

                        <SettingRow
                          label="Lookahead Brickwall Limiter"
                          description="Stereo-linked 3 ms zero-overshoot limiter (-0.5 dBFS ceiling) + 28 Hz subsonic filter on Master & Cue."
                        >
                          <div className="flex items-center justify-end gap-2.5">
                            <span className="font-mono text-[11px] text-muted-foreground">
                              {routing.master_limiter_enabled !== false ? "Active (-0.5 dBFS)" : "Bypassed"}
                            </span>
                            <RockerSwitch
                              aria-label="Master Lookahead Limiter"
                              orientation="horizontal"
                              size="sm"
                              offLabel="OFF"
                              onLabel="ON"
                              checked={routing.master_limiter_enabled !== false}
                              onCheckedChange={(checked) =>
                                applyRouting({ ...routing, master_limiter_enabled: checked })
                              }
                            />
                          </div>
                        </SettingRow>
                      </CardContent>
                    </Card>
                  </>
                )}

                {/* Live Set Recording */}
                <Card className="border border-border">
                  <CardHeader className="border-b border-border/70 pb-3">
                    <CardTitle className="flex items-center gap-2 text-sm font-semibold">
                      <CircleDot className="size-4 text-rose-400" />
                      Recording
                    </CardTitle>
                    <CardDescription className="text-xs">
                      Configure the audio format used when recording the master output from the
                      header REC button or a MIDI controller.
                    </CardDescription>
                  </CardHeader>
                  <CardContent className="divide-y divide-border/60">
                    <SettingRow
                      label="Recording Format"
                      description={
                        recording
                          ? "Stop the active recording before changing the output format."
                          : "WAV records uncompressed 24-bit PCM; FLAC records lossless compressed 16-bit audio."
                      }
                    >
                      <Select
                        value={recordingFormat}
                        disabled={recording}
                        onValueChange={(val) => {
                          if (val === "wav" || val === "flac") {
                            void onChangeRecordingFormat(val);
                          }
                        }}
                      >
                        <SelectTrigger
                          size="sm"
                          className="h-8 w-full bg-background/80 font-mono text-xs"
                          aria-label="Recording Format"
                        >
                          <SelectValue>
                            {recordingFormat === "flac"
                              ? "FLAC (16-bit Lossless)"
                              : "WAV (24-bit PCM)"}
                          </SelectValue>
                        </SelectTrigger>
                        <SelectContent align="end">
                          <SelectItem value="wav" className="font-mono text-xs">
                            WAV (24-bit PCM)
                          </SelectItem>
                          <SelectItem value="flac" className="font-mono text-xs">
                            FLAC (16-bit Lossless)
                          </SelectItem>
                        </SelectContent>
                      </Select>
                    </SettingRow>
                  </CardContent>
                </Card>
              </>
            )}

            {/* ===================== 2. STEM SEPARATION ===================== */}
            {activeSection === "stems" && (
              <>
                <div className="flex flex-wrap items-start justify-between gap-3 px-0.5 pt-1">
                  <div>
                    <h2 className="text-base font-semibold tracking-tight text-foreground">
                      Stem Separation
                    </h2>
                    <p className="mt-0.5 text-xs text-muted-foreground">
                      Choose how tracks are split into Drums, Instrumental, and Vocals. Re-separate
                      any track from Library or Prep Editor to compare.
                    </p>
                  </div>
                </div>

                {runtimeStatus && onStartRuntimeInstall && onCancelRuntimeInstall && (
                  <IngestRuntimeCard
                    status={runtimeStatus}
                    onStartInstall={onStartRuntimeInstall}
                    onCancelInstall={onCancelRuntimeInstall}
                  />
                )}

                {stemSettings && (
                  <>
                    {/* Provider Selection Cards */}
                    <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 lg:grid-cols-3">
                      {STEM_PROVIDERS.map((p) => {
                        const Icon = p.icon;
                        const selected = stemSettings.backend === p.id;
                        return (
                          <button
                            key={p.id}
                            type="button"
                            onClick={() => {
                              if (selected) return;
                              void saveStemSettings({ ...stemSettings, backend: p.id });
                            }}
                            className={cn(
                              "relative flex flex-col gap-2 rounded-xl border p-3.5 text-left transition-all",
                              selected
                                ? "border-primary bg-primary/8 ring-1 ring-primary/30"
                                : "border-border bg-card hover:border-border/80 hover:bg-muted/30"
                            )}
                          >
                            <div className="flex items-center justify-between gap-2">
                              <Icon className={cn("size-4 shrink-0", p.accent)} />
                              {selected && (
                                <span className="inline-flex size-4 items-center justify-center rounded-full bg-primary text-primary-foreground">
                                  <Check className="size-2.5 stroke-[3]" />
                                </span>
                              )}
                            </div>
                            <div className="flex flex-col gap-0.5">
                              <span className="text-xs font-semibold text-foreground">
                                {p.title}
                              </span>
                              <span className="font-mono text-[10px] text-muted-foreground">
                                {p.cost}
                              </span>
                            </div>
                            <p className="text-[11px] leading-relaxed text-muted-foreground">
                              {p.summary}
                            </p>
                          </button>
                        );
                      })}
                    </div>

                    {/* Active Provider Details — only shows the selected provider */}
                    {(stemSettings.backend === "local_mlx_fast" ||
                      stemSettings.backend === "local_mlx_ft") && (
                      <Card className="border border-border">
                        <CardHeader className="border-b border-border/70 pb-3">
                          <CardTitle className="flex items-center gap-2 text-sm font-semibold">
                            {stemSettings.backend === "local_mlx_fast" ? (
                              <Zap className="size-4 text-emerald-400" />
                            ) : (
                              <Gauge className="size-4 text-sky-400" />
                            )}
                            {stemSettings.backend === "local_mlx_fast"
                              ? "Local MLX Fast (demucs-mlx · htdemucs)"
                              : "Local MLX High (demucs-mlx · htdemucs_ft)"}
                          </CardTitle>
                          <CardAction>
                            <Badge
                              variant="outline"
                              className="border-emerald-500/50 bg-emerald-500/10 font-mono text-[10px] text-emerald-300"
                            >
                              {stemSettings.backend === "local_mlx_fast"
                                ? "~49× REAL-TIME · MLX"
                                : "~12× REAL-TIME · MLX"}
                            </Badge>
                          </CardAction>
                          <CardDescription className="text-xs">
                            Native Apple Silicon GPU inference via MLX. Upgrade any favorite track to
                            Studio RoFormer stems anytime from the Library menu.
                          </CardDescription>
                        </CardHeader>
                        <CardContent>
                          <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
                            <div className="rounded-lg border border-border/70 bg-background/50 p-3">
                              <div className="text-[11px] font-medium text-muted-foreground">
                                Full 3-Min Track
                              </div>
                              <div className="mt-0.5 font-mono text-xs font-semibold text-emerald-300">
                                {stemSettings.backend === "local_mlx_fast" ? "~3–4 seconds" : "~13–15 seconds"}
                              </div>
                              <div className="mt-1 text-[11px] text-muted-foreground">
                                Warm model stays resident in unified GPU RAM (~70 ms load)
                              </div>
                            </div>
                            <div className="rounded-lg border border-border/70 bg-background/50 p-3">
                              <div className="text-[11px] font-medium text-muted-foreground">
                                Model Architecture
                              </div>
                              <div className="mt-0.5 text-xs font-semibold text-foreground">
                                {stemSettings.backend === "local_mlx_fast"
                                  ? "HTDemucs Single-Pass"
                                  : "HTDemucs Fine-Tuned (4×)"}
                              </div>
                              <div className="mt-1 text-[11px] text-muted-foreground">
                                {stemSettings.backend === "local_mlx_fast"
                                  ? "Drums, Instrumental & Vocals in one pass (24-bit FLAC)"
                                  : "4-model ensemble for tighter cymbals & cleaner vocals"}
                              </div>
                            </div>
                            <div className="rounded-lg border border-border/70 bg-background/50 p-3">
                              <div className="text-[11px] font-medium text-muted-foreground">
                                Studio Upgrade Path
                              </div>
                              <div className="mt-0.5 text-xs font-semibold text-foreground">
                                1-Click RoFormer Upgrade
                              </div>
                              <div className="mt-1 text-[11px] text-muted-foreground">
                                Use Library → Upgrade to Studio Stems for pristine acapellas
                              </div>
                            </div>
                          </div>
                        </CardContent>
                      </Card>
                    )}

                    {stemSettings.backend === "local" && (
                      <Card className="border border-border">
                        <CardHeader className="border-b border-border/70 pb-3">
                          <CardTitle className="flex items-center gap-2 text-sm font-semibold">
                            <Cpu className="size-4 text-amber-400" />
                            Local Studio Pipeline (RoFormer)
                          </CardTitle>
                          <CardAction>
                            <Badge
                              variant="outline"
                              className="border-emerald-500/50 bg-emerald-500/10 font-mono text-[10px] text-emerald-300"
                            >
                              READY · OFFLINE
                            </Badge>
                          </CardAction>
                          <CardDescription className="text-xs">
                            Maximum bleed-free separation directly on Apple Silicon. No API keys required.
                          </CardDescription>
                        </CardHeader>
                        <CardContent className="flex flex-col gap-3">
                          <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
                            <div className="rounded-lg border border-border/70 bg-background/50 p-3">
                              <div className="text-[11px] font-medium text-muted-foreground">
                                Stage 1 (~40s)
                              </div>
                              <div className="mt-0.5 text-xs font-semibold text-foreground">
                                Mel-Band RoFormer
                              </div>
                              <div className="mt-1 text-[11px] text-muted-foreground">
                                Bleed-free vocal &amp; clean instrumental isolation
                              </div>
                            </div>
                            <div className="rounded-lg border border-border/70 bg-background/50 p-3">
                              <div className="text-[11px] font-medium text-muted-foreground">
                                Stage 2 (~50s)
                              </div>
                              <div className="mt-0.5 text-xs font-semibold text-foreground">
                                BS-RoFormer-SW
                              </div>
                              <div className="mt-1 text-[11px] text-muted-foreground">
                                Splits clean instrumental into Drums &amp; Instrumental
                              </div>
                            </div>
                            <div className="rounded-lg border border-border/70 bg-background/50 p-3">
                              <div className="text-[11px] font-medium text-muted-foreground">
                                Stage 1.5 ({stemSettings.local_apollo_restore ? "~115s" : "Off"})
                              </div>
                              <div className="mt-0.5 text-xs font-semibold text-foreground">
                                Apollo Restoration
                              </div>
                              <div className="mt-1 text-[11px] text-muted-foreground">
                                Reconstructs 10–20 kHz vocal air &amp; studio presence
                              </div>
                            </div>
                          </div>

                          <div className="border-t border-border/60 pt-3">
                            <SettingRow
                              label="Apollo Vocal Restoration"
                              description="Adds ~1.5–2 min per track to restore high-frequency vocal air. Turn off for ~90s 2-stage RoFormer runs."
                            >
                              <div className="flex items-center justify-end gap-2.5">
                                <span className="font-mono text-[11px] text-muted-foreground">
                                  {stemSettings.local_apollo_restore ? "Enabled" : "Skipped (2× faster)"}
                                </span>
                                <RockerSwitch
                                  aria-label="Enable Apollo Vocal Restoration"
                                  orientation="horizontal"
                                  size="sm"
                                  offLabel="OFF"
                                  onLabel="ON"
                                  checked={stemSettings.local_apollo_restore}
                                  onCheckedChange={(checked) =>
                                    void saveStemSettings(
                                      { ...stemSettings, local_apollo_restore: checked },
                                      true
                                    )
                                  }
                                />
                              </div>
                            </SettingRow>
                          </div>
                        </CardContent>
                      </Card>
                    )}

                    {stemSettings.backend === "lalalai" && (
                      <Card className="border border-border">
                        <CardHeader className="border-b border-border/70 pb-3">
                          <CardTitle className="flex flex-wrap items-center gap-2 text-sm font-semibold">
                            <Cloud className="size-4 text-cyan-400" />
                            LALAL.AI Configuration
                            {lalalTestResult?.ok && lalalTestResult.minutes_left !== null && (
                              <Badge
                                variant="outline"
                                className="border-emerald-500/50 bg-emerald-500/10 font-mono text-[10px] text-emerald-300"
                              >
                                {lalalTestResult.minutes_left.toFixed(1)} min left
                              </Badge>
                            )}
                            {!lalalConfigured && (
                              <Badge
                                variant="outline"
                                className="border-amber-500/50 bg-amber-500/10 font-mono text-[10px] text-amber-200"
                              >
                                Needs key
                              </Badge>
                            )}
                          </CardTitle>
                          <CardDescription className="text-xs">
                            Uses LALAL.AI API v1 (2× track duration balance for 3-stem cascade).
                          </CardDescription>
                          <CardAction className="flex items-center gap-1.5">
                            <Button
                              size="sm"
                              variant="outline"
                              disabled={testingLalal}
                              onClick={handleTestLalalAi}
                              className="gap-1.5"
                            >
                              {testingLalal ? (
                                <Loader2 className="size-3.5 animate-spin" />
                              ) : (
                                <Cloud className="size-3.5 text-cyan-400" />
                              )}
                              {testingLalal ? "Checking…" : "Test Key"}
                            </Button>
                            <Button
                              size="sm"
                              variant={stemDirty ? "default" : "secondary"}
                              disabled={savingStems || !stemDirty}
                              onClick={() => saveStemSettings(stemSettings)}
                              className="gap-1.5"
                            >
                              {savingStems ? (
                                <Loader2 className="size-3.5 animate-spin" />
                              ) : (
                                <Save className="size-3.5" />
                              )}
                              {stemDirty ? "Save Key" : "Saved"}
                            </Button>
                          </CardAction>
                        </CardHeader>

                        <CardContent className="flex flex-col gap-3">
                          <div className="divide-y divide-border/60">
                            <SettingRow
                              label="License Key"
                              description="Find your API key in your account at lalal.ai/profile."
                              badge={
                                stemSettings.env_key_present && !stemSettings.lalalai_api_key ? (
                                  <Badge
                                    variant="outline"
                                    className="h-4.5 border-sky-500/50 bg-sky-500/10 px-1.5 font-mono text-[10px] text-sky-300"
                                  >
                                    LALALAI_API_KEY env
                                  </Badge>
                                ) : undefined
                              }
                            >
                              <div className="flex gap-1.5">
                                <Input
                                  type={showLalalKey ? "text" : "password"}
                                  className="h-8 bg-background/80 font-mono text-xs"
                                  placeholder="Paste LALAL.AI license key…"
                                  value={stemSettings.lalalai_api_key}
                                  onChange={(e) =>
                                    setStemSettings((prev) =>
                                      prev ? { ...prev, lalalai_api_key: e.target.value } : prev
                                    )
                                  }
                                  onKeyDown={(e) => {
                                    if (e.key === "Enter" && stemDirty) {
                                      void saveStemSettings(stemSettings);
                                    }
                                  }}
                                />
                                <Button
                                  size="icon-sm"
                                  variant="outline"
                                  className="h-8 w-8 shrink-0"
                                  onClick={() => setShowLalalKey((v) => !v)}
                                  aria-label={
                                    showLalalKey ? "Hide LALAL.AI key" : "Show LALAL.AI key"
                                  }
                                >
                                  {showLalalKey ? (
                                    <EyeOff className="size-3.5" />
                                  ) : (
                                    <Eye className="size-3.5" />
                                  )}
                                </Button>
                              </div>
                            </SettingRow>

                            <SettingRow
                              label="Splitter Model"
                              description="Andromeda gives the cleanest vocals via 3-pass cascade."
                            >
                              <Select
                                value={
                                  stemSettings.lalalai_splitter === "auto"
                                    ? "andromeda"
                                    : stemSettings.lalalai_splitter
                                }
                                onValueChange={(val) => {
                                  if (!val) return;
                                  void saveStemSettings(
                                    { ...stemSettings, lalalai_splitter: val as LalalAiSplitter },
                                    true
                                  );
                                }}
                              >
                                <SelectTrigger size="sm" className="h-8 w-full bg-background/80 text-xs">
                                  <SelectValue>
                                    {LALALAI_SPLITTERS.find(
                                      (s) =>
                                        s.id ===
                                        (stemSettings.lalalai_splitter === "auto"
                                          ? "andromeda"
                                          : stemSettings.lalalai_splitter)
                                    )?.label ?? stemSettings.lalalai_splitter}
                                  </SelectValue>
                                </SelectTrigger>
                                <SelectContent align="end">
                                  {LALALAI_SPLITTERS.map((s) => (
                                    <SelectItem key={s.id} value={s.id} className="text-xs">
                                      <span className="font-medium">{s.label}</span>
                                      <span className="text-muted-foreground">· {s.detail}</span>
                                    </SelectItem>
                                  ))}
                                </SelectContent>
                              </Select>
                            </SettingRow>

                            {lalalUsesCascade ? (
                              <SettingRow
                                label="Vocal De-Reverb"
                                description="Remove room echo from isolated vocals during pass 1."
                              >
                                <div className="flex justify-end">
                                  <RockerSwitch
                                    aria-label="Enable LALAL.AI Vocal De-Reverb"
                                    orientation="horizontal"
                                    size="sm"
                                    offLabel="OFF"
                                    onLabel="ON"
                                    checked={stemSettings.lalalai_dereverb}
                                    onCheckedChange={(checked) =>
                                      void saveStemSettings(
                                        { ...stemSettings, lalalai_dereverb: checked },
                                        true
                                      )
                                    }
                                  />
                                </div>
                              </SettingRow>
                            ) : (
                              <SettingRow
                                label="Extraction Level"
                                description="Trade off richer harmonic detail vs. minimal cross-bleed."
                              >
                                <Select
                                  value={stemSettings.lalalai_extraction_level}
                                  onValueChange={(val) => {
                                    if (!val) return;
                                    void saveStemSettings(
                                      {
                                        ...stemSettings,
                                        lalalai_extraction_level: val as LalalAiExtractionLevel,
                                      },
                                      true
                                    );
                                  }}
                                >
                                  <SelectTrigger
                                    size="sm"
                                    className="h-8 w-full bg-background/80 text-xs"
                                  >
                                    <SelectValue>
                                      {LALALAI_EXTRACTION_LEVELS.find(
                                        (x) => x.id === stemSettings.lalalai_extraction_level
                                      )?.label ?? stemSettings.lalalai_extraction_level}
                                    </SelectValue>
                                  </SelectTrigger>
                                  <SelectContent align="end">
                                    {LALALAI_EXTRACTION_LEVELS.map((x) => (
                                      <SelectItem key={x.id} value={x.id} className="text-xs">
                                        {x.label}
                                      </SelectItem>
                                    ))}
                                  </SelectContent>
                                </Select>
                              </SettingRow>
                            )}
                          </div>

                          {lalalTestResult && (
                            <TestResultBanner
                              ok={lalalTestResult.ok}
                              message={lalalTestResult.message}
                            />
                          )}
                        </CardContent>
                      </Card>
                    )}

                    {stemSettings.backend === "musicai" && (
                      <Card className="border border-border">
                        <CardHeader className="border-b border-border/70 pb-3">
                          <CardTitle className="flex flex-wrap items-center gap-2 text-sm font-semibold">
                            <Cloud className="size-4 text-violet-400" />
                            Music.ai Configuration
                            {musicAiTestResult?.ok && musicAiTestResult.application_name && (
                              <Badge
                                variant="outline"
                                className="border-violet-500/50 bg-violet-500/10 font-mono text-[10px] text-violet-200"
                              >
                                {musicAiTestResult.application_name}
                              </Badge>
                            )}
                            {!musicAiConfigured && (
                              <Badge
                                variant="outline"
                                className="border-amber-500/50 bg-amber-500/10 font-mono text-[10px] text-amber-200"
                              >
                                Needs key
                              </Badge>
                            )}
                            {musicAiConfigured &&
                              musicAiTestResult?.ok &&
                              !stemSettings.musicai_workflow.trim() &&
                              musicAiTestResult.available_workflows.length === 0 && (
                                <Badge
                                  variant="outline"
                                  className="border-amber-500/50 bg-amber-500/10 font-mono text-[10px] text-amber-200"
                                >
                                  Needs workflow
                                </Badge>
                              )}
                          </CardTitle>
                          <CardDescription className="text-xs">
                            Connect your studio.music.ai account and select a 3-stem, 4-stem, or
                            6-stem workflow.
                          </CardDescription>
                          <CardAction className="flex items-center gap-1.5">
                            <Button
                              size="sm"
                              variant="outline"
                              disabled={testingMusicAi}
                              onClick={handleTestMusicAi}
                              className="gap-1.5"
                            >
                              {testingMusicAi ? (
                                <Loader2 className="size-3.5 animate-spin" />
                              ) : (
                                <Cloud className="size-3.5 text-violet-400" />
                              )}
                              {testingMusicAi ? "Checking…" : "Test & Fetch Workflows"}
                            </Button>
                            <Button
                              size="sm"
                              variant={stemDirty ? "default" : "secondary"}
                              disabled={savingStems || !stemDirty}
                              onClick={() => saveStemSettings(stemSettings)}
                              className="gap-1.5"
                            >
                              {savingStems ? (
                                <Loader2 className="size-3.5 animate-spin" />
                              ) : (
                                <Save className="size-3.5" />
                              )}
                              {stemDirty ? "Save" : "Saved"}
                            </Button>
                          </CardAction>
                        </CardHeader>

                        <CardContent className="flex flex-col gap-3">
                          <div className="divide-y divide-border/60">
                            <SettingRow
                              label="API Key"
                              description="Create or copy your API key from studio.music.ai."
                              badge={
                                stemSettings.musicai_env_key_present &&
                                !stemSettings.musicai_api_key ? (
                                  <Badge
                                    variant="outline"
                                    className="h-4.5 border-sky-500/50 bg-sky-500/10 px-1.5 font-mono text-[10px] text-sky-300"
                                  >
                                    MUSICAI_API_KEY env
                                  </Badge>
                                ) : undefined
                              }
                            >
                              <div className="flex gap-1.5">
                                <Input
                                  type={showMusicAiKey ? "text" : "password"}
                                  className="h-8 bg-background/80 font-mono text-xs"
                                  placeholder="Paste Music.ai API key…"
                                  value={stemSettings.musicai_api_key}
                                  onChange={(e) =>
                                    setStemSettings((prev) =>
                                      prev ? { ...prev, musicai_api_key: e.target.value } : prev
                                    )
                                  }
                                  onKeyDown={(e) => {
                                    if (e.key === "Enter" && stemDirty) {
                                      void saveStemSettings(stemSettings);
                                    }
                                  }}
                                />
                                <Button
                                  size="icon-sm"
                                  variant="outline"
                                  className="h-8 w-8 shrink-0"
                                  onClick={() => setShowMusicAiKey((v) => !v)}
                                  aria-label={
                                    showMusicAiKey ? "Hide Music.ai key" : "Show Music.ai key"
                                  }
                                >
                                  {showMusicAiKey ? (
                                    <EyeOff className="size-3.5" />
                                  ) : (
                                    <Eye className="size-3.5" />
                                  )}
                                </Button>
                              </div>
                            </SettingRow>

                            <SettingRow
                              label="Workflow Slug"
                              description="Requires a 3-stem (Vocals, Drums, Instrumental), 4-stem, or 6-stem workflow in studio.music.ai. Leave blank to auto-detect once created, or click Test & Fetch Workflows to pick one."
                              align="start"
                            >
                              <div className="flex flex-col gap-2">
                                <Input
                                  className="h-8 bg-background/80 font-mono text-xs"
                                  placeholder="e.g. my-3-stem-workflow (or auto-detect)"
                                  value={stemSettings.musicai_workflow}
                                  onChange={(e) =>
                                    setStemSettings((prev) =>
                                      prev ? { ...prev, musicai_workflow: e.target.value } : prev
                                    )
                                  }
                                  onKeyDown={(e) => {
                                    if (e.key === "Enter" && stemDirty) {
                                      void saveStemSettings(stemSettings);
                                    }
                                  }}
                                />
                                {musicAiTestResult?.ok &&
                                  musicAiTestResult.available_workflows.length > 0 && (
                                    <div className="flex flex-wrap gap-1.5">
                                      {musicAiTestResult.available_workflows.map((wf) => {
                                        const selected = stemSettings.musicai_workflow === wf.slug;
                                        return (
                                          <Button
                                            key={wf.slug}
                                            type="button"
                                            size="xs"
                                            variant={selected ? "default" : "outline"}
                                            className="h-6 font-mono text-[10px]"
                                            title={wf.name}
                                            onClick={() =>
                                              void saveStemSettings(
                                                { ...stemSettings, musicai_workflow: wf.slug },
                                                true
                                              )
                                            }
                                          >
                                            {wf.slug}
                                          </Button>
                                        );
                                      })}
                                    </div>
                                  )}
                                {musicAiTestResult?.ok &&
                                  musicAiTestResult.available_workflows.length === 0 && (
                                    <p className="text-[11px] leading-relaxed text-amber-200/90">
                                      No workflows found in your account yet. In{" "}
                                      <span className="font-mono">studio.music.ai</span>, open{" "}
                                      <span className="font-medium">Workflows → New Workflow</span>,
                                      add a 3-stem, 4-stem, or 6-stem separation module, save it, then click{" "}
                                      <span className="font-medium">Test &amp; Fetch Workflows</span>.
                                    </p>
                                  )}
                              </div>
                            </SettingRow>
                          </div>

                          {musicAiTestResult && (
                            <TestResultBanner
                              ok={musicAiTestResult.ok}
                              tone={
                                !musicAiTestResult.ok
                                  ? "error"
                                  : musicAiTestResult.workflow_found ||
                                      (!stemSettings.musicai_workflow.trim() &&
                                        musicAiTestResult.available_workflows.length > 0)
                                    ? "success"
                                    : "warn"
                              }
                              message={musicAiTestResult.message}
                            />
                          )}
                        </CardContent>
                      </Card>
                    )}

                    {/* Live Workflow: Prepare Mode Quick Stem Split */}
                    <Card className="border border-border">
                      <CardHeader className="border-b border-border/70 pb-3">
                        <CardTitle className="flex items-center gap-2 text-sm font-semibold">
                          <Zap className="size-4 text-emerald-400" />
                          Prepare Mode Quick Stem Split
                        </CardTitle>
                        <CardAction>
                          <Badge
                            variant="outline"
                            className={cn(
                              "font-mono text-[10px]",
                              stemSettings.instant_deck_fast_mlx
                                ? "border-emerald-500/50 bg-emerald-500/10 text-emerald-300"
                                : "border-border text-muted-foreground"
                            )}
                          >
                            {stemSettings.instant_deck_fast_mlx ? "MLX FAST" : "DEFAULT"}
                          </Badge>
                        </CardAction>
                        <CardDescription className="text-xs">
                          When you click a song in Library to open Prepare Mode, fast local MLX stem
                          separation runs automatically so you can carve samples immediately.
                        </CardDescription>
                      </CardHeader>
                      <CardContent className="divide-y divide-border/60">
                        <SettingRow
                          label="Use MLX Fast on Prepare Mode Open"
                          description="Forces demucs-mlx htdemucs (~3–5s) when opening a song in Prepare Mode, even if your Upgrade quality is set to Studio or Cloud."
                        >
                          <div className="flex items-center justify-end gap-2.5">
                            <span className="font-mono text-[11px] text-muted-foreground">
                              {stemSettings.instant_deck_fast_mlx
                                ? "MLX Fast (~4s)"
                                : "Active Backend"}
                            </span>
                            <RockerSwitch
                              aria-label="Force MLX Fast in Prepare Mode"
                              orientation="horizontal"
                              size="sm"
                              offLabel="DEF"
                              onLabel="MLX"
                              checked={stemSettings.instant_deck_fast_mlx}
                              onCheckedChange={(checked) =>
                                void saveStemSettings(
                                  { ...stemSettings, instant_deck_fast_mlx: checked },
                                  true
                                )
                              }
                            />
                          </div>
                        </SettingRow>
                      </CardContent>
                    </Card>
                  </>
                )}
              </>
            )}

            {/* ===================== 3. AI CURATION ===================== */}
            {activeSection === "ai" && (
              <>
                <div className="flex flex-wrap items-start justify-between gap-3 px-0.5 pt-1">
                  <div>
                    <div className="flex items-center gap-2">
                      <h2 className="text-base font-semibold tracking-tight text-foreground">
                        AI Sample Selection
                      </h2>
                      {aiSettings && (
                        <Badge
                          variant="outline"
                          className={cn(
                            "h-5 px-2 font-mono text-[10px]",
                            aiSettings.enabled && aiConfigured
                              ? "border-emerald-500/50 bg-emerald-500/10 text-emerald-300"
                              : aiSettings.enabled
                                ? "border-amber-500/50 bg-amber-500/10 text-amber-200"
                                : "border-border bg-secondary text-muted-foreground"
                          )}
                        >
                          {aiSettings.enabled && aiConfigured
                            ? "ACTIVE"
                            : aiSettings.enabled
                              ? "NEEDS API KEY"
                              : "OFF · DSP FALLBACK"}
                        </Badge>
                      )}
                    </div>
                    <p className="mt-0.5 text-xs text-muted-foreground">
                      Uses an audio-capable OpenRouter model to listen to tracks and pick hooks,
                      choruses, basslines, and grooves snapped to your beatgrid.
                    </p>
                  </div>
                </div>

                {aiSettings && (
                  <>
                    {/* Behavior */}
                    <Card className="border border-border">
                      <CardHeader className="border-b border-border/70 pb-3">
                        <CardTitle className="text-sm font-semibold">Behavior</CardTitle>
                        <CardDescription className="text-xs">
                          Falls back automatically to local DSP if disabled or unconfigured.
                        </CardDescription>
                      </CardHeader>
                      <CardContent className="divide-y divide-border/60">
                        <SettingRow
                          label="Use AI on Track Ingest"
                          description="Automatically curate loop picks via OpenRouter when adding new tracks."
                        >
                          <div className="flex justify-end">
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
                        </SettingRow>

                        <SettingRow
                          label="Refine Song Sections"
                          description="Update intro, verse, break, chorus, and drop markers from AI."
                        >
                          <div className="flex justify-end">
                            <RockerSwitch
                              aria-label="Refine Song Sections with AI"
                              orientation="horizontal"
                              size="sm"
                              offLabel="OFF"
                              onLabel="ON"
                              checked={aiSettings.update_sections}
                              onCheckedChange={(checked) =>
                                void saveAiSettings(
                                  { ...aiSettings, update_sections: checked },
                                  true
                                )
                              }
                            />
                          </div>
                        </SettingRow>
                      </CardContent>
                    </Card>

                    {/* OpenRouter Connection */}
                    <Card className="border border-border">
                      <CardHeader className="border-b border-border/70 pb-3">
                        <CardTitle className="flex items-center gap-2 text-sm font-semibold">
                          <Sparkles className="size-4 text-amber-400" />
                          OpenRouter Connection
                        </CardTitle>
                        <CardDescription className="text-xs">
                          Sends a compact mono MP3 with beatgrid &amp; stem activity to your chosen
                          model.
                        </CardDescription>
                        <CardAction className="flex items-center gap-1.5">
                          <Button
                            size="sm"
                            variant="outline"
                            disabled={testingAi}
                            onClick={handleTestOpenRouter}
                            className="gap-1.5"
                          >
                            {testingAi ? (
                              <Loader2 className="size-3.5 animate-spin" />
                            ) : (
                              <Sparkles className="size-3.5 text-amber-400" />
                            )}
                            {testingAi ? "Testing…" : "Test Connection"}
                          </Button>
                          <Button
                            size="sm"
                            variant={aiDirty ? "default" : "secondary"}
                            disabled={savingAi || !aiDirty}
                            onClick={() => saveAiSettings(aiSettings)}
                            className="gap-1.5"
                          >
                            {savingAi ? (
                              <Loader2 className="size-3.5 animate-spin" />
                            ) : (
                              <Save className="size-3.5" />
                            )}
                            {aiDirty ? "Save" : "Saved"}
                          </Button>
                        </CardAction>
                      </CardHeader>

                      <CardContent className="flex flex-col gap-3">
                        <div className="divide-y divide-border/60">
                          <SettingRow
                            label="OpenRouter API Key"
                            description="Stored locally on this machine."
                            badge={
                              aiSettings.env_key_present && !aiSettings.api_key ? (
                                <Badge
                                  variant="outline"
                                  className="h-4.5 border-sky-500/50 bg-sky-500/10 px-1.5 font-mono text-[10px] text-sky-300"
                                >
                                  OPENROUTER_API_KEY env
                                </Badge>
                              ) : undefined
                            }
                          >
                            <div className="flex gap-1.5">
                              <Input
                                type={showApiKey ? "text" : "password"}
                                className="h-8 bg-background/80 font-mono text-xs"
                                placeholder="sk-or-v1-…"
                                value={aiSettings.api_key}
                                onChange={(e) =>
                                  setAiSettings((prev) =>
                                    prev ? { ...prev, api_key: e.target.value } : prev
                                  )
                                }
                                onKeyDown={(e) => {
                                  if (e.key === "Enter" && aiDirty) {
                                    void saveAiSettings(aiSettings);
                                  }
                                }}
                              />
                              <Button
                                size="icon-sm"
                                variant="outline"
                                className="h-8 w-8 shrink-0"
                                onClick={() => setShowApiKey((v) => !v)}
                                aria-label={showApiKey ? "Hide API key" : "Show API key"}
                              >
                                {showApiKey ? (
                                  <EyeOff className="size-3.5" />
                                ) : (
                                  <Eye className="size-3.5" />
                                )}
                              </Button>
                            </div>
                          </SettingRow>

                          <SettingRow
                            label="Audio-Capable Model"
                            description="Gemini 2.5 Flash offers the best balance of speed and cost."
                            align="start"
                          >
                            <div className="flex flex-col gap-2">
                              <Select
                                value={isPresetModel ? aiSettings.model : CUSTOM_MODEL_VALUE}
                                onValueChange={(val) => {
                                  if (!val) return;
                                  if (val === CUSTOM_MODEL_VALUE) {
                                    if (isPresetModel) {
                                      setAiSettings((prev) =>
                                        prev ? { ...prev, model: "" } : prev
                                      );
                                    }
                                    return;
                                  }
                                  void saveAiSettings({ ...aiSettings, model: val }, true);
                                }}
                              >
                                <SelectTrigger size="sm" className="h-8 w-full bg-background/80 text-xs">
                                  <SelectValue>
                                    {OPENROUTER_AUDIO_MODELS.find((m) => m.id === aiSettings.model)
                                      ?.label ?? "Custom Model ID"}
                                  </SelectValue>
                                </SelectTrigger>
                                <SelectContent align="end">
                                  {OPENROUTER_AUDIO_MODELS.map((m) => (
                                    <SelectItem key={m.id} value={m.id} className="text-xs">
                                      <span className="font-medium">{m.label}</span>
                                      <span className="text-muted-foreground">· {m.meta}</span>
                                    </SelectItem>
                                  ))}
                                  <SelectItem value={CUSTOM_MODEL_VALUE} className="text-xs">
                                    Custom Model ID…
                                  </SelectItem>
                                </SelectContent>
                              </Select>

                              {!isPresetModel && (
                                <Input
                                  className="h-8 bg-background/80 font-mono text-xs"
                                  placeholder="e.g. google/gemini-3-flash-preview"
                                  value={aiSettings.model}
                                  onChange={(e) =>
                                    setAiSettings((prev) =>
                                      prev ? { ...prev, model: e.target.value } : prev
                                    )
                                  }
                                  onKeyDown={(e) => {
                                    if (e.key === "Enter" && aiDirty) {
                                      void saveAiSettings(aiSettings);
                                    }
                                  }}
                                />
                              )}
                            </div>
                          </SettingRow>
                        </div>

                        {aiTestResult && (
                          <TestResultBanner ok={aiTestResult.ok} message={aiTestResult.message} />
                        )}
                      </CardContent>
                    </Card>
                  </>
                )}
              </>
            )}

            {/* ===================== 4. CLOUD STORAGE (VERCEL BLOB) ===================== */}
            {activeSection === "cloud" && (
              <>
                <div className="px-0.5 pt-1">
                  <h2 className="text-base font-semibold tracking-tight text-foreground">
                    Cloud Storage (Sample Packs &amp; Sets)
                  </h2>
                  <p className="mt-0.5 text-xs text-muted-foreground">
                    Connect your own Vercel Blob store to publish, sync, and browse online Sample
                    Packs and Sample Sets. Local .mupack / .muset export &amp; import and direct
                    share links work without any key.
                  </p>
                </div>

                {cloudSettings && (
                  <Card className="border border-border">
                    <CardHeader className="border-b border-border/70 pb-3">
                      <CardTitle className="flex items-center gap-2 text-sm font-semibold">
                        <Cloud className="size-4 text-sky-400" />
                        Vercel Blob (Bring Your Own Key)
                      </CardTitle>
                      <CardDescription className="text-xs">
                        Stored locally on this Mac only — never shared with any central server.
                      </CardDescription>
                      <CardAction className="flex items-center gap-1.5">
                        <Button
                          size="sm"
                          variant="outline"
                          disabled={testingCloud}
                          onClick={() => void handleTestCloud()}
                          className="gap-1.5"
                        >
                          {testingCloud ? (
                            <Loader2 className="size-3.5 animate-spin" />
                          ) : (
                            <Cloud className="size-3.5 text-sky-400" />
                          )}
                          {testingCloud ? "Checking…" : "Test Connection"}
                        </Button>
                        <Button
                          size="sm"
                          variant={cloudDirty ? "default" : "secondary"}
                          disabled={savingCloud || !cloudDirty}
                          onClick={() => void saveCloudSettings(cloudSettings)}
                          className="gap-1.5"
                        >
                          {savingCloud ? (
                            <Loader2 className="size-3.5 animate-spin" />
                          ) : (
                            <Save className="size-3.5" />
                          )}
                          {cloudDirty ? "Save" : "Saved"}
                        </Button>
                      </CardAction>
                    </CardHeader>

                    <CardContent className="flex flex-col gap-3">
                      <div className="divide-y divide-border/60">
                        <SettingRow
                          label="Vercel Blob Token"
                          description="Create a Blob store in your Vercel Dashboard and paste its BLOB_READ_WRITE_TOKEN here."
                          badge={
                            cloudSettings.env_token_present && !cloudSettings.vercel_blob_token ? (
                              <Badge
                                variant="outline"
                                className="h-4.5 border-sky-500/50 bg-sky-500/10 px-1.5 font-mono text-[10px] text-sky-300"
                              >
                                BLOB_READ_WRITE_TOKEN env
                              </Badge>
                            ) : undefined
                          }
                        >
                          <div className="flex gap-1.5">
                            <Input
                              type={showBlobToken ? "text" : "password"}
                              className="h-8 bg-background/80 font-mono text-xs"
                              placeholder="vercel_blob_rw_…"
                              value={cloudSettings.vercel_blob_token}
                              onChange={(e) =>
                                setCloudSettings((prev) =>
                                  prev ? { ...prev, vercel_blob_token: e.target.value } : prev
                                )
                              }
                              onKeyDown={(e) => {
                                if (e.key === "Enter" && cloudDirty) {
                                  void saveCloudSettings(cloudSettings);
                                }
                              }}
                            />
                            <Button
                              size="icon-sm"
                              variant="outline"
                              onClick={() => setShowBlobToken((v) => !v)}
                              title={showBlobToken ? "Hide token" : "Reveal token"}
                              className="size-8 shrink-0"
                            >
                              {showBlobToken ? (
                                <EyeOff className="size-3.5" />
                              ) : (
                                <Eye className="size-3.5" />
                              )}
                            </Button>
                          </div>
                        </SettingRow>

                        <SettingRow
                          label="Self-Hosted Hub URL (Optional)"
                          description="Only needed if you self-host the optional packs-hub Next.js web UI. Leave blank to talk directly to your Vercel Blob store."
                        >
                          <Input
                            type="url"
                            className="h-8 bg-background/80 font-mono text-xs"
                            placeholder="https://your-packs-hub.example.com"
                            value={cloudSettings.hub_url}
                            onChange={(e) =>
                              setCloudSettings((prev) =>
                                prev ? { ...prev, hub_url: e.target.value } : prev
                              )
                            }
                            onKeyDown={(e) => {
                              if (e.key === "Enter" && cloudDirty) {
                                void saveCloudSettings(cloudSettings);
                              }
                            }}
                          />
                        </SettingRow>
                      </div>

                      {cloudTestResult && (
                        <TestResultBanner
                          ok={cloudTestResult.ok}
                          message={cloudTestResult.message}
                        />
                      )}
                    </CardContent>
                  </Card>
                )}
              </>
            )}

            {/* ===================== 5. CONTROLLERS & MIDI ===================== */}
            {activeSection === "controllers" && (
              <>
                <div className="flex flex-wrap items-start justify-between gap-3 px-0.5 pt-1">
                  <div>
                    <h2 className="text-base font-semibold tracking-tight text-foreground">
                      Controllers &amp; MIDI
                    </h2>
                    <p className="mt-0.5 text-xs text-muted-foreground">
                      Manage native USB HID Traktor Kontrol F1 units and CoreMIDI controller
                      mappings.
                    </p>
                  </div>
                  <Button
                    size="sm"
                    variant="outline"
                    onClick={async () => {
                      const st = await api.rescanHardware();
                      onHardwareChanged(st);
                      onNotify(
                        `Hardware rescan: ${st.f1_units.length} Kontrol F1 unit(s), ${st.midi_ports.length} MIDI port(s)`
                      );
                    }}
                    className="gap-1.5"
                  >
                    <RefreshCw className="size-3.5" />
                    Rescan Hardware
                  </Button>
                </div>

                {/* Traktor Kontrol F1 (USB HID) */}
                <Card className="border border-border">
                  <CardHeader className="border-b border-border/70 pb-3">
                    <CardTitle className="flex items-center gap-2 text-sm font-semibold">
                      <Gamepad2 className="size-4 text-purple-400" />
                      NI Traktor Kontrol F1
                      <Badge
                        variant="outline"
                        className={cn(
                          "h-5 font-mono text-[10px]",
                          f1Count > 0
                            ? "border-emerald-500/50 bg-emerald-500/10 text-emerald-300"
                            : "text-muted-foreground"
                        )}
                      >
                        {f1Count > 0 ? `${f1Count} Connected` : "Not Detected"}
                      </Badge>
                    </CardTitle>
                    <CardDescription className="text-xs">
                      Native USB HID support for up to 2 units (F1 #1 → Lanes 1–4 / 9–12, F1 #2 →
                      Lanes 5–8 / 13–16).
                    </CardDescription>
                    {f1Count > 0 && (
                      <CardAction>
                        <Button
                          size="sm"
                          variant="secondary"
                          onClick={async () => {
                            const st = await api.swapF1LanePairs();
                            onHardwareChanged(st);
                            onNotify("Swapped Kontrol F1 Lane 1–4 ↔ 5–8 assignment");
                          }}
                        >
                          Swap L1–4 ↔ L5–8
                        </Button>
                      </CardAction>
                    )}
                  </CardHeader>

                  <CardContent className="flex flex-col gap-3">
                    {f1Count === 0 ? (
                      <div className="rounded-lg border border-dashed border-border bg-background/50 px-3.5 py-3 text-xs leading-relaxed text-muted-foreground">
                        Plug in 1 or 2 Kontrol F1 controllers via USB and click{" "}
                        <strong className="text-foreground">Rescan Hardware</strong>. Units are
                        matched by serial number with full RGB pad feedback and 7-segment display.
                      </div>
                    ) : (
                      <div className="flex flex-col gap-2">
                        {hardware?.f1_units.map((u, idx) => {
                          const startLane =
                            (u.pair === "L1_4" ? 0 : 4) + (u.secondary_active ? 8 : 0);
                          const blockNum = Math.floor(startLane / 4) + 1;
                          return (
                            <div
                              key={u.serial}
                              className="flex items-center justify-between gap-3 rounded-lg border border-border bg-background/60 px-3 py-2.5"
                            >
                              <div className="flex flex-col gap-0.5">
                                <div className="flex items-center gap-2">
                                  <Led
                                    size="sm"
                                    label={`Kontrol F1 ${idx + 1} connected`}
                                    on={u.connected}
                                    className="text-emerald-400"
                                  />
                                  <span className="text-xs font-semibold text-foreground">
                                    Kontrol F1 #{idx + 1}
                                  </span>
                                  <span className="font-mono text-[11px] text-muted-foreground">
                                    {u.serial}
                                  </span>
                                  {u.browse_mode && (
                                    <Badge
                                      variant="outline"
                                      className="h-4 border-sky-400/50 bg-sky-500/15 px-1.5 font-mono text-[9.5px] font-bold text-sky-300"
                                    >
                                      BROWSE
                                    </Badge>
                                  )}
                                </div>
                                <div className="text-[11px] text-muted-foreground">
                                  Focused:{" "}
                                  <strong className="text-foreground">
                                    Lanes {startLane + 1}–{startLane + 4}
                                  </strong>{" "}
                                  ({u.pair === "L1_4" ? "1–4 / 9–12" : "5–8 / 13–16"}) · Slots{" "}
                                  {u.bank === 0 ? "1–4" : "5–8"}
                                </div>
                              </div>

                              <Lcd
                                size="sm"
                                label="7-SEG"
                                className="audio-screen border border-border/70 bg-transparent text-primary"
                              >
                                {blockNum}.{u.bank + 1}
                              </Lcd>
                            </div>
                          );
                        })}
                      </div>
                    )}

                    {/* Collapsible Hardware Mapping Reference */}
                    <div className="overflow-hidden rounded-lg border border-border/70 bg-background/40">
                      <button
                        type="button"
                        aria-expanded={showF1Reference}
                        onClick={() => setShowF1Reference((v) => !v)}
                        className="flex w-full items-center justify-between px-3 py-2 text-xs font-medium text-muted-foreground transition-colors hover:bg-muted/20 hover:text-foreground"
                      >
                        <span>Kontrol F1 Control Reference</span>
                        {showF1Reference ? (
                          <ChevronDown className="size-3.5" />
                        ) : (
                          <ChevronRight className="size-3.5" />
                        )}
                      </button>
                      {showF1Reference && (
                        <div className="divide-y divide-border/50 border-t border-border/60">
                          {F1_MAPPING_GROUPS.map((group) => (
                            <div key={group.title} className="px-3 py-2.5">
                              <div className="mb-1.5 text-[10px] font-semibold tracking-wider text-muted-foreground/75 uppercase">
                                {group.title}
                              </div>
                              <div className="divide-y divide-border/30">
                                {group.items.map((item) => (
                                  <div
                                    key={item.control}
                                    className="grid grid-cols-1 gap-1.5 py-1.5 first:pt-0 last:pb-0 sm:grid-cols-[8.5rem_minmax(0,1fr)] sm:items-start sm:gap-3"
                                  >
                                    <div className="flex items-center">
                                      <kbd className="inline-flex h-5 items-center rounded border border-border/80 bg-muted/50 px-1.5 font-mono text-[11px] font-medium whitespace-nowrap text-foreground">
                                        {item.control}
                                      </kbd>
                                    </div>
                                    <div className="flex flex-col gap-1">
                                      {item.entries.map((entry, entryIdx) =>
                                        entry.shift ? (
                                          <div
                                            key={entry.label ?? entryIdx}
                                            className="grid grid-cols-1 gap-1 sm:grid-cols-[minmax(0,1fr)_13.5rem] sm:items-start sm:gap-3"
                                          >
                                            <div className="text-xs leading-5 text-muted-foreground">
                                              {entry.label && (
                                                <span className="mr-1.5 font-medium text-foreground/90">
                                                  {entry.label}:
                                                </span>
                                              )}
                                              {entry.action}
                                            </div>
                                            <div className="flex items-center gap-1.5 text-[11px] leading-5 text-muted-foreground">
                                              <kbd className="inline-flex h-[18px] shrink-0 items-center rounded border border-purple-500/35 bg-purple-500/10 px-1 font-mono text-[10px] font-medium text-purple-300">
                                                Shift
                                              </kbd>
                                              <span>{entry.shift}</span>
                                            </div>
                                          </div>
                                        ) : (
                                          <div
                                            key={entry.label ?? entryIdx}
                                            className="text-xs leading-5 text-muted-foreground"
                                          >
                                            {entry.label && (
                                              <span className="mr-1.5 font-medium text-foreground/90">
                                                {entry.label}:
                                              </span>
                                            )}
                                            {entry.action}
                                          </div>
                                        )
                                      )}
                                    </div>
                                  </div>
                                ))}
                              </div>
                            </div>
                          ))}
                        </div>
                      )}
                    </div>
                  </CardContent>
                </Card>

                {/* MIDI Controller & Learn */}
                <Card className="border border-border">
                  <CardHeader className="border-b border-border/70 pb-3">
                    <CardTitle className="flex items-center gap-2 text-sm font-semibold">
                      <Sliders className="size-4 text-amber-400" />
                      MIDI Controller &amp; Learn
                      {midiConnected && (
                        <Badge
                          variant="outline"
                          className="h-5 border-emerald-500/50 bg-emerald-500/10 font-mono text-[10px] text-emerald-300"
                        >
                          Connected
                        </Badge>
                      )}
                    </CardTitle>
                    <CardDescription className="text-xs">
                      Connect a CoreMIDI controller (e.g. Pioneer DDJ-FLX10) or assign custom
                      controls.
                    </CardDescription>
                    <CardAction>
                      <Button
                        size="sm"
                        variant="outline"
                        onClick={async () => {
                          await api.resetDdjFlx10Preset();
                          const st = await api.getHardwareStatus();
                          onHardwareChanged(st);
                          onNotify(
                            "Restored Pioneer DDJ-FLX10 preset (Mixer, Color FX, Beat FX, Transport & Pads)"
                          );
                        }}
                        className="gap-1.5"
                      >
                        <RotateCcw className="size-3.5" />
                        Load DDJ-FLX10 Preset
                      </Button>
                    </CardAction>
                  </CardHeader>

                  <CardContent className="flex flex-col gap-4">
                    <div className="divide-y divide-border/60">
                      <SettingRow
                        label="MIDI Input Port"
                        description="Select your controller's CoreMIDI input port."
                      >
                        <Select
                          value={hardware?.connected_midi_port ?? DISCONNECTED_MIDI_VALUE}
                          onValueChange={async (val) => {
                            if (!val) return;
                            const port = val === DISCONNECTED_MIDI_VALUE ? "" : val;
                            try {
                              const st = port
                                ? await api.connectMidiPort(port)
                                : await api.disconnectMidi();
                              onHardwareChanged(st);
                              onNotify(port ? `Connected MIDI: ${port}` : "Disconnected MIDI");
                            } catch (err) {
                              onNotify(`MIDI connect error: ${String(err)}`);
                            }
                          }}
                        >
                          <SelectTrigger size="sm" className="h-8 w-full bg-background/80 text-xs">
                            <SelectValue>
                              {hardware?.connected_midi_port ?? "Not connected"}
                            </SelectValue>
                          </SelectTrigger>
                          <SelectContent align="end">
                            <SelectItem value={DISCONNECTED_MIDI_VALUE} className="text-xs">
                              Not connected
                            </SelectItem>
                            {(hardware?.midi_ports ?? []).map((p) => (
                              <SelectItem key={p} value={p} className="text-xs">
                                {p}
                              </SelectItem>
                            ))}
                          </SelectContent>
                        </Select>
                      </SettingRow>

                      <SettingRow
                        label="MIDI Learn"
                        description="Pick a parameter, arm learn, then move any knob, fader, or pad."
                        align="start"
                      >
                        <div className="flex flex-col gap-2">
                          <Select
                            value={String(selectedLearnIdx)}
                            onValueChange={(val) => {
                              if (val !== null) setSelectedLearnIdx(parseInt(val, 10));
                            }}
                          >
                            <SelectTrigger size="sm" className="h-8 w-full bg-background/80 text-xs">
                              <SelectValue>{LEARNABLE_TARGETS[selectedLearnIdx]?.label}</SelectValue>
                            </SelectTrigger>
                            <SelectContent align="end">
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
                              className="w-full gap-1.5 bg-destructive text-xs text-destructive-foreground"
                              onClick={async () => {
                                const st = await api.cancelMidiLearn();
                                onHardwareChanged(st);
                              }}
                            >
                              <Led size="sm" label="MIDI Learn armed" tone="destructive" blink on />
                              Listening ({hardware.learning_label}) — Cancel
                            </Button>
                          ) : (
                            <Button
                              size="sm"
                              className="w-full gap-1.5 text-xs"
                              onClick={async () => {
                                const item = LEARNABLE_TARGETS[selectedLearnIdx];
                                const st = await api.armMidiLearn(item.target, item.label);
                                onHardwareChanged(st);
                                onNotify(
                                  `MIDI Learn armed for "${item.label}" — move any control now`
                                );
                              }}
                            >
                              <Radio className="size-3.5" />
                              Arm MIDI Learn
                            </Button>
                          )}
                        </div>
                      </SettingRow>
                    </div>

                    {/* Collapsible Pioneer DDJ-FLX10 Control Reference */}
                    <div className="overflow-hidden rounded-lg border border-border/70 bg-background/40">
                      <button
                        type="button"
                        aria-expanded={showFlx10Reference}
                        onClick={() => setShowFlx10Reference((v) => !v)}
                        className="flex w-full items-center justify-between px-3 py-2 text-xs font-medium text-muted-foreground transition-colors hover:bg-muted/20 hover:text-foreground"
                      >
                        <span>Pioneer DDJ-FLX10 Control Reference</span>
                        {showFlx10Reference ? (
                          <ChevronDown className="size-3.5" />
                        ) : (
                          <ChevronRight className="size-3.5" />
                        )}
                      </button>
                      {showFlx10Reference && (
                        <div className="divide-y divide-border/50 border-t border-border/60">
                          {FLX10_MAPPING_GROUPS.map((group) => (
                            <div key={group.title} className="px-3 py-2.5">
                              <div className="mb-1.5 text-[10px] font-semibold tracking-wider text-muted-foreground/75 uppercase">
                                {group.title}
                              </div>
                              <div className="divide-y divide-border/30">
                                {group.items.map((item) => (
                                  <div
                                    key={item.control}
                                    className="grid grid-cols-1 gap-1.5 py-1.5 first:pt-0 last:pb-0 sm:grid-cols-[8.5rem_minmax(0,1fr)] sm:items-start sm:gap-3"
                                  >
                                    <div className="flex items-center">
                                      <kbd className="inline-flex h-5 items-center rounded border border-border/80 bg-muted/50 px-1.5 font-mono text-[11px] font-medium whitespace-nowrap text-foreground">
                                        {item.control}
                                      </kbd>
                                    </div>
                                    <div className="flex flex-col gap-1">
                                      {item.entries.map((entry, entryIdx) =>
                                        entry.shift ? (
                                          <div
                                            key={entry.label ?? entryIdx}
                                            className="grid grid-cols-1 gap-1 sm:grid-cols-[minmax(0,1fr)_13.5rem] sm:items-start sm:gap-3"
                                          >
                                            <div className="text-xs leading-5 text-muted-foreground">
                                              {entry.label && (
                                                <span className="mr-1.5 font-medium text-foreground/90">
                                                  {entry.label}:
                                                </span>
                                              )}
                                              {entry.action}
                                            </div>
                                            <div className="flex items-center gap-1.5 text-[11px] leading-5 text-muted-foreground">
                                              <kbd className="inline-flex h-[18px] shrink-0 items-center rounded border border-amber-500/35 bg-amber-500/10 px-1 font-mono text-[10px] font-medium text-amber-300">
                                                Shift
                                              </kbd>
                                              <span>{entry.shift}</span>
                                            </div>
                                          </div>
                                        ) : (
                                          <div
                                            key={entry.label ?? entryIdx}
                                            className="text-xs leading-5 text-muted-foreground"
                                          >
                                            {entry.label && (
                                              <span className="mr-1.5 font-medium text-foreground/90">
                                                {entry.label}:
                                              </span>
                                            )}
                                            {entry.action}
                                          </div>
                                        )
                                      )}
                                    </div>
                                  </div>
                                ))}
                              </div>
                            </div>
                          ))}
                        </div>
                      )}
                    </div>

                    {/* Active Mappings Table */}
                    <div className="flex flex-col gap-2">
                      <div className="flex items-center justify-between">
                        <span className="text-xs font-medium text-foreground">Active Mappings</span>
                        <span className="font-mono text-[11px] text-muted-foreground">
                          {midiBindings.length}{" "}
                          {midiBindings.length === 1 ? "mapping" : "mappings"}
                        </span>
                      </div>

                      {midiBindings.length === 0 ? (
                        <div className="rounded-lg border border-dashed border-border bg-background/40 px-3.5 py-5 text-center text-xs text-muted-foreground">
                          No MIDI mappings yet. Load the DDJ-FLX10 preset or arm MIDI Learn above.
                        </div>
                      ) : (
                        <div className="max-h-64 overflow-auto rounded-lg border border-border bg-background/50">
                          <Table className="text-xs">
                            <TableHeader className="sticky top-0 z-10 bg-card">
                              <TableRow>
                                <TableHead className="text-[11px] uppercase">Parameter</TableHead>
                                <TableHead className="w-14 text-[11px] uppercase">Ch</TableHead>
                                <TableHead className="w-20 text-[11px] uppercase">Type</TableHead>
                                <TableHead className="w-28 text-[11px] uppercase">
                                  CC / Note
                                </TableHead>
                                <TableHead className="w-24 text-[11px] uppercase">Mode</TableHead>
                                <TableHead className="w-10" />
                              </TableRow>
                            </TableHeader>
                            <TableBody>
                              {midiBindings.map((b) => (
                                <TableRow key={b.id}>
                                  <TableCell className="font-medium text-foreground">
                                    {b.label}
                                  </TableCell>
                                  <TableCell className="font-mono text-muted-foreground">
                                    {b.channel + 1}
                                  </TableCell>
                                  <TableCell>
                                    <Badge
                                      variant="secondary"
                                      className="h-5 px-1.5 font-mono text-[10px]"
                                    >
                                      {b.kind === "control_change" ? "CC" : "Note"}
                                    </Badge>
                                  </TableCell>
                                  <TableCell className="font-mono text-muted-foreground">
                                    0x{b.number.toString(16).toUpperCase().padStart(2, "0")} (
                                    {b.number})
                                  </TableCell>
                                  <TableCell className="font-mono text-muted-foreground">
                                    {b.mode}
                                  </TableCell>
                                  <TableCell className="text-right">
                                    <Button
                                      size="icon-xs"
                                      variant="ghost"
                                      className="text-muted-foreground hover:bg-destructive/15 hover:text-destructive"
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
                      )}
                    </div>
                  </CardContent>
                </Card>
              </>
            )}
          </div>
        </div>
      </div>
    );
  }
);
