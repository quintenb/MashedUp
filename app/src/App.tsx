import { useCallback, useEffect, useState } from "react";
import { toast } from "sonner";
import { api, isTauri } from "./api";
import { HardwareSettingsView, type SettingsSection } from "./components/HardwareSettingsView";
import { LibraryView } from "./components/LibraryView";
import { MasterHeader, type AppView } from "./components/MasterHeader";
import { PerformanceView } from "./components/PerformanceView";
import { PrepEditorView } from "./components/PrepEditorView";
import { SamplePacksView } from "./components/SamplePacksView";
import { Toaster } from "./components/ui/sonner";
import { TooltipProvider } from "./components/ui/tooltip";
import { pushLiveMeterFrame, syncMetersFromTelemetry } from "./lib/liveMeters";
import {
  DECK_IDS,
  FX_ALL_STEMS_MASK,
  FX_DECK_BITS,
  FX_MASTER_BIT,
  STEM_TYPES,
  type DeckCount,
  type DeckSnapshot,
  type EngineTelemetry,
  type FxUnitSnapshot,
  type HardwareStatusDto,
  type IngestJobDto,
  type MashupSceneDto,
  type MashupSetDto,
  type PrepareProgressEvent,
  type SamplePackDto,
  type SlotPickerTarget,
  type StemSeparatorBackend,
  type TrackDto,
} from "./types";

const DECK_COUNT_STORAGE_KEY = "mashedup.deckCount";

function readInitialDeckCount(): DeckCount {
  try {
    const raw = window.localStorage.getItem(DECK_COUNT_STORAGE_KEY);
    if (raw === "2") return 2;
    if (raw === "4") return 4;
  } catch {
    // Ignore storage errors in restricted contexts
  }
  return 4;
}

function createInitialTelemetry(): EngineTelemetry {
  return {
    master_deck: "A",
    master_bpm: 124.0,
    master_camelot: "8A",
    quantize: "bar1",
    playing: true,
    beat_phase: 0,
    bar_phase: 0,
    beat_in_bar: 0,
    bar_count: 0,
    crossfader: 0,
    master_peak_l: 0,
    master_peak_r: 0,
    cue_peak_l: 0,
    cue_peak_r: 0,
    cue_mix: 0.25,
    split_cue: false,
    recording: false,
    recording_sec: 0,
    recording_path: null,
    cue_preview_loop_id: null,
    cue_preview_position_sec: 0,
    track_preview_track_id: null,
    track_preview_playing: false,
    track_preview_position_sec: 0,
    track_preview_duration_sec: 0,
    audio_running: false,
    active_device: null,
    decks: DECK_IDS.map((deck_id) => ({
      deck_id,
      volume: 0.9,
      trim: 0.5,
      eq_low: 0.5,
      eq_mid: 0.5,
      eq_high: 0.5,
      filter: 0,
      color_fx: "filter",
      cue: false,
      is_master: deck_id === "A",
      bpm: 124.0,
      effective_bpm: 124.0,
      sync: deck_id !== "A",
      camelot_key: "8A",
      effective_camelot: "8A",
      key_sync: deck_id !== "A",
      crossfader_assign: "thru",
      peak_l: 0,
      peak_r: 0,
      columns: STEM_TYPES.map((stem_type) => ({
        stem_type,
        volume: 0.9,
        filter: 0,
        color_fx: "filter",
        muted: false,
        cue: false,
        active_slot: null,
        queued_slot: null,
        progress: 0,
        peak_level: 0,
        slots: Array.from({ length: 8 }, (_, slot_order) => ({
          slot_order,
          state: "empty",
          loop_id: null,
          track_id: null,
          track_title: null,
          label: null,
          lyrics_text: null,
          active_stems: [],
          bar_count: 0,
          beat_count: 0,
          pickup_ms: 0,
          energy_score: 0,
          seam_score: 0,
          warp_mode: "beat_lock",
          camelot_key: null,
          semitone_override: 0,
          auto_semitones: 0,
          applied_semitones: 0,
          key_distance_warning: false,
          waveform_peaks: [],
        })),
      })),
    })),
    fx_units: [
      {
        unit: 0,
        enabled: false,
        kind: "dub_delay",
        wet: 0.55,
        param: 0.58,
        beat_div: "beat3_4",
        deck_mask: FX_DECK_BITS.A | FX_DECK_BITS.B,
        stem_mask: FX_ALL_STEMS_MASK,
      },
      {
        unit: 1,
        enabled: false,
        kind: "beat_repeat",
        wet: 1.0,
        param: 0.75,
        beat_div: "beat1_4",
        deck_mask: FX_DECK_BITS.A | FX_DECK_BITS.B,
        stem_mask: FX_ALL_STEMS_MASK,
      },
      {
        unit: 2,
        enabled: false,
        kind: "reverb",
        wet: 0.55,
        param: 0.62,
        beat_div: "beat1_2",
        deck_mask: FX_MASTER_BIT,
        stem_mask: FX_ALL_STEMS_MASK,
      },
      {
        unit: 3,
        enabled: false,
        kind: "gater",
        wet: 0.85,
        param: 0.5,
        beat_div: "beat1_8",
        deck_mask: FX_DECK_BITS.A | FX_DECK_BITS.B,
        stem_mask: FX_ALL_STEMS_MASK,
      },
    ],
  };
}

function fxUnitEqual(x: FxUnitSnapshot, y: FxUnitSnapshot): boolean {
  return (
    x.enabled === y.enabled &&
    x.kind === y.kind &&
    x.wet === y.wet &&
    x.param === y.param &&
    x.beat_div === y.beat_div &&
    x.deck_mask === y.deck_mask &&
    x.stem_mask === y.stem_mask
  );
}

/** Merge incremental FX units while preserving unchanged per-unit object references for React.memo. */
function mergeFxUnitsStable(
  prev: FxUnitSnapshot[],
  next: FxUnitSnapshot[] | undefined
): { units: FxUnitSnapshot[]; changed: boolean } {
  if (!Array.isArray(next) || next.length === 0) {
    return { units: prev, changed: false };
  }
  let changed = prev.length !== next.length;
  const merged = next.map((u, i) => {
    const prevUnit = prev[i];
    if (prevUnit && fxUnitEqual(prevUnit, u)) {
      return prevUnit;
    }
    changed = true;
    return u;
  });
  return { units: changed ? merged : prev, changed };
}

/** Carry forward cached `waveform_peaks` when incremental Rust telemetry omits unchanged waveforms. */
function carryForwardDeckWaveforms(prevDeck: DeckSnapshot | undefined, nextDeck: DeckSnapshot): DeckSnapshot {
  if (!prevDeck) return nextDeck;
  for (let ci = 0; ci < 4; ci++) {
    const prevCol = prevDeck.columns[ci];
    const nextCol = nextDeck.columns[ci];
    if (!prevCol || !nextCol) continue;
    for (let si = 0; si < 8; si++) {
      const prevSlot = prevCol.slots[si];
      const nextSlot = nextCol.slots[si];
      if (!prevSlot || !nextSlot) continue;
      if (nextSlot.waveform_peaks === undefined) {
        if (nextSlot.state !== "empty" && nextSlot.loop_id === prevSlot.loop_id) {
          nextSlot.waveform_peaks = prevSlot.waveform_peaks;
        }
      }
    }
  }
  return nextDeck;
}

/** Structural comparison of one DeckSnapshot (ignoring high-frequency peak/progress fields driven by liveMeters). */
function deckStructurallyEqual(a: DeckSnapshot, b: DeckSnapshot): boolean {
  if (
    a.name !== b.name ||
    a.volume !== b.volume ||
    a.trim !== b.trim ||
    a.eq_low !== b.eq_low ||
    a.eq_mid !== b.eq_mid ||
    a.eq_high !== b.eq_high ||
    a.filter !== b.filter ||
    a.color_fx !== b.color_fx ||
    a.cue !== b.cue ||
    a.is_master !== b.is_master ||
    a.bpm !== b.bpm ||
    a.effective_bpm !== b.effective_bpm ||
    a.sync !== b.sync ||
    a.camelot_key !== b.camelot_key ||
    a.effective_camelot !== b.effective_camelot ||
    a.key_sync !== b.key_sync ||
    a.crossfader_assign !== b.crossfader_assign
  ) {
    return false;
  }
  for (let ci = 0; ci < 4; ci++) {
    const ca = a.columns[ci];
    const cb = b.columns[ci];
    if (
      ca.label !== cb.label ||
      ca.volume !== cb.volume ||
      ca.filter !== cb.filter ||
      ca.color_fx !== cb.color_fx ||
      ca.muted !== cb.muted ||
      ca.cue !== cb.cue ||
      ca.active_slot !== cb.active_slot ||
      ca.queued_slot !== cb.queued_slot
    ) {
      return false;
    }
    for (let si = 0; si < 8; si++) {
      const sa = ca.slots[si];
      const sb = cb.slots[si];
      if (
        sa.state !== sb.state ||
        sa.loop_id !== sb.loop_id ||
        sa.track_id !== sb.track_id ||
        sa.track_title !== sb.track_title ||
        sa.label !== sb.label ||
        sa.stem_type !== sb.stem_type ||
        sa.bpm !== sb.bpm ||
        sa.warp_mode !== sb.warp_mode ||
        sa.camelot_key !== sb.camelot_key ||
        sa.semitone_override !== sb.semitone_override ||
        sa.auto_semitones !== sb.auto_semitones ||
        sa.applied_semitones !== sb.applied_semitones ||
        sa.key_distance_warning !== sb.key_distance_warning ||
        sa.key_sync !== sb.key_sync ||
        sa.play_mode !== sb.play_mode ||
        sa.quantize_oneshot !== sb.quantize_oneshot ||
        sa.warp_enabled !== sb.warp_enabled ||
        sa.color !== sb.color ||
        sa.bar_count !== sb.bar_count ||
        sa.beat_count !== sb.beat_count ||
        sa.pickup_ms !== sb.pickup_ms ||
        (sa.active_stems?.join(",") ?? "") !== (sb.active_stems?.join(",") ?? "")
      ) {
        return false;
      }
      // Fast reference check: omitted waveforms share the exact `prevSlot.waveform_peaks` array ref!
      if (sa.waveform_peaks !== sb.waveform_peaks) {
        if (
          (sa.waveform_peaks?.length ?? 0) !== (sb.waveform_peaks?.length ?? 0) ||
          Boolean(
            sa.waveform_peaks &&
              sb.waveform_peaks &&
              sa.waveform_peaks.some((v, idx) => v !== sb.waveform_peaks![idx])
          )
        ) {
          return false;
        }
      }
    }
  }
  return true;
}

/** Keep identical object references for unchanged decks & FX units so React.memo skips untouched components! */
function mergeTelemetryStable(prev: EngineTelemetry, next: EngineTelemetry): EngineTelemetry {
  let decksChanged = false;
  const decks = next.decks.map((d, i) => {
    const prevDeck = prev.decks[i];
    const hydrated = carryForwardDeckWaveforms(prevDeck, d);
    if (prevDeck && deckStructurallyEqual(prevDeck, hydrated)) {
      return prevDeck;
    }
    decksChanged = true;
    return hydrated;
  });

  const { units: mergedFxUnits, changed: fxChanged } = mergeFxUnitsStable(
    prev.fx_units,
    next.fx_units
  );

  if (
    !decksChanged &&
    !fxChanged &&
    prev.master_deck === next.master_deck &&
    prev.master_bpm === next.master_bpm &&
    prev.master_camelot === next.master_camelot &&
    prev.quantize === next.quantize &&
    prev.playing === next.playing &&
    prev.crossfader === next.crossfader &&
    prev.cue_mix === next.cue_mix &&
    prev.split_cue === next.split_cue &&
    prev.recording === next.recording &&
    prev.recording_path === next.recording_path &&
    prev.cue_preview_loop_id === next.cue_preview_loop_id &&
    prev.track_preview_track_id === next.track_preview_track_id &&
    prev.track_preview_playing === next.track_preview_playing &&
    prev.track_preview_duration_sec === next.track_preview_duration_sec &&
    prev.audio_running === next.audio_running &&
    prev.active_device === next.active_device
  ) {
    return prev;
  }

  return {
    ...next,
    decks: decksChanged ? decks : prev.decks,
    fx_units: mergedFxUnits,
  };
}

export default function App() {
  const [view, setView] = useState<AppView>("performance");
  const [libraryMounted, setLibraryMounted] = useState(false);
  const [settingsSection, setSettingsSection] = useState<SettingsSection>("audio");
  const [deckCount, setDeckCount] = useState<DeckCount>(readInitialDeckCount);
  const [telemetry, setTelemetry] = useState<EngineTelemetry>(createInitialTelemetry);
  const [tracks, setTracks] = useState<TrackDto[]>([]);
  const [samplePacks, setSamplePacks] = useState<SamplePackDto[]>([]);
  const [scenes, setScenes] = useState<MashupSceneDto[]>([]);
  const [sets, setSets] = useState<MashupSetDto[]>([]);
  const [ingestJobs, setIngestJobs] = useState<IngestJobDto[]>([]);
  const [hardware, setHardware] = useState<HardwareStatusDto | null>(null);
  const [prepTrackId, setPrepTrackId] = useState<string | null>(null);
  const [prepareProgress, setPrepareProgress] = useState<PrepareProgressEvent | null>(null);
  const [prepareTargetSlot, setPrepareTargetSlot] = useState<SlotPickerTarget | null>(null);

  const handleChangeDeckCount = useCallback((next: DeckCount) => {
    setDeckCount(next);
    try {
      window.localStorage.setItem(DECK_COUNT_STORAGE_KEY, String(next));
    } catch {
      // Ignore storage errors
    }
  }, []);

  const notify = useCallback((msg: string) => {
    toast(msg);
  }, []);

  const refreshLibrary = useCallback(async () => {
    if (!isTauri()) return;
    try {
      const [trk, pks, sc, st, jobs, hw] = await Promise.all([
        api.listTracks(),
        api.listSamplePacks(),
        api.getScenes(),
        api.listMashupSets(),
        api.getIngestJobs(),
        api.getHardwareStatus(),
      ]);
      setTracks(trk);
      setSamplePacks(pks);
      setScenes(sc);
      setSets(st);
      setIngestJobs(jobs);
      setHardware(hw);
    } catch (e) {
      console.error("Initial refresh failed:", e);
    }
  }, []);

  const handleChangeView = useCallback((next: AppView) => {
    if (next === "library") {
      setLibraryMounted(true);
    }
    setView(next);
  }, []);

  const handleOpenSongForPrepare = useCallback(
    async (
      filePath: string,
      targetSlot?: SlotPickerTarget | null,
      opts?: { forceStems?: boolean; backendOverride?: StemSeparatorBackend | null }
    ) => {
      setLibraryMounted(true);
      setPrepareTargetSlot(targetSlot ?? null);
      setView("library");
      try {
        const res = await api.openTrackForPrepare(filePath, opts);
        setPrepTrackId(res.track_id);
        if (res.separation_started) {
          setPrepareProgress({
            track_id: res.track_id,
            file_path: filePath,
            stage: "starting",
            message: "Detecting BPM/Key and separating stems…",
            ready_stems: [],
            done: false,
            error: null,
          });
        } else {
          setPrepareProgress(null);
        }
        refreshLibrary();
      } catch (e) {
        toast.error(`Failed to open track for prepare: ${e}`);
      }
    },
    [refreshLibrary]
  );

  const handleOpenPrep = useCallback(
    async (id: string) => {
      setLibraryMounted(true);
      setPrepareTargetSlot(null);
      setPrepTrackId(id);
      setView("library");
      const existing = tracks.find((t) => t.id === id);
      if (existing && existing.file_path && existing.analysis_status !== "ready") {
        await handleOpenSongForPrepare(existing.file_path, null);
      }
    },
    [tracks, handleOpenSongForPrepare]
  );

  const handleBackToLibrary = useCallback(() => {
    api.cancelPrepare().catch(() => {});
    setPrepareProgress(null);
    setPrepTrackId(null);
    setPrepareTargetSlot(null);
  }, []);

  const handleSampleLoadedToTargetSlot = useCallback(() => {
    api.cancelPrepare().catch(() => {});
    setPrepareProgress(null);
    setPrepareTargetSlot(null);
    setPrepTrackId(null);
    setView("performance");
  }, []);

  const handleOpenHardwareSettings = useCallback(() => {
    setSettingsSection("controllers");
    setView("hardware");
  }, []);

  useEffect(() => {
    if (!isTauri()) return;

    const applyTelemetry = (next: EngineTelemetry) => {
      syncMetersFromTelemetry(next);
      setTelemetry((prev) => mergeTelemetryStable(prev, next));
    };

    api.getTelemetry().then(applyTelemetry).catch(() => {});
    refreshLibrary();

    const reportedIngestErrors = new Set<string>();
    const unlisteners: Promise<() => void>[] = [
      api.onTelemetry(applyTelemetry),
      api.onMeters(pushLiveMeterFrame),
      api.onPrepareProgress((ev) => {
        setPrepareProgress(ev);
        if (ev.error) {
          toast.error(`Prepare failed: ${ev.error}`);
        }
        if (ev.stage === "meta" || ev.done) {
          refreshLibrary();
        }
      }),
      api.onIngestUpdate((jobs) => {
        // Surface failed jobs as toasts: the ingest banner is hidden once nothing is processing,
        // so an instant failure (e.g. missing Python worker) would otherwise be invisible.
        for (const j of jobs) {
          if (j.status === "error" && !reportedIngestErrors.has(j.id)) {
            reportedIngestErrors.add(j.id);
            toast.error(`Analysis failed for "${j.file_name}": ${j.message}`);
          }
        }
        setIngestJobs(jobs);
      }),
      api.onLibraryUpdated(() => refreshLibrary()),
      api.onScenesUpdated(setScenes),
      api.onMidiLearned((binding) => {
        notify(`MIDI Learned: ${binding.label} (Ch ${binding.channel + 1} #${binding.number})`);
        api.getHardwareStatus().then(setHardware).catch(() => {});
      }),
      api.onHardwareUpdated(() => {
        api.getHardwareStatus().then(setHardware).catch(() => {});
      }),
    ];

    return () => {
      unlisteners.forEach((p) => p.then((u) => u()).catch(() => {}));
    };
  }, [refreshLibrary, notify]);

  const activeIngestCount =
    ingestJobs.filter((j) => j.status === "queued" || j.status === "processing").length +
    (prepareProgress && !prepareProgress.done ? 1 : 0);

  return (
    <TooltipProvider delay={250}>
      <div className="skin-hardware flex h-screen flex-col overflow-hidden bg-background text-foreground">
        <MasterHeader
          view={view}
          onChangeView={handleChangeView}
          onOpenHardwareSettings={handleOpenHardwareSettings}
          playing={telemetry.playing}
          masterDeck={telemetry.master_deck}
          masterBpm={telemetry.master_bpm}
          masterCamelot={telemetry.master_camelot}
          quantize={telemetry.quantize}
          recording={telemetry.recording}
          hardware={hardware}
          activeIngestCount={activeIngestCount}
          samplePackCount={samplePacks.length}
          onNotify={notify}
        />

        <main className="flex min-h-0 flex-1 flex-col gap-2.5 overflow-auto p-2.5">
          {/* Keep PerformanceView mounted when switching tabs so RemixDecks switch back in < 1 frame! */}
          <div className={view === "performance" ? "flex min-h-0 flex-1 flex-col" : "hidden"}>
            <PerformanceView
              decks={telemetry.decks}
              fxUnits={telemetry.fx_units}
              deckCount={deckCount}
              onChangeDeckCount={handleChangeDeckCount}
              tracks={tracks}
              masterDeck={telemetry.master_deck}
              masterBpm={telemetry.master_bpm}
              masterCamelot={telemetry.master_camelot}
              cuePreviewLoopId={telemetry.cue_preview_loop_id}
              scenes={scenes}
              sets={sets}
              onScenesChanged={setScenes}
              onSetsChanged={refreshLibrary}
              onOpenPrep={handleOpenPrep}
              onPrepareSongForSlot={(filePath, target) =>
                handleOpenSongForPrepare(filePath, target)
              }
              onNotify={notify}
            />
          </div>

          {/* Unified Library & Prepare Workspace */}
          {(libraryMounted || view === "library") && (
            <div className={view === "library" ? "flex min-h-0 flex-1 flex-col" : "hidden"}>
              <div className={prepTrackId ? "hidden" : "flex min-h-0 flex-1 flex-col"}>
                <LibraryView
                  tracks={tracks}
                  samplePacks={samplePacks}
                  ingestJobs={ingestJobs}
                  deckCount={deckCount}
                  masterCamelot={telemetry.master_camelot}
                  cuePreviewLoopId={telemetry.cue_preview_loop_id}
                  trackPreviewTrackId={telemetry.track_preview_track_id}
                  trackPreviewPlaying={telemetry.track_preview_playing}
                  onRefreshLibrary={refreshLibrary}
                  onOpenPrep={handleOpenPrep}
                  onOpenSongForPrepare={(filePath) => handleOpenSongForPrepare(filePath, null)}
                  onNotify={notify}
                />
              </div>
              {prepTrackId && (
                <PrepEditorView
                  tracks={tracks}
                  ingestJobs={ingestJobs}
                  selectedTrackId={prepTrackId}
                  masterBpm={telemetry.master_bpm}
                  cuePreviewLoopId={telemetry.cue_preview_loop_id}
                  trackPreviewTrackId={telemetry.track_preview_track_id}
                  trackPreviewPlaying={telemetry.track_preview_playing}
                  trackPreviewDurationSec={telemetry.track_preview_duration_sec}
                  prepareProgress={prepareProgress}
                  targetSlot={prepareTargetSlot}
                  onSelectTrack={(id) => {
                    const trk = tracks.find((t) => t.id === id);
                    if (trk?.file_path) {
                      handleOpenSongForPrepare(trk.file_path, prepareTargetSlot);
                    } else {
                      setPrepTrackId(id);
                    }
                  }}
                  onUpgradeStems={(filePath, backendOverride) =>
                    handleOpenSongForPrepare(filePath, prepareTargetSlot, {
                      forceStems: true,
                      backendOverride: backendOverride as StemSeparatorBackend,
                    })
                  }
                  onBackToLibrary={handleBackToLibrary}
                  onSampleLoadedToTargetSlot={handleSampleLoadedToTargetSlot}
                  onRefreshLibrary={refreshLibrary}
                  onNotify={notify}
                />
              )}
            </div>
          )}

          {view === "packs" && (
            <SamplePacksView
              tracks={tracks}
              samplePacks={samplePacks}
              deckCount={deckCount}
              trackPreviewTrackId={telemetry.track_preview_track_id}
              trackPreviewPlaying={telemetry.track_preview_playing}
              onRefreshLibrary={refreshLibrary}
              onOpenPrep={handleOpenPrep}
              onNotify={notify}
            />
          )}

          {view === "hardware" && (
            <HardwareSettingsView
              audioRunning={telemetry.audio_running}
              activeDevice={telemetry.active_device}
              hardware={hardware}
              section={settingsSection}
              onChangeSection={setSettingsSection}
              onHardwareChanged={setHardware}
              onNotify={notify}
            />
          )}
        </main>

        <Toaster position="bottom-right" richColors />
      </div>
    </TooltipProvider>
  );
}
