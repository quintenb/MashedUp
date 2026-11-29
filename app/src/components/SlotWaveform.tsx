import React, { useEffect, useMemo, useRef, useState } from "react";
import { liveMeters } from "@/lib/liveMeters";
import { cn } from "@/lib/utils";

interface SlotWaveformProps {
  peaks?: number[];
  laneIdx?: number;
  totalBeats: number;
  effectiveBpm?: number;
  playing: boolean;
  queued?: boolean;
  color: string;
  energyScore: number;
  compact?: boolean;
  /** Optional Prep Editor playhead tracking ("loop" = cue preview audition, "track" = whole-track preview). */
  prepPlayheadMode?: "loop" | "track" | null;
  prepStartSec?: number;
  prepEndSec?: number;
  prepOneShot?: boolean;
  className?: string;
}

type GridTickTier = "beat" | "bar" | "phrase";

interface GridTick {
  pos: number;
  tier: GridTickTier;
  dense: boolean;
}

/**
 * Compute beat, bar, and 4-bar phrase grid positions in normalized `0..1` loop progress space.
 * Adapts grid density to the rendered width so beat and bar lines stay clearly legible
 * from 1-bar chops through 32-bar sections without crowding narrow cards.
 */
function getGridTicks(totalBeats: number, width: number): GridTick[] {
  const beats = Math.max(1, Math.round(totalBeats));
  if (beats <= 1 || width <= 0) return [];

  const pxPerBeat = width / beats;
  const pxPerBar = (4 / beats) * width;
  const pxPer2Bars = (8 / beats) * width;
  const pxPer4Bars = (16 / beats) * width;

  let stepBeats: number;
  if (pxPerBeat >= 3.5) {
    stepBeats = 1; // every beat (with bar & phrase hierarchy)
  } else if (pxPerBar >= 6) {
    stepBeats = 4; // every 1 bar
  } else if (pxPer2Bars >= 6) {
    stepBeats = 8; // every 2 bars
  } else if (pxPer4Bars >= 4) {
    stepBeats = 16; // every 4-bar phrase
  } else {
    stepBeats = 32; // every 8 bars for ultra-long clips
  }

  const denseBeat = stepBeats === 1 && pxPerBeat < 6.5;
  const ticks: GridTick[] = [];
  for (let b = stepBeats; b < beats; b += stepBeats) {
    const pos = b / beats;
    const tier: GridTickTier =
      b % 16 === 0 ? "phrase" : b % 4 === 0 ? "bar" : "beat";
    ticks.push({ pos, tier, dense: tier === "beat" ? denseBeat : false });
  }
  return ticks;
}

/** Detect warm yellow/amber/orange waveform colors so bar lines switch to crisp white instead of blending into amber. */
function isWarmYellowOrAmber(hex: string): boolean {
  const m = /^#?([0-9a-f]{6})$/i.exec(hex.trim());
  if (!m) return false;
  const n = parseInt(m[1], 16);
  const r = (n >> 16) & 255;
  const g = (n >> 8) & 255;
  const b = n & 255;
  return r > 180 && g > 120 && b < 90;
}

/**
 * Hardware-style mini loop waveform display for Sample Bank & Prep Editor cards:
 * - Static HiDPI waveform `<canvas>` renders alternating bar shading + continuous padded waveform.
 * - Declarative `<svg>` overlay renders beat/bar/phrase lines ABOVE the unplayed scrim so lines
 *   stay crisp across both played and unplayed regions with zero extra canvas backing stores.
 * - Live 60fps playhead needle + played/unplayed tint overlays update directly via DOM refs
 *   (zero React re-renders and zero canvas redraws during playback).
 */
export const SlotWaveform: React.FC<SlotWaveformProps> = React.memo(
  ({
    peaks,
    laneIdx,
    totalBeats,
    effectiveBpm = 0,
    playing,
    queued = false,
    color,
    energyScore,
    compact = false,
    prepPlayheadMode = null,
    prepStartSec = 0,
    prepEndSec = 0,
    prepOneShot = false,
    className,
  }) => {
    const wrapRef = useRef<HTMLDivElement | null>(null);
    const canvasRef = useRef<HTMLCanvasElement | null>(null);
    const overlayGroupRef = useRef<HTMLDivElement | null>(null);
    const playheadGroupRef = useRef<HTMLDivElement | null>(null);
    const playedOverlayRef = useRef<HTMLDivElement | null>(null);
    const unplayedMaskRef = useRef<HTMLDivElement | null>(null);
    const playheadRef = useRef<HTMLDivElement | null>(null);
    const widthRef = useRef<number>(0);
    const [size, setSize] = useState<{ w: number; h: number }>({ w: 0, h: 0 });
    const showPlayheadOverlay = playing || prepPlayheadMode !== null;

    // Track actual pixel dimensions so canvas & SVG stay razor-sharp across all layouts
    useEffect(() => {
      const el = wrapRef.current;
      if (!el) return;
      const measure = () => {
        const rect = el.getBoundingClientRect();
        const w = Math.round(rect.width);
        const h = Math.round(rect.height);
        widthRef.current = w;
        setSize((prev) => (prev.w === w && prev.h === h ? prev : { w, h }));
      };
      measure();
      if (typeof ResizeObserver === "undefined") return;
      const ro = new ResizeObserver(measure);
      ro.observe(el);
      return () => ro.disconnect();
    }, []);

    // Draw static padded continuous waveform + alternating bar shading onto HiDPI canvas
    useEffect(() => {
      const canvas = canvasRef.current;
      if (!canvas || size.w <= 0 || size.h <= 0) return;
      const ctx = canvas.getContext("2d");
      if (!ctx) return;

      const dpr = window.devicePixelRatio || 1;
      const pxW = Math.max(1, Math.round(size.w * dpr));
      const pxH = Math.max(1, Math.round(size.h * dpr));
      if (canvas.width !== pxW || canvas.height !== pxH) {
        canvas.width = pxW;
        canvas.height = pxH;
      }

      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, size.w, size.h);

      const width = size.w;
      const height = size.h;
      const midY = height / 2;
      const beats = Math.max(1, Math.round(totalBeats));
      const pxPerBar = (4 / beats) * width;

      // 1. Subtle alternating bar background shading so bars are immediately countable
      if (beats > 4 && pxPerBar >= 8) {
        ctx.fillStyle = "rgba(255, 255, 255, 0.045)";
        for (let bar = 1; bar * 4 < beats; bar += 2) {
          const x0 = ((bar * 4) / beats) * width;
          const x1 = Math.min(width, (((bar + 1) * 4) / beats) * width);
          ctx.fillRect(x0, 0, x1 - x0, height);
        }
      }

      // 2. Subtle center baseline
      ctx.fillStyle = "rgba(255, 255, 255, 0.08)";
      ctx.fillRect(0, Math.round(midY) - 0.5, width, 1);

      // 3. Continuous smooth mirrored waveform with top/bottom padding so beat lines stand out
      //    clearly both in the top/bottom margins and across the waveform silhouette
      const hasPeaks = Array.isArray(peaks) && peaks.length > 0;
      if (!hasPeaks) {
        // Graceful fallback before waveform arrives: subtle energy indicator hairline
        const fallbackW = Math.max(4, Math.round(width * Math.max(0.08, Math.min(1, energyScore))));
        ctx.save();
        ctx.globalAlpha = playing ? 0.85 : 0.55;
        ctx.fillStyle = color;
        ctx.fillRect(0, midY - 1.5, fallbackW, 3);
        ctx.restore();
        return;
      }

      const n = peaks.length;
      const padY = height <= 28 ? Math.max(4.5, height * 0.22) : Math.max(9, height * 0.16);
      const maxHalfH = Math.max(2, height / 2 - padY);
      const cols = Math.max(8, Math.round(width));
      const halfHeights = new Float32Array(cols);

      for (let col = 0; col < cols; col++) {
        const bStart = (col / cols) * n;
        const bEnd = ((col + 1) / cols) * n;
        const i0 = Math.max(0, Math.floor(bStart));
        const i1 = Math.min(n, Math.max(i0 + 1, Math.ceil(bEnd)));

        let peak = 0;
        if (i1 - i0 === 1 && i0 + 1 < n) {
          // Smooth linear interpolation when wider than peak bin count
          const frac = bStart - i0;
          peak = peaks[i0] * (1 - frac) + peaks[i0 + 1] * frac;
        } else {
          for (let b = i0; b < i1; b++) {
            if (peaks[b] > peak) peak = peaks[b];
          }
        }

        const norm = Math.max(0, Math.min(1, peak / 255));
        // Mild square-root lift keeps subtle transients visible in compact height without flattening drops
        const shaped = norm > 0.005 ? Math.pow(norm, 0.82) : 0;
        halfHeights[col] = Math.max(1, shaped * maxHalfH);
      }

      ctx.save();
      ctx.fillStyle = color;
      ctx.globalAlpha = playing ? 0.80 : queued ? 0.72 : 0.64;
      ctx.beginPath();
      ctx.moveTo(0, midY - halfHeights[0]);
      for (let col = 1; col < cols; col++) {
        ctx.lineTo(col + 0.5, midY - halfHeights[col]);
      }
      ctx.lineTo(width, midY - halfHeights[cols - 1]);
      ctx.lineTo(width, midY + halfHeights[cols - 1]);
      for (let col = cols - 1; col >= 1; col--) {
        ctx.lineTo(col + 0.5, midY + halfHeights[col]);
      }
      ctx.lineTo(0, midY + halfHeights[0]);
      ctx.closePath();
      ctx.fill();
      ctx.restore();
    }, [peaks, size.w, size.h, color, totalBeats, playing, queued, energyScore]);

    // Precompute crisp SVG path strings for beat / bar / phrase grid lines (updates only on resize/beat/color change)
    const gridSvg = useMemo(() => {
      const width = size.w;
      const height = size.h;
      if (width <= 0 || height <= 0) return null;
      const ticks = getGridTicks(totalBeats, width);
      if (ticks.length === 0) return null;

      const isCompactH = height <= 22;
      const pxPerBar = (4 / Math.max(1, Math.round(totalBeats))) * width;
      const warmWf = isWarmYellowOrAmber(color);
      const barStroke = warmWf ? "rgba(255, 255, 255, 0.84)" : "rgba(251, 191, 36, 0.88)";
      const phraseStroke = warmWf ? "rgba(255, 255, 255, 0.98)" : "rgba(253, 224, 71, 0.98)";

      const denseBeatXs: number[] = [];
      const spaciousBeatXs: number[] = [];
      const barXs: number[] = [];
      const phraseXs: number[] = [];

      for (const tick of ticks) {
        const x = Math.round(tick.pos * width) + 0.5;
        if (tick.tier === "phrase") {
          phraseXs.push(x);
        } else if (tick.tier === "bar") {
          barXs.push(x);
        } else if (!tick.dense) {
          spaciousBeatXs.push(x);
        } else if (!isCompactH) {
          denseBeatXs.push(x);
        }
      }

      const toVerticalPath = (xs: number[]) =>
        xs.length > 0 ? xs.map((x) => `M${x} 0V${height}`).join("") : "";

      return {
        width,
        height,
        denseBeatD: toVerticalPath(denseBeatXs),
        spaciousBeatD: toVerticalPath(spaciousBeatXs),
        barD: toVerticalPath(barXs),
        barHalo: pxPerBar >= 9,
        phraseD: toVerticalPath(phraseXs),
        phraseXs,
        capH: height <= 28 ? 3 : 4,
        showCaps: height >= 20,
        barStroke,
        phraseStroke,
      };
    }, [size.w, size.h, totalBeats, color]);

    // Drive 60fps playhead needle & played/unplayed masks directly via DOM refs (zero React renders)
    useEffect(() => {
      if (!showPlayheadOverlay) return;

      const setOverlayVisible = (visible: boolean) => {
        const opacity = visible ? "1" : "0";
        if (overlayGroupRef.current) {
          overlayGroupRef.current.style.opacity = opacity;
        }
        if (playheadGroupRef.current) {
          playheadGroupRef.current.style.opacity = opacity;
        }
      };

      const applyProgress = (rawP: number) => {
        const p = Math.max(0, Math.min(1, Number.isFinite(rawP) ? rawP : 0));
        if (playedOverlayRef.current) {
          playedOverlayRef.current.style.transform = `scaleX(${p})`;
        }
        if (unplayedMaskRef.current) {
          unplayedMaskRef.current.style.transform = `scaleX(${1 - p})`;
        }
        if (playheadRef.current) {
          // Use ResizeObserver-cached width (zero per-frame `clientWidth` layout thrashing!)
          const w = widthRef.current || size.w;
          const x = Math.max(0, Math.min(Math.max(0, w - 2), p * w));
          playheadRef.current.style.transform = `translate3d(${x.toFixed(1)}px, 0, 0)`;
        }
      };

      // Mode A: Prep Editor playhead (audition loop or whole-track preview sweeping across cards)
      if (prepPlayheadMode !== null) {
        const span = Math.max(0.05, prepEndSec - prepStartSec);
        const isLoopMode = prepPlayheadMode === "loop";
        const initialSnap = liveMeters.getPlayheadSnapshot();
        let anchorSec = isLoopMode
          ? initialSnap.cue_preview_position_sec
          : initialSnap.track_preview_position_sec;
        let anchorAtMs = initialSnap.atMs || performance.now();

        const applySec = (sec: number) => {
          if (isLoopMode) {
            setOverlayVisible(true);
            applyProgress((sec - prepStartSec) / span);
          } else if (sec >= prepStartSec && sec <= prepEndSec) {
            setOverlayVisible(true);
            applyProgress((sec - prepStartSec) / span);
          } else {
            setOverlayVisible(false);
          }
        };

        applySec(anchorSec);

        const unsub = liveMeters.subscribePlayhead((next) => {
          anchorSec = isLoopMode
            ? next.cue_preview_position_sec
            : next.track_preview_position_sec;
          anchorAtMs = next.atMs || performance.now();
          applySec(anchorSec);
        });

        const unsubTick = liveMeters.subscribeAnimationTick((now) => {
          const dt = Math.min(0.12, Math.max(0, (now - anchorAtMs) / 1000));
          let pred = anchorSec + dt;
          if (isLoopMode && pred > prepEndSec) {
            pred = prepOneShot ? prepEndSec : prepStartSec + ((pred - prepStartSec) % span);
          }
          applySec(pred);
        });

        return () => {
          unsub();
          unsubTick();
        };
      }

      // Mode B: Sample Bank live lane progress
      if (laneIdx === undefined) return;
      setOverlayVisible(true);

      const sample = liveMeters.getLaneProgressSample(laneIdx);
      let latestProg = sample.progress;
      let latestAtMs = sample.atMs || performance.now();

      const beatsPerSec = effectiveBpm > 0 ? effectiveBpm / 60 : 0;
      const progressPerSec = totalBeats > 0 && beatsPerSec > 0 ? beatsPerSec / totalBeats : 0;

      applyProgress(latestProg);

      const unsub = liveMeters.subscribeLaneProgress(laneIdx, (prog, atMs) => {
        latestProg = prog;
        latestAtMs = atMs;
        applyProgress(prog);
      });

      const unsubTick = liveMeters.subscribeAnimationTick((now) => {
        const clock = liveMeters.getClockSnapshot();
        if (clock.playing && progressPerSec > 0) {
          const dtSec = Math.max(0, (now - latestAtMs) / 1000);
          // Smoothly extrapolate between ~30Hz engine ticks (capped so pauses/wraps stay dead-accurate)
          if (dtSec > 0 && dtSec < 0.08) {
            const extrap = Math.min(0.999, latestProg + dtSec * progressPerSec);
            applyProgress(extrap);
          }
        }
      });

      return () => {
        unsub();
        unsubTick();
      };
    }, [
      showPlayheadOverlay,
      prepPlayheadMode,
      prepStartSec,
      prepEndSec,
      prepOneShot,
      laneIdx,
      totalBeats,
      effectiveBpm,
      size.w,
    ]);

    return (
      <div
        ref={wrapRef}
        className={cn(
          "relative mt-auto w-full shrink-0 overflow-hidden rounded-[4px] bg-[#090c12]/90 ring-1 transition-colors",
          compact ? "h-[18px]" : "h-[24px]",
          playing
            ? "ring-white/15"
            : queued
              ? "ring-white/12"
              : "ring-white/[0.06]",
          className
        )}
        aria-hidden="true"
      >
        <canvas ref={canvasRef} className="block size-full" />

        {showPlayheadOverlay && (
          <div
            ref={overlayGroupRef}
            className="pointer-events-none absolute inset-0"
            style={{ opacity: playing || prepPlayheadMode === "loop" ? 1 : 0 }}
          >
            {/* Subtle stem-tinted played progress wash */}
            <div
              ref={playedOverlayRef}
              className="pointer-events-none absolute inset-0 origin-left will-change-transform"
              style={{
                background: `linear-gradient(90deg, transparent 0%, ${color}2e 100%)`,
                transform: "scaleX(0)",
              }}
            />
            {/* Gentle dimming scrim over unplayed waveform (sits beneath beat/bar grid) */}
            <div
              ref={unplayedMaskRef}
              className="pointer-events-none absolute inset-0 origin-right bg-[#090c12]/44 will-change-transform"
              style={{ transform: "scaleX(1)" }}
            />
          </div>
        )}

        {/* Declarative vector beat/bar/phrase grid sits above the unplayed scrim so lines stay crisp everywhere */}
        {gridSvg && (
          <svg
            viewBox={`0 0 ${gridSvg.width} ${gridSvg.height}`}
            preserveAspectRatio="none"
            className="pointer-events-none absolute inset-0 block size-full"
          >
            {gridSvg.denseBeatD && (
              <path
                d={gridSvg.denseBeatD}
                stroke="rgba(255, 255, 255, 0.25)"
                strokeWidth={1}
                fill="none"
              />
            )}
            {gridSvg.spaciousBeatD && (
              <>
                <path
                  d={gridSvg.spaciousBeatD}
                  stroke="rgba(9, 12, 18, 0.35)"
                  strokeWidth={2}
                  fill="none"
                />
                <path
                  d={gridSvg.spaciousBeatD}
                  stroke="rgba(255, 255, 255, 0.38)"
                  strokeWidth={1}
                  fill="none"
                />
              </>
            )}
            {gridSvg.barD && (
              <>
                {gridSvg.barHalo && (
                  <path
                    d={gridSvg.barD}
                    stroke="rgba(9, 12, 18, 0.65)"
                    strokeWidth={2.4}
                    fill="none"
                  />
                )}
                <path
                  d={gridSvg.barD}
                  stroke={gridSvg.barStroke}
                  strokeWidth={1.15}
                  fill="none"
                />
              </>
            )}
            {gridSvg.phraseD && (
              <>
                <path
                  d={gridSvg.phraseD}
                  stroke="rgba(9, 12, 18, 0.80)"
                  strokeWidth={3}
                  fill="none"
                />
                <path
                  d={gridSvg.phraseD}
                  stroke={gridSvg.phraseStroke}
                  strokeWidth={1.5}
                  fill="none"
                />
                {gridSvg.showCaps &&
                  gridSvg.phraseXs.map((x) => (
                    <React.Fragment key={x}>
                      <rect
                        x={x - 1.5}
                        y={0}
                        width={3}
                        height={gridSvg.capH}
                        fill={gridSvg.phraseStroke}
                      />
                      <rect
                        x={x - 1.5}
                        y={gridSvg.height - gridSvg.capH}
                        width={3}
                        height={gridSvg.capH}
                        fill={gridSvg.phraseStroke}
                      />
                    </React.Fragment>
                  ))}
              </>
            )}
          </svg>
        )}

        {showPlayheadOverlay && (
          <div
            ref={playheadGroupRef}
            className="pointer-events-none absolute inset-0"
            style={{ opacity: playing || prepPlayheadMode === "loop" ? 1 : 0 }}
          >
            {/* Crisp bright vertical playhead needle + tiny top pointer cap */}
            <div
              ref={playheadRef}
              className="pointer-events-none absolute inset-y-0 left-0 w-[2px] will-change-transform"
              style={{
                backgroundColor: "#ffffff",
                boxShadow: `0 0 6px rgba(255,255,255,0.9), 0 0 8px ${color}`,
                transform: "translate3d(0px, 0, 0)",
              }}
            >
              <span
                className="absolute top-0 left-1/2 -translate-x-1/2"
                style={{
                  width: 0,
                  height: 0,
                  borderLeft: "3px solid transparent",
                  borderRight: "3px solid transparent",
                  borderTop: "3.5px solid #ffffff",
                }}
              />
            </div>
          </div>
        )}

        {queued && !playing && (
          <div
            className="pointer-events-none absolute inset-y-0 left-0 w-[2px] animate-pulse"
            style={{
              backgroundColor: color,
              boxShadow: `0 0 6px ${color}`,
            }}
          />
        )}
      </div>
    );
  }
);
