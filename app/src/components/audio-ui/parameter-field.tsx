import { NumberField } from "@base-ui/react/number-field";
import { cva } from "class-variance-authority";
import {
  type ChangeEvent,
  type KeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type ReactNode,
  type PointerEvent as ReactPointerEvent,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  InputGroup,
  InputGroupAddon,
  InputGroupButton,
  InputGroupInput,
  InputGroupText,
} from "@/components/ui/input-group";
import { cn } from "@/lib/utils";
import { Minus, Plus } from "lucide-react";

const SCRUB_DRAG_THRESHOLD_PX = 3;
const SCRUB_SETTLE_TIMEOUT_MS = 150;

const parameterFieldVariants = cva(
  "w-auto min-w-0 data-[scrubbing]:border-ring data-[scrubbing]:ring-2 data-[scrubbing]:ring-ring/40",
  {
    defaultVariants: { size: "default" },
    variants: {
      size: {
        default: "",
        sm: "h-7 text-xs [&_input]:text-xs [&_input]:font-medium",
      },
    },
  }
);

/** Enter commits what is typed: the field commits when it loses focus. */
function commitOnEnter(event: KeyboardEvent<HTMLInputElement>) {
  if (event.key === "Enter") {
    event.currentTarget.blur();
  }
}

/** How many digits after the point a step needs: 0.01 needs two. */
function decimalsOf(step: number) {
  const text = String(step);
  const point = text.indexOf(".");
  return point < 0 ? 0 : text.length - point - 1;
}

/** Steppers whose steps mean more than minus and plus, such as a zoom's: their names, and glyphs in place of − and +. */
export interface ParameterFieldSteppers {
  decrement: string;
  icons?: { decrement: ReactNode; increment: ReactNode };
  increment: string;
}

export interface ParameterFieldProps {
  className?: string;
  /** The value it starts at, when it keeps its own value. @default min, or 0 */
  defaultValue?: number;
  disabled?: boolean;
  /** How the value is shown and read back, past `precision`: a sign, a percent, grouping (off by default). */
  format?: Intl.NumberFormatOptions;
  /**
   * Writes the value as text of its own, such as a position in bars.beats.16ths,
   * with `parseValue` to read typed text back: the field then keeps the
   * same look, keys and scrubbing, and `format`, `precision` and `steppers`
   * are left aside.
   */
  formatValue?: (value: number) => string;
  /** Keeps the label out of sight: it still names the field. @default false */
  hideLabel?: boolean;
  /** Names the field, shown at its start unless `hideLabel`: drag it to scrub. */
  label: string;
  /** The step of Shift, the Page keys, and a scrub with Shift held. @default step × 10 */
  largeStep?: number;
  max?: number;
  min?: number;
  /** Every change, as a scrub or a step goes; a typed value once it is committed. */
  onValueChange?: (value: number) => void;
  /** A gesture that changed the value ended: a scrub let go, a step, a typed value committed. */
  onValueCommitted?: (value: number) => void;
  /** Reads typed text back, with `formatValue`: `null` keeps the value as it was. */
  parseValue?: (text: string) => number | null;
  /** Digits after the point. @default as many as `step` has, or as `format` says when it is given */
  precision?: number;
  /**
   * Which way a drag on the label or the unit moves the value: sideways
   * (right is more) or up and down (up is more). `false` for no scrubbing.
   * @default "horizontal"
   */
  scrub?: "horizontal" | "vertical" | false;
  /** Pixels of drag per step when scrubbing. @default 4 */
  scrubSensitivity?: number;
  /** What the field shows at its start, when the label is longer than the room: "Start" for "Clip start". @default label */
  shortLabel?: string;
  /** "sm" for a dense panel. @default "default" */
  size?: "default" | "sm";
  /** The step of Alt, and of a scrub with Alt held. @default step ÷ 10 */
  smallStep?: number;
  /** @default 1 */
  step?: number;
  /** Adds a decrement and an increment button either side, named "Decrease" and "Increase" and the label, or as given. @default false */
  steppers?: boolean | ParameterFieldSteppers;
  /** Tooltip text shown on hover. */
  title?: string;
  /** The unit after the value, such as "dB", "Hz" or "BPM": drag it to scrub. */
  unit?: ReactNode;
  /** The value, when it is held outside. */
  value?: number;
}

interface ScrubDragState {
  changed: boolean;
  lastX: number;
  lastY: number;
  moved: boolean;
  origin: "addon" | "input";
  pointerId: number;
  startX: number;
  startY: number;
}

interface UseParameterScrubOptions {
  clamp: (next: number) => number;
  digits?: number;
  disabled: boolean;
  isControlled: boolean;
  largeStep: number;
  onCommit: (value: number) => void;
  onStepValue: (next: number) => void;
  scrub: "horizontal" | "vertical" | false;
  scrubSensitivity: number;
  smallStep: number;
  step: number;
  value: number;
}

/**
 * Reliable click-and-drag scrubbing using pointer capture + `clientX`/`clientY`
 * deltas (avoiding WebKit's zeroed `movementX`/`movementY` on `pointermove`).
 * Supports dragging anywhere on the field (label, value, or unit) while still
 * allowing a plain click (< 3px move) to focus and select the input for typing.
 */
function useParameterScrub({
  clamp,
  digits,
  disabled,
  isControlled,
  largeStep,
  onCommit,
  onStepValue,
  scrub,
  scrubSensitivity,
  smallStep,
  step,
  value,
}: UseParameterScrubOptions) {
  const inputRef = useRef<HTMLInputElement | null>(null);
  const [isEditing, setIsEditing] = useState(false);
  const [isScrubbing, setIsScrubbing] = useState(false);
  const [scrubValue, setScrubValue] = useState<number | null>(null);

  const isScrubbingRef = useRef(false);
  const pendingValueRef = useRef<number | null>(null);
  const settleTimerRef = useRef<number | null>(null);
  const latestRef = useRef(value);
  const remainderRef = useRef(0);
  const dragRef = useRef<ScrubDragState | null>(null);
  const savedBodyStyleRef = useRef<{
    cursor: string;
    userSelect: string;
  } | null>(null);

  if (!isScrubbingRef.current && pendingValueRef.current === null) {
    latestRef.current = value;
  }

  const clearSettleTimer = useCallback(() => {
    if (settleTimerRef.current !== null) {
      window.clearTimeout(settleTimerRef.current);
      settleTimerRef.current = null;
    }
  }, []);

  const applyBodyScrubStyle = useCallback(
    (direction: "horizontal" | "vertical") => {
      if (typeof document === "undefined" || savedBodyStyleRef.current) {
        return;
      }
      savedBodyStyleRef.current = {
        cursor: document.body.style.cursor,
        userSelect: document.body.style.userSelect,
      };
      document.body.style.cursor =
        direction === "vertical" ? "ns-resize" : "ew-resize";
      document.body.style.userSelect = "none";
    },
    []
  );

  const restoreBodyScrubStyle = useCallback(() => {
    if (typeof document === "undefined" || !savedBodyStyleRef.current) {
      return;
    }
    document.body.style.cursor = savedBodyStyleRef.current.cursor;
    document.body.style.userSelect = savedBodyStyleRef.current.userSelect;
    savedBodyStyleRef.current = null;
  }, []);

  // Once the controlled value catches up to the released scrub value, clear the optimistic hold.
  useEffect(() => {
    if (
      !isScrubbingRef.current &&
      pendingValueRef.current !== null &&
      Math.abs(value - pendingValueRef.current) < 1e-6
    ) {
      clearSettleTimer();
      pendingValueRef.current = null;
      setScrubValue(null);
    }
  }, [clearSettleTimer, value]);

  useEffect(() => {
    return () => {
      clearSettleTimer();
      restoreBodyScrubStyle();
    };
  }, [clearSettleTimer, restoreBodyScrubStyle]);

  const startDrag = useCallback(
    (event: ReactPointerEvent<HTMLElement>, origin: "addon" | "input") => {
      if (!scrub || disabled || event.button !== 0) {
        return;
      }
      const input = inputRef.current;
      if (origin === "input" && input && document.activeElement === input) {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      if (origin === "addon" && input && document.activeElement === input) {
        input.blur();
      }
      clearSettleTimer();
      remainderRef.current = 0;
      dragRef.current = {
        changed: false,
        lastX: event.clientX,
        lastY: event.clientY,
        moved: false,
        origin,
        pointerId: event.pointerId,
        startX: event.clientX,
        startY: event.clientY,
      };
      try {
        event.currentTarget.setPointerCapture(event.pointerId);
      } catch {
        // Ignore capture errors on synthetic events.
      }
    },
    [clearSettleTimer, disabled, scrub]
  );

  const moveDrag = useCallback(
    (event: ReactPointerEvent<HTMLElement>) => {
      const drag = dragRef.current;
      if (!drag || drag.pointerId !== event.pointerId || !scrub) {
        return;
      }
      if (!drag.moved) {
        const dist =
          scrub === "vertical"
            ? Math.abs(event.clientY - drag.startY)
            : Math.abs(event.clientX - drag.startX);
        if (dist < SCRUB_DRAG_THRESHOLD_PX) {
          return;
        }
        drag.moved = true;
        drag.lastX = event.clientX;
        drag.lastY = event.clientY;
        isScrubbingRef.current = true;
        pendingValueRef.current = null;
        setIsScrubbing(true);
        setScrubValue(latestRef.current);
        applyBodyScrubStyle(scrub);
        return;
      }

      const moved =
        scrub === "vertical"
          ? drag.lastY - event.clientY
          : event.clientX - drag.lastX;
      drag.lastX = event.clientX;
      drag.lastY = event.clientY;
      remainderRef.current += moved / scrubSensitivity;
      const whole = Math.trunc(remainderRef.current);
      if (whole === 0) {
        return;
      }
      remainderRef.current -= whole;
      let by = step;
      if (event.shiftKey) {
        by = largeStep;
      } else if (event.altKey) {
        by = smallStep;
      }
      const raw = latestRef.current + whole * by;
      const rounded =
        digits !== undefined
          ? Number(raw.toFixed(Math.max(digits, 6)))
          : raw;
      const next = clamp(rounded);
      if (next === latestRef.current) {
        remainderRef.current = 0;
        return;
      }
      drag.changed = true;
      latestRef.current = next;
      setScrubValue(next);
      onStepValue(next);
    },
    [
      applyBodyScrubStyle,
      clamp,
      digits,
      largeStep,
      onStepValue,
      scrub,
      scrubSensitivity,
      smallStep,
      step,
    ]
  );

  const endDrag = useCallback(
    (event: ReactPointerEvent<HTMLElement>, cancelled: boolean) => {
      const drag = dragRef.current;
      if (!drag || drag.pointerId !== event.pointerId) {
        return;
      }
      dragRef.current = null;
      try {
        if (event.currentTarget.hasPointerCapture?.(event.pointerId)) {
          event.currentTarget.releasePointerCapture(event.pointerId);
        }
      } catch {
        // Ignore capture errors.
      }
      restoreBodyScrubStyle();
      remainderRef.current = 0;

      if (drag.moved) {
        isScrubbingRef.current = false;
        setIsScrubbing(false);
        if (drag.changed) {
          const finalValue = latestRef.current;
          if (isControlled) {
            pendingValueRef.current = finalValue;
            clearSettleTimer();
            settleTimerRef.current = window.setTimeout(() => {
              settleTimerRef.current = null;
              pendingValueRef.current = null;
              setScrubValue(null);
            }, SCRUB_SETTLE_TIMEOUT_MS);
          } else {
            setScrubValue(null);
          }
          onCommit(finalValue);
        } else {
          setScrubValue(null);
        }
      } else if (!cancelled && !disabled) {
        const input = inputRef.current;
        if (input) {
          input.focus();
          input.select();
        }
      }
    },
    [clearSettleTimer, disabled, isControlled, onCommit, restoreBodyScrubStyle]
  );

  const preventMouseDown = useCallback(
    (event: ReactMouseEvent<HTMLElement>, origin: "addon" | "input") => {
      if (!scrub || disabled || event.button !== 0) {
        return;
      }
      const input = inputRef.current;
      if (origin === "input" && input && document.activeElement === input) {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
    },
    [disabled, scrub]
  );

  const cursorClass =
    scrub === "vertical" ? "cursor-ns-resize" : "cursor-ew-resize";

  const addonScrubProps =
    scrub && !disabled
      ? {
          className: cn("touch-none select-none", cursorClass),
          onLostPointerCapture: (e: ReactPointerEvent<HTMLElement>) =>
            endDrag(e, true),
          onMouseDown: (e: ReactMouseEvent<HTMLElement>) =>
            preventMouseDown(e, "addon"),
          onPointerCancel: (e: ReactPointerEvent<HTMLElement>) =>
            endDrag(e, true),
          onPointerDown: (e: ReactPointerEvent<HTMLElement>) =>
            startDrag(e, "addon"),
          onPointerMove: moveDrag,
          onPointerUp: (e: ReactPointerEvent<HTMLElement>) => endDrag(e, false),
        }
      : {};

  const inputScrubProps =
    scrub && !disabled
      ? {
          className: cn(
            !isEditing && "touch-none select-none",
            isEditing ? "cursor-text" : cursorClass
          ),
          onLostPointerCapture: (e: ReactPointerEvent<HTMLInputElement>) =>
            endDrag(e, true),
          onMouseDown: (e: ReactMouseEvent<HTMLInputElement>) =>
            preventMouseDown(e, "input"),
          onPointerCancel: (e: ReactPointerEvent<HTMLInputElement>) =>
            endDrag(e, true),
          onPointerDown: (e: ReactPointerEvent<HTMLInputElement>) =>
            startDrag(e, "input"),
          onPointerMove: moveDrag,
          onPointerUp: (e: ReactPointerEvent<HTMLInputElement>) =>
            endDrag(e, false),
        }
      : {};

  const syncLatest = useCallback(
    (next: number) => {
      clearSettleTimer();
      pendingValueRef.current = null;
      setScrubValue(null);
      latestRef.current = next;
    },
    [clearSettleTimer]
  );

  return {
    addonScrubProps,
    displayedValue: scrubValue ?? value,
    inputRef,
    inputScrubProps,
    isEditing,
    isScrubbing,
    latestRef,
    setIsEditing,
    syncLatest,
  };
}

/**
 * A parameter's value as a field, the way a DAW shows one: type it and press
 * Enter, step it with the arrows (Shift for a large step, Alt for a small
 * one) and the Page keys, or drag anywhere on the field to scrub it, one step
 * every few pixels, Shift and Alt held for coarse and fine. Typing is held in
 * the field until it is committed, so a half-typed number never reaches
 * `onValueChange`, and the wheel never changes it. Controlled with `value`,
 * or keeping its own from `defaultValue`.
 */
export function ParameterField(props: ParameterFieldProps) {
  return props.formatValue && props.parseValue ? (
    <TextParameterField
      {...props}
      formatValue={props.formatValue}
      parseValue={props.parseValue}
    />
  ) : (
    <NumberParameterField {...props} />
  );
}

/** The field of a number, through the number field underneath. */
function NumberParameterField({
  className,
  defaultValue,
  disabled = false,
  format,
  hideLabel = false,
  label,
  largeStep: largeStepProp,
  max,
  min,
  onValueChange,
  onValueCommitted,
  precision,
  scrub = "horizontal",
  scrubSensitivity = 4,
  shortLabel,
  size = "default",
  smallStep: smallStepProp,
  step = 1,
  steppers = false,
  title,
  unit,
  value: valueProp,
}: ParameterFieldProps) {
  const [own, setOwn] = useState(defaultValue ?? min ?? 0);
  const value = valueProp ?? own;
  const largeStep = largeStepProp ?? step * 10;
  const smallStep = smallStepProp ?? step / 10;
  const digits = precision ?? decimalsOf(step);
  // A format given says how many digits itself, unless a precision is asked for too.
  const shown = useMemo<Intl.NumberFormatOptions>(
    () => ({
      ...(format && precision === undefined
        ? {}
        : { maximumFractionDigits: digits, minimumFractionDigits: digits }),
      // 1200 Hz, as a DAW shows it, not 1,200.
      useGrouping: false,
      ...format,
    }),
    [digits, format, precision]
  );

  const set = useCallback(
    (next: number) => {
      if (valueProp === undefined) {
        setOwn(next);
      }
      onValueChange?.(next);
    },
    [onValueChange, valueProp]
  );

  const clamp = useCallback(
    (next: number) =>
      Math.min(
        max ?? Number.POSITIVE_INFINITY,
        Math.max(min ?? Number.NEGATIVE_INFINITY, next)
      ),
    [max, min]
  );

  const handleCommitValue = useCallback(
    (committed: number) => {
      onValueCommitted?.(committed);
    },
    [onValueCommitted]
  );

  const {
    addonScrubProps,
    displayedValue,
    inputRef,
    inputScrubProps,
    isScrubbing,
    latestRef,
    setIsEditing,
    syncLatest,
  } = useParameterScrub({
    clamp,
    digits,
    disabled,
    isControlled: valueProp !== undefined,
    largeStep,
    onCommit: handleCommitValue,
    onStepValue: set,
    scrub,
    scrubSensitivity,
    smallStep,
    step,
    value,
  });

  const handleValueChange = useCallback(
    (
      next: number | null,
      eventDetails: NumberField.Root.ChangeEventDetails
    ) => {
      // While it is being typed the field keeps its own text.
      if (
        next === null ||
        eventDetails.reason === "input-change" ||
        eventDetails.reason === "input-clear"
      ) {
        return;
      }
      if (next !== latestRef.current) {
        syncLatest(next);
        set(next);
      }
    },
    [latestRef, set, syncLatest]
  );

  const handleCommitted = useCallback(() => {
    onValueCommitted?.(latestRef.current);
  }, [latestRef, onValueCommitted]);

  const small = size === "sm";
  const stepperNames =
    typeof steppers === "object"
      ? steppers
      : { decrement: `Decrease ${label}`, increment: `Increase ${label}` };
  const stepperIcons =
    typeof steppers === "object" ? steppers.icons : undefined;
  return (
    <NumberField.Root
      allowWheelScrub={false}
      data-size={size}
      data-slot="parameter-field"
      disabled={disabled}
      format={shown}
      largeStep={largeStep}
      max={max}
      min={min}
      onValueChange={handleValueChange}
      onValueCommitted={handleCommitted}
      render={
        <InputGroup
          className={cn(parameterFieldVariants({ size }), className)}
          data-scrubbing={isScrubbing ? "" : undefined}
          title={title}
        />
      }
      smallStep={smallStep}
      step={step}
      value={displayedValue}
    >
      {hideLabel ? null : (
        <InputGroupAddon
          align="inline-start"
          {...addonScrubProps}
          className={cn(addonScrubProps.className)}
        >
          <InputGroupText
            className={cn(
              "text-muted-foreground text-xs uppercase tracking-wide",
              small && "text-[10px] font-semibold"
            )}
          >
            {shortLabel ?? label}
          </InputGroupText>
        </InputGroupAddon>
      )}
      {steppers ? (
        <InputGroupAddon align="inline-start">
          <NumberField.Decrement
            render={
              <InputGroupButton
                aria-label={stepperNames.decrement}
                size="icon-xs"
              />
            }
          >
            {stepperIcons?.decrement ?? <Minus />}
          </NumberField.Decrement>
        </InputGroupAddon>
      ) : null}
      <NumberField.Input
        ref={inputRef}
        render={
          <InputGroupInput
            aria-label={label}
            {...inputScrubProps}
            className={cn(
              "min-w-0 text-end font-mono tabular-nums",
              inputScrubProps.className
            )}
            onBlur={() => setIsEditing(false)}
            onFocus={() => setIsEditing(true)}
            onKeyDown={commitOnEnter}
          />
        }
      />
      {unit === undefined && !steppers ? null : (
        <InputGroupAddon align="inline-end">
          {unit === undefined ? null : (
            <InputGroupText
              {...addonScrubProps}
              className={cn(
                "text-muted-foreground",
                small && "text-[11px] font-medium",
                addonScrubProps.className
              )}
            >
              {unit}
            </InputGroupText>
          )}
          {steppers ? (
            <NumberField.Increment
              render={
                <InputGroupButton
                  aria-label={stepperNames.increment}
                  size="icon-xs"
                />
              }
            >
              {stepperIcons?.increment ?? <Plus />}
            </NumberField.Increment>
          ) : null}
        </InputGroupAddon>
      )}
    </NumberField.Root>
  );
}

/**
 * The field of a value written as text of its own (`formatValue` and
 * `parseValue`): the same look, the same keys, and click-and-drag scrubbing
 * across the field through pointer capture.
 */
function TextParameterField({
  className,
  defaultValue,
  disabled = false,
  formatValue,
  hideLabel = false,
  label,
  largeStep: largeStepProp,
  max,
  min,
  onValueChange,
  onValueCommitted,
  parseValue,
  scrub = "horizontal",
  scrubSensitivity = 4,
  shortLabel,
  size = "default",
  smallStep: smallStepProp,
  step = 1,
  title,
  unit,
  value: valueProp,
}: ParameterFieldProps & {
  formatValue: (value: number) => string;
  parseValue: (text: string) => number | null;
}) {
  const [own, setOwn] = useState(defaultValue ?? min ?? 0);
  const value = valueProp ?? own;
  const largeStep = largeStepProp ?? step * 10;
  const smallStep = smallStepProp ?? step / 10;
  // What is typed, held until it is committed; null while the field shows the value.
  const [typed, setTyped] = useState<string | null>(null);

  const clamp = useCallback(
    (next: number) =>
      Math.min(
        max ?? Number.POSITIVE_INFINITY,
        Math.max(min ?? Number.NEGATIVE_INFINITY, next)
      ),
    [max, min]
  );

  const emitValue = useCallback(
    (next: number) => {
      if (valueProp === undefined) {
        setOwn(next);
      }
      onValueChange?.(next);
    },
    [onValueChange, valueProp]
  );

  const handleCommitValue = useCallback(
    (committed: number) => {
      onValueCommitted?.(committed);
    },
    [onValueCommitted]
  );

  const {
    addonScrubProps,
    displayedValue,
    inputRef,
    inputScrubProps,
    isScrubbing,
    latestRef,
    setIsEditing,
    syncLatest,
  } = useParameterScrub({
    clamp,
    disabled,
    isControlled: valueProp !== undefined,
    largeStep,
    onCommit: handleCommitValue,
    onStepValue: emitValue,
    scrub,
    scrubSensitivity,
    smallStep,
    step,
    value,
  });

  const set = useCallback(
    (next: number) => {
      const clamped = clamp(next);
      if (clamped === latestRef.current) {
        return;
      }
      syncLatest(clamped);
      emitValue(clamped);
    },
    [clamp, emitValue, latestRef, syncLatest]
  );

  const commit = useCallback(
    () => onValueCommitted?.(latestRef.current),
    [latestRef, onValueCommitted]
  );

  const settle = useCallback(() => {
    setIsEditing(false);
    if (typed !== null) {
      const next = parseValue(typed);
      if (next !== null && Number.isFinite(next)) {
        set(next);
        commit();
      }
      setTyped(null);
    }
  }, [commit, parseValue, set, setIsEditing, typed]);

  const handleChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setTyped(event.target.value),
    []
  );
  const handleKeyDown = useCallback(
    (event: KeyboardEvent<HTMLInputElement>) => {
      const steps: Record<string, number> = {
        ArrowDown: -1,
        ArrowUp: 1,
        PageDown: -largeStep,
        PageUp: largeStep,
      };
      if (event.key in steps) {
        event.preventDefault();
        let by = step;
        if (event.shiftKey) {
          by = largeStep;
        } else if (event.altKey) {
          by = smallStep;
        }
        const move = steps[event.key] as number;
        set(latestRef.current + (Math.abs(move) === 1 ? move * by : move));
        commit();
        setTyped(null);
      } else if (event.key === "Enter") {
        event.preventDefault();
        settle();
        event.currentTarget.blur();
      } else if (event.key === "Escape") {
        setTyped(null);
        event.currentTarget.blur();
      }
    },
    [commit, largeStep, latestRef, set, settle, smallStep, step]
  );

  const small = size === "sm";
  return (
    <InputGroup
      className={cn(parameterFieldVariants({ size }), className)}
      data-disabled={disabled ? "" : undefined}
      data-part="parameter-field"
      data-scrubbing={isScrubbing ? "" : undefined}
      data-size={size}
      title={title}
    >
      {hideLabel ? null : (
        <InputGroupAddon
          align="inline-start"
          {...addonScrubProps}
          className={cn(addonScrubProps.className)}
        >
          <InputGroupText
            className={cn(
              "text-muted-foreground text-xs uppercase tracking-wide",
              small && "text-[10px] font-semibold"
            )}
          >
            {shortLabel ?? label}
          </InputGroupText>
        </InputGroupAddon>
      )}
      <InputGroupInput
        ref={inputRef}
        aria-label={label}
        {...inputScrubProps}
        className={cn(
          "min-w-0 text-end font-mono tabular-nums",
          inputScrubProps.className
        )}
        disabled={disabled}
        onBlur={settle}
        onChange={handleChange}
        onFocus={() => setIsEditing(true)}
        onKeyDown={handleKeyDown}
        spellCheck={false}
        value={typed ?? formatValue(displayedValue)}
      />
      {unit === undefined ? null : (
        <InputGroupAddon align="inline-end">
          <InputGroupText
            {...addonScrubProps}
            className={cn(
              "text-muted-foreground",
              small && "text-[11px] font-medium",
              addonScrubProps.className
            )}
          >
            {unit}
          </InputGroupText>
        </InputGroupAddon>
      )}
    </InputGroup>
  );
}