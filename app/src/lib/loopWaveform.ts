import { beatAtTime, timeAtBeat } from "@/lib/beatgrid";
import {
  canonicalizeActiveStems,
  type LoopDto,
  type LoopWaveformDataDto,
  type SlotStemWaveforms,
  type StemType,
  type StemWaveformsDto,
} from "@/types";

export const DEFAULT_CARD_WAVEFORM_BINS = 384;

function fingerprintArrangement(json: string | null | undefined): string {
  if (!json) return "";
  let h = 0x811c9dc5;
  for (let i = 0; i < json.length; i++) {
    h ^= json.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return `${json.length}:${(h >>> 0).toString(36)}`;
}

/**
 * Compact cache key representing a track's beatgrid + loop bounds/stems + available stems.
 * Any beatgrid nudge, loop edit, wing change, stem toggle, baked DAW arrangement, or newly
 * separated stem produces a distinct signature so exact PCM loop waveforms never serve stale peaks.
 */
export function buildLoopWaveformSignature(
  trackId: string,
  beatTimes: readonly number[],
  loops: readonly LoopDto[],
  readyStemsCount = 3
): string {
  const nBeats = beatTimes.length;
  const b0 = nBeats > 0 ? beatTimes[0].toFixed(4) : "";
  const bMid = nBeats > 2 ? beatTimes[nBeats >> 1].toFixed(4) : "";
  const bEnd = nBeats > 1 ? beatTimes[nBeats - 1].toFixed(4) : "";
  const loopSig = loops
    .map((lp) => {
      const stems = canonicalizeActiveStems(lp.stem_type, lp.active_stems).join(",");
      const arrFp = fingerprintArrangement(lp.arrangement_json);
      return `${lp.id}:${lp.start_beat}-${lp.end_beat}:${lp.bar_count}:${lp.start_sec ?? ""}-${lp.end_sec ?? ""}:${lp.intro_beats ?? 0}-${lp.outro_beats ?? 0}:${lp.bpm_override ?? ""}:${stems}:${arrFp}`;
    })
    .join("|");
  return `${trackId}|s=${readyStemsCount}|b=${nBeats}:${b0}:${bMid}:${bEnd}|${loopSig}`;
}

export interface LoopCardVisual {
  peaks: number[] | undefined;
  stemPeaks?: SlotStemWaveforms;
  startSec: number;
  endSec: number;
  loopStartSec: number;
  loopEndSec: number;
  introBeats: number;
  outroBeats: number;
}

export function getLoopTimeBounds(
  loop: LoopDto,
  beatTimes: number[],
  durationSec: number,
  fallbackBpm = 120
): {
  startSec: number;
  endSec: number;
  loopStartSec: number;
  loopEndSec: number;
  introBeats: number;
  outroBeats: number;
  isFreeTime: boolean;
} {
  const effectiveBpm =
    loop.bpm_override ?? loop.bpm ?? loop.track_bpm ?? fallbackBpm ?? 120;
  const introBeats = Math.max(0, Number.isFinite(loop.intro_beats) ? (loop.intro_beats ?? 0) : 0);
  const outroBeats = Math.max(0, Number.isFinite(loop.outro_beats) ? (loop.outro_beats ?? 0) : 0);
  const hasFreeBounds =
    typeof loop.start_sec === "number" &&
    Number.isFinite(loop.start_sec) &&
    typeof loop.end_sec === "number" &&
    Number.isFinite(loop.end_sec) &&
    loop.end_sec > loop.start_sec;

  const rawLoopStartSec = hasFreeBounds
    ? Math.max(0, loop.start_sec!)
    : Math.max(0, timeAtBeat(beatTimes, loop.start_beat, effectiveBpm));
  const rawLoopEndSec = hasFreeBounds
    ? loop.end_sec!
    : timeAtBeat(beatTimes, loop.end_beat, effectiveBpm);

  let rawIntroStartSec: number;
  let rawOutroEndSec: number;
  if (hasFreeBounds) {
    if (beatTimes.length >= 2) {
      const startBeatPos = beatAtTime(beatTimes, rawLoopStartSec, effectiveBpm);
      const endBeatPos = beatAtTime(beatTimes, rawLoopEndSec, effectiveBpm);
      rawIntroStartSec =
        introBeats > 1e-4
          ? Math.max(0, timeAtBeat(beatTimes, startBeatPos - introBeats, effectiveBpm))
          : rawLoopStartSec;
      rawOutroEndSec =
        outroBeats > 1e-4
          ? timeAtBeat(beatTimes, endBeatPos + outroBeats, effectiveBpm)
          : rawLoopEndSec;
    } else {
      const beatDur = 60 / Math.max(30, effectiveBpm);
      rawIntroStartSec =
        introBeats > 1e-4
          ? Math.max(0, rawLoopStartSec - introBeats * beatDur)
          : rawLoopStartSec;
      rawOutroEndSec =
        outroBeats > 1e-4 ? rawLoopEndSec + outroBeats * beatDur : rawLoopEndSec;
    }
  } else {
    rawIntroStartSec =
      introBeats > 1e-4
        ? Math.max(0, timeAtBeat(beatTimes, loop.start_beat - introBeats, effectiveBpm))
        : rawLoopStartSec;
    rawOutroEndSec =
      outroBeats > 1e-4
        ? timeAtBeat(beatTimes, loop.end_beat + outroBeats, effectiveBpm)
        : rawLoopEndSec;
  }

  const maxDur = Math.max(durationSec, rawLoopEndSec, rawOutroEndSec);
  const loopStartSec = Math.max(0, Math.min(maxDur, rawLoopStartSec));
  const loopEndSec = Math.min(maxDur, Math.max(loopStartSec + 0.01, rawLoopEndSec));
  const startSec = Math.max(0, Math.min(loopStartSec, rawIntroStartSec));
  const endSec = Math.min(maxDur, Math.max(loopEndSec, rawOutroEndSec));
  return {
    startSec,
    endSec,
    loopStartSec,
    loopEndSec,
    introBeats,
    outroBeats,
    isFreeTime: hasFreeBounds,
  };
}

function sampleRangePeak(
  arr: number[],
  t0: number,
  t1: number,
  durationSec: number
): number {
  const n = arr.length;
  const f0 = (t0 / durationSec) * n;
  const f1 = (t1 / durationSec) * n;

  if (f1 - f0 <= 1) {
    // Upsampling or 1:1: sample the bin covering the range center so beat transients stay
    // phase-aligned without shifting left or bleeding into the preceding beat.
    const mid = (f0 + f1) * 0.5;
    const idx = Math.max(0, Math.min(n - 1, Math.floor(mid)));
    return arr[idx];
  }

  // Downsampling: max-pool bins whose centers (b + 0.5) fall inside [f0, f1).
  const b0 = Math.max(0, Math.min(n - 1, Math.ceil(f0 - 0.5 - 1e-9)));
  const b1 = Math.max(b0 + 1, Math.min(n, Math.ceil(f1 - 0.5 - 1e-9)));
  let stemMax = 0;
  for (let b = b0; b < b1; b++) {
    if (arr[b] > stemMax) stemMax = arr[b];
  }
  return stemMax;
}

/**
 * Slice a `0..=255` combined + per-stem waveform peak envelope for a sample card.
 * Prefers exact beat-aligned PCM peaks computed by Rust when available, and falls back
 * to slicing the loaded 3-stem track waveforms in beat space while PCM peaks load.
 */
export function extractLoopCardVisual(
  waveforms: StemWaveformsDto | null,
  beatTimes: number[],
  durationSec: number,
  loop: LoopDto,
  fallbackBpm = 120,
  numBins = DEFAULT_CARD_WAVEFORM_BINS,
  exactWaveform?: LoopWaveformDataDto | null
): LoopCardVisual {
  const { startSec, endSec, loopStartSec, loopEndSec, introBeats, outroBeats, isFreeTime } =
    getLoopTimeBounds(loop, beatTimes, durationSec, fallbackBpm);
  const baseBounds = { startSec, endSec, loopStartSec, loopEndSec, introBeats, outroBeats };

  if (exactWaveform && Array.isArray(exactWaveform.peaks) && exactWaveform.peaks.length > 0) {
    return {
      peaks: exactWaveform.peaks,
      stemPeaks: exactWaveform.stems,
      ...baseBounds,
    };
  }

  if (!waveforms || durationSec <= 0 || numBins <= 0) {
    return { peaks: undefined, ...baseBounds };
  }

  const spanSec = endSec - startSec;
  if (spanSec <= 0.01) {
    return { peaks: undefined, ...baseBounds };
  }

  const effectiveBpm =
    loop.bpm_override ?? loop.bpm ?? loop.track_bpm ?? fallbackBpm ?? 120;
  const loopBeats = Math.max(1, loop.end_beat - loop.start_beat || loop.bar_count * 4);
  const totalVisualBeats = introBeats + loopBeats + outroBeats;
  const visualStartBeat = loop.start_beat - introBeats;
  const binTimeBounds = (i: number): [number, number] => {
    if (isFreeTime) {
      const t0 = startSec + (i / numBins) * spanSec;
      const t1 = startSec + ((i + 1) / numBins) * spanSec;
      return [t0, Math.max(t0, t1)];
    }
    const b0 = visualStartBeat + (i / numBins) * totalVisualBeats;
    const b1 = visualStartBeat + ((i + 1) / numBins) * totalVisualBeats;
    const t0 = Math.max(0, timeAtBeat(beatTimes, b0, effectiveBpm));
    const t1 = Math.max(t0, timeAtBeat(beatTimes, b1, effectiveBpm));
    return [t0, t1];
  };

  const activeStems = canonicalizeActiveStems(loop.stem_type, loop.active_stems);
  const stemEntries: { stem: StemType; arr: number[] }[] = [];
  for (const st of activeStems) {
    const arr = waveforms[st];
    if (Array.isArray(arr) && arr.length > 0) {
      stemEntries.push({ stem: st, arr });
    }
  }

  // Fallback to full-mix waveform while individual stems are still separating
  if (stemEntries.length === 0) {
    const mixArr = waveforms.mix;
    if (!Array.isArray(mixArr) || mixArr.length === 0) {
      return { peaks: undefined, ...baseBounds };
    }
    const rawMix = new Array<number>(numBins);
    let maxPeak = 0;
    for (let i = 0; i < numBins; i++) {
      const [t0, t1] = binTimeBounds(i);
      const p = sampleRangePeak(mixArr, t0, t1, durationSec);
      rawMix[i] = p;
      if (p > maxPeak) maxPeak = p;
    }
    if (maxPeak <= 0.002) {
      return { peaks: new Array<number>(numBins).fill(0), ...baseBounds };
    }
    const gain = Math.min(3.5, 1.0 / Math.max(maxPeak, 0.28));
    for (let i = 0; i < numBins; i++) {
      rawMix[i] = Math.round(Math.max(0, Math.min(1, rawMix[i] * gain)) * 255);
    }
    return { peaks: rawMix, ...baseBounds };
  }

  const rawCombined = new Array<number>(numBins);
  const rawByStem = stemEntries.map(() => new Array<number>(numBins));
  let maxPeak = 0;

  for (let i = 0; i < numBins; i++) {
    const [t0, t1] = binTimeBounds(i);
    let binPeak = 0;

    for (let s = 0; s < stemEntries.length; s++) {
      const stemMax = sampleRangePeak(stemEntries[s].arr, t0, t1, durationSec);
      rawByStem[s][i] = stemMax;
      if (stemMax > binPeak) binPeak = stemMax;
    }

    rawCombined[i] = binPeak;
    if (binPeak > maxPeak) maxPeak = binPeak;
  }

  if (maxPeak <= 0.002) {
    const zeros = new Array<number>(numBins).fill(0);
    const stemPeaks: SlotStemWaveforms = {};
    for (const entry of stemEntries) {
      stemPeaks[entry.stem] = zeros;
    }
    return { peaks: zeros, stemPeaks, ...baseBounds };
  }

  const gain = Math.min(3.5, 1.0 / Math.max(maxPeak, 0.28));
  for (let i = 0; i < numBins; i++) {
    rawCombined[i] = Math.round(Math.max(0, Math.min(1, rawCombined[i] * gain)) * 255);
  }

  const stemPeaks: SlotStemWaveforms = {};
  for (let s = 0; s < stemEntries.length; s++) {
    const arr = rawByStem[s];
    for (let i = 0; i < numBins; i++) {
      arr[i] = Math.round(Math.max(0, Math.min(1, arr[i] * gain)) * 255);
    }
    stemPeaks[stemEntries[s].stem] = arr;
  }

  return { peaks: rawCombined, stemPeaks, ...baseBounds };
}
