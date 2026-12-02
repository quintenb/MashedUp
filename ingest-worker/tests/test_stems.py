"""Unit tests for 2-stage RoFormer stem separation helpers and gain preservation."""

from __future__ import annotations

from pathlib import Path

import numpy as np
import soundfile as sf

from mashedup_ingest.config import (
    DEFAULT_STAGE1_MODEL,
    DEFAULT_STAGE2_MODEL,
    StemConfig,
)
from mashedup_ingest.stems import (
    _match_stem_file,
    _prepare_headroom_wav,
    _resolve_stage2_stems,
    _write_unified_flacs,
    get_cached_stem_paths,
    load_preseparated_stems,
)


def test_stem_config_defaults_and_presets() -> None:
    cfg = StemConfig()
    assert cfg.resolved_stage1_model() == DEFAULT_STAGE1_MODEL
    assert cfg.resolved_stage2_model() == DEFAULT_STAGE2_MODEL
    assert "mel_band_roformer" in cfg.resolved_stage1_model()
    assert cfg.resolved_stage2_model() == "BS-Roformer-SW.ckpt"
    assert cfg.mdxc_overlap >= 2
    assert cfg.use_native_fp16 is True
    assert cfg.use_torch_compile is True

    assert StemConfig(stage1_model="none").resolved_stage1_model() == ""
    assert StemConfig(stage1_model="bs_viperx_1297").resolved_stage1_model() == (
        "model_bs_roformer_ep_317_sdr_12.9755.ckpt"
    )
    assert StemConfig(stage2_model="htdemucs_ft").resolved_stage2_model() == "htdemucs_ft.yaml"
    assert StemConfig(stage2_model="sw").resolved_stage2_model() == "BS-Roformer-SW.ckpt"
    assert cfg.resolved_vocal_restore() == "apollo_lew"
    assert StemConfig(vocal_restore="none").resolved_vocal_restore() == ""
    assert StemConfig(vocal_restore="off").resolved_vocal_restore() == ""
    assert StemConfig(vocal_restore="apollo").resolved_vocal_restore() == "apollo_lew"


def test_apollo_chunked_overlap_add_and_silence_bypass(tmp_path: Path) -> None:
    import torch

    from mashedup_ingest.vocal_restore import (
        APOLLO_SAMPLE_RATE,
        _build_apollo_model,
        restore_vocal_array,
        run_chunked_model,
    )

    # 1. Verify chunked overlap-add matches identity model with zero seam artifacts
    class _GainModel(torch.nn.Module):
        def forward(self, x: torch.Tensor) -> torch.Tensor:
            return x * 0.5

    x = torch.randn(1, 2, 12000, dtype=torch.float32)
    y = run_chunked_model(
        _GainModel(),
        x,
        device=torch.device("cpu"),
        chunk_samples=4000,
        overlap_samples=1000,
        chunk_pad_samples=500,
    )
    assert y.shape == x.shape
    assert torch.allclose(y, x * 0.5, atol=1e-5)

    # 2. Verify Apollo model forward pass preserves exact [B, C, T] shape
    tiny_apollo = _build_apollo_model(sr=APOLLO_SAMPLE_RATE, win=20, feature_dim=32, layer=1).eval()
    short = torch.randn(1, 2, 2205, dtype=torch.float32)
    with torch.inference_mode():
        out = tiny_apollo(short)
    assert out.shape == short.shape
    assert torch.isfinite(out).all()

    # 3. Silent vocal stem bypasses model loading cleanly (does not even touch checkpoint)
    silent = np.zeros((4410, 2), dtype=np.float32)
    out_silent = restore_vocal_array(
        silent,
        sample_rate=APOLLO_SAMPLE_RATE,
        checkpoint_path=tmp_path / "nonexistent.ckpt",
        use_mps=False,
    )
    assert out_silent.shape == silent.shape
    assert np.all(out_silent == 0.0)


def test_match_stem_file_handles_other_instrumental_and_exclusions(tmp_path: Path) -> None:
    voc = tmp_path / "song_(vocals)_mel_band_roformer_kim_ft2_bleedless_unwa.wav"
    other = tmp_path / "song_(other)_mel_band_roformer_kim_ft2_bleedless_unwa.wav"
    files = [other, voc]

    matched_voc = _match_stem_file(files, ("(vocals)", "_vocals", "vocals"))
    assert matched_voc == voc

    matched_inst = _match_stem_file(
        files,
        ("(instrumental)", "(no_vocals)", "(other)", "other"),
        exclude={matched_voc},
    )
    assert matched_inst == other

    # Must NOT match `_vocals` against `no_vocals`!
    no_voc = tmp_path / "song_no_vocals.wav"
    real_voc = tmp_path / "song_vocals.wav"
    assert _match_stem_file([no_voc, real_voc], ("(vocals)", "_vocals", "vocals")) == real_voc
    assert _match_stem_file([no_voc], ("(vocals)", "_vocals", "vocals")) is None

    # Words ending in "no" (e.g. "piano_vocals.wav") must still match `_vocals`
    piano_voc = tmp_path / "piano_vocals.wav"
    assert _match_stem_file([piano_voc], ("_vocals", "vocals")) == piano_voc


def test_resolve_stage2_stems_prioritizes_substems_over_embedded_stage1_tags(tmp_path: Path) -> None:
    # Stage 1 output had `(Instrumental)` in its filename, which audio-separator embeds in EVERY Stage 2 file
    s2_drums = tmp_path / "input_(Instrumental)_mel_(Drums)_BS-Roformer-SW.wav"
    s2_bass = tmp_path / "input_(Instrumental)_mel_(Bass)_BS-Roformer-SW.wav"
    s2_other = tmp_path / "input_(Instrumental)_mel_(Other)_BS-Roformer-SW.wav"
    s2_guitar = tmp_path / "input_(Instrumental)_mel_(Guitar)_BS-Roformer-SW.wav"
    s2_piano = tmp_path / "input_(Instrumental)_mel_(Piano)_BS-Roformer-SW.wav"
    s2_vocals = tmp_path / "input_(Instrumental)_mel_(Vocals)_BS-Roformer-SW.wav"

    drums, inst_list = _resolve_stage2_stems(
        [s2_vocals, s2_drums, s2_bass, s2_other, s2_guitar, s2_piano],
        stage2_model="BS-Roformer-SW.ckpt",
    )
    assert drums == s2_drums
    assert inst_list == [s2_bass, s2_other, s2_guitar, s2_piano]

    # Fallback when Stage 2 only outputs Drums + No_Drums (carrying `(No_Vocals)` from Stage 1)
    f_drums = tmp_path / "input_(No_Vocals)_(Drums)_2stem.wav"
    f_no_drums = tmp_path / "input_(No_Vocals)_(No_Drums)_2stem.wav"
    drums2, inst_list2 = _resolve_stage2_stems(
        [f_no_drums, f_drums],
        stage2_model="drum_sep.ckpt",
    )
    assert drums2 == f_drums
    assert inst_list2 == [f_no_drums]


def test_load_preseparated_stems_accepts_instrumental_and_legacy_fallbacks(tmp_path: Path) -> None:
    d1 = tmp_path / "new_3stem"
    d1.mkdir()
    for name in ("drums.flac", "instrumental.flac", "vocals.flac"):
        (d1 / name).write_bytes(b"x")
    p1 = load_preseparated_stems(d1)
    assert p1.drums.name == "drums.flac"
    assert p1.instrumental.name == "instrumental.flac"
    assert p1.vocals.name == "vocals.flac"

    d2 = tmp_path / "legacy_other"
    d2.mkdir()
    for name in ("drums.wav", "melody.wav", "vocals.wav"):
        (d2 / name).write_bytes(b"x")
    p2 = load_preseparated_stems(d2)
    assert p2.instrumental.name == "melody.wav"


def test_headroom_wav_and_unified_flacs_preserve_exact_relative_balance(tmp_path: Path) -> None:
    sr = 44100
    n = sr // 2
    t = np.linspace(0.0, 0.5, n, endpoint=False, dtype=np.float32)

    # Original hot master peaking above 1.0 (e.g. AAC/MP3 decode inter-sample peak ~1.08)
    drums = np.stack([np.sin(2 * np.pi * 60 * t) * 0.75, np.sin(2 * np.pi * 60 * t) * 0.75], axis=1)
    bass = np.stack([np.sin(2 * np.pi * 110 * t) * 0.40, np.sin(2 * np.pi * 110 * t) * 0.40], axis=1)
    guitar = np.stack([np.sin(2 * np.pi * 440 * t) * 0.15, np.sin(2 * np.pi * 440 * t) * 0.15], axis=1)
    other = np.stack([np.sin(2 * np.pi * 660 * t) * 0.10, np.sin(2 * np.pi * 660 * t) * 0.10], axis=1)
    vocals = np.stack([np.sin(2 * np.pi * 880 * t) * 0.30, np.sin(2 * np.pi * 880 * t) * 0.30], axis=1)
    mix = drums + bass + guitar + other + vocals

    src_wav = tmp_path / "mix.wav"
    sf.write(str(src_wav), mix, sr, format="WAV", subtype="FLOAT")

    headroom_wav, eff_gain = _prepare_headroom_wav(src_wav, tmp_path / "headroom.wav", sample_rate=sr)
    hw_data, hw_sr = sf.read(str(headroom_wav), dtype="float32", always_2d=True)
    assert hw_sr == sr
    assert float(np.max(np.abs(hw_data))) <= 0.451

    # Simulate clean un-normalized separation outputs at the scaled headroom gain
    stage_dir = tmp_path / "stage"
    stage_dir.mkdir()
    p_drums = stage_dir / "d.wav"
    p_bass = stage_dir / "b.wav"
    p_guitar = stage_dir / "g.wav"
    p_other = stage_dir / "o.wav"
    p_vocals = stage_dir / "v.wav"
    for p, arr in (
        (p_drums, drums),
        (p_bass, bass),
        (p_guitar, guitar),
        (p_other, other),
        (p_vocals, vocals),
    ):
        sf.write(str(p), arr * eff_gain, sr, format="WAV", subtype="FLOAT")

    out_paths = get_cached_stem_paths(tmp_path / "cache", "test_track")
    _write_unified_flacs(
        stem_sources={
            "drums": [p_drums],
            "instrumental": [p_bass, p_other, p_guitar],
            "vocals": [p_vocals],
        },
        paths=out_paths,
        restore_gain=1.0 / eff_gain,
        target_sr=sr,
    )

    assert out_paths.all_exist()
    d_out, _ = sf.read(str(out_paths.drums), dtype="float32", always_2d=True)
    i_out, _ = sf.read(str(out_paths.instrumental), dtype="float32", always_2d=True)
    v_out, _ = sf.read(str(out_paths.vocals), dtype="float32", always_2d=True)

    # Exact unity gain & relative stem ratios preserved!
    assert np.allclose(d_out, drums, atol=1e-4)
    assert np.allclose(i_out, bass + other + guitar, atol=1e-4)
    assert np.allclose(v_out, vocals, atol=1e-4)
    # Sum reconstructs original mix cleanly!
    recon = d_out + i_out + v_out
    sdr = 10.0 * np.log10(np.mean(mix**2) / (np.mean((mix - recon) ** 2) + 1e-12))
    assert sdr > 80.0
