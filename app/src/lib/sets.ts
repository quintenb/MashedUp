import { NUM_LANES, SLOTS_PER_LANE, type MashupSetDto } from "@/types";

export function extractSetSlotIds(lanesState: unknown): (string | null)[][] {
  const normalized: (string | null)[][] = Array.from({ length: NUM_LANES }, () =>
    Array.from({ length: SLOTS_PER_LANE }, () => null)
  );
  if (!Array.isArray(lanesState) || lanesState.length === 0) {
    return normalized;
  }

  // Legacy 4x4x8 deck format: Array[deck][col][slot]
  const first = lanesState[0];
  if (Array.isArray(first) && first.length > 0 && Array.isArray(first[0])) {
    for (let d = 0; d < Math.min(4, lanesState.length); d++) {
      const deck = lanesState[d];
      if (!Array.isArray(deck)) continue;
      for (let c = 0; c < Math.min(4, deck.length); c++) {
        const col = deck[c];
        if (!Array.isArray(col)) continue;
        const laneIdx = d * 4 + c;
        for (let s = 0; s < Math.min(SLOTS_PER_LANE, col.length); s++) {
          normalized[laneIdx][s] = typeof col[s] === "string" ? col[s] : null;
        }
      }
    }
    return normalized;
  }

  // Flat 16x8 format: Array[lane][slot]
  for (let lane = 0; lane < Math.min(NUM_LANES, lanesState.length); lane++) {
    const row = lanesState[lane];
    if (!Array.isArray(row)) continue;
    for (let s = 0; s < Math.min(SLOTS_PER_LANE, row.length); s++) {
      normalized[lane][s] = typeof row[s] === "string" ? row[s] : null;
    }
  }
  return normalized;
}

export function countSetSamples(set: MashupSetDto): number {
  const grid = extractSetSlotIds(set.lanes_state);
  let total = 0;
  for (let l = 0; l < grid.length; l++) {
    for (let s = 0; s < grid[l].length; s++) {
      if (grid[l][s] !== null) total++;
    }
  }
  return total;
}

export function countSetOccupiedLanes(set: MashupSetDto): number {
  const grid = extractSetSlotIds(set.lanes_state);
  let lanes = 0;
  for (let l = 0; l < grid.length; l++) {
    if (grid[l].some((id) => id !== null)) lanes++;
  }
  return lanes;
}

export function getSetLanesSignature(lanesState: unknown): string {
  const grid = extractSetSlotIds(lanesState);
  return grid.map((lane) => lane.map((id) => id ?? "").join(",")).join("|");
}
