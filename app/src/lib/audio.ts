/** Convert linear peak amplitude [0..1+] to dBFS clamped to [-60, 6] for audio/ui Meter. */
export function linearToDb(linear: number): number {
  if (!Number.isFinite(linear) || linear <= 0.001) {
    return -60;
  }
  return Math.max(-60, Math.min(6, 20 * Math.log10(linear)));
}
