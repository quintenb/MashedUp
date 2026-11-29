import {
  NUM_LANES,
  SLOTS_PER_LANE,
  SLOTS_PER_PAGE,
  canonicalizeActiveStems,
  resolveSampleAccentColor,
  roundUpVisibleLaneCount,
  type BlockPageState,
  type LaneSnapshot,
  type LoopDto,
  type SlotPickerTarget,
  type SlotSnapshot,
  type StemType,
  type VisibleLaneCount,
} from "@/types";

export interface PlannedSamplePlacement {
  lane: number;
  slot: number;
  sample: LoopDto;
  color: string;
}

export interface SongColorLoadPlan {
  placements: PlannedSamplePlacement[];
  skipped: number;
  lanesUsed: number[];
  expandToLaneCount: VisibleLaneCount | null;
  colorGroupCount: number;
}

export function resolveLoopColorKey(sample: LoopDto): string {
  const activeStems = canonicalizeActiveStems(sample.stem_type, sample.active_stems);
  return resolveSampleAccentColor(activeStems[0] ?? sample.stem_type, sample.color).color.toLowerCase();
}

function resolveSlotColorKey(slot: SlotSnapshot): string {
  const primaryStem: StemType = slot.stem_type ?? "drums";
  const activeStems = canonicalizeActiveStems(primaryStem, slot.active_stems);
  return resolveSampleAccentColor(activeStems[0] ?? primaryStem, slot.color).color.toLowerCase();
}

function buildOrderedSlotIndices(startSlot: number): number[] {
  const clampedStart =
    Number.isInteger(startSlot) && startSlot >= 0 && startSlot < SLOTS_PER_LANE ? startSlot : 0;
  const order: number[] = [];
  for (let offset = 0; offset < SLOTS_PER_LANE; offset++) {
    order.push((clampedStart + offset) % SLOTS_PER_LANE);
  }
  return order;
}

/**
 * Plan placement for loading all samples of a song into the Sample Bank,
 * grouping samples with the same resolved color into the same lane so each
 * color gets its own lane (e.g. for shared lane color FX / volume / filter).
 */
export function planLoadSongSamplesByColor(
  samples: readonly LoopDto[],
  lanes: readonly LaneSnapshot[],
  target: SlotPickerTarget,
  visibleLaneCount: VisibleLaneCount,
  blockPages?: readonly BlockPageState[]
): SongColorLoadPlan {
  if (samples.length === 0) {
    return {
      placements: [],
      skipped: 0,
      lanesUsed: [],
      expandToLaneCount: null,
      colorGroupCount: 0,
    };
  }

  // 1. Group samples by resolved accent color, preserving first-appearance order.
  const groupsByColor = new Map<string, LoopDto[]>();
  for (const sample of samples) {
    const color = resolveLoopColorKey(sample);
    const list = groupsByColor.get(color);
    if (list) {
      list.push(sample);
    } else {
      groupsByColor.set(color, [sample]);
    }
  }
  const colorGroups = Array.from(groupsByColor.entries()).map(([color, groupSamples]) => ({
    color,
    samples: groupSamples,
  }));

  // 2. Snapshot current slot occupancy & uniform lane color across all 16 lanes.
  const laneCount = Math.min(NUM_LANES, Math.max(lanes.length, visibleLaneCount));
  const occupied: boolean[][] = Array.from({ length: laneCount }, (_, laneIdx) => {
    const laneSnap = lanes[laneIdx];
    return Array.from({ length: SLOTS_PER_LANE }, (_, slotIdx) => {
      const slotSnap = laneSnap?.slots.find((s) => s.slot_order === slotIdx);
      return Boolean(slotSnap && slotSnap.state !== "empty");
    });
  });

  const initialUniformColor: (string | null)[] = Array.from({ length: laneCount }, (_, laneIdx) => {
    const laneSnap = lanes[laneIdx];
    if (!laneSnap) return null;
    let uniform: string | null = null;
    for (const s of laneSnap.slots) {
      if (s.state === "empty") continue;
      const c = resolveSlotColorKey(s);
      if (uniform === null) {
        uniform = c;
      } else if (uniform !== c) {
        return null;
      }
    }
    return uniform;
  });

  const isCompletelyEmpty = (laneIdx: number) => occupied[laneIdx].every((used) => !used);
  const countEmptySlots = (laneIdx: number) =>
    occupied[laneIdx].reduce((acc, used) => acc + (used ? 0 : 1), 0);

  const visibleLimit = Math.min(visibleLaneCount, laneCount);
  const safeTargetLane =
    Number.isInteger(target.lane) && target.lane >= 0 && target.lane < laneCount ? target.lane : 0;

  const visibleOrderFromTarget: number[] = [];
  if (visibleLimit > 0) {
    const start = safeTargetLane < visibleLimit ? safeTargetLane : 0;
    for (let offset = 0; offset < visibleLimit; offset++) {
      visibleOrderFromTarget.push((start + offset) % visibleLimit);
    }
  }
  const hiddenOrder: number[] = [];
  for (let i = visibleLimit; i < laneCount; i++) {
    hiddenOrder.push(i);
  }
  const allLanesOrdered = [...visibleOrderFromTarget, ...hiddenOrder];

  const laneStartSlot = (laneIdx: number): number => {
    if (laneIdx === safeTargetLane) {
      return target.slot;
    }
    const blockIdx = Math.floor(laneIdx / 4);
    const page = blockPages?.[blockIdx]?.page ?? Math.floor(target.slot / SLOTS_PER_PAGE);
    return page * SLOTS_PER_PAGE;
  };

  const claimedLanes = new Set<number>();
  const targetLaneWasEmpty = isCompletelyEmpty(safeTargetLane);
  const targetLaneUniformColor = targetLaneWasEmpty ? null : initialUniformColor[safeTargetLane];

  const pickLaneForColor = (color: string, isFirstGroup: boolean): number | null => {
    // Prefer the clicked lane for the first color group if it is completely empty.
    if (isFirstGroup && targetLaneWasEmpty && !claimedLanes.has(safeTargetLane)) {
      return safeTargetLane;
    }

    // If the clicked lane already holds samples of this exact color and has free slots, reuse it.
    if (
      targetLaneUniformColor === color &&
      !claimedLanes.has(safeTargetLane) &&
      countEmptySlots(safeTargetLane) > 0
    ) {
      return safeTargetLane;
    }

    // 1. Prefer a completely empty visible lane (starting from target.lane and wrapping).
    for (const laneIdx of visibleOrderFromTarget) {
      if (!claimedLanes.has(laneIdx) && isCompletelyEmpty(laneIdx)) {
        return laneIdx;
      }
    }

    // 2. Next, a completely empty hidden lane (lanes 9-16 when in 8-lane mode).
    for (const laneIdx of hiddenOrder) {
      if (!claimedLanes.has(laneIdx) && isCompletelyEmpty(laneIdx)) {
        return laneIdx;
      }
    }

    // 3. Fallback when no completely empty lane exists: an unclaimed lane matching this color with free slots.
    for (const laneIdx of allLanesOrdered) {
      if (
        !claimedLanes.has(laneIdx) &&
        initialUniformColor[laneIdx] === color &&
        countEmptySlots(laneIdx) > 0
      ) {
        return laneIdx;
      }
    }

    // 4. Next fallback: unclaimed lane with the most empty slots (visible preferred).
    let bestLane: number | null = null;
    let bestFree = 0;
    for (const laneIdx of visibleOrderFromTarget) {
      if (claimedLanes.has(laneIdx)) continue;
      const free = countEmptySlots(laneIdx);
      if (free > bestFree) {
        bestFree = free;
        bestLane = laneIdx;
      }
    }
    if (bestLane !== null) return bestLane;

    for (const laneIdx of hiddenOrder) {
      if (claimedLanes.has(laneIdx)) continue;
      const free = countEmptySlots(laneIdx);
      if (free > bestFree) {
        bestFree = free;
        bestLane = laneIdx;
      }
    }
    if (bestLane !== null) return bestLane;

    // 5. Last resort: any lane with an empty slot.
    for (const laneIdx of allLanesOrdered) {
      if (countEmptySlots(laneIdx) > 0) {
        return laneIdx;
      }
    }

    return null;
  };

  const placements: PlannedSamplePlacement[] = [];
  const lanesUsedSet = new Set<number>();
  let skipped = 0;

  colorGroups.forEach((group, groupIdx) => {
    let cursor = 0;
    let firstLaneForGroup = true;

    while (cursor < group.samples.length) {
      const laneIdx = pickLaneForColor(group.color, groupIdx === 0 && firstLaneForGroup);
      firstLaneForGroup = false;

      if (laneIdx === null) {
        skipped += group.samples.length - cursor;
        break;
      }

      claimedLanes.add(laneIdx);
      const slotOrder = buildOrderedSlotIndices(laneStartSlot(laneIdx));
      let placedInLane = 0;

      for (const slotIdx of slotOrder) {
        if (cursor >= group.samples.length) break;
        if (occupied[laneIdx][slotIdx]) continue;
        occupied[laneIdx][slotIdx] = true;
        placements.push({
          lane: laneIdx,
          slot: slotIdx,
          sample: group.samples[cursor],
          color: group.color,
        });
        lanesUsedSet.add(laneIdx);
        cursor++;
        placedInLane++;
      }

      if (placedInLane === 0) {
        skipped += group.samples.length - cursor;
        break;
      }
    }
  });

  const lanesUsed = Array.from(lanesUsedSet).sort((a, b) => a - b);
  const maxLaneUsed = lanesUsed.length > 0 ? lanesUsed[lanesUsed.length - 1] : -1;
  const expandToLaneCount: VisibleLaneCount | null =
    maxLaneUsed >= visibleLaneCount ? roundUpVisibleLaneCount(maxLaneUsed + 1) : null;

  return {
    placements,
    skipped,
    lanesUsed,
    expandToLaneCount,
    colorGroupCount: colorGroups.length,
  };
}
