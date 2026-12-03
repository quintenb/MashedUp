import React, { useEffect, useRef } from "react";
import { liveMeters } from "@/lib/liveMeters";
import { cn } from "@/lib/utils";
import type { MidiNoteEvent } from "@/types";

interface SlotMidiRollProps {
  notes: readonly MidiNoteEvent[];
  totalBeats: number;
  laneIdx?: number;
  previewMode?: boolean;
  playing: boolean;
  queued?: boolean;
  exiting?: boolean;
  color: string;
  compact?: boolean;
  className?: string;
}

/**
 * Compact HiDPI mini Piano Roll preview rendered inside Sample Bank & Picker MIDI cards.
 * Mirrors `SlotWaveform` with crisp bar/beat gridlines, velocity-shaded MIDI note bars,
 * and a live 60fps sweeping playhead synced directly to `liveMeters.subscribeLaneProgress`.
 */
export const SlotMidiRoll: React.FC<SlotMidiRollProps> = React.memo(
  ({
    notes,
    totalBeats,
    laneIdx,
    previewMode = false,
    playing,
    queued = false,
    exiting = false,
    color,
    compact = false,
    className,
  }) => {
    const containerRef = useRef<HTMLDivElement | null>(null);
    const canvasRef = useRef<HTMLCanvasElement | null>(null);
    const playheadRef = useRef<HTMLDivElement | null>(null);
    const progressFillRef = useRef<HTMLDivElement | null>(null);

    const safeTotalBeats = Math.max(0.25, Number.isFinite(totalBeats) ? totalBeats : 16);

    // Draw notes + beat/bar gridlines onto HiDPI canvas whenever notes, color, or size changes
    useEffect(() => {
      const container = containerRef.current;
      const canvas = canvasRef.current;
      if (!container || !canvas) return;

      const draw = () => {
        const rect = container.getBoundingClientRect();
        const width = Math.max(1, Math.round(rect.width));
        const height = Math.max(1, Math.round(rect.height));
        const dpr = window.devicePixelRatio || 1;
        const pxW = Math.max(1, Math.round(width * dpr));
        const pxH = Math.max(1, Math.round(height * dpr));
        if (canvas.width !== pxW || canvas.height !== pxH) {
          canvas.width = pxW;
          canvas.height = pxH;
        }
        const ctx = canvas.getContext("2d");
        if (!ctx) return;
        ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
        ctx.clearRect(0, 0, width, height);

        // Beat & bar gridlines
        const stepBeats =
          width / safeTotalBeats >= 5
            ? 1
            : (4 / safeTotalBeats) * width >= 6
              ? 4
              : 8;
        for (let b = stepBeats; b < safeTotalBeats - 1e-4; b += stepBeats) {
          const x = Math.round((b / safeTotalBeats) * width) + 0.5;
          const isBar = Math.abs(b % 4) < 1e-4;
          ctx.strokeStyle = isBar
            ? "rgba(255, 255, 255, 0.14)"
            : "rgba(255, 255, 255, 0.05)";
          ctx.lineWidth = 1;
          ctx.beginPath();
          ctx.moveTo(x, 0);
          ctx.lineTo(x, height);
          ctx.stroke();
        }

        if (notes.length === 0) {
          // Subtle empty staff lines
          ctx.strokeStyle = "rgba(255, 255, 255, 0.05)";
          ctx.lineWidth = 1;
          for (let r = 1; r <= 3; r++) {
            const y = Math.round((r / 4) * height) + 0.5;
            ctx.beginPath();
            ctx.moveTo(0, y);
            ctx.lineTo(width, y);
            ctx.stroke();
          }
          return;
        }

        let minPitch = 127;
        let maxPitch = 0;
        for (const n of notes) {
          if (n.pitch < minPitch) minPitch = n.pitch;
          if (n.pitch > maxPitch) maxPitch = n.pitch;
        }
        // Keep at least a 1-octave pitch window so single-note basslines look centered and readable
        const rawSpan = maxPitch - minPitch;
        const pad = rawSpan < 10 ? Math.ceil((10 - rawSpan) / 2) : 2;
        const lo = Math.max(0, minPitch - pad);
        const hi = Math.min(127, maxPitch + pad);
        const span = Math.max(1, hi - lo);

        const padY = compact ? 2.5 : 4;
        const usableH = Math.max(4, height - padY * 2);
        const noteH = Math.max(
          compact ? 2.2 : 3.2,
          Math.min(compact ? 4.5 : 6.5, usableH / Math.max(4, span * 0.65))
        );

        for (const n of notes) {
          const x0 = (n.start_beat / safeTotalBeats) * width;
          const w = Math.max(2.5, (n.duration_beats / safeTotalBeats) * width - 0.8);
          const normY = 1 - (n.pitch - lo) / span;
          const y = padY + normY * Math.max(0, usableH - noteH);
          const velAlpha = 0.52 + 0.48 * Math.max(0, Math.min(1, n.velocity / 127));

          ctx.globalAlpha = playing ? velAlpha : velAlpha * 0.85;
          ctx.fillStyle = exiting ? "#fb923c" : color;
          ctx.beginPath();
          const radius = Math.min(1.5, noteH / 2, w / 2);
          ctx.roundRect(x0, y, w, noteH, radius);
          ctx.fill();

          // Bright leading-edge transient highlight
          ctx.globalAlpha = playing ? 0.55 : 0.3;
          ctx.fillStyle = "#ffffff";
          ctx.fillRect(x0, y, Math.min(1.5, w), noteH);
        }
        ctx.globalAlpha = 1;
      };

      draw();
      if (typeof ResizeObserver === "undefined") return;
      const ro = new ResizeObserver(draw);
      ro.observe(container);
      return () => ro.disconnect();
    }, [notes, safeTotalBeats, color, compact, playing, exiting]);

    // Live 60fps sweeping playhead synced directly to liveMeters without React re-renders
    useEffect(() => {
      const apply = (prog: number) => {
        const clamped = Math.max(0, Math.min(1, Number.isFinite(prog) ? prog : 0));
        const pct = `${(clamped * 100).toFixed(3)}%`;
        if (playheadRef.current) {
          playheadRef.current.style.opacity = "1";
          playheadRef.current.style.left = pct;
        }
        if (progressFillRef.current) {
          progressFillRef.current.style.width = pct;
        }
      };

      if (playing && previewMode) {
        const applyPreview = (posBeats: number) => {
          apply((posBeats % safeTotalBeats) / safeTotalBeats);
        };
        applyPreview(liveMeters.getPlayheadSnapshot().cue_preview_position_sec);
        return liveMeters.subscribePlayhead((snap) => applyPreview(snap.cue_preview_position_sec));
      }

      if (!playing || typeof laneIdx !== "number") {
        if (playheadRef.current) playheadRef.current.style.opacity = "0";
        if (progressFillRef.current) progressFillRef.current.style.width = "0%";
        return;
      }

      apply(liveMeters.getLaneProgress(laneIdx));
      return liveMeters.subscribeLaneProgress(laneIdx, apply);
    }, [laneIdx, playing, previewMode, safeTotalBeats]);

    return (
      <div
        ref={containerRef}
        className={cn(
          "relative overflow-hidden select-none",
          queued && "ring-1 ring-inset ring-white/20",
          className
        )}
      >
        <div
          ref={progressFillRef}
          className="pointer-events-none absolute inset-y-0 left-0"
          style={{
            width: "0%",
            background: exiting
              ? "linear-gradient(90deg, rgba(251,146,60,0.08) 0%, rgba(251,146,60,0.22) 100%)"
              : `linear-gradient(90deg, transparent 0%, color-mix(in srgb, ${color} 18%, transparent) 100%)`,
          }}
        />
        <canvas ref={canvasRef} className="pointer-events-none block size-full" />
        <div
          ref={playheadRef}
          className="pointer-events-none absolute inset-y-0 w-[1.5px] -translate-x-1/2"
          style={{
            opacity: 0,
            backgroundColor: exiting ? "#fdba74" : "#ffffff",
            boxShadow: exiting
              ? "0 0 8px rgba(251, 146, 60, 0.9)"
              : `0 0 8px ${color}, 0 0 3px #ffffff`,
          }}
        />
        {notes.length === 0 && (
          <div className="pointer-events-none absolute inset-0 flex items-center justify-center font-mono text-[9px] font-medium tracking-wide text-muted-foreground/55">
            Empty MIDI · Click Edit
          </div>
        )}
      </div>
    );
  }
);
