const SAFE_HOST_RE = /^[a-zA-Z0-9.\-:\[\]]+$/;

function parseHost(raw: string | null): string {
  if (!raw) return "";
  const first = raw.split(",")[0]?.trim() ?? "";
  if (!first || !SAFE_HOST_RE.test(first)) return "";
  return first;
}

function isLocalHost(host: string): boolean {
  const lower = host.toLowerCase();
  return (
    lower === "localhost" ||
    lower.startsWith("localhost:") ||
    lower === "127.0.0.1" ||
    lower.startsWith("127.0.0.1:") ||
    lower === "[::1]" ||
    lower.startsWith("[::1]:")
  );
}

export function resolveRequestOrigin(
  hdrs: Headers,
  fallbackHost = ""
): string {
  const host =
    parseHost(hdrs.get("x-forwarded-host")) ||
    parseHost(hdrs.get("host")) ||
    parseHost(fallbackHost);

  if (!host) return "";

  const rawProto = hdrs
    .get("x-forwarded-proto")
    ?.split(",")[0]
    ?.trim()
    .toLowerCase();

  let proto: "http" | "https";
  if (rawProto === "http" || rawProto === "https") {
    proto = rawProto;
  } else {
    proto = isLocalHost(host) ? "http" : "https";
  }

  return `${proto}://${host}`;
}
