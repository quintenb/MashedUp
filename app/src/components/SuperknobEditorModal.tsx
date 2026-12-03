import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowDown,
  ArrowUp,
  Check,
  Copy,
  Link2,
  Plus,
  Power,
  RotateCcw,
  Save,
  Search,
  SlidersHorizontal,
  Trash2,
  X,
  Zap,
} from "lucide-react";
import { api } from "@/api";
import { Fader } from "@/components/audio-ui/fader";
import { Knob } from "@/components/audio-ui/knob";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";
import {
  NUM_LANES,
  SUPERKNOB_CATEGORY_META,
  SUPERKNOB_CATEGORY_ORDER,
  SUPERKNOB_MODULE_LIST,
  SUPERKNOB_MODULE_META,
  type LaneSnapshot,
  type MacroCurve,
  type MacroPolarity,
  type SuperknobCategory,
  type SuperknobMapping,
  type SuperknobModuleKind,
  type SuperknobPreset,
  type SuperknobStage,
} from "@/types";

const MAX_STAGES = 6;
const MAX_MAPPINGS = 24;

const ACCENT_SWATCHES = [
  "#38bdf8",
  "#8b5cf6",
  "#a855f7",
  "#ec4899",
  "#ef4444",
  "#f43f5e",
  "#f97316",
  "#f59e0b",
  "#eab308",
  "#22c55e",
  "#10b981",
  "#14b8a6",
  "#06b6d4",
  "#60a5fa",
];

const CURVE_OPTIONS: { id: MacroCurve; label: string }[] = [
  { id: "linear", label: "Linear" },
  { id: "exp", label: "Exp" },
  { id: "log", label: "Log" },
  { id: "s_curve", label: "S-Curve" },
];

const POLARITY_OPTIONS: { id: MacroPolarity; label: string; short: string }[] = [
  { id: "both", label: "Both Sides (|knob|)", short: "BOTH" },
  { id: "right", label: "Right Side (+)", short: "RIGHT +" },
  { id: "left", label: "Left Side (−)", short: "LEFT −" },
  { id: "bipolar", label: "Full Bipolar (−/+)", short: "BIPOLAR" },
];

function applyCurve(t: number, curve: MacroCurve): number {
  const x = Math.max(0, Math.min(1, t));
  switch (curve) {
    case "linear":
      return x;
    case "exp":
      return x * x;
    case "log":
      return 1 - (1 - x) * (1 - x);
    case "s_curve":
      return x * x * (3 - 2 * x);
  }
}

function evaluateDraftParams(preset: SuperknobPreset, knobValue: number): number[][] {
  const out = preset.stages.map((s) => [...s.base_params]);
  const absP = Math.max(0, Math.min(1, (Math.abs(knobValue) - 0.015) / 0.985));
  const rightP = knobValue > 0.015 ? absP : 0;
  const leftP = knobValue < -0.015 ? absP : 0;

  for (const m of preset.mappings) {
    if (m.stage_idx < 0 || m.stage_idx >= out.length) continue;
    let rawT: number | null = null;
    if (m.polarity === "both" && absP > 0) rawT = absP;
    else if (m.polarity === "right" && rightP > 0) rawT = rightP;
    else if (m.polarity === "left" && leftP > 0) rawT = leftP;
    else if (m.polarity === "bipolar" && absP > 0)
      rawT = (Math.max(-1, Math.min(1, knobValue)) + 1) * 0.5;
    if (rawT !== null) {
      const shaped = applyCurve(rawT, m.curve);
      out[m.stage_idx][m.param_idx] = Math.max(0, Math.min(1, m.min + (m.max - m.min) * shaped));
    }
  }
  return out;
}

function createBlankSuperknob(): SuperknobPreset {
  const id = `sk_custom_${Date.now().toString(36)}`;
  return {
    id,
    name: "New Superknob",
    short: "NEW",
    category: "custom",
    accent: "#38bdf8",
    left_label: "DARK",
    right_label: "BRIGHT",
    description: "Custom 1-knob multi-FX chain.",
    builtin: false,
    post_fader: false,
    stages: [
      {
        kind: "filter",
        enabled: true,
        base_params: [...SUPERKNOB_MODULE_META.filter.defaultParams],
      },
      {
        kind: "reverb",
        enabled: true,
        base_params: [...SUPERKNOB_MODULE_META.reverb.defaultParams],
      },
    ],
    mappings: [
      {
        stage_idx: 0,
        param_idx: 0,
        min: 0.67,
        max: 0.67,
        curve: "linear",
        polarity: "right",
      },
      {
        stage_idx: 0,
        param_idx: 1,
        min: 0.1,
        max: 0.68,
        curve: "exp",
        polarity: "right",
      },
      {
        stage_idx: 0,
        param_idx: 3,
        min: 0,
        max: 1,
        curve: "log",
        polarity: "right",
      },
      {
        stage_idx: 1,
        param_idx: 3,
        min: 0,
        max: 0.78,
        curve: "s_curve",
        polarity: "right",
      },
    ],
  };
}

export interface SuperknobStudioTarget {
  laneIdx: number;
  presetId?: string;
}

interface SuperknobEditorModalProps {
  target: SuperknobStudioTarget | null;
  lanes: readonly LaneSnapshot[];
  superknobs: readonly SuperknobPreset[];
  onClose: () => void;
  onCatalogChange: (next: SuperknobPreset[]) => void;
  onNotify: (msg: string) => void;
}

export const SuperknobEditorModal: React.FC<SuperknobEditorModalProps> = ({
  target,
  lanes,
  superknobs,
  onClose,
  onCatalogChange,
  onNotify,
}) => {
  const [auditionLane, setAuditionLane] = useState(0);
  const [selectedId, setSelectedId] = useState<string>("");
  const [draft, setDraft] = useState<SuperknobPreset | null>(null);
  const [dirty, setDirty] = useState(false);
  const [saving, setSaving] = useState(false);
  const [query, setQuery] = useState("");
  const [catFilter, setCatFilter] = useState<"all" | SuperknobCategory>("all");
  const autoLoadKeyRef = useRef<string | null>(null);

  // Initialize when modal opens
  useEffect(() => {
    if (!target) return;
    setAuditionLane(target.laneIdx);
    const initial =
      (target.presetId ? superknobs.find((p) => p.id === target.presetId) : null) ??
      superknobs[0] ??
      createBlankSuperknob();
    setSelectedId(initial.id);
    setDraft(structuredClone(initial));
    setDirty(false);
    setQuery("");
    setCatFilter("all");
  }, [target]);

  // Close on Escape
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

  const currentLane = lanes[auditionLane];
  const laneKnobValue = currentLane?.filter ?? 0;
  const isLoadedOnAuditionLane =
    draft !== null && currentLane?.superknob_id === draft.id;

  const filteredCatalog = useMemo(() => {
    const q = query.trim().toLowerCase();
    return superknobs.filter((sk) => {
      if (catFilter !== "all") {
        const effCat = sk.builtin ? sk.category : "custom";
        if (effCat !== catFilter) return false;
      }
      if (!q) return true;
      return (
        sk.name.toLowerCase().includes(q) ||
        sk.short.toLowerCase().includes(q) ||
        sk.description.toLowerCase().includes(q) ||
        sk.left_label.toLowerCase().includes(q) ||
        sk.right_label.toLowerCase().includes(q)
      );
    });
  }, [superknobs, query, catFilter]);

  const evaluatedParams = useMemo(
    () => (draft ? evaluateDraftParams(draft, laneKnobValue) : []),
    [draft, laneKnobValue]
  );

  if (!target || !draft) return null;

  const updateDraft = (updater: (prev: SuperknobPreset) => SuperknobPreset) => {
    setDraft((prev) => {
      if (!prev) return prev;
      const next = updater(prev);
      if (currentLane?.superknob_id === next.id) {
        void api.previewSuperknobLive(next);
      }
      return next;
    });
    setDirty(true);
  };

  const handleSelectPreset = (preset: SuperknobPreset) => {
    setSelectedId(preset.id);
    setDraft(structuredClone(preset));
    setDirty(false);
  };

  const handleLoadOnLane = async (preset: SuperknobPreset) => {
    try {
      // Save unsaved new custom preset first if not yet in catalog
      const inCatalog = superknobs.some((s) => s.id === preset.id);
      if (!inCatalog) {
        const nextCat = await api.saveSuperknob(preset);
        onCatalogChange(nextCat);
        setDirty(false);
      }
      await api.setLaneSuperknob(auditionLane, preset.id);
      if (dirty && inCatalog) {
        void api.previewSuperknobLive(preset);
      }
      onNotify(`Loaded "${preset.name}" on Lane ${auditionLane + 1}`);
    } catch (err) {
      onNotify(`Failed to load Superknob: ${String(err)}`);
    }
  };

  const handleSave = async () => {
    if (!draft) return;
    setSaving(true);
    try {
      const nextCat = await api.saveSuperknob(draft);
      onCatalogChange(nextCat);
      const saved = nextCat.find((p) => p.id === draft.id);
      if (saved) {
        setDraft(structuredClone(saved));
        setSelectedId(saved.id);
      }
      setDirty(false);
      onNotify(`Saved Superknob "${draft.name}"`);
    } catch (err) {
      onNotify(`Save failed: ${String(err)}`);
    } finally {
      setSaving(false);
    }
  };

  const handleCreateNew = async () => {
    const fresh = createBlankSuperknob();
    setSelectedId(fresh.id);
    setDraft(fresh);
    setDirty(true);
    try {
      const nextCat = await api.saveSuperknob(fresh);
      onCatalogChange(nextCat);
      await api.setLaneSuperknob(auditionLane, fresh.id);
      setDirty(false);
      onNotify(`Created "${fresh.name}" and loaded on Lane ${auditionLane + 1}`);
    } catch (err) {
      onNotify(`Failed to create Superknob: ${String(err)}`);
    }
  };

  const handleDuplicate = async () => {
    const copy: SuperknobPreset = {
      ...structuredClone(draft),
      id: `sk_custom_${Date.now().toString(36)}`,
      name: `${draft.name} Copy`.slice(0, 36),
      category: "custom",
      builtin: false,
    };
    try {
      const nextCat = await api.saveSuperknob(copy);
      onCatalogChange(nextCat);
      setSelectedId(copy.id);
      setDraft(copy);
      setDirty(false);
      await api.setLaneSuperknob(auditionLane, copy.id);
      onNotify(`Duplicated as "${copy.name}"`);
    } catch (err) {
      onNotify(`Duplicate failed: ${String(err)}`);
    }
  };

  const handleDeleteOrReset = async () => {
    try {
      const wasBuiltin = draft.builtin;
      const oldName = draft.name;
      const nextCat = await api.deleteSuperknob(draft.id);
      onCatalogChange(nextCat);
      if (wasBuiltin) {
        const restored = nextCat.find((p) => p.id === draft.id);
        if (restored) {
          setDraft(structuredClone(restored));
          setDirty(false);
        }
        onNotify(`Reset "${oldName}" to factory defaults`);
      } else {
        const fallback = nextCat[0] ?? createBlankSuperknob();
        setSelectedId(fallback.id);
        setDraft(structuredClone(fallback));
        setDirty(false);
        onNotify(`Deleted "${oldName}"`);
      }
    } catch (err) {
      onNotify(`Action failed: ${String(err)}`);
    }
  };

  const handleAddStage = (kind: SuperknobModuleKind) => {
    if (draft.stages.length >= MAX_STAGES) return;
    const newStage: SuperknobStage = {
      kind,
      enabled: true,
      base_params: [...SUPERKNOB_MODULE_META[kind].defaultParams],
    };
    const stageIdx = draft.stages.length;
    const mixIdx = SUPERKNOB_MODULE_META[kind].params.findIndex(
      (p) => p.name === "Mix" || p.name === "Depth" || p.name === "OTT Punch"
    );
    updateDraft((prev) => ({
      ...prev,
      stages: [...prev.stages, newStage],
      mappings:
        mixIdx >= 0 && prev.mappings.length < MAX_MAPPINGS
          ? [
              ...prev.mappings,
              {
                stage_idx: stageIdx,
                param_idx: mixIdx,
                min: 0,
                max: 0.8,
                curve: "linear",
                polarity: "right",
              },
            ]
          : prev.mappings,
    }));
  };

  const handleRemoveStage = (idx: number) => {
    updateDraft((prev) => ({
      ...prev,
      stages: prev.stages.filter((_, i) => i !== idx),
      mappings: prev.mappings
        .filter((m) => m.stage_idx !== idx)
        .map((m) => ({
          ...m,
          stage_idx: m.stage_idx > idx ? m.stage_idx - 1 : m.stage_idx,
        })),
    }));
  };

  const handleMoveStage = (idx: number, delta: -1 | 1) => {
    const targetIdx = idx + delta;
    if (targetIdx < 0 || targetIdx >= draft.stages.length) return;
    updateDraft((prev) => {
      const stages = [...prev.stages];
      const [moved] = stages.splice(idx, 1);
      stages.splice(targetIdx, 0, moved);
      const mappings = prev.mappings.map((m) => {
        if (m.stage_idx === idx) return { ...m, stage_idx: targetIdx };
        if (m.stage_idx === targetIdx) return { ...m, stage_idx: idx };
        return m;
      });
      return { ...prev, stages, mappings };
    });
  };

  const handleAddMapping = (stageIdx = 0, paramIdx = 0) => {
    if (draft.stages.length === 0 || draft.mappings.length >= MAX_MAPPINGS) return;
    const safeStage = Math.min(stageIdx, draft.stages.length - 1);
    const paramCount = SUPERKNOB_MODULE_META[draft.stages[safeStage].kind].params.length;
    const safeParam = Math.min(paramIdx, paramCount - 1);
    const baseVal = draft.stages[safeStage].base_params[safeParam] ?? 0;
    const newMap: SuperknobMapping = {
      stage_idx: safeStage,
      param_idx: safeParam,
      min: baseVal,
      max: Math.min(1, Math.max(0.75, baseVal + 0.5)),
      curve: "linear",
      polarity: "right",
    };
    updateDraft((prev) => ({
      ...prev,
      mappings: [...prev.mappings, newMap],
    }));
  };

  const formatReadout = (v: number) => {
    if (Math.abs(v) < 0.03) return "OFF (DRY)";
    return v < 0
      ? `${draft.left_label} ${Math.round(Math.abs(v) * 100)}%`
      : `${draft.right_label} ${Math.round(v * 100)}%`;
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Superknobs Studio"
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/75 p-4 backdrop-blur-sm"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="flex h-[min(86vh,780px)] w-[min(96vw,1120px)] flex-col overflow-hidden rounded-2xl border border-white/[0.12] bg-[#0e131f] shadow-[0_24px_80px_rgba(0,0,0,0.85)]">
        {/* Header */}
        <div className="flex shrink-0 items-center justify-between border-b border-white/[0.08] bg-[#121827] px-4 py-3">
          <div className="flex items-center gap-2.5">
            <span
              className="inline-flex size-8 items-center justify-center rounded-lg border border-white/15"
              style={{
                backgroundColor: `${draft.accent}22`,
                color: draft.accent,
              }}
            >
              <Zap className="size-4" />
            </span>
            <div>
              <h2 className="text-sm font-bold tracking-tight text-foreground">
                Superknobs Studio
              </h2>
              <p className="text-[11px] text-muted-foreground">
                1-knob multi-FX chains for your lane &amp; Kontrol F1 rotary knobs · 0 = true dry bypass
              </p>
            </div>
          </div>

          <div className="flex items-center gap-2">
            {/* Audition Lane Picker */}
            <div className="flex items-center gap-1.5 rounded-lg border border-white/[0.1] bg-black/30 px-2 py-1">
              <span className="font-mono text-[10px] font-semibold text-muted-foreground uppercase">
                Audition
              </span>
              <select
                value={auditionLane}
                onChange={(e) => setAuditionLane(Number(e.target.value))}
                className="cursor-pointer bg-transparent font-mono text-xs font-bold text-foreground outline-none"
                aria-label="Audition Lane"
              >
                {Array.from({ length: NUM_LANES }, (_, i) => (
                  <option key={i} value={i} className="bg-[#121827] text-foreground">
                    Lane {i + 1}
                    {lanes[i]?.label ? ` (${lanes[i].label})` : ""}
                  </option>
                ))}
              </select>
            </div>

            <Button
              size="sm"
              variant="ghost"
              onClick={onClose}
              className="size-8 p-0 text-muted-foreground hover:text-foreground"
              aria-label="Close Superknobs Studio"
            >
              <X className="size-4" />
            </Button>
          </div>
        </div>

        {/* Body */}
        <div className="flex min-h-0 flex-1 overflow-hidden">
          {/* Left Library Rail */}
          <aside className="flex w-64 shrink-0 flex-col border-r border-white/[0.08] bg-[#0b101a]">
            <div className="space-y-2 border-b border-white/[0.07] p-2.5">
              <div className="flex items-center gap-1.5">
                <div className="relative flex-1">
                  <Search className="pointer-events-none absolute top-1/2 left-2 size-3.5 -translate-y-1/2 text-muted-foreground" />
                  <Input
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    placeholder="Filter knobs…"
                    className="h-7 bg-black/35 pl-7 text-xs"
                  />
                </div>
                <Button
                  size="sm"
                  onClick={() => void handleCreateNew()}
                  className="h-7 gap-1 px-2 text-[11px]"
                  title="Create a new custom Superknob"
                >
                  <Plus className="size-3.5" />
                  New
                </Button>
              </div>

              <div className="flex flex-wrap gap-1">
                <button
                  type="button"
                  onClick={() => setCatFilter("all")}
                  className={cn(
                    "cursor-pointer rounded px-1.5 py-0.5 font-mono text-[9.5px] font-semibold transition-colors",
                    catFilter === "all"
                      ? "bg-white/15 text-foreground"
                      : "bg-white/[0.04] text-muted-foreground hover:bg-white/[0.08]"
                  )}
                >
                  All ({superknobs.length})
                </button>
                {SUPERKNOB_CATEGORY_ORDER.map((cat) => {
                  const count = superknobs.filter(
                    (s) => (s.builtin ? s.category : "custom") === cat
                  ).length;
                  if (count === 0) return null;
                  const meta = SUPERKNOB_CATEGORY_META[cat];
                  return (
                    <button
                      key={cat}
                      type="button"
                      onClick={() => setCatFilter(cat)}
                      className={cn(
                        "cursor-pointer rounded px-1.5 py-0.5 font-mono text-[9.5px] font-semibold transition-colors",
                        catFilter === cat
                          ? "bg-white/15 text-foreground"
                          : "bg-white/[0.04] text-muted-foreground hover:bg-white/[0.08]"
                      )}
                    >
                      {meta.label.split(" ")[0]}
                    </button>
                  );
                })}
              </div>
            </div>

            <div className="flex-1 space-y-1 overflow-y-auto p-2">
              {filteredCatalog.map((sk) => {
                const isSelected = selectedId === sk.id;
                const isOnLane = currentLane?.superknob_id === sk.id;
                return (
                  <button
                    key={sk.id}
                    type="button"
                    onClick={() => handleSelectPreset(sk)}
                    className={cn(
                      "flex w-full cursor-pointer items-center gap-2 rounded-lg border px-2 py-1.5 text-left transition-colors",
                      isSelected
                        ? "border-white/20 bg-white/[0.09]"
                        : "border-transparent bg-transparent hover:bg-white/[0.04]"
                    )}
                  >
                    <span
                      className="size-2.5 shrink-0 rounded-full"
                      style={{ backgroundColor: sk.accent }}
                    />
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5">
                        <span className="truncate text-xs font-semibold text-foreground">
                          {sk.name}
                        </span>
                        {!sk.builtin && (
                          <span className="shrink-0 rounded bg-sky-500/20 px-1 py-px font-mono text-[8px] font-bold text-sky-300 uppercase">
                            USER
                          </span>
                        )}
                      </div>
                      <div className="font-mono text-[9.5px] text-muted-foreground">
                        {sk.left_label} ← 0 → {sk.right_label}
                      </div>
                    </div>
                    {isOnLane && (
                      <span
                        className="shrink-0 rounded border border-emerald-400/40 bg-emerald-500/15 px-1 py-0.5 font-mono text-[8.5px] font-bold text-emerald-300"
                        title={`Active on Lane ${auditionLane + 1}`}
                      >
                        L{auditionLane + 1}
                      </span>
                    )}
                  </button>
                );
              })}
            </div>
          </aside>

          {/* Main Editor Workspace */}
          <div className="flex min-w-0 flex-1 flex-col overflow-y-auto p-4">
            {/* Hero Superknob & Metadata Card */}
            <div
              className="flex flex-wrap items-center gap-5 rounded-xl border border-white/[0.1] bg-[#131a2b] p-4"
              style={{
                boxShadow: `inset 0 1px 0 ${draft.accent}33`,
              }}
            >
              {/* Tactile 1-Knob Audition Dial */}
              <div
                className="flex shrink-0 flex-col items-center gap-2 rounded-xl border border-white/[0.08] bg-black/30 px-4 py-3"
                style={{ "--audio-accent": draft.accent } as React.CSSProperties}
              >
                <div className="flex w-full items-center justify-between gap-3 font-mono text-[9.5px] font-bold text-muted-foreground uppercase">
                  <span>{draft.left_label}</span>
                  <span>0</span>
                  <span>{draft.right_label}</span>
                </div>
                <Knob
                  aria-label={`Audition ${draft.name}`}
                  size="lg"
                  dragMode="vertical"
                  min={-1}
                  max={1}
                  step={0.01}
                  defaultValue={0}
                  anchor={0}
                  value={laneKnobValue}
                  valueLabel="hidden"
                  onValueChange={(v) => {
                    const loadKey = `${auditionLane}:${draft.id}`;
                    if (!isLoadedOnAuditionLane && autoLoadKeyRef.current !== loadKey) {
                      autoLoadKeyRef.current = loadKey;
                      void handleLoadOnLane(draft).finally(() => {
                        if (autoLoadKeyRef.current === loadKey) {
                          autoLoadKeyRef.current = null;
                        }
                      });
                    }
                    api.setLaneFilter(auditionLane, v);
                  }}
                />
                <div
                  className="font-mono text-[11px] font-bold"
                  style={{ color: Math.abs(laneKnobValue) >= 0.03 ? draft.accent : undefined }}
                >
                  {formatReadout(laneKnobValue)}
                </div>
                <Button
                  size="sm"
                  variant={isLoadedOnAuditionLane ? "secondary" : "default"}
                  onClick={() => void handleLoadOnLane(draft)}
                  className="h-6 w-full gap-1 px-2 text-[10.5px]"
                >
                  {isLoadedOnAuditionLane ? (
                    <>
                      <Check className="size-3 text-emerald-400" />
                      Active on L{auditionLane + 1}
                    </>
                  ) : (
                    <>
                      <Zap className="size-3" />
                      Load on L{auditionLane + 1}
                    </>
                  )}
                </Button>
              </div>

              {/* Metadata Fields */}
              <div className="min-w-[260px] flex-1 space-y-2.5">
                <div className="grid grid-cols-[1fr_80px] gap-2">
                  <div>
                    <label className="mb-1 block font-mono text-[9.5px] font-semibold text-muted-foreground uppercase">
                      Name
                    </label>
                    <Input
                      value={draft.name}
                      onChange={(e) =>
                        updateDraft((p) => ({ ...p, name: e.target.value }))
                      }
                      className="h-8 bg-black/30 text-xs font-semibold"
                    />
                  </div>
                  <div>
                    <label className="mb-1 block font-mono text-[9.5px] font-semibold text-muted-foreground uppercase">
                      Short
                    </label>
                    <Input
                      value={draft.short}
                      maxLength={4}
                      onChange={(e) =>
                        updateDraft((p) => ({
                          ...p,
                          short: e.target.value.toUpperCase(),
                        }))
                      }
                      className="h-8 bg-black/30 font-mono text-xs font-bold uppercase"
                    />
                  </div>
                </div>

                <div className="grid grid-cols-2 gap-2">
                  <div>
                    <label className="mb-1 block font-mono text-[9.5px] font-semibold text-muted-foreground uppercase">
                      Left Side Label (−)
                    </label>
                    <Input
                      value={draft.left_label}
                      maxLength={8}
                      onChange={(e) =>
                        updateDraft((p) => ({
                          ...p,
                          left_label: e.target.value.toUpperCase(),
                        }))
                      }
                      className="h-7 bg-black/30 font-mono text-[11px] uppercase"
                    />
                  </div>
                  <div>
                    <label className="mb-1 block font-mono text-[9.5px] font-semibold text-muted-foreground uppercase">
                      Right Side Label (+)
                    </label>
                    <Input
                      value={draft.right_label}
                      maxLength={8}
                      onChange={(e) =>
                        updateDraft((p) => ({
                          ...p,
                          right_label: e.target.value.toUpperCase(),
                        }))
                      }
                      className="h-7 bg-black/30 font-mono text-[11px] uppercase"
                    />
                  </div>
                </div>

                <div>
                  <label className="mb-1 block font-mono text-[9.5px] font-semibold text-muted-foreground uppercase">
                    Description
                  </label>
                  <Input
                    value={draft.description}
                    onChange={(e) =>
                      updateDraft((p) => ({ ...p, description: e.target.value }))
                    }
                    placeholder="What does twisting this knob do?"
                    className="h-7 bg-black/30 text-xs"
                  />
                </div>

                <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
                  <div className="flex items-center gap-1">
                    {ACCENT_SWATCHES.map((hex) => (
                      <button
                        key={hex}
                        type="button"
                        onClick={() => updateDraft((p) => ({ ...p, accent: hex }))}
                        className={cn(
                          "size-4 cursor-pointer rounded-full border transition-transform hover:scale-110",
                          draft.accent === hex
                            ? "scale-110 border-white ring-1 ring-white/70"
                            : "border-white/15"
                        )}
                        style={{ backgroundColor: hex }}
                        aria-label={`Accent ${hex}`}
                      />
                    ))}
                  </div>

                  <div className="flex items-center gap-1.5">
                    <Button
                      size="sm"
                      variant="outline"
                      onClick={() => void handleDuplicate()}
                      className="h-7 gap-1 px-2 text-[11px]"
                    >
                      <Copy className="size-3" />
                      Duplicate
                    </Button>
                    <Button
                      size="sm"
                      variant="outline"
                      onClick={() => void handleDeleteOrReset()}
                      className="h-7 gap-1 px-2 text-[11px] text-muted-foreground hover:text-destructive"
                    >
                      {draft.builtin ? (
                        <>
                          <RotateCcw className="size-3" />
                          Reset
                        </>
                      ) : (
                        <>
                          <Trash2 className="size-3" />
                          Delete
                        </>
                      )}
                    </Button>
                    <Button
                      size="sm"
                      disabled={saving}
                      onClick={() => void handleSave()}
                      className="h-7 gap-1 px-3 text-[11px]"
                    >
                      <Save className="size-3" />
                      {dirty ? "Save Changes" : "Saved"}
                    </Button>
                  </div>
                </div>
              </div>
            </div>

            {/* Section 1: DSP Signal Chain */}
            <div className="mt-4 space-y-2.5">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <SlidersHorizontal className="size-3.5 text-sky-400" />
                  <h3 className="font-mono text-xs font-bold tracking-wide text-foreground uppercase">
                    DSP Signal Chain ({draft.stages.length}/{MAX_STAGES})
                  </h3>
                  <span className="text-[11px] text-muted-foreground">
                    Audio flows left-to-right · base values apply at rest
                  </span>
                </div>
              </div>

              <div className="grid grid-cols-1 gap-2.5 md:grid-cols-2">
                {draft.stages.map((stage, sIdx) => {
                  const modMeta = SUPERKNOB_MODULE_META[stage.kind];
                  const liveStage = evaluatedParams[sIdx] ?? stage.base_params;
                  return (
                    <div
                      key={`${sIdx}-${stage.kind}`}
                      className={cn(
                        "rounded-xl border p-3 transition-opacity",
                        stage.enabled
                          ? "border-white/[0.1] bg-[#121827]"
                          : "border-white/[0.06] bg-[#0f1420] opacity-55"
                      )}
                    >
                      <div className="mb-2.5 flex items-center justify-between gap-2">
                        <div className="flex items-center gap-2">
                          <span
                            className="inline-flex size-5 items-center justify-center rounded font-mono text-[10px] font-bold text-slate-950"
                            style={{ backgroundColor: modMeta.accent }}
                          >
                            {sIdx + 1}
                          </span>
                          <span className="text-xs font-bold text-foreground">
                            {modMeta.label}
                          </span>
                        </div>
                        <div className="flex items-center gap-1">
                          <button
                            type="button"
                            onClick={() =>
                              updateDraft((prev) => ({
                                ...prev,
                                stages: prev.stages.map((s, i) =>
                                  i === sIdx ? { ...s, enabled: !s.enabled } : s
                                ),
                              }))
                            }
                            className={cn(
                              "inline-flex size-6 cursor-pointer items-center justify-center rounded border transition-colors",
                              stage.enabled
                                ? "border-emerald-400/40 bg-emerald-500/15 text-emerald-300"
                                : "border-white/10 bg-white/5 text-muted-foreground"
                            )}
                            title={stage.enabled ? "Bypass stage" : "Enable stage"}
                          >
                            <Power className="size-3" />
                          </button>
                          <button
                            type="button"
                            disabled={sIdx === 0}
                            onClick={() => handleMoveStage(sIdx, -1)}
                            className="inline-flex size-6 cursor-pointer items-center justify-center rounded border border-white/10 bg-white/5 text-muted-foreground hover:text-foreground disabled:opacity-30"
                            title="Move earlier in chain"
                          >
                            <ArrowUp className="size-3" />
                          </button>
                          <button
                            type="button"
                            disabled={sIdx === draft.stages.length - 1}
                            onClick={() => handleMoveStage(sIdx, 1)}
                            className="inline-flex size-6 cursor-pointer items-center justify-center rounded border border-white/10 bg-white/5 text-muted-foreground hover:text-foreground disabled:opacity-30"
                            title="Move later in chain"
                          >
                            <ArrowDown className="size-3" />
                          </button>
                          <button
                            type="button"
                            onClick={() => handleRemoveStage(sIdx)}
                            className="inline-flex size-6 cursor-pointer items-center justify-center rounded border border-white/10 bg-white/5 text-muted-foreground hover:border-destructive/50 hover:text-destructive"
                            title="Remove stage"
                          >
                            <Trash2 className="size-3" />
                          </button>
                        </div>
                      </div>

                      <div className="space-y-1.5">
                        {modMeta.params.map((pm, pIdx) => {
                          const baseVal = stage.base_params[pIdx] ?? 0;
                          const liveVal = liveStage[pIdx] ?? baseVal;
                          const isMapped = draft.mappings.some(
                            (m) => m.stage_idx === sIdx && m.param_idx === pIdx
                          );
                          return (
                            <div
                              key={pm.name}
                              className="grid grid-cols-[78px_1fr_64px_22px] items-center gap-2"
                            >
                              <span
                                className={cn(
                                  "truncate font-mono text-[10.5px]",
                                  isMapped
                                    ? "font-semibold text-sky-300"
                                    : "text-muted-foreground"
                                )}
                              >
                                {pm.name}
                              </span>
                              <div className="px-2.5">
                                <div className="relative flex items-center">
                                  <Fader
                                    aria-label={`${modMeta.label} ${pm.name}`}
                                    orientation="horizontal"
                                    size="sm"
                                    min={0}
                                    max={1}
                                    step={0.01}
                                    largeStep={0.1}
                                    defaultValue={modMeta.defaultParams[pIdx] ?? 0}
                                    value={baseVal}
                                    valueLabel="hidden"
                                    formatValue={(v) => pm.format(v)}
                                    onValueChange={(nextV) => {
                                      updateDraft((prev) => ({
                                        ...prev,
                                        stages: prev.stages.map((s, i) => {
                                          if (i !== sIdx) return s;
                                          const bp = [...s.base_params] as [
                                            number,
                                            number,
                                            number,
                                            number,
                                            number,
                                          ];
                                          bp[pIdx] = nextV;
                                          return { ...s, base_params: bp };
                                        }),
                                      }));
                                    }}
                                  />
                                  {Math.abs(liveVal - baseVal) > 0.01 && (
                                    <>
                                      <span
                                        aria-hidden="true"
                                        className="pointer-events-none absolute top-1/2 z-0 h-1 -translate-y-1/2 rounded-full opacity-75"
                                        style={{
                                          left: `${Math.min(baseVal, liveVal) * 100}%`,
                                          width: `${Math.abs(liveVal - baseVal) * 100}%`,
                                          backgroundColor: draft.accent,
                                        }}
                                      />
                                      <span
                                        aria-hidden="true"
                                        className="pointer-events-none absolute top-1/2 z-20 size-2 -translate-x-1/2 -translate-y-1/2 rounded-full border border-white/90 shadow-[0_0_6px_currentColor]"
                                        style={{
                                          left: `${liveVal * 100}%`,
                                          backgroundColor: draft.accent,
                                          color: draft.accent,
                                        }}
                                      />
                                    </>
                                  )}
                                </div>
                              </div>
                              <span className="text-right font-mono text-[10px] text-foreground/85 tabular-nums">
                                {pm.format(Math.abs(laneKnobValue) >= 0.03 ? liveVal : baseVal)}
                              </span>
                              <button
                                type="button"
                                onClick={() => handleAddMapping(sIdx, pIdx)}
                                disabled={draft.mappings.length >= MAX_MAPPINGS}
                                title={`Map ${modMeta.label} → ${pm.name} to the Superknob`}
                                className={cn(
                                  "inline-flex size-5 cursor-pointer items-center justify-center rounded border transition-colors disabled:opacity-30",
                                  isMapped
                                    ? "border-sky-400/50 bg-sky-500/20 text-sky-300"
                                    : "border-white/10 bg-white/[0.04] text-muted-foreground hover:border-sky-400/50 hover:text-sky-300"
                                )}
                              >
                                <Link2 className="size-2.5" />
                              </button>
                            </div>
                          );
                        })}
                      </div>
                    </div>
                  );
                })}
              </div>

              {/* Add Stage Bar */}
              {draft.stages.length < MAX_STAGES && (
                <div className="flex flex-wrap items-center gap-1.5 rounded-xl border border-dashed border-white/[0.1] bg-black/20 p-2.5">
                  <span className="mr-1 font-mono text-[10px] font-semibold text-muted-foreground uppercase">
                    + Add Stage:
                  </span>
                  {SUPERKNOB_MODULE_LIST.map((kind) => {
                    const m = SUPERKNOB_MODULE_META[kind];
                    return (
                      <button
                        key={kind}
                        type="button"
                        onClick={() => handleAddStage(kind)}
                        className="inline-flex cursor-pointer items-center gap-1.5 rounded-md border border-white/[0.08] bg-white/[0.04] px-2 py-1 text-[11px] font-medium text-foreground/85 transition-colors hover:border-white/25 hover:bg-white/[0.09] hover:text-foreground"
                      >
                        <span
                          className="size-2 rounded-full"
                          style={{ backgroundColor: m.accent }}
                        />
                        {m.label}
                      </button>
                    );
                  })}
                </div>
              )}
            </div>

            {/* Section 2: Macro Mappings */}
            <div className="mt-5 space-y-2.5 pb-2">
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <Link2 className="size-3.5 text-amber-400" />
                  <h3 className="font-mono text-xs font-bold tracking-wide text-foreground uppercase">
                    Knob Mappings ({draft.mappings.length}/{MAX_MAPPINGS})
                  </h3>
                  <span className="text-[11px] text-muted-foreground">
                    Everything controlled when you twist the single lane knob
                  </span>
                </div>
                <Button
                  size="sm"
                  variant="outline"
                  disabled={
                    draft.stages.length === 0 || draft.mappings.length >= MAX_MAPPINGS
                  }
                  onClick={() => handleAddMapping(0, 0)}
                  className="h-7 gap-1 px-2 text-[11px]"
                >
                  <Plus className="size-3" />
                  Add Mapping
                </Button>
              </div>

              {draft.mappings.length === 0 ? (
                <div className="rounded-xl border border-dashed border-white/10 bg-black/20 p-4 text-center text-xs text-muted-foreground">
                  No mappings yet — click the <Link2 className="mx-0.5 inline size-3" /> button
                  on any stage parameter above to bind it to the Superknob.
                </div>
              ) : (
                <div className="space-y-1.5">
                  {draft.mappings.map((m, mIdx) => {
                    const st = draft.stages[m.stage_idx];
                    if (!st) return null;
                    const modMeta = SUPERKNOB_MODULE_META[st.kind];
                    const pm = modMeta.params[m.param_idx] ?? modMeta.params[0];
                    return (
                      <div
                        key={mIdx}
                        className="flex flex-wrap items-center gap-2 rounded-lg border border-white/[0.08] bg-[#121827] px-2.5 py-2 text-xs"
                      >
                        {/* Stage + Param Select */}
                        <select
                          value={`${m.stage_idx}:${m.param_idx}`}
                          onChange={(e) => {
                            const [si, pi] = e.target.value.split(":").map(Number);
                            updateDraft((prev) => ({
                              ...prev,
                              mappings: prev.mappings.map((row, idx) =>
                                idx === mIdx
                                  ? { ...row, stage_idx: si, param_idx: pi }
                                  : row
                              ),
                            }));
                          }}
                          className="h-7 min-w-[165px] cursor-pointer rounded border border-white/10 bg-black/35 px-1.5 font-mono text-[11px] text-foreground outline-none"
                        >
                          {draft.stages.map((s, si) =>
                            SUPERKNOB_MODULE_META[s.kind].params.map((p, pi) => (
                              <option
                                key={`${si}:${pi}`}
                                value={`${si}:${pi}`}
                                className="bg-[#121827]"
                              >
                                {si + 1}. {SUPERKNOB_MODULE_META[s.kind].short} → {p.name}
                              </option>
                            ))
                          )}
                        </select>

                        {/* Polarity */}
                        <select
                          value={m.polarity}
                          onChange={(e) => {
                            const polarity = e.target.value as MacroPolarity;
                            updateDraft((prev) => ({
                              ...prev,
                              mappings: prev.mappings.map((row, idx) =>
                                idx === mIdx ? { ...row, polarity } : row
                              ),
                            }));
                          }}
                          className="h-7 cursor-pointer rounded border border-white/10 bg-black/35 px-1.5 font-mono text-[10.5px] font-semibold text-foreground outline-none"
                          title="Which side of the knob drives this mapping"
                        >
                          {POLARITY_OPTIONS.map((opt) => (
                            <option key={opt.id} value={opt.id} className="bg-[#121827]">
                              {opt.short}
                            </option>
                          ))}
                        </select>

                        {/* Curve */}
                        <select
                          value={m.curve}
                          onChange={(e) => {
                            const curve = e.target.value as MacroCurve;
                            updateDraft((prev) => ({
                              ...prev,
                              mappings: prev.mappings.map((row, idx) =>
                                idx === mIdx ? { ...row, curve } : row
                              ),
                            }));
                          }}
                          className="h-7 cursor-pointer rounded border border-white/10 bg-black/35 px-1.5 font-mono text-[10.5px] text-muted-foreground outline-none"
                          title="Response curve"
                        >
                          {CURVE_OPTIONS.map((c) => (
                            <option key={c.id} value={c.id} className="bg-[#121827]">
                              {c.label}
                            </option>
                          ))}
                        </select>

                        {/* Min -> Max Range */}
                        <div className="flex flex-1 items-center gap-2 min-w-[200px]">
                          <span className="w-12 text-right font-mono text-[10px] text-muted-foreground tabular-nums">
                            {pm.format(m.min)}
                          </span>
                          <div
                            className="min-w-0 flex-1 px-2.5 [&_[data-slot=fader-control]]:min-w-0"
                            style={{ "--audio-accent": "oklch(0.64 0.018 255)" } as React.CSSProperties}
                            title="Start value (at 0%)"
                          >
                            <Fader
                              aria-label={`${modMeta.label} ${pm.name} start value`}
                              orientation="horizontal"
                              size="sm"
                              min={0}
                              max={1}
                              step={0.01}
                              largeStep={0.1}
                              defaultValue={0}
                              value={m.min}
                              valueLabel="hidden"
                              formatValue={(v) => pm.format(v)}
                              onValueChange={(min) => {
                                updateDraft((prev) => ({
                                  ...prev,
                                  mappings: prev.mappings.map((row, idx) =>
                                    idx === mIdx ? { ...row, min } : row
                                  ),
                                }));
                              }}
                            />
                          </div>
                          <span className="font-mono text-[10px] text-muted-foreground">→</span>
                          <div
                            className="min-w-0 flex-1 px-2.5 [&_[data-slot=fader-control]]:min-w-0"
                            title="End value (at 100%)"
                          >
                            <Fader
                              aria-label={`${modMeta.label} ${pm.name} end value`}
                              orientation="horizontal"
                              size="sm"
                              min={0}
                              max={1}
                              step={0.01}
                              largeStep={0.1}
                              defaultValue={1}
                              value={m.max}
                              valueLabel="hidden"
                              formatValue={(v) => pm.format(v)}
                              onValueChange={(max) => {
                                updateDraft((prev) => ({
                                  ...prev,
                                  mappings: prev.mappings.map((row, idx) =>
                                    idx === mIdx ? { ...row, max } : row
                                  ),
                                }));
                              }}
                            />
                          </div>
                          <span className="w-12 font-mono text-[10px] font-semibold text-foreground tabular-nums">
                            {pm.format(m.max)}
                          </span>
                        </div>

                        <button
                          type="button"
                          onClick={() =>
                            updateDraft((prev) => ({
                              ...prev,
                              mappings: prev.mappings.filter((_, idx) => idx !== mIdx),
                            }))
                          }
                          className="inline-flex size-6 cursor-pointer items-center justify-center rounded border border-white/10 bg-white/5 text-muted-foreground hover:border-destructive/50 hover:text-destructive"
                          title="Remove mapping"
                        >
                          <X className="size-3" />
                        </button>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          </div>
        </div>
      </div>
    </div>
  );
};
