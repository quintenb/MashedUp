import type { SectionDto } from "@/types";
import { findNearestBeat } from "./beatgrid";

export const SECTION_TYPES = [
  { value: "intro", label: "Intro", color: "#475569" },
  { value: "verse", label: "Verse", color: "#2563eb" },
  { value: "chorus", label: "Chorus", color: "#9333ea" },
  { value: "drop", label: "Drop", color: "#dc2626" },
  { value: "break", label: "Break", color: "#0d9488" },
  { value: "bridge", label: "Bridge", color: "#d97706" },
  { value: "outro", label: "Outro", color: "#334155" },
] as const;

export type SectionTypeValue = (typeof SECTION_TYPES)[number]["value"];

export const SECTION_COLORS: Record<string, string> = Object.fromEntries(
  SECTION_TYPES.map((t) => [t.value, t.color])
);

export interface SectionInsertPlan {
  mode: "split" | "gap";
  splitIdx: number | null;
  insertIdx: number;
  startBeat: number;
  endBeat: number;
  startSec: number;
  endSec: number;
  snapMode: "bar" | "beat";
}

function round4(n: number): number {
  return Number(n.toFixed(4));
}

export interface SectionBoundaryHandle {
  key: string;
  leftIdx: number | null;
  rightIdx: number | null;
  beat: number;
  sec: number;
}

export function getSectionTimeBounds(
  sec: SectionDto,
  beatTimes: readonly number[],
  trackDurationSec: number
): { startSec: number; endSec: number } {
  const safeDur = Math.max(0, Number.isFinite(trackDurationSec) ? trackDurationSec : 0);
  const rawStart =
    Number.isFinite(sec.start_sec) && sec.start_sec > 0
      ? sec.start_sec
      : (beatTimes[sec.start_beat] ?? (Number.isFinite(sec.start_sec) ? sec.start_sec : 0));
  const startSec = Math.max(0, Math.min(safeDur, rawStart));
  const rawEnd =
    Number.isFinite(sec.end_sec) && sec.end_sec > startSec
      ? sec.end_sec
      : (beatTimes[sec.end_beat] ?? safeDur);
  const endSec = Math.max(startSec, Math.min(safeDur, rawEnd));
  return { startSec, endSec };
}

export function areSectionsContiguous(
  left: SectionDto,
  right: SectionDto,
  beatTimes: readonly number[],
  trackDurationSec: number
): boolean {
  if (beatTimes.length >= 2) {
    if (Math.abs(left.end_beat - right.start_beat) <= 1) {
      return true;
    }
  }
  const leftBounds = getSectionTimeBounds(left, beatTimes, trackDurationSec);
  const rightBounds = getSectionTimeBounds(right, beatTimes, trackDurationSec);
  return Math.abs(leftBounds.endSec - rightBounds.startSec) <= 0.12;
}

export function computeSectionBoundaries(
  sections: readonly SectionDto[],
  beatTimes: readonly number[],
  trackDurationSec: number
): SectionBoundaryHandle[] {
  if (sections.length === 0) return [];
  const handles: SectionBoundaryHandle[] = [];

  const firstBounds = getSectionTimeBounds(sections[0], beatTimes, trackDurationSec);
  handles.push({
    key: "start-0",
    leftIdx: null,
    rightIdx: 0,
    beat: sections[0].start_beat,
    sec: firstBounds.startSec,
  });

  for (let i = 0; i < sections.length - 1; i++) {
    const left = sections[i];
    const right = sections[i + 1];
    const leftBounds = getSectionTimeBounds(left, beatTimes, trackDurationSec);
    const rightBounds = getSectionTimeBounds(right, beatTimes, trackDurationSec);

    if (areSectionsContiguous(left, right, beatTimes, trackDurationSec)) {
      handles.push({
        key: `seam-${i}-${i + 1}`,
        leftIdx: i,
        rightIdx: i + 1,
        beat: right.start_beat,
        sec: rightBounds.startSec,
      });
    } else {
      handles.push({
        key: `end-${i}`,
        leftIdx: i,
        rightIdx: null,
        beat: left.end_beat,
        sec: leftBounds.endSec,
      });
      handles.push({
        key: `start-${i + 1}`,
        leftIdx: null,
        rightIdx: i + 1,
        beat: right.start_beat,
        sec: rightBounds.startSec,
      });
    }
  }

  const lastIdx = sections.length - 1;
  const lastBounds = getSectionTimeBounds(sections[lastIdx], beatTimes, trackDurationSec);
  handles.push({
    key: `end-${lastIdx}`,
    leftIdx: lastIdx,
    rightIdx: null,
    beat: sections[lastIdx].end_beat,
    sec: lastBounds.endSec,
  });

  return handles;
}

/**
 * Find the nearest snapped beat index within `[minBeat, maxBeat]`.
 * When `snapToDownbeats` is true and at least one downbeat falls within `[minBeat, maxBeat]`,
 * snaps to the closest downbeat inside that range; otherwise snaps to the closest beat.
 */
export function findNearestSnappedBeatInRange(
  beatTimes: readonly number[],
  downbeatIndices: readonly number[],
  targetSec: number,
  minBeat: number,
  maxBeat: number,
  snapToDownbeats: boolean
): { beat: number; snapMode: "bar" | "beat" } {
  const maxIdx = Math.max(0, beatTimes.length - 1);
  const lo = Math.max(0, Math.min(maxIdx, minBeat));
  const hi = Math.max(lo, Math.min(maxIdx, maxBeat));

  if (snapToDownbeats && downbeatIndices.length >= 2) {
    let bestBeat = -1;
    let bestDist = Infinity;
    for (let i = 0; i < downbeatIndices.length; i++) {
      const idx = downbeatIndices[i];
      if (idx < lo || idx > hi) continue;
      const t = beatTimes[idx];
      if (t === undefined) continue;
      const dist = Math.abs(targetSec - t);
      if (dist < bestDist) {
        bestDist = dist;
        bestBeat = idx;
      }
    }
    if (bestBeat >= 0) {
      return { beat: bestBeat, snapMode: "bar" };
    }
  }

  const nearest = findNearestBeat(beatTimes, targetSec);
  return {
    beat: Math.max(lo, Math.min(hi, nearest)),
    snapMode: "beat",
  };
}

export function applySectionBoundaryDrag(
  origSections: readonly SectionDto[],
  leftIdx: number | null,
  rightIdx: number | null,
  targetSec: number,
  beatTimes: readonly number[],
  downbeatIndices: readonly number[],
  trackDurationSec: number,
  snapToDownbeats: boolean
): {
  sections: SectionDto[];
  beat: number;
  sec: number;
  snapMode: "bar" | "beat";
} {
  const maxBeat = Math.max(0, beatTimes.length - 1);
  const minBeat =
    leftIdx !== null
      ? origSections[leftIdx].start_beat + 1
      : rightIdx !== null && rightIdx > 0
        ? origSections[rightIdx - 1].end_beat
        : 0;
  const maxAllowedBeat =
    rightIdx !== null
      ? origSections[rightIdx].end_beat - 1
      : leftIdx !== null && leftIdx < origSections.length - 1
        ? origSections[leftIdx + 1].start_beat
        : maxBeat;

  if (beatTimes.length < 2 || minBeat > maxAllowedBeat) {
    const minSec =
      leftIdx !== null
        ? getSectionTimeBounds(origSections[leftIdx], beatTimes, trackDurationSec).startSec + 0.1
        : rightIdx !== null && rightIdx > 0
          ? getSectionTimeBounds(origSections[rightIdx - 1], beatTimes, trackDurationSec).endSec
          : 0;
    const maxSec =
      rightIdx !== null
        ? getSectionTimeBounds(origSections[rightIdx], beatTimes, trackDurationSec).endSec - 0.1
        : leftIdx !== null && leftIdx < origSections.length - 1
          ? getSectionTimeBounds(origSections[leftIdx + 1], beatTimes, trackDurationSec).startSec
          : trackDurationSec;
    const clampedSec = round4(Math.max(minSec, Math.min(maxSec, targetSec)));
    const next = origSections.map((s, idx) => {
      if (idx === leftIdx) return { ...s, end_sec: clampedSec };
      if (idx === rightIdx) return { ...s, start_sec: clampedSec };
      return s;
    });
    const fallbackBeat =
      rightIdx !== null
        ? origSections[rightIdx].start_beat
        : leftIdx !== null
          ? origSections[leftIdx].end_beat
          : 0;
    return { sections: next, beat: fallbackBeat, sec: clampedSec, snapMode: "beat" };
  }

  const snapped = findNearestSnappedBeatInRange(
    beatTimes,
    downbeatIndices,
    targetSec,
    minBeat,
    maxAllowedBeat,
    snapToDownbeats
  );
  const snappedSec = round4(
    Math.max(0, Math.min(trackDurationSec, beatTimes[snapped.beat] ?? targetSec))
  );

  const next = origSections.map((s, idx) => {
    if (idx === leftIdx) {
      return {
        ...s,
        end_beat: snapped.beat,
        end_sec: snappedSec,
      };
    }
    if (idx === rightIdx) {
      return {
        ...s,
        start_beat: snapped.beat,
        start_sec: snappedSec,
      };
    }
    return s;
  });

  return {
    sections: next,
    beat: snapped.beat,
    sec: snappedSec,
    snapMode: snapped.snapMode,
  };
}

export function applySectionMoveDrag(
  origSections: readonly SectionDto[],
  moveIdx: number,
  deltaSec: number,
  beatTimes: readonly number[],
  downbeatIndices: readonly number[],
  trackDurationSec: number,
  snapToDownbeats: boolean
): {
  sections: SectionDto[];
  startBeat: number;
  endBeat: number;
  startSec: number;
  endSec: number;
  snapMode: "bar" | "beat";
} {
  const target = origSections[moveIdx];
  const origBounds = getSectionTimeBounds(target, beatTimes, trackDurationSec);
  const prev = moveIdx > 0 ? origSections[moveIdx - 1] : null;
  const nextSecObj = moveIdx + 1 < origSections.length ? origSections[moveIdx + 1] : null;
  const linkPrev = prev
    ? areSectionsContiguous(prev, target, beatTimes, trackDurationSec)
    : false;
  const linkNext = nextSecObj
    ? areSectionsContiguous(target, nextSecObj, beatTimes, trackDurationSec)
    : false;

  if (beatTimes.length < 2) {
    const span = Math.max(0.1, origBounds.endSec - origBounds.startSec);
    const minStart = prev
      ? linkPrev
        ? getSectionTimeBounds(prev, beatTimes, trackDurationSec).startSec + 0.1
        : getSectionTimeBounds(prev, beatTimes, trackDurationSec).endSec
      : 0;
    const maxEnd = nextSecObj
      ? linkNext
        ? getSectionTimeBounds(nextSecObj, beatTimes, trackDurationSec).endSec - 0.1
        : getSectionTimeBounds(nextSecObj, beatTimes, trackDurationSec).startSec
      : trackDurationSec;
    const maxStart = Math.max(minStart, maxEnd - span);
    const nextStartSec = round4(Math.max(minStart, Math.min(maxStart, origBounds.startSec + deltaSec)));
    const nextEndSec = round4(Math.min(maxEnd, nextStartSec + span));
    const updated = origSections.map((s, idx) => {
      if (idx === moveIdx) return { ...s, start_sec: nextStartSec, end_sec: nextEndSec };
      if (linkPrev && idx === moveIdx - 1) return { ...s, end_sec: nextStartSec };
      if (linkNext && idx === moveIdx + 1) return { ...s, start_sec: nextEndSec };
      return s;
    });
    return {
      sections: updated,
      startBeat: target.start_beat,
      endBeat: target.end_beat,
      startSec: nextStartSec,
      endSec: nextEndSec,
      snapMode: "beat",
    };
  }

  const maxBeat = beatTimes.length - 1;
  const beatSpan = Math.max(1, target.end_beat - target.start_beat);
  const minStartBeat = prev ? (linkPrev ? prev.start_beat + 1 : prev.end_beat) : 0;
  const maxEndBeat = nextSecObj
    ? linkNext
      ? nextSecObj.end_beat - 1
      : nextSecObj.start_beat
    : maxBeat;
  const maxStartBeat = Math.max(minStartBeat, maxEndBeat - beatSpan);

  const desiredStartSec = origBounds.startSec + deltaSec;
  const snapped = findNearestSnappedBeatInRange(
    beatTimes,
    downbeatIndices,
    desiredStartSec,
    minStartBeat,
    maxStartBeat,
    snapToDownbeats
  );
  const nextStartBeat = snapped.beat;
  const nextEndBeat = Math.min(maxEndBeat, Math.max(nextStartBeat + 1, nextStartBeat + beatSpan));
  const nextStartSec = round4(
    Math.max(0, Math.min(trackDurationSec, beatTimes[nextStartBeat] ?? origBounds.startSec))
  );
  const nextEndSec = round4(
    Math.max(nextStartSec, Math.min(trackDurationSec, beatTimes[nextEndBeat] ?? origBounds.endSec))
  );

  const updated = origSections.map((s, idx) => {
    if (idx === moveIdx) {
      return {
        ...s,
        start_beat: nextStartBeat,
        end_beat: nextEndBeat,
        start_sec: nextStartSec,
        end_sec: nextEndSec,
      };
    }
    if (linkPrev && idx === moveIdx - 1) {
      return {
        ...s,
        end_beat: nextStartBeat,
        end_sec: nextStartSec,
      };
    }
    if (linkNext && idx === moveIdx + 1) {
      return {
        ...s,
        start_beat: nextEndBeat,
        start_sec: nextEndSec,
      };
    }
    return s;
  });

  return {
    sections: updated,
    startBeat: nextStartBeat,
    endBeat: nextEndBeat,
    startSec: nextStartSec,
    endSec: nextEndSec,
    snapMode: snapped.snapMode,
  };
}

export function sectionsEqual(a: readonly SectionDto[], b: readonly SectionDto[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (
      a[i].label !== b[i].label ||
      a[i].start_beat !== b[i].start_beat ||
      a[i].end_beat !== b[i].end_beat ||
      Math.abs(a[i].start_sec - b[i].start_sec) > 1e-4 ||
      Math.abs(a[i].end_sec - b[i].end_sec) > 1e-4
    ) {
      return false;
    }
  }
  return true;
}

function titleCaseSectionLabel(raw: string): string {
  const words = raw
    .trim()
    .split(/\s+/)
    .filter(Boolean)
    .map((word) =>
      word
        .split("-")
        .map((part) => (part ? part[0].toUpperCase() + part.slice(1).toLowerCase() : ""))
        .join("-")
    );
  return words.length > 0 ? words.join(" ") : "Section";
}

/**
 * Format numbered section display labels (`Intro`, `Chorus`, `Break 2`, `Bridge`, `Chorus 2`, ...).
 */
export function formatSectionDisplayLabels(sections: readonly SectionDto[]): string[] {
  const counts = new Map<string, number>();
  return sections.map((sec) => {
    const base = (sec.label || "").trim().replace(/\s+\d+$/, "") || "section";
    const key = base.toLowerCase();
    const n = (counts.get(key) ?? 0) + 1;
    counts.set(key, n);
    const pretty = titleCaseSectionLabel(base);
    return n === 1 ? pretty : `${pretty} ${n}`;
  });
}

/**
 * Compute where a new section will be inserted when the user adds one at `targetSec`.
 * - If `targetSec` falls inside an existing section, splits that section at the snapped beat/time
 *   so the new section begins there and extends to the original section's end.
 * - If `targetSec` falls in empty space (before the first section, in a gap, after the last section,
 *   or on a track with no sections), creates a section starting at the snapped beat/time and
 *   extending to the next section's start (or track end).
 */
export function computeSectionInsertPlan(
  origSections: readonly SectionDto[],
  targetSec: number,
  beatTimes: readonly number[],
  downbeatIndices: readonly number[],
  trackDurationSec: number,
  snapToDownbeats: boolean
): SectionInsertPlan | null {
  const safeDur = Math.max(0, Number.isFinite(trackDurationSec) ? trackDurationSec : 0);
  if (safeDur < 0.1) return null;

  const clampedTarget = Math.max(0, Math.min(safeDur, Number.isFinite(targetSec) ? targetSec : 0));
  const bounds = origSections.map((s) => getSectionTimeBounds(s, beatTimes, safeDur));
  const hasBeats = beatTimes.length >= 2;

  let containingIdx = -1;
  for (let i = 0; i < origSections.length; i++) {
    const b = bounds[i];
    const isLast = i === origSections.length - 1;
    if (clampedTarget >= b.startSec && (clampedTarget < b.endSec || (isLast && clampedTarget <= b.endSec))) {
      containingIdx = i;
      break;
    }
  }

  if (containingIdx >= 0) {
    const sec = origSections[containingIdx];
    const { startSec, endSec } = bounds[containingIdx];
    if (hasBeats) {
      if (sec.end_beat - sec.start_beat < 2) return null;
      const snapped = findNearestSnappedBeatInRange(
        beatTimes,
        downbeatIndices,
        clampedTarget,
        sec.start_beat + 1,
        sec.end_beat - 1,
        snapToDownbeats
      );
      const splitSec = round4(
        Math.max(0, Math.min(safeDur, beatTimes[snapped.beat] ?? clampedTarget))
      );
      return {
        mode: "split",
        splitIdx: containingIdx,
        insertIdx: containingIdx + 1,
        startBeat: snapped.beat,
        endBeat: sec.end_beat,
        startSec: splitSec,
        endSec: round4(endSec),
        snapMode: snapped.snapMode,
      };
    }

    if (endSec - startSec < 0.2) return null;
    const splitSec = round4(Math.max(startSec + 0.1, Math.min(endSec - 0.1, clampedTarget)));
    return {
      mode: "split",
      splitIdx: containingIdx,
      insertIdx: containingIdx + 1,
      startBeat: sec.start_beat,
      endBeat: sec.end_beat,
      startSec: splitSec,
      endSec: round4(endSec),
      snapMode: "beat",
    };
  }

  let insertIdx = origSections.length;
  for (let i = 0; i < origSections.length; i++) {
    if (bounds[i].startSec > clampedTarget) {
      insertIdx = i;
      break;
    }
  }

  const prev = insertIdx > 0 ? origSections[insertIdx - 1] : null;
  const next = insertIdx < origSections.length ? origSections[insertIdx] : null;

  if (hasBeats) {
    const maxBeat = beatTimes.length - 1;
    const gapStartBeat = prev ? prev.end_beat : 0;
    const gapEndBeat = next ? next.start_beat : maxBeat;
    if (gapEndBeat - gapStartBeat < 1) return null;

    const snapped = findNearestSnappedBeatInRange(
      beatTimes,
      downbeatIndices,
      clampedTarget,
      gapStartBeat,
      gapEndBeat - 1,
      snapToDownbeats
    );
    const startSec = round4(
      Math.max(0, Math.min(safeDur, beatTimes[snapped.beat] ?? clampedTarget))
    );
    const endSec = next
      ? round4(bounds[insertIdx].startSec)
      : round4(Math.max(startSec, safeDur));
    return {
      mode: "gap",
      splitIdx: null,
      insertIdx,
      startBeat: snapped.beat,
      endBeat: gapEndBeat,
      startSec,
      endSec,
      snapMode: snapped.snapMode,
    };
  }

  const gapStartSec = prev ? bounds[insertIdx - 1].endSec : 0;
  const gapEndSec = next ? bounds[insertIdx].startSec : safeDur;
  if (gapEndSec - gapStartSec < 0.1) return null;

  const startSec = round4(Math.max(gapStartSec, Math.min(gapEndSec - 0.1, clampedTarget)));
  const endSec = round4(gapEndSec);
  return {
    mode: "gap",
    splitIdx: null,
    insertIdx,
    startBeat: 0,
    endBeat: 0,
    startSec,
    endSec,
    snapMode: "beat",
  };
}

export function applySectionInsert(
  origSections: readonly SectionDto[],
  plan: SectionInsertPlan,
  label: string
): SectionDto[] {
  const cleanedLabel = label.trim().toLowerCase() || "section";
  const newSection: SectionDto = {
    label: cleanedLabel,
    start_beat: plan.startBeat,
    end_beat: plan.endBeat,
    start_sec: plan.startSec,
    end_sec: plan.endSec,
  };

  if (plan.mode === "split" && plan.splitIdx !== null && origSections[plan.splitIdx]) {
    const out: SectionDto[] = [];
    for (let i = 0; i < origSections.length; i++) {
      if (i === plan.splitIdx) {
        const orig = origSections[i];
        out.push({
          ...orig,
          end_beat: plan.startBeat,
          end_sec: plan.startSec,
        });
        out.push(newSection);
      } else {
        out.push(origSections[i]);
      }
    }
    return out;
  }

  const out = [...origSections];
  out.splice(Math.max(0, Math.min(out.length, plan.insertIdx)), 0, newSection);
  return out;
}

export function updateSectionLabel(
  origSections: readonly SectionDto[],
  secIdx: number,
  label: string
): SectionDto[] {
  const cleanedLabel = label.trim().toLowerCase() || "section";
  return origSections.map((s, idx) => (idx === secIdx ? { ...s, label: cleanedLabel } : s));
}

export function deleteSectionAtIndex(
  origSections: readonly SectionDto[],
  secIdx: number
): SectionDto[] {
  return origSections.filter((_, idx) => idx !== secIdx);
}
