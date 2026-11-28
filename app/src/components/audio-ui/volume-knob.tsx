import { useEffect, useMemo, useRef } from "react";
import { cn } from "@/lib/utils";
import {
  knobParts,
  knobSizes,
  knobVariants,
  type KnobMark,
  type KnobProps,
} from "@/components/audio-ui/knob";
import {
  DEFAULT_ARC_STROKE_WIDTH,
  START_ANGLE,
  SWEEP_ANGLE,
} from "@/components/audio-ui/knob/core";
import { Knob as KnobPrimitive } from "@/components/audio-ui/knob/react";
import type { MeterFrame, MeterSource } from "@/components/audio-ui/meter/core";
import {
  levelPosition,
  type LevelScale,
} from "@/components/audio-ui/meter/levels";

const VIEWBOX_CENTER = 24;
const ARC_OUTER_RADIUS = 23;
const SWEEP_RAD = (SWEEP_ANGLE * Math.PI) / 180;
const ZONE_OVERLAP = 0.004;

const LEVEL_COLOR = "var(--audio-level, var(--success))";
const WARN_COLOR = "var(--audio-warn, var(--warning))";
const CLIP_COLOR = "var(--audio-clip, var(--destructive))";

const clamp01 = (v: number) => Math.min(1, Math.max(0, v));

function arcPoint(radius: number, t: number) {
  const angle = ((START_ANGLE + t * SWEEP_ANGLE - 90) * Math.PI) / 180;
  return {
    x: VIEWBOX_CENTER + radius * Math.cos(angle),
    y: VIEWBOX_CENTER + radius * Math.sin(angle),
  };
}

function arcSegmentPath(radius: number, from: number, to: number): string | null {
  if (to - from <= 0.0005) {
    return null;
  }
  const start = arcPoint(radius, from);
  const end = arcPoint(radius, to);
  const largeArc = (to - from) * SWEEP_ANGLE > 180 ? 1 : 0;
  return `M ${start.x} ${start.y} A ${radius} ${radius} 0 ${largeArc} 1 ${end.x} ${end.y}`;
}

function peakLevelOf(
  frame: MeterFrame | undefined,
  fallbackLevel: number | undefined,
  fallbackLevels: readonly number[] | undefined,
  min: number
): number {
  const arr = frame?.levels ?? fallbackLevels;
  if (arr && arr.length > 0) {
    let max = arr[0];
    for (let i = 1; i < arr.length; i++) {
      if (arr[i] > max) max = arr[i];
    }
    return max;
  }
  return fallbackLevel ?? min;
}

function setPresence(node: Element, attribute: string, present: boolean) {
  if (present) {
    node.setAttribute(attribute, "");
  } else {
    node.removeAttribute(attribute);
  }
}

interface ZoneSpec {
  d: string;
  start: number;
  limit: number;
  end: number;
  length: number;
  color: string;
}

const markValue = (mark: KnobMark) =>
  typeof mark === "number" ? mark : mark.value;
const markLabel = (mark: KnobMark) =>
  typeof mark === "number" ? undefined : mark.label;

function scaleOf(marks: readonly KnobMark[] | undefined) {
  if (!marks) {
    return;
  }
  return marks.some((mark) => markLabel(mark) !== undefined)
    ? "labels"
    : "ticks";
}

export type VolumeKnobProps = KnobProps & {
  /** Live meter source painted straight onto the ring SVG with zero React re-renders. */
  source?: MeterSource;
  /** Static mono dB level fallback when no live `source` is provided. */
  level?: number;
  /** Static multi-channel dB levels fallback when no live `source` is provided. */
  levels?: readonly number[];
  /** Minimum meter level in dB. @default -60 */
  meterMin?: number;
  /** Maximum meter level in dB. @default 6 */
  meterMax?: number;
  /** Level in dB at or above which the ring enters the warning zone. @default -12 */
  warnThreshold?: number;
  /** Level in dB at or above which the ring enters the clipping zone. @default 0 */
  clipThreshold?: number;
  /** Meter scale curve. @default "iec" */
  meterScale?: LevelScale;
  /** Stroke width of the meter ring in the 48×48 SVG viewBox. @default 3 */
  meterStrokeWidth?: number;
};

/**
 * Rotary volume knob with an integrated live audio level meter around its
 * perimeter ring. The knob cap needle indicates the set volume while the ring
 * arc meters real-time audio levels (green → amber → red) directly in the DOM.
 */
function VolumeKnob({
  "aria-describedby": ariaDescribedBy,
  "aria-label": ariaLabel,
  "aria-labelledby": ariaLabelledBy,
  className,
  clipThreshold = 0,
  dragMode,
  editableValue = false,
  formatValue,
  level,
  levels,
  marks,
  meterMax = 6,
  meterMin = -60,
  meterScale = "iec",
  meterStrokeWidth = DEFAULT_ARC_STROKE_WIDTH,
  size,
  source,
  valueLabel = "auto",
  warnThreshold = -12,
  ...props
}: VolumeKnobProps) {
  const svgRef = useRef<SVGSVGElement | null>(null);
  const normalRef = useRef<SVGPathElement | null>(null);
  const warnRef = useRef<SVGPathElement | null>(null);
  const clipRef = useRef<SVGPathElement | null>(null);
  const startCapRef = useRef<SVGCircleElement | null>(null);
  const endCapRef = useRef<SVGCircleElement | null>(null);

  const geometry = useMemo(() => {
    const radius = ARC_OUTER_RADIUS - meterStrokeWidth / 2;
    const position = levelPosition(meterScale, meterMin, meterMax);
    const warnPos =
      warnThreshold === Number.POSITIVE_INFINITY
        ? 1
        : clamp01(position(warnThreshold));
    const clipPos = clamp01(Math.max(warnPos, position(clipThreshold)));

    const buildZone = (
      start: number,
      limit: number,
      overlap: boolean,
      color: string
    ): ZoneSpec | null => {
      if (limit - start <= 0.0005) return null;
      const end = overlap ? Math.min(1, limit + ZONE_OVERLAP) : limit;
      const d = arcSegmentPath(radius, start, end);
      if (!d) return null;
      return {
        d,
        start,
        limit,
        end,
        length: radius * (end - start) * SWEEP_RAD,
        color,
      };
    };

    const normalZone = buildZone(0, warnPos, warnPos < 1, LEVEL_COLOR);
    const warnZone = buildZone(warnPos, clipPos, clipPos < 1, WARN_COLOR);
    const clipZone = buildZone(clipPos, 1, false, CLIP_COLOR);

    const startCapColor = normalZone
      ? LEVEL_COLOR
      : warnZone
        ? WARN_COLOR
        : CLIP_COLOR;

    return {
      radius,
      capRadius: meterStrokeWidth / 2,
      trackPath: arcSegmentPath(radius, 0, 1),
      startPt: arcPoint(radius, 0),
      startCapColor,
      position,
      normalZone,
      warnZone,
      clipZone,
    };
  }, [clipThreshold, meterMax, meterMin, meterScale, meterStrokeWidth, warnThreshold]);

  useEffect(() => {
    let lastPercent = -1;
    let lastWarning: boolean | null = null;
    let lastClipping: boolean | null = null;

    const paintZone = (
      el: SVGPathElement | null,
      zone: ZoneSpec | null,
      percent: number
    ) => {
      if (!el || !zone) return;
      if (percent <= zone.start + 0.0005) {
        if (el.style.opacity !== "0") {
          el.style.opacity = "0";
          el.style.strokeDashoffset = zone.length.toFixed(2);
        }
        return;
      }
      const effectiveEnd =
        percent > zone.limit ? zone.end : Math.min(percent, zone.end);
      const frac = clamp01(
        (effectiveEnd - zone.start) / (zone.end - zone.start)
      );
      const nextOffset = (zone.length * (1 - frac)).toFixed(2);
      if (el.style.strokeDashoffset !== nextOffset) {
        el.style.strokeDashoffset = nextOffset;
      }
      if (el.style.opacity !== "1") {
        el.style.opacity = "1";
      }
    };

    const paintLevel = (db: number) => {
      const percent = clamp01(geometry.position(db));
      const quantPercent = Math.round(percent * 160) / 160;
      const clipping = db >= clipThreshold;
      const warning = !clipping && db >= warnThreshold;

      if (
        quantPercent === lastPercent &&
        warning === lastWarning &&
        clipping === lastClipping
      ) {
        return;
      }
      lastPercent = quantPercent;

      paintZone(normalRef.current, geometry.normalZone, quantPercent);
      paintZone(warnRef.current, geometry.warnZone, quantPercent);
      paintZone(clipRef.current, geometry.clipZone, quantPercent);

      const visible = quantPercent > 0.001;
      const startCap = startCapRef.current;
      if (startCap) {
        const nextOpacity = visible ? "1" : "0";
        if (startCap.style.opacity !== nextOpacity) {
          startCap.style.opacity = nextOpacity;
        }
      }

      const endCap = endCapRef.current;
      if (endCap) {
        if (!visible) {
          if (endCap.style.opacity !== "0") {
            endCap.style.opacity = "0";
          }
        } else {
          const tip = arcPoint(geometry.radius, quantPercent);
          endCap.setAttribute("cx", tip.x.toFixed(2));
          endCap.setAttribute("cy", tip.y.toFixed(2));
          const tipColor = clipping
            ? CLIP_COLOR
            : warning
              ? WARN_COLOR
              : LEVEL_COLOR;
          if (endCap.style.fill !== tipColor) {
            endCap.style.fill = tipColor;
          }
          if (endCap.style.opacity !== "1") {
            endCap.style.opacity = "1";
          }
        }
      }

      const svg = svgRef.current;
      if (svg) {
        if (warning !== lastWarning) {
          lastWarning = warning;
          setPresence(svg, "data-warning", warning);
        }
        if (clipping !== lastClipping) {
          lastClipping = clipping;
          setPresence(svg, "data-clipping", clipping);
        }
      }
    };

    if (source) {
      const update = () => {
        paintLevel(peakLevelOf(source.getSnapshot(), level, levels, meterMin));
      };
      update();
      return source.subscribe(update);
    }

    paintLevel(peakLevelOf(undefined, level, levels, meterMin));
  }, [clipThreshold, geometry, level, levels, meterMin, source, warnThreshold]);

  const resolvedSize = size ?? "default";

  return (
    <KnobPrimitive.Root
      className={cn(knobVariants({ size }), className)}
      data-marks={scaleOf(marks)}
      data-readout={valueLabel === "hidden" ? undefined : valueLabel}
      data-size={resolvedSize}
      data-slot="knob"
      data-volume-knob=""
      dragMode={dragMode}
      {...props}
    >
      <KnobPrimitive.Control
        className={knobParts["knob-control"]}
        data-slot="knob-control"
      >
        <div
          className={cn(
            knobParts["knob-body"],
            knobSizes["knob-body"][resolvedSize]
          )}
          data-slot="knob-body"
        />

        {/* Recessed unlit meter ring groove */}
        <svg
          aria-hidden="true"
          className="pointer-events-none absolute inset-0 z-1 block size-full text-muted-foreground/25"
          data-slot="volume-knob-track"
          viewBox="0 0 48 48"
        >
          {geometry.trackPath ? (
            <path
              d={geometry.trackPath}
              fill="none"
              stroke="currentColor"
              strokeLinecap="round"
              strokeWidth={meterStrokeWidth}
            />
          ) : null}
        </svg>

        {/* Live 3-zone audio level meter ring (normal -> warn -> clip) */}
        <svg
          ref={svgRef}
          aria-hidden="true"
          className="pointer-events-none absolute inset-0 z-1 block size-full"
          data-slot="volume-knob-meter"
          viewBox="0 0 48 48"
        >
          <circle
            ref={startCapRef}
            cx={geometry.startPt.x}
            cy={geometry.startPt.y}
            r={geometry.capRadius}
            style={{ fill: geometry.startCapColor, opacity: 0 }}
          />
          {geometry.normalZone ? (
            <path
              ref={normalRef}
              d={geometry.normalZone.d}
              fill="none"
              stroke={geometry.normalZone.color}
              strokeDasharray={geometry.normalZone.length}
              strokeLinecap="butt"
              strokeWidth={meterStrokeWidth}
              style={{
                opacity: 0,
                strokeDashoffset: geometry.normalZone.length,
              }}
            />
          ) : null}
          {geometry.warnZone ? (
            <path
              ref={warnRef}
              d={geometry.warnZone.d}
              fill="none"
              stroke={geometry.warnZone.color}
              strokeDasharray={geometry.warnZone.length}
              strokeLinecap="butt"
              strokeWidth={meterStrokeWidth}
              style={{
                opacity: 0,
                strokeDashoffset: geometry.warnZone.length,
              }}
            />
          ) : null}
          {geometry.clipZone ? (
            <path
              ref={clipRef}
              d={geometry.clipZone.d}
              fill="none"
              stroke={geometry.clipZone.color}
              strokeDasharray={geometry.clipZone.length}
              strokeLinecap="butt"
              strokeWidth={meterStrokeWidth}
              style={{
                opacity: 0,
                strokeDashoffset: geometry.clipZone.length,
              }}
            />
          ) : null}
          <circle
            ref={endCapRef}
            cx={geometry.startPt.x}
            cy={geometry.startPt.y}
            r={geometry.capRadius}
            style={{ fill: LEVEL_COLOR, opacity: 0 }}
          />
        </svg>

        <KnobPrimitive.Thumb
          aria-describedby={ariaDescribedBy}
          aria-label={ariaLabel}
          aria-labelledby={ariaLabelledBy}
          className={knobParts["knob-thumb"]}
          data-slot="knob-thumb"
          getAriaValueText={
            formatValue ? (_formatted, value) => formatValue(value) : undefined
          }
        >
          <svg
            aria-hidden="true"
            className={knobParts["knob-needle"]}
            data-slot="knob-needle"
            viewBox="0 0 48 48"
          >
            <line
              stroke="currentColor"
              strokeLinecap="round"
              strokeWidth={2.75}
              x1={24}
              x2={24}
              y1={11.53}
              y2={18.84}
            />
          </svg>
        </KnobPrimitive.Thumb>
      </KnobPrimitive.Control>

      {marks?.map((mark) => (
        <KnobPrimitive.Mark key={markValue(mark)} value={markValue(mark)}>
          <span
            className={knobParts["knob-mark-tick"]}
            data-slot="knob-mark-tick"
          />
          {markLabel(mark) === undefined ? null : (
            <span
              className={knobParts["knob-mark-label"]}
              data-slot="knob-mark-label"
            >
              {markLabel(mark)}
            </span>
          )}
        </KnobPrimitive.Mark>
      ))}

      {valueLabel === "hidden" ? null : (
        <KnobPrimitive.Value
          className={knobParts["knob-value"]}
          data-editable={editableValue ? "" : undefined}
          data-slot="knob-value"
          editable={editableValue}
        >
          {({ formatted, value }) =>
            formatValue ? formatValue(value) : formatted
          }
        </KnobPrimitive.Value>
      )}
    </KnobPrimitive.Root>
  );
}

export { VolumeKnob };
