import React, { useEffect, useMemo, useRef, useState } from "react";
import { liveMeters } from "@/lib/liveMeters";
import { cn } from "@/lib/utils";
import {
  STEM_META,
  STEM_TYPES,
  normalizeStemType,
  type SlotStemWaveforms,
  type StemType,
} from "@/types";

interface SlotWaveformProps {
  peaks?: number[];
  /** Per-stem normalized `0..=255` peak envelopes for djay-style multi-stem waveform coloring. */
  stemPeaks?: SlotStemWaveforms;
  /** Currently activated stems on this sample/slot. */
  activeStems?: readonly StemType[];
  laneIdx?: number;
  totalBeats: number;
  introBeats?: number;
  outroBeats?: number;
  effectiveBpm?: number;
  playing: boolean;
  queued?: boolean;
  exiting?: boolean;
  color: string;
  energyScore: number;
  compact?: boolean;
  /** Optional Prep Editor playhead tracking ("loop" = cue preview audition, "track" = whole-track preview). */
  prepPlayheadMode?: "loop" | "track" | null;
  prepStartSec?: number;
  prepEndSec?: number;
  prepLoopStartSec?: number;
  prepLoopEndSec?: number;
  prepOneShot?: boolean;
  className?: string;
}

type GridTickTier = "beat" | "bar" | "phrase";

interface GridTick {
  pos: number;
  tier: GridTickTier;
  dense: boolean;
}

/** Deterministic tie-break rank (foundation → topline) when two stems have identical energy. */
const STEM_TIE_ORDER: Record<StemType, number> = {
  drums: 0,
  instrumental: 1,
  vocals: 2,
};

/**
 * Compute beat, bar, and 4-bar phrase grid positions in normalized `0..1` loop progress space.
 * Adapts grid density to the rendered width so beat and bar lines stay clearly legible
 * from 1-bar chops through 32-bar sections without crowding narrow cards.
 */
function getGridTicks(totalBeats: number, width: number): GridTick[] {
  const beats = Math.max(0.25, Number.isFinite(totalBeats) ? totalBeats : 1);
  if (beats <= 1 + 1e-4 || width <= 0) return [];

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
  for (let b = stepBeats; b < beats - 1e-4; b += stepBeats) {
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

/** Resample a `0..=255` peak array to `cols` normalized `0..1` columns with exact center-aligned phase. */
function sampleEnvelopeToColumns(arr: readonly number[], cols: number): Float32Array {
  const out = new Float32Array(cols);
  const n = arr.length;
  if (n === 0 || cols <= 0) return out;

  for (let col = 0; col < cols; col++) {
    const bStart = (col / cols) * n;
    const bEnd = ((col + 1) / cols) * n;
    let peak = 0;
    if (bEnd - bStart <= 1) {
      // Upsampling or 1:1: sample the bin covering this column's center so beat transients stay
      // phase-locked without left-shifting or bleeding across beat boundaries.
      const center = ((col + 0.5) / cols) * n;
      const idx = Math.max(0, Math.min(n - 1, Math.floor(center)));
      peak = arr[idx];
    } else {
      // Downsampling: max-pool bins whose centers (b + 0.5) fall inside [bStart, bEnd).
      // Every source bin maps to a single column with zero boundary bleed across beats.
      const i0 = Math.max(0, Math.min(n - 1, Math.ceil(bStart - 0.5 - 1e-9)));
      const i1 = Math.max(i0 + 1, Math.min(n, Math.ceil(bEnd - 0.5 - 1e-9)));
      for (let b = i0; b < i1; b++) {
        if (arr[b] > peak) peak = arr[b];
      }
    }
    out[col] = Math.max(0, Math.min(1, peak / 255));
  }
  return out;
}

/** Light 3-tap horizontal smoothing used ONLY for stem color weights so transient heights stay razor-sharp. */
function smoothWeights3Tap(src: Float32Array): Float32Array {
  const len = src.length;
  if (len <= 2) return src;
  const dst = new Float32Array(len);
  dst[0] = src[0] * 0.78 + src[1] * 0.22;
  for (let i = 1; i < len - 1; i++) {
    dst[i] = src[i - 1] * 0.18 + src[i] * 0.64 + src[i + 1] * 0.18;
  }
  dst[len - 1] = src[len - 2] * 0.22 + src[len - 1] * 0.78;
  return dst;
}

/**
 * Hardware-style djay-inspired mini loop waveform display for Sample Bank, Sample Picker & Prep Editor cards:
 * - Static HiDPI `<canvas>` renders alternating bar shading + high-resolution mirrored vertical
 *   columns colored by the currently active stems (Drums blue, Instrumental amber, Vocals purple)
 *   with a luminous inner core glow.
 * - Declarative `<svg>` overlay renders beat/bar/phrase lines ABOVE the unplayed scrim so lines
 *   stay crisp across both played and unplayed regions with zero extra canvas backing stores.
 * - Live 60fps playhead needle + played/unplayed tint overlays update directly via DOM refs
 *   (zero React re-renders and zero canvas redraws during playback).
 */
export const SlotWaveform: React.FC<SlotWaveformProps> = React.memo(
  ({
    peaks,
    stemPeaks,
    activeStems,
    laneIdx,
    totalBeats,
    introBeats = 0,
    outroBeats = 0,
    effectiveBpm = 0,
    playing,
    queued = false,
    exiting = false,
    color,
    energyScore,
    compact = false,
    prepPlayheadMode = null,
    prepStartSec = 0,
    prepEndSec = 0,
    prepLoopStartSec,
    prepLoopEndSec,
    prepOneShot = false,
    className,
  }) => {
    const safeIntroBeats = Math.max(0, Number.isFinite(introBeats) ? introBeats : 0);
    const safeOutroBeats = Math.max(0, Number.isFinite(outroBeats) ? outroBeats : 0);
    const safeLoopBeats = Math.max(0.25, Number.isFinite(totalBeats) ? totalBeats : 1);
    const totalVisualBeats = safeIntroBeats + safeLoopBeats + safeOutroBeats;
    const introFrac = safeIntroBeats > 1e-4 ? safeIntroBeats / totalVisualBeats : 0;
    const outroFrac = safeOutroBeats > 1e-4 ? safeOutroBeats / totalVisualBeats : 0;
    const loopFrac = Math.max(0.01, 1 - introFrac - outroFrac);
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

    // Resolve active stem peak arrays in canonical order
    const activeStemEntries = useMemo(() => {
      if (!stemPeaks) return [] as { stem: StemType; peaks: number[] }[];
      const allowed =
        activeStems && activeStems.length > 0
          ? new Set(activeStems.map((s) => normalizeStemType(s)))
          : null;
      const entries: { stem: StemType; peaks: number[] }[] = [];
      for (const stem of STEM_TYPES) {
        if (allowed && !allowed.has(stem)) continue;
        const arr = stemPeaks[stem];
        if (Array.isArray(arr) && arr.length > 0) {
          entries.push({ stem, peaks: arr });
        }
      }
      return entries;
    }, [stemPeaks, activeStems]);

    const isMultiStemWaveform = activeStemEntries.length >= 2;
    const singleStem: StemType | null =
      activeStemEntries.length === 1
        ? activeStemEntries[0].stem
        : activeStems && activeStems.length === 1
          ? normalizeStemType(activeStems[0])
          : null;
    const effectiveAccentColor = singleStem ? STEM_META[singleStem].color : color;
    const warmGridWaveform = isMultiStemWaveform
      ? false
      : singleStem
        ? singleStem === "instrumental"
        : isWarmYellowOrAmber(color);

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

    // Draw static djay-style stem-colored vertical-column waveform + alternating bar shading onto HiDPI canvas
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
      const beats = safeLoopBeats;
      const loopStartX = introFrac * width;
      const loopWidth = loopFrac * width;
      const loopEndX = loopStartX + loopWidth;
      const pxPerBar = (4 / beats) * loopWidth;

      // 1. Subtle alternating bar background shading inside the loop body (anchored at Beat 1)
      if (beats > 4 && pxPerBar >= 8) {
        ctx.fillStyle = "rgba(255, 255, 255, 0.045)";
        for (let bar = 1; bar * 4 < beats; bar += 2) {
          const x0 = loopStartX + ((bar * 4) / beats) * loopWidth;
          const x1 = Math.min(loopEndX, loopStartX + (((bar + 1) * 4) / beats) * loopWidth);
          ctx.fillRect(x0, 0, x1 - x0, height);
        }
      }

      // 1b. Subtle Intro (cyan) and Outro (amber/coral) wing shading
      if (introFrac > 0) {
        ctx.fillStyle = "rgba(56, 189, 248, 0.14)";
        ctx.fillRect(0, 0, loopStartX, height);
      }
      if (outroFrac > 0) {
        ctx.fillStyle = exiting ? "rgba(251, 146, 60, 0.28)" : "rgba(251, 146, 60, 0.14)";
        ctx.fillRect(loopEndX, 0, Math.max(0, width - loopEndX), height);
      }

      // 2. Subtle center baseline
      ctx.fillStyle = "rgba(255, 255, 255, 0.08)";
      ctx.fillRect(0, Math.round(midY) - 0.5, width, 1);

      const hasCombinedPeaks = Array.isArray(peaks) && peaks.length > 0;
      const hasStemPeaks = activeStemEntries.length > 0;
      if (!hasCombinedPeaks && !hasStemPeaks) {
        // Graceful fallback before waveform arrives: subtle energy indicator hairline
        const fallbackW = Math.max(4, Math.round(width * Math.max(0.08, Math.min(1, energyScore))));
        ctx.save();
        ctx.globalAlpha = playing ? 0.85 : 0.55;
        ctx.fillStyle = effectiveAccentColor;
        ctx.fillRect(0, midY - 1.5, fallbackW, 3);
        ctx.restore();
        return;
      }

      const padY = height <= 28 ? Math.max(3.5, height * 0.18) : Math.max(6.5, height * 0.13);
      const maxHalfH = Math.max(2, height / 2 - padY);
      const cols = Math.max(12, Math.round(width));
      const colW = width / cols;
      const barW = colW + 0.12;

      // Sample combined envelope (falling back to max across active stems if combined peaks were omitted)
      let combinedNorm: Float32Array;
      const stemNorms: Float32Array[] = activeStemEntries.map((entry) =>
        sampleEnvelopeToColumns(entry.peaks, cols)
      );

      if (hasCombinedPeaks) {
        combinedNorm = sampleEnvelopeToColumns(peaks!, cols);
      } else {
        combinedNorm = new Float32Array(cols);
        for (let s = 0; s < stemNorms.length; s++) {
          const arr = stemNorms[s];
          for (let col = 0; col < cols; col++) {
            if (arr[col] > combinedNorm[col]) combinedNorm[col] = arr[col];
          }
        }
      }

      const halfHeights = new Float32Array(cols);
      for (let col = 0; col < cols; col++) {
        const norm = combinedNorm[col];
        if (norm > 0.005) {
          // Crisp dynamic curve: quiet grooves stay legible while kick/snare transients punch sharply
          const shaped = Math.pow(norm, 0.80);
          halfHeights[col] = Math.max(1, shaped * maxHalfH);
        } else {
          halfHeights[col] = 0;
        }
      }

      ctx.save();

      if (activeStemEntries.length >= 2) {
        // Multi-stem djay-style waveform:
        // At every column, the loudest stem at that exact instant owns the outer peak tips and
        // supporting active stems glow proportionally toward the center spine — avoiding muddy
        // RGB grey mixes while making every active stem immediately readable across time.
        const stemCount = activeStemEntries.length;
        const smoothedStems = stemNorms.map(smoothWeights3Tap);
        const buckets: number[][] = activeStemEntries.map(() => []);
        const dominanceExp = maxHalfH < 7 ? 1.65 : 1.4;
        const weights = new Float32Array(stemCount);
        const order = new Int32Array(stemCount);

        for (let col = 0; col < cols; col++) {
          const H = halfHeights[col];
          if (H <= 0) continue;

          let totalW = 0;
          for (let s = 0; s < stemCount; s++) {
            const v = smoothedStems[s][col];
            const w = v > 0.005 ? Math.pow(v, dominanceExp) : 0;
            weights[s] = w;
            totalW += w;
            order[s] = s;
          }

          if (totalW <= 1e-6) {
            buckets[0].push(col, 0, H);
            continue;
          }

          // Insertion sort 2..3 stems descending by energy weight (tie-break: canonical foundation→topline)
          for (let i = 1; i < stemCount; i++) {
            const key = order[i];
            const keyW = weights[key];
            const keyTie = STEM_TIE_ORDER[activeStemEntries[key].stem];
            let j = i - 1;
            while (j >= 0) {
              const prev = order[j];
              const prevW = weights[prev];
              const prevTie = STEM_TIE_ORDER[activeStemEntries[prev].stem];
              if (prevW < keyW || (prevW === keyW && prevTie > keyTie)) {
                order[j + 1] = prev;
                j--;
              } else {
                break;
              }
            }
            order[j + 1] = key;
          }

          // Drop tiny sub-3% noise slivers so dominant stems stay crisp, then renormalize shares
          let keptCount = 0;
          let keptSum = 0;
          for (let i = 0; i < stemCount; i++) {
            const idx = order[i];
            const w = weights[idx];
            if (i === 0 || w / totalW >= 0.03) {
              order[keptCount++] = idx;
              keptSum += w;
            }
          }

          let cursor = H;
          for (let i = 0; i < keptCount; i++) {
            const idx = order[i];
            const isLast = i === keptCount - 1;
            const share = keptSum > 0 ? weights[idx] / keptSum : 1 / keptCount;
            const yOuter = cursor;
            const yInner = isLast ? 0 : Math.max(0, cursor - share * H);
            if (yOuter - yInner > 0.05) {
              buckets[idx].push(col, yInner, yOuter);
            }
            cursor = yInner;
          }
        }

        // Batch all slices per stem into at most 3 fill calls
        ctx.globalAlpha = playing ? 0.94 : queued ? 0.86 : 0.78;
        for (let s = 0; s < stemCount; s++) {
          const coords = buckets[s];
          if (coords.length === 0) continue;
          ctx.fillStyle = STEM_META[activeStemEntries[s].stem].color;
          ctx.beginPath();
          for (let i = 0; i < coords.length; i += 3) {
            const x = coords[i] * colW;
            const yInner = coords[i + 1];
            const yOuter = coords[i + 2];
            if (yInner <= 0.05) {
              ctx.rect(x, midY - yOuter, barW, yOuter * 2);
            } else {
              const bandH = yOuter - yInner + 0.35;
              ctx.rect(x, midY - yOuter, barW, bandH);
              ctx.rect(x, midY + yInner - 0.35, barW, bandH);
            }
          }
          ctx.fill();
        }
      } else {
        // Single active stem (or pre-stem fallback): crisp vertical columns in that stem's pure color
        ctx.fillStyle = effectiveAccentColor;
        ctx.globalAlpha = playing ? 0.92 : queued ? 0.84 : 0.76;
        ctx.beginPath();
        for (let col = 0; col < cols; col++) {
          const H = halfHeights[col];
          if (H <= 0) continue;
          ctx.rect(col * colW, midY - H, barW, H * 2);
        }
        ctx.fill();
      }

      // Luminous inner core highlight (djay Pro neon depth along the center spine)
      ctx.fillStyle = "rgba(255, 255, 255, 0.22)";
      ctx.globalAlpha = playing ? 0.95 : queued ? 0.85 : 0.72;
      ctx.beginPath();
      for (let col = 0; col < cols; col++) {
        const coreH = halfHeights[col] * 0.34;
        if (coreH >= 0.6) {
          ctx.rect(col * colW, midY - coreH, barW, coreH * 2);
        }
      }
      ctx.fill();

      ctx.restore();
    }, [
      peaks,
      activeStemEntries,
      effectiveAccentColor,
      size.w,
      size.h,
      totalBeats,
      introFrac,
      loopFrac,
      outroFrac,
      playing,
      queued,
      exiting,
      energyScore,
    ]);

    // Precompute crisp SVG path strings for beat / bar / phrase grid lines + intro/outro wing dividers
    const gridSvg = useMemo(() => {
      const width = size.w;
      const height = size.h;
      if (width <= 0 || height <= 0) return null;
      const loopStartX = introFrac * width;
      const loopWidth = loopFrac * width;
      const loopEndX = loopStartX + loopWidth;
      const ticks = getGridTicks(totalBeats, loopWidth);
      const hasIntroDivider = introFrac > 0 && loopStartX >= 1.5;
      const hasOutroDivider = outroFrac > 0 && width - loopEndX >= 1.5;
      if (ticks.length === 0 && !hasIntroDivider && !hasOutroDivider) return null;

      const isCompactH = height <= 22;
      const pxPerBar = (4 / safeLoopBeats) * loopWidth;
      const barStroke = warmGridWaveform
        ? "rgba(255, 255, 255, 0.84)"
        : "rgba(251, 191, 36, 0.88)";
      const phraseStroke = warmGridWaveform
        ? "rgba(255, 255, 255, 0.98)"
        : "rgba(253, 224, 71, 0.98)";

      const denseBeatXs: number[] = [];
      const spaciousBeatXs: number[] = [];
      const barXs: number[] = [];
      const phraseXs: number[] = [];

      for (const tick of ticks) {
        const x = Math.round(loopStartX + tick.pos * loopWidth) + 0.5;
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
        introX: hasIntroDivider ? Math.round(loopStartX) + 0.5 : null,
        outroX: hasOutroDivider ? Math.round(loopEndX) + 0.5 : null,
        capH: height <= 28 ? 3 : 4,
        showCaps: height >= 20,
        barStroke,
        phraseStroke,
      };
    }, [size.w, size.h, totalBeats, introFrac, loopFrac, outroFrac, warmGridWaveform]);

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
          const wrapStart =
            typeof prepLoopStartSec === "number" && Number.isFinite(prepLoopStartSec)
              ? prepLoopStartSec
              : prepStartSec;
          const wrapEnd =
            typeof prepLoopEndSec === "number" && Number.isFinite(prepLoopEndSec)
              ? prepLoopEndSec
              : prepEndSec;
          const wrapSpan = Math.max(0.05, wrapEnd - wrapStart);
          if (isLoopMode) {
            if (prepOneShot || exiting) {
              if (pred > prepEndSec) pred = prepEndSec;
            } else if (pred > wrapEnd && anchorSec <= wrapEnd + 0.05) {
              pred = wrapStart + ((pred - wrapStart) % wrapSpan);
            }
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
      const progressPerSec =
        totalVisualBeats > 0 && beatsPerSec > 0 ? beatsPerSec / totalVisualBeats : 0;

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
      prepLoopStartSec,
      prepLoopEndSec,
      prepOneShot,
      exiting,
      laneIdx,
      totalVisualBeats,
      effectiveBpm,
      size.w,
    ]);

    const playedWashGradient = isMultiStemWaveform
      ? "linear-gradient(90deg, transparent 0%, rgba(255, 255, 255, 0.12) 100%)"
      : `linear-gradient(90deg, transparent 0%, ${effectiveAccentColor}2e 100%)`;

    const playheadGlow = isMultiStemWaveform
      ? "0 0 6px rgba(255,255,255,0.92), 0 0 10px rgba(148,163,184,0.45)"
      : `0 0 6px rgba(255,255,255,0.9), 0 0 8px ${effectiveAccentColor}`;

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
            {/* Subtle played progress wash (neutral on multi-stem waves so stem colors stay pure) */}
            <div
              ref={playedOverlayRef}
              className="pointer-events-none absolute inset-0 origin-left will-change-transform"
              style={{
                background: playedWashGradient,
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
            {gridSvg.introX !== null && (
              <>
                <line
                  x1={gridSvg.introX}
                  y1={0}
                  x2={gridSvg.introX}
                  y2={gridSvg.height}
                  stroke="rgba(9, 12, 18, 0.78)"
                  strokeWidth={2.6}
                />
                <line
                  x1={gridSvg.introX}
                  y1={0}
                  x2={gridSvg.introX}
                  y2={gridSvg.height}
                  stroke="#38bdf8"
                  strokeWidth={1.35}
                  strokeDasharray="2.5 1.5"
                />
              </>
            )}
            {gridSvg.outroX !== null && (
              <>
                <line
                  x1={gridSvg.outroX}
                  y1={0}
                  x2={gridSvg.outroX}
                  y2={gridSvg.height}
                  stroke="rgba(9, 12, 18, 0.78)"
                  strokeWidth={2.6}
                />
                <line
                  x1={gridSvg.outroX}
                  y1={0}
                  x2={gridSvg.outroX}
                  y2={gridSvg.height}
                  stroke={exiting ? "#fbbf24" : "#fb923c"}
                  strokeWidth={1.35}
                  strokeDasharray="2.5 1.5"
                />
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
                boxShadow: playheadGlow,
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
              backgroundColor: effectiveAccentColor,
              boxShadow: `0 0 6px ${effectiveAccentColor}`,
            }}
          />
        )}
      </div>
    );
  }
);
