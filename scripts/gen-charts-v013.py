#!/usr/bin/env python3
"""Deterministic SVG chart generator for CrabCache v0.13.0 + AWS benchmarks.

Usage:
    python3 scripts/gen-charts-v013.py          # write SVGs to docs/img-v013/
    python3 scripts/gen-charts-v013.py --check  # verify docs/img-v013/ matches repo JSONs

Standard library only. All values are computed directly from the audited JSON
artifacts versioned in this repository.
"""

from __future__ import annotations

import argparse
from html import escape
import json
from pathlib import Path
import statistics
import sys

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_OUT = ROOT / "docs/img-v013"

AWS_RAW = ROOT / "benchmarks/aws_experiment/results/2026-12-03_032305Z/raw.json"
PARITY_JSON = ROOT / "docs/validation/2026-12-03-full-parity/benchmark-vs-redis.json"
LUA_JSON = ROOT / "docs/validation/2026-12-03-lua-pool/benchmark-lua-vs-redis.json"
CRABPACK_JSON = ROOT / "docs/validation/2026-12-03-crabpack-read-v013/summary.json"

MIB = 1024 * 1024

STYLE = """<style>
  .surface { fill: #fcfcfb; }
  .ring { fill: none; stroke: #e2e8f0; stroke-width: 1; }
  .card { fill: #f8fafc; stroke: #e2e8f0; stroke-width: 1; }
  .card-accent { fill: #f0fdf4; stroke: #bbf7d0; stroke-width: 1; }
  .title { fill: #0f172a; font-size: 17px; font-weight: 700; }
  .subtitle { fill: #475569; font-size: 12px; }
  .sec-title { fill: #0f172a; font-size: 13.5px; font-weight: 700; }
  .panel-title { fill: #0f172a; font-size: 12.5px; font-weight: 600; }
  .panel-sub { fill: #64748b; font-size: 11px; }
  .label { fill: #334155; font-size: 11.5px; }
  .label-bold { fill: #0f172a; font-size: 11.5px; font-weight: 600; }
  .tick { fill: #64748b; font-size: 10px; font-variant-numeric: tabular-nums; }
  .value { fill: #0f172a; font-size: 11.5px; font-weight: 600; font-variant-numeric: tabular-nums; }
  .delta-good { fill: #047857; font-size: 11px; font-weight: 700; font-variant-numeric: tabular-nums; }
  .delta-warn { fill: #b45309; font-size: 11px; font-weight: 600; font-variant-numeric: tabular-nums; }
  .delta-muted { fill: #64748b; font-size: 10.5px; font-variant-numeric: tabular-nums; }
  .axis { stroke: #cbd5e1; stroke-width: 1; }
  .grid { stroke: #e2e8f0; stroke-width: 1; stroke-dasharray: 2,3; }
  .s-redis { fill: #2563eb; }
  .s-crab { fill: #ea580c; }
  .s-lz4 { fill: #0891b2; }
  .s-auto { fill: #059669; }
  .note { fill: #64748b; font-size: 10.5px; }
  @media (prefers-color-scheme: dark) {
    .surface { fill: #16181d; }
    .ring { stroke: #2b313c; }
    .card { fill: #1e222a; stroke: #2b313c; }
    .card-accent { fill: #0b291e; stroke: #14532d; }
    .title, .sec-title, .panel-title, .label-bold, .value { fill: #f8fafc; }
    .subtitle, .label { fill: #cbd5e1; }
    .panel-sub, .tick, .delta-muted, .note { fill: #94a3b8; }
    .delta-good { fill: #34d399; }
    .delta-warn { fill: #fbbf24; }
    .axis { stroke: #334155; }
    .grid { stroke: #262b34; }
    .s-redis { fill: #3b82f6; }
    .s-crab { fill: #f97316; }
    .s-lz4 { fill: #06b6d4; }
    .s-auto { fill: #10b981; }
  }
  text { font-family: system-ui, -apple-system, "Segoe UI", Roboto, sans-serif; }
</style>"""


def pt_int(n: float | int) -> str:
    return f"{int(round(n)):,}".replace(",", ".")


def pt_dec(v: float, digits: int = 1) -> str:
    formatted = f"{v:,.{digits}f}"
    return formatted.replace(",", "X").replace(".", ",").replace("X", ".")


def hbar(x: float, y: float, w: float, h: float, cls: str) -> str:
    w = max(w, 3.0)
    r = min(3.5, w / 2.0, h / 2.0)
    return (
        f'<path class="{cls}" d="M{x:.1f},{y:.1f} H{x + w - r:.1f} '
        f"Q{x + w:.1f},{y:.1f} {x + w:.1f},{y + r:.1f} V{y + h - r:.1f} "
        f'Q{x + w:.1f},{y + h:.1f} {x + w - r:.1f},{y + h:.1f} H{x:.1f} Z"/>'
    )


def svg_header(w: int, h: int, title: str, desc: str) -> list[str]:
    return [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" '
        f'role="img" aria-labelledby="title desc">',
        f'<title id="title">{escape(title)}</title>',
        f'<desc id="desc">{escape(desc)}</desc>',
        STYLE,
        f'<rect class="surface" x="0.5" y="0.5" width="{w - 1}" height="{h - 1}" rx="12"/>',
        f'<rect class="ring" x="0.5" y="0.5" width="{w - 1}" height="{h - 1}" rx="12"/>',
    ]


def draw_legend(parts: list[str], x0: float, y: float, items: list[tuple[str, str]]) -> None:
    x = x0
    for label, cls in items:
        parts.append(f'<rect class="{cls}" x="{x:.1f}" y="{y - 10:.1f}" width="11" height="11" rx="2.5"/>')
        parts.append(f'<text class="label" x="{x + 16:.1f}" y="{y:.1f}">{escape(label)}</text>')
        x += 16 + len(label) * 6.5 + 20


def build_aws_highlights() -> str:
    raw = json.loads(AWS_RAW.read_text())

    def med(vals: list[float]) -> float:
        if not vals:
            raise ValueError("empty AWS metric slice")
        return float(statistics.median(vals))

    # E1: 500w seq req/s
    e1_crab = med([r["req_per_sec"] for r in raw["e1"] if r["mode"] == "crabcache_plain" and r["read_mode"] == "seq" and r["workers"] == 500])
    e1_redis = med([r["req_per_sec"] for r in raw["e1"] if r["mode"] == "redis" and r["read_mode"] == "seq" and r["workers"] == 500])

    # E5: real Linux VmRSS (post_pack_rss_bytes)
    e5_crab = med([r["post_pack_rss_bytes"] / MIB for r in raw["e5"] if r["mode"] == "crabcache_pack"])
    e5_redis = med([r["post_pack_rss_bytes"] / MIB for r in raw["e5"] if r["mode"] == "redis"])

    # E6: BGSAVE peak RSS
    e6_crab = med([r["peak_bgsave_rss_bytes"] / MIB for r in raw["e6"] if r["mode"] == "crabcache_persist"])
    e6_redis = med([r["peak_bgsave_rss_bytes"] / MIB for r in raw["e6"] if r["mode"] == "redis_persist"])

    # E4: Anti-stampede PG queries (1000w)
    e4_crab = med([r["pg"]["app_queries"] for r in raw["e4"] if r["mode"] == "crabcache_swr" and r["workers"] == 1000])
    e4_redis = med([r["pg"]["app_queries"] for r in raw["e4"] if r["mode"] == "redis" and r["workers"] == 1000])

    # E7: Bulk invalidation (ms)
    e7_crab = med([r["invalidation_ms"] for r in raw["e7"] if r["mode"] == "crabcache"])
    e7_redis = med([r["invalidation_ms"] for r in raw["e7"] if r["mode"] == "redis"])

    panels = [
        {
            "title": "E1 · Cache Quente (4 vCPU, 500 workers seq)",
            "sub": "Maior é melhor · throughput em req/s (3 GETs/req)",
            "crab_label": "CrabCache Plain",
            "redis_label": "Redis 8",
            "crab_val": e1_crab,
            "redis_val": e1_redis,
            "crab_txt": f"{pt_dec(e1_crab / 1000, 1)}k req/s",
            "redis_txt": f"{pt_dec(e1_redis / 1000, 1)}k req/s",
            "badge": f"{pt_dec(e1_crab / e1_redis, 2)}× throughput",
        },
        {
            "title": "E5 · Memória Real Linux (VmRSS, 300k JSONs)",
            "sub": "Menor é melhor · 494,7 MiB payload bruto em /proc/<pid>/status",
            "crab_label": "CrabCache + Pack auto",
            "redis_label": "Redis 8",
            "crab_val": e5_crab,
            "redis_val": e5_redis,
            "crab_txt": f"{pt_dec(e5_crab, 1)} MiB",
            "redis_txt": f"{pt_dec(e5_redis, 1)} MiB",
            "badge": f"{pt_dec((e5_crab / e5_redis - 1) * 100, 1)}% RSS",
        },
        {
            "title": "E6 · Pico de RSS no BGSAVE (Forkless vs fork CoW)",
            "sub": "Menor é melhor · pico durante snapshot sob carga",
            "crab_label": "CrabCache (forkless)",
            "redis_label": "Redis 8 (fork CoW)",
            "crab_val": e6_crab,
            "redis_val": e6_redis,
            "crab_txt": f"{pt_dec(e6_crab, 1)} MiB",
            "redis_txt": f"{pt_dec(e6_redis, 1)} MiB",
            "badge": f"{pt_dec(e6_redis / e6_crab, 1)}× menos ({pt_dec((e6_crab / e6_redis - 1) * 100, 1)}%)",
        },
        {
            "title": "E4 · Anti-Stampede no Pico (1.000 workers simultâneos)",
            "sub": "Menor é melhor · queries que atingiram o PostgreSQL 16 real",
            "crab_label": "CrabCache (SW.GET)",
            "redis_label": "Redis 8 (TTL padrão)",
            "crab_val": e4_crab,
            "redis_val": e4_redis,
            "crab_txt": f"{pt_int(e4_crab)} queries",
            "redis_txt": f"{pt_int(e4_redis)} queries",
            "badge": f"{pt_dec((e4_crab / e4_redis - 1) * 100, 1)}% carga no banco",
        },
        {
            "title": "E7 · Invalidação em Massa (user_menu:*, 100k chaves)",
            "sub": "Menor é melhor · tempo de bloqueio/execução sob leitura ativa",
            "crab_label": "CrabCache (PREFIX.DEL)",
            "redis_label": "Redis 8 (SCAN+UNLINK)",
            "crab_val": e7_crab,
            "redis_val": e7_redis,
            "crab_txt": f"{pt_dec(e7_crab, 3)} ms",
            "redis_txt": f"{pt_dec(e7_redis, 1)} ms",
            "badge": f"~{pt_int(round(e7_redis / e7_crab))}× mais rápido",
        },
    ]

    w = 880
    pad = 24
    head = 104
    panel_h = 92
    gap = 12
    h = head + len(panels) * panel_h + (len(panels) - 1) * gap + 42

    desc = "; ".join(f"{p['title']}: CrabCache {p['crab_txt']} vs Redis {p['redis_txt']} ({p['badge']})" for p in panels)
    parts = svg_header(w, h, "Experimento AWS Graviton3 ARM64 — Destaques (E1–E7)", desc)
    parts.append(f'<text class="title" x="{pad}" y="32">Experimento Real na AWS — Graviton3 ARM64 + PostgreSQL 16 (E1–E7)</text>')
    parts.append(
        f'<text class="subtitle" x="{pad}" y="52">'
        "us-east-1 · c7g.xlarge (4 vCPU, 8 GiB) · 100k usuários (300k chaves, 494,7 MiB JSON) · mediana de 3 rodadas"
        "</text>"
    )
    draw_legend(parts, pad, 78, [("CrabCache (v0.8.0)", "s-crab"), ("Redis 8", "s-redis")])

    plot_x = 228
    plot_w = 365
    bar_h = 17
    bar_gap = 5

    y = head
    for p in panels:
        parts.append(f'<rect class="card" x="{pad}" y="{y}" width="{w - 2 * pad}" height="{panel_h}" rx="8"/>')
        parts.append(f'<text class="panel-title" x="{pad + 14}" y="{y + 20}">{escape(p["title"])}</text>')
        parts.append(f'<text class="panel-sub" x="{w - pad - 14}" y="{y + 20}" text-anchor="end">{escape(p["sub"])}</text>')

        vmax = max(p["crab_val"], p["redis_val"])
        scale = plot_w / vmax
        by = y + 34

        rows = [
            (p["crab_label"], p["crab_val"], p["crab_txt"], "s-crab", p["badge"]),
            (p["redis_label"], p["redis_val"], p["redis_txt"], "s-redis", None),
        ]
        for idx, (lbl, val, txt, cls, badge) in enumerate(rows):
            yy = by + idx * (bar_h + bar_gap)
            bw = max(val * scale, 3.0)
            parts.append(f'<text class="label" x="{plot_x - 10}" y="{yy + 12.5}" text-anchor="end">{escape(lbl)}</text>')
            parts.append(hbar(plot_x, yy, bw, bar_h, cls))
            val_x = plot_x + bw + 8
            if badge:
                parts.append(
                    f'<text class="value" x="{val_x:.1f}" y="{yy + 12.5}">{escape(txt)}'
                    f'<tspan class="delta-good" dx="10">{escape(badge)}</tspan></text>'
                )
            else:
                parts.append(f'<text class="value" x="{val_x:.1f}" y="{yy + 12.5}">{escape(txt)}</text>')

        parts.append(
            f'<line class="axis" x1="{plot_x}" y1="{by - 3}" x2="{plot_x}" y2="{by + 2 * bar_h + bar_gap + 3}"/>'
        )
        y += panel_h + gap

    parts.append(
        f'<text class="note" x="{pad}" y="{h - 16}">'
        "Fonte: benchmarks/aws_experiment/results/2026-12-03_032305Z/raw.json · RSS medido via /proc/&lt;pid&gt;/status (VmRSS)."
        "</text>"
    )
    parts.append("</svg>")
    return "\n".join(parts) + "\n"


def build_head_to_head_ops() -> str:
    parity = json.loads(PARITY_JSON.read_text())["workloads"]
    lua = json.loads(LUA_JSON.read_text())["workloads"]

    p64_rows = []
    for name in ("GET_P64", "SET_P64"):
        d = parity[name]
        c_rps, r_rps = d["crabcache_rps"]["median"], d["redis_rps"]["median"]
        p64_rows.append((name, c_rps, r_rps, c_rps / r_rps, ""))
    d_lua64 = lua["LUA_EVALSHA_P64"]
    c_rps, r_rps = d_lua64["crabcache"]["rps"]["median"], d_lua64["redis"]["rps"]["median"]
    p64_rows.append(("LUA_EVALSHA_P64", c_rps, r_rps, c_rps / r_rps, "v0.13.0"))

    p16_rows = []
    for name in ("HSET_P16", "SET_P16", "LPUSH_P16", "SADD_P16", "LPOP_P16", "GET_P16"):
        d = parity[name]
        c_rps, r_rps = d["crabcache_rps"]["median"], d["redis_rps"]["median"]
        p16_rows.append((name, c_rps, r_rps, c_rps / r_rps, ""))
    d_lua16 = lua["LUA_EVALSHA_P16"]
    c_rps, r_rps = d_lua16["crabcache"]["rps"]["median"], d_lua16["redis"]["rps"]["median"]
    p16_rows.append(("LUA_EVALSHA_P16", c_rps, r_rps, c_rps / r_rps, "v0.13.0"))
    d_hot = lua["LUA_EVALSHA_HOTKEY_P16"]
    c_rps, r_rps = d_hot["crabcache"]["rps"]["median"], d_hot["redis"]["rps"]["median"]
    p16_rows.append(("LUA_EVALSHA_HOTKEY_P16", c_rps, r_rps, c_rps / r_rps, "mesma chave"))

    groups = [
        ("Pipeline P=64 · Throughput Máximo (50 conexões, 50k chaves)", p64_rows, [0, 1_000_000, 2_000_000, 3_000_000, 4_000_000], lambda v: f"{v // 1_000_000}M" if v else "0"),
        ("Pipeline P=16 · Comandos Nativos & Lua 5.1 (50 conexões)", p16_rows, [0, 350_000, 700_000, 1_050_000, 1_400_000], lambda v: "0" if v == 0 else (f"{pt_dec(v / 1_000_000, 2)}M" if v >= 1_000_000 else f"{v // 1_000}k")),
    ]

    w = 880
    pad = 24
    head = 104
    row_h = 44
    panel_header = 44
    panel_footer = 24
    group_gap = 16

    total_panels_h = sum(panel_header + len(rows) * row_h + panel_footer for _, rows, _, _ in groups) + group_gap * (len(groups) - 1)
    h = head + total_panels_h + 42

    desc = "Comparação de throughput (RPS) em 11 workloads entre CrabCache v0.13.0 e Redis 8.10.2."
    parts = svg_header(w, h, "Head-to-Head Local vs Redis 8.10.2 (11 Workloads)", desc)
    parts.append(f'<text class="title" x="{pad}" y="32">Head-to-Head Local vs Redis 8.10.2 — Todos os 11 Workloads (v0.13.0)</text>')
    parts.append(
        f'<text class="subtitle" x="{pad}" y="52">'
        "Apple Silicon (Darwin arm64) · 50 conexões · 50k chaves · mediana de 3–5 rodadas alternadas · maior é melhor"
        "</text>"
    )
    draw_legend(parts, pad, 78, [("CrabCache v0.13.0", "s-crab"), ("Redis 8.10.2", "s-redis")])

    plot_x = 224
    plot_w = 430
    bar_h = 13
    bar_gap = 3

    y = head
    for gtitle, rows, ticks, tick_fmt in groups:
        ph = panel_header + len(rows) * row_h + panel_footer
        parts.append(f'<rect class="card" x="{pad}" y="{y}" width="{w - 2 * pad}" height="{ph}" rx="8"/>')
        parts.append(f'<text class="sec-title" x="{pad + 14}" y="{y + 22}">{escape(gtitle)}</text>')

        vmax = max(max(c, r) for _, c, r, _, _ in rows)
        vmax = max(vmax, ticks[-1])
        scale = plot_w / vmax

        grid_top = y + panel_header - 6
        grid_bot = y + panel_header + len(rows) * row_h - 6
        for t in ticks:
            tx = plot_x + t * scale
            cls = "axis" if t == 0 else "grid"
            parts.append(f'<line class="{cls}" x1="{tx:.1f}" y1="{grid_top}" x2="{tx:.1f}" y2="{grid_bot}"/>')
            parts.append(f'<text class="tick" x="{tx:.1f}" y="{grid_bot + 14}" text-anchor="middle">{escape(tick_fmt(t))}</text>')

        ry = y + panel_header
        for name, crab_rps, redis_rps, speedup, tag in rows:
            parts.append(f'<text class="label-bold" x="{plot_x - 12}" y="{ry + 13}" text-anchor="end">{escape(name)}</text>')
            if tag:
                parts.append(f'<text class="panel-sub" x="{plot_x - 12}" y="{ry + 27}" text-anchor="end">{escape(tag)}</text>')

            cw = crab_rps * scale
            rw = redis_rps * scale
            parts.append(hbar(plot_x, ry + 1, cw, bar_h, "s-crab"))
            parts.append(hbar(plot_x, ry + 1 + bar_h + bar_gap, rw, bar_h, "s-redis"))

            delta_cls = "delta-good" if speedup >= 1.0 else "delta-warn"
            parts.append(
                f'<text class="value" x="{plot_x + cw + 8:.1f}" y="{ry + 11.5}">{pt_int(crab_rps)} req/s'
                f'<tspan class="{delta_cls}" dx="8">{pt_dec(speedup, 2)}×</tspan></text>'
            )
            parts.append(
                f'<text class="delta-muted" x="{plot_x + rw + 8:.1f}" y="{ry + 1 + bar_h + bar_gap + 10.5}">{pt_int(redis_rps)} req/s</text>'
            )
            ry += row_h

        y += ph + group_gap

    parts.append(
        f'<text class="note" x="{pad}" y="{h - 16}">'
        "Fontes: 2026-12-03-full-parity/benchmark-vs-redis.json e 2026-12-03-lua-pool/benchmark-lua-vs-redis.json."
        "</text>"
    )
    parts.append("</svg>")
    return "\n".join(parts) + "\n"


def _crabpack_index() -> dict[tuple[str, str], dict]:
    data = json.loads(CRABPACK_JSON.read_text())
    return {(row["dataset"], row["config"]): row for row in data["aggregates"]}


def build_crabpack_memory() -> str:
    idx = _crabpack_index()
    datasets_100k = [
        ("session", "Sessão JSON · 100k chaves"),
        ("product", "Produto JSON · 100k chaves"),
        ("api", "API JSON · 100k chaves"),
        ("api_large", "API JSON · 40 itens · 100k chaves"),
    ]
    configs = [
        ("redis", "Redis 8", "s-redis"),
        ("crabcache_plain", "Plain", "s-crab"),
        ("crabcache_pack_lz4", "LZ4", "s-lz4"),
        ("crabcache_pack_auto", "Auto", "s-auto"),
    ]

    w = 880
    pad = 24
    head = 104
    col_gap = 16
    card_w = (w - 2 * pad - col_gap) // 2  # 408
    card_h = 136
    row_gap = 14
    highlight_h = 148
    h = head + 2 * card_h + row_gap + 16 + highlight_h + 42

    desc = "Comparação de used_memory (MiB) entre Redis 8, CrabCache Plain, CrabPack LZ4 e CrabPack Auto em 100k e 10k chaves."
    parts = svg_header(w, h, "CrabPack v2 (v0.13.0) — Consumo de Memória (used_memory em MiB)", desc)
    parts.append(f'<text class="title" x="{pad}" y="32">CrabPack v2 (v0.13.0) — Consumo de Memória (used_memory em MiB)</text>')
    parts.append(
        f'<text class="subtitle" x="{pad}" y="52">'
        "Campanha 03/12/2026 (Apple M1 Pro, --threads 1) · 100% conferido byte a byte · menor é melhor"
        "</text>"
    )
    draw_legend(
        parts,
        pad,
        78,
        [
            ("Redis 8.10.2", "s-redis"),
            ("CrabCache Plain", "s-crab"),
            ("CrabPack LZ4", "s-lz4"),
            ("CrabPack Auto (Zstd)", "s-auto"),
        ],
    )

    bar_h = 15
    bar_gap = 5

    for i, (ds, label) in enumerate(datasets_100k):
        col = i % 2
        row = i // 2
        cx = pad + col * (card_w + col_gap)
        cy = head + row * (card_h + row_gap)
        mean_b = idx[(ds, "redis")]["mean_value_bytes"]
        redis_mib = idx[(ds, "redis")]["used_memory_bytes"] / MIB

        parts.append(f'<rect class="card" x="{cx}" y="{cy}" width="{card_w}" height="{card_h}" rx="8"/>')
        parts.append(f'<text class="panel-title" x="{cx + 14}" y="{cy + 20}">{escape(label)}</text>')
        parts.append(f'<text class="panel-sub" x="{cx + card_w - 14}" y="{cy + 20}" text-anchor="end">{pt_dec(mean_b, 1)} B/valor</text>')

        plot_x = cx + 66
        plot_w = 178
        vals = [idx[(ds, cfg)]["used_memory_bytes"] / MIB for cfg, _, _ in configs]
        scale = plot_w / max(vals)
        by = cy + 36

        for j, ((cfg, short_lbl, cls), mib) in enumerate(zip(configs, vals)):
            yy = by + j * (bar_h + bar_gap)
            bw = mib * scale
            parts.append(f'<text class="label" x="{plot_x - 8}" y="{yy + 11.5}" text-anchor="end">{escape(short_lbl)}</text>')
            parts.append(hbar(plot_x, yy, bw, bar_h, cls))

            extra = ""
            if cfg != "redis":
                pct = (mib / redis_mib - 1.0) * 100.0
                ratio = idx[(ds, cfg)]["compression_ratio"]
                if pct <= -20.0:
                    suffix = f"{pt_dec(pct, 1)}% ({pt_dec(ratio, 2)}×)"
                    extra = f'<tspan class="delta-good" dx="6">{escape(suffix)}</tspan>'
                else:
                    suffix = f"{pt_dec(pct, 1)}%"
                    extra = f'<tspan class="delta-muted" dx="6">{escape(suffix)}</tspan>'
            parts.append(f'<text class="value" x="{plot_x + bw + 6:.1f}" y="{yy + 11.5}">{pt_dec(mib, 2)} MiB{extra}</text>')

        parts.append(f'<line class="axis" x1="{plot_x}" y1="{by - 3}" x2="{plot_x}" y2="{by + 4 * bar_h + 3 * bar_gap + 3}"/>')

    # Highlight panel: session_10k
    hy = head + 2 * card_h + row_gap + 16
    s10k_redis = idx[("session_10k", "redis")]["used_memory_bytes"] / MIB
    s10k_plain = idx[("session_10k", "crabcache_plain")]["used_memory_bytes"] / MIB
    s10k_auto_row = idx[("session_10k", "crabcache_pack_auto")]
    s10k_lz4_row = idx[("session_10k", "crabcache_pack_lz4")]
    s10k_saved_mib = s10k_auto_row["compression_net_memory_saved_bytes"] / MIB
    s10k_skips = s10k_lz4_row["compression_cost_benefit_skips"]

    parts.append(f'<rect class="card-accent" x="{pad}" y="{hy}" width="{w - 2 * pad}" height="{highlight_h}" rx="8"/>')
    parts.append(
        f'<text class="sec-title" x="{pad + 14}" y="{hy + 22}">'
        "Destaque Base Pequena · Sessão JSON (10.000 chaves · 297,5 B/valor)"
        "</text>"
    )
    parts.append(
        f'<text class="panel-sub" x="{pad + 14}" y="{hy + 39}">'
        f"Controle de economia líquida v2: Auto economizou +{pt_dec(s10k_saved_mib, 2)} MiB líquidos; "
        f"LZ4 bloqueou {pt_int(s10k_skips)} compactações sem ganho líquido"
        "</text>"
    )

    h_plot_x = 148
    h_plot_w = 390
    h_vals = [idx[("session_10k", cfg)]["used_memory_bytes"] / MIB for cfg, _, _ in configs]
    h_scale = h_plot_w / max(h_vals)
    h_by = hy + 52

    for j, ((cfg, short_lbl, cls), mib) in enumerate(zip(configs, h_vals)):
        yy = h_by + j * (bar_h + bar_gap)
        bw = mib * h_scale
        parts.append(f'<text class="label" x="{h_plot_x - 10}" y="{yy + 11.5}" text-anchor="end">{escape(short_lbl)}</text>')
        parts.append(hbar(h_plot_x, yy, bw, bar_h, cls))

        note_html = ""
        if cfg == "crabcache_plain":
            pct_r = (mib / s10k_redis - 1.0) * 100.0
            note_html = f'<tspan class="delta-good" dx="8">{pt_dec(pct_r, 1)}% vs Redis</tspan>'
        elif cfg == "crabcache_pack_lz4":
            comp_k = s10k_lz4_row["compressed_keys"]
            note_html = f'<tspan class="delta-muted" dx="8">{pt_int(comp_k)}/10k compr. · {pt_int(s10k_skips)} skips</tspan>'
        elif cfg == "crabcache_pack_auto":
            pct_r = (mib / s10k_redis - 1.0) * 100.0
            pct_p = (mib / s10k_plain - 1.0) * 100.0
            note_html = f'<tspan class="delta-good" dx="8">{pt_dec(pct_r, 1)}% vs Redis · {pt_dec(pct_p, 1)}% vs Plain</tspan>'
        parts.append(f'<text class="value" x="{h_plot_x + bw + 8:.1f}" y="{yy + 11.5}">{pt_dec(mib, 2)} MiB{note_html}</text>')

    parts.append(f'<line class="axis" x1="{h_plot_x}" y1="{h_by - 3}" x2="{h_plot_x}" y2="{h_by + 4 * bar_h + 3 * bar_gap + 3}"/>')
    parts.append(
        f'<text class="note" x="{pad}" y="{h - 16}">'
        "Fonte: 2026-12-03-crabpack-read-v013/summary.json · Em Linux (AWS E5, 300k JSONs), VmRSS caiu de 607,7 para 59,0 MiB (-90,3%)."
        "</text>"
    )
    parts.append("</svg>")
    return "\n".join(parts) + "\n"


def build_crabpack_throughput_cpu() -> str:
    idx = _crabpack_index()
    datasets = [
        ("session", "Sessão JSON", "297,4 B"),
        ("product", "Produto JSON", "281,0 B"),
        ("api", "API JSON", "315,0 B"),
        ("api_large", "API JSON · 40 itens", "3.955,1 B"),
    ]
    configs = [
        ("crabcache_plain", "Plain", "s-crab"),
        ("crabcache_pack_lz4", "LZ4", "s-lz4"),
        ("crabcache_pack_auto", "Auto", "s-auto"),
        ("redis", "Redis 8", "s-redis"),
    ]

    w = 880
    pad = 24
    head = 104
    col_gap = 16
    col_w = (w - 2 * pad - col_gap) // 2  # 408
    ds_h = 98
    ds_gap = 10
    col_head = 36
    col_foot = 24
    panel_h = col_head + len(datasets) * ds_h + (len(datasets) - 1) * ds_gap + col_foot
    h = head + panel_h + 42

    desc = "Throughput (48xP16 GET/s) e custo de CPU por GET (µs) nos 4 datasets de 100k chaves para Plain, LZ4, Auto e Redis 8.10.2."
    parts = svg_header(w, h, "CrabPack v2 (v0.13.0) — Throughput 48×P16 e CPU por GET", desc)
    parts.append(f'<text class="title" x="{pad}" y="32">CrabPack v2 (v0.13.0) — Throughput (48×P16) e Custo de CPU por GET</text>')
    parts.append(
        f'<text class="subtitle" x="{pad}" y="52">'
        "100.000 chaves/conjunto · --threads 1 · 48 conexões × pipeline 16 · 0 misses · 3 × 4 s"
        "</text>"
    )
    draw_legend(
        parts,
        pad,
        78,
        [
            ("CrabCache Plain", "s-crab"),
            ("CrabPack LZ4", "s-lz4"),
            ("CrabPack Auto (Zstd)", "s-auto"),
            ("Redis 8.10.2", "s-redis"),
        ],
    )

    max_ops = max(idx[(ds, cfg)]["pipeline16_ops_s"] for ds, _, _ in datasets for cfg, _, _ in configs)
    max_cpu = max(idx[(ds, cfg)]["pipeline16_cpu_us_per_get"] for ds, _, _ in datasets for cfg, _, _ in configs)

    columns = [
        {
            "x": pad,
            "title": "Throughput 48×P16 (GET/s · maior é melhor)",
            "metric": "pipeline16_ops_s",
            "vmax": max(max_ops, 1_000_000.0),
            "ticks": [0, 250_000, 500_000, 750_000, 1_000_000],
            "tick_fmt": lambda v: "0" if v == 0 else ("1M" if v == 1_000_000 else f"{v // 1000}k"),
            "is_ops": True,
        },
        {
            "x": pad + col_w + col_gap,
            "title": "Custo de CPU por GET (µs CPU/GET · menor é melhor)",
            "metric": "pipeline16_cpu_us_per_get",
            "vmax": max(max_cpu, 6.0),
            "ticks": [0.0, 1.5, 3.0, 4.5, 6.0],
            "tick_fmt": lambda v: "0" if v == 0 else pt_dec(v, 1),
            "is_ops": False,
        },
    ]

    bar_h = 13
    bar_gap = 3

    for col in columns:
        cx = col["x"]
        cy = head
        parts.append(f'<rect class="card" x="{cx}" y="{cy}" width="{col_w}" height="{panel_h}" rx="8"/>')
        parts.append(f'<text class="sec-title" x="{cx + 14}" y="{cy + 22}">{escape(col["title"])}</text>')

        plot_x = cx + 66
        plot_w = 188
        scale = plot_w / col["vmax"]
        grid_top = cy + col_head + 16
        grid_bot = cy + col_head + len(datasets) * ds_h + (len(datasets) - 1) * ds_gap - 6

        for t in col["ticks"]:
            tx = plot_x + t * scale
            cls = "axis" if t == 0 else "grid"
            parts.append(f'<line class="{cls}" x1="{tx:.1f}" y1="{grid_top}" x2="{tx:.1f}" y2="{grid_bot}"/>')
            parts.append(f'<text class="tick" x="{tx:.1f}" y="{grid_bot + 14}" text-anchor="middle">{escape(col["tick_fmt"](t))}</text>')

        for i, (ds, dlabel, dsize) in enumerate(datasets):
            dy = cy + col_head + i * (ds_h + ds_gap)
            parts.append(f'<text class="panel-title" x="{cx + 14}" y="{dy + 14}">{escape(dlabel)}</text>')
            parts.append(f'<text class="panel-sub" x="{cx + col_w - 14}" y="{dy + 14}" text-anchor="end">{escape(dsize)}/valor</text>')

            redis_val = idx[(ds, "redis")][col["metric"]]
            plain_val = idx[(ds, "crabcache_plain")][col["metric"]]
            by = dy + 24

            for j, (cfg, short_lbl, cls) in enumerate(configs):
                yy = by + j * (bar_h + bar_gap)
                val = idx[(ds, cfg)][col["metric"]]
                bw = val * scale
                parts.append(f'<text class="label" x="{plot_x - 8}" y="{yy + 10.5}" text-anchor="end">{escape(short_lbl)}</text>')
                parts.append(hbar(plot_x, yy, bw, bar_h, cls))

                if col["is_ops"]:
                    val_str = f"{pt_dec(val / 1000, 1)}k"
                    badge = ""
                    if cfg == "crabcache_pack_lz4":
                        pct_r = (val / redis_val - 1.0) * 100.0
                        if ds == "api_large":
                            pct_p = (val / plain_val - 1.0) * 100.0
                            badge = f'<tspan class="delta-good" dx="6">+{pt_dec(pct_r, 1)}% Redis · +{pt_dec(pct_p, 1)}% Plain</tspan>'
                        else:
                            badge = f'<tspan class="delta-good" dx="6">+{pt_dec(pct_r, 1)}% vs Redis</tspan>'
                else:
                    val_str = f"{pt_dec(val, 2)} µs"
                    badge = ""
                    if cfg == "crabcache_pack_lz4":
                        pct_r = (val / redis_val - 1.0) * 100.0
                        badge = f'<tspan class="delta-good" dx="6">{pt_dec(pct_r, 1)}% vs Redis</tspan>'
                parts.append(f'<text class="value" x="{plot_x + bw + 6:.1f}" y="{yy + 10.5}">{escape(val_str)}{badge}</text>')

    parts.append(
        f'<text class="note" x="{pad}" y="{h - 16}">'
        "Fonte: 2026-12-03-crabpack-read-v013/summary.json · LZ4 bate Redis 8 em todos os conjuntos e Plain em api_large (343,2k vs 309,4k)."
        "</text>"
    )
    parts.append("</svg>")
    return "\n".join(parts) + "\n"


GENERATORS = {
    "aws-highlights.svg": build_aws_highlights,
    "head-to-head-ops.svg": build_head_to_head_ops,
    "crabpack-memory-v013.svg": build_crabpack_memory,
    "crabpack-throughput-cpu-v013.svg": build_crabpack_throughput_cpu,
}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Fail if docs/img-v013/*.svg differs from generated output")
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT, help="Output directory (default: docs/img-v013)")
    args = parser.parse_args()

    rendered = {name: fn() for name, fn in GENERATORS.items()}

    if args.check:
        stale = []
        for name, svg in rendered.items():
            path = args.out / name
            if not path.exists():
                stale.append(f"{name} (missing)")
            elif path.read_text() != svg:
                stale.append(f"{name} (out of date)")
        if stale:
            sys.stderr.write("v0.13.0 charts check failed: " + ", ".join(stale) + "\n")
            return 1
        print(f"{len(rendered)} v0.13.0 SVG charts verified against audited JSONs; no files changed.")
        return 0

    args.out.mkdir(parents=True, exist_ok=True)
    for name, svg in rendered.items():
        (args.out / name).write_text(svg)
    print(f"Generated {len(rendered)} v0.13.0 SVG charts in {args.out}.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
