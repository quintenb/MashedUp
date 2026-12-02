export interface PackSectionEntry {
  label: string;
  start_beat: number;
  end_beat: number;
  start_sec: number;
  end_sec: number;
}

export interface PackLoopEntry {
  id: string;
  stem_type: "drums" | "instrumental" | "vocals" | string;
  active_stems: string[];
  available_stems?: string[];
  slot_order: number;
  label: string;
  lyrics_text: string | null;
  start_beat: number;
  end_beat: number;
  bar_count: number;
  pickup_ms: number;
  intro_beats?: number;
  outro_beats?: number;
  energy_score: number;
  seam_score: number;
  warp_mode: string;
  is_pinned: boolean;
  is_hidden: boolean;
  section_index?: number | null;
  bpm_override?: number | null;
  camelot_override?: string | null;
  musical_key_override?: string | null;
  key_sync?: boolean;
  play_mode?: "loop" | "one_shot" | string;
  quantize_oneshot?: boolean;
  warp_enabled?: boolean;
  start_sec?: number | null;
  end_sec?: number | null;
  color?: string | null;
  prep_slot?: number | null;
  stop_fx?: string;
  stop_fx_beats?: number;
  stop_fx_decay?: number;
  arrangement_json?: string | null;
  clip_offset_sec?: number;
  clip_stems?: PackStemAsset[];
}

export interface PackStemAsset {
  stem_type: "drums" | "instrumental" | "vocals" | string;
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

// ============================================================================
// Sample Sets (Shareable 16-Lane Sample Bank Arrangements + Baked Stem Clips)
// ============================================================================

export interface SetTrackEntry {
  track_key: string;
  title: string;
  artist: string | null;
  duration_sec: number;
  avg_bpm: number | null;
  musical_key: string | null;
  camelot_key: string | null;
  is_variable_bpm: boolean;
  integrated_lufs?: number | null;
  color?: string | null;
  artwork_filename?: string | null;
  artwork_url?: string | null;
  beat_times: number[];
  downbeat_indices: number[];
  sections: PackSectionEntry[];
}

export interface SetSampleAsset {
  stem_type: "drums" | "instrumental" | "vocals" | "audio" | string;
  filename: string;
  ext: string;
  size_bytes: number;
  url?: string | null;
}

export interface SetSampleEntry {
  sample_key: string;
  track_key: string;
  stem_type: "drums" | "instrumental" | "vocals" | string;
  active_stems: string[];
  available_stems?: string[];
  slot_order: number;
  label: string;
  lyrics_text: string | null;
  start_beat: number;
  end_beat: number;
  bar_count: number;
  pickup_ms: number;
  intro_beats?: number;
  outro_beats?: number;
  energy_score: number;
  seam_score: number;
  warp_mode: string;
  is_pinned?: boolean;
  is_hidden?: boolean;
  section_index?: number | null;
  bpm_override?: number | null;
  camelot_override?: string | null;
  musical_key_override?: string | null;
  key_sync?: boolean;
  play_mode?: "loop" | "one_shot" | string;
  quantize_oneshot?: boolean;
  warp_enabled?: boolean;
  start_sec?: number | null;
  end_sec?: number | null;
  color?: string | null;
  prep_slot?: number | null;
  stop_fx?: string;
  stop_fx_beats?: number;
  stop_fx_decay?: number;
  clip_offset_sec: number;
  is_standalone_audio?: boolean;
  arrangement_json?: string | null;
  stems: SetSampleAsset[];
}

export interface SetSceneEntry {
  index: number;
  name: string;
  active_slots: (number | null)[];
}

export interface SetManifest {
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
  master_bpm: number;
  master_camelot: string;
  lanes_state: (string | null)[][];
  scenes: SetSceneEntry[];
  created_at: string;
  updated_at: string;
  tracks: SetTrackEntry[];
  samples: SetSampleEntry[];
}

export interface SetSamplePreview {
  sample_key: string;
  label: string;
  track_title: string;
  track_artist: string | null;
  stem_type: string;
  active_stems: string[];
  bpm: number | null;
  camelot_key: string | null;
  bar_count: number;
  play_mode: string;
  lane: number | null;
  slot: number | null;
  artwork_url: string | null;
}

export interface SetSummary {
  id: string;
  name: string;
  author: string;
  description: string;
  tags: string[];
  version: string;
  accent_color: string | null;
  cover_url: string | null;
  master_bpm: number;
  master_camelot: string;
  sample_count: number;
  track_count: number;
  scene_count: number;
  total_size_bytes: number;
  installs: number;
  created_at: string;
  updated_at: string;
  samples_preview: SetSamplePreview[];
}

export interface StoredSetCatalogEntry extends SetSummary {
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
