import {
  AlertTriangle,
  CheckCircle2,
  Cpu,
  Download,
  FolderOpen,
  Loader2,
  RefreshCw,
  X,
} from "lucide-react";
import { api } from "@/api";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardAction,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import type { IngestRuntimeStatusDto } from "@/types";

interface IngestRuntimeBannerProps {
  status: IngestRuntimeStatusDto | null;
  dismissed: boolean;
  onDismiss: () => void;
  onStartInstall: (force?: boolean) => void;
  onCancelInstall: () => void;
}

export function IngestRuntimeBanner({
  status,
  dismissed,
  onDismiss,
  onStartInstall,
  onCancelInstall,
}: IngestRuntimeBannerProps) {
  if (!status) return null;
  const shouldShow =
    status.installing ||
    !status.ready ||
    status.stage === "error" ||
    (status.ready && status.needs_update);

  if (!shouldShow || (dismissed && !status.installing)) {
    return null;
  }

  const canInstall = status.uv_available && status.worker_source_available;
  const isError = status.stage === "error";
  const isUpdate = status.ready && status.needs_update && !status.installing;

  return (
    <div
      className={
        isError
          ? "flex shrink-0 flex-wrap items-center justify-between gap-2.5 border-b border-destructive/40 bg-destructive/10 px-3.5 py-2 text-xs"
          : status.installing
            ? "flex shrink-0 flex-wrap items-center justify-between gap-2.5 border-b border-sky-500/35 bg-sky-500/10 px-3.5 py-2 text-xs"
            : "flex shrink-0 flex-wrap items-center justify-between gap-2.5 border-b border-amber-500/35 bg-amber-500/10 px-3.5 py-2 text-xs"
      }
    >
      <div className="flex min-w-0 flex-1 items-center gap-2.5">
        {status.installing ? (
          <Loader2 className="size-4 shrink-0 animate-spin text-sky-400" />
        ) : isError ? (
          <AlertTriangle className="size-4 shrink-0 text-destructive" />
        ) : (
          <Cpu className="size-4 shrink-0 text-amber-400" />
        )}
        <div className="flex min-w-0 flex-1 flex-col gap-0.5">
          <div className="flex flex-wrap items-center gap-2">
            <span className="font-semibold text-foreground">
              {status.installing
                ? "Setting up Apple Silicon AI Ingest Engine…"
                : isError
                  ? "AI Ingest Engine setup failed"
                  : isUpdate
                    ? "AI Ingest Engine update available"
                    : "One-time setup required for local AI stem separation"}
            </span>
            {!status.installing && !isError && !isUpdate && (
              <span className="text-muted-foreground">
                Demo tracks, sample packs, MIDI &amp; AU/VST3 plugins work now — install the local
                Python AI engine (~1.5 GB) to separate your own songs.
              </span>
            )}
          </div>
          {(status.installing || isError) && (
            <span className="truncate font-mono text-[11px] text-muted-foreground">
              {isError ? status.error || status.progress_message : status.progress_message}
            </span>
          )}
        </div>
      </div>

      <div className="flex shrink-0 items-center gap-1.5">
        {status.installing ? (
          <Button size="sm" variant="outline" className="h-7 px-2.5 text-xs" onClick={onCancelInstall}>
            Cancel
          </Button>
        ) : (
          <>
            <Button
              size="sm"
              className="h-7 gap-1.5 px-2.5 text-xs"
              disabled={!canInstall}
              onClick={() => onStartInstall(isError)}
            >
              {isUpdate ? (
                <>
                  <RefreshCw className="size-3.5" />
                  Update AI Engine
                </>
              ) : isError ? (
                <>
                  <RefreshCw className="size-3.5" />
                  Retry Setup
                </>
              ) : (
                <>
                  <Download className="size-3.5" />
                  Set Up AI Engine
                </>
              )}
            </Button>
            <Button
              size="icon-sm"
              variant="ghost"
              className="h-7 w-7 text-muted-foreground hover:text-foreground"
              onClick={onDismiss}
              aria-label="Dismiss AI Engine setup banner"
            >
              <X className="size-3.5" />
            </Button>
          </>
        )}
      </div>
    </div>
  );
}

interface IngestRuntimeCardProps {
  status: IngestRuntimeStatusDto | null;
  onStartInstall: (force?: boolean) => void;
  onCancelInstall: () => void;
}

export function IngestRuntimeCard({
  status,
  onStartInstall,
  onCancelInstall,
}: IngestRuntimeCardProps) {
  if (!status) return null;
  const canInstall = status.uv_available && status.worker_source_available;

  return (
    <Card className="border border-border">
      <CardHeader className="border-b border-border/70 pb-3">
        <CardTitle className="flex items-center gap-2 text-sm font-semibold">
          <Cpu className="size-4 text-primary" />
          Local AI Ingest Engine Runtime
        </CardTitle>
        <CardAction>
          {status.installing ? (
            <Badge
              variant="outline"
              className="gap-1 border-sky-500/50 bg-sky-500/10 font-mono text-[10px] text-sky-300"
            >
              <Loader2 className="size-3 animate-spin" />
              INSTALLING
            </Badge>
          ) : status.ready && !status.needs_update ? (
            <Badge
              variant="outline"
              className="gap-1 border-emerald-500/50 bg-emerald-500/10 font-mono text-[10px] text-emerald-300"
            >
              <CheckCircle2 className="size-3" />
              READY
            </Badge>
          ) : status.ready && status.needs_update ? (
            <Badge
              variant="outline"
              className="border-amber-500/50 bg-amber-500/10 font-mono text-[10px] text-amber-300"
            >
              UPDATE AVAILABLE
            </Badge>
          ) : (
            <Badge
              variant="outline"
              className="border-amber-500/50 bg-amber-500/10 font-mono text-[10px] text-amber-300"
            >
              NOT INSTALLED
            </Badge>
          )}
        </CardAction>
        <CardDescription className="text-xs">
          Self-contained Apple Silicon Python 3.12 runtime for local MLX Demucs, RoFormer stem
          separation, beatgrid detection, and Whisper lyric indexing.
        </CardDescription>
      </CardHeader>

      <CardContent className="flex flex-col gap-3 pt-3">
        {(status.installing || status.error) && (
          <div
            className={
              status.error
                ? "rounded-lg border border-destructive/40 bg-destructive/10 px-3 py-2 font-mono text-[11px] text-destructive"
                : "rounded-lg border border-sky-500/30 bg-sky-500/10 px-3 py-2 font-mono text-[11px] text-sky-200"
            }
          >
            {status.error ?? status.progress_message}
          </div>
        )}

        <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
          <div className="rounded-lg border border-border/70 bg-background/50 px-3 py-2">
            <div className="text-[10px] font-medium tracking-wider text-muted-foreground uppercase">
              Audio Formats (FFmpeg)
            </div>
            <div className="mt-0.5 text-xs font-medium text-foreground">
              {status.ffmpeg_available
                ? "FFmpeg detected — WAV, FLAC, MP3, AIFF & M4A/AAC ready"
                : "WAV, FLAC, MP3 & AIFF ready (install `brew install ffmpeg` for M4A/AAC)"}
            </div>
          </div>

          <div className="flex items-center justify-between gap-2 rounded-lg border border-border/70 bg-background/50 px-3 py-2">
            <div className="min-w-0">
              <div className="text-[10px] font-medium tracking-wider text-muted-foreground uppercase">
                Library Data Folder
              </div>
              <div className="mt-0.5 truncate font-mono text-[11px] text-muted-foreground">
                {status.data_dir_path}
              </div>
            </div>
            <Button
              size="icon-sm"
              variant="outline"
              className="h-7 w-7 shrink-0"
              onClick={() => api.revealInFinder(status.data_dir_path).catch(() => {})}
              title="Reveal Library Data Folder in Finder"
            >
              <FolderOpen className="size-3.5" />
            </Button>
          </div>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
          <span className="text-[11px] text-muted-foreground">
            {status.is_bundled
              ? "Standalone macOS bundle · managed via bundled uv"
              : "Development workspace · using local ingest-worker/.venv"}
          </span>

          <div className="flex items-center gap-2">
            {status.installing ? (
              <Button size="sm" variant="outline" className="h-7 text-xs" onClick={onCancelInstall}>
                Cancel Setup
              </Button>
            ) : !status.ready ? (
              <Button
                size="sm"
                className="h-7 gap-1.5 text-xs"
                disabled={!canInstall}
                onClick={() => onStartInstall(false)}
              >
                <Download className="size-3.5" />
                Set Up AI Engine
              </Button>
            ) : (
              <>
                {status.needs_update && (
                  <Button
                    size="sm"
                    className="h-7 gap-1.5 text-xs"
                    disabled={!canInstall}
                    onClick={() => onStartInstall(false)}
                  >
                    <RefreshCw className="size-3.5" />
                    Update AI Engine
                  </Button>
                )}
                <Button
                  size="sm"
                  variant="outline"
                  className="h-7 gap-1.5 text-xs"
                  disabled={!canInstall}
                  onClick={() => onStartInstall(true)}
                >
                  <RefreshCw className="size-3.5" />
                  Reinstall / Repair
                </Button>
              </>
            )}
          </div>
        </div>
      </CardContent>
    </Card>
  );
}
