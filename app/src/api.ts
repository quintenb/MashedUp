import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open, save } from "@tauri-apps/plugin-dialog";
import type {
  AddLoopsToSamplePackResult,
  AiSelectorSettingsDto,
  AiSelectorSettingsInput,
  AudioDeviceInfo,
  AudioRoutingConfig,
  BeatDivision,
  BeatFxKind,
  BuiltInInstrumentInfo,
  CloudStorageSettingsDto,
  CloudStorageTestResultDto,
  ColorFxKind,
  CreateMidiClipInput,
  CreateSamplePackInput,
  DawBakeResult,
  DawClipSourceKind,
  DawPreviewResult,
  DawSourceWaveformResult,
  DjayImportSummaryDto,
  EngineTelemetry,
  ExportedPluginSampleDto,
  F1BrowseEvent,
  FolderNodeDto,
  HardwareStatusDto,
  HubPackDetailDto,
  HubPackSummary,
  HubSetDetailDto,
  HubSetSummary,
  IngestJobDto,
  IngestRuntimeStatusDto,
  LalalAiTestResultDto,
  LaneMode,
  LibraryRowDto,
  LiveMeterFrame,
  LoopDto,
  LoopWaveformDataDto,
  MashupSceneDto,
  MashupSetDto,
  MashupSetSampleDto,
  MidiBinding,
  MidiClipDto,
  MusicAiTestResultDto,
  OpenRouterTestResultDto,
  PackManifest,
  PackProgressEvent,
  PluginDescriptor,
  PluginParamInfo,
  PluginSlotSnapshot,
  PrepareProgressEvent,
  PrepareTrackResultDto,
  PublishPackResultDto,
  PublishSampleSetOptions,
  PublishSetResultDto,
  QuantizeMode,
  RecorderFormat,
  RecordingDto,
  ReselectTrackResultDto,
  SampleArrangement,
  SamplePackDto,
  SamplePlayMode,
  SectionDto,
  StemSeparatorBackend,
  StemSeparatorSettingsDto,
  StemSeparatorSettingsInput,
  StemType,
  SuperknobPreset,
  StemWaveformsDto,
  StopFxKind,
  TrackDetailDto,
  TrackDto,
  UpdateMidiClipInput,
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
  setMasterBpm: (bpm: number) => invokeCoalesced("master:bpm", "set_master_bpm", { bpm }),
  setMasterCamelot: (camelot: string) => invoke<void>("set_master_camelot", { camelot }),
  setQuantize: (mode: QuantizeMode) => invoke<void>("set_quantize", { mode }),
  stopAll: () => invoke<void>("stop_all"),

  // Sample Bank Lanes & Slots
  loadSampleToSlot: (lane: number, slot: number, loopId: string) =>
    invoke<void>("load_sample_to_slot", { lane, slot, loopId }),
  loadTrackToLanes: (startLane: number, trackId: string) =>
    invoke<number>("load_track_to_lanes", { startLane, trackId }),
  clearSlot: (lane: number, slot: number) => invoke<void>("clear_slot", { lane, slot }),
  clearLane: (lane: number, page?: number | null) =>
    invoke<number>("clear_lane", { lane, page: page ?? null }),
  clearAllLanes: () => invoke<number>("clear_all_lanes"),
  moveOrSwapSlot: (srcLane: number, srcSlot: number, dstLane: number, dstSlot: number) =>
    invoke<boolean>("move_or_swap_slot", {
      srcLane,
      srcSlot,
      dstLane,
      dstSlot,
    }),
  triggerSlot: (lane: number, slot: number) => invoke<void>("trigger_slot", { lane, slot }),
  toggleSlot: (lane: number, slot: number, immediate = false) =>
    invoke<void>("toggle_slot", { lane, slot, immediate }),
  stopLane: (lane: number, immediate = false) =>
    invoke<void>("stop_lane", { lane, immediate }),
  setLaneVolume: (lane: number, volume: number) =>
    invokeCoalesced(`lane:vol:${lane}`, "set_lane_volume", { lane, volume }),
  setLaneFilter: (lane: number, filter: number) =>
    invokeCoalesced(`lane:flt:${lane}`, "set_lane_filter", { lane, filter }),
  setLaneColorFx: (lane: number, kind: ColorFxKind) =>
    invoke<void>("set_lane_color_fx", { lane, kind }),
  listSuperknobs: () => invoke<SuperknobPreset[]>("list_superknobs"),
  setLaneSuperknob: (lane: number, superknobId: string) =>
    invoke<void>("set_lane_superknob", { lane, superknobId }),
  previewSuperknobLive: (preset: SuperknobPreset) =>
    invokeCoalesced(`superknob:preview:${preset.id}`, "preview_superknob_live", { preset }),
  saveSuperknob: (preset: SuperknobPreset) =>
    invoke<SuperknobPreset[]>("save_superknob", { preset }),
  deleteSuperknob: (id: string) => invoke<SuperknobPreset[]>("delete_superknob", { id }),
  setLaneMute: (lane: number, muted: boolean) => invoke<void>("set_lane_mute", { lane, muted }),
  setLaneCue: (lane: number, cue: boolean) => invoke<void>("set_lane_cue", { lane, cue }),
  setLaneLabel: (lane: number, label: string | null) =>
    invoke<void>("set_lane_label", { lane, label }),
  setSlotWarpMode: (lane: number, slot: number, mode: WarpMode) =>
    invoke<void>("set_slot_warp_mode", { lane, slot, mode }),
  setSlotSemitoneOverride: (lane: number, slot: number, semitones: number) =>
    invoke<void>("set_slot_semitone_override", { lane, slot, semitones }),
  setSlotKeySync: (lane: number, slot: number, keySync: boolean) =>
    invoke<void>("set_slot_key_sync", { lane, slot, keySync }),
  setSlotPlayMode: (lane: number, slot: number, playMode: SamplePlayMode) =>
    invoke<void>("set_slot_play_mode", { lane, slot, playMode }),
  setSlotQuantizeOneshot: (lane: number, slot: number, quantizeOneshot: boolean) =>
    invoke<void>("set_slot_quantize_oneshot", { lane, slot, quantizeOneshot }),
  setSlotWarpEnabled: (lane: number, slot: number, warpEnabled: boolean) =>
    invoke<void>("set_slot_warp_enabled", { lane, slot, warpEnabled }),
  setSlotStopFx: (
    lane: number,
    slot: number,
    stopFx: StopFxKind,
    stopFxBeats: number,
    stopFxDecay: number
  ) =>
    invoke<void>("set_slot_stop_fx", {
      lane,
      slot,
      stopFx,
      stopFxBeats,
      stopFxDecay,
    }),
  setSlotActiveStems: (lane: number, slot: number, activeStems: StemType[]) =>
    invoke<StemType[]>("set_slot_active_stems", { lane, slot, activeStems }),

  // Global Beat FX Rack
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
  setFxUnitRouting: (unit: number, laneMask: number, master: boolean) =>
    invoke<void>("set_fx_unit_routing", { unit, laneMask, master }),

  // Live Real-Time AU & VST3 Plugin Hosting (FX Rack + Instrument Lanes)
  listAudioPlugins: (refresh = false) =>
    invoke<PluginDescriptor[]>("list_audio_plugins", { refresh }),
  loadFxPlugin: (unit: number, pluginId: string, openEditor = true) =>
    invoke<PluginSlotSnapshot>("load_fx_plugin", { unit, pluginId, openEditor }),
  unloadFxPlugin: (unit: number) =>
    invoke<void>("unload_fx_plugin", { unit }),
  openFxPluginEditor: (unit: number) =>
    invoke<void>("open_fx_plugin_editor", { unit }),
  closeFxPluginEditor: (unit: number) =>
    invoke<void>("close_fx_plugin_editor", { unit }),
  getFxPluginParams: (unit: number) =>
    invoke<PluginParamInfo[]>("get_fx_plugin_params", { unit }),
  setFxPluginParam: (unit: number, paramId: number, value: number) =>
    invokeCoalesced(`fx:plugin-param:${unit}:${paramId}`, "set_fx_plugin_param", {
      unit,
      paramId,
      value,
    }),

  setLaneMode: (lane: number, mode: LaneMode) =>
    invoke<void>("set_lane_mode", { lane, mode }),
  loadLaneInstrument: (lane: number, pluginId: string, openEditor = true) =>
    invoke<PluginSlotSnapshot>("load_lane_instrument", { lane, pluginId, openEditor }),
  unloadLaneInstrument: (lane: number) =>
    invoke<void>("unload_lane_instrument", { lane }),
  openLaneInstrumentEditor: (lane: number) =>
    invoke<void>("open_lane_instrument_editor", { lane }),
  closeLaneInstrumentEditor: (lane: number) =>
    invoke<void>("close_lane_instrument_editor", { lane }),
  setLaneInstrumentEnabled: (lane: number, enabled: boolean) =>
    invoke<void>("set_lane_instrument_enabled", { lane, enabled }),
  sendLaneMidiNote: (lane: number, note: number, velocity: number, noteOn: boolean) =>
    invoke<void>("send_lane_midi_note", { lane, note, velocity, noteOn }),
  sendLaneMidiCc: (lane: number, cc: number, value: number) =>
    invoke<void>("send_lane_midi_cc", { lane, cc, value }),
  getLaneInstrumentParams: (lane: number) =>
    invoke<PluginParamInfo[]>("get_lane_instrument_params", { lane }),
  setLaneInstrumentParam: (lane: number, paramId: number, value: number) =>
    invokeCoalesced(`lane:inst-param:${lane}:${paramId}`, "set_lane_instrument_param", {
      lane,
      paramId,
      value,
    }),
  exportSampleForPlugin: (loopId: string, reveal = true) =>
    invoke<ExportedPluginSampleDto>("export_sample_for_plugin", { loopId, reveal }),

  // Headphone Cue Preview & Prep Whole-Track Preview
  startCuePreview: (loopId: string, preloadAllStems = false, syncToMaster = true) =>
    invoke<void>("start_cue_preview", { loopId, preloadAllStems, syncToMaster }),
  setCuePreviewStems: (activeStems: StemType[]) =>
    invoke<boolean>("set_cue_preview_stems", { activeStems }),
  stopCuePreview: (allowOutro = false) =>
    invoke<void>("stop_cue_preview", { allowOutro }),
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
  getRecordingFormat: () => invoke<RecorderFormat>("get_recording_format"),
  setRecordingFormat: (format: RecorderFormat) =>
    invoke<RecorderFormat>("set_recording_format", { format }),
  startRecording: (format?: RecorderFormat) =>
    invoke<string>("start_recording", { format: format ?? null }),
  stopRecording: () => invoke<string | null>("stop_recording"),
  listRecordings: () => invoke<RecordingDto[]>("list_recordings"),
  renameRecording: (filePath: string, newName: string) =>
    invoke<RecordingDto>("rename_recording", { filePath, newName }),
  deleteRecording: (filePath: string) => invoke<void>("delete_recording", { filePath }),
  revealInFinder: (path?: string | null) =>
    invoke<void>("reveal_in_finder", { path: path ?? null }),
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
  getMashupSetSamples: (setId: string, masterCamelot?: string | null) =>
    invoke<MashupSetSampleDto[]>("get_mashup_set_samples", {
      setId,
      masterCamelot: masterCamelot ?? null,
    }),
  saveMashupSet: (name: string, setId?: string | null) =>
    invoke<MashupSetDto>("save_mashup_set", { name, setId: setId ?? null }),
  renameMashupSet: (setId: string, name: string) =>
    invoke<MashupSetDto>("rename_mashup_set", { setId, name }),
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
  listRecentLibraryRows: (limit = 30) =>
    invoke<LibraryRowDto[]>("list_recent_library_rows", { limit }),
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
  getIngestRuntimeStatus: () => invoke<IngestRuntimeStatusDto>("get_ingest_runtime_status"),
  installIngestRuntime: (force = false) =>
    invoke<IngestRuntimeStatusDto>("install_ingest_runtime", { force }),
  cancelIngestRuntimeInstall: () =>
    invoke<IngestRuntimeStatusDto>("cancel_ingest_runtime_install"),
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
  pruneStemsCache: (maxTracks?: number) =>
    invoke<{
      clips_baked: number;
      tracks_pruned: number;
      orphan_dirs_removed: number;
      bytes_freed: number;
    }>("prune_stems_cache", { maxTracks: maxTracks ?? null }),
  getTrackWaveforms: (trackId: string, bins = 600) =>
    invoke<StemWaveformsDto>("get_track_waveforms", { trackId, bins }),
  getTrackLoopWaveforms: (
    trackId: string,
    bins?: number,
    options?: { loopId?: string; includeAllStems?: boolean }
  ) =>
    invoke<Record<string, LoopWaveformDataDto>>("get_track_loop_waveforms", {
      trackId,
      bins: bins ?? null,
      loopId: options?.loopId ?? null,
      includeAllStems: options?.includeAllStems ?? null,
    }),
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
    intro_beats?: number;
    outro_beats?: number;
    warp_mode?: WarpMode;
    is_pinned?: boolean;
    is_hidden?: boolean;
    lyrics_text?: string;
    active_stems?: StemType[];
    available_stems?: StemType[];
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
    stop_fx?: StopFxKind;
    stop_fx_beats?: number;
    stop_fx_decay?: number;
  }) => invoke<void>("update_loop", { input }),
  createCustomLoop: (input: {
    track_id: string;
    stem_type: StemType;
    label: string;
    start_beat: number;
    end_beat: number;
    bar_count: number;
    pickup_ms: number;
    intro_beats?: number;
    outro_beats?: number;
    lyrics_text?: string | null;
    active_stems?: StemType[];
    available_stems?: StemType[];
    bpm_override?: number | null;
    camelot_override?: string | null;
    key_sync?: boolean;
    play_mode?: SamplePlayMode;
    quantize_oneshot?: boolean;
    warp_enabled?: boolean;
    start_sec?: number | null;
    end_sec?: number | null;
    color?: string | null;
    prep_slot?: number | null;
    stop_fx?: StopFxKind;
    stop_fx_beats?: number;
    stop_fx_decay?: number;
  }) => invoke<string>("create_custom_loop", { input }),
  duplicateLoop: (loopId: string, prepSlot?: number | null) =>
    invoke<string>("duplicate_loop", { loopId, prepSlot: prepSlot ?? null }),
  deleteLoop: (loopId: string) => invoke<void>("delete_loop", { loopId }),
  reorderLoops: (trackId: string, stemType: StemType, orderedIds: string[]) =>
    invoke<void>("reorder_loops", { trackId, stemType, orderedIds }),
  setPrepSlots: (trackId: string, assignments: { id: string; prep_slot: number }[]) =>
    invoke<void>("set_prep_slots", { trackId, assignments }),

  // Sample Editor 4-Lane Mini DAW
  previewSampleArrangement: (
    loopId: string,
    arrangement: SampleArrangement,
    options?: { startBeat?: number | null; autoplay?: boolean }
  ) =>
    invoke<DawPreviewResult>("preview_sample_arrangement", {
      loopId,
      arrangement,
      startBeat: options?.startBeat ?? null,
      autoplay: options?.autoplay ?? true,
    }),
  seekDawPreview: (positionSec: number) =>
    invoke<void>("seek_daw_preview", { positionSec }),
  bakeSampleArrangement: (
    loopId: string,
    arrangement: SampleArrangement,
    options?: { saveAsNew?: boolean; newLabel?: string | null }
  ) =>
    invoke<DawBakeResult>("bake_sample_arrangement", {
      loopId,
      arrangement,
      saveAsNew: options?.saveAsNew ?? false,
      newLabel: options?.newLabel ?? null,
    }),
  resetSampleArrangement: (loopId: string) =>
    invoke<void>("reset_sample_arrangement", { loopId }),
  getDawSourceWaveform: (params: {
    sourceKind: DawClipSourceKind;
    targetLoopId?: string | null;
    sourceLoopId?: string | null;
    sourceTrackId?: string | null;
    bins?: number;
  }) =>
    invoke<DawSourceWaveformResult>("get_daw_source_waveform", {
      sourceKind: params.sourceKind,
      targetLoopId: params.targetLoopId ?? null,
      sourceLoopId: params.sourceLoopId ?? null,
      sourceTrackId: params.sourceTrackId ?? null,
      bins: params.bins ?? 512,
    }),

  // Hardware (2x Kontrol F1 HID + Pioneer DDJ-FLX10 MIDI-Learn)
  getHardwareStatus: () => invoke<HardwareStatusDto>("get_hardware_status"),
  rescanHardware: () => invoke<HardwareStatusDto>("rescan_hardware"),
  swapF1LanePairs: () => invoke<HardwareStatusDto>("swap_f1_lane_pairs"),
  setF1Bank: (bank: 0 | 1, block?: number | null) =>
    invoke<HardwareStatusDto>("set_f1_bank", { block: block ?? null, bank }),
  setF1BrowseState: (opts: {
    serial?: string | null;
    browseMode?: boolean | null;
    cursorLane?: number | null;
    cursorSlot?: number | null;
    clearCursor?: boolean;
  }) =>
    invoke<HardwareStatusDto>("set_f1_browse_state", {
      serial: opts.serial ?? null,
      browseMode: opts.browseMode ?? null,
      cursorLane: opts.cursorLane ?? null,
      cursorSlot: opts.cursorSlot ?? null,
      clearCursor: opts.clearCursor ?? false,
    }),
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
  addLoopsToSamplePack: (packId: string, loopIds: string[]) =>
    invoke<AddLoopsToSamplePackResult>("add_loops_to_sample_pack", { packId, loopIds }),
  removeLoopFromSamplePack: (packId: string, loopId: string) =>
    invoke<SamplePackDto>("remove_loop_from_sample_pack", { packId, loopId }),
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
  getCloudStorageSettings: () =>
    invoke<CloudStorageSettingsDto>("get_cloud_storage_settings"),
  setCloudStorageSettings: (vercelBlobToken: string, hubUrl: string) =>
    invoke<CloudStorageSettingsDto>("set_cloud_storage_settings", {
      vercelBlobToken,
      hubUrl,
    }),
  testVercelBlobConnection: (token: string) =>
    invoke<CloudStorageTestResultDto>("test_vercel_blob_connection", { token }),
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

  // Sample Sets (Online Hub Sharing & URL Import)
  publishSampleSet: (setId: string, options?: PublishSampleSetOptions | null) =>
    invoke<PublishSetResultDto>("publish_sample_set", {
      setId,
      options: options ?? null,
    }),
  unpublishSampleSet: (setId: string) =>
    invoke<MashupSetDto>("unpublish_sample_set", { setId }),
  listHubSampleSets: (query?: string | null) =>
    invoke<HubSetSummary[]>("list_hub_sample_sets", { query: query ?? null }),
  fetchHubSampleSet: (idOrUrl: string) =>
    invoke<HubSetDetailDto>("fetch_hub_sample_set", { idOrUrl }),
  installHubSampleSet: (idOrUrl: string) =>
    invoke<MashupSetDto>("install_hub_sample_set", { idOrUrl }),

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

  // Loopable MIDI Cards CRUD, Live Slot Sync, Instrument & Audition
  listBuiltinInstruments: () => invoke<BuiltInInstrumentInfo[]>("list_builtin_instruments"),
  listMidiClips: () => invoke<MidiClipDto[]>("list_midi_clips"),
  getMidiClip: (clipId: string) => invoke<MidiClipDto | null>("get_midi_clip", { clipId }),
  createMidiClip: (
    input: CreateMidiClipInput,
    target?: { lane: number; slot: number } | null
  ) =>
    invoke<MidiClipDto>("create_midi_clip", {
      input,
      targetLane: target?.lane ?? null,
      targetSlot: target?.slot ?? null,
    }),
  updateMidiClip: (input: UpdateMidiClipInput) =>
    invoke<MidiClipDto>("update_midi_clip", { input }),
  deleteMidiClip: (clipId: string) => invoke<void>("delete_midi_clip", { clipId }),
  loadMidiClipToSlot: (lane: number, slot: number, clipId: string) =>
    invoke<MidiClipDto>("load_midi_clip_to_slot", { lane, slot, clipId }),
  setMidiClipInstrument: (args: {
    clipId: string;
    instrumentId: string;
    instrumentName: string;
    instrumentFormat: string;
    isDrumKit: boolean;
    samplerRootNote?: number | null;
    samplerPitchMode?: string | null;
    samplerPreserveFormants?: boolean | null;
    samplerOneShot?: boolean | null;
    targetLane?: number | null;
    targetSlot?: number | null;
    openEditor?: boolean;
  }) =>
    invoke<MidiClipDto>("set_midi_clip_instrument", {
      clipId: args.clipId,
      instrumentId: args.instrumentId,
      instrumentName: args.instrumentName,
      instrumentFormat: args.instrumentFormat,
      isDrumKit: args.isDrumKit,
      samplerRootNote: args.samplerRootNote ?? null,
      samplerPitchMode: args.samplerPitchMode ?? null,
      samplerPreserveFormants: args.samplerPreserveFormants ?? null,
      samplerOneShot: args.samplerOneShot ?? null,
      targetLane: args.targetLane ?? null,
      targetSlot: args.targetSlot ?? null,
      openEditor: args.openEditor ?? false,
    }),
  openSlotMidiPluginEditor: (lane: number, slot: number) =>
    invoke<void>("open_slot_midi_plugin_editor", { lane, slot }),
  closeSlotMidiPluginEditor: (lane: number, slot: number) =>
    invoke<void>("close_slot_midi_plugin_editor", { lane, slot }),
  saveSlotMidiPluginState: (lane: number, slot: number, clipId: string) =>
    invoke<boolean>("save_slot_midi_plugin_state", { lane, slot, clipId }),
  auditionMidiNote: (args: {
    instrumentId: string;
    pitch: number;
    velocity: number;
    noteOn: boolean;
    lane?: number | null;
    slot?: number | null;
    samplerRootNote?: number | null;
    samplerPitchMode?: string | null;
    samplerPreserveFormants?: boolean | null;
    samplerOneShot?: boolean | null;
  }) =>
    invoke<void>("audition_midi_note", {
      instrumentId: args.instrumentId,
      pitch: args.pitch,
      velocity: args.velocity,
      noteOn: args.noteOn,
      lane: args.lane ?? null,
      slot: args.slot ?? null,
      samplerRootNote: args.samplerRootNote ?? null,
      samplerPitchMode: args.samplerPitchMode ?? null,
      samplerPreserveFormants: args.samplerPreserveFormants ?? null,
      samplerOneShot: args.samplerOneShot ?? null,
    }),
  startMidiPreview: (clipId: string, target?: { lane: number; slot: number } | null) =>
    invoke<void>("start_midi_preview", {
      clipId,
      lane: target?.lane ?? null,
      slot: target?.slot ?? null,
    }),
  stopMidiPreview: () => invoke<void>("stop_midi_preview"),

  // Event Subscriptions
  onMidiClipsUpdated: (cb: () => void): Promise<UnlistenFn> =>
    listen<boolean>("mashedup://midi-clips-updated", () => cb()),
  onTelemetry: (cb: (t: EngineTelemetry) => void): Promise<UnlistenFn> =>
    listen<EngineTelemetry>("mashedup://telemetry", (e) => cb(e.payload)),
  onMeters: (cb: (m: LiveMeterFrame) => void): Promise<UnlistenFn> =>
    listen<LiveMeterFrame>("mashedup://meters", (e) => cb(e.payload)),
  onIngestUpdate: (cb: (jobs: IngestJobDto[]) => void): Promise<UnlistenFn> =>
    listen<IngestJobDto[]>("mashedup://ingest-update", (e) => cb(e.payload)),
  onIngestRuntimeStatus: (
    cb: (status: IngestRuntimeStatusDto) => void
  ): Promise<UnlistenFn> =>
    listen<IngestRuntimeStatusDto>("mashedup://ingest-runtime-status", (e) => cb(e.payload)),
  onLibraryUpdated: (cb: () => void): Promise<UnlistenFn> =>
    listen<boolean>("mashedup://library-updated", () => cb()),
  onRecordingsUpdated: (cb: () => void): Promise<UnlistenFn> =>
    listen<boolean>("mashedup://recordings-updated", () => cb()),
  onScenesUpdated: (cb: (s: MashupSceneDto[]) => void): Promise<UnlistenFn> =>
    listen<MashupSceneDto[]>("mashedup://scenes-updated", (e) => cb(e.payload)),
  onMidiLearned: (cb: (b: MidiBinding) => void): Promise<UnlistenFn> =>
    listen<MidiBinding>("mashedup://midi-learned", (e) => cb(e.payload)),
  onHardwareUpdated: (cb: () => void): Promise<UnlistenFn> =>
    listen<boolean>("mashedup://hardware-updated", () => cb()),
  onF1Browse: (cb: (ev: F1BrowseEvent) => void): Promise<UnlistenFn> =>
    listen<F1BrowseEvent>("mashedup://f1-browse", (e) => cb(e.payload)),
  onPackProgress: (cb: (p: PackProgressEvent) => void): Promise<UnlistenFn> =>
    listen<PackProgressEvent>("mashedup://pack-progress", (e) => cb(e.payload)),
  onPrepareProgress: (cb: (p: PrepareProgressEvent) => void): Promise<UnlistenFn> =>
    listen<PrepareProgressEvent>("mashedup://prepare-progress", (e) => cb(e.payload)),
};
