import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open, save } from "@tauri-apps/plugin-dialog";
import type {
  AiSelectorSettingsDto,
  AiSelectorSettingsInput,
  AudioDeviceInfo,
  AudioRoutingConfig,
  BeatDivision,
  BeatFxKind,
  ColorFxKind,
  CreateSamplePackInput,
  CrossfaderAssign,
  DeckId,
  DjayImportSummaryDto,
  EngineTelemetry,
  FolderNodeDto,
  HardwareStatusDto,
  HubPackDetailDto,
  HubPackSummary,
  IngestJobDto,
  LalalAiTestResultDto,
  LibraryRowDto,
  LiveMeterFrame,
  LoopDto,
  MashupSceneDto,
  MashupSetDto,
  MidiBinding,
  MusicAiTestResultDto,
  OpenRouterTestResultDto,
  PackManifest,
  PackProgressEvent,
  PrepareProgressEvent,
  PrepareTrackResultDto,
  PublishPackResultDto,
  QuantizeMode,
  RecorderFormat,
  ReselectTrackResultDto,
  SamplePackDto,
  SamplePlayMode,
  SectionDto,
  StemSeparatorBackend,
  StemSeparatorSettingsDto,
  StemSeparatorSettingsInput,
  StemType,
  StemWaveformsDto,
  TrackDetailDto,
  TrackDto,
  UpdateSamplePackInput,
  WarpMode,
} from "./types";

export const isTauri = (): boolean =>
  typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

export const artworkUrl = (key: string | null | undefined): string | null =>
  key ? `mashedup-art://localhost/${encodeURIComponent(key)}` : null;

/**
 * Coalesce high-frequency continuous knob/fader IPC calls (e.g. 120 Hz ProMotion pointermove)
 * to at most one Tauri `invoke` per animation frame per control key, always delivering the
 * latest value so audio stays responsive without flooding the WKWebView IPC bridge.
 */
const pendingControls = new Map<string, () => void>();
let controlFlushRaf = 0;

function flushPendingControls() {
  controlFlushRaf = 0;
  if (pendingControls.size === 0) return;
  const tasks = Array.from(pendingControls.values());
  pendingControls.clear();
  for (const run of tasks) {
    run();
  }
}

function invokeCoalesced(key: string, cmd: string, args: Record<string, unknown>): Promise<void> {
  pendingControls.set(key, () => {
    void invoke<void>(cmd, args);
  });
  if (controlFlushRaf === 0) {
    if (typeof requestAnimationFrame === "function") {
      controlFlushRaf = requestAnimationFrame(flushPendingControls);
    } else {
      flushPendingControls();
    }
  }
  return Promise.resolve();
}

export const api = {
  // Telemetry & Transport
  getTelemetry: () => invoke<EngineTelemetry>("get_telemetry"),
  setPlaying: (playing: boolean) => invoke<void>("set_playing", { playing }),
  setMasterDeck: (deck: DeckId) => invoke<void>("set_master_deck", { deck }),
  setMasterBpm: (bpm: number) => invokeCoalesced("master:bpm", "set_master_bpm", { bpm }),
  setMasterCamelot: (camelot: string) => invoke<void>("set_master_camelot", { camelot }),
  setQuantize: (mode: QuantizeMode) => invoke<void>("set_quantize", { mode }),
  setCrossfader: (pos: number) => invokeCoalesced("master:xf", "set_crossfader", { pos }),
  stopAll: () => invoke<void>("stop_all"),

  // Slots & Columns
  loadLoopToSlot: (deck: DeckId, slot: number, loopId: string, col?: number) =>
    invoke<void>("load_loop_to_slot", { deck, slot, loopId, col: col ?? null }),
  loadSampleToSlot: (deck: DeckId, col: number, slot: number, loopId: string) =>
    invoke<void>("load_sample_to_slot", { deck, col, slot, loopId }),
  loadTrackToDeck: (deck: DeckId, trackId: string) =>
    invoke<number>("load_track_to_deck", { deck, trackId }),
  clearSlot: (deck: DeckId, stem: StemType, slot: number) =>
    invoke<void>("clear_slot", { deck, stem, slot }),
  moveOrSwapSlot: (
    srcDeck: DeckId,
    srcCol: number,
    srcSlot: number,
    dstDeck: DeckId,
    dstCol: number,
    dstSlot: number
  ) =>
    invoke<boolean>("move_or_swap_slot", {
      srcDeck,
      srcCol,
      srcSlot,
      dstDeck,
      dstCol,
      dstSlot,
    }),
  triggerSlot: (deck: DeckId, stem: StemType, slot: number) =>
    invoke<void>("trigger_slot", { deck, stem, slot }),
  toggleSlot: (deck: DeckId, stem: StemType, slot: number, immediate = false) =>
    invoke<void>("toggle_slot", { deck, stem, slot, immediate }),
  stopColumn: (deck: DeckId, stem: StemType) =>
    invoke<void>("stop_column", { deck, stem }),
  stopDeck: (deck: DeckId) => invoke<void>("stop_deck", { deck }),
  setColumnVolume: (deck: DeckId, stem: StemType, volume: number) =>
    invokeCoalesced(`col:vol:${deck}:${stem}`, "set_column_volume", { deck, stem, volume }),
  setColumnFilter: (deck: DeckId, stem: StemType, filter: number) =>
    invokeCoalesced(`col:flt:${deck}:${stem}`, "set_column_filter", { deck, stem, filter }),
  setColumnColorFx: (deck: DeckId, stem: StemType, kind: ColorFxKind) =>
    invoke<void>("set_column_color_fx", { deck, stem, kind }),
  setColumnMute: (deck: DeckId, stem: StemType, muted: boolean) =>
    invoke<void>("set_column_mute", { deck, stem, muted }),
  setColumnCue: (deck: DeckId, stem: StemType, cue: boolean) =>
    invoke<void>("set_column_cue", { deck, stem, cue }),
  setSlotWarpMode: (deck: DeckId, stem: StemType, slot: number, mode: WarpMode) =>
    invoke<void>("set_slot_warp_mode", { deck, stem, slot, mode }),
  setSlotSemitoneOverride: (deck: DeckId, stem: StemType, slot: number, semitones: number) =>
    invoke<void>("set_slot_semitone_override", { deck, stem, slot, semitones }),
  setSlotKeySync: (deck: DeckId, stem: StemType, slot: number, keySync: boolean) =>
    invoke<void>("set_slot_key_sync", { deck, stem, slot, keySync }),
  setSlotPlayMode: (deck: DeckId, stem: StemType, slot: number, playMode: SamplePlayMode) =>
    invoke<void>("set_slot_play_mode", { deck, stem, slot, playMode }),
  setSlotQuantizeOneshot: (deck: DeckId, stem: StemType, slot: number, quantizeOneshot: boolean) =>
    invoke<void>("set_slot_quantize_oneshot", { deck, stem, slot, quantizeOneshot }),
  setSlotWarpEnabled: (deck: DeckId, stem: StemType, slot: number, warpEnabled: boolean) =>
    invoke<void>("set_slot_warp_enabled", { deck, stem, slot, warpEnabled }),
  setDeckName: (deck: DeckId, name: string | null) =>
    invoke<void>("set_deck_name", { deck, name }),
  setColumnLabel: (deck: DeckId, col: number, label: string | null) =>
    invoke<void>("set_column_label", { deck, col, label }),

  // Deck Mixer
  setDeckVolume: (deck: DeckId, volume: number) =>
    invokeCoalesced(`deck:vol:${deck}`, "set_deck_volume", { deck, volume }),
  setDeckTrim: (deck: DeckId, trim: number) =>
    invokeCoalesced(`deck:trim:${deck}`, "set_deck_trim", { deck, trim }),
  setDeckEq: (deck: DeckId, low: number, mid: number, high: number) =>
    invokeCoalesced(`deck:eq:${deck}`, "set_deck_eq", { deck, low, mid, high }),
  setDeckFilter: (deck: DeckId, filter: number) =>
    invokeCoalesced(`deck:flt:${deck}`, "set_deck_filter", { deck, filter }),
  setDeckColorFx: (deck: DeckId, kind: ColorFxKind) =>
    invoke<void>("set_deck_color_fx", { deck, kind }),
  setFxUnitEnabled: (unit: number, enabled: boolean) =>
    invoke<void>("set_fx_unit_enabled", { unit, enabled }),
  setFxUnitKind: (unit: number, kind: BeatFxKind) =>
    invoke<void>("set_fx_unit_kind", { unit, kind }),
  setFxUnitWet: (unit: number, wet: number) =>
    invokeCoalesced(`fx:wet:${unit}`, "set_fx_unit_wet", { unit, wet }),
  setFxUnitParam: (unit: number, param: number) =>
    invokeCoalesced(`fx:param:${unit}`, "set_fx_unit_param", { unit, param }),
  setFxUnitBeatDiv: (unit: number, beatDiv: BeatDivision) =>
    invoke<void>("set_fx_unit_beat_div", { unit, beatDiv }),
  setFxUnitRouting: (unit: number, deckMask: number, stemMask: number) =>
    invoke<void>("set_fx_unit_routing", { unit, deckMask, stemMask }),
  setDeckCue: (deck: DeckId, cue: boolean) => invoke<void>("set_deck_cue", { deck, cue }),
  setDeckBpm: (deck: DeckId, bpm: number) =>
    invokeCoalesced(`deck:bpm:${deck}`, "set_deck_bpm", { deck, bpm }),
  setDeckSync: (deck: DeckId, sync: boolean) => invoke<void>("set_deck_sync", { deck, sync }),
  setDeckCamelot: (deck: DeckId, camelot: string) =>
    invoke<void>("set_deck_camelot", { deck, camelot }),
  setDeckKeySync: (deck: DeckId, keySync: boolean) =>
    invoke<void>("set_deck_key_sync", { deck, keySync }),
  setDeckCrossfaderAssign: (deck: DeckId, assign: CrossfaderAssign) =>
    invoke<void>("set_deck_crossfader_assign", { deck, assign }),

  // Headphone Cue Preview & Prep Whole-Track Preview
  startCuePreview: (loopId: string, preloadAllStems = false, syncToMaster = true) =>
    invoke<void>("start_cue_preview", { loopId, preloadAllStems, syncToMaster }),
  setCuePreviewStems: (activeStems: StemType[]) =>
    invoke<boolean>("set_cue_preview_stems", { activeStems }),
  stopCuePreview: () => invoke<void>("stop_cue_preview"),
  playTrackPreview: (trackId: string, startSec?: number, activeStems?: StemType[]) =>
    invoke<void>("play_track_preview", {
      trackId,
      startSec: startSec ?? null,
      activeStems: activeStems ?? null,
    }),
  setTrackPreviewStems: (activeStems: StemType[]) =>
    invoke<void>("set_track_preview_stems", { activeStems }),
  pauseTrackPreview: () => invoke<void>("pause_track_preview"),
  seekTrackPreview: (trackId: string, positionSec: number, activeStems?: StemType[]) =>
    invoke<void>("seek_track_preview", {
      trackId,
      positionSec,
      activeStems: activeStems ?? null,
    }),
  stopTrackPreview: () => invoke<void>("stop_track_preview"),
  playFilePreview: (filePath: string, startSec?: number) =>
    invoke<void>("play_file_preview", { filePath, startSec: startSec ?? null }),

  // Recorder & Routing
  startRecording: (format: RecorderFormat) => invoke<string>("start_recording", { format }),
  stopRecording: () => invoke<string | null>("stop_recording"),
  listAudioDevices: () => invoke<AudioDeviceInfo[]>("list_audio_devices"),
  getAudioRouting: () => invoke<AudioRoutingConfig>("get_audio_routing"),
  setAudioRouting: (routing: AudioRoutingConfig) => invoke<void>("set_audio_routing", { routing }),

  // Global Mashup Scenes & Sets
  getScenes: () => invoke<MashupSceneDto[]>("get_scenes"),
  captureScene: (index: number, name?: string) =>
    invoke<MashupSceneDto[]>("capture_scene", { index, name: name ?? null }),
  triggerScene: (index: number) => invoke<void>("trigger_scene", { index }),
  renameScene: (index: number, name: string) =>
    invoke<MashupSceneDto[]>("rename_scene", { index, name }),
  listMashupSets: () => invoke<MashupSetDto[]>("list_mashup_sets"),
  saveMashupSet: (name: string) => invoke<MashupSetDto>("save_mashup_set", { name }),
  loadMashupSet: (setId: string) => invoke<MashupSetDto>("load_mashup_set", { setId }),
  deleteMashupSet: (setId: string) => invoke<void>("delete_mashup_set", { setId }),

  // Library & Background Ingest
  listTracks: () => invoke<TrackDto[]>("list_tracks"),
  listLibraryFolders: () => invoke<FolderNodeDto[]>("list_library_folders"),
  addLibraryFolder: (path: string) => invoke<FolderNodeDto[]>("add_library_folder", { path }),
  removeLibraryFolder: (path: string) => invoke<FolderNodeDto[]>("remove_library_folder", { path }),
  listSubfolders: (path: string) => invoke<FolderNodeDto[]>("list_subfolders", { path }),
  scanFolderTracks: (folderPath: string, recursive = true) =>
    invoke<LibraryRowDto[]>("scan_folder_tracks", { folderPath, recursive }),
  listLibraryRows: () => invoke<LibraryRowDto[]>("list_library_rows"),
  listPackLibraryRows: (packId: string) =>
    invoke<LibraryRowDto[]>("list_pack_library_rows", { packId }),
  setTrackColor: (filePath: string, color: string | null) =>
    invoke<void>("set_track_color", { filePath, color }),
  getTrackDetail: (trackId: string) => invoke<TrackDetailDto>("get_track_detail", { trackId }),
  queryLoops: (query: {
    stem_type?: string | null;
    master_camelot?: string | null;
    compatible_only?: boolean;
    min_bpm?: number | null;
    max_bpm?: number | null;
    min_energy?: number | null;
    max_energy?: number | null;
    search_text?: string | null;
  }) => invoke<LoopDto[]>("query_loops", { query }),
  deleteTrack: (trackId: string) => invoke<void>("delete_track", { trackId }),
  enqueueIngest: (
    paths: string[],
    forceStems = false,
    options?: {
      backendOverride?: StemSeparatorBackend | null;
      quickMode?: boolean;
    }
  ) =>
    invoke<IngestJobDto[]>("enqueue_ingest", {
      paths,
      forceStems,
      backendOverride: options?.backendOverride ?? null,
      quickMode: options?.quickMode ?? false,
    }),
  getIngestJobs: () => invoke<IngestJobDto[]>("get_ingest_jobs"),
  seedDemoLibrary: () => invoke<number>("seed_demo_library"),
  importDjayBeatgrids: (trackId?: string | null, importKey = true) =>
    invoke<DjayImportSummaryDto>("import_djay_beatgrids", {
      trackId: trackId ?? null,
      importKey,
    }),

  // OpenRouter AI Sample Selection
  getAiSelectorSettings: () => invoke<AiSelectorSettingsDto>("get_ai_selector_settings"),
  setAiSelectorSettings: (settings: AiSelectorSettingsInput) =>
    invoke<AiSelectorSettingsDto>("set_ai_selector_settings", { settings }),
  testOpenrouterConnection: (apiKey: string, model: string) =>
    invoke<OpenRouterTestResultDto>("test_openrouter_connection", { apiKey, model }),

  // Stem Separation Engine (Local RoFormer vs. LALAL.AI / Music.ai Cloud APIs)
  getStemSeparatorSettings: () => invoke<StemSeparatorSettingsDto>("get_stem_separator_settings"),
  setStemSeparatorSettings: (settings: StemSeparatorSettingsInput) =>
    invoke<StemSeparatorSettingsDto>("set_stem_separator_settings", { settings }),
  testLalalAiConnection: (apiKey: string) =>
    invoke<LalalAiTestResultDto>("test_lalalai_connection", { apiKey }),
  testMusicAiConnection: (apiKey: string, workflow: string) =>
    invoke<MusicAiTestResultDto>("test_musicai_connection", { apiKey, workflow }),
  reselectTrackLoops: (
    trackId: string,
    options?: { useAi?: boolean; replacePinned?: boolean; model?: string | null }
  ) =>
    invoke<ReselectTrackResultDto>("reselect_track_loops", {
      trackId,
      useAi: options?.useAi ?? true,
      replacePinned: options?.replacePinned ?? false,
      model: options?.model ?? null,
    }),

  // Prep & Sample Editor
  openTrackForPrepare: (
    filePath: string,
    options?: { forceStems?: boolean; backendOverride?: StemSeparatorBackend | null }
  ) =>
    invoke<PrepareTrackResultDto>("open_track_for_prepare", {
      filePath,
      forceStems: options?.forceStems ?? false,
      backendOverride: options?.backendOverride ?? null,
    }),
  cancelPrepare: () => invoke<void>("cancel_prepare"),
  getTrackWaveforms: (trackId: string, bins = 600) =>
    invoke<StemWaveformsDto>("get_track_waveforms", { trackId, bins }),
  prefetchTrackStems: (trackId: string) =>
    invoke<void>("prefetch_track_stems", { trackId }),
  updateBeatgrid: (
    trackId: string,
    beatTimes: number[],
    downbeatIndices: number[],
    options?: { avgBpm?: number; remapLoops?: boolean; sections?: SectionDto[] }
  ) =>
    invoke<TrackDetailDto>("update_beatgrid", {
      trackId,
      beatTimes,
      downbeatIndices,
      avgBpm: options?.avgBpm ?? null,
      remapLoops: options?.remapLoops ?? false,
      sections: options?.sections ?? null,
    }),
  updateSections: (trackId: string, sections: SectionDto[]) =>
    invoke<TrackDetailDto>("update_sections", { trackId, sections }),
  updateLoop: (input: {
    id: string;
    label?: string;
    start_beat?: number;
    end_beat?: number;
    bar_count?: number;
    pickup_ms?: number;
    warp_mode?: WarpMode;
    is_pinned?: boolean;
    is_hidden?: boolean;
    lyrics_text?: string;
    active_stems?: StemType[];
    bpm_override?: number;
    clear_bpm_override?: boolean;
    camelot_override?: string;
    clear_camelot_override?: boolean;
    key_sync?: boolean;
    play_mode?: SamplePlayMode;
    quantize_oneshot?: boolean;
    warp_enabled?: boolean;
    start_sec?: number;
    end_sec?: number;
    clear_free_bounds?: boolean;
    color?: string;
    clear_color?: boolean;
  }) => invoke<void>("update_loop", { input }),
  createCustomLoop: (input: {
    track_id: string;
    stem_type: StemType;
    label: string;
    start_beat: number;
    end_beat: number;
    bar_count: number;
    pickup_ms: number;
    lyrics_text?: string | null;
    active_stems?: StemType[];
    bpm_override?: number | null;
    camelot_override?: string | null;
    key_sync?: boolean;
    play_mode?: SamplePlayMode;
    quantize_oneshot?: boolean;
    warp_enabled?: boolean;
    start_sec?: number | null;
    end_sec?: number | null;
    color?: string | null;
  }) => invoke<string>("create_custom_loop", { input }),
  duplicateLoop: (loopId: string) => invoke<string>("duplicate_loop", { loopId }),
  deleteLoop: (loopId: string) => invoke<void>("delete_loop", { loopId }),
  reorderLoops: (trackId: string, stemType: StemType, orderedIds: string[]) =>
    invoke<void>("reorder_loops", { trackId, stemType, orderedIds }),

  // Hardware (2x Kontrol F1 HID + Pioneer DDJ-FLX10 MIDI-Learn)
  getHardwareStatus: () => invoke<HardwareStatusDto>("get_hardware_status"),
  rescanHardware: () => invoke<HardwareStatusDto>("rescan_hardware"),
  swapF1DeckPairs: () => invoke<HardwareStatusDto>("swap_f1_deck_pairs"),
  connectMidiPort: (portName: string) => invoke<HardwareStatusDto>("connect_midi_port", { portName }),
  disconnectMidi: () => invoke<HardwareStatusDto>("disconnect_midi"),
  armMidiLearn: (target: Record<string, unknown>, label: string) =>
    invoke<HardwareStatusDto>("arm_midi_learn", { target, label }),
  cancelMidiLearn: () => invoke<HardwareStatusDto>("cancel_midi_learn"),
  removeMidiBinding: (id: string) => invoke<HardwareStatusDto>("remove_midi_binding", { id }),
  resetDdjFlx10Preset: () => invoke<MidiBinding[]>("reset_ddj_flx10_preset"),
  testMidiBytes: (bytes: number[]) => invoke<string>("test_midi_bytes", { bytes }),

  // Sample Packs (Create, Share Online, Export/Install .mupack)
  listSamplePacks: () => invoke<SamplePackDto[]>("list_sample_packs"),
  getSamplePack: (packId: string) => invoke<SamplePackDto>("get_sample_pack", { packId }),
  createSamplePack: (input: CreateSamplePackInput) =>
    invoke<SamplePackDto>("create_sample_pack", { input }),
  updateSamplePack: (input: UpdateSamplePackInput) =>
    invoke<SamplePackDto>("update_sample_pack", { input }),
  setSamplePackCover: (packId: string, imagePath: string) =>
    invoke<SamplePackDto>("set_sample_pack_cover", { packId, imagePath }),
  addTracksToSamplePack: (packId: string, trackIds: string[]) =>
    invoke<SamplePackDto>("add_tracks_to_sample_pack", { packId, trackIds }),
  removeTrackFromSamplePack: (packId: string, trackId: string) =>
    invoke<SamplePackDto>("remove_track_from_sample_pack", { packId, trackId }),
  deleteSamplePack: (packId: string, deleteExclusiveTracks = false) =>
    invoke<number>("delete_sample_pack", { packId, deleteExclusiveTracks }),
  exportSamplePack: (packId: string, destPath: string) =>
    invoke<string>("export_sample_pack", { packId, destPath }),
  inspectSamplePackFile: (filePath: string) =>
    invoke<PackManifest>("inspect_sample_pack_file", { filePath }),
  installSamplePackFile: (filePath: string) =>
    invoke<SamplePackDto>("install_sample_pack_file", { filePath }),
  getSamplePackHubUrl: () => invoke<string>("get_sample_pack_hub_url"),
  setSamplePackHubUrl: (url: string) => invoke<string>("set_sample_pack_hub_url", { url }),
  publishSamplePack: (packId: string) =>
    invoke<PublishPackResultDto>("publish_sample_pack", { packId }),
  unpublishSamplePack: (packId: string) =>
    invoke<SamplePackDto>("unpublish_sample_pack", { packId }),
  listHubSamplePacks: (query?: string | null) =>
    invoke<HubPackSummary[]>("list_hub_sample_packs", { query: query ?? null }),
  fetchHubSamplePack: (idOrUrl: string) =>
    invoke<HubPackDetailDto>("fetch_hub_sample_pack", { idOrUrl }),
  installHubSamplePack: (idOrUrl: string) =>
    invoke<SamplePackDto>("install_hub_sample_pack", { idOrUrl }),

  // Native File Pickers
  pickAudioFiles: async (directory = false): Promise<string[]> => {
    const selected = await open({
      multiple: !directory,
      directory,
      filters: directory
        ? undefined
        : [{ name: "Audio Files", extensions: ["wav", "flac", "aiff", "aif", "mp3", "m4a"] }],
    });
    if (!selected) return [];
    return Array.isArray(selected) ? selected : [selected];
  },

  pickSamplePackFile: async (): Promise<string | null> => {
    const selected = await open({
      multiple: false,
      directory: false,
      filters: [{ name: "MashedUp Sample Pack", extensions: ["mupack", "zip"] }],
    });
    if (!selected) return null;
    return Array.isArray(selected) ? selected[0] ?? null : selected;
  },

  pickSaveSamplePackPath: async (defaultName: string): Promise<string | null> => {
    const safeName = defaultName
      .trim()
      .replace(/[^a-zA-Z0-9 _-]+/g, "")
      .replace(/\s+/g, "_") || "sample_pack";
    const selected = await save({
      defaultPath: `${safeName}.mupack`,
      filters: [{ name: "MashedUp Sample Pack", extensions: ["mupack"] }],
    });
    return selected ?? null;
  },

  pickImageFile: async (): Promise<string | null> => {
    const selected = await open({
      multiple: false,
      directory: false,
      filters: [{ name: "Images", extensions: ["png", "jpg", "jpeg", "webp"] }],
    });
    if (!selected) return null;
    return Array.isArray(selected) ? selected[0] ?? null : selected;
  },

  // Event Subscriptions
  onTelemetry: (cb: (t: EngineTelemetry) => void): Promise<UnlistenFn> =>
    listen<EngineTelemetry>("mashedup://telemetry", (e) => cb(e.payload)),
  onMeters: (cb: (m: LiveMeterFrame) => void): Promise<UnlistenFn> =>
    listen<LiveMeterFrame>("mashedup://meters", (e) => cb(e.payload)),
  onIngestUpdate: (cb: (jobs: IngestJobDto[]) => void): Promise<UnlistenFn> =>
    listen<IngestJobDto[]>("mashedup://ingest-update", (e) => cb(e.payload)),
  onLibraryUpdated: (cb: () => void): Promise<UnlistenFn> =>
    listen<boolean>("mashedup://library-updated", () => cb()),
  onScenesUpdated: (cb: (s: MashupSceneDto[]) => void): Promise<UnlistenFn> =>
    listen<MashupSceneDto[]>("mashedup://scenes-updated", (e) => cb(e.payload)),
  onMidiLearned: (cb: (b: MidiBinding) => void): Promise<UnlistenFn> =>
    listen<MidiBinding>("mashedup://midi-learned", (e) => cb(e.payload)),
  onHardwareUpdated: (cb: () => void): Promise<UnlistenFn> =>
    listen<boolean>("mashedup://hardware-updated", () => cb()),
  onPackProgress: (cb: (p: PackProgressEvent) => void): Promise<UnlistenFn> =>
    listen<PackProgressEvent>("mashedup://pack-progress", (e) => cb(e.payload)),
  onPrepareProgress: (cb: (p: PrepareProgressEvent) => void): Promise<UnlistenFn> =>
    listen<PrepareProgressEvent>("mashedup://prepare-progress", (e) => cb(e.payload)),
};
