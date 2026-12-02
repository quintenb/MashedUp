import type { Metadata } from "next";
import Link from "next/link";
import "./globals.css";

export const metadata: Metadata = {
  title: "MashedUp Packs & Sets Hub",
  description:
    "Shareable, installable multi-track 3-stem Sample Packs and live Sample Sets for MashedUp Studio.",
};

export default function RootLayout({
  children,
}: {
  children: React.ReactNode;
}) {
  return (
    <html lang="en" className="dark">
      <body className="min-h-screen bg-[#0a0a0d] text-zinc-100 antialiased">
        <header className="sticky top-0 z-30 border-b border-white/[0.08] bg-[#101014]/90 backdrop-blur-md">
          <div className="mx-auto flex h-14 max-w-6xl items-center justify-between px-4 sm:px-6">
            <Link href="/" className="flex items-center gap-2.5">
              <span className="flex size-7 items-center justify-center rounded-lg bg-gradient-to-br from-sky-500 via-blue-600 to-purple-600 font-mono text-xs font-extrabold text-white shadow-sm">
                MU
              </span>
              <div className="flex flex-col">
                <span className="text-sm font-bold tracking-wider text-white">
                  MASHEDUP
                </span>
                <span className="text-[10px] font-medium tracking-widest text-zinc-400 uppercase">
                  Packs &amp; Sets Hub
                </span>
              </div>
            </Link>

            <div className="flex items-center gap-3 text-xs text-zinc-400">
              <span className="hidden rounded-full border border-white/10 bg-white/[0.04] px-2.5 py-1 font-mono text-[11px] sm:inline-block">
                3-Stem · Beatgrid · Smart Loops
              </span>
            </div>
          </div>
        </header>

        <main className="mx-auto max-w-6xl px-4 py-8 sm:px-6">{children}</main>
      </body>
    </html>
  );
}
