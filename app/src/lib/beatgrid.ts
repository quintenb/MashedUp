import type { LoopDto, SectionDto } from "@/types";

export const MIN_GRID_BPM = 30;
export const MAX_GRID_BPM = 300;

function round5(n: number): number {
  return Number(n.toFixed(5));
}

function round2(n: number): number {
  return Math.round(n * 100) / 100;
}

export function estimateGridBpm(
  beatTimes: readonly number[],
  fallbackBpm?: number | null
): number | null {
  if (typeof fallbackBpm === "number" && Number.isFinite(fallbackBpm) && fallbackBpm > 0) {
    return fallbackBpm;
  }
  if (beatTimes.length < 2) return null;
  const diffs: number[] = [];
  for (let i = 1; i < beatTimes.length; i++) {
    const d = beatTimes[i] - beatTimes[i - 1];
    if (d > 0.08 && Number.isFinite(d)) {
      diffs.push(d);
    }
  }
  if (diffs.length === 0) return null;
  diffs.sort((a, b) => a - b);
  const median = diffs[Math.floor(diffs.length / 2)];
  return median > 0 ? round2(60 / median) : null;
}

function medianDownbeatStride(downbeatIndices: readonly number[]): number {
  if (downbeatIndices.length < 2) return 4;
  const diffs: number[] = [];
  for (let i = 1; i < downbeatIndices.length; i++) {
    const d = downbeatIndices[i] - downbeatIndices[i - 1];
    if (d >= 2 && d <= 8) {
      diffs.push(d);
    }
  }
  if (diffs.length === 0) return 4;
  diffs.sort((a, b) => a - b);
  return diffs[Math.floor(diffs.length / 2)];
}

function buildRegularDownbeats(anchor: number, stride: number, beatCount: number): number[] {
  if (beatCount <= 0) return [];
  const step = Math.max(2, Math.min(8, Math.round(stride) || 4));
  let start = anchor;
  while (start - step >= 0) {
    start -= step;
  }
  while (start < 0) {
    start += step;
  }
  const out: number[] = [];
  for (let idx = start; idx < beatCount; idx += step) {
    out.push(idx);
  }
  if (out.length === 0) {
    out.push(0);
  }
  return out;
}

/**
 * Shift all main (yellow) downbeat markers by -1 or +1 beat while preserving
 * bar stride and refilling edge downbeats so shifting left/right is lossless.
 */
export function shiftDownbeats(
  beatCount: number,
  downbeatIndices: readonly number[],
  delta: -1 | 1
): number[] {
  if (beatCount <= 0) return [];
  const stride = medianDownbeatStride(downbeatIndices);
  const base =
    downbeatIndices.length > 0
      ? [...new Set(downbeatIndices)].sort((a, b) => a - b)
      : buildRegularDownbeats(0, stride, beatCount);

  const shifted = base
    .map((idx) => idx + delta)
    .filter((idx) => idx >= 0 && idx < beatCount);

  if (shifted.length === 0) {
    return buildRegularDownbeats(delta > 0 ? 1 % beatCount : 0, stride, beatCount);
  }

  while (shifted[0] - stride >= 0) {
    shifted.unshift(shifted[0] - stride);
  }
  while (shifted[shifted.length - 1] + stride < beatCount) {
    shifted.push(shifted[shifted.length - 1] + stride);
  }

  return shifted;
}

export function canHalveBeatgrid(
  beatTimes: readonly number[],
  currentBpm?: number | null
): boolean {
  if (beatTimes.length < 4) return false;
  const bpm = estimateGridBpm(beatTimes, currentBpm);
  return bpm === null || bpm / 2 >= MIN_GRID_BPM;
}

export function canDoubleBeatgrid(
  beatTimes: readonly number[],
  currentBpm?: number | null
): boolean {
  if (beatTimes.length < 2) return false;
  const bpm = estimateGridBpm(beatTimes, currentBpm);
  return bpm === null || bpm * 2 <= MAX_GRID_BPM;
}

/**
 * Halve the beatgrid BPM (`/2`) by keeping every 2nd beat aligned to the
 * current downbeat parity so yellow downbeat timestamps stay anchored.
 */
export function halveBeatgrid(
  beatTimes: readonly number[],
  downbeatIndices: readonly number[],
  currentBpm?: number | null
): { beatTimes: number[]; downbeatIndices: number[]; avgBpm: number | null } | null {
  if (!canHalveBeatgrid(beatTimes, currentBpm)) return null;

  const sortedDb = [...downbeatIndices].sort((a, b) => a - b);
  const firstDb = sortedDb[0] ?? 0;
  const parity = Math.abs(firstDb) % 2;
  const stride = medianDownbeatStride(sortedDb);

  const nextBeatTimes: number[] = [];
  for (let i = parity; i < beatTimes.length; i += 2) {
    nextBeatTimes.push(beatTimes[i]);
  }
  if (nextBeatTimes.length < 2) return null;

  const anchor = Math.floor((firstDb - parity) / 2);
  const nextDownbeats = buildRegularDownbeats(anchor, stride, nextBeatTimes.length);
  const baseBpm = estimateGridBpm(beatTimes, currentBpm);
  const avgBpm = baseBpm !== null ? round2(baseBpm / 2) : null;

  return { beatTimes: nextBeatTimes, downbeatIndices: nextDownbeats, avgBpm };
}

/**
 * Double the beatgrid BPM (`×2`) by inserting exact midpoints between consecutive beats.
 * Every existing beat index `k` maps to `2 * k`, making `×2` followed by `/2` lossless.
 */
export function doubleBeatgrid(
  beatTimes: readonly number[],
  downbeatIndices: readonly number[],
  currentBpm?: number | null
): { beatTimes: number[]; downbeatIndices: number[]; avgBpm: number | null } | null {
  if (!canDoubleBeatgrid(beatTimes, currentBpm)) return null;

  const sortedDb = [...downbeatIndices].sort((a, b) => a - b);
  const firstDb = sortedDb[0] ?? 0;
  const stride = medianDownbeatStride(sortedDb);

  const nextBeatTimes: number[] = [];
  for (let i = 0; i < beatTimes.length; i++) {
    nextBeatTimes.push(beatTimes[i]);
    if (i + 1 < beatTimes.length) {
      nextBeatTimes.push(round5((beatTimes[i] + beatTimes[i + 1]) / 2));
    }
  }

  const anchor = firstDb * 2;
  const nextDownbeats = buildRegularDownbeats(anchor, stride, nextBeatTimes.length);
  const baseBpm = estimateGridBpm(beatTimes, currentBpm);
  const avgBpm = baseBpm !== null ? round2(baseBpm * 2) : null;

  return { beatTimes: nextBeatTimes, downbeatIndices: nextDownbeats, avgBpm };
}

/**
 * Nudge all beatgrid markers left/right by `deltaMs` milliseconds for fine phase tuning.
 */
export function nudgeBeatgrid(beatTimes: readonly number[], deltaMs: number): number[] {
  if (beatTimes.length === 0 || deltaMs === 0) return [...beatTimes];
  const shift = deltaMs / 1000;
  if (shift < 0 && beatTimes.length >= 2 && beatTimes[1] + shift <= 0.05) {
    return [...beatTimes];
  }
  return beatTimes.map((t) => Math.max(0, round5(t + shift)));
}

export function findNearestBeat(beatTimes: readonly number[], targetSec: number): number {
  const n = beatTimes.length;
  if (n <= 1) return 0;
  if (targetSec <= beatTimes[0]) return 0;
  if (targetSec >= beatTimes[n - 1]) return n - 1;

  let lo = 0;
  let hi = n - 1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (beatTimes[mid] < targetSec) {
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }
  const prevIdx = Math.max(0, hi);
  const nextIdx = Math.min(n - 1, lo);
  return Math.abs(targetSec - beatTimes[prevIdx]) <= Math.abs(beatTimes[nextIdx] - targetSec)
    ? prevIdx
    : nextIdx;
}

/**
 * Convert a continuous beat position (which may be fractional, `< 0` before beat 0,
 * or `>= beatTimes.length` past the last beat) to seconds using piecewise-linear
 * interpolation & edge extrapolation — mirroring `BeatGridData::time_at_beat` in Rust.
 */
export function timeAtBeat(
  beatTimes: readonly number[],
  beatPos: number,
  fallbackBpm = 120
): number {
  const safeBpm = Number.isFinite(fallbackBpm) && fallbackBpm > 10 ? fallbackBpm : 120;
  const fallbackBeatDur = 60 / safeBpm;
  const n = beatTimes.length;
  if (n === 0) {
    return Math.max(0, beatPos * fallbackBeatDur);
  }
  if (n === 1) {
    return Math.max(0, beatTimes[0] + beatPos * fallbackBeatDur);
  }
  if (beatPos <= 0) {
    const firstStep = clampBeatStepSec(beatTimes[1] - beatTimes[0]);
    return Math.max(0, beatTimes[0] + beatPos * firstStep);
  }
  const lastIdx = n - 1;
  if (beatPos >= lastIdx) {
    const lastStep = clampBeatStepSec(beatTimes[lastIdx] - beatTimes[lastIdx - 1]);
    return Math.max(0, beatTimes[lastIdx] + (beatPos - lastIdx) * lastStep);
  }
  const idx = Math.floor(beatPos);
  const frac = beatPos - idx;
  return Math.max(0, beatTimes[idx] + frac * (beatTimes[idx + 1] - beatTimes[idx]));
}

/**
 * Inverse of `timeAtBeat`: convert a timestamp in seconds to a continuous beat position
 * (may be fractional, `< 0` before beat 0, or `>= beatTimes.length - 1` past the last beat).
 */
export function beatAtTime(
  beatTimes: readonly number[],
  sec: number,
  fallbackBpm = 120
): number {
  const safeBpm = Number.isFinite(fallbackBpm) && fallbackBpm > 10 ? fallbackBpm : 120;
  const fallbackBeatDur = 60 / safeBpm;
  const safeSec = Math.max(0, Number.isFinite(sec) ? sec : 0);
  const n = beatTimes.length;
  if (n === 0) {
    return safeSec / fallbackBeatDur;
  }
  if (n === 1) {
    return (safeSec - beatTimes[0]) / fallbackBeatDur;
  }
  if (safeSec <= beatTimes[0]) {
    const firstStep = clampBeatStepSec(beatTimes[1] - beatTimes[0]);
    return (safeSec - beatTimes[0]) / firstStep;
  }
  const lastIdx = n - 1;
  if (safeSec >= beatTimes[lastIdx]) {
    const lastStep = clampBeatStepSec(beatTimes[lastIdx] - beatTimes[lastIdx - 1]);
    return lastIdx + (safeSec - beatTimes[lastIdx]) / lastStep;
  }
  let lo = 0;
  let hi = n - 2;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (beatTimes[mid + 1] < safeSec) {
      lo = mid + 1;
    } else if (beatTimes[mid] > safeSec) {
      hi = mid - 1;
    } else {
      lo = mid;
      break;
    }
  }
  const idx = Math.max(0, Math.min(n - 2, lo));
  const span = beatTimes[idx + 1] - beatTimes[idx];
  if (span <= 1e-6) return idx;
  return idx + (safeSec - beatTimes[idx]) / span;
}

/** Format a beat duration compactly for UI badges & drag HUDs (e.g. "1/2 bt", "1 bt", "2 bt", "1 bar"). */
export function formatBeatSpanCompact(beats: number): string {
  if (!Number.isFinite(beats) || beats <= 0.001) return "0";
  const quarter = Math.round(beats * 4);
  if (Math.abs(beats - quarter / 4) < 0.02) {
    if (quarter % 16 === 0) {
      const bars = quarter / 16;
      return bars === 1 ? "1 bar" : `${bars} bars`;
    }
    if (quarter === 1) return "1/4 bt";
    if (quarter === 2) return "1/2 bt";
    if (quarter === 3) return "3/4 bt";
    if (quarter % 4 === 0) {
      const whole = quarter / 4;
      return whole === 1 ? "1 bt" : `${whole} bt`;
    }
    const whole = Math.floor(quarter / 4);
    const rem = quarter % 4;
    const frac = rem === 2 ? "½" : rem === 1 ? "¼" : "¾";
    return whole > 0 ? `${whole}${frac} bt` : `${frac} bt`;
  }
  return `${Number(beats.toFixed(2))} bt`;
}

export function remapLoopsForBeatgrid(
  loops: readonly LoopDto[],
  oldBeatTimes: readonly number[],
  newBeatTimes: readonly number[],
  newBpm: number | null
): LoopDto[] {
  if (oldBeatTimes.length === 0 || newBeatTimes.length < 2) {
    return loops.map((lp) => (newBpm !== null ? { ...lp, track_bpm: newBpm } : lp));
  }
  const maxNew = newBeatTimes.length - 1;
  return loops.map((lp) => {
    const startSec = oldBeatTimes[Math.min(lp.start_beat, oldBeatTimes.length - 1)] ?? 0;
    const endSec = oldBeatTimes[Math.min(lp.end_beat, oldBeatTimes.length - 1)] ?? startSec;
    const nextStart = Math.min(maxNew - 1, findNearestBeat(newBeatTimes, startSec));
    const nextEnd = Math.min(maxNew, Math.max(nextStart + 1, findNearestBeat(newBeatTimes, endSec)));
    const nextBars = Math.max(1, Math.round((nextEnd - nextStart) / 4));
    const oldSpan = Math.max(1, lp.end_beat - lp.start_beat);
    const wingScale = (nextEnd - nextStart) / oldSpan;
    const nextIntro =
      (lp.intro_beats ?? 0) > 1e-4 ? round5((lp.intro_beats ?? 0) * wingScale) : 0;
    const nextOutro =
      (lp.outro_beats ?? 0) > 1e-4 ? round5((lp.outro_beats ?? 0) * wingScale) : 0;
    return {
      ...lp,
      start_beat: nextStart,
      end_beat: nextEnd,
      bar_count: nextBars,
      intro_beats: nextIntro,
      outro_beats: nextOutro,
      track_bpm: newBpm ?? lp.track_bpm,
    };
  });
}

export function remapSectionsForBeatgrid(
  sections: readonly SectionDto[],
  oldBeatTimes: readonly number[],
  newBeatTimes: readonly number[]
): SectionDto[] {
  if (oldBeatTimes.length === 0 || newBeatTimes.length < 2) {
    return [...sections];
  }
  const maxNew = newBeatTimes.length - 1;
  return sections.map((sec) => {
    const sSec =
      sec.start_sec > 0 || sec.start_beat === 0
        ? sec.start_sec
        : (oldBeatTimes[Math.min(sec.start_beat, oldBeatTimes.length - 1)] ?? 0);
    const eSec =
      sec.end_sec > sSec
        ? sec.end_sec
        : (oldBeatTimes[Math.min(sec.end_beat, oldBeatTimes.length - 1)] ?? sSec);
    const nextStart = Math.min(maxNew - 1, findNearestBeat(newBeatTimes, sSec));
    const nextEnd = Math.min(
      maxNew,
      Math.max(nextStart + 1, findNearestBeat(newBeatTimes, eSec))
    );
    return {
      ...sec,
      start_beat: nextStart,
      end_beat: nextEnd,
      start_sec: round5(newBeatTimes[nextStart] ?? sSec),
      end_sec: round5(newBeatTimes[nextEnd] ?? eSec),
    };
  });
}

/**
 * Shift section boundaries by `delta` (-1 or +1) beats so section bars move
 * in lockstep with the main yellow downbeat markers.
 */
export function shiftSectionsByBeats(
  sections: readonly SectionDto[],
  beatTimes: readonly number[],
  delta: -1 | 1
): SectionDto[] {
  if (sections.length === 0 || beatTimes.length < 2) {
    return [...sections];
  }
  const maxBeat = beatTimes.length - 1;
  return sections.map((sec) => {
    const nextStart = Math.max(0, Math.min(maxBeat - 1, sec.start_beat + delta));
    const nextEnd = Math.max(nextStart + 1, Math.min(maxBeat, sec.end_beat + delta));
    return {
      ...sec,
      start_beat: nextStart,
      end_beat: nextEnd,
      start_sec: round5(beatTimes[nextStart] ?? sec.start_sec),
      end_sec: round5(beatTimes[nextEnd] ?? sec.end_sec),
    };
  });
}

/**
 * Move section timestamps in lockstep when all beatgrid markers are nudged left/right.
 */
export function nudgeSectionsForBeatgrid(
  sections: readonly SectionDto[],
  oldBeatTimes: readonly number[],
  newBeatTimes: readonly number[],
  deltaMs: number
): SectionDto[] {
  if (sections.length === 0 || deltaMs === 0) {
    return [...sections];
  }
  const shift = deltaMs / 1000;
  return sections.map((sec) => {
    const oldStartBeatSec = oldBeatTimes[sec.start_beat];
    const newStartBeatSec = newBeatTimes[sec.start_beat];
    const startAnchored =
      oldStartBeatSec !== undefined &&
      newStartBeatSec !== undefined &&
      (sec.start_sec <= 0 || Math.abs(sec.start_sec - oldStartBeatSec) < 0.05);
    const nextStartSec = startAnchored
      ? round5(newStartBeatSec)
      : Math.max(0, round5(sec.start_sec + shift));

    const oldEndBeatSec = oldBeatTimes[sec.end_beat];
    const newEndBeatSec = newBeatTimes[sec.end_beat];
    const endAnchored =
      oldEndBeatSec !== undefined &&
      newEndBeatSec !== undefined &&
      (sec.end_sec <= 0 || Math.abs(sec.end_sec - oldEndBeatSec) < 0.05);
    const nextEndSec = endAnchored
      ? round5(newEndBeatSec)
      : Math.max(nextStartSec, round5(sec.end_sec + shift));

    return {
      ...sec,
      start_sec: nextStartSec,
      end_sec: Math.max(nextStartSec, nextEndSec),
    };
  });
}

export type SelectionSnapMode = "off" | "1/4" | "1/2" | "1" | "bar";

export const SELECTION_SNAP_OPTIONS: readonly {
  value: SelectionSnapMode;
  label: string;
  beats: number | null;
}[] = [
  { value: "off", label: "Off", beats: null },
  { value: "1/4", label: "1/4 beat", beats: 0.25 },
  { value: "1/2", label: "1/2 beat", beats: 0.5 },
  { value: "1", label: "1 beat", beats: 1 },
  { value: "bar", label: "1 bar", beats: 4 },
];

export function isSelectionSnapMode(value: unknown): value is SelectionSnapMode {
  return (
    value === "off" ||
    value === "1/4" ||
    value === "1/2" ||
    value === "1" ||
    value === "bar"
  );
}

export function getSelectionSnapLabel(mode: SelectionSnapMode): string {
  return SELECTION_SNAP_OPTIONS.find((opt) => opt.value === mode)?.label ?? "1 beat";
}

export function getSelectionSnapSubdivision(mode: SelectionSnapMode): number | null {
  switch (mode) {
    case "1/4":
      return 4;
    case "1/2":
      return 2;
    case "1":
      return 1;
    default:
      return null;
  }
}

export interface SnappedTimelinePoint {
  sec: number;
  /** Nearest integer beat index clamped to `[0, beatTimes.length - 1]` */
  nearestBeat: number;
  /** Exact grid beat position (e.g. `4`, `4.5`, `4.25`, or `< 0` before beat 0), or `null` when off-grid */
  beatPos: number | null;
  /** True iff `sec` lands directly on an existing integer beat timestamp `beatTimes[nearestBeat]` */
  isExactBeat: boolean;
}

export interface SnappedSelectionRange {
  startSec: number;
  endSec: number;
  startBeat: number;
  endBeat: number;
  startBeatPos: number | null;
  endBeatPos: number | null;
  /** True when exact `startSec`/`endSec` bounds must be stored (sub-beat, free-time, or pre-beat-0 start) */
  usesExactBounds: boolean;
}

const EDGE_SNAP_EPSILON_SEC = 0.03;
const MIN_FREE_SPAN_SEC = 0.05;

function clampBeatStepSec(step: number): number {
  if (!Number.isFinite(step) || step <= 0) return 0.5;
  return Math.max(0.12, Math.min(2.5, step));
}

function buildBarCandidates(
  beatTimes: readonly number[],
  downbeatIndices: readonly number[],
  durationSec: number
): SnappedTimelinePoint[] {
  const n = beatTimes.length;
  const maxIdx = n - 1;
  const rawBars =
    downbeatIndices.length >= 1
      ? [...new Set(downbeatIndices.filter((i) => i >= 0 && i <= maxIdx))].sort((a, b) => a - b)
      : Array.from({ length: Math.floor(maxIdx / 4) + 1 }, (_, k) => k * 4);
  const barIndices = rawBars.length > 0 ? rawBars : [0];

  const candidates: SnappedTimelinePoint[] = [];
  const pushUnique = (pt: SnappedTimelinePoint) => {
    const prev = candidates[candidates.length - 1];
    if (prev && Math.abs(prev.sec - pt.sec) < 0.005) return;
    candidates.push(pt);
  };

  const firstBarIdx = barIndices[0];
  const firstBarSec = beatTimes[firstBarIdx] ?? 0;
  if (firstBarSec >= EDGE_SNAP_EPSILON_SEC) {
    if (beatTimes[0] >= EDGE_SNAP_EPSILON_SEC) {
      pushUnique({ sec: 0, nearestBeat: 0, beatPos: null, isExactBeat: false });
    }
    if (firstBarIdx > 0) {
      pushUnique({
        sec: round5(beatTimes[0]),
        nearestBeat: 0,
        beatPos: 0,
        isExactBeat: true,
      });
    }
  }

  for (const bIdx of barIndices) {
    pushUnique({
      sec: round5(beatTimes[bIdx]),
      nearestBeat: bIdx,
      beatPos: bIdx,
      isExactBeat: true,
    });
  }

  const lastBarIdx = barIndices[barIndices.length - 1];
  if (lastBarIdx < maxIdx && durationSec - beatTimes[lastBarIdx] >= EDGE_SNAP_EPSILON_SEC) {
    pushUnique({
      sec: round5(beatTimes[maxIdx]),
      nearestBeat: maxIdx,
      beatPos: maxIdx,
      isExactBeat: true,
    });
  }
  const lastCand = candidates[candidates.length - 1];
  if (!lastCand || durationSec - lastCand.sec >= EDGE_SNAP_EPSILON_SEC) {
    pushUnique({
      sec: round5(durationSec),
      nearestBeat: maxIdx,
      beatPos: null,
      isExactBeat: false,
    });
  }

  return candidates;
}

function buildPreBeatZeroCandidates(
  beatTimes: readonly number[],
  subdiv: number
): SnappedTimelinePoint[] {
  const firstSec = beatTimes[0];
  const firstStep = clampBeatStepSec(beatTimes[1] - beatTimes[0]);
  const stepSec = firstStep / subdiv;
  const out: SnappedTimelinePoint[] = [];

  // Exact track start (00:00.0) so the user can always select from the very beginning
  const exactZeroSteps = firstSec / stepSec;
  const nearStepCount = Math.round(exactZeroSteps);
  const zeroBeatPos =
    nearStepCount > 0 && Math.abs(exactZeroSteps - nearStepCount) < 0.08
      ? round5(-nearStepCount / subdiv)
      : null;
  out.push({
    sec: 0,
    nearestBeat: 0,
    beatPos: zeroBeatPos,
    isExactBeat: false,
  });

  // Extrapolated beat/sub-beat grid points strictly between 0 and beatTimes[0]
  const backward: SnappedTimelinePoint[] = [];
  for (let k = 1; k <= 256; k++) {
    const t = firstSec - k * stepSec;
    if (t <= 0.015) break;
    backward.push({
      sec: round5(t),
      nearestBeat: 0,
      beatPos: round5(-k / subdiv),
      isExactBeat: false,
    });
  }
  backward.reverse();
  out.push(...backward);

  out.push({
    sec: round5(firstSec),
    nearestBeat: 0,
    beatPos: 0,
    isExactBeat: true,
  });

  return out;
}

function buildPostLastBeatCandidates(
  beatTimes: readonly number[],
  durationSec: number,
  subdiv: number
): SnappedTimelinePoint[] {
  const n = beatTimes.length;
  const lastIdx = n - 1;
  const lastSec = beatTimes[lastIdx];
  const lastStep = clampBeatStepSec(beatTimes[lastIdx] - beatTimes[lastIdx - 1]);
  const stepSec = lastStep / subdiv;
  const out: SnappedTimelinePoint[] = [
    {
      sec: round5(lastSec),
      nearestBeat: lastIdx,
      beatPos: lastIdx,
      isExactBeat: true,
    },
  ];

  for (let k = 1; k <= 256; k++) {
    const t = lastSec + k * stepSec;
    if (t >= durationSec - 0.015) break;
    out.push({
      sec: round5(t),
      nearestBeat: lastIdx,
      beatPos: round5(lastIdx + k / subdiv),
      isExactBeat: false,
    });
  }

  const exactEndSteps = (durationSec - lastSec) / stepSec;
  const nearEndCount = Math.round(exactEndSteps);
  const endBeatPos =
    nearEndCount > 0 && Math.abs(exactEndSteps - nearEndCount) < 0.08
      ? round5(lastIdx + nearEndCount / subdiv)
      : null;
  out.push({
    sec: round5(durationSec),
    nearestBeat: lastIdx,
    beatPos: endBeatPos,
    isExactBeat: false,
  });

  return out;
}

function pickNearestCandidate(
  candidates: readonly SnappedTimelinePoint[],
  targetSec: number
): SnappedTimelinePoint {
  let best = candidates[0];
  let bestDist = Math.abs(best.sec - targetSec);
  for (let i = 1; i < candidates.length; i++) {
    const d = Math.abs(candidates[i].sec - targetSec);
    if (d < bestDist) {
      best = candidates[i];
      bestDist = d;
    }
  }
  return best;
}

/**
 * Snap a timeline timestamp (in seconds) to the active beat/sub-beat/bar grid,
 * including exact track start `0.0s` (and extrapolated pre-beat-0 / post-last-beat steps)
 * so the user can always select from the very start or end of a track.
 */
export function snapTimeToBeatgrid(
  targetSec: number,
  beatTimes: readonly number[],
  downbeatIndices: readonly number[],
  durationSec: number,
  snapMode: SelectionSnapMode
): SnappedTimelinePoint {
  const safeDur = Math.max(0, Number.isFinite(durationSec) ? durationSec : 0);
  if (safeDur <= 0) {
    return { sec: 0, nearestBeat: 0, beatPos: null, isExactBeat: false };
  }
  const clampedSec = Math.max(0, Math.min(safeDur, Number.isFinite(targetSec) ? targetSec : 0));

  if (snapMode === "off" || beatTimes.length < 2) {
    const nearestBeat = beatTimes.length > 0 ? findNearestBeat(beatTimes, clampedSec) : 0;
    return {
      sec: round5(clampedSec),
      nearestBeat,
      beatPos: null,
      isExactBeat: false,
    };
  }

  if (snapMode === "bar") {
    const candidates = buildBarCandidates(beatTimes, downbeatIndices, safeDur);
    return pickNearestCandidate(candidates, clampedSec);
  }

  const subdiv = getSelectionSnapSubdivision(snapMode) ?? 1;
  const n = beatTimes.length;

  // Before beat 0: allow snapping cleanly to 0.0s and extrapolated pre-beat-0 grid points
  if (clampedSec <= beatTimes[0]) {
    if (beatTimes[0] < EDGE_SNAP_EPSILON_SEC) {
      return {
        sec: round5(beatTimes[0]),
        nearestBeat: 0,
        beatPos: 0,
        isExactBeat: true,
      };
    }
    const candidates = buildPreBeatZeroCandidates(beatTimes, subdiv);
    return pickNearestCandidate(candidates, clampedSec);
  }

  // After last beat: allow snapping to extrapolated tail grid points and exact track end
  if (clampedSec >= beatTimes[n - 1]) {
    if (safeDur - beatTimes[n - 1] < EDGE_SNAP_EPSILON_SEC) {
      return {
        sec: round5(beatTimes[n - 1]),
        nearestBeat: n - 1,
        beatPos: n - 1,
        isExactBeat: true,
      };
    }
    const candidates = buildPostLastBeatCandidates(beatTimes, safeDur, subdiv);
    return pickNearestCandidate(candidates, clampedSec);
  }

  // Inside [beatTimes[0], beatTimes[n - 1]]: binary search enclosing beat interval
  let lo = 0;
  let hi = n - 2;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (beatTimes[mid + 1] < clampedSec) {
      lo = mid + 1;
    } else if (beatTimes[mid] > clampedSec) {
      hi = mid - 1;
    } else {
      lo = mid;
      break;
    }
  }
  const idx = Math.max(0, Math.min(n - 2, lo));
  const t0 = beatTimes[idx];
  const t1 = beatTimes[idx + 1];
  const span = t1 - t0;
  if (span <= 1e-6) {
    return {
      sec: round5(t0),
      nearestBeat: idx,
      beatPos: idx,
      isExactBeat: true,
    };
  }

  const stepIdx = Math.round(((clampedSec - t0) / span) * subdiv);
  if (stepIdx <= 0) {
    return { sec: round5(t0), nearestBeat: idx, beatPos: idx, isExactBeat: true };
  }
  if (stepIdx >= subdiv) {
    return { sec: round5(t1), nearestBeat: idx + 1, beatPos: idx + 1, isExactBeat: true };
  }
  const frac = stepIdx / subdiv;
  return {
    sec: round5(t0 + frac * span),
    nearestBeat: frac < 0.5 ? idx : idx + 1,
    beatPos: round5(idx + frac),
    isExactBeat: false,
  };
}

/**
 * Step a snapped point forward (`+1`) or backward (`-1`) by one snap grid increment.
 */
export function stepSnappedPoint(
  point: SnappedTimelinePoint,
  direction: -1 | 1,
  beatTimes: readonly number[],
  downbeatIndices: readonly number[],
  durationSec: number,
  snapMode: SelectionSnapMode
): SnappedTimelinePoint {
  const safeDur = Math.max(0, Number.isFinite(durationSec) ? durationSec : 0);
  if (snapMode === "off" || beatTimes.length < 2) {
    const nextSec = Math.max(0, Math.min(safeDur, point.sec + direction * MIN_FREE_SPAN_SEC));
    return {
      sec: round5(nextSec),
      nearestBeat: beatTimes.length > 0 ? findNearestBeat(beatTimes, nextSec) : 0,
      beatPos: null,
      isExactBeat: false,
    };
  }

  if (snapMode === "bar") {
    const candidates = buildBarCandidates(beatTimes, downbeatIndices, safeDur);
    if (direction > 0) {
      const next = candidates.find((c) => c.sec > point.sec + 0.005);
      return next ?? candidates[candidates.length - 1];
    }
    for (let i = candidates.length - 1; i >= 0; i--) {
      if (candidates[i].sec < point.sec - 0.005) return candidates[i];
    }
    return candidates[0];
  }

  const subdiv = getSelectionSnapSubdivision(snapMode) ?? 1;
  const n = beatTimes.length;
  const firstStep = clampBeatStepSec(beatTimes[1] - beatTimes[0]);
  const lastStep = clampBeatStepSec(beatTimes[n - 1] - beatTimes[n - 2]);

  // Pre-beat-0 region: step cleanly through the discrete pre-beat-0 candidate list
  if (
    beatTimes[0] >= EDGE_SNAP_EPSILON_SEC &&
    (point.sec < beatTimes[0] - 0.005 || (direction < 0 && point.sec <= beatTimes[0] + 0.005))
  ) {
    const pre = buildPreBeatZeroCandidates(beatTimes, subdiv);
    if (direction > 0) {
      const next = pre.find((c) => c.sec > point.sec + 0.005);
      if (next) return next;
    } else {
      for (let i = pre.length - 1; i >= 0; i--) {
        if (pre[i].sec < point.sec - 0.005) return pre[i];
      }
      return pre[0];
    }
  }

  // Post-last-beat region: step cleanly through tail candidates
  if (
    safeDur - beatTimes[n - 1] >= EDGE_SNAP_EPSILON_SEC &&
    (point.sec > beatTimes[n - 1] + 0.005 ||
      (direction > 0 && point.sec >= beatTimes[n - 1] - 0.005))
  ) {
    const post = buildPostLastBeatCandidates(beatTimes, safeDur, subdiv);
    if (direction > 0) {
      const next = post.find((c) => c.sec > point.sec + 0.005);
      return next ?? post[post.length - 1];
    }
    for (let i = post.length - 1; i >= 0; i--) {
      if (post[i].sec < point.sec - 0.005) return post[i];
    }
  }

  // Inside beatgrid: step by exact 1/subdiv beat
  const baseBeatPos =
    point.beatPos !== null
      ? Math.round(point.beatPos * subdiv)
      : Math.round(point.nearestBeat * subdiv);
  const nextSubIdx = baseBeatPos + direction;
  const maxSubIdx = (n - 1) * subdiv;

  if (nextSubIdx < 0) {
    if (beatTimes[0] < EDGE_SNAP_EPSILON_SEC) {
      return { sec: round5(beatTimes[0]), nearestBeat: 0, beatPos: 0, isExactBeat: true };
    }
    const targetSec = Math.max(0, beatTimes[0] + (nextSubIdx / subdiv) * firstStep);
    return snapTimeToBeatgrid(targetSec, beatTimes, downbeatIndices, safeDur, snapMode);
  }
  if (nextSubIdx > maxSubIdx) {
    if (safeDur - beatTimes[n - 1] < EDGE_SNAP_EPSILON_SEC) {
      return {
        sec: round5(beatTimes[n - 1]),
        nearestBeat: n - 1,
        beatPos: n - 1,
        isExactBeat: true,
      };
    }
    const targetSec = Math.min(
      safeDur,
      beatTimes[n - 1] + ((nextSubIdx - maxSubIdx) / subdiv) * lastStep
    );
    return snapTimeToBeatgrid(targetSec, beatTimes, downbeatIndices, safeDur, snapMode);
  }

  const beatIdx = Math.floor(nextSubIdx / subdiv);
  const rem = nextSubIdx - beatIdx * subdiv;
  if (rem === 0) {
    return {
      sec: round5(beatTimes[beatIdx]),
      nearestBeat: beatIdx,
      beatPos: beatIdx,
      isExactBeat: true,
    };
  }
  const frac = rem / subdiv;
  const t0 = beatTimes[beatIdx];
  const t1 = beatTimes[Math.min(n - 1, beatIdx + 1)];
  return {
    sec: round5(t0 + frac * (t1 - t0)),
    nearestBeat: frac < 0.5 ? beatIdx : Math.min(n - 1, beatIdx + 1),
    beatPos: round5(beatIdx + frac),
    isExactBeat: false,
  };
}

function clampBeatPair(
  startBeatRaw: number,
  endBeatRaw: number,
  beatCount: number
): { startBeat: number; endBeat: number } {
  if (beatCount < 2) {
    return { startBeat: 0, endBeat: 4 };
  }
  const maxBeat = beatCount - 1;
  const startBeat = Math.max(0, Math.min(maxBeat - 1, startBeatRaw));
  const endBeat = Math.max(startBeat + 1, Math.min(maxBeat, endBeatRaw));
  return { startBeat, endBeat };
}

/**
 * Compute a snapped timeline selection range between two dragged timestamps (`secA`, `secB`).
 */
export function computeSnappedRange(
  secA: number,
  secB: number,
  beatTimes: readonly number[],
  downbeatIndices: readonly number[],
  durationSec: number,
  snapMode: SelectionSnapMode
): SnappedSelectionRange {
  const safeDur = Math.max(MIN_FREE_SPAN_SEC, Number.isFinite(durationSec) ? durationSec : 1);
  const rawStart = Math.max(0, Math.min(safeDur, Math.min(secA, secB)));
  const rawEnd = Math.max(0, Math.min(safeDur, Math.max(secA, secB)));

  if (snapMode === "off" || beatTimes.length < 2) {
    const startSec = Math.min(rawStart, Math.max(0, safeDur - MIN_FREE_SPAN_SEC));
    const endSec = Math.min(safeDur, Math.max(startSec + MIN_FREE_SPAN_SEC, rawEnd));
    const rawSb = beatTimes.length >= 2 ? findNearestBeat(beatTimes, startSec) : 0;
    const rawEb = beatTimes.length >= 2 ? findNearestBeat(beatTimes, endSec) : 4;
    const { startBeat, endBeat } = clampBeatPair(rawSb, rawEb, beatTimes.length);
    return {
      startSec: round5(startSec),
      endSec: round5(endSec),
      startBeat,
      endBeat,
      startBeatPos: null,
      endBeatPos: null,
      usesExactBounds: true,
    };
  }

  let startPt = snapTimeToBeatgrid(rawStart, beatTimes, downbeatIndices, safeDur, snapMode);
  let endPt = snapTimeToBeatgrid(rawEnd, beatTimes, downbeatIndices, safeDur, snapMode);

  if (endPt.sec <= startPt.sec + 0.005) {
    const steppedEnd = stepSnappedPoint(
      startPt,
      1,
      beatTimes,
      downbeatIndices,
      safeDur,
      snapMode
    );
    if (steppedEnd.sec > startPt.sec + 0.005) {
      endPt = steppedEnd;
    } else {
      const steppedStart = stepSnappedPoint(
        endPt,
        -1,
        beatTimes,
        downbeatIndices,
        safeDur,
        snapMode
      );
      if (steppedStart.sec < endPt.sec - 0.005) {
        startPt = steppedStart;
      }
    }
  }

  const finalStartSec = round5(Math.max(0, Math.min(startPt.sec, safeDur - 0.01)));
  const finalEndSec = round5(Math.min(safeDur, Math.max(finalStartSec + 0.01, endPt.sec)));
  const { startBeat, endBeat } = clampBeatPair(
    startPt.nearestBeat,
    endPt.nearestBeat,
    beatTimes.length
  );

  return {
    startSec: finalStartSec,
    endSec: finalEndSec,
    startBeat,
    endBeat,
    startBeatPos: startPt.beatPos,
    endBeatPos: endPt.beatPos,
    usesExactBounds: !startPt.isExactBeat || !endPt.isExactBeat,
  };
}

function isSecExactBeat(
  sec: number,
  beatIdx: number,
  beatTimes: readonly number[]
): boolean {
  if (beatIdx < 0 || beatIdx >= beatTimes.length) return false;
  return Math.abs(sec - beatTimes[beatIdx]) < 0.002;
}

/**
 * Snap one dragged edge (`"start"` or `"end"`) of an existing selection range without disturbing
 * the opposite edge.
 */
export function snapSelectionEdge(
  edge: "start" | "end",
  targetSec: number,
  current: SnappedSelectionRange,
  beatTimes: readonly number[],
  downbeatIndices: readonly number[],
  durationSec: number,
  snapMode: SelectionSnapMode
): SnappedSelectionRange {
  const safeDur = Math.max(MIN_FREE_SPAN_SEC, Number.isFinite(durationSec) ? durationSec : 1);
  const clampedTarget = Math.max(0, Math.min(safeDur, Number.isFinite(targetSec) ? targetSec : 0));

  if (snapMode === "off" || beatTimes.length < 2) {
    if (edge === "start") {
      const nextStartSec = round5(
        Math.max(0, Math.min(clampedTarget, current.endSec - MIN_FREE_SPAN_SEC))
      );
      const rawSb = beatTimes.length >= 2 ? findNearestBeat(beatTimes, nextStartSec) : current.startBeat;
      const rawEb = beatTimes.length >= 2 ? findNearestBeat(beatTimes, current.endSec) : current.endBeat;
      const { startBeat, endBeat } = clampBeatPair(rawSb, rawEb, beatTimes.length);
      return {
        startSec: nextStartSec,
        endSec: current.endSec,
        startBeat,
        endBeat,
        startBeatPos: null,
        endBeatPos: current.endBeatPos,
        usesExactBounds: true,
      };
    } else {
      const nextEndSec = round5(
        Math.min(safeDur, Math.max(clampedTarget, current.startSec + MIN_FREE_SPAN_SEC))
      );
      const rawSb = beatTimes.length >= 2 ? findNearestBeat(beatTimes, current.startSec) : current.startBeat;
      const rawEb = beatTimes.length >= 2 ? findNearestBeat(beatTimes, nextEndSec) : current.endBeat;
      const { startBeat, endBeat } = clampBeatPair(rawSb, rawEb, beatTimes.length);
      return {
        startSec: current.startSec,
        endSec: nextEndSec,
        startBeat,
        endBeat,
        startBeatPos: current.startBeatPos,
        endBeatPos: null,
        usesExactBounds: true,
      };
    }
  }

  if (edge === "start") {
    let startPt = snapTimeToBeatgrid(
      clampedTarget,
      beatTimes,
      downbeatIndices,
      safeDur,
      snapMode
    );
    if (startPt.sec >= current.endSec - 0.005) {
      const endAnchor: SnappedTimelinePoint = {
        sec: current.endSec,
        nearestBeat: current.endBeat,
        beatPos: current.endBeatPos,
        isExactBeat: isSecExactBeat(current.endSec, current.endBeat, beatTimes),
      };
      startPt = stepSnappedPoint(
        endAnchor,
        -1,
        beatTimes,
        downbeatIndices,
        safeDur,
        snapMode
      );
    }
    const nextStartSec = round5(
      Math.max(0, Math.min(startPt.sec, Math.max(0, current.endSec - 0.01)))
    );
    const endIsExact = isSecExactBeat(current.endSec, current.endBeat, beatTimes);
    const { startBeat, endBeat } = clampBeatPair(
      startPt.nearestBeat,
      current.endBeat,
      beatTimes.length
    );
    return {
      startSec: nextStartSec,
      endSec: current.endSec,
      startBeat,
      endBeat,
      startBeatPos: startPt.beatPos,
      endBeatPos: current.endBeatPos,
      usesExactBounds: !startPt.isExactBeat || !endIsExact,
    };
  } else {
    let endPt = snapTimeToBeatgrid(
      clampedTarget,
      beatTimes,
      downbeatIndices,
      safeDur,
      snapMode
    );
    if (endPt.sec <= current.startSec + 0.005) {
      const startAnchor: SnappedTimelinePoint = {
        sec: current.startSec,
        nearestBeat: current.startBeat,
        beatPos: current.startBeatPos,
        isExactBeat: isSecExactBeat(current.startSec, current.startBeat, beatTimes),
      };
      endPt = stepSnappedPoint(
        startAnchor,
        1,
        beatTimes,
        downbeatIndices,
        safeDur,
        snapMode
      );
    }
    const nextEndSec = round5(
      Math.min(safeDur, Math.max(endPt.sec, Math.min(safeDur, current.startSec + 0.01)))
    );
    const startIsExact = isSecExactBeat(current.startSec, current.startBeat, beatTimes);
    const { startBeat, endBeat } = clampBeatPair(
      current.startBeat,
      endPt.nearestBeat,
      beatTimes.length
    );
    return {
      startSec: current.startSec,
      endSec: nextEndSec,
      startBeat,
      endBeat,
      startBeatPos: current.startBeatPos,
      endBeatPos: endPt.beatPos,
      usesExactBounds: !startIsExact || !endPt.isExactBeat,
    };
  }
}
