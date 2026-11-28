import { headers } from "next/headers";
import { PackHubBrowser } from "@/components/PackHubBrowser";
import { listPublishedPacks } from "@/lib/storage";

export const dynamic = "force-dynamic";

export default async function HomePage() {
  const hdrs = await headers();
  const host = hdrs.get("host") ?? "";
  const proto = hdrs.get("x-forwarded-proto") ?? "https";
  const origin = host ? `${proto}://${host}` : "";

  let packs = [] as Awaited<ReturnType<typeof listPublishedPacks>>;
  try {
    packs = await listPublishedPacks();
  } catch (err) {
    console.error("HomePage listPublishedPacks failed:", err);
  }

  return <PackHubBrowser initialPacks={packs} origin={origin} />;
}
