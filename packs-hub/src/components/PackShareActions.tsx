"use client";

import React, { useState } from "react";
import { Check, Copy, Link2, Terminal } from "lucide-react";

interface PackShareActionsProps {
  packId: string;
  shareUrl: string;
}

export const PackShareActions: React.FC<PackShareActionsProps> = ({
  packId,
  shareUrl,
}) => {
  const [copiedUrl, setCopiedUrl] = useState(false);
  const [copiedId, setCopiedId] = useState(false);

  const copyText = async (text: string, which: "url" | "id") => {
    try {
      await navigator.clipboard.writeText(text);
      if (which === "url") {
        setCopiedUrl(true);
        setTimeout(() => setCopiedUrl(false), 2000);
      } else {
        setCopiedId(true);
        setTimeout(() => setCopiedId(false), 2000);
      }
    } catch {
      // Ignore clipboard failures
    }
  };

  return (
    <div className="flex flex-wrap items-center gap-2">
      <button
        type="button"
        onClick={() => void copyText(shareUrl, "url")}
        className="inline-flex h-9 items-center gap-2 rounded-lg bg-sky-600 px-4 text-xs font-semibold text-white transition-colors hover:bg-sky-500"
      >
        {copiedUrl ? (
          <>
            <Check className="size-3.5" />
            Install Link Copied!
          </>
        ) : (
          <>
            <Link2 className="size-3.5" />
            Copy Share / Install Link
          </>
        )}
      </button>

      <button
        type="button"
        onClick={() => void copyText(packId, "id")}
        className="inline-flex h-9 items-center gap-2 rounded-lg border border-white/12 bg-white/[0.05] px-3 font-mono text-xs text-zinc-200 transition-colors hover:bg-white/[0.1]"
      >
        {copiedId ? (
          <>
            <Check className="size-3.5 text-emerald-400" />
            Copied ID
          </>
        ) : (
          <>
            <Terminal className="size-3.5 text-zinc-400" />
            {packId}
            <Copy className="size-3 text-zinc-500" />
          </>
        )}
      </button>
    </div>
  );
};
