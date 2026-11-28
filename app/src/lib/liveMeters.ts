import type { MeterFrame, MeterSource } from "@/components/audio-ui/meter/core";
import { createSource, type WritableSource } from "@/components/audio-ui/primitive";
import { linearToDb } from "@/lib/audio";
import type { EngineTelemetry, LiveMeterFrame } from "@/types";

export interface ClockSnapshot {
  playing: boolean;
  beat_in_bar: number;
  bar_count: number;
  recording: boolean;
  recording_sec: number;
}

export interface PlayheadSnapshot {
  cue_preview_position_sec: number;
  track_preview_playing: boolean;
  track_preview_position_sec: number;
  atMs: number;
}

const masterSource: WritableSource<MeterFrame> = createSource<MeterFrame>({
  levels: [-60, -60],
});

const deckSources: WritableSource<MeterFrame>[] = Array.from({ length: 4 }, () =>
  createSource<MeterFrame>({ levels: [-60, -60] })
);

const colSources: WritableSource<MeterFrame>[][] = Array.from({ length: 4 }, () =>
  Array.from({ length: 4 }, () => createSource<MeterFrame>({ levels: [-60] }))
);

let latestClock: ClockSnapshot = {
  playing: true,
  beat_in_bar: 0,
  bar_count: 0,
  recording: false,
  recording_sec: 0,
};

let latestPlayhead: PlayheadSnapshot = {
  cue_preview_position_sec: 0,
  track_preview_playing: false,
  track_preview_position_sec: 0,
  atMs: 0,
};

const latestColProgress: number[][] = Array.from({ length: 4 }, () => [0, 0, 0, 0]);
const latestColProgressAtMs: number[][] = Array.from({ length: 4 }, () => [0, 0, 0, 0]);

const clockListeners = new Set<(snap: ClockSnapshot) => void>();
const playheadListeners = new Set<(snap: PlayheadSnapshot) => void>();
const colProgressListeners: Set<(progress: number, atMs: number) => void>[][] = Array.from(
  { length: 4 },
  () => Array.from({ length: 4 }, () => new Set())
);

// Track last pushed dB per source so idle meters do zero DOM writes
const lastMasterDb: [number, number] = [-60, -60];
const lastDeckDb: [number, number][] = Array.from({ length: 4 }, () => [-60, -60]);
const lastColDb: number[][] = Array.from({ length: 4 }, () => [-60, -60, -60, -60]);

let pendingFrame: LiveMeterFrame | null = null;
let rafId = 0;

/** Single shared 60fps animation ticker so all playing SlotWaveforms share ONE rAF loop (zero idle CPU). */
const animationTickListeners = new Set<(now: number) => void>();
let animTickRafId = 0;

function runAnimationTick(now: number) {
  animTickRafId = 0;
  if (animationTickListeners.size === 0) return;
  for (const cb of animationTickListeners) {
    cb(now);
  }
  if (animationTickListeners.size > 0) {
    animTickRafId = requestAnimationFrame(runAnimationTick);
  }
}

const levelChanged = (next: number, prev: number) =>
  Math.abs(next - prev) > 0.05 || (next <= -60 && prev > -60);

function flushFrame(frame: LiveMeterFrame) {
  const now = performance.now();

  // 1. Master L/R Meter (zero React render!)
  const ml = linearToDb(frame.master_peak_l);
  const mr = linearToDb(frame.master_peak_r);
  if (levelChanged(ml, lastMasterDb[0]) || levelChanged(mr, lastMasterDb[1])) {
    lastMasterDb[0] = ml;
    lastMasterDb[1] = mr;
    masterSource.set({ levels: [ml, mr] });
  }

  // 2. Deck stereo meters + Column mono meters + Column progress rings (zero React renders!)
  for (let di = 0; di < 4; di++) {
    const dl = linearToDb(frame.deck_peak_l[di] ?? 0);
    const dr = linearToDb(frame.deck_peak_r[di] ?? 0);
    if (levelChanged(dl, lastDeckDb[di][0]) || levelChanged(dr, lastDeckDb[di][1])) {
      lastDeckDb[di][0] = dl;
      lastDeckDb[di][1] = dr;
      deckSources[di].set({ levels: [dl, dr] });
    }

    const colPeaks = frame.col_peak[di];
    const colProgs = frame.col_progress[di];
    for (let si = 0; si < 4; si++) {
      const cDb = linearToDb(colPeaks?.[si] ?? 0);
      if (levelChanged(cDb, lastColDb[di][si])) {
        lastColDb[di][si] = cDb;
        colSources[di][si].set({ levels: [cDb] });
      }
      const prog = colProgs?.[si] ?? 0;
      if (Math.abs(prog - latestColProgress[di][si]) > 0.0001) {
        latestColProgress[di][si] = prog;
        latestColProgressAtMs[di][si] = now;
        const subs = colProgressListeners[di][si];
        if (subs.size > 0) {
          for (const cb of subs) cb(prog, now);
        }
      }
    }
  }

  // 3. Transport clock & recorder timer (only notify when beat/bar/rec-sec actually changes!)
  const recSecInt = Math.floor(frame.recording_sec);
  const prevRecSecInt = Math.floor(latestClock.recording_sec);
  if (
    frame.playing !== latestClock.playing ||
    frame.beat_in_bar !== latestClock.beat_in_bar ||
    frame.bar_count !== latestClock.bar_count ||
    frame.recording !== latestClock.recording ||
    recSecInt !== prevRecSecInt
  ) {
    latestClock = {
      playing: frame.playing,
      beat_in_bar: frame.beat_in_bar,
      bar_count: frame.bar_count,
      recording: frame.recording,
      recording_sec: frame.recording_sec,
    };
    for (const cb of clockListeners) cb(latestClock);
  }

  // 4. Prep Editor playhead positions (only notify if playhead changed)
  if (
    frame.track_preview_playing !== latestPlayhead.track_preview_playing ||
    Math.abs(frame.track_preview_position_sec - latestPlayhead.track_preview_position_sec) > 0.002 ||
    Math.abs(frame.cue_preview_position_sec - latestPlayhead.cue_preview_position_sec) > 0.002
  ) {
    latestPlayhead = {
      cue_preview_position_sec: frame.cue_preview_position_sec,
      track_preview_playing: frame.track_preview_playing,
      track_preview_position_sec: frame.track_preview_position_sec,
      atMs: now,
    };
    for (const cb of playheadListeners) cb(latestPlayhead);
  }
}

export function pushLiveMeterFrame(frame: LiveMeterFrame) {
  pendingFrame = frame;
  if (rafId === 0) {
    rafId = requestAnimationFrame(() => {
      rafId = 0;
      const next = pendingFrame;
      pendingFrame = null;
      if (next) flushFrame(next);
    });
  }
}

export function syncMetersFromTelemetry(tel: EngineTelemetry) {
  flushFrame({
    playing: tel.playing,
    beat_in_bar: tel.beat_in_bar,
    bar_count: tel.bar_count,
    recording: tel.recording,
    recording_sec: tel.recording_sec,
    master_peak_l: tel.master_peak_l,
    master_peak_r: tel.master_peak_r,
    cue_peak_l: tel.cue_peak_l,
    cue_peak_r: tel.cue_peak_r,
    deck_peak_l: [
      tel.decks[0]?.peak_l ?? 0,
      tel.decks[1]?.peak_l ?? 0,
      tel.decks[2]?.peak_l ?? 0,
      tel.decks[3]?.peak_l ?? 0,
    ],
    deck_peak_r: [
      tel.decks[0]?.peak_r ?? 0,
      tel.decks[1]?.peak_r ?? 0,
      tel.decks[2]?.peak_r ?? 0,
      tel.decks[3]?.peak_r ?? 0,
    ],
    col_progress: tel.decks.map((d) => d.columns.map((c) => c.progress)),
    col_peak: tel.decks.map((d) => d.columns.map((c) => c.peak_level)),
    cue_preview_position_sec: tel.cue_preview_position_sec,
    track_preview_playing: tel.track_preview_playing,
    track_preview_position_sec: tel.track_preview_position_sec,
  });
}

export const liveMeters = {
  master: masterSource as MeterSource,
  decks: deckSources as readonly MeterSource[],
  cols: colSources as readonly (readonly MeterSource[])[],

  getClockSnapshot: (): ClockSnapshot => latestClock,
  subscribeClock(cb: (snap: ClockSnapshot) => void): () => void {
    clockListeners.add(cb);
    return () => clockListeners.delete(cb);
  },

  getPlayheadSnapshot: (): PlayheadSnapshot => latestPlayhead,
  setTrackPlayheadPosition(sec: number) {
    latestPlayhead = {
      ...latestPlayhead,
      track_preview_position_sec: Math.max(0, sec),
      atMs: performance.now(),
    };
  },
  setCuePlayheadPosition(sec: number) {
    latestPlayhead = {
      ...latestPlayhead,
      cue_preview_position_sec: Math.max(0, sec),
      atMs: performance.now(),
    };
  },
  subscribePlayhead(cb: (snap: PlayheadSnapshot) => void): () => void {
    playheadListeners.add(cb);
    return () => playheadListeners.delete(cb);
  },

  getColProgress: (deckIdx: number, colIdx: number): number =>
    latestColProgress[deckIdx]?.[colIdx] ?? 0,
  getColProgressSample: (deckIdx: number, colIdx: number): { progress: number; atMs: number } => ({
    progress: latestColProgress[deckIdx]?.[colIdx] ?? 0,
    atMs: latestColProgressAtMs[deckIdx]?.[colIdx] ?? 0,
  }),
  subscribeColProgress(
    deckIdx: number,
    colIdx: number,
    cb: (progress: number, atMs: number) => void
  ): () => void {
    const set = colProgressListeners[deckIdx]?.[colIdx];
    if (!set) return () => {};
    set.add(cb);
    return () => set.delete(cb);
  },

  /** Subscribe to the single shared requestAnimationFrame ticker (starts/stops automatically). */
  subscribeAnimationTick(cb: (now: number) => void): () => void {
    animationTickListeners.add(cb);
    if (animTickRafId === 0 && typeof requestAnimationFrame === "function") {
      animTickRafId = requestAnimationFrame(runAnimationTick);
    }
    return () => {
      animationTickListeners.delete(cb);
      if (animationTickListeners.size === 0 && animTickRafId !== 0) {
        cancelAnimationFrame(animTickRafId);
        animTickRafId = 0;
      }
    };
  },
};
