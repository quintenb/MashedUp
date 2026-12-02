import { headers } from "next/headers";
import { PackHubBrowser } from "@/components/PackHubBrowser";
import { resolveRequestOrigin } from "@/lib/request";
import { listPublishedPacks, listPublishedSets } from "@/lib/storage";

export const dynamic = "force-dynamic";

export default async function HomePage() {
  const hdrs = await headers();
  const origin = resolveRequestOrigin(hdrs);

  const [packsResult, setsResult] = await Promise.allSettled([
    listPublishedPacks(),
    listPublishedSets(),
  ]);

  const packsFailed = packsResult.status === "rejected";
  const setsFailed = setsResult.status === "rejected";

  if (packsFailed) {
    console.error("HomePage listPublishedPacks failed:", packsResult.reason);
  }
  if (setsFailed) {
    console.error("HomePage listPublishedSets failed:", setsResult.reason);
  }

  const packs = packsResult.status === "fulfilled" ? packsResult.value : [];
  const sets = setsResult.status === "fulfilled" ? setsResult.value : [];

  let loadError: string | null = null;
  if (packsFailed && setsFailed) {
    loadError =
      "Unable to load published Sample Packs and Sample Sets right now. Please refresh to try again.";
  } else if (packsFailed) {
    loadError =
      "Unable to load Sample Packs right now. Showing Sample Sets while storage recovers.";
  } else if (setsFailed) {
    loadError =
      "Unable to load Sample Sets right now. Showing Sample Packs while storage recovers.";
  }

  return (
    <PackHubBrowser
      initialPacks={packs}
      initialSets={sets}
      origin={origin}
      loadError={loadError}
    />
  );
}
