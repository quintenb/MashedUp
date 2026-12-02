import React from "react";
import { cn } from "@/lib/utils";
import { STEM_META, normalizeStemType, type StemType } from "@/types";

interface StemBadgesProps {
  stems: readonly StemType[];
  /**
   * "slot": compact representation for performance pads & drag ghosts.
   *   - 1 stem: single 3-letter pill (DRM / INS / VOX) in that stem's lane color
   *   - 2+ stems: separate single-letter pills (D / I / V), each in its own stem lane color
   * "full": separate 3-letter pills (DRM / INS / VOX), each in its own stem lane color
   */
  mode?: "slot" | "full";
  /** Tighter sizing for dense rows (e.g. 16-lane compact layout & drag ghosts). */
  compact?: boolean;
  title?: string;
  className?: string;
}

export const StemBadges: React.FC<StemBadgesProps> = ({
  stems,
  mode = "slot",
  compact = false,
  title,
  className,
}) => {
  if (stems.length === 0) return null;

  if (mode === "slot" && stems.length === 1) {
    const meta = STEM_META[normalizeStemType(stems[0])];
    return (
      <span
        className={cn(
          "inline-flex shrink-0 items-center rounded border font-mono font-bold leading-none",
          compact ? "px-1 py-[2px] text-[10px]" : "px-2 py-[3px] text-[11.5px]",
          className
        )}
        style={{
          backgroundColor: meta.bg,
          borderColor: meta.border,
          color: meta.color,
        }}
        title={title}
      >
        {meta.short}
      </span>
    );
  }

  const useInitial = mode === "slot";

  return (
    <span className={cn("inline-flex shrink-0 items-center gap-[3px]", className)} title={title}>
      {stems.map((stem) => {
        const normalized = normalizeStemType(stem);
        const meta = STEM_META[normalized];
        return (
          <span
            key={normalized}
            className={cn(
              "inline-flex items-center justify-center rounded border font-mono font-bold leading-none",
              useInitial
                ? compact
                  ? "min-w-[16px] px-[4px] py-[2px] text-[10px]"
                  : "min-w-[20px] px-[5px] py-[3px] text-[11.5px]"
                : compact
                  ? "px-1 py-[1.5px] text-[9.5px]"
                  : "px-1.5 py-[3px] text-[11px]"
            )}
            style={{
              backgroundColor: meta.bg,
              borderColor: meta.border,
              color: meta.color,
            }}
          >
            {useInitial ? meta.short[0] : meta.short}
          </span>
        );
      })}
    </span>
  );
};
