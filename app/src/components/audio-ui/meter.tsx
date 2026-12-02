import { cva, type VariantProps } from "class-variance-authority";
import { type ComponentProps, useMemo } from "react";
import { cn } from "@/lib/utils";
import { levelPosition } from "@/components/audio-ui/meter/levels";
import { Meter as MeterPrimitive } from "@/components/audio-ui/meter/react";

/**
 * How each part of the meter is drawn, by its `data-slot`. A part's look
 * follows its attributes, never the meter's props: the React meter applies
 * these classes, and `registry:build` writes them as plain CSS on the parts for
 * every other framework. The root carries `data-orientation`, `data-size` and
 * `data-marks` when it has a scale.
 */
export const meterParts = Object.freeze({
  // Room for the scale's labels beside the channels.
  meter:
    "relative flex select-none gap-1 data-[orientation=horizontal]:w-full data-[orientation=vertical]:w-fit data-[orientation=horizontal]:flex-col data-marks:data-[orientation=vertical]:me-8 data-marks:data-[orientation=horizontal]:mb-6",
  "meter-channel":
    "relative flex-1 overflow-hidden data-[orientation=horizontal]:h-(--meter-thickness,auto) data-[orientation=horizontal]:flex-none data-[orientation=vertical]:w-(--meter-thickness,auto) data-[orientation=vertical]:flex-none",
  "meter-indicator":
    "absolute inset-0 flex gap-px data-[orientation=horizontal]:flex-row data-[orientation=vertical]:flex-col-reverse",
  "meter-segment": "flex-1 rounded-[1px] bg-muted-foreground/25",
  "meter-peak":
    "bg-[color:var(--audio-readout,var(--foreground))] absolute data-[orientation=horizontal]:top-0 data-[orientation=horizontal]:bottom-0 data-[orientation=horizontal]:w-0.5 data-[orientation=vertical]:right-0 data-[orientation=vertical]:left-0 data-[orientation=vertical]:h-0.5",
  "meter-mark":
    "text-[color:var(--audio-print,var(--muted-foreground))] flex items-center gap-1 text-[10px] tabular-nums data-[orientation=vertical]:left-full data-[orientation=vertical]:ms-1 data-[orientation=horizontal]:top-full data-[orientation=horizontal]:mt-1 data-[orientation=horizontal]:-translate-x-1/2 data-[orientation=vertical]:translate-y-1/2 data-[orientation=horizontal]:flex-col",
  "meter-mark-tick":
    "bg-current opacity-40 data-[orientation=horizontal]:h-1 data-[orientation=horizontal]:w-px data-[orientation=vertical]:h-px data-[orientation=vertical]:w-1.5",
  "meter-mark-label":
    "min-w-4 text-end data-[orientation=horizontal]:text-center",
});

/** The parts whose look changes with the meter's `data-size` and orientation. */
export const meterSizes = Object.freeze({
  meter: Object.freeze({
    default: "data-[orientation=vertical]:h-48 data-[orientation=vertical]:[--meter-thickness:--spacing(3.5)] data-[orientation=horizontal]:[--meter-thickness:--spacing(3)]",
    lg: "data-[orientation=vertical]:h-64 data-[orientation=vertical]:[--meter-thickness:--spacing(4.5)] data-[orientation=horizontal]:[--meter-thickness:--spacing(4)]",
    sm: "data-[orientation=vertical]:h-32 data-[orientation=vertical]:[--meter-thickness:--spacing(2.5)] data-[orientation=horizontal]:[--meter-thickness:--spacing(2)]",
  }),
});

const meterVariants = cva(meterParts.meter, {
  compoundVariants: [
    {
      className: "h-48 [--meter-thickness:--spacing(3.5)]",
      orientation: "vertical",
      size: "default",
    },
    {
      className: "h-64 [--meter-thickness:--spacing(4.5)]",
      orientation: "vertical",
      size: "lg",
    },
    {
      className: "h-32 [--meter-thickness:--spacing(2.5)]",
      orientation: "vertical",
      size: "sm",
    },
    {
      className: "[--meter-thickness:--spacing(3)]",
      orientation: "horizontal",
      size: "default",
    },
    {
      className: "[--meter-thickness:--spacing(4)]",
      orientation: "horizontal",
      size: "lg",
    },
    {
      className: "[--meter-thickness:--spacing(2)]",
      orientation: "horizontal",
      size: "sm",
    },
  ],
  defaultVariants: { orientation: "vertical", size: "default" },
  variants: {
    orientation: {
      horizontal: "",
      vertical: "",
    },
    size: {
      default: "",
      lg: "",
      sm: "",
    },
  },
});

export interface MeterProps
  extends Omit<ComponentProps<typeof MeterPrimitive.Root>, "children">,
    Omit<VariantProps<typeof meterVariants>, "orientation"> {
  /** Levels graduated along the meter's length, such as `[-48, -24, -12, -6, 0]`, each with its label. */
  marks?: readonly number[];
  peakMarks?: "visible" | "hidden";
  /** Number of discrete LED segments per channel. Defaults to 15 (horizontal) or 20 (vertical). */
  segments?: number;
}

const decibels = (formattedValue: string) => `${formattedValue} dB`;

export function Meter({
  "aria-label": ariaLabel,
  className,
  clipThreshold = 0,
  marks,
  max = 6,
  min = -60,
  orientation = "vertical",
  peakMarks = "visible",
  scale = "iec",
  segments,
  size,
  warnThreshold,
  ...props
}: MeterProps) {
  const segmentCount = segments ?? (orientation === "horizontal" ? 15 : 20);
  const segmentZones = useMemo(() => {
    const position = levelPosition(scale, min, max);
    const clipAt =
      clipThreshold === Number.POSITIVE_INFINITY
        ? 1
        : Math.min(1, Math.max(0, position(clipThreshold)));
    const warnAt =
      warnThreshold === undefined || warnThreshold === Number.POSITIVE_INFINITY
        ? clipAt
        : Math.min(clipAt, Math.max(0, position(warnThreshold)));
    return Array.from({ length: segmentCount }, (_, i) => {
      const mid = (i + 0.5) / segmentCount;
      if (mid >= clipAt) return "clip";
      if (mid >= warnAt) return "warn";
      return "normal";
    });
  }, [clipThreshold, max, min, scale, segmentCount, warnThreshold]);

  return (
    <MeterPrimitive.Root
      aria-label={ariaLabel}
      className={cn(meterVariants({ orientation, size }), className)}
      clipThreshold={clipThreshold}
      data-marks={marks ? "labels" : undefined}
      data-size={size ?? "default"}
      data-slot="meter"
      max={max}
      min={min}
      orientation={orientation}
      scale={scale}
      warnThreshold={warnThreshold}
      {...props}
    >
      {({ channelCount }) => (
        <>
          {Array.from({ length: channelCount }, (_, index) => index).map(
            (index) => (
              <MeterPrimitive.Channel
                aria-label={
                  ariaLabel && channelCount > 1
                    ? `${ariaLabel} ${index + 1}`
                    : ariaLabel
                }
                className={meterParts["meter-channel"]}
                getAriaValueText={decibels}
                index={index}
                key={index}
              >
                <MeterPrimitive.Indicator
                  className={meterParts["meter-indicator"]}
                >
                  {segmentZones.map((zone, segmentIndex) => (
                    <span
                      className={meterParts["meter-segment"]}
                      data-slot="meter-segment"
                      data-zone={zone}
                      key={segmentIndex}
                    />
                  ))}
                </MeterPrimitive.Indicator>
                {peakMarks === "visible" ? (
                  <MeterPrimitive.Peak className={meterParts["meter-peak"]} />
                ) : null}
              </MeterPrimitive.Channel>
            )
          )}
          {marks?.map((level) => (
            <MeterPrimitive.Mark
              className={meterParts["meter-mark"]}
              key={level}
              value={level}
            >
              <span
                aria-hidden="true"
                className={meterParts["meter-mark-tick"]}
                data-orientation={orientation}
                data-slot="meter-mark-tick"
              />
              <span
                className={meterParts["meter-mark-label"]}
                data-slot="meter-mark-label"
              >
                {level}
              </span>
            </MeterPrimitive.Mark>
          ))}
        </>
      )}
    </MeterPrimitive.Root>
  );
}