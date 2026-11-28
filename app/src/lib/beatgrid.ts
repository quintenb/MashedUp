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
    return {
      ...lp,
      start_beat: nextStart,
      end_beat: nextEnd,
      bar_count: nextBars,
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
