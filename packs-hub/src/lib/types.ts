export interface PackSectionEntry {
  label: string;
  start_beat: number;
  end_beat: number;
  start_sec: number;
  end_sec: number;
}

export interface PackLoopEntry {
  id: string;
  stem_type: "drums" | "bass" | "melody" | "vocals" | string;
  active_stems: string[];
  slot_order: number;
  label: string;
  lyrics_text: string | null;
  start_beat: number;
  end_beat: number;
  bar_count: number;
  pickup_ms: number;
  energy_score: number;
  seam_score: number;
  warp_mode: string;
  is_pinned: boolean;
  is_hidden: boolean;
}

export interface PackStemAsset {
  stem_type: "drums" | "bass" | "melody" | "vocals" | string;
  filename: string;
  ext: string;
  size_bytes: number;
  url?: string | null;
}

export interface PackTrackManifest {
  track_key: string;
  title: string;
  artist: string | null;
  duration_sec: number;
  avg_bpm: number | null;
  musical_key: string | null;
  camelot_key: string | null;
  is_variable_bpm: boolean;
  color: string | null;
  artwork_filename?: string | null;
  artwork_url?: string | null;
  beat_times: number[];
  downbeat_indices: number[];
  sections: PackSectionEntry[];
  loops: PackLoopEntry[];
  stems: PackStemAsset[];
}

export interface PackManifest {
  format_version: number;
  id: string;
  name: string;
  author: string;
  description: string;
  tags: string[];
  version: string;
  accent_color: string | null;
  cover_filename?: string | null;
  cover_url?: string | null;
  created_at: string;
  updated_at: string;
  tracks: PackTrackManifest[];
}

export interface PackTrackPreview {
  track_key: string;
  title: string;
  artist: string | null;
  avg_bpm: number | null;
  camelot_key: string | null;
  duration_sec: number;
  loop_count: number;
  artwork_url: string | null;
}

export interface PackSummary {
  id: string;
  name: string;
  author: string;
  description: string;
  tags: string[];
  version: string;
  accent_color: string | null;
  cover_url: string | null;
  track_count: number;
  loop_count: number;
  bpm_min: number | null;
  bpm_max: number | null;
  camelot_keys: string[];
  total_size_bytes: number;
  installs: number;
  created_at: string;
  updated_at: string;
  tracks_preview: PackTrackPreview[];
}

export interface StoredPackCatalogEntry extends PackSummary {
  delete_token_hash: string;
  manifest_url: string;
}

export const CAMELOT_COLORS: Record<string, string> = {
  "1A": "#10b981",
  "1B": "#34d399",
  "2A": "#22c55e",
  "2B": "#4ade80",
  "3A": "#84cc16",
  "3B": "#a3e635",
  "4A": "#eab308",
  "4B": "#facc15",
  "5A": "#f97316",
  "5B": "#fb923c",
  "6A": "#f43f5e",
  "6B": "#fb7185",
  "7A": "#ef4444",
  "7B": "#f87171",
  "8A": "#ec4899",
  "8B": "#f472b6",
  "9A": "#a855f7",
  "9B": "#c084fc",
  "10A": "#6366f1",
  "10B": "#818cf8",
  "11A": "#38bdf8",
  "11B": "#7dd3fc",
  "12A": "#14b8a6",
  "12B": "#2dd4bf",
};

export function formatBytes(bytes: number): string {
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

export function formatDuration(sec: number): string {
  if (!Number.isFinite(sec) || sec <= 0) return "0:00";
  const total = Math.round(sec);
  const m = Math.floor(total / 60);
  const s = total % 60;
  return `${m}:${String(s).padStart(2, "0")}`;
}
