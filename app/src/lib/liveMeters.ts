import type { MeterFrame, MeterSource } from "@/components/audio-ui/meter/core";
import { createSource, type WritableSource } from "@/components/audio-ui/primitive";
import { linearToDb } from "@/lib/audio";
import { NUM_LANES, type EngineTelemetry, type LiveMeterFrame } from "@/types";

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

const laneSources: WritableSource<MeterFrame>[] = Array.from({ length: NUM_LANES }, () =>
  createSource<MeterFrame>({ levels: [-60] })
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

const latestLaneProgress: number[] = Array.from({ length: NUM_LANES }, () => 0);
const latestLaneProgressAtMs: number[] = Array.from({ length: NUM_LANES }, () => 0);

let latestLimiterGrDb = 0;

const clockListeners = new Set<(snap: ClockSnapshot) => void>();
const limiterGrListeners = new Set<(grDb: number) => void>();
const playheadListeners = new Set<(snap: PlayheadSnapshot) => void>();
const laneProgressListeners: Set<(progress: number, atMs: number) => void>[] = Array.from(
  { length: NUM_LANES },
  () => new Set()
);

// Track last pushed dB per source so idle meters do zero DOM writes
const lastMasterDb: [number, number] = [-60, -60];
const lastLaneDb: number[] = Array.from({ length: NUM_LANES }, () => -60);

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

  // 1. Master L/R Meter + Lookahead Limiter GR (zero React render on MasterHeader!)
  const ml = linearToDb(frame.master_peak_l);
  const mr = linearToDb(frame.master_peak_r);
  if (levelChanged(ml, lastMasterDb[0]) || levelChanged(mr, lastMasterDb[1])) {
    lastMasterDb[0] = ml;
    lastMasterDb[1] = mr;
    masterSource.set({ levels: [ml, mr] });
  }
  const grDb = frame.master_limiter_gr_db ?? 0;
  if (Math.abs(grDb - latestLimiterGrDb) >= 0.05 || (grDb === 0 && latestLimiterGrDb !== 0)) {
    latestLimiterGrDb = grDb;
    for (const cb of limiterGrListeners) cb(grDb);
  }

  // 2. Per-lane mono meters + progress playheads (zero React renders!)
  for (let i = 0; i < NUM_LANES; i++) {
    const laneDb = linearToDb(frame.lane_peak[i] ?? 0);
    if (levelChanged(laneDb, lastLaneDb[i])) {
      lastLaneDb[i] = laneDb;
      laneSources[i].set({ levels: [laneDb] });
    }
    const prog = frame.lane_progress[i] ?? 0;
    if (Math.abs(prog - latestLaneProgress[i]) > 0.0001) {
      latestLaneProgress[i] = prog;
      latestLaneProgressAtMs[i] = now;
      const subs = laneProgressListeners[i];
      if (subs.size > 0) {
        for (const cb of subs) cb(prog, now);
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
    master_limiter_gr_db: tel.master_limiter_gr_db ?? 0,
    cue_peak_l: tel.cue_peak_l,
    cue_peak_r: tel.cue_peak_r,
    lane_progress: Array.from({ length: NUM_LANES }, (_, i) => tel.lanes[i]?.progress ?? 0),
    lane_peak: Array.from({ length: NUM_LANES }, (_, i) => tel.lanes[i]?.peak_level ?? 0),
    cue_preview_position_sec: tel.cue_preview_position_sec,
    track_preview_playing: tel.track_preview_playing,
    track_preview_position_sec: tel.track_preview_position_sec,
  });
}

export const liveMeters = {
  master: masterSource as MeterSource,
  lanes: laneSources as readonly MeterSource[],

  getClockSnapshot: (): ClockSnapshot => latestClock,
  subscribeClock(cb: (snap: ClockSnapshot) => void): () => void {
    clockListeners.add(cb);
    return () => clockListeners.delete(cb);
  },

  getLimiterGrDb: (): number => latestLimiterGrDb,
  subscribeLimiterGr(cb: (grDb: number) => void): () => void {
    limiterGrListeners.add(cb);
    return () => limiterGrListeners.delete(cb);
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

  getLaneProgress: (laneIdx: number): number => latestLaneProgress[laneIdx] ?? 0,
  getLaneProgressSample: (laneIdx: number): { progress: number; atMs: number } => ({
    progress: latestLaneProgress[laneIdx] ?? 0,
    atMs: latestLaneProgressAtMs[laneIdx] ?? 0,
  }),
  subscribeLaneProgress(
    laneIdx: number,
    cb: (progress: number, atMs: number) => void
  ): () => void {
    const set = laneProgressListeners[laneIdx];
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
