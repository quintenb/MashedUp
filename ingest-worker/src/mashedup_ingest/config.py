"""Configuration models and defaults for MashedUp offline AI ingest."""

from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path

# Default model filenames recognized by `audio-separator`
STAGE1_MODEL_PRESETS: dict[str, str] = {
    "mel_ft2_bleedless": "mel_band_roformer_kim_ft2_bleedless_unwa.ckpt",
    "mel_ft2": "mel_band_roformer_kim_ft2_unwa.ckpt",
    "bs_resurrection": "bs_roformer_vocals_resurrection_unwa.ckpt",
    "bs_viperx_1297": "model_bs_roformer_ep_317_sdr_12.9755.ckpt",
    "bs_viperx_1296": "model_bs_roformer_ep_368_sdr_12.9628.ckpt",
    "bs_roformer_sw": "BS-Roformer-SW.ckpt",
    "none": "",
}

DEFAULT_STAGE1_MODEL = STAGE1_MODEL_PRESETS["mel_ft2_bleedless"]

VOCAL_RESTORE_PRESETS: dict[str, str] = {
    "apollo_lew": "apollo_lew",
    "apollo": "apollo_lew",
    "none": "",
    "off": "",
}

DEFAULT_VOCAL_RESTORE_MODEL = VOCAL_RESTORE_PRESETS["apollo_lew"]

STAGE2_MODEL_PRESETS: dict[str, str] = {
    "bs_roformer_sw": "BS-Roformer-SW.ckpt",
    "roformer_sw": "BS-Roformer-SW.ckpt",
    "sw": "BS-Roformer-SW.ckpt",
    "htdemucs_ft": "htdemucs_ft.yaml",
    "htdemucs": "htdemucs.yaml",
}

DEFAULT_STAGE2_MODEL = STAGE2_MODEL_PRESETS["bs_roformer_sw"]
DEFAULT_KARAOKE_MODEL = "UVR_MDXNET_KARA_2.onnx"
DEFAULT_WHISPER_MODEL = "mlx-community/whisper-large-v3-turbo"
DEFAULT_OPENROUTER_MODEL = "google/gemini-2.5-flash"
DEFAULT_OPENROUTER_BASE_URL = "https://openrouter.ai/api/v1"
AI_SELECTOR_SETTINGS_KEY = "ai_sample_selector_v1"

STEM_SEPARATOR_SETTINGS_KEY = "stem_separator_v1"
DEFAULT_STEM_BACKEND = "local"
VALID_STEM_BACKENDS: tuple[str, ...] = (
    "local",
    "local_mlx_fast",
    "local_mlx_ft",
    "lalalai",
    "musicai",
)
DEFAULT_MLX_FAST_MODEL = "htdemucs"
DEFAULT_MLX_FT_MODEL = "htdemucs_ft"
DEFAULT_LALALAI_BASE_URL = "https://www.lalal.ai/api/v1"
DEFAULT_LALALAI_SPLITTER = "andromeda"
LALALAI_VALID_SPLITTERS: tuple[str, ...] = ("andromeda", "perseus", "orion", "phoenix", "auto")
LALALAI_MULTISTEM_SPLITTERS: tuple[str, ...] = ("perseus", "orion", "phoenix")
DEFAULT_LALALAI_EXTRACTION_LEVEL = "deep_extraction"
LALALAI_VALID_EXTRACTION_LEVELS: tuple[str, ...] = ("deep_extraction", "clear_cut")
DEFAULT_MUSICAI_BASE_URL = "https://api.music.ai/v1"
DEFAULT_MUSICAI_WORKFLOW = ""

STEM_TYPES: tuple[str, ...] = ("drums", "bass", "melody", "vocals")
INSTRUMENTAL_STEM_TYPES: tuple[str, ...] = ("drums", "bass", "melody")


@dataclass(slots=True)
class StemConfig:
    """Configuration for local 2-stage RoFormer or cloud (LALAL.AI / Music.ai) stem separation."""

    backend: str = DEFAULT_STEM_BACKEND
    backend_explicit: bool = False
    stage1_model: str = DEFAULT_STAGE1_MODEL
    stage2_model: str = DEFAULT_STAGE2_MODEL
    vocal_restore: str = DEFAULT_VOCAL_RESTORE_MODEL
    vocal_restore_explicit: bool = False
    vocal_restore_mix: float = 1.0
    vocal_restore_chunk_seconds: float = 10.0
    vocal_restore_overlap_seconds: float = 2.0
    vocal_restore_pad_seconds: float = 1.0
    output_format: str = "FLAC"
    sample_rate: int = 44100
    model_cache_dir: Path | None = None
    use_mps: bool = True
    use_native_fp16: bool = True
    use_torch_compile: bool = True
    force_reseparate: bool = False
    mdxc_overlap: int = 2
    demucs_shifts: int = 2
    demucs_overlap: float = 0.5
    mlx_shifts: int = 0
    mlx_overlap: float = 0.25
    headroom_scale: float = 0.5
    # Optional lead vs. backing vocal split (MIT UVR-MDX-NET Karaoke 2 via audio-separator)
    split_lead_vocals: bool = False
    karaoke_model: str = DEFAULT_KARAOKE_MODEL
    # LALAL.AI Cloud API v1 settings
    lalalai_api_key: str | None = None
    lalalai_base_url: str = DEFAULT_LALALAI_BASE_URL
    lalalai_splitter: str = DEFAULT_LALALAI_SPLITTER
    lalalai_extraction_level: str = DEFAULT_LALALAI_EXTRACTION_LEVEL
    lalalai_dereverb: bool = False
    lalalai_poll_interval_sec: float = 2.0
    lalalai_timeout_sec: float = 600.0
    lalalai_delete_after: bool = True
    # Music.ai (Moises Developer API v1) settings
    musicai_api_key: str | None = None
    musicai_base_url: str = DEFAULT_MUSICAI_BASE_URL
    musicai_workflow: str = DEFAULT_MUSICAI_WORKFLOW
    musicai_poll_interval_sec: float = 2.0
    musicai_timeout_sec: float = 600.0
    musicai_delete_after: bool = True

    def resolved_stage1_model(self) -> str:
        """Resolve friendly preset names (e.g. 'mel_ft2_bleedless', 'none') to filenames."""
        key = self.stage1_model.strip().lower()
        return STAGE1_MODEL_PRESETS.get(key, self.stage1_model.strip())

    def resolved_stage2_model(self) -> str:
        """Resolve friendly preset names (e.g. 'bs_roformer_sw', 'htdemucs_ft') to filenames."""
        key = self.stage2_model.strip().lower()
        return STAGE2_MODEL_PRESETS.get(key, self.stage2_model.strip())

    def resolved_vocal_restore(self) -> str:
        """Resolve vocal restoration preset ('apollo_lew' or '' when disabled)."""
        key = self.vocal_restore.strip().lower()
        return VOCAL_RESTORE_PRESETS.get(key, key)


@dataclass(slots=True)
class BeatGridConfig:
    """Configuration for dynamic beatgrid & phrase structure analysis."""

    use_djay_beatgrid: bool = True
    djay_db_path: Path | None = None
    djay_metadata_dir: Path | None = None
    use_beat_this: bool = True
    refine_with_drums: bool = True
    drum_snap_tolerance_ms: float = 25.0
    regularize_fixed_bpm: bool = True
    fixed_bpm_max_p90_residual_ms: float = 30.0
    fixed_bpm_max_mad_residual_ms: float = 15.0
    fixed_bpm_max_chunk_drift_ms: float = 25.0
    variable_bpm_std_threshold: float = 1.5
    variable_bpm_drift_pct: float = 2.5
    use_allin1: bool = True
    allin1_model: str = "harmonix-all"


@dataclass(slots=True)
class InstrumentalLoopConfig:
    """Configuration for energy-ordered instrumental loop extraction (Drums, Bass, Melody)."""

    max_loops_per_stem: int = 8
    candidate_bar_lengths: tuple[int, ...] = (4, 8, 16)
    subdivision_bars: int = 8
    silence_threshold_dbfs: float = -40.0
    min_active_frame_ratio: float = 0.35
    dedup_cosine_threshold: float = 0.92
    novelty_cosine_threshold: float = 0.14
    onset_novelty_ratio: float = 0.28
    analysis_sr: int = 22050


@dataclass(slots=True)
class VocalLoopConfig:
    """Configuration for lyric-aligned vocal hook & chop extraction."""

    whisper_model: str = DEFAULT_WHISPER_MODEL
    language: str | None = None
    skip_asr: bool = False
    use_lrclib: bool = True
    max_loops: int = 8
    candidate_bar_lengths: tuple[int, ...] = (2, 4, 8, 16, 32)
    silence_threshold_dbfs: float = -38.0
    min_active_bar_ratio: float = 0.50
    min_word_confidence: float = 0.15
    word_boundary_tolerance_ms: float = 45.0
    max_pickup_beats: float = 1.0
    max_pickup_ms: float = 650.0
    min_pickup_ms: float = 35.0
    dedup_text_similarity: float = 0.82
    acoustic_dedup_threshold: float = 0.92
    analysis_sr: int = 22050


@dataclass(slots=True)
class AISelectorConfig:
    """Configuration for OpenRouter multimodal AI sample selection."""

    enabled: bool = True
    api_key: str | None = None
    model: str = DEFAULT_OPENROUTER_MODEL
    base_url: str = DEFAULT_OPENROUTER_BASE_URL
    timeout_sec: float = 120.0
    audio_bitrate_kbps: int = 48
    audio_sample_rate: int = 24000
    max_loops_per_stem: int = 8
    update_sections: bool = True
    fallback_to_heuristic: bool = True


@dataclass(slots=True)
class PipelineConfig:
    """Top-level configuration for MashedUp ingest pipeline."""

    db_path: Path = field(default_factory=lambda: Path("data/library.db"))
    stems_cache_dir: Path = field(default_factory=lambda: Path("stems_cache"))
    report_dir: Path = field(default_factory=lambda: Path("data/reports"))
    stems: StemConfig = field(default_factory=StemConfig)
    beatgrid: BeatGridConfig = field(default_factory=BeatGridConfig)
    instrumental_loops: InstrumentalLoopConfig = field(default_factory=InstrumentalLoopConfig)
    vocal_loops: VocalLoopConfig = field(default_factory=VocalLoopConfig)
    ai_selector: AISelectorConfig = field(default_factory=AISelectorConfig)
    export_report_clips: bool = True
    loop_crossfade_ms: float = 6.0
    prefer_djay_key: bool = False
