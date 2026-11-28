import type { SectionDto } from "@/types";
import { findNearestBeat } from "./beatgrid";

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
