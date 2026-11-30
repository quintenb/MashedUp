import React from "react";
import { Trash2 } from "lucide-react";
import { cn } from "@/lib/utils";

export interface DragDeleteMorphOverlayProps {
  active: boolean;
  armed: boolean;
  badge: string;
  idleLabel: string;
  armedLabel: string;
  className?: string;
}

/**
 * Hit-test pointer coordinates against an active header-morph delete dropzone.
 * Works reliably in Tauri v2 macOS WKWebView without relying on HTML5 DnD events.
 */
export function isPointerOverDeleteDropzone(clientX: number, clientY: number): boolean {
  const el = document.elementFromPoint(clientX, clientY);
  return Boolean(el?.closest('[data-delete-dropzone="true"]'));
}

/**
 * Recessed hardware drop bay that cross-fades cleanly inside an existing header bar
 * (`position: absolute; inset: 0`) so appearing/arming causes zero layout shift.
 */
export const DragDeleteMorphOverlay: React.FC<DragDeleteMorphOverlayProps> = React.memo(
  ({ active, armed, badge, idleLabel, armedLabel, className }) => {
    return (
      <div
        data-delete-dropzone={active ? "true" : undefined}
        data-armed={armed ? "true" : "false"}
        aria-hidden={!active}
        className={cn(
          "drag-delete-bay absolute inset-0 z-20 flex items-center justify-center gap-2.5 px-3 select-none transition-all duration-150",
          active
            ? "pointer-events-auto opacity-100"
            : "pointer-events-none opacity-0",
          armed ? "text-white" : "text-red-300",
          className
        )}
      >
        <span
          aria-hidden="true"
          className={cn(
            "size-2 shrink-0 rounded-full transition-all duration-150",
            armed
              ? "bg-red-400 opacity-100 shadow-[0_0_10px_2px_rgba(248,113,113,0.95)]"
              : "bg-red-400/80 opacity-55"
          )}
        />
        <Trash2
          aria-hidden="true"
          className={cn(
            "size-3.5 shrink-0 transition-transform duration-150",
            armed && "scale-110"
          )}
        />
        <span
          className={cn(
            "shrink-0 rounded border px-1.5 py-0.5 font-mono text-[10px] font-bold tracking-wider uppercase transition-colors duration-150",
            armed
              ? "border-red-300/80 bg-red-500 text-white shadow-sm"
              : "border-red-400/45 bg-red-500/20 text-red-200"
          )}
        >
          {badge}
        </span>
        <span className="min-w-0 truncate text-xs font-semibold">
          {armed ? armedLabel : idleLabel}
        </span>
      </div>
    );
  }
);
