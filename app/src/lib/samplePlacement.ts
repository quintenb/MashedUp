import {
  LANES_PER_BLOCK,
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
  const pageCount = Math.ceil(SLOTS_PER_LANE / SLOTS_PER_PAGE);
  const startPage = Math.floor(clampedStart / SLOTS_PER_PAGE);
  const startOffsetInPage = clampedStart % SLOTS_PER_PAGE;

  // Fill remaining slots on the active page first before spilling onto other pages.
  const order: number[] = [];
  for (let pageOffset = 0; pageOffset < pageCount; pageOffset++) {
    const page = (startPage + pageOffset) % pageCount;
    const pageBase = page * SLOTS_PER_PAGE;
    const pageEnd = Math.min(SLOTS_PER_LANE, pageBase + SLOTS_PER_PAGE);
    const pageLen = pageEnd - pageBase;
    const firstOffset = pageOffset === 0 ? startOffsetInPage : 0;
    for (let i = 0; i < pageLen; i++) {
      order.push(pageBase + ((firstOffset + i) % pageLen));
    }
  }
  return order;
}

/**
 * Plan placement for loading all samples of a song into the Sample Bank,
 * grouping samples with the same resolved color into the same lane so each
 * color gets its own lane (e.g. for shared lane color FX / volume / filter).
 *
 * Always fills available spaces in the currently visible lanes before
 * overflowing into hidden lanes (which expands the visible lane count).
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
  const safeTargetSlot =
    Number.isInteger(target.slot) && target.slot >= 0 && target.slot < SLOTS_PER_LANE
      ? target.slot
      : 0;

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

  const laneStartSlot = (laneIdx: number): number => {
    if (laneIdx === safeTargetLane) {
      return safeTargetSlot;
    }
    const blockIdx = Math.floor(laneIdx / LANES_PER_BLOCK);
    const page = blockPages?.[blockIdx]?.page ?? Math.floor(safeTargetSlot / SLOTS_PER_PAGE);
    return page * SLOTS_PER_PAGE;
  };

  const countEmptySlotsOnActivePage = (laneIdx: number): number => {
    const activePage = Math.floor(laneStartSlot(laneIdx) / SLOTS_PER_PAGE);
    const pageStart = activePage * SLOTS_PER_PAGE;
    const pageEnd = Math.min(SLOTS_PER_LANE, pageStart + SLOTS_PER_PAGE);
    let free = 0;
    for (let slotIdx = pageStart; slotIdx < pageEnd; slotIdx++) {
      if (!occupied[laneIdx][slotIdx]) free++;
    }
    return free;
  };

  const claimedLanes = new Set<number>();
  const targetLaneIsVisible = safeTargetLane < visibleLimit;
  const targetLaneWasEmpty = targetLaneIsVisible && isCompletelyEmpty(safeTargetLane);
  const targetLaneUniformColor =
    targetLaneIsVisible && !targetLaneWasEmpty ? initialUniformColor[safeTargetLane] : null;

  const otherEmptyVisibleLaneCount = visibleOrderFromTarget.filter(
    (laneIdx) => laneIdx !== safeTargetLane && isCompletelyEmpty(laneIdx)
  ).length;
  // When the user clicked a completely empty visible lane AND there are enough empty
  // visible lanes for every color group in this song, keep the song together across
  // adjacent empty visible lanes. Otherwise, prefer reusing existing matching-color
  // visible lanes so available spaces fill up cleanly without mixing colors or expanding.
  const preferEmptyVisibleLanes =
    targetLaneWasEmpty && 1 + otherEmptyVisibleLaneCount >= colorGroups.length;

  const visibleUniformColors = new Set<string>();
  for (const laneIdx of visibleOrderFromTarget) {
    const c = initialUniformColor[laneIdx];
    if (c !== null && countEmptySlots(laneIdx) > 0) {
      visibleUniformColors.add(c);
    }
  }

  let orderedGroups = colorGroups;
  if (colorGroups.length > 1 && !preferEmptyVisibleLanes) {
    if (targetLaneWasEmpty) {
      // Keep the first color group first so it lands in the clicked empty lane,
      // then let remaining groups that match existing visible lanes claim theirs
      // before unmatched groups take any remaining empty or fallback visible lane.
      const [firstGroup, ...restGroups] = colorGroups;
      const matchingRest = restGroups.filter((g) => visibleUniformColors.has(g.color));
      const unmatchedRest = restGroups.filter((g) => !visibleUniformColors.has(g.color));
      orderedGroups = [firstGroup, ...matchingRest, ...unmatchedRest];
    } else {
      // Clicked lane already has samples: assign matching-color groups first so an
      // unmatched color never steals a lane whose color matches a later group.
      const matching = colorGroups.filter((g) => visibleUniformColors.has(g.color));
      const unmatched = colorGroups.filter((g) => !visibleUniformColors.has(g.color));
      orderedGroups = [...matching, ...unmatched];
    }
  }

  const pickMatchingOnActivePage = (
    pool: readonly number[],
    color: string,
    neededCount: number
  ): number | null => {
    let bestLane: number | null = null;
    let bestFree = 0;
    for (const laneIdx of pool) {
      if (claimedLanes.has(laneIdx) || initialUniformColor[laneIdx] !== color) continue;
      const freeOnPage = countEmptySlotsOnActivePage(laneIdx);
      if (freeOnPage >= neededCount) return laneIdx;
      if (freeOnPage > bestFree) {
        bestFree = freeOnPage;
        bestLane = laneIdx;
      }
    }
    return bestLane;
  };

  const pickCompletelyEmpty = (pool: readonly number[]): number | null => {
    for (const laneIdx of pool) {
      if (!claimedLanes.has(laneIdx) && isCompletelyEmpty(laneIdx)) {
        return laneIdx;
      }
    }
    return null;
  };

  const pickMatchingAnyPage = (pool: readonly number[], color: string): number | null => {
    for (const laneIdx of pool) {
      if (
        !claimedLanes.has(laneIdx) &&
        initialUniformColor[laneIdx] === color &&
        countEmptySlots(laneIdx) > 0
      ) {
        return laneIdx;
      }
    }
    return null;
  };

  const pickMostFree = (pool: readonly number[], allowClaimed: boolean): number | null => {
    let bestLane: number | null = null;
    let bestFreeOnPage = 0;
    for (const laneIdx of pool) {
      if (!allowClaimed && claimedLanes.has(laneIdx)) continue;
      const freeOnPage = countEmptySlotsOnActivePage(laneIdx);
      if (freeOnPage > bestFreeOnPage) {
        bestFreeOnPage = freeOnPage;
        bestLane = laneIdx;
      }
    }
    if (bestLane !== null) return bestLane;

    let bestFree = 0;
    for (const laneIdx of pool) {
      if (!allowClaimed && claimedLanes.has(laneIdx)) continue;
      const free = countEmptySlots(laneIdx);
      if (free > bestFree) {
        bestFree = free;
        bestLane = laneIdx;
      }
    }
    return bestLane;
  };

  const pickFromPool = (
    pool: readonly number[],
    color: string,
    neededCount: number,
    preferEmptyBeforeMatching: boolean
  ): number | null => {
    if (preferEmptyBeforeMatching) {
      const emptyLane = pickCompletelyEmpty(pool);
      if (emptyLane !== null) return emptyLane;
      const matchingOnPage = pickMatchingOnActivePage(pool, color, neededCount);
      if (matchingOnPage !== null) return matchingOnPage;
    } else {
      const matchingOnPage = pickMatchingOnActivePage(pool, color, neededCount);
      if (matchingOnPage !== null) return matchingOnPage;
      const emptyLane = pickCompletelyEmpty(pool);
      if (emptyLane !== null) return emptyLane;
    }

    const matchingAnyPage = pickMatchingAnyPage(pool, color);
    if (matchingAnyPage !== null) return matchingAnyPage;

    const unclaimedMostFree = pickMostFree(pool, false);
    if (unclaimedMostFree !== null) return unclaimedMostFree;

    return pickMostFree(pool, true);
  };

  const pickLaneForColor = (
    color: string,
    isFirstGroup: boolean,
    neededCount: number
  ): number | null => {
    // 0. Honor the clicked visible lane if it is completely empty (for the first group)
    //    or already holds samples of this exact color with free slots.
    if (isFirstGroup && targetLaneWasEmpty && !claimedLanes.has(safeTargetLane)) {
      return safeTargetLane;
    }
    if (
      targetLaneUniformColor === color &&
      !claimedLanes.has(safeTargetLane) &&
      countEmptySlots(safeTargetLane) > 0
    ) {
      return safeTargetLane;
    }

    // 1. Always exhaust available spaces in currently visible lanes first.
    const visibleLane = pickFromPool(
      visibleOrderFromTarget,
      color,
      neededCount,
      preferEmptyVisibleLanes
    );
    if (visibleLane !== null) {
      return visibleLane;
    }

    // 2. Only overflow into hidden lanes (expanding visible lane count) once all
    //    currently visible lanes have zero empty slots left.
    return pickFromPool(hiddenOrder, color, neededCount, true);
  };

  const placements: PlannedSamplePlacement[] = [];
  const lanesUsedSet = new Set<number>();
  let skipped = 0;

  orderedGroups.forEach((group, groupIdx) => {
    let cursor = 0;
    let firstLaneForGroup = true;

    while (cursor < group.samples.length) {
      const remaining = group.samples.length - cursor;
      const laneIdx = pickLaneForColor(group.color, groupIdx === 0 && firstLaneForGroup, remaining);
      firstLaneForGroup = false;

      if (laneIdx === null) {
        skipped += remaining;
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
