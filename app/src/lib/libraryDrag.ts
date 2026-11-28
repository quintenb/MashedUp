import type { DeckId, LibraryRowDto, LoopDto, StemType } from "@/types";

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
  deck: DeckId;
  stem: StemType;
  slot: number;
}

export interface ActiveLibraryDrag {
  payload: LibraryDragPayload;
  pointerX: number;
  pointerY: number;
  hoverDeck: DeckId | null;
  hoverSlot: DropSlotTarget | null;
}

const VALID_DECKS = new Set<string>(["A", "B", "C", "D"]);
const VALID_STEMS = new Set<string>(["drums", "bass", "melody", "vocals"]);

/**
 * Hit-test the pointer coordinates against rendered RemixDecks and loop pads.
 * Works reliably in Tauri v2 macOS WKWebView without relying on HTML5 DnD events.
 */
export function hitTestDeckDropTarget(
  clientX: number,
  clientY: number,
  payload: LibraryDragPayload
): { hoverDeck: DeckId | null; hoverSlot: DropSlotTarget | null } {
  const el = document.elementFromPoint(clientX, clientY);
  if (!el) return { hoverDeck: null, hoverSlot: null };

  const deckEl = el.closest<HTMLElement>("[data-drop-deck]");
  const rawDeck = deckEl?.dataset.dropDeck;
  if (!rawDeck || !VALID_DECKS.has(rawDeck)) {
    return { hoverDeck: null, hoverSlot: null };
  }
  const hoverDeck = rawDeck as DeckId;

  if (payload.kind === "loop") {
    const slotEl = el.closest<HTMLElement>("[data-drop-slot]");
    if (slotEl) {
      const rawStem = slotEl.dataset.dropStem;
      const rawSlot = Number(slotEl.dataset.dropSlot);
      if (
        rawStem &&
        VALID_STEMS.has(rawStem) &&
        rawStem === payload.loop.stem_type &&
        Number.isInteger(rawSlot) &&
        rawSlot >= 0 &&
        rawSlot < 8
      ) {
        return {
          hoverDeck,
          hoverSlot: {
            deck: hoverDeck,
            stem: rawStem as StemType,
            slot: rawSlot,
          },
        };
      }
    }
  }

  return { hoverDeck, hoverSlot: null };
}
