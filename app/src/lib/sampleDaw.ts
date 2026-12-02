import {
  STEM_META,
  canonicalizeActiveStems,
  normalizeStemType,
  type DawClip,
  type DawClipSourceKind,
  type DawLane,
  type LoopDto,
  type SampleArrangement,
  type SlotSnapshot,
  type StemType,
} from "@/types";

export const DAW_LANE_COUNT = 4;

export const DAW_LANE_DEFAULT_COLORS = [
  "#38bdf8", // Lane 1 - Sky
  "#a855f7", // Lane 2 - Purple
  "#f59e0b", // Lane 3 - Amber
  "#10b981", // Lane 4 - Emerald
] as const;

export const DAW_SNAP_OPTIONS: { value: number; label: string }[] = [
  { value: 0, label: "Off" },
  { value: 0.0625, label: "1/16" },
  { value: 0.125, label: "1/8" },
  { value: 0.25, label: "1/4" },
  { value: 0.5, label: "1/2" },
  { value: 1, label: "1 Beat" },
  { value: 4, label: "1 Bar" },
];

export const DAW_LENGTH_OPTIONS: { beats: number; label: string }[] = [
  { beats: 4, label: "1 Bar" },
  { beats: 8, label: "2 Bars" },
  { beats: 16, label: "4 Bars" },
  { beats: 32, label: "8 Bars" },
  { beats: 64, label: "16 Bars" },
];

export function createDawClipId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return `clip_${crypto.randomUUID().slice(0, 10)}`;
  }
  return `clip_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 8)}`;
}

export function createDefaultLanes(): DawLane[] {
  return Array.from({ length: DAW_LANE_COUNT }, (_, i) => ({
    index: i,
    name: `Lane ${i + 1}`,
    volume: 1.0,
    muted: false,
    solo: false,
    color: DAW_LANE_DEFAULT_COLORS[i],
  }));
}

export function normalizeArrangement(raw: SampleArrangement): SampleArrangement {
  const lanes: DawLane[] = Array.from({ length: DAW_LANE_COUNT }, (_, i) => {
    const found = raw.lanes?.find((l) => l.index === i);
    return found
      ? {
          index: i,
          name: found.name?.trim() || `Lane ${i + 1}`,
          volume: Number.isFinite(found.volume) ? Math.max(0, Math.min(1.5, found.volume)) : 1.0,
          muted: Boolean(found.muted),
          solo: Boolean(found.solo),
          color: found.color ?? DAW_LANE_DEFAULT_COLORS[i],
        }
      : {
          index: i,
          name: `Lane ${i + 1}`,
          volume: 1.0,
          muted: false,
          solo: false,
          color: DAW_LANE_DEFAULT_COLORS[i],
        };
  });

  const clips: DawClip[] = (raw.clips ?? []).map((c) => ({
    ...c,
    lane: Math.max(0, Math.min(DAW_LANE_COUNT - 1, Math.round(c.lane ?? 0))),
    active_stems: canonicalizeActiveStems("instrumental", c.active_stems),
    gain: Number.isFinite(c.gain) ? Math.max(0, Math.min(2.0, c.gain)) : 1.0,
    fade_in_beats: Number.isFinite(c.fade_in_beats) ? Math.max(0, c.fade_in_beats) : 0,
    fade_out_beats: Number.isFinite(c.fade_out_beats) ? Math.max(0, c.fade_out_beats) : 0,
    pitch_semitones: Number.isFinite(c.pitch_semitones)
      ? Math.max(-12, Math.min(12, Math.round(c.pitch_semitones)))
      : 0,
    reverse: Boolean(c.reverse),
    muted: Boolean(c.muted),
  }));

  return {
    version: raw.version || 1,
    bpm: Number.isFinite(raw.bpm) ? Math.max(40, Math.min(240, raw.bpm)) : 124,
    length_beats: Number.isFinite(raw.length_beats)
      ? Math.max(1, Math.min(256, raw.length_beats))
      : 16,
    snap_beats: Number.isFinite(raw.snap_beats) ? Math.max(0, raw.snap_beats) : 0.25,
    lanes,
    clips,
    origin: raw.origin ?? null,
  };
}

/** Build the default 4-lane arrangement when opening a sample for the first time (Sample on Lane 1, Lanes 2-4 free). */
export function buildInitialArrangement(params: {
  loopId: string;
  trackId: string | null;
  dbLoop: LoopDto | null;
  slot: SlotSnapshot | null;
  fallbackBpm: number;
  beatCount: number;
  activeStems: StemType[];
  label: string;
}): SampleArrangement {
  const { loopId, trackId, dbLoop, slot, fallbackBpm, beatCount, activeStems, label } = params;

  if (dbLoop?.arrangement_json) {
    try {
      const parsed = JSON.parse(dbLoop.arrangement_json) as SampleArrangement;
      if (parsed && Array.isArray(parsed.clips)) {
        return normalizeArrangement(parsed);
      }
    } catch {
      // Fall through to fresh initial arrangement
    }
  }

  const bpm = Math.max(
    40,
    Math.min(
      240,
      dbLoop?.bpm ?? dbLoop?.bpm_override ?? dbLoop?.track_bpm ?? slot?.bpm ?? fallbackBpm ?? 124
    )
  );
  const safeBeats = Math.max(1, Number.isFinite(beatCount) ? beatCount : 16);
  const stems = canonicalizeActiveStems(
    normalizeStemType(slot?.stem_type ?? dbLoop?.stem_type ?? "instrumental"),
    activeStems
  );

  const mainClip: DawClip = {
    id: createDawClipId(),
    lane: 0,
    label: label || "Sample",
    source_kind: "self",
    source_loop_id: loopId,
    source_track_id: trackId,
    source_start_beat: 0,
    source_total_beats: safeBeats,
    source_bpm: bpm,
    timeline_start_beat: 0,
    duration_beats: safeBeats,
    active_stems: stems,
    gain: 1.0,
    fade_in_beats: 0,
    fade_out_beats: 0,
    pitch_semitones: 0,
    reverse: false,
    muted: false,
    color: dbLoop?.color ?? slot?.color ?? null,
  };

  return {
    version: 1,
    bpm: Math.round(bpm * 10) / 10,
    length_beats: safeBeats,
    snap_beats: 0.25,
    lanes: createDefaultLanes(),
    clips: [mainClip],
    // Leave origin null so the backend's authoritative ensure_origin_snapshot / origin_meta.json
    // always supplies the real clip_offset_sec and origin metadata.
    origin: null,
  };
}

/**
 * Parse `{ bpm, length_beats }` from a persisted `arrangement_json`, matching the backend's
 * `synthesized_arrangement_grid` bounds (bpm in [40, 240], length_beats >= 0.25).
 */
export function parseArrangementMeta(
  arrangementJson: string | null | undefined
): { bpm: number; length_beats: number } | null {
  if (!arrangementJson) return null;
  try {
    const parsed = JSON.parse(arrangementJson) as Partial<SampleArrangement>;
    const bpm = parsed?.bpm;
    const lengthBeats = parsed?.length_beats;
    if (
      typeof bpm !== "number" ||
      !Number.isFinite(bpm) ||
      bpm < 40 ||
      bpm > 240 ||
      typeof lengthBeats !== "number" ||
      !Number.isFinite(lengthBeats) ||
      lengthBeats < 0.25
    ) {
      return null;
    }
    return { bpm, length_beats: lengthBeats };
  } catch {
    return null;
  }
}

/** Derive a sample's effective beat count, preferring baked `arrangement_json.length_beats` when present. */
export function getLoopBeatCount(
  lp: Pick<LoopDto, "start_beat" | "end_beat" | "bar_count" | "arrangement_json">
): number {
  const arrMeta = parseArrangementMeta(lp.arrangement_json);
  if (arrMeta) {
    return Math.max(1, arrMeta.length_beats);
  }
  if (lp.end_beat > lp.start_beat) {
    return Math.max(1, lp.end_beat - lp.start_beat);
  }
  return Math.max(1, (lp.bar_count || 4) * 4);
}

export function snapBeat(beat: number, snapBeats: number): number {
  if (!Number.isFinite(beat)) return 0;
  if (!Number.isFinite(snapBeats) || snapBeats <= 0) {
    return Math.round(beat * 64) / 64;
  }
  return Math.round(beat / snapBeats) * snapBeats;
}

export function formatBarBeat(beat: number): string {
  const safe = Math.max(0, Number.isFinite(beat) ? beat : 0);
  const bar = Math.floor(safe / 4) + 1;
  const rem = safe - (bar - 1) * 4;
  const beatNum = Math.floor(rem) + 1;
  const sub = Math.floor((rem - Math.floor(rem)) * 4) + 1;
  return `${bar}.${beatNum}.${sub}`;
}

export function gainToDbString(gain: number): string {
  if (gain <= 0.001) return "-∞ dB";
  const db = 20 * Math.log10(gain);
  if (Math.abs(db) < 0.05) return "0.0 dB";
  return `${db > 0 ? "+" : ""}${db.toFixed(1)} dB`;
}

export function dawSourceKey(
  kind: DawClipSourceKind,
  targetLoopId: string,
  sourceLoopId?: string | null,
  sourceTrackId?: string | null
): string {
  if (kind === "self") return `self:${targetLoopId}`;
  if (kind === "loop") return `loop:${sourceLoopId ?? targetLoopId}`;
  return `track:${sourceTrackId ?? ""}`;
}

/** Split a clip cleanly into two clips at `cutBeat` (timeline coordinate). Returns null if cut is too close to edges. */
export function splitClipAtBeat(clip: DawClip, cutBeat: number): [DawClip, DawClip] | null {
  const minDur = 0.0625;
  const rel = cutBeat - clip.timeline_start_beat;
  if (rel <= minDur || clip.duration_beats - rel <= minDur) {
    return null;
  }

  const leftDur = rel;
  const rightDur = clip.duration_beats - rel;

  // If the clip is reversed, the visual left half corresponds to the later audio segment of the source!
  let leftSrcStart = clip.source_start_beat;
  let rightSrcStart = clip.source_start_beat + leftDur;
  if (clip.reverse) {
    leftSrcStart = clip.source_start_beat + rightDur;
    rightSrcStart = clip.source_start_beat;
  }

  const leftClip: DawClip = {
    ...clip,
    id: clip.id,
    source_start_beat: leftSrcStart,
    duration_beats: leftDur,
    fade_in_beats: Math.min(clip.fade_in_beats, leftDur * 0.5),
    fade_out_beats: 0,
  };

  const rightClip: DawClip = {
    ...clip,
    id: createDawClipId(),
    source_start_beat: rightSrcStart,
    timeline_start_beat: cutBeat,
    duration_beats: rightDur,
    fade_in_beats: 0,
    fade_out_beats: Math.min(clip.fade_out_beats, rightDur * 0.5),
  };

  return [leftClip, rightClip];
}

/**
 * 1-click "Split Stems to Lanes": takes the target clip (or all multi-stem clips on Lane 1)
 * and splits its active stems into dedicated Drums / Instrumental / Vocals clips across Lanes 1–3,
 * leaving Lane 4 free for extra chops & layers.
 */
export function splitStemsToLanes(
  arrangement: SampleArrangement,
  targetClipId: string | null,
  availableStems: readonly StemType[]
): SampleArrangement | null {
  const explicitTarget = targetClipId
    ? arrangement.clips.find((c) => c.id === targetClipId) ?? null
    : null;
  const sourceClip =
    explicitTarget ??
    arrangement.clips.find((c) => c.lane === 0 && c.active_stems.length > 1) ??
    arrangement.clips.find((c) => c.active_stems.length > 1) ??
    arrangement.clips[0];

  if (!sourceClip) return null;

  // Never resurrect muted stems or re-split a clip that already has only 1 active stem.
  if (sourceClip.active_stems.length <= 1) return null;

  const allowedSet = availableStems.length > 0 ? new Set<StemType>(availableStems) : null;
  const stemsToSplit = sourceClip.active_stems.filter((s) => !allowedSet || allowedSet.has(s));

  if (stemsToSplit.length <= 1) return null;

  const otherClips = arrangement.clips.filter((c) => c.id !== sourceClip.id);
  const splitClips: DawClip[] = [];
  let keptSourceId = false;

  stemsToSplit.forEach((st, idx) => {
    const laneIdx = Math.min(DAW_LANE_COUNT - 1, idx);
    const hasOverlappingSameStem = otherClips.some(
      (c) =>
        c.lane === laneIdx &&
        c.source_kind === sourceClip.source_kind &&
        (c.source_loop_id ?? null) === (sourceClip.source_loop_id ?? null) &&
        (c.source_track_id ?? null) === (sourceClip.source_track_id ?? null) &&
        Math.abs(c.timeline_start_beat - sourceClip.timeline_start_beat) < 1e-4 &&
        Math.abs(c.duration_beats - sourceClip.duration_beats) < 1e-4 &&
        Math.abs(c.source_start_beat - sourceClip.source_start_beat) < 1e-4 &&
        c.active_stems.length === 1 &&
        c.active_stems[0] === st
    );
    if (hasOverlappingSameStem) return;

    const meta = STEM_META[st];
    const id = !keptSourceId ? sourceClip.id : createDawClipId();
    keptSourceId = true;
    splitClips.push({
      ...sourceClip,
      id,
      lane: laneIdx,
      label: `${sourceClip.label} · ${meta.short}`,
      active_stems: [st],
      color: null,
    });
  });

  if (splitClips.length === 0) return null;

  const nextLanes = arrangement.lanes.map((lane) => {
    if (lane.index < stemsToSplit.length) {
      const st = stemsToSplit[lane.index];
      return {
        ...lane,
        name: STEM_META[st].label[0] + STEM_META[st].label.slice(1).toLowerCase(),
        color: STEM_META[st].color,
      };
    }
    if (lane.index === 3 && lane.name === "Lane 4") {
      return { ...lane, name: "Chops / Extra" };
    }
    return lane;
  });

  return {
    ...arrangement,
    lanes: nextLanes,
    clips: [...otherClips, ...splitClips],
  };
}
