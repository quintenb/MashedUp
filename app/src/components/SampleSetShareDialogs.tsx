import React, { useEffect, useRef, useState } from "react";
import {
  Check,
  Cloud,
  CloudOff,
  Copy,
  Disc3,
  Download,
  Layers,
  Link2,
  Loader2,
  Share2,
  Sliders,
  Upload,
} from "lucide-react";
import { api, isTauri } from "@/api";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Progress } from "@/components/ui/progress";
import { ScrollArea } from "@/components/ui/scroll-area";
import { Textarea } from "@/components/ui/textarea";
import { cn } from "@/lib/utils";
import {
  CAMELOT_COLORS,
  STEM_META,
  normalizeStemType,
  type HubSetDetailDto,
  type MashupSetDto,
  type PackProgressEvent,
} from "@/types";

const ACCENT_OPTIONS: { id: string; label: string; swatch: string }[] = [
  { id: "teal", label: "Emerald", swatch: "#14b8a6" },
  { id: "blue", label: "Cobalt", swatch: "#3b82f6" },
  { id: "purple", label: "Violet", swatch: "#a855f7" },
  { id: "amber", label: "Gold", swatch: "#f59e0b" },
  { id: "rose", label: "Crimson", swatch: "#f43f5e" },
  { id: "indigo", label: "Indigo", swatch: "#6366f1" },
];

export function formatBytesCompact(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB"];
  let val = bytes;
  let idx = 0;
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024;
    idx++;
  }
  return `${val >= 100 || idx === 0 ? val.toFixed(0) : val.toFixed(1)} ${units[idx]}`;
}

interface ShareSampleSetDialogProps {
  set: MashupSetDto | null;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onSetsChanged: () => void;
  onNotify: (msg: string) => void;
}

export const ShareSampleSetDialog: React.FC<ShareSampleSetDialogProps> = ({
  set,
  open,
  onOpenChange,
  onSetsChanged,
  onNotify,
}) => {
  const [author, setAuthor] = useState("");
  const [description, setDescription] = useState("");
  const [tags, setTags] = useState("");
  const [accent, setAccent] = useState("teal");
  const [busy, setBusy] = useState<"publish" | "unpublish" | null>(null);
  const [shareUrl, setShareUrl] = useState<string | null>(null);
  const [hasToken, setHasToken] = useState(false);
  const [copied, setCopied] = useState(false);
  const [progress, setProgress] = useState<PackProgressEvent | null>(null);
  const initializedSetIdRef = useRef<string | null>(null);

  useEffect(() => {
    if (!open) {
      initializedSetIdRef.current = null;
      return;
    }
    if (!set) return;
    if (initializedSetIdRef.current === set.id) return;
    initializedSetIdRef.current = set.id;
    setAuthor(set.author || "");
    setDescription(set.description || "");
    setTags((set.tags ?? []).join(", "));
    setAccent(set.accent_color || "teal");
    setShareUrl(set.published_url ?? null);
    setHasToken(Boolean(set.has_publish_token));
    setCopied(false);
    setProgress(null);
  }, [open, set]);

  useEffect(() => {
    if (!open || !isTauri()) return;
    const unlisten = api.onPackProgress((evt) => {
      if (evt.operation === "publish_set") {
        setProgress(evt);
        if (evt.progress >= 1) {
          window.setTimeout(() => {
            setProgress((prev) => (prev && prev.progress >= 1 ? null : prev));
          }, 1400);
        }
      }
    });
    return () => {
      unlisten.then((u) => u()).catch(() => {});
    };
  }, [open]);

  if (!set) return null;

  const handleCopy = async (url: string) => {
    try {
      await navigator.clipboard.writeText(url);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 2000);
      onNotify("Copied Sample Set share link!");
    } catch {
      onNotify(url);
    }
  };

  const handlePublish = async () => {
    if (busy) return;
    setBusy("publish");
    try {
      const parsedTags = tags
        .split(",")
        .map((t) => t.trim().replace(/^#/, ""))
        .filter(Boolean);
      const res = await api.publishSampleSet(set.id, {
        author: author.trim() || null,
        description: description.trim() || null,
        tags: parsedTags,
        accent_color: accent,
      });
      setShareUrl(res.share_url);
      setHasToken(true);
      onSetsChanged();
      try {
        await navigator.clipboard.writeText(res.share_url);
        setCopied(true);
        window.setTimeout(() => setCopied(false), 2400);
        onNotify(`Published "${set.name}"! Share URL copied to clipboard.`);
      } catch {
        onNotify(`Published "${set.name}": ${res.share_url}`);
      }
    } catch (e) {
      onNotify(`Share failed: ${String(e)}`);
    } finally {
      setBusy(null);
    }
  };

  const handleUnpublish = async () => {
    if (busy) return;
    setBusy("unpublish");
    try {
      await api.unpublishSampleSet(set.id);
      setShareUrl(null);
      setHasToken(false);
      onSetsChanged();
      onNotify(`Removed "${set.name}" from the Online Hub`);
    } catch (e) {
      onNotify(`Unpublish failed: ${String(e)}`);
    } finally {
      setBusy(null);
    }
  };

  const isPublished = Boolean(shareUrl);
  const canUpdateOrUnpublish = !isPublished || hasToken;

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle className="flex min-w-0 items-center gap-2">
            <Share2 className="size-4 shrink-0 text-emerald-400" />
            <span className="truncate">Share Sample Set: {set.name}</span>
          </DialogTitle>
          <DialogDescription>
            Uploads compact lossless 3-stem clips for every pad in this set ({set.master_bpm.toFixed(1)}{" "}
            BPM · {set.master_camelot}) to Vercel Blob and creates a shareable URL anyone can import.
          </DialogDescription>
        </DialogHeader>

        {shareUrl && (
          <div className="min-w-0 space-y-2 rounded-lg border border-emerald-500/35 bg-emerald-500/[0.08] p-3">
            <div className="flex items-center justify-between gap-2">
              <span className="flex items-center gap-1.5 text-xs font-semibold text-emerald-300">
                <Cloud className="size-3.5 shrink-0" />
                Live Share URL
              </span>
              <Button
                size="xs"
                variant="default"
                onClick={() => void handleCopy(shareUrl)}
                className="h-6 shrink-0 gap-1 bg-emerald-600 px-2.5 text-[11px] text-white hover:bg-emerald-500"
              >
                {copied ? <Check className="size-3" /> : <Copy className="size-3" />}
                {copied ? "Copied!" : "Copy Link"}
              </Button>
            </div>
            <div className="flex min-w-0 items-center gap-2 rounded-md border border-emerald-500/20 bg-black/45 px-2.5 py-1.5 font-mono text-[11px] text-emerald-200">
              <Link2 className="size-3 shrink-0 opacity-75" />
              <span className="min-w-0 flex-1 truncate select-all">{shareUrl}</span>
            </div>
            <p className="text-[11px] text-emerald-200/75">
              Send this URL to another MashedUp user — they can paste it in{" "}
              <strong className="text-emerald-100">SETS → Load</strong> or{" "}
              <strong className="text-emerald-100">Sample Sets → Import URL</strong> to load the
              full set.
            </p>
          </div>
        )}

        {canUpdateOrUnpublish && (
          <div className="grid gap-3">
            <div className="grid grid-cols-2 gap-2.5">
              <div className="space-y-1">
                <Label className="text-xs">Author / DJ Name</Label>
                <Input
                  value={author}
                  onChange={(e) => setAuthor(e.target.value)}
                  placeholder="e.g. Your DJ Name"
                  className="h-8 text-xs"
                />
              </div>
              <div className="space-y-1">
                <Label className="text-xs">Tags (comma separated)</Label>
                <Input
                  value={tags}
                  onChange={(e) => setTags(e.target.value)}
                  placeholder="house, mashup, peak-hour"
                  className="h-8 text-xs"
                />
              </div>
            </div>

            <div className="space-y-1">
              <Label className="text-xs">Description (optional)</Label>
              <Textarea
                value={description}
                onChange={(e) => setDescription(e.target.value)}
                placeholder="Notes on the vibe, scenes, or transitions..."
                className="min-h-[56px] text-xs"
              />
            </div>

            <div className="flex items-center gap-2">
              <Label className="text-xs">Accent</Label>
              <div className="flex items-center gap-1.5">
                {ACCENT_OPTIONS.map((a) => (
                  <button
                    key={a.id}
                    type="button"
                    title={a.label}
                    onClick={() => setAccent(a.id)}
                    className={cn(
                      "size-5 rounded-full transition-transform hover:scale-110",
                      accent === a.id &&
                        "ring-2 ring-white ring-offset-2 ring-offset-popover"
                    )}
                    style={{ backgroundColor: a.swatch }}
                  />
                ))}
              </div>
            </div>
          </div>
        )}

        {progress && (
          <div className="space-y-1.5 rounded-lg border border-sky-500/35 bg-sky-500/10 px-3 py-2">
            <div className="flex items-center justify-between text-xs">
              <span className="flex items-center gap-1.5 font-medium text-sky-200">
                <Loader2 className="size-3.5 animate-spin text-sky-400" />
                {progress.stage}
              </span>
              <span className="font-mono text-[11px] text-sky-300">
                {Math.round(progress.progress * 100)}%
                {progress.bytes_total > 1 &&
                  ` · ${formatBytesCompact(progress.bytes_done)} / ${formatBytesCompact(progress.bytes_total)}`}
              </span>
            </div>
            <Progress value={Math.round(progress.progress * 100)} className="h-1.5" />
          </div>
        )}

        <DialogFooter className="flex-wrap gap-2">
          {isPublished && hasToken && (
            <Button
              variant="outline"
              size="sm"
              disabled={busy !== null}
              onClick={() => void handleUnpublish()}
              className="mr-auto gap-1.5 text-destructive hover:bg-destructive/15 hover:text-destructive"
            >
              {busy === "unpublish" ? (
                <Loader2 className="size-3.5 animate-spin" />
              ) : (
                <CloudOff className="size-3.5" />
              )}
              Unpublish
            </Button>
          )}
          <Button variant="outline" size="sm" onClick={() => onOpenChange(false)}>
            Close
          </Button>
          {canUpdateOrUnpublish && (
            <Button
              size="sm"
              disabled={busy !== null}
              onClick={() => void handlePublish()}
              className="gap-1.5"
            >
              {busy === "publish" ? (
                <Loader2 className="size-3.5 animate-spin" />
              ) : isPublished ? (
                <Upload className="size-3.5" />
              ) : (
                <Share2 className="size-3.5" />
              )}
              {isPublished ? "Update Online" : "Publish & Copy Share URL"}
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
};

interface ImportSampleSetDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  initialUrl?: string;
  initialDetail?: HubSetDetailDto | null;
  onImported: (set: MashupSetDto, loadedIntoBank: boolean) => void;
  onNotify: (msg: string) => void;
}

export const ImportSampleSetDialog: React.FC<ImportSampleSetDialogProps> = ({
  open,
  onOpenChange,
  initialUrl = "",
  initialDetail = null,
  onImported,
  onNotify,
}) => {
  const [urlInput, setUrlInput] = useState(initialUrl);
  const [detail, setDetail] = useState<HubSetDetailDto | null>(initialDetail);
  const [busy, setBusy] = useState<"inspect" | "import" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [progress, setProgress] = useState<PackProgressEvent | null>(null);
  const sessionRef = useRef(0);

  useEffect(() => {
    sessionRef.current += 1;
    if (!open) {
      setBusy(null);
      setProgress(null);
      return;
    }
    setUrlInput(initialUrl);
    setDetail(initialDetail);
    setBusy(null);
    setError(null);
    setProgress(null);
  }, [open, initialUrl, initialDetail]);

  const handleOpenChange = (nextOpen: boolean) => {
    if (!nextOpen && busy !== null) return;
    onOpenChange(nextOpen);
  };

  useEffect(() => {
    if (!open || !isTauri()) return;
    const unlisten = api.onPackProgress((evt) => {
      if (evt.operation === "install_set_hub") {
        setProgress(evt);
        if (evt.progress >= 1) {
          window.setTimeout(() => {
            setProgress((prev) => (prev && prev.progress >= 1 ? null : prev));
          }, 1400);
        }
      }
    });
    return () => {
      unlisten.then((u) => u()).catch(() => {});
    };
  }, [open]);

  const handleInspect = async (overrideUrl?: string) => {
    const target = (overrideUrl ?? urlInput).trim();
    if (!target || busy) return;
    const session = sessionRef.current;
    setBusy("inspect");
    setError(null);
    try {
      const fetched = await api.fetchHubSampleSet(target);
      if (sessionRef.current !== session) return;
      setDetail(fetched);
    } catch (e) {
      if (sessionRef.current !== session) return;
      setError(String(e));
    } finally {
      if (sessionRef.current === session) {
        setBusy(null);
      }
    }
  };

  const handleInstall = async (loadImmediately: boolean) => {
    if (!detail || busy) return;
    const session = sessionRef.current;
    setBusy("import");
    setError(null);
    try {
      const installed = await api.installHubSampleSet(detail.share_url);
      let loaded = false;
      if (loadImmediately) {
        await api.loadMashupSet(installed.id);
        loaded = true;
      }
      if (sessionRef.current !== session) return;
      onImported(installed, loaded);
      onOpenChange(false);
    } catch (e) {
      if (sessionRef.current !== session) return;
      const msg = String(e);
      setError(msg);
      onNotify(`Import failed: ${msg}`);
    } finally {
      if (sessionRef.current === session) {
        setBusy(null);
      }
    }
  };

  const manifest = detail?.manifest ?? null;
  const tracksByKey = new Map((manifest?.tracks ?? []).map((t) => [t.track_key, t]));
  const totalBytes = manifest
    ? manifest.samples.reduce(
        (sum, s) => sum + s.stems.reduce((stSum, st) => stSum + (st.size_bytes || 0), 0),
        0
      )
    : 0;
  const masterKeyColor = manifest
    ? CAMELOT_COLORS[manifest.master_camelot.toUpperCase()] ?? "#d4d4d8"
    : "#d4d4d8";

  return (
    <Dialog open={open} onOpenChange={handleOpenChange}>
      <DialogContent className="sm:max-w-xl">
        <DialogHeader>
          <DialogTitle className="flex min-w-0 items-center gap-2">
            <Sliders className="size-4 shrink-0 text-emerald-400" />
            <span className="truncate">
              {manifest ? manifest.name : "Import Sample Set from URL"}
            </span>
          </DialogTitle>
          <DialogDescription>
            {manifest
              ? `by ${manifest.author || "Unknown DJ"} · ${manifest.master_bpm.toFixed(1)} BPM · ${manifest.master_camelot} · ${manifest.samples.length} samples · ${formatBytesCompact(totalBytes)}`
              : "Paste a MashedUp Sample Set manifest/share URL or a Set ID from your connected Vercel Blob store."}
          </DialogDescription>
        </DialogHeader>

        {!manifest && (
          <div className="flex gap-2">
            <div className="relative flex-1">
              <Link2 className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-emerald-400" />
              <Input
                autoFocus
                value={urlInput}
                onChange={(e) => setUrlInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && urlInput.trim()) {
                    void handleInspect();
                  }
                }}
                placeholder="https://...public.blob.vercel-storage.com/sets/.../manifest.json"
                className="h-9 pl-8 text-xs"
              />
            </div>
            <Button
              disabled={!urlInput.trim() || busy !== null}
              onClick={() => void handleInspect()}
              className="h-9 shrink-0 gap-1.5"
            >
              {busy === "inspect" ? (
                <Loader2 className="size-3.5 animate-spin" />
              ) : (
                <Download className="size-3.5" />
              )}
              Inspect
            </Button>
          </div>
        )}

        {error && (
          <div className="rounded-lg border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive">
            {error}
          </div>
        )}

        {manifest && (
          <>
            <div className="flex flex-wrap items-center gap-1.5 font-mono text-[11px]">
              <span className="rounded bg-white/[0.06] px-2 py-0.5 text-zinc-100">
                {manifest.master_bpm.toFixed(1)} BPM
              </span>
              <span
                className="rounded border border-white/10 bg-black/40 px-2 py-0.5 font-semibold"
                style={{ color: masterKeyColor }}
              >
                {manifest.master_camelot}
              </span>
              <span className="inline-flex items-center gap-1 rounded bg-white/[0.06] px-2 py-0.5 text-zinc-200">
                <Layers className="size-3 text-emerald-400" />
                {manifest.samples.length}{" "}
                {manifest.samples.length === 1 ? "sample" : "samples"}
              </span>
              <span className="rounded bg-white/[0.06] px-2 py-0.5 text-zinc-300">
                {manifest.tracks.length}{" "}
                {manifest.tracks.length === 1 ? "track" : "tracks"}
              </span>
              <span className="rounded bg-white/[0.06] px-2 py-0.5 text-zinc-400">
                {formatBytesCompact(totalBytes)}
              </span>
            </div>

            {manifest.description && (
              <p className="text-xs text-zinc-300">{manifest.description}</p>
            )}

            <ScrollArea className="max-h-64 rounded-lg border border-border bg-background/60 p-2">
              <div className="flex flex-col gap-1.5">
                {manifest.samples.map((smp, idx) => {
                  const trk = tracksByKey.get(smp.track_key);
                  const bpm = smp.bpm_override ?? trk?.avg_bpm;
                  const key = smp.camelot_override ?? trk?.camelot_key;
                  const camColor = key
                    ? CAMELOT_COLORS[key.toUpperCase()]
                    : undefined;
                  const stems =
                    smp.active_stems?.length > 0 ? smp.active_stems : [smp.stem_type];
                  return (
                    <div
                      key={`${smp.sample_key}_${idx}`}
                      className="flex items-center gap-2.5 rounded-md border border-white/[0.06] bg-card px-2.5 py-2 text-xs"
                    >
                      <span className="w-5 font-mono text-[11px] text-zinc-500">
                        {idx + 1}
                      </span>
                      <div className="min-w-0 flex-1">
                        <div className="truncate font-semibold text-zinc-100">
                          {smp.label}
                        </div>
                        <div className="truncate text-[11px] text-zinc-400">
                          {trk?.title ?? "Sample"}
                          {trk?.artist ? ` · ${trk.artist}` : ""}
                        </div>
                      </div>
                      <div className="flex shrink-0 items-center gap-1 font-mono text-[10px]">
                        {stems.map((st) => {
                          const meta = STEM_META[normalizeStemType(st)];
                          return (
                            <span
                              key={st}
                              className="rounded border border-white/10 bg-black/40 px-1.5 py-0.5 font-bold"
                              style={{ color: meta?.color ?? "#d4d4d8" }}
                            >
                              {meta?.short ?? st.toUpperCase().slice(0, 3)}
                            </span>
                          );
                        })}
                        {bpm != null && bpm > 0 && (
                          <span className="ml-1 text-zinc-300">{Math.round(bpm)} BPM</span>
                        )}
                        {key && (
                          <span
                            className="ml-1 font-semibold"
                            style={{ color: camColor }}
                          >
                            {key}
                          </span>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            </ScrollArea>
          </>
        )}

        {progress && (
          <div className="space-y-1.5 rounded-lg border border-sky-500/35 bg-sky-500/10 px-3 py-2">
            <div className="flex items-center justify-between text-xs">
              <span className="flex items-center gap-1.5 font-medium text-sky-200">
                <Loader2 className="size-3.5 animate-spin text-sky-400" />
                {progress.stage}
              </span>
              <span className="font-mono text-[11px] text-sky-300">
                {Math.round(progress.progress * 100)}%
                {progress.bytes_total > 1 &&
                  ` · ${formatBytesCompact(progress.bytes_done)} / ${formatBytesCompact(progress.bytes_total)}`}
              </span>
            </div>
            <Progress value={Math.round(progress.progress * 100)} className="h-1.5" />
          </div>
        )}

        <DialogFooter className="flex-wrap gap-2">
          {manifest && !initialDetail && (
            <Button
              variant="ghost"
              size="sm"
              disabled={busy !== null}
              onClick={() => setDetail(null)}
              className="mr-auto text-xs"
            >
              Change URL
            </Button>
          )}
          <Button
            variant="outline"
            size="sm"
            disabled={busy !== null}
            onClick={() => handleOpenChange(false)}
          >
            Close
          </Button>
          {manifest && (
            <>
              <Button
                size="sm"
                variant="secondary"
                disabled={busy !== null}
                onClick={() => void handleInstall(false)}
                className="gap-1.5"
              >
                {busy === "import" ? (
                  <Loader2 className="size-3.5 animate-spin" />
                ) : (
                  <Download className="size-3.5" />
                )}
                {detail?.installed_set_id ? "Re-import Set" : "Import Set"}
              </Button>
              <Button
                size="sm"
                disabled={busy !== null}
                onClick={() => void handleInstall(true)}
                className="gap-1.5"
              >
                {busy === "import" ? (
                  <Loader2 className="size-3.5 animate-spin" />
                ) : (
                  <Disc3 className="size-3.5" />
                )}
                Import &amp; Load
              </Button>
            </>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
};
