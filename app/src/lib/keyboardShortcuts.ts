/**
 * Shared DOM guards for section-scoped keyboard shortcuts (Spacebar, QWERTY pads, etc.).
 *
 * Why these helpers exist instead of naive `instanceof HTMLInputElement` / `querySelector('[role="listbox"]')`:
 * 1. Audio controls (`<Fader>`, `<Knob>`) focus an internal visually-hidden `<input type="range">` on
 *    pointerdown. Treating every `HTMLInputElement` as a text input breaks Spacebar and keyboard
 *    triggers right after adjusting any volume fader or knob.
 * 2. `@base-ui/react/select` sets `forceMount = true` on first focus/open and keeps a hidden, `inert`
 *    `<div role="listbox">` mounted in `document.body` permanently. A naive
 *    `document.querySelector('[role="listbox"]')` matches that closed listbox forever and permanently
 *    disables Spacebar and keyboard shortcuts for the rest of the session.
 */

const NON_TEXT_INPUT_TYPES = new Set([
  "range",
  "checkbox",
  "radio",
  "button",
  "submit",
  "reset",
  "color",
  "file",
  "image",
  "hidden",
]);

/**
 * Returns true when `target` is a text-entry control where Spacebar or single-key shortcuts
 * should not intercept user typing.
 *
 * Non-text `<input>` controls (especially `<input type="range">` used by faders/knobs and
 * `<input type="checkbox">` toggles) return `false`.
 */
export function isTextEntryTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  if (target instanceof HTMLTextAreaElement || target instanceof HTMLSelectElement) {
    return true;
  }
  if (target instanceof HTMLInputElement) {
    const type = (target.type || "text").toLowerCase();
    return !NON_TEXT_INPUT_TYPES.has(type);
  }
  return false;
}

const OVERLAY_SELECTOR =
  '[role="dialog"], [role="alertdialog"], [role="menu"], [role="listbox"]';

function isElementVisiblyOpen(el: HTMLElement): boolean {
  if (!el.isConnected) return false;
  if (
    el.hasAttribute("hidden") ||
    el.hasAttribute("inert") ||
    el.hasAttribute("data-closed") ||
    el.getAttribute("aria-hidden") === "true"
  ) {
    return false;
  }
  if (el.closest('[hidden], [inert], [data-closed], [aria-hidden="true"]')) {
    return false;
  }
  if (el.getClientRects().length === 0) {
    return false;
  }
  const style = window.getComputedStyle(el);
  if (style.display === "none" || style.visibility === "hidden") {
    return false;
  }
  return true;
}

/**
 * Returns true only when a modal dialog, popover, dropdown menu, or select listbox is
 * currently open and visible on screen (ignoring closed/hidden/inert Base UI portals
 * and overlays inside hidden views).
 */
export function hasOpenOverlay(): boolean {
  const nodes = document.querySelectorAll<HTMLElement>(OVERLAY_SELECTOR);
  for (let i = 0; i < nodes.length; i++) {
    if (isElementVisiblyOpen(nodes[i])) {
      return true;
    }
  }
  return false;
}
