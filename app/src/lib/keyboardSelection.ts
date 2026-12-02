import {
  SLOTS_PER_PAGE,
  type BlockPageState,
  type FolderNodeDto,
  type LaneLayoutVariant,
  type SlotPickerTarget,
  type StemType,
  type VisibleLaneCount,
} from "@/types";

export type ArrowDirection = "up" | "down" | "left" | "right";

export type StemShortcutAction =
  | { kind: "toggle"; stem: StemType }
  | { kind: "solo"; stem: StemType }
  | { kind: "full_mix" };

export function parseArrowDirection(key: string): ArrowDirection | null {
  switch (key) {
    case "ArrowUp":
      return "up";
    case "ArrowDown":
      return "down";
    case "ArrowLeft":
      return "left";
    case "ArrowRight":
      return "right";
    default:
      return null;
  }
}

function getVisibleSlotForLaneRow(
  lane: number,
  rowInPage: number,
  blockPages: readonly BlockPageState[]
): number {
  const blockIdx = Math.floor(lane / 4);
  const page = blockPages[blockIdx]?.page ?? 0;
  const clampedRow = Math.max(0, Math.min(SLOTS_PER_PAGE - 1, rowInPage));
  return page * SLOTS_PER_PAGE + clampedRow;
}

/**
 * Keep an existing selected slot aligned to the currently visible lanes and active block page.
 */
export function syncSelectedSlotToVisibleGrid(
  current: SlotPickerTarget,
  visibleLaneCount: VisibleLaneCount,
  blockPages: readonly BlockPageState[]
): SlotPickerTarget {
  const lane = Math.max(0, Math.min(visibleLaneCount - 1, current.lane));
  const rowInPage = ((current.slot % SLOTS_PER_PAGE) + SLOTS_PER_PAGE) % SLOTS_PER_PAGE;
  const slot = getVisibleSlotForLaneRow(lane, rowInPage, blockPages);
  if (lane === current.lane && slot === current.slot) {
    return current;
  }
  return { lane, slot };
}

/**
 * Step the keyboard slot selection cursor across the visible Sample Bank grid.
 *
 * - If nothing is selected yet, starts at Lane 1, Row 1 on its currently visible page.
 * - In `single-row` (4/8 lanes) and `strip` (12×1 / 16×1), Left/Right moves across lanes and
 *   Up/Down moves across the 4 rows on the visible page.
 * - In `multi-row` (2×6 or 2×8), Up/Down smoothly crosses between the top and bottom lane bands.
 */
export function stepSelectedSlot(
  current: SlotPickerTarget | null,
  direction: ArrowDirection,
  visibleLaneCount: VisibleLaneCount,
  layout: LaneLayoutVariant,
  blockPages: readonly BlockPageState[]
): SlotPickerTarget {
  if (!current) {
    return {
      lane: 0,
      slot: getVisibleSlotForLaneRow(0, 0, blockPages),
    };
  }

  const synced = syncSelectedSlotToVisibleGrid(current, visibleLaneCount, blockPages);
  const lane = synced.lane;
  const rowInPage = synced.slot % SLOTS_PER_PAGE;

  if (layout === "multi-row") {
    const bandSize = visibleLaneCount / 2;
    let band = lane < bandSize ? 0 : 1;
    let col = lane % bandSize;
    let nextRow = rowInPage;

    if (direction === "left") {
      col = Math.max(0, col - 1);
    } else if (direction === "right") {
      col = Math.min(bandSize - 1, col + 1);
    } else if (direction === "up") {
      if (nextRow > 0) {
        nextRow -= 1;
      } else if (band === 1) {
        band = 0;
        nextRow = SLOTS_PER_PAGE - 1;
      }
    } else if (direction === "down") {
      if (nextRow < SLOTS_PER_PAGE - 1) {
        nextRow += 1;
      } else if (band === 0) {
        band = 1;
        nextRow = 0;
      }
    }

    const nextLane = band * bandSize + col;
    return {
      lane: nextLane,
      slot: getVisibleSlotForLaneRow(nextLane, nextRow, blockPages),
    };
  }

  let nextLane = lane;
  let nextRow = rowInPage;

  if (direction === "left") {
    nextLane = Math.max(0, lane - 1);
  } else if (direction === "right") {
    nextLane = Math.min(visibleLaneCount - 1, lane + 1);
  } else if (direction === "up") {
    nextRow = Math.max(0, rowInPage - 1);
  } else if (direction === "down") {
    nextRow = Math.min(SLOTS_PER_PAGE - 1, rowInPage + 1);
  }

  return {
    lane: nextLane,
    slot: getVisibleSlotForLaneRow(nextLane, nextRow, blockPages),
  };
}

/**
 * Map a keyboard event (while a sample slot is selected) to a stem lane toggle/solo/full-mix action.
 *
 * - `1` / `Numpad1` / `D` -> Drums (Alt to solo)
 * - `2` / `Numpad2` / `I` -> Instrumental (Alt to solo)
 * - `3` / `Numpad3` / `V` -> Vocals (Alt to solo)
 * - `4` / `Numpad4` -> Full Mix (all available stems on)
 */
export function resolveStemShortcutAction(e: Pick<
  KeyboardEvent,
  "code" | "metaKey" | "ctrlKey" | "shiftKey" | "altKey"
>): StemShortcutAction | null {
  if (e.metaKey || e.ctrlKey || e.shiftKey) return null;

  const mode = e.altKey ? "solo" : "toggle";
  switch (e.code) {
    case "Digit1":
    case "Numpad1":
    case "KeyD":
      return { kind: mode, stem: "drums" };
    case "Digit2":
    case "Numpad2":
    case "KeyI":
      return { kind: mode, stem: "instrumental" };
    case "Digit3":
    case "Numpad3":
    case "KeyV":
      return { kind: mode, stem: "vocals" };
    case "Digit4":
    case "Numpad4":
      return e.altKey ? null : { kind: "full_mix" };
    default:
      return null;
  }
}

export const STEM_SHORTCUT_KEYS: Record<StemType, { digit: string; letter: string }> = {
  drums: { digit: "1", letter: "D" },
  instrumental: { digit: "2", letter: "I" },
  vocals: { digit: "3", letter: "V" },
};

/**
 * Step a 1D list selection index safely.
 * If nothing is selected yet (`currentIdx < 0`), starts at index 0 (or last item when stepping up from none).
 */
export function stepListIndex(currentIdx: number, delta: number, length: number): number {
  if (length <= 0) return -1;
  if (currentIdx < 0) {
    return delta < 0 ? length - 1 : 0;
  }
  return Math.max(0, Math.min(length - 1, currentIdx + delta));
}

/**
 * Step a 2D card grid selection index (e.g. responsive 1/2/3-column sample picker grid).
 * Reports `exitedLeft: true` when pressing Left on the leftmost column of any row.
 */
export function stepGridIndex(
  currentIdx: number,
  direction: ArrowDirection,
  length: number,
  columns: number
): { index: number; exitedLeft: boolean } {
  if (length <= 0) return { index: -1, exitedLeft: direction === "left" };
  const cols = Math.max(1, Math.floor(columns));
  const cur = currentIdx < 0 ? 0 : Math.max(0, Math.min(length - 1, currentIdx));

  if (direction === "left") {
    if (cur % cols === 0) {
      return { index: cur, exitedLeft: true };
    }
    return { index: cur - 1, exitedLeft: false };
  }
  if (direction === "right") {
    return { index: Math.min(length - 1, cur + 1), exitedLeft: false };
  }
  if (direction === "up") {
    return { index: cur - cols >= 0 ? cur - cols : cur, exitedLeft: false };
  }
  // direction === "down"
  if (cur + cols < length) {
    return { index: cur + cols, exitedLeft: false };
  }
  const curRow = Math.floor(cur / cols);
  const lastRow = Math.floor((length - 1) / cols);
  if (curRow < lastRow) {
    return { index: length - 1, exitedLeft: false };
  }
  return { index: cur, exitedLeft: false };
}

/**
 * Flatten an expanded folder tree into its visible top-to-bottom order for sidebar arrow navigation.
 */
export function flattenFolderTree(
  roots: readonly FolderNodeDto[],
  expanded: ReadonlySet<string>,
  childrenMap: Readonly<Record<string, FolderNodeDto[]>>
): FolderNodeDto[] {
  const out: FolderNodeDto[] = [];
  const visit = (nodes: readonly FolderNodeDto[]) => {
    for (const node of nodes) {
      out.push(node);
      if (expanded.has(node.path)) {
        const kids = childrenMap[node.path];
        if (kids && kids.length > 0) {
          visit(kids);
        }
      }
    }
  };
  visit(roots);
  return out;
}

/**
 * Scroll a fixed-row-height virtualized container so `index` is fully visible below any sticky header.
 */
export function scrollVirtualIndexIntoView(
  container: HTMLElement | null,
  index: number,
  rowHeight: number,
  stickyHeaderHeight = 0
): void {
  if (!container || index < 0 || rowHeight <= 0) return;
  const rowTop = index * rowHeight;
  const rowBottom = rowTop + rowHeight;
  const visibleHeight = Math.max(rowHeight, container.clientHeight - stickyHeaderHeight);
  if (rowTop < container.scrollTop) {
    container.scrollTop = rowTop;
  } else if (rowBottom > container.scrollTop + visibleHeight) {
    container.scrollTop = Math.max(0, rowBottom - visibleHeight);
  }
}

