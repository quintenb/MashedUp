import { NUM_LANES, SLOTS_PER_LANE, type LibraryRowDto, type LoopDto } from "@/types";

export type LibraryDragPayload =
  | {
      kind: "track";
      row: LibraryRowDto;
      isReady: boolean;
      isIngesting: boolean;
    }
  | {
      kind: "loop";
      loop: LoopDto;
    };

export interface DropSlotTarget {
  lane: number;
  slot: number;
}

export interface ActiveLibraryDrag {
  payload: LibraryDragPayload;
  pointerX: number;
  pointerY: number;
  hoverLane: number | null;
  hoverSlot: DropSlotTarget | null;
}

/**
 * Hit-test the pointer coordinates against rendered Sample Bank lanes and loop pads.
 * Works reliably in Tauri v2 macOS WKWebView without relying on HTML5 DnD events.
 */
export function hitTestLaneDropTarget(
  clientX: number,
  clientY: number,
  payload: LibraryDragPayload
): { hoverLane: number | null; hoverSlot: DropSlotTarget | null } {
  const el = document.elementFromPoint(clientX, clientY);
  if (!el) return { hoverLane: null, hoverSlot: null };

  const laneEl = el.closest<HTMLElement>("[data-drop-lane]");
  const rawLane = laneEl ? Number(laneEl.dataset.dropLane) : Number.NaN;
  if (!Number.isInteger(rawLane) || rawLane < 0 || rawLane >= NUM_LANES) {
    return { hoverLane: null, hoverSlot: null };
  }

  if (payload.kind === "loop") {
    const slotEl = el.closest<HTMLElement>("[data-drop-slot]");
    if (slotEl) {
      const rawSlot = Number(slotEl.dataset.dropSlot);
      if (Number.isInteger(rawSlot) && rawSlot >= 0 && rawSlot < SLOTS_PER_LANE) {
        return {
          hoverLane: rawLane,
          hoverSlot: { lane: rawLane, slot: rawSlot },
        };
      }
    }
  }

  return { hoverLane: rawLane, hoverSlot: null };
}
