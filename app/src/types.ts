export const NUM_LANES = 16;
export const LANES_PER_BLOCK = 4;
export const SLOTS_PER_LANE = 8;
export const SLOTS_PER_PAGE = 4;
export const PADS_PER_PAGE = LANES_PER_BLOCK * SLOTS_PER_PAGE;
export type SlotPage = 0 | 1;

/**
 * 1-based slot number within a 4-lane Kontrol F1 block, counting across rows
 * and continuing onto Page 2:
 *   Page 1 (slot 0..3): Row 1 = #1..#4, Row 2 = #5..#8, Row 3 = #9..#12, Row 4 = #13..#16
 *   Page 2 (slot 4..7): Row 1 = #17..#20, Row 2 = #21..#24, Row 3 = #25..#28, Row 4 = #29..#32
 */
export function getBlockSlotNumber(laneIdx: number, slotOrder: number): number {
  const colInBlock = ((laneIdx % LANES_PER_BLOCK) + LANES_PER_BLOCK) % LANES_PER_BLOCK;
  return slotOrder * LANES_PER_BLOCK + colInBlock + 1;
}

/** 1-based inclusive [start, end] slot range for a 4-lane block page (P1: [1, 16], P2: [17, 32]). */
export function getBlockPageSlotRange(page: SlotPage): [number, number] {
  const start = page * PADS_PER_PAGE + 1;
  return [start, start + PADS_PER_PAGE - 1];
}
export interface BlockPageState {
  page: SlotPage;
  direction: "down" | "up";
  revision: number;
}
export const VISIBLE_LANE_COUNTS = [4, 8, 12, 16] as const;
export type VisibleLaneCount = (typeof VISIBLE_LANE_COUNTS)[number];
export type LaneLayoutVariant = "single-row" | "multi-row" | "strip";

export function isVisibleLaneCount(value: number): value is VisibleLaneCount {
  return value === 4 || value === 8 || value === 12 || value === 16;
}

export function roundUpVisibleLaneCount(minLanes: number): VisibleLaneCount {
  if (minLanes <= 4) return 4;
  if (minLanes <= 8) return 8;
  if (minLanes <= 12) return 12;
  return 16;
}
export type StemType = "drums" | "instrumental" | "vocals";
export type WarpMode = "beat_lock" | "bar_lock";
export type SamplePlayMode = "loop" | "one_shot";
export type StopFxKind =
  | "none"
  | "echo_out"
  | "reverb_out"
  | "dub_wash"
  | "fade_out"
  | "tape_stop";
export type QuantizeMode = "off" | "beat1" | "bar1" | "bar4" | "phrase";
export type RecorderFormat = "wav" | "flac";
export type SlotState = "empty" | "loaded" | "queued" | "playing";
export type ColorFxKind = "filter" | "space" | "dub_echo" | "crush" | "jet";
export type BeatFxKind = "dub_delay" | "reverb" | "beat_repeat" | "gater" | "tape_stop";
export type BeatDivision =
  | "beat1_16"
  | "beat1_8"
  | "beat1_4"
  | "beat1_2"
  | "beat3_4"
  | "beat1"
  | "beat2"
  | "beat4";

export const FX_ALL_LANES_MASK = 0xffff;
export const FX_FIRST_8_LANES_MASK = 0x00ff;

export const COLOR_FX_LIST: ColorFxKind[] = ["filter", "space", "dub_echo", "crush", "jet"];

export const COLOR_FX_META: Record<
  ColorFxKind,
  {
    label: string;
    short: string;
    accent: string;
    leftLabel: string;
    rightLabel: string;
    description: string;
  }
> = {
  filter: {
    label: "Filter",
    short: "FLT",
    accent: "#a855f7",
    leftLabel: "LP",
    rightLabel: "HP",
    description: "Resonant DJ low-pass (left) & high-pass (right) filter",
  },
  space: {
    label: "Space",
    short: "SPC",
    accent: "#38bdf8",
    leftLabel: "ROOM",
    rightLabel: "WASH",
    description: "Warm room reverb (left) & airy high-passed hall wash (right)",
  },
  dub_echo: {
    label: "Dub Echo",
    short: "DUB",
    accent: "#10b981",
    leftLabel: "DUB",
    rightLabel: "ECHO",
    description: "1/2-beat tape dub (left) & 3/4-beat HP wash-out echo (right)",
  },
  crush: {
    label: "Crush",
    short: "CRU",
    accent: "#f97316",
    leftLabel: "DRV",
    rightLabel: "CRU",
    description: "Analog tape drive (left) & lo-fi bitcrusher (right)",
  },
  jet: {
    label: "Jet",
    short: "JET",
    accent: "#ec4899",
    leftLabel: "DEEP",
    rightLabel: "JET",
    description: "Hollow negative flanger (left) & bright resonant jet sweep (right)",
  },
};

export const BEAT_FX_LIST: BeatFxKind[] = [
  "dub_delay",
  "reverb",
  "beat_repeat",
  "gater",
  "tape_stop",
];

export const BEAT_FX_META: Record<
  BeatFxKind,
  {
    label: string;
    short: string;
    paramLabel: string;
    modeTag: "SEND" | "INSERT";
    description: string;
  }
> = {
  dub_delay: {
    label: "Dub Delay",
    short: "DELAY",
    paramLabel: "FBK",
    modeTag: "SEND",
    description: "Tempo-synced ping-pong dub delay with post-fader ring-out tails",
  },
  reverb: {
    label: "Wash Reverb",
    short: "VERB",
    paramLabel: "DECAY",
    modeTag: "SEND",
    description: "High-passed hall reverb wash with ring-out tails on mute/stop",
  },
  beat_repeat: {
    label: "Beat Repeat",
    short: "ROLL",
    paramLabel: "GATE",
    modeTag: "INSERT",
    description: "Tempo-synced slip roll & stutter build locked to Master Clock",
  },
  gater: {
    label: "Gater",
    short: "GATE",
    paramLabel: "DUTY",
    modeTag: "INSERT",
    description: "Rhythmic trance gate / slicer locked to Master Clock beat phase",
  },
  tape_stop: {
    label: "Tape Stop",
    short: "BRAKE",
    paramLabel: "CURVE",
    modeTag: "INSERT",
    description: "Vinyl / tape slowdown brake synced to the selected beat length",
  },
};

export const BEAT_DIVISIONS: { id: BeatDivision; label: string }[] = [
  { id: "beat1_16", label: "1/16" },
  { id: "beat1_8", label: "1/8" },
  { id: "beat1_4", label: "1/4" },
  { id: "beat1_2", label: "1/2" },
  { id: "beat3_4", label: "3/4" },
  { id: "beat1", label: "1" },
  { id: "beat2", label: "2" },
  { id: "beat4", label: "4" },
];

export const STOP_FX_LIST: StopFxKind[] = [
  "none",
  "echo_out",
  "reverb_out",
  "dub_wash",
  "fade_out",
  "tape_stop",
];

export const STOP_FX_META: Record<
  StopFxKind,
  {
    label: string;
    short: string;
    accent: string;
    defaultBeats: number;
    defaultDecay: number;
    showsBeats: boolean;
    showsDecay: boolean;
    beatsLabel: string;
    decayLabel: string;
    description: string;
  }
> = {
  none: {
    label: "Cut",
    short: "CUT",
    accent: "#71717a",
    defaultBeats: 0.75,
    defaultDecay: 0.62,
    showsBeats: false,
    showsDecay: false,
    beatsLabel: "Time",
    decayLabel: "Tail",
    description: "Instant 6 ms click-free hard cut (default)",
  },
  echo_out: {
    label: "Echo Out",
    short: "ECHO",
    accent: "#10b981",
    defaultBeats: 0.75,
    defaultDecay: 0.62,
    showsBeats: true,
    showsDecay: true,
    beatsLabel: "Echo Time",
    decayLabel: "Feedback",
    description: "100% dry while playing; beat-synced dub echo tails out on stop",
  },
  reverb_out: {
    label: "Reverb Out",
    short: "VERB",
    accent: "#38bdf8",
    defaultBeats: 1.0,
    defaultDecay: 0.68,
    showsBeats: false,
    showsDecay: true,
    beatsLabel: "Length",
    decayLabel: "Wash Size",
    description: "100% dry while playing; lush high-passed hall wash blooms on stop",
  },
  dub_wash: {
    label: "Dub Wash",
    short: "WASH",
    accent: "#a855f7",
    defaultBeats: 0.75,
    defaultDecay: 0.66,
    showsBeats: true,
    showsDecay: true,
    beatsLabel: "Echo Time",
    decayLabel: "Wash Tail",
    description: "Beat-synced dub echo dissolving into a lush hall reverb tail",
  },
  fade_out: {
    label: "Soft Fade",
    short: "FADE",
    accent: "#f59e0b",
    defaultBeats: 2.0,
    defaultDecay: 0.5,
    showsBeats: true,
    showsDecay: false,
    beatsLabel: "Fade Length",
    decayLabel: "Curve",
    description: "Smooth beat-synced S-curve volume fade out",
  },
  tape_stop: {
    label: "Tape Stop",
    short: "BRAKE",
    accent: "#ec4899",
    defaultBeats: 1.0,
    defaultDecay: 0.62,
    showsBeats: true,
    showsDecay: true,
    beatsLabel: "Brake Time",
    decayLabel: "Curve",
    description: "Beat-synced vinyl / tape pitch-down brake to silence",
  },
};

export const STOP_FX_BEAT_OPTIONS: { value: number; label: string }[] = [
  { value: 0.5, label: "1/2" },
  { value: 0.75, label: "3/4" },
  { value: 1.0, label: "1" },
  { value: 2.0, label: "2" },
  { value: 4.0, label: "4" },
];

export const STOP_FX_DECAY_PRESETS: { value: number; label: string }[] = [
  { value: 0.35, label: "Short" },
  { value: 0.62, label: "Med" },
  { value: 0.85, label: "Long" },
];

export interface FxUnitSnapshot {
  unit: number;
  enabled: boolean;
  kind: BeatFxKind;
  wet: number;
  param: number;
  beat_div: BeatDivision;
  lane_mask: number;
  master: boolean;
}

export const LANE_INDICES = Array.from({ length: NUM_LANES }, (_, i) => i);
export const STEM_TYPES: StemType[] = ["drums", "instrumental", "vocals"];

export function normalizeStemType(
  stem: string | null | undefined,
  fallback: StemType = "instrumental"
): StemType {
  if (stem === "drums" || stem === "instrumental" || stem === "vocals") {
    return stem;
  }
  const lower = stem?.toLowerCase().trim();
  if (lower === "drums" || lower === "drum") return "drums";
  if (lower === "vocals" || lower === "vocal" || lower === "vox") return "vocals";
  if (
    lower === "instrumental" ||
    lower === "inst" ||
    lower === "bass" ||
    lower === "melody" ||
    lower === "other"
  ) {
    return "instrumental";
  }
  return fallback;
}

export function canonicalizeActiveStems(
  primary: StemType | string | null | undefined,
  stems?: readonly (StemType | string)[] | null
): StemType[] {
  const normalizedPrimary = normalizeStemType(primary);
  const set = new Set<StemType>();
  if (stems) {
    for (const s of stems) {
      set.add(normalizeStemType(s, normalizedPrimary));
    }
  }
  const ordered = STEM_TYPES.filter((s) => set.has(s));
  return ordered.length > 0 ? ordered : [normalizedPrimary];
}

export function isMultiStemSelection(
  primary: StemType | string | null | undefined,
  activeStems: readonly StemType[]
): boolean {
  const normalizedPrimary = normalizeStemType(primary);
  return (
    activeStems.length > 1 ||
    (activeStems.length === 1 && normalizeStemType(activeStems[0]) !== normalizedPrimary)
  );
}

export function formatActiveStemsShort(stems: readonly StemType[]): string {
  if (stems.length === 3) return "Full Mix";
  return stems.map((s) => STEM_META[normalizeStemType(s)].short).join(" + ");
}

export const STEM_META: Record<
  StemType,
  { label: string; short: string; color: string; bg: string; border: string }
> = {
  drums: {
    label: "DRUMS",
    short: "DRM",
    color: "#3b82f6",
    bg: "rgba(59, 130, 246, 0.16)",
    border: "rgba(59, 130, 246, 0.55)",
  },
  instrumental: {
    label: "INSTRUMENTAL",
    short: "INS",
    color: "#f59e0b",
    bg: "rgba(245, 158, 11, 0.16)",
    border: "rgba(245, 158, 11, 0.55)",
  },
  vocals: {
    label: "VOCALS",
    short: "VOX",
    color: "#a855f7",
    bg: "rgba(168, 85, 247, 0.16)",
    border: "rgba(168, 85, 247, 0.55)",
  },
};

export const CAMELOT_KEYS: { code: string; name: string }[] = [
  { code: "1A", name: "Ab minor" },
  { code: "2A", name: "Eb minor" },
  { code: "3A", name: "Bb minor" },
  { code: "4A", name: "F minor" },
  { code: "5A", name: "C minor" },
  { code: "6A", name: "G minor" },
  { code: "7A", name: "D minor" },
  { code: "8A", name: "A minor" },
  { code: "9A", name: "E minor" },
  { code: "10A", name: "B minor" },
  { code: "11A", name: "F# minor" },
  { code: "12A", name: "C# minor" },
  { code: "1B", name: "B major" },
  { code: "2B", name: "F# major" },
  { code: "3B", name: "C# major" },
  { code: "4B", name: "Ab major" },
  { code: "5B", name: "Eb major" },
  { code: "6B", name: "Bb major" },
  { code: "7B", name: "F major" },
  { code: "8B", name: "C major" },
  { code: "9B", name: "G major" },
  { code: "10B", name: "D major" },
  { code: "11B", name: "A major" },
  { code: "12B", name: "E major" },
];

/** Authentic djay Pro / Mixed-In-Key Camelot wheel text colors. */
export const CAMELOT_COLORS: Record<string, string> = {
  "1A": "#10b981",
  "1B": "#34d399",
  "2A": "#22c55e",
  "2B": "#4ade80",
  "3A": "#84cc16",
  "3B": "#a3e635",
  "4A": "#eab308",
  "4B": "#facc15",
  "5A": "#f97316",
  "5B": "#fb923c",
  "6A": "#f43f5e",
  "6B": "#fb7185",
  "7A": "#ef4444",
  "7B": "#f87171",
  "8A": "#ec4899",
  "8B": "#f472b6",
  "9A": "#a855f7",
  "9B": "#c084fc",
  "10A": "#6366f1",
  "10B": "#818cf8",
  "11A": "#38bdf8",
  "11B": "#7dd3fc",
  "12A": "#14b8a6",
  "12B": "#2dd4bf",
};

const CAMELOT_PITCH_CLASS: Record<number, number> = {
  1: 11,
  2: 6,
  3: 1,
  4: 8,
  5: 3,
  6: 10,
  7: 5,
  8: 0,
  9: 7,
  10: 2,
  11: 9,
  12: 4,
};

const PITCH_CLASS_TO_CAMELOT_HOUR: Record<number, number> = {
  11: 1,
  6: 2,
  1: 3,
  8: 4,
  3: 5,
  10: 6,
  5: 7,
  0: 8,
  7: 9,
  2: 10,
  9: 11,
  4: 12,
};

function parseCamelotHour(code: string | null | undefined): number | null {
  if (!code) return null;
  const m = /^(\d{1,2})[AB]$/i.exec(code.trim());
  if (!m) return null;
  const h = Number(m[1]);
  return h >= 1 && h <= 12 ? h : null;
}

export function parseCamelotMode(code: string | null | undefined): "A" | "B" | null {
  if (!code) return null;
  const m = /^(\d{1,2})([AB])$/i.exec(code.trim());
  if (!m) return null;
  const h = Number(m[1]);
  if (h < 1 || h > 12) return null;
  return m[2].toUpperCase() as "A" | "B";
}

/** Transpose a Camelot code by `semitones`, keeping its A/B minor/major mode. */
export function transposeCamelotKey(
  code: string | null | undefined,
  semitones: number
): string | null {
  const hour = parseCamelotHour(code);
  const mode = parseCamelotMode(code);
  if (hour === null || mode === null) return null;
  const pc = CAMELOT_PITCH_CLASS[hour];
  const shiftedPc = (((pc + Math.round(semitones)) % 12) + 12) % 12;
  const nextHour = PITCH_CLASS_TO_CAMELOT_HOUR[shiftedPc];
  return nextHour ? `${nextHour}${mode}` : null;
}

export interface SlotTempoWarpInfo {
  nativeBpm: number;
  effectiveMasterBpm: number;
  octaveScale: 0.5 | 1 | 2;
  percentDelta: number;
  formattedDelta: string;
  isWarped: boolean;
}

/**
 * Compute how much a sample's playback speed/pitch (%) shifts to match `masterBpm`,
 * mirroring `resolve_octave_tempo_scale` in `audio-engine/src/warp.rs`.
 */
export function computeSlotTempoWarp(
  nativeBpm: number | null | undefined,
  masterBpm: number,
  warpEnabled = true
): SlotTempoWarpInfo | null {
  if (nativeBpm == null || !Number.isFinite(nativeBpm) || nativeBpm <= 0) return null;
  if (!Number.isFinite(masterBpm) || masterBpm <= 0) return null;

  if (!warpEnabled) {
    return {
      nativeBpm,
      effectiveMasterBpm: nativeBpm,
      octaveScale: 1,
      percentDelta: 0,
      formattedDelta: "0%",
      isWarped: false,
    };
  }

  const ratio = Math.min(10, Math.max(0.1, masterBpm / Math.max(20, nativeBpm)));
  const octaveScale: 0.5 | 1 | 2 = ratio >= 1.48 ? 0.5 : ratio <= 0.68 ? 2 : 1;
  const effectiveMasterBpm = masterBpm * octaveScale;
  const percentDelta = ((effectiveMasterBpm - nativeBpm) / nativeBpm) * 100;
  const rounded = Math.round(percentDelta * 10) / 10;
  const formattedDelta =
    Math.abs(rounded) < 0.05
      ? "0%"
      : `${rounded > 0 ? "+" : ""}${rounded.toFixed(1)}%`;

  return {
    nativeBpm,
    effectiveMasterBpm,
    octaveScale,
    percentDelta,
    formattedDelta,
    isWarped: true,
  };
}

/**
 * True when `bpm` is within ±`tolerancePct`% of `targetBpm`.
 * When `allowHalfDouble` is true (default), half-time (`targetBpm / 2`) and
 * double-time (`targetBpm * 2`) tempos also match — mirroring auto-warp octave scaling.
 */
export function isBpmWithinTolerance(
  bpm: number | null | undefined,
  targetBpm: number,
  tolerancePct = 10,
  allowHalfDouble = true
): boolean {
  if (bpm == null || !Number.isFinite(bpm) || bpm <= 0) return false;
  if (!Number.isFinite(targetBpm) || targetBpm <= 0) return false;
  const tol = Math.max(0, tolerancePct) / 100 + 1e-9;
  const targets = allowHalfDouble ? [targetBpm, targetBpm * 0.5, targetBpm * 2] : [targetBpm];
  return targets.some((t) => Math.abs(bpm - t) / t <= tol);
}

/** Circular distance (0..6) between two Camelot wheel hours (12 wraps to 1). */
export function camelotHourDistance(
  src: string | null | undefined,
  dst: string | null | undefined
): number | null {
  const sh = parseCamelotHour(src);
  const dh = parseCamelotHour(dst);
  if (sh === null || dh === null) return null;
  const diff = Math.abs(sh - dh);
  return Math.min(diff, 12 - diff);
}

/** True when two Camelot keys are the same, relative major/minor, or ±1 on the wheel (e.g. 1A & 2A). */
export function isCamelotAdjacent(
  src: string | null | undefined,
  dst: string | null | undefined
): boolean {
  const d = camelotHourDistance(src, dst);
  return d !== null && d <= 1;
}

/** Shortest circular semitone distance (-6..+6) from `src` to `dst` (relative keys return 0). */
export function camelotSemitoneDistance(
  src: string | null | undefined,
  dst: string | null | undefined
): number | null {
  const sh = parseCamelotHour(src);
  const dh = parseCamelotHour(dst);
  if (sh === null || dh === null) return null;
  let diff = (CAMELOT_PITCH_CLASS[dh] - CAMELOT_PITCH_CLASS[sh] + 12) % 12;
  if (diff > 6) diff -= 12;
  return diff;
}

/** True when `src` is adjacent on the Camelot wheel (0st needed) or within ±maxSemitones of `dst`. */
export function isCamelotCompatible(
  src: string | null | undefined,
  dst: string | null | undefined,
  maxSemitones = 2
): boolean {
  if (isCamelotAdjacent(src, dst)) return true;
  const dist = camelotSemitoneDistance(src, dst);
  return dist !== null && Math.abs(dist) <= maxSemitones;
}

export const TRACK_COLOR_PALETTE: { id: string; label: string; hex: string }[] = [
  { id: "red", label: "Red", hex: "#ef4444" },
  { id: "orange", label: "Orange", hex: "#f97316" },
  { id: "yellow", label: "Yellow", hex: "#eab308" },
  { id: "green", label: "Green", hex: "#22c55e" },
  { id: "teal", label: "Teal", hex: "#14b8a6" },
  { id: "blue", label: "Blue", hex: "#3b82f6" },
  { id: "purple", label: "Purple", hex: "#a855f7" },
  { id: "pink", label: "Pink", hex: "#ec4899" },
];

export interface FolderNodeDto {
  path: string;
  name: string;
  has_children: boolean;
  exists: boolean;
}

export interface LibraryRowDto {
  file_path: string;
  track_id: string | null;
  title: string;
  artist: string | null;
  duration_sec: number;
  bpm: number | null;
  camelot_key: string | null;
  musical_key: string | null;
  is_variable_bpm: boolean;
  color: string | null;
  added_at: string | null;
  last_touched_at?: string | null;
  analysis_status: "ready" | "pending" | "processing" | "error" | "unimported" | string;
  loop_count: number;
  has_beatgrid?: boolean;
  artwork_key: string | null;
}

export interface RecordingDto {
  file_path: string;
  file_name: string;
  title: string;
  format: string;
  duration_sec: number;
  file_size_bytes: number;
  created_at: string | null;
  is_recording: boolean;
  track_id: string | null;
  analysis_status: "ready" | "pending" | "processing" | "error" | "unimported" | string;
  loop_count: number;
}

export interface SlotPickerTarget {
  lane: number;
  slot: number;
}

export interface PrepareTrackResultDto {
  track_id: string;
  stems_ready: boolean;
  has_beatgrid: boolean;
  separation_started: boolean;
}

export interface PrepareProgressEvent {
  track_id: string;
  file_path: string;
  stage: "starting" | "meta" | "separating" | "ready" | "error" | "cancelled" | string;
  message: string;
  ready_stems: StemType[];
  done: boolean;
  error: string | null;
}

export function resolveSampleAccentColor(
  stemType: StemType | string | null | undefined,
  customColor?: string | null
): { color: string; bg: string; border: string } {
  if (customColor) {
    const preset = TRACK_COLOR_PALETTE.find((c) => c.id === customColor || c.hex === customColor);
    const hex = preset?.hex ?? (customColor.startsWith("#") ? customColor : null);
    if (hex) {
      return {
        color: hex,
        bg: `${hex}26`,
        border: `${hex}8c`,
      };
    }
  }
  const meta = STEM_META[normalizeStemType(stemType ?? "instrumental")] ?? STEM_META.instrumental;
  return { color: meta.color, bg: meta.bg, border: meta.border };
}

export interface SlotStemWaveforms {
  drums?: number[];
  instrumental?: number[];
  vocals?: number[];
}

export interface LoopWaveformDataDto {
  peaks: number[];
  stems?: SlotStemWaveforms;
}

export interface SlotSnapshot {
  slot_order: number;
  state: SlotState;
  loop_id: string | null;
  track_id: string | null;
  track_title: string | null;
  label: string | null;
  lyrics_text: string | null;
  stem_type?: StemType | null;
  active_stems: StemType[];
  available_stems?: StemType[];
  bar_count: number;
  beat_count: number;
  pickup_ms: number;
  intro_beats?: number;
  outro_beats?: number;
  arrangement_json?: string | null;
  energy_score: number;
  seam_score: number;
  warp_mode: WarpMode;
  bpm?: number | null;
  camelot_key: string | null;
  semitone_override: number;
  auto_semitones: number;
  applied_semitones: number;
  key_distance_warning: boolean;
  key_sync?: boolean;
  play_mode?: SamplePlayMode;
  quantize_oneshot?: boolean;
  warp_enabled?: boolean;
  start_sec?: number | null;
  end_sec?: number | null;
  color?: string | null;
  stop_fx?: StopFxKind;
  stop_fx_beats?: number;
  stop_fx_decay?: number;
  waveform_peaks?: number[];
  stem_waveform_peaks?: SlotStemWaveforms;
}

export interface LaneSnapshot {
  lane: number;
  label?: string | null;
  volume: number;
  filter: number;
  color_fx: ColorFxKind;
  muted: boolean;
  cue: boolean;
  active_slot: number | null;
  queued_slot: number | null;
  exiting_slot?: number | null;
  tailing_slot?: number | null;
  progress: number;
  peak_level: number;
  slots: SlotSnapshot[];
}

export interface EngineTelemetry {
  master_bpm: number;
  master_camelot: string;
  quantize: QuantizeMode;
  playing: boolean;
  beat_phase: number;
  bar_phase: number;
  beat_in_bar: number;
  bar_count: number;
  master_peak_l: number;
  master_peak_r: number;
  master_limiter_gr_db: number;
  cue_peak_l: number;
  cue_peak_r: number;
  cue_mix: number;
  split_cue: boolean;
  recording: boolean;
  recording_sec: number;
  recording_path: string | null;
  cue_preview_loop_id: string | null;
  cue_preview_position_sec: number;
  cue_preview_exiting?: boolean;
  track_preview_track_id: string | null;
  track_preview_playing: boolean;
  track_preview_position_sec: number;
  track_preview_duration_sec: number;
  audio_running: boolean;
  active_device: string | null;
  lanes: LaneSnapshot[];
  fx_units: FxUnitSnapshot[];
}

export interface LiveMeterFrame {
  playing: boolean;
  beat_in_bar: number;
  bar_count: number;
  recording: boolean;
  recording_sec: number;
  master_peak_l: number;
  master_peak_r: number;
  master_limiter_gr_db: number;
  cue_peak_l: number;
  cue_peak_r: number;
  lane_progress: number[];
  lane_peak: number[];
  cue_preview_position_sec: number;
  track_preview_playing: boolean;
  track_preview_position_sec: number;
}

export interface TrackDto {
  id: string;
  file_path: string;
  title: string;
  artist: string | null;
  duration_sec: number;
  avg_bpm: number | null;
  musical_key: string | null;
  camelot_key: string | null;
  is_variable_bpm: boolean;
  integrated_lufs?: number | null;
  stems_dir: string | null;
  analysis_status: string;
  created_at: string | null;
  last_touched_at?: string | null;
  loop_count: number;
  artwork_key: string | null;
}

export interface SectionDto {
  label: string;
  start_beat: number;
  end_beat: number;
  start_sec: number;
  end_sec: number;
}

export interface LoopDto {
  id: string;
  track_id: string;
  track_title: string;
  track_artist: string | null;
  track_bpm: number | null;
  track_camelot: string | null;
  track_musical_key: string | null;
  bpm?: number | null;
  camelot_key?: string | null;
  musical_key?: string | null;
  bpm_override?: number | null;
  camelot_override?: string | null;
  key_sync?: boolean;
  play_mode?: SamplePlayMode;
  quantize_oneshot?: boolean;
  warp_enabled?: boolean;
  start_sec?: number | null;
  end_sec?: number | null;
  color?: string | null;
  stop_fx?: StopFxKind;
  stop_fx_beats?: number;
  stop_fx_decay?: number;
  stem_type: StemType;
  active_stems: StemType[];
  available_stems?: StemType[] | null;
  slot_order: number;
  prep_slot?: number | null;
  label: string;
  lyrics_text: string | null;
  start_beat: number;
  end_beat: number;
  bar_count: number;
  pickup_ms: number;
  intro_beats?: number;
  outro_beats?: number;
  clip_dir?: string | null;
  clip_offset_sec?: number;
  arrangement_json?: string | null;
  energy_score: number;
  seam_score: number;
  warp_mode: WarpMode;
  is_pinned: boolean;
  is_hidden: boolean;
  section_index?: number | null;
  semitone_distance: number | null;
  key_compatible: boolean;
}

export interface TrackDetailDto {
  track: TrackDto;
  beat_times: number[];
  downbeat_indices: number[];
  sections: SectionDto[];
  loops: LoopDto[];
}

export interface StemWaveformsDto {
  drums: number[];
  instrumental: number[];
  vocals: number[];
  duration_sec: number;
  ready_stems: StemType[];
  mix: number[];
}

// ============================================================================
// Sample Editor 4-Lane Mini DAW Types
// ============================================================================

export type DawClipSourceKind = "self" | "loop" | "track_region";

export interface DawLane {
  index: number;
  name: string;
  volume: number;
  muted: boolean;
  solo: boolean;
  color?: string | null;
}

export interface DawClip {
  id: string;
  lane: number;
  label: string;
  source_kind: DawClipSourceKind;
  source_loop_id?: string | null;
  source_track_id?: string | null;
  source_start_beat: number;
  source_total_beats: number;
  source_bpm: number;
  timeline_start_beat: number;
  duration_beats: number;
  active_stems: StemType[];
  gain: number;
  fade_in_beats: number;
  fade_out_beats: number;
  pitch_semitones: number;
  reverse: boolean;
  muted: boolean;
  color?: string | null;
}

export interface DawOriginSnapshot {
  start_beat: number;
  end_beat: number;
  bar_count: number;
  start_sec?: number | null;
  end_sec?: number | null;
  intro_beats: number;
  outro_beats: number;
  pickup_ms: number;
  clip_offset_sec: number;
  bpm: number;
}

export interface SampleArrangement {
  version: number;
  bpm: number;
  length_beats: number;
  snap_beats: number;
  lanes: DawLane[];
  clips: DawClip[];
  origin?: DawOriginSnapshot | null;
}

export interface DawPreviewResult {
  preview_id: string;
  duration_sec: number;
  peaks: number[];
}

export interface DawBakeResult {
  loop_id: string;
  is_new: boolean;
  bar_count: number;
  length_beats: number;
  bpm: number;
  active_stems: StemType[];
}

export interface DawSourceWaveformResult {
  peaks: number[];
  stems: SlotStemWaveforms;
  total_beats: number;
  bpm: number;
}

export interface MashupSceneDto {
  index: number;
  name: string;
  active_slots: (number | null)[];
}

export interface MashupSetDto {
  id: string;
  name: string;
  master_bpm: number;
  master_camelot: string;
  lanes_state: unknown;
  scenes: MashupSceneDto[];
  updated_at: string;
  author?: string;
  description?: string;
  tags?: string[];
  accent_color?: string | null;
  source_kind?: "local" | "installed_hub" | string;
  source_url?: string | null;
  published_set_id?: string | null;
  published_url?: string | null;
  published_at?: string | null;
  has_publish_token?: boolean;
}

export interface MashupSetSampleDto {
  lane: number;
  slot: number;
  loop_id: string;
  sample: LoopDto | null;
  artwork_key: string | null;
}

export interface AudioDeviceInfo {
  name: string;
  channels: number;
  default_sample_rate: number;
  is_default: boolean;
}

export interface AudioRoutingConfig {
  device_name: string | null;
  master_channels: [number, number];
  cue_channels: [number, number];
  cue_mix: number;
  split_cue: boolean;
  sample_rate: number;
  buffer_size: number | null;
  master_headroom_db: number;
  master_limiter_enabled: boolean;
}

export interface IngestJobDto {
  id: string;
  file_path: string;
  file_name: string;
  status: "queued" | "processing" | "done" | "error";
  message: string;
}

export interface DjayImportTrackResultDto {
  track_id: string;
  title: string;
  matched: boolean;
  updated: boolean;
  match_source: string | null;
  avg_bpm: number | null;
  is_variable_bpm: boolean;
  camelot_key: string | null;
  musical_key: string | null;
  num_beats: number;
  had_manual_edits: boolean;
  reason: string | null;
}

export interface DjayImportSummaryDto {
  djay_db_found: boolean;
  djay_metadata_found: boolean;
  djay_metadata_count: number;
  total_tracks: number;
  matched: number;
  updated: number;
  skipped: number;
  manual_edits_applied: number;
  dry_run: boolean;
  djay_files_synced?: number;
  details: DjayImportTrackResultDto[];
}

export interface AiSelectorSettingsDto {
  enabled: boolean;
  api_key: string;
  model: string;
  update_sections: boolean;
  env_key_present: boolean;
}

export interface AiSelectorSettingsInput {
  enabled: boolean;
  api_key: string;
  model: string;
  update_sections: boolean;
}

export interface OpenRouterTestResultDto {
  ok: boolean;
  model: string;
  supports_audio: boolean;
  key_label: string | null;
  message: string;
}

export type StemSeparatorBackend =
  | "local"
  | "local_mlx_fast"
  | "local_mlx_ft"
  | "lalalai"
  | "musicai";
export type LalalAiSplitter = "andromeda" | "perseus" | "orion" | "phoenix" | "auto";
export type LalalAiExtractionLevel = "deep_extraction" | "clear_cut";

export interface StemSeparatorSettingsDto {
  backend: StemSeparatorBackend;
  local_apollo_restore: boolean;
  instant_deck_split: boolean;
  instant_deck_fast_mlx: boolean;
  lalalai_api_key: string;
  lalalai_splitter: LalalAiSplitter;
  lalalai_extraction_level: LalalAiExtractionLevel;
  lalalai_dereverb: boolean;
  env_key_present: boolean;
  musicai_api_key: string;
  musicai_workflow: string;
  musicai_env_key_present: boolean;
}

export interface StemSeparatorSettingsInput {
  backend: StemSeparatorBackend;
  local_apollo_restore: boolean;
  instant_deck_split: boolean;
  instant_deck_fast_mlx: boolean;
  lalalai_api_key: string;
  lalalai_splitter: LalalAiSplitter;
  lalalai_extraction_level: LalalAiExtractionLevel;
  lalalai_dereverb: boolean;
  musicai_api_key: string;
  musicai_workflow: string;
}

export interface LalalAiTestResultDto {
  ok: boolean;
  minutes_left: number | null;
  estimated_tracks_3min: number | null;
  message: string;
}

export interface MusicAiWorkflowDto {
  slug: string;
  name: string;
}

export interface MusicAiTestResultDto {
  ok: boolean;
  application_name: string | null;
  workflow: string;
  workflow_found: boolean;
  available_workflows: MusicAiWorkflowDto[];
  message: string;
}

export interface ReselectTrackResultDto {
  track_id: string;
  title: string;
  backend: string;
  loop_count: number;
  sections_updated: number;
  stem_counts: Record<string, number>;
  fallback_reason: string | null;
}

export interface KontrolF1UnitState {
  serial: string;
  pair: "L1_4" | "L5_8";
  secondary_active: boolean;
  bank: number;
  shift_held: boolean;
  connected: boolean;
  browse_mode?: boolean;
  browse_cursor?: [number, number] | null;
}

export type F1BrowseEvent =
  | {
      kind: "mode_toggled";
      serial: string;
      active: boolean;
      lane_offset: number;
      bank: number;
    }
  | {
      kind: "encoder_turn";
      serial: string;
      delta: number;
      lane_offset: number;
    }
  | {
      kind: "encoder_push";
      serial: string;
      shift: boolean;
    }
  | {
      kind: "stem_toggle";
      serial: string;
      stem: StemType;
    }
  | {
      kind: "full_mix";
      serial: string;
    };

export interface MidiBinding {
  id: string;
  label: string;
  channel: number;
  kind: "control_change" | "note_on";
  number: number;
  mode: "absolute" | "toggle" | "trigger";
  target: Record<string, unknown>;
}

export interface HardwareStatusDto {
  f1_units: KontrolF1UnitState[];
  midi_ports: string[];
  connected_midi_port: string | null;
  midi_bindings: MidiBinding[];
  learning_label: string | null;
}

// ============================================================================
// Sample Packs (Multi-Track, Shareable & Installable)
// ============================================================================

export interface SamplePackDto {
  id: string;
  name: string;
  author: string;
  description: string;
  tags: string[];
  cover_artwork_key: string | null;
  accent_color: string | null;
  version: string;
  source_kind: "local" | "installed_file" | "installed_hub" | string;
  source_url: string | null;
  published_pack_id: string | null;
  published_url: string | null;
  published_at: string | null;
  has_publish_token: boolean;
  created_at: string;
  updated_at: string;
  last_added_at?: string | null;
  track_ids: string[];
  tracks: TrackDto[];
  track_count: number;
  loop_ids: string[];
  loops: LoopDto[];
  loop_count: number;
  bpm_min: number | null;
  bpm_max: number | null;
  camelot_keys: string[];
  total_size_bytes: number;
}

export interface AddLoopsToSamplePackResult {
  pack: SamplePackDto;
  added_loop_ids: string[];
  already_present_loop_ids: string[];
}

export interface CreateSamplePackInput {
  name: string;
  author?: string | null;
  description?: string | null;
  tags?: string[] | null;
  accent_color?: string | null;
  version?: string | null;
  track_ids?: string[];
  loop_ids?: string[];
}

export interface UpdateSamplePackInput {
  id: string;
  name?: string | null;
  author?: string | null;
  description?: string | null;
  tags?: string[] | null;
  accent_color?: string | null;
  version?: string | null;
  cover_artwork_key?: string | null;
  track_ids?: string[] | null;
  loop_ids?: string[] | null;
}

export interface PackLoopEntry {
  id: string;
  stem_type: StemType | string;
  active_stems: string[];
  available_stems?: string[] | null;
  slot_order: number;
  label: string;
  lyrics_text: string | null;
  start_beat: number;
  end_beat: number;
  bar_count: number;
  pickup_ms: number;
  intro_beats?: number;
  outro_beats?: number;
  arrangement_json?: string | null;
  energy_score: number;
  seam_score: number;
  warp_mode: string;
  is_pinned: boolean;
  is_hidden: boolean;
  section_index?: number | null;
  bpm_override?: number | null;
  camelot_override?: string | null;
  key_sync?: boolean;
  play_mode?: SamplePlayMode | string;
  quantize_oneshot?: boolean;
  warp_enabled?: boolean;
  start_sec?: number | null;
  end_sec?: number | null;
  color?: string | null;
  prep_slot?: number | null;
  stop_fx?: StopFxKind | string;
  stop_fx_beats?: number;
  stop_fx_decay?: number;
}

export interface PackStemAsset {
  stem_type: string;
  filename: string;
  ext: string;
  size_bytes: number;
  url?: string | null;
}

export interface PackTrackManifest {
  track_key: string;
  title: string;
  artist: string | null;
  duration_sec: number;
  avg_bpm: number | null;
  musical_key: string | null;
  camelot_key: string | null;
  is_variable_bpm: boolean;
  color: string | null;
  artwork_filename?: string | null;
  artwork_url?: string | null;
  beat_times: number[];
  downbeat_indices: number[];
  sections: SectionDto[];
  loops: PackLoopEntry[];
  stems: PackStemAsset[];
}

export interface PackManifest {
  format_version: number;
  id: string;
  name: string;
  author: string;
  description: string;
  tags: string[];
  version: string;
  accent_color: string | null;
  cover_filename?: string | null;
  cover_url?: string | null;
  created_at: string;
  updated_at: string;
  tracks: PackTrackManifest[];
}

export interface HubPackTrackPreview {
  track_key: string;
  title: string;
  artist: string | null;
  avg_bpm: number | null;
  camelot_key: string | null;
  duration_sec: number;
  loop_count: number;
  artwork_url: string | null;
}

export interface HubPackSummary {
  id: string;
  name: string;
  author: string;
  description: string;
  tags: string[];
  version: string;
  accent_color: string | null;
  cover_url: string | null;
  track_count: number;
  loop_count: number;
  bpm_min: number | null;
  bpm_max: number | null;
  camelot_keys: string[];
  total_size_bytes: number;
  installs: number;
  created_at: string;
  updated_at: string;
  tracks_preview: HubPackTrackPreview[];
}

export interface HubPackDetailDto {
  manifest: PackManifest;
  summary: HubPackSummary | null;
  share_url: string;
  installed_pack_id: string | null;
}

export interface PublishPackResultDto {
  pack: SamplePackDto;
  published_pack_id: string;
  share_url: string;
}

export interface PackProgressEvent {
  operation:
    | "export"
    | "install_file"
    | "publish"
    | "install_hub"
    | "publish_set"
    | "install_set_hub"
    | string;
  pack_name: string;
  stage: string;
  progress: number;
  bytes_done: number;
  bytes_total: number;
}

// ============================================================================
// Sample Sets (Online Hub Sharing & URL Import)
// ============================================================================

export interface SetTrackEntry {
  track_key: string;
  title: string;
  artist: string | null;
  duration_sec: number;
  avg_bpm: number | null;
  musical_key: string | null;
  camelot_key: string | null;
  is_variable_bpm: boolean;
  integrated_lufs?: number | null;
  color?: string | null;
  artwork_filename?: string | null;
  artwork_url?: string | null;
  beat_times: number[];
  downbeat_indices: number[];
  sections: SectionDto[];
}

export interface SetSampleAsset {
  stem_type: string;
  filename: string;
  ext: string;
  size_bytes: number;
  url?: string | null;
}

export interface SetSampleEntry {
  sample_key: string;
  track_key: string;
  stem_type: StemType | string;
  active_stems: string[];
  available_stems?: string[] | null;
  slot_order: number;
  label: string;
  lyrics_text: string | null;
  start_beat: number;
  end_beat: number;
  bar_count: number;
  pickup_ms: number;
  intro_beats?: number;
  outro_beats?: number;
  arrangement_json?: string | null;
  energy_score: number;
  seam_score: number;
  warp_mode: string;
  is_pinned?: boolean;
  is_hidden?: boolean;
  section_index?: number | null;
  bpm_override?: number | null;
  camelot_override?: string | null;
  key_sync?: boolean;
  play_mode?: SamplePlayMode | string;
  quantize_oneshot?: boolean;
  warp_enabled?: boolean;
  start_sec?: number | null;
  end_sec?: number | null;
  color?: string | null;
  prep_slot?: number | null;
  stop_fx?: StopFxKind | string;
  stop_fx_beats?: number;
  stop_fx_decay?: number;
  clip_offset_sec: number;
  is_standalone_audio?: boolean;
  stems: SetSampleAsset[];
}

export interface SetManifest {
  format_version: number;
  id: string;
  name: string;
  author: string;
  description: string;
  tags: string[];
  version: string;
  accent_color: string | null;
  cover_filename?: string | null;
  cover_url?: string | null;
  master_bpm: number;
  master_camelot: string;
  lanes_state: (string | null)[][];
  scenes: MashupSceneDto[];
  created_at: string;
  updated_at: string;
  tracks: SetTrackEntry[];
  samples: SetSampleEntry[];
}

export interface HubSetSamplePreview {
  sample_key: string;
  label: string;
  track_title: string;
  track_artist: string | null;
  stem_type: string;
  active_stems: string[];
  bpm: number | null;
  camelot_key: string | null;
  bar_count: number;
  play_mode: string;
  lane: number | null;
  slot: number | null;
  artwork_url: string | null;
}

export interface HubSetSummary {
  id: string;
  name: string;
  author: string;
  description: string;
  tags: string[];
  version: string;
  accent_color: string | null;
  cover_url: string | null;
  master_bpm: number;
  master_camelot: string;
  sample_count: number;
  track_count: number;
  scene_count: number;
  total_size_bytes: number;
  installs: number;
  created_at: string;
  updated_at: string;
  samples_preview: HubSetSamplePreview[];
}

export interface HubSetDetailDto {
  manifest: SetManifest;
  summary: HubSetSummary | null;
  share_url: string;
  installed_set_id: string | null;
}

export interface PublishSampleSetOptions {
  author?: string | null;
  description?: string | null;
  tags?: string[] | null;
  accent_color?: string | null;
}

export interface PublishSetResultDto {
  set: MashupSetDto;
  published_set_id: string;
  share_url: string;
}
