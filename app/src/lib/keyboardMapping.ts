import { SLOTS_PER_PAGE, type LaneLayoutVariant, type VisibleLaneCount } from "@/types";

export type KeyboardMappingMode = "sequential" | "grid" | "lanes";

export interface KeySpec {
  code: string;
  label: string;
}

export interface KeyboardMappingConfig {
  enabled: boolean;
  showBadges: boolean;
  mode: KeyboardMappingMode;
  /** Map from `${lane}:${rowInPage}` to a `KeyboardEvent.code`, or `null` if explicitly unbound. */
  customBindings: Record<string, string | null>;
}

export interface PadKeyBinding {
  lane: number;
  rowInPage: number;
  code: string;
  label: string;
  isCustom: boolean;
}

export interface SampleKeyMap {
  byCode: ReadonlyMap<string, PadKeyBinding>;
  byPad: ReadonlyMap<string, PadKeyBinding>;
}

/**
 * Primary sequential key order starting with QWERTYUIOP, continuing across
 * the home row, bottom row, and number row (36 clean alphanumeric keys).
 */
export const SEQUENTIAL_KEYS: readonly KeySpec[] = [
  // Top letter row: Q W E R T Y U I O P (10)
  { code: "KeyQ", label: "Q" },
  { code: "KeyW", label: "W" },
  { code: "KeyE", label: "E" },
  { code: "KeyR", label: "R" },
  { code: "KeyT", label: "T" },
  { code: "KeyY", label: "Y" },
  { code: "KeyU", label: "U" },
  { code: "KeyI", label: "I" },
  { code: "KeyO", label: "O" },
  { code: "KeyP", label: "P" },
  // Home row: A S D F G H J K L (9)
  { code: "KeyA", label: "A" },
  { code: "KeyS", label: "S" },
  { code: "KeyD", label: "D" },
  { code: "KeyF", label: "F" },
  { code: "KeyG", label: "G" },
  { code: "KeyH", label: "H" },
  { code: "KeyJ", label: "J" },
  { code: "KeyK", label: "K" },
  { code: "KeyL", label: "L" },
  // Bottom row: Z X C V B N M (7)
  { code: "KeyZ", label: "Z" },
  { code: "KeyX", label: "X" },
  { code: "KeyC", label: "C" },
  { code: "KeyV", label: "V" },
  { code: "KeyB", label: "B" },
  { code: "KeyN", label: "N" },
  { code: "KeyM", label: "M" },
  // Number row: 1 2 3 4 5 6 7 8 9 0 (10)
  { code: "Digit1", label: "1" },
  { code: "Digit2", label: "2" },
  { code: "Digit3", label: "3" },
  { code: "Digit4", label: "4" },
  { code: "Digit5", label: "5" },
  { code: "Digit6", label: "6" },
  { code: "Digit7", label: "7" },
  { code: "Digit8", label: "8" },
  { code: "Digit9", label: "9" },
  { code: "Digit0", label: "0" },
];

/**
 * Row-aligned physical grid keys: each pad row (0..3) matches the physical
 * keyboard rows top-to-bottom (1..0, Q..P, A..;, Z../).
 */
export const GRID_ROW_KEYS: readonly (readonly KeySpec[])[] = [
  [
    { code: "Digit1", label: "1" },
    { code: "Digit2", label: "2" },
    { code: "Digit3", label: "3" },
    { code: "Digit4", label: "4" },
    { code: "Digit5", label: "5" },
    { code: "Digit6", label: "6" },
    { code: "Digit7", label: "7" },
    { code: "Digit8", label: "8" },
    { code: "Digit9", label: "9" },
    { code: "Digit0", label: "0" },
    { code: "Minus", label: "-" },
    { code: "Equal", label: "=" },
  ],
  [
    { code: "KeyQ", label: "Q" },
    { code: "KeyW", label: "W" },
    { code: "KeyE", label: "E" },
    { code: "KeyR", label: "R" },
    { code: "KeyT", label: "T" },
    { code: "KeyY", label: "Y" },
    { code: "KeyU", label: "U" },
    { code: "KeyI", label: "I" },
    { code: "KeyO", label: "O" },
    { code: "KeyP", label: "P" },
    { code: "BracketLeft", label: "[" },
    { code: "BracketRight", label: "]" },
  ],
  [
    { code: "KeyA", label: "A" },
    { code: "KeyS", label: "S" },
    { code: "KeyD", label: "D" },
    { code: "KeyF", label: "F" },
    { code: "KeyG", label: "G" },
    { code: "KeyH", label: "H" },
    { code: "KeyJ", label: "J" },
    { code: "KeyK", label: "K" },
    { code: "KeyL", label: "L" },
    { code: "Semicolon", label: ";" },
    { code: "Quote", label: "'" },
  ],
  [
    { code: "KeyZ", label: "Z" },
    { code: "KeyX", label: "X" },
    { code: "KeyC", label: "C" },
    { code: "KeyV", label: "V" },
    { code: "KeyB", label: "B" },
    { code: "KeyN", label: "N" },
    { code: "KeyM", label: "M" },
    { code: "Comma", label: "," },
    { code: "Period", label: "." },
    { code: "Slash", label: "/" },
  ],
];

const EXTRA_CODE_LABELS: Record<string, string> = {
  Minus: "-",
  Equal: "=",
  BracketLeft: "[",
  BracketRight: "]",
  Backslash: "\\",
  Semicolon: ";",
  Quote: "'",
  Comma: ",",
  Period: ".",
  Slash: "/",
  Backquote: "`",
  NumpadAdd: "Num+",
  NumpadSubtract: "Num-",
  NumpadMultiply: "Num*",
  NumpadDivide: "Num/",
  NumpadDecimal: "Num.",
};

export function padCoordKey(lane: number, rowInPage: number): string {
  return `${lane}:${rowInPage}`;
}

export function formatKeyCodeLabel(code: string): string {
  if (code.startsWith("Key") && code.length === 4) {
    return code.slice(3).toUpperCase();
  }
  if (code.startsWith("Digit") && code.length === 6) {
    return code.slice(5);
  }
  if (code.startsWith("Numpad") && code.length === 7 && /\d/.test(code[6])) {
    return `N${code[6]}`;
  }
  return EXTRA_CODE_LABELS[code] ?? code;
}

export function isBindableKeyCode(code: string): boolean {
  if (/^Key[A-Z]$/.test(code)) return true;
  if (/^Digit[0-9]$/.test(code)) return true;
  if (/^Numpad[0-9]$/.test(code)) return true;
  return code in EXTRA_CODE_LABELS;
}

function generateDefaultBindings(
  visibleLaneCount: VisibleLaneCount,
  layout: LaneLayoutVariant,
  mode: KeyboardMappingMode
): PadKeyBinding[] {
  const bindings: PadKeyBinding[] = [];

  if (mode === "grid") {
    for (let row = 0; row < SLOTS_PER_PAGE; row++) {
      const rowKeys = GRID_ROW_KEYS[row];
      if (!rowKeys) continue;
      const limit = Math.min(visibleLaneCount, rowKeys.length);
      for (let lane = 0; lane < limit; lane++) {
        const spec = rowKeys[lane];
        bindings.push({
          lane,
          rowInPage: row,
          code: spec.code,
          label: spec.label,
          isCustom: false,
        });
      }
    }
    return bindings;
  }

  if (mode === "lanes") {
    let keyIdx = 0;
    for (let lane = 0; lane < visibleLaneCount; lane++) {
      for (let row = 0; row < SLOTS_PER_PAGE; row++) {
        const spec = SEQUENTIAL_KEYS[keyIdx++];
        if (!spec) return bindings;
        bindings.push({
          lane,
          rowInPage: row,
          code: spec.code,
          label: spec.label,
          isCustom: false,
        });
      }
    }
    return bindings;
  }

  // Default: "sequential" — left-to-right, top-to-bottom starting with QWERTYUIOP...
  // In multi-row (2×6 or 2×8), traverse the top band first so Lanes 1–8 keep identical keys
  // to the 8-lane view, then continue into the bottom band.
  let keyIdx = 0;
  const bands: [number, number][] =
    layout === "multi-row"
      ? [
          [0, visibleLaneCount / 2],
          [visibleLaneCount / 2, visibleLaneCount],
        ]
      : [[0, visibleLaneCount]];

  for (const [startLane, endLane] of bands) {
    for (let row = 0; row < SLOTS_PER_PAGE; row++) {
      for (let lane = startLane; lane < endLane; lane++) {
        const spec = SEQUENTIAL_KEYS[keyIdx++];
        if (!spec) return bindings;
        bindings.push({
          lane,
          rowInPage: row,
          code: spec.code,
          label: spec.label,
          isCustom: false,
        });
      }
    }
  }

  return bindings;
}

export function buildSampleKeyMap(
  visibleLaneCount: VisibleLaneCount,
  layout: LaneLayoutVariant,
  mode: KeyboardMappingMode,
  customBindings: Record<string, string | null>
): SampleKeyMap {
  const byCode = new Map<string, PadKeyBinding>();
  const byPad = new Map<string, PadKeyBinding>();

  const defaults = generateDefaultBindings(visibleLaneCount, layout, mode);

  // Collect keys explicitly claimed by custom bindings for visible pads
  const claimedCodes = new Set<string>();
  const validCustomEntries: { lane: number; rowInPage: number; padKey: string; code: string }[] =
    [];

  for (const [padKey, code] of Object.entries(customBindings)) {
    const [laneStr, rowStr] = padKey.split(":");
    const lane = Number(laneStr);
    const rowInPage = Number(rowStr);
    if (
      !Number.isInteger(lane) ||
      !Number.isInteger(rowInPage) ||
      lane < 0 ||
      lane >= visibleLaneCount ||
      rowInPage < 0 ||
      rowInPage >= SLOTS_PER_PAGE
    ) {
      continue;
    }
    if (typeof code === "string" && isBindableKeyCode(code)) {
      claimedCodes.add(code);
      validCustomEntries.push({ lane, rowInPage, padKey, code });
    }
  }

  // Place defaults that aren't overridden or stolen by a custom binding
  for (const b of defaults) {
    const padKey = padCoordKey(b.lane, b.rowInPage);
    if (padKey in customBindings) continue;
    if (claimedCodes.has(b.code)) continue;
    if (byCode.has(b.code)) continue;
    byCode.set(b.code, b);
    byPad.set(padKey, b);
  }

  // Apply custom overrides (last write wins if duplicate codes existed in storage)
  for (const entry of validCustomEntries) {
    const existingForCode = byCode.get(entry.code);
    if (existingForCode) {
      byPad.delete(padCoordKey(existingForCode.lane, existingForCode.rowInPage));
    }
    const binding: PadKeyBinding = {
      lane: entry.lane,
      rowInPage: entry.rowInPage,
      code: entry.code,
      label: formatKeyCodeLabel(entry.code),
      isCustom: true,
    };
    byCode.set(entry.code, binding);
    byPad.set(entry.padKey, binding);
  }

  return { byCode, byPad };
}

const KEYBOARD_CONFIG_STORAGE_KEY = "mashedup.keyboardMapping.v1";

export const DEFAULT_KEYBOARD_MAPPING_CONFIG: KeyboardMappingConfig = {
  enabled: true,
  showBadges: true,
  mode: "sequential",
  customBindings: {},
};

function isKeyboardMappingMode(v: unknown): v is KeyboardMappingMode {
  return v === "sequential" || v === "grid" || v === "lanes";
}

export function readKeyboardMappingConfig(): KeyboardMappingConfig {
  try {
    const raw = window.localStorage.getItem(KEYBOARD_CONFIG_STORAGE_KEY);
    if (!raw) return DEFAULT_KEYBOARD_MAPPING_CONFIG;
    const parsed = JSON.parse(raw) as Partial<KeyboardMappingConfig> | null;
    if (!parsed || typeof parsed !== "object") return DEFAULT_KEYBOARD_MAPPING_CONFIG;

    const customBindings: Record<string, string | null> = {};
    if (parsed.customBindings && typeof parsed.customBindings === "object") {
      for (const [k, v] of Object.entries(parsed.customBindings)) {
        if (/^\d+:[0-3]$/.test(k) && (v === null || (typeof v === "string" && isBindableKeyCode(v)))) {
          customBindings[k] = v;
        }
      }
    }

    return {
      enabled: typeof parsed.enabled === "boolean" ? parsed.enabled : true,
      showBadges: typeof parsed.showBadges === "boolean" ? parsed.showBadges : true,
      mode: isKeyboardMappingMode(parsed.mode) ? parsed.mode : "sequential",
      customBindings,
    };
  } catch {
    return DEFAULT_KEYBOARD_MAPPING_CONFIG;
  }
}

export function saveKeyboardMappingConfig(config: KeyboardMappingConfig): void {
  try {
    window.localStorage.setItem(KEYBOARD_CONFIG_STORAGE_KEY, JSON.stringify(config));
  } catch {
    // Ignore storage errors
  }
}
