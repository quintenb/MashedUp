import {
  LANES_PER_BLOCK,
  NUM_LANES,
  SLOTS_PER_LANE,
  SLOTS_PER_PAGE,
  canonicalizeActiveStems,
  normalizeStemType,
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

export type SongLoadGroupingMode = "prep-lanes" | "color";

export interface SongColorLoadPlan {
  placements: PlannedSamplePlacement[];
  skipped: number;
  lanesUsed: number[];
  expandToLaneCount: VisibleLaneCount | null;
  colorGroupCount: number;
  groupingMode: SongLoadGroupingMode;
}

const STEM_SORT_RANK: Record<StemType, number> = {
  drums: 0,
  instrumental: 1,
  vocals: 2,
};

function isValidPrepSlot(value: number | null | undefined): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 0;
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

function buildActivePageSlotIndices(startSlot: number): number[] {
  const clampedStart =
    Number.isInteger(startSlot) && startSlot >= 0 && startSlot < SLOTS_PER_LANE ? startSlot : 0;
  const startPage = Math.floor(clampedStart / SLOTS_PER_PAGE);
  const startOffsetInPage = clampedStart % SLOTS_PER_PAGE;
  const pageBase = startPage * SLOTS_PER_PAGE;
  const pageEnd = Math.min(SLOTS_PER_LANE, pageBase + SLOTS_PER_PAGE);
  const pageLen = pageEnd - pageBase;

  const order: number[] = [];
  for (let i = 0; i < pageLen; i++) {
    order.push(pageBase + ((startOffsetInPage + i) % pageLen));
  }
  return order;
}

function buildOtherPagesSlotIndices(startSlot: number): number[] {
  const clampedStart =
    Number.isInteger(startSlot) && startSlot >= 0 && startSlot < SLOTS_PER_LANE ? startSlot : 0;
  const pageCount = Math.ceil(SLOTS_PER_LANE / SLOTS_PER_PAGE);
  const startPage = Math.floor(clampedStart / SLOTS_PER_PAGE);

  const order: number[] = [];
  for (let pageOffset = 1; pageOffset < pageCount; pageOffset++) {
    const page = (startPage + pageOffset) % pageCount;
    const pageBase = page * SLOTS_PER_PAGE;
    const pageEnd = Math.min(SLOTS_PER_LANE, pageBase + SLOTS_PER_PAGE);
    for (let slotIdx = pageBase; slotIdx < pageEnd; slotIdx++) {
      order.push(slotIdx);
    }
  }
  return order;
}

interface PrepLaneGroup {
  prepLane: number;
  samples: LoopDto[];
}

/**
 * Mirrors PrepEditorView's `buildPrepSlotLayout` so every sample resolves to
 * the exact Prep Mode slot & column (0..LANES_PER_BLOCK - 1) shown in Prep Mode.
 * Returns null if no sample has an explicit `prep_slot` assigned.
 */
function buildPrepLaneGroups(samples: readonly LoopDto[]): PrepLaneGroup[] | null {
  if (!samples.some((s) => isValidPrepSlot(s.prep_slot))) {
    return null;
  }

  const loopBySlot = new Map<number, LoopDto>();
  const unassigned: LoopDto[] = [];

  for (const sample of samples) {
    if (isValidPrepSlot(sample.prep_slot) && !loopBySlot.has(sample.prep_slot)) {
      loopBySlot.set(sample.prep_slot, sample);
    } else {
      unassigned.push(sample);
    }
  }

  unassigned.sort((a, b) => {
    const stemDiff =
      (STEM_SORT_RANK[normalizeStemType(a.stem_type)] ?? 9) -
      (STEM_SORT_RANK[normalizeStemType(b.stem_type)] ?? 9);
    if (stemDiff !== 0) return stemDiff;
    if (a.slot_order !== b.slot_order) return a.slot_order - b.slot_order;
    return a.id.localeCompare(b.id);
  });

  let cursor = 0;
  for (const sample of unassigned) {
    while (loopBySlot.has(cursor)) cursor++;
    loopBySlot.set(cursor, sample);
    cursor++;
  }

  const byPrepLane: { slotIdx: number; sample: LoopDto }[][] = Array.from(
    { length: LANES_PER_BLOCK },
    () => []
  );

  for (const [slotIdx, sample] of loopBySlot.entries()) {
    const prepLane = slotIdx % LANES_PER_BLOCK;
    byPrepLane[prepLane].push({ slotIdx, sample });
  }

  const groups: PrepLaneGroup[] = [];
  for (let prepLane = 0; prepLane < LANES_PER_BLOCK; prepLane++) {
    const entries = byPrepLane[prepLane];
    if (entries.length === 0) continue;
    entries.sort((a, b) => a.slotIdx - b.slotIdx);
    groups.push({
      prepLane,
      samples: entries.map((e) => e.sample),
    });
  }

  return groups;
}

/**
 * Plan placement for loading all samples of a song into the Sample Bank.
 *
 * - When samples have Prep Mode slot assignments (`prep_slot`), respects the
 *   4-column Prep Mode lanes (`prep_slot % 4`) aligned to the target 4-lane block.
 * - Otherwise groups samples by resolved accent color so each color gets its own lane.
 * - Always exhausts available slots on the active page (e.g. Page 1) across
 *   currently visible lanes before spilling onto another page (e.g. Page 2),
 *   and exhausts currently visible lanes before expanding into hidden lanes.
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
      groupingMode: "color",
    };
  }

  // 1. Snapshot current slot occupancy & uniform lane color across all 16 lanes.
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

  const activePageSlotsForLane = (laneIdx: number): number[] =>
    buildActivePageSlotIndices(laneStartSlot(laneIdx));

  const otherPageSlotsForLane = (laneIdx: number): number[] =>
    buildOtherPagesSlotIndices(laneStartSlot(laneIdx));

  const countFreeInSlots = (laneIdx: number, slots: readonly number[]): number => {
    let free = 0;
    for (const slotIdx of slots) {
      if (!occupied[laneIdx][slotIdx]) free++;
    }
    return free;
  };

  const countFreeOnActivePage = (laneIdx: number): number =>
    countFreeInSlots(laneIdx, activePageSlotsForLane(laneIdx));

  const countFreeOnOtherPages = (laneIdx: number): number =>
    countFreeInSlots(laneIdx, otherPageSlotsForLane(laneIdx));

  const placements: PlannedSamplePlacement[] = [];
  const lanesUsedSet = new Set<number>();

  const placeIntoLane = (
    laneIdx: number,
    groupSamples: readonly LoopDto[],
    cursor: number,
    slotOrder: readonly number[]
  ): number => {
    let nextCursor = cursor;
    for (const slotIdx of slotOrder) {
      if (nextCursor >= groupSamples.length) break;
      if (occupied[laneIdx][slotIdx]) continue;
      occupied[laneIdx][slotIdx] = true;
      const sample = groupSamples[nextCursor];
      placements.push({
        lane: laneIdx,
        slot: slotIdx,
        sample,
        color: resolveLoopColorKey(sample),
      });
      lanesUsedSet.add(laneIdx);
      nextCursor++;
    }
    return nextCursor;
  };

  // 2. If samples have Prep Mode slot assignments, respect their 4-column Prep lanes.
  const prepGroups = buildPrepLaneGroups(samples);
  if (prepGroups !== null) {
    const cursors = prepGroups.map(() => 0);
    const primaryClaimedLanes = new Set<number>();
    const claimedLanes = new Set<number>();

    const visibleBlockCount = Math.ceil(visibleLimit / LANES_PER_BLOCK);
    const totalBlockCount = Math.ceil(laneCount / LANES_PER_BLOCK);
    const targetBlockIdx = Math.floor(safeTargetLane / LANES_PER_BLOCK);

    const visibleBlockOrder: number[] = [];
    if (visibleBlockCount > 0) {
      const startBlock = targetBlockIdx < visibleBlockCount ? targetBlockIdx : 0;
      for (let offset = 0; offset < visibleBlockCount; offset++) {
        visibleBlockOrder.push((startBlock + offset) % visibleBlockCount);
      }
    }
    const hiddenBlockOrder: number[] = [];
    for (let b = visibleBlockCount; b < totalBlockCount; b++) {
      hiddenBlockOrder.push(b);
    }

    const pickFallbackLane = (
      pool: readonly number[],
      countFree: (laneIdx: number) => number,
      preferEmpty: boolean
    ): number | null => {
      if (preferEmpty) {
        for (const laneIdx of pool) {
          if (!claimedLanes.has(laneIdx) && isCompletelyEmpty(laneIdx) && countFree(laneIdx) > 0) {
            return laneIdx;
          }
        }
      }

      let bestUnclaimed: number | null = null;
      let bestUnclaimedFree = 0;
      for (const laneIdx of pool) {
        if (claimedLanes.has(laneIdx)) continue;
        const free = countFree(laneIdx);
        if (free > bestUnclaimedFree) {
          bestUnclaimedFree = free;
          bestUnclaimed = laneIdx;
        }
      }
      if (bestUnclaimed !== null) return bestUnclaimed;

      let bestOverflow: number | null = null;
      let bestOverflowFree = 0;
      for (const laneIdx of pool) {
        if (primaryClaimedLanes.has(laneIdx)) continue;
        const free = countFree(laneIdx);
        if (free > bestOverflowFree) {
          bestOverflowFree = free;
          bestOverflow = laneIdx;
        }
      }
      if (bestOverflow !== null) return bestOverflow;

      let bestAny: number | null = null;
      let bestAnyFree = 0;
      for (const laneIdx of pool) {
        const free = countFree(laneIdx);
        if (free > bestAnyFree) {
          bestAnyFree = free;
          bestAny = laneIdx;
        }
      }
      return bestAny;
    };

    const runPrepPass = (
      blockOrder: readonly number[],
      fallbackPool: readonly number[],
      maxLaneExclusive: number,
      getSlots: (laneIdx: number) => number[],
      countFree: (laneIdx: number) => number,
      preferEmptyFallback: boolean
    ) => {
      // a) Align each Prep Lane (0..3) to the matching column in each block.
      for (const blockIdx of blockOrder) {
        for (let i = 0; i < prepGroups.length; i++) {
          const group = prepGroups[i];
          if (cursors[i] >= group.samples.length) continue;
          const laneIdx = blockIdx * LANES_PER_BLOCK + group.prepLane;
          if (laneIdx >= maxLaneExclusive) continue;
          const before = cursors[i];
          cursors[i] = placeIntoLane(laneIdx, group.samples, cursors[i], getSlots(laneIdx));
          if (cursors[i] > before) {
            primaryClaimedLanes.add(laneIdx);
            claimedLanes.add(laneIdx);
          }
        }
      }

      // b) Any leftover samples spill to other lanes in this pool/page before
      //    advancing to the next page or hidden lanes.
      for (let i = 0; i < prepGroups.length; i++) {
        const group = prepGroups[i];
        while (cursors[i] < group.samples.length) {
          const laneIdx = pickFallbackLane(fallbackPool, countFree, preferEmptyFallback);
          if (laneIdx === null) break;
          const before = cursors[i];
          cursors[i] = placeIntoLane(laneIdx, group.samples, cursors[i], getSlots(laneIdx));
          if (cursors[i] === before) break;
          claimedLanes.add(laneIdx);
        }
      }
    };

    // Pass 1: Active page of visible lanes (e.g. Page 1) — always filled before Page 2.
    runPrepPass(
      visibleBlockOrder,
      visibleOrderFromTarget,
      visibleLimit,
      activePageSlotsForLane,
      countFreeOnActivePage,
      true
    );

    // Pass 2: Other page of visible lanes (e.g. Page 2) — only if active page is full.
    runPrepPass(
      visibleBlockOrder,
      visibleOrderFromTarget,
      visibleLimit,
      otherPageSlotsForLane,
      countFreeOnOtherPages,
      false
    );

    // Pass 3: Active page of hidden lanes — only if all visible lanes are completely full.
    if (hiddenOrder.length > 0) {
      runPrepPass(
        hiddenBlockOrder,
        hiddenOrder,
        laneCount,
        activePageSlotsForLane,
        countFreeOnActivePage,
        true
      );

      // Pass 4: Other page of hidden lanes — last resort.
      runPrepPass(
        hiddenBlockOrder,
        hiddenOrder,
        laneCount,
        otherPageSlotsForLane,
        countFreeOnOtherPages,
        false
      );
    }

    let skipped = 0;
    for (let i = 0; i < prepGroups.length; i++) {
      skipped += prepGroups[i].samples.length - cursors[i];
    }

    const lanesUsed = Array.from(lanesUsedSet).sort((a, b) => a - b);
    const maxLaneUsed = lanesUsed.length > 0 ? lanesUsed[lanesUsed.length - 1] : -1;
    const expandToLaneCount: VisibleLaneCount | null =
      maxLaneUsed >= visibleLaneCount ? roundUpVisibleLaneCount(maxLaneUsed + 1) : null;

    return {
      placements,
      skipped,
      lanesUsed,
      expandToLaneCount,
      colorGroupCount: prepGroups.length,
      groupingMode: "prep-lanes",
    };
  }

  // 3. Fallback (no explicit Prep Mode slot assignments): group by resolved accent color,
  //    still exhausting active-page slots across visible lanes before touching other pages.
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

  const targetLaneIsVisible = safeTargetLane < visibleLimit;
  const targetLaneWasEmpty = targetLaneIsVisible && isCompletelyEmpty(safeTargetLane);
  const targetLaneUniformColor =
    targetLaneIsVisible && !targetLaneWasEmpty ? initialUniformColor[safeTargetLane] : null;

  const otherEmptyVisibleLaneCount = visibleOrderFromTarget.filter(
    (laneIdx) => laneIdx !== safeTargetLane && isCompletelyEmpty(laneIdx)
  ).length;
  const preferEmptyVisibleLanes =
    targetLaneWasEmpty && 1 + otherEmptyVisibleLaneCount >= colorGroups.length;

  const visibleUniformColors = new Set<string>();
  for (const laneIdx of visibleOrderFromTarget) {
    const c = initialUniformColor[laneIdx];
    if (c !== null && (countFreeOnActivePage(laneIdx) > 0 || countFreeOnOtherPages(laneIdx) > 0)) {
      visibleUniformColors.add(c);
    }
  }

  let orderedGroups = colorGroups;
  if (colorGroups.length > 1 && !preferEmptyVisibleLanes) {
    if (targetLaneWasEmpty) {
      const [firstGroup, ...restGroups] = colorGroups;
      const matchingRest = restGroups.filter((g) => visibleUniformColors.has(g.color));
      const unmatchedRest = restGroups.filter((g) => !visibleUniformColors.has(g.color));
      orderedGroups = [firstGroup, ...matchingRest, ...unmatchedRest];
    } else {
      const matching = colorGroups.filter((g) => visibleUniformColors.has(g.color));
      const unmatched = colorGroups.filter((g) => !visibleUniformColors.has(g.color));
      orderedGroups = [...matching, ...unmatched];
    }
  }

  const cursors = orderedGroups.map(() => 0);
  const groupClaimedLanes: number[][] = orderedGroups.map(() => []);

  const pickColorLaneInPool = (
    pool: readonly number[],
    claimedSet: ReadonlySet<number>,
    color: string,
    neededCount: number,
    preferEmptyBeforeMatching: boolean,
    countFree: (laneIdx: number) => number
  ): number | null => {
    const pickMatching = (): number | null => {
      let bestLane: number | null = null;
      let bestFree = 0;
      for (const laneIdx of pool) {
        if (claimedSet.has(laneIdx) || initialUniformColor[laneIdx] !== color) continue;
        const free = countFree(laneIdx);
        if (free >= neededCount) return laneIdx;
        if (free > bestFree) {
          bestFree = free;
          bestLane = laneIdx;
        }
      }
      return bestLane;
    };

    const pickEmpty = (): number | null => {
      for (const laneIdx of pool) {
        if (!claimedSet.has(laneIdx) && isCompletelyEmpty(laneIdx) && countFree(laneIdx) > 0) {
          return laneIdx;
        }
      }
      return null;
    };

    if (preferEmptyBeforeMatching) {
      const emptyLane = pickEmpty();
      if (emptyLane !== null) return emptyLane;
      const matching = pickMatching();
      if (matching !== null) return matching;
    } else {
      const matching = pickMatching();
      if (matching !== null) return matching;
      const emptyLane = pickEmpty();
      if (emptyLane !== null) return emptyLane;
    }

    let bestUnclaimed: number | null = null;
    let bestUnclaimedFree = 0;
    for (const laneIdx of pool) {
      if (claimedSet.has(laneIdx)) continue;
      const free = countFree(laneIdx);
      if (free > bestUnclaimedFree) {
        bestUnclaimedFree = free;
        bestUnclaimed = laneIdx;
      }
    }
    if (bestUnclaimed !== null) return bestUnclaimed;

    let bestAny: number | null = null;
    let bestAnyFree = 0;
    for (const laneIdx of pool) {
      const free = countFree(laneIdx);
      if (free > bestAnyFree) {
        bestAnyFree = free;
        bestAny = laneIdx;
      }
    }
    return bestAny;
  };

  const runColorActivePagePass = (
    pool: readonly number[],
    allowTargetShortcut: boolean,
    preferEmptyBeforeMatching: boolean
  ) => {
    const claimedOnPage = new Set<number>();

    // Round 1: give every color group its primary lane on the active page first.
    for (let groupIdx = 0; groupIdx < orderedGroups.length; groupIdx++) {
      const group = orderedGroups[groupIdx];
      if (cursors[groupIdx] >= group.samples.length) continue;
      const remaining = group.samples.length - cursors[groupIdx];

      let laneIdx: number | null = null;
      if (
        allowTargetShortcut &&
        groupIdx === 0 &&
        targetLaneWasEmpty &&
        !claimedOnPage.has(safeTargetLane) &&
        countFreeOnActivePage(safeTargetLane) > 0
      ) {
        laneIdx = safeTargetLane;
      } else if (
        allowTargetShortcut &&
        targetLaneUniformColor === group.color &&
        !claimedOnPage.has(safeTargetLane) &&
        countFreeOnActivePage(safeTargetLane) > 0
      ) {
        laneIdx = safeTargetLane;
      } else {
        laneIdx = pickColorLaneInPool(
          pool,
          claimedOnPage,
          group.color,
          remaining,
          preferEmptyBeforeMatching,
          countFreeOnActivePage
        );
      }

      if (laneIdx === null) continue;
      const before = cursors[groupIdx];
      cursors[groupIdx] = placeIntoLane(
        laneIdx,
        group.samples,
        cursors[groupIdx],
        activePageSlotsForLane(laneIdx)
      );
      if (cursors[groupIdx] > before) {
        claimedOnPage.add(laneIdx);
        if (!groupClaimedLanes[groupIdx].includes(laneIdx)) {
          groupClaimedLanes[groupIdx].push(laneIdx);
        }
      }
    }

    // Round 2: overflow remaining samples into other active-page lanes in this pool
    // before ever touching Page 2.
    for (let groupIdx = 0; groupIdx < orderedGroups.length; groupIdx++) {
      const group = orderedGroups[groupIdx];
      while (cursors[groupIdx] < group.samples.length) {
        const remaining = group.samples.length - cursors[groupIdx];
        const laneIdx = pickColorLaneInPool(
          pool,
          claimedOnPage,
          group.color,
          remaining,
          false,
          countFreeOnActivePage
        );
        if (laneIdx === null) break;
        const before = cursors[groupIdx];
        cursors[groupIdx] = placeIntoLane(
          laneIdx,
          group.samples,
          cursors[groupIdx],
          activePageSlotsForLane(laneIdx)
        );
        if (cursors[groupIdx] === before) break;
        claimedOnPage.add(laneIdx);
        if (!groupClaimedLanes[groupIdx].includes(laneIdx)) {
          groupClaimedLanes[groupIdx].push(laneIdx);
        }
      }
    }
  };

  const runColorOtherPagePass = (pool: readonly number[]) => {
    const poolSet = new Set(pool);
    const claimedOnOtherPage = new Set<number>();

    // First try lanes already claimed by the same color group (keeping colors together on Page 2).
    for (let groupIdx = 0; groupIdx < orderedGroups.length; groupIdx++) {
      const group = orderedGroups[groupIdx];
      for (const laneIdx of groupClaimedLanes[groupIdx]) {
        if (cursors[groupIdx] >= group.samples.length) break;
        if (!poolSet.has(laneIdx) || countFreeOnOtherPages(laneIdx) === 0) continue;
        const before = cursors[groupIdx];
        cursors[groupIdx] = placeIntoLane(
          laneIdx,
          group.samples,
          cursors[groupIdx],
          otherPageSlotsForLane(laneIdx)
        );
        if (cursors[groupIdx] > before) {
          claimedOnOtherPage.add(laneIdx);
        }
      }
    }

    // Then fill remaining other-page slots in this pool.
    for (let groupIdx = 0; groupIdx < orderedGroups.length; groupIdx++) {
      const group = orderedGroups[groupIdx];
      while (cursors[groupIdx] < group.samples.length) {
        const remaining = group.samples.length - cursors[groupIdx];
        const laneIdx = pickColorLaneInPool(
          pool,
          claimedOnOtherPage,
          group.color,
          remaining,
          false,
          countFreeOnOtherPages
        );
        if (laneIdx === null) break;
        const before = cursors[groupIdx];
        cursors[groupIdx] = placeIntoLane(
          laneIdx,
          group.samples,
          cursors[groupIdx],
          otherPageSlotsForLane(laneIdx)
        );
        if (cursors[groupIdx] === before) break;
        claimedOnOtherPage.add(laneIdx);
      }
    }
  };

  // Pass 1: Active page of visible lanes.
  runColorActivePagePass(visibleOrderFromTarget, true, preferEmptyVisibleLanes);

  // Pass 2: Other page of visible lanes (only once all visible active-page slots are full).
  runColorOtherPagePass(visibleOrderFromTarget);

  // Pass 3 & 4: Hidden lanes (active page first, then other page).
  if (hiddenOrder.length > 0) {
    runColorActivePagePass(hiddenOrder, false, true);
    runColorOtherPagePass(hiddenOrder);
  }

  let skipped = 0;
  for (let i = 0; i < orderedGroups.length; i++) {
    skipped += orderedGroups[i].samples.length - cursors[i];
  }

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
    groupingMode: "color",
  };
}
