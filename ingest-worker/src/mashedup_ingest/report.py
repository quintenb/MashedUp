"""Interactive HTML audition report generator for MashedUp Phase 1 validation.

Generates a dark DJ-deck HTML page with 4 stem columns (Drums, Bass, Melody, Vocals)
x 8 energy-ordered loop slots, phrase structure timeline, Camelot/BPM badges, and
local `<audio>` loop players supporting both solo audition and multi-stem column stacking.
"""

from __future__ import annotations

import html
import json
from pathlib import Path

from mashedup_ingest.audio_io import export_loop_clip
from mashedup_ingest.models import AnalysisResult, LoopRecord, StemPaths
from mashedup_ingest.section_loops import format_section_display_labels

STEM_META: dict[str, dict[str, str]] = {
    "drums": {"title": "DRUMS", "accent": "#3b82f6", "surface": "rgba(59,130,246,0.14)"},
    "bass": {"title": "BASS", "accent": "#14b8a6", "surface": "rgba(20,184,166,0.14)"},
    "melody": {"title": "MELODY", "accent": "#f59e0b", "surface": "rgba(245,158,11,0.14)"},
    "vocals": {"title": "VOCALS", "accent": "#a855f7", "surface": "rgba(168,85,247,0.14)"},
}

SECTION_COLORS: dict[str, str] = {
    "intro": "#64748b",
    "verse": "#3b82f6",
    "chorus": "#a855f7",
    "hook": "#c026d3",
    "drop": "#ef4444",
    "break": "#14b8a6",
    "bridge": "#f59e0b",
    "outro": "#475569",
}


def generate_audition_report(
    result: AnalysisResult,
    report_root: Path,
    export_clips: bool = True,
    crossfade_ms: float = 6.0,
) -> Path:
    """Export loop audition WAV clips and write `report.html` for a track."""
    track_dir = report_root / result.track.id
    clips_dir = track_dir / "clips"
    track_dir.mkdir(parents=True, exist_ok=True)
    if export_clips:
        clips_dir.mkdir(parents=True, exist_ok=True)

    # Export audio clip for every loop
    for loop in result.loops:
        start_sec = loop.start_sec or result.beatgrid.beat_time(loop.start_beat)
        end_sec = loop.end_sec or result.beatgrid.beat_time(loop.end_beat)
        loop.start_sec = start_sec
        loop.end_sec = end_sec

        rel_name = f"clips/{loop.stem_type}_slot{loop.slot_order + 1}_{loop.bar_count}b.wav"
        loop.clip_rel_path = rel_name
        if export_clips:
            stem_path = _resolve_stem_path(result.stems, loop.stem_type)
            if stem_path.is_file():
                export_loop_clip(
                    stem_path=stem_path,
                    out_path=track_dir / rel_name,
                    start_sec=start_sec,
                    end_sec=end_sec,
                    pickup_ms=loop.pickup_ms,
                    crossfade_ms=crossfade_ms,
                )

    report_html = _render_html(result)
    report_path = track_dir / "report.html"
    report_path.write_text(report_html, encoding="utf-8")
    result.report_path = report_path
    return report_path


def _resolve_stem_path(stems: StemPaths, stem_type: str) -> Path:
    return stems.path_for(stem_type)


def _fmt_time(sec: float) -> str:
    s = max(0.0, sec)
    mins = int(s // 60)
    rem = s - mins * 60
    return f"{mins}:{rem:05.2f}"


def _render_html(result: AnalysisResult) -> str:
    track = result.track
    bg = result.beatgrid
    key = result.key
    grouped = result.loops_by_stem()

    title = html.escape(track.title or Path(track.file_path).stem)
    artist = html.escape(track.artist or "Unknown Artist")
    bpm_str = f"{bg.avg_bpm:.1f} BPM"
    var_badge = (
        '<span class="pill warn">Dynamic / Variable BPM</span>'
        if bg.is_variable_bpm
        else '<span class="pill ok">Steady BPM</span>'
    )
    key_str = html.escape(f"{key.camelot_key} · {key.musical_key}")
    dur_str = _fmt_time(track.duration_sec)

    # Build section timeline segments
    total_dur = max(track.duration_sec, bg.beat_times[-1] if bg.beat_times else 1.0, 1.0)
    section_display_labels = format_section_display_labels(bg.sections)
    timeline_parts: list[str] = []
    for sec, disp_label in zip(bg.sections, section_display_labels):
        s_t = sec.start_sec if sec.start_sec > 0 or sec.start_beat == 0 else bg.beat_time(sec.start_beat)
        e_t = sec.end_sec if sec.end_sec > s_t else bg.beat_time(sec.end_beat)
        width_pct = max(2.0, ((e_t - s_t) / total_dur) * 100.0)
        color = SECTION_COLORS.get(sec.label.lower(), "#64748b")
        label_esc = html.escape(disp_label.upper())
        tip = html.escape(
            f"{disp_label} ({_fmt_time(s_t)} - {_fmt_time(e_t)} · beats {sec.start_beat}-{sec.end_beat})"
        )
        timeline_parts.append(
            f'<div class="sec-seg" style="width:{width_pct:.2f}%;background:{color}" title="{tip}">'
            f"<span>{label_esc}</span></div>"
        )
    timeline_html = "".join(timeline_parts) if timeline_parts else '<div class="sec-seg" style="width:100%;background:#334155"><span>FULL TRACK</span></div>'

    # Build 4 stem columns
    columns_html: list[str] = []
    for stem_type in ("drums", "bass", "melody", "vocals"):
        meta = STEM_META[stem_type]
        loops = grouped.get(stem_type, [])
        cards_html: list[str] = []
        for slot in range(8):
            loop = next((lp for lp in loops if lp.slot_order == slot), None)
            if loop is None:
                cards_html.append(
                    f'<div class="pad empty"><div class="pad-slot">SLOT {slot + 1}</div>'
                    '<div class="empty-txt">No distinct loop</div></div>'
                )
            else:
                cards_html.append(_render_pad_card(loop, meta["accent"], meta["surface"]))

        columns_html.append(
            f"""
            <section class="stem-col" data-stem="{stem_type}" style="--accent:{meta['accent']};--surface:{meta['surface']}">
              <header class="col-header">
                <div class="col-title-row">
                  <span class="dot" style="background:{meta['accent']}"></span>
                  <h2>{meta['title']}</h2>
                  <span class="count">{len(loops)}/8</span>
                </div>
                <div class="col-controls">
                  <button class="mini-btn mute-btn" data-stem="{stem_type}" type="button">Mute</button>
                  <button class="mini-btn stop-col-btn" data-stem="{stem_type}" type="button">Stop</button>
                  <input class="vol-slider" type="range" min="0" max="1" step="0.02" value="0.9" data-stem="{stem_type}" aria-label="{meta['title']} volume" />
                </div>
              </header>
              <div class="pad-stack">
                {''.join(cards_html)}
              </div>
            </section>
            """
        )

    words_preview = ""
    if result.words:
        joined = " ".join(w.clean_text for w in result.words[:80])
        if len(result.words) > 80:
            joined += " ..."
        words_preview = f"""
        <details class="transcript-box">
          <summary>Vocal Transcript ({len(result.words)} word timestamps from mlx-whisper)</summary>
          <p>{html.escape(joined)}</p>
        </details>
        """

    meta_json = json.dumps(
        {
            "track_id": track.id,
            "avg_bpm": bg.avg_bpm,
            "camelot": key.camelot_key,
            "beats": bg.num_beats,
            "bars": bg.num_bars,
        }
    )

    return f"""<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>MashedUp Audition — {title}</title>
  <style>
    :root {{
      --bg: #0b0e14;
      --panel: #131822;
      --card: #1a2130;
      --border: #263044;
      --text: #e2e8f0;
      --muted: #94a3b8;
    }}
    * {{ box-sizing: border-box; }}
    body {{
      margin: 0;
      padding: 20px 24px 48px;
      background: var(--bg);
      color: var(--text);
      font-family: -apple-system, BlinkMacSystemFont, "SF Pro Text", "Inter", system-ui, sans-serif;
    }}
    .topbar {{
      display: flex;
      flex-wrap: wrap;
      align-items: center;
      justify-content: space-between;
      gap: 16px;
      padding: 16px 20px;
      background: var(--panel);
      border: 1px solid var(--border);
      border-radius: 12px;
      margin-bottom: 16px;
    }}
    .track-title {{ margin: 0; font-size: 20px; font-weight: 700; }}
    .track-sub {{ margin: 4px 0 0; font-size: 13px; color: var(--muted); }}
    .badges {{ display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }}
    .pill {{
      padding: 5px 10px;
      border-radius: 999px;
      font-size: 12px;
      font-weight: 600;
      background: #1e293b;
      border: 1px solid var(--border);
      color: var(--text);
    }}
    .pill.key {{ background: rgba(168,85,247,0.18); border-color: rgba(168,85,247,0.45); color: #e9d5ff; }}
    .pill.bpm {{ background: rgba(59,130,246,0.18); border-color: rgba(59,130,246,0.45); color: #bfdbfe; }}
    .pill.ok {{ background: rgba(16,185,129,0.15); border-color: rgba(16,185,129,0.4); color: #a7f3d0; }}
    .pill.warn {{ background: rgba(245,158,11,0.18); border-color: rgba(245,158,11,0.45); color: #fde68a; }}
    .transport {{
      display: flex;
      align-items: center;
      gap: 10px;
    }}
    .btn {{
      background: #2563eb;
      color: #fff;
      border: none;
      border-radius: 8px;
      padding: 8px 14px;
      font-size: 12px;
      font-weight: 600;
      cursor: pointer;
    }}
    .btn.secondary {{ background: #1e293b; border: 1px solid var(--border); color: var(--text); }}
    .btn:hover {{ filter: brightness(1.1); }}
    .timeline-wrap {{
      background: var(--panel);
      border: 1px solid var(--border);
      border-radius: 10px;
      padding: 12px 16px;
      margin-bottom: 18px;
    }}
    .timeline-head {{
      display: flex;
      justify-content: space-between;
      font-size: 11px;
      text-transform: uppercase;
      letter-spacing: 0.06em;
      color: var(--muted);
      margin-bottom: 8px;
    }}
    .timeline {{
      display: flex;
      width: 100%;
      height: 26px;
      border-radius: 6px;
      overflow: hidden;
      gap: 2px;
    }}
    .sec-seg {{
      display: flex;
      align-items: center;
      justify-content: center;
      font-size: 10px;
      font-weight: 700;
      color: #fff;
      overflow: hidden;
      white-space: nowrap;
      text-overflow: ellipsis;
      padding: 0 4px;
      opacity: 0.9;
    }}
    .deck-grid {{
      display: grid;
      grid-template-columns: repeat(4, minmax(230px, 1fr));
      gap: 14px;
    }}
    @media (max-width: 1100px) {{
      .deck-grid {{ grid-template-columns: repeat(2, minmax(220px, 1fr)); }}
    }}
    @media (max-width: 640px) {{
      .deck-grid {{ grid-template-columns: 1fr; }}
    }}
    .stem-col {{
      background: var(--panel);
      border: 1px solid var(--border);
      border-radius: 12px;
      padding: 12px;
      display: flex;
      flex-direction: column;
      gap: 10px;
    }}
    .col-header {{ display: flex; flex-direction: column; gap: 8px; padding-bottom: 8px; border-bottom: 1px solid var(--border); }}
    .col-title-row {{ display: flex; align-items: center; gap: 8px; }}
    .col-title-row h2 {{ margin: 0; font-size: 13px; letter-spacing: 0.08em; }}
    .dot {{ width: 10px; height: 10px; border-radius: 50%; }}
    .count {{ margin-left: auto; font-size: 11px; color: var(--muted); font-family: ui-monospace, monospace; }}
    .col-controls {{ display: flex; align-items: center; gap: 6px; }}
    .mini-btn {{
      background: #1e293b;
      color: var(--text);
      border: 1px solid var(--border);
      border-radius: 6px;
      padding: 3px 8px;
      font-size: 11px;
      cursor: pointer;
    }}
    .mini-btn.active {{ background: #ef4444; border-color: #ef4444; color: #fff; }}
    .vol-slider {{ flex: 1; accent-color: var(--accent); height: 4px; }}
    .pad-stack {{ display: flex; flex-direction: column; gap: 8px; }}
    .pad {{
      background: var(--card);
      border: 1px solid var(--border);
      border-left: 3px solid var(--accent);
      border-radius: 9px;
      padding: 10px 11px;
      transition: border-color 0.12s, background 0.12s, transform 0.08s;
    }}
    .pad.playing {{
      background: var(--surface);
      border-color: var(--accent);
      box-shadow: 0 0 0 1px var(--accent) inset;
    }}
    .pad.empty {{
      border-left-color: #334155;
      opacity: 0.45;
      text-align: center;
      padding: 14px 10px;
    }}
    .empty-txt {{ font-size: 11px; color: var(--muted); margin-top: 4px; }}
    .pad-top {{ display: flex; align-items: center; justify-content: space-between; gap: 6px; margin-bottom: 4px; }}
    .pad-slot {{ font-size: 10px; font-weight: 700; letter-spacing: 0.06em; color: var(--muted); }}
    .play-btn {{
      background: var(--accent);
      color: #0b0e14;
      border: none;
      border-radius: 6px;
      padding: 3px 9px;
      font-size: 11px;
      font-weight: 700;
      cursor: pointer;
    }}
    .pad-label {{ font-size: 13px; font-weight: 600; margin-bottom: 6px; line-height: 1.3; }}
    .pad-meta {{
      display: flex;
      flex-wrap: wrap;
      gap: 6px;
      font-size: 11px;
      color: var(--muted);
      font-family: ui-monospace, SFMono-Regular, monospace;
      margin-bottom: 7px;
    }}
    .pickup-badge {{
      color: #e9d5ff;
      background: rgba(168,85,247,0.22);
      padding: 1px 5px;
      border-radius: 4px;
    }}
    .meters {{ display: grid; grid-template-columns: 1fr 1fr; gap: 8px; margin-bottom: 6px; }}
    .meter-label {{ display: flex; justify-content: space-between; font-size: 10px; color: var(--muted); margin-bottom: 2px; }}
    .bar-bg {{ height: 5px; background: #0f172a; border-radius: 3px; overflow: hidden; }}
    .bar-fill {{ height: 100%; background: var(--accent); border-radius: 3px; }}
    .bar-fill.seam {{ background: #22c55e; }}
    .lyrics-quote {{
      font-size: 11px;
      color: #d8b4fe;
      background: rgba(168,85,247,0.10);
      border-radius: 6px;
      padding: 5px 7px;
      margin-bottom: 6px;
      line-height: 1.35;
    }}
    audio.native-audio {{
      width: 100%;
      height: 28px;
      margin-top: 2px;
    }}
    .transcript-box {{
      margin-top: 18px;
      background: var(--panel);
      border: 1px solid var(--border);
      border-radius: 10px;
      padding: 12px 16px;
      font-size: 13px;
      color: var(--muted);
    }}
    .transcript-box summary {{ cursor: pointer; color: var(--text); font-weight: 600; }}
  </style>
</head>
<body>
  <header class="topbar">
    <div>
      <h1 class="track-title">{title}</h1>
      <p class="track-sub">{artist} · {dur_str} · {bg.num_beats} beats / {bg.num_bars} bars · backends: {html.escape(bg.tracker_backend)} + {html.escape(bg.structure_backend)} + {html.escape(key.backend)}</p>
    </div>
    <div class="badges">
      <span class="pill bpm">{bpm_str}</span>
      <span class="pill key">{key_str}</span>
      {var_badge}
    </div>
    <div class="transport">
      <button id="stopAllBtn" class="btn secondary" type="button">Stop All Stems</button>
      <button id="playPeakSceneBtn" class="btn" type="button">Audition Peak Scene</button>
    </div>
  </header>

  <section class="timeline-wrap">
    <div class="timeline-head">
      <span>Detected Song Structure (Phrases)</span>
      <span>0:00 — {dur_str}</span>
    </div>
    <div class="timeline">
      {timeline_html}
    </div>
  </section>

  <main class="deck-grid">
    {''.join(columns_html)}
  </main>

  {words_preview}

  <script>
    window.MASHEDUP_META = {meta_json};
    const activeByStem = {{}};
    const mutedStems = {{ drums: false, bass: false, melody: false, vocals: false }};
    const volByStem = {{ drums: 0.9, bass: 0.9, melody: 0.9, vocals: 0.9 }};

    function stopStem(stem) {{
      const cur = activeByStem[stem];
      if (!cur) return;
      cur.audio.pause();
      cur.audio.currentTime = 0;
      cur.pad.classList.remove('playing');
      cur.btn.textContent = 'Loop';
      delete activeByStem[stem];
    }}

    function togglePad(pad) {{
      const stem = pad.dataset.stem;
      const audio = pad.querySelector('audio');
      const btn = pad.querySelector('.play-btn');
      if (!audio) return;

      if (activeByStem[stem] && activeByStem[stem].pad === pad) {{
        stopStem(stem);
        return;
      }}
      stopStem(stem);
      audio.loop = true;
      audio.volume = mutedStems[stem] ? 0 : volByStem[stem];
      audio.currentTime = 0;
      audio.play().catch(() => {{}});
      pad.classList.add('playing');
      btn.textContent = 'Stop';
      activeByStem[stem] = {{ pad, audio, btn }};
    }}

    document.querySelectorAll('.pad .play-btn').forEach(btn => {{
      btn.addEventListener('click', () => togglePad(btn.closest('.pad')));
    }});

    document.querySelectorAll('.mute-btn').forEach(btn => {{
      btn.addEventListener('click', () => {{
        const stem = btn.dataset.stem;
        mutedStems[stem] = !mutedStems[stem];
        btn.classList.toggle('active', mutedStems[stem]);
        if (activeByStem[stem]) {{
          activeByStem[stem].audio.volume = mutedStems[stem] ? 0 : volByStem[stem];
        }}
      }});
    }});

    document.querySelectorAll('.stop-col-btn').forEach(btn => {{
      btn.addEventListener('click', () => stopStem(btn.dataset.stem));
    }});

    document.querySelectorAll('.vol-slider').forEach(slider => {{
      slider.addEventListener('input', () => {{
        const stem = slider.dataset.stem;
        volByStem[stem] = parseFloat(slider.value);
        if (activeByStem[stem] && !mutedStems[stem]) {{
          activeByStem[stem].audio.volume = volByStem[stem];
        }}
      }});
    }});

    document.getElementById('stopAllBtn').addEventListener('click', () => {{
      Object.keys(activeByStem).forEach(stopStem);
    }});

    document.getElementById('playPeakSceneBtn').addEventListener('click', () => {{
      Object.keys(activeByStem).forEach(stopStem);
      ['drums', 'bass', 'melody', 'vocals'].forEach(stem => {{
        const pads = document.querySelectorAll(`.pad[data-stem="${{stem}}"]`);
        if (pads.length > 0) {{
          togglePad(pads[pads.length - 1]);
        }}
      }});
    }});
  </script>
</body>
</html>
"""


def _render_pad_card(loop: LoopRecord, accent: str, surface: str) -> str:
    label_esc = html.escape(loop.label)
    sec_tag = html.escape(loop.section_label or "")
    energy_pct = int(round(loop.energy_score * 100))
    seam_pct = int(round(loop.seam_score * 100))
    pickup_html = (
        f'<span class="pickup-badge">+{int(round(loop.pickup_ms))}ms pickup</span>'
        if loop.pickup_ms > 0.5
        else ""
    )
    lyrics_html = (
        f'<div class="lyrics-quote">“{html.escape(loop.lyrics_text)}”</div>'
        if loop.lyrics_text
        else ""
    )
    audio_html = (
        f'<audio class="native-audio" controls loop preload="none" src="{html.escape(loop.clip_rel_path)}"></audio>'
        if loop.clip_rel_path
        else ""
    )
    return f"""
    <article class="pad" data-stem="{loop.stem_type}" data-slot="{loop.slot_order}" style="--accent:{accent};--surface:{surface}">
      <div class="pad-top">
        <span class="pad-slot">SLOT {loop.slot_order + 1} · {sec_tag.upper()}</span>
        <button class="play-btn" type="button">Loop</button>
      </div>
      <div class="pad-label">{label_esc}</div>
      <div class="pad-meta">
        <span>{loop.bar_count} bars</span>
        <span>b{loop.start_beat}–b{loop.end_beat}</span>
        <span>{_fmt_time(loop.start_sec)}–{_fmt_time(loop.end_sec)}</span>
        {pickup_html}
      </div>
      <div class="meters">
        <div>
          <div class="meter-label"><span>Energy</span><span>{energy_pct}%</span></div>
          <div class="bar-bg"><div class="bar-fill" style="width:{energy_pct}%"></div></div>
        </div>
        <div>
          <div class="meter-label"><span>Seam</span><span>{seam_pct}%</span></div>
          <div class="bar-bg"><div class="bar-fill seam" style="width:{seam_pct}%"></div></div>
        </div>
      </div>
      {lyrics_html}
      {audio_html}
    </article>
    """
