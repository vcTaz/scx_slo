"""Plot measured CloudLab results (PNG and PDF).

    .venv/bin/python analysis/plot_runs.py sweep results/sweep    # p99, SLO attainment, batch vs load
    .venv/bin/python analysis/plot_runs.py burst results/burst    # time series around a load burst

Writes into <experiment>/plots/. The burst command also prints and saves
reaction metrics (burst_summary.csv). Run folders are read with
analysis/parse_runs.py, so the numbers match its tables.
"""

import argparse
import csv
import json
import os
import sys
from collections import defaultdict
from pathlib import Path
from statistics import mean

sys.path.insert(0, str(Path(__file__).resolve().parent))
from parse_runs import parse_run, read_csv  # noqa: E402

os.environ.setdefault("MPLCONFIGDIR", str(Path(".mplconfig").resolve()))
import matplotlib  # noqa: E402

matplotlib.use("Agg")
import matplotlib.pyplot as plt  # noqa: E402

# Okabe-Ito, colour-blind safe; one fixed colour per variant, as in plot_sim.py.
STYLE = {
    "B0-alone": ("memcached alone", "#000000", "x"),
    "B1-eevdf": ("EEVDF, no control", "#D55E00", "o"),
    "B2-cgroup": ("Static cgroup limit", "#0072B2", "s"),
    "B3-rustland": ("scx_rustland", "#CC79A7", "v"),
    "B4-partial": ("scx_slo, all CPUs", "#E69F00", "P"),
    "B5-fixedk": ("scx_slo, fixed half", "#999999", "^"),
    "T-slo": ("scx_slo (adaptive)", "#009E73", "D"),
}
ORDER = list(STYLE)


def style(v):
    return STYLE.get(v, (v, "#56B4E9", "o"))


def save(fig, out_dir, name):
    out_dir.mkdir(parents=True, exist_ok=True)
    for ext in ("png", "pdf"):
        fig.savefig(out_dir / f"{name}.{ext}", dpi=200)
    print(f"wrote {out_dir / name}.png/.pdf")


# ---------------------------------------------------------------- sweep

def batch_score(r, base):
    """Batch throughput relative to `base` (B1-eevdf at the same load), in %:
    the mean over the batch jobs that ran of (this run's output / base's)."""
    parts = []
    for key in ("kbuild_objects", "ffmpeg_frames"):
        if r.get(key) and base.get(key):
            parts.append(100.0 * r[key] / base[key])
    return mean(parts) if parts else None


def plot_sweep(exp, peak):
    rows = []
    for mt in sorted(exp.rglob("memtier.json")):
        try:
            rows.append(parse_run(mt.parent))
        except (OSError, ValueError, KeyError) as e:
            print(f"skipped {mt.parent}: {e}", file=sys.stderr)
    if not rows:
        sys.exit(f"no runs under {exp}")
    slo = next((r["slo_us"] for r in rows if r.get("slo_us")), None)

    by = defaultdict(lambda: defaultdict(list))
    for r in rows:
        by[r["variant"]][round(100 * r["qps"] / peak)].append(r)
    # Mean B1-eevdf batch output per load: the 100% reference.
    base = {}
    for load, rs in by.get("B1-eevdf", {}).items():
        base[load] = {k: mean([r[k] for r in rs if r.get(k)] or [0]) for k in ("kbuild_objects", "ffmpeg_frames")}

    fig, axes = plt.subplots(1, 3, figsize=(15, 4.4), constrained_layout=True)
    panels = [
        ("p99_us", "memtier p99 latency", "p99 (µs, log scale)"),
        ("slo_ok_pct", "Time within the SLO", "% of 100 ms ticks with p99 ≤ SLO"),
        ("batch_pct", "Batch throughput", "% of EEVDF (no control) at the same load"),
    ]
    for v in sorted(by, key=lambda x: ORDER.index(x) if x in ORDER else 99):
        label, color, marker = style(v)
        loads = by[v]
        for r in (r for rs in loads.values() for r in rs):
            load = round(100 * r["qps"] / peak)
            r["batch_pct"] = batch_score(r, base[load]) if load in base else None
        for ax, (key, _, _) in zip(axes, panels):
            xs, ys, lo, hi = [], [], [], []
            for x in sorted(loads):
                vals = [r[key] for r in loads[x] if r.get(key) is not None]
                if not vals:
                    continue
                y = mean(vals)
                xs.append(x)
                ys.append(y)
                lo.append(y - min(vals))
                hi.append(max(vals) - y)
            if xs:
                ax.errorbar(xs, ys, yerr=[lo, hi], label=label, color=color, marker=marker,
                            markersize=5, linewidth=1.8, capsize=2)
    for ax, (_, title, ylabel) in zip(axes, panels):
        ax.set_title(title)
        ax.set_ylabel(ylabel)
        ax.set_xlabel("Offered load (% of memcached-alone peak)")
        ax.grid(alpha=0.3)
    axes[0].set_yscale("log")
    if slo:
        axes[0].axhline(slo, color="black", linestyle="--", linewidth=1)
        axes[0].annotate(f"SLO {slo:.0f} µs", (0.02, slo), xycoords=("axes fraction", "data"),
                         textcoords="offset points", xytext=(0, 4), fontsize=9)
    axes[1].set_ylim(0, 105)
    axes[2].set_ylim(bottom=0)
    axes[0].legend(fontsize=8)
    fig.suptitle(f"Load sweep, measured ({exp.name}; mean of repetitions, bars = min–max)")
    save(fig, exp / "plots", "sweep")


# ---------------------------------------------------------------- burst

def burst_runs(exp, rep):
    runs = {}
    for meta in sorted(exp.glob(f"*/burst/rep{rep}/meta.json")):
        m = json.loads(meta.read_text())
        if "burst" in m:
            runs[m["variant"]] = (meta.parent, m)
    return runs


def recovery_s(ticks, start, slo, hold=5):
    """Seconds from `start` until p99 stays at or under the SLO for `hold`
    consecutive ticks; None if it never does."""
    streak = 0
    for t, p in ticks:
        if t < start:
            continue
        streak = streak + 1 if p <= slo else 0
        if streak == hold:
            return round(t - start - (hold - 1) * 0.1, 1)
    return None


def plot_burst(exp, rep):
    runs = burst_runs(exp, rep)
    if not runs:
        sys.exit(f"no burst runs (rep{rep}) under {exp}")
    variants = sorted(runs, key=lambda x: ORDER.index(x) if x in ORDER else 99)
    has_ctrl = "T-slo" in runs and (runs["T-slo"][0] / "ctrl.csv").exists()

    nrows = 3 if has_ctrl else 1
    fig, axes = plt.subplots(nrows, 1, figsize=(10, 2.3 * nrows + 1.2), sharex=True,
                             constrained_layout=True, squeeze=False)
    ax = axes[0][0]
    summary = []
    slo = None
    for v in variants:
        run, m = runs[v]
        b = m["burst"]
        t0, bs, be = b["load_start_unix"], b["start_unix"], b["end_unix"]
        slo = m.get("slo_us") or slo
        ticks = [(float(r["unix_s"]) - t0, float(r["p99_us"]))
                 for r in read_csv(run / "probe.csv") if r.get("p99_us")]
        ticks = [(t, p) for t, p in ticks if t >= 0]
        label, color, _ = style(v)
        ax.plot([t for t, _ in ticks], [p for _, p in ticks], color=color, label=label, linewidth=1.2)
        during = [p for t, p in ticks if bs - t0 <= t <= be - t0]
        try:
            batch = json.loads((run / "batch.json").read_text())
        except OSError:
            batch = {}
        summary.append({
            "variant": v,
            "ticks_in_burst": len(during),
            "ticks_over_slo": sum(p > slo for p in during) if slo else None,
            "worst_p99_us": round(max(during), 1) if during else None,
            "recovery_s": recovery_s(ticks, bs - t0, slo) if slo else None,
            "kbuild_objects": batch.get("kbuild_objects"),
            "ffmpeg_frames": batch.get("ffmpeg_frames"),
        })
    first = runs[variants[0]][1]["burst"]
    bs = first["start_unix"] - first["load_start_unix"]
    be = first["end_unix"] - first["load_start_unix"]
    for row in axes:
        row[0].axvspan(bs, be, color="#F0E442", alpha=0.25, linewidth=0)
        row[0].grid(alpha=0.3)
    ax.set_yscale("log")
    ax.set_ylabel("probe p99 per 100 ms (µs)")
    if slo:
        ax.axhline(slo, color="black", linestyle="--", linewidth=1)
    ax.legend(fontsize=8, loc="upper left")
    ax.set_title(f"Load burst {first['low_pct']}% → {first['high_pct']}% → {first['low_pct']}% of peak "
                 f"(shaded), measured; SLO {slo} µs" if slo else "Load burst (shaded), measured")

    if has_ctrl:
        run, m = runs["T-slo"]
        t0 = m["burst"]["load_start_unix"]
        rows = [r for r in read_csv(run / "ctrl.csv") if float(r["unix_s"]) >= t0]
        ts = [float(r["unix_s"]) - t0 for r in rows]
        axes[1][0].step(ts, [int(r["k"]) for r in rows], where="post", color=style("T-slo")[1])
        axes[1][0].set_ylabel("batch CPUs (k)")
        axes[1][0].set_ylim(bottom=0)
        axes[2][0].step(ts, [int(r["slice_us"]) / 1000 for r in rows], where="post", color="#56B4E9")
        axes[2][0].set_ylabel("batch slice (ms)")
        axes[2][0].set_ylim(bottom=0)
    axes[-1][0].set_xlabel("time since load start (s)")
    save(fig, exp / "plots", f"burst_rep{rep}")

    out = exp / f"burst_summary_rep{rep}.csv"
    with open(out, "w", newline="") as f:
        w = csv.DictWriter(f, fieldnames=list(summary[0]))
        w.writeheader()
        w.writerows(summary)
    cols = list(summary[0])
    print("  ".join(cols))
    for s in summary:
        print("  ".join("-" if s[c] is None else str(s[c]) for c in cols))
    print(f"-> {out}")


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    s = sub.add_parser("sweep")
    s.add_argument("exp", type=Path)
    s.add_argument("--peak", type=float, help="peak ops/s (default: results/peak_qps.txt)")
    b = sub.add_parser("burst")
    b.add_argument("exp", type=Path)
    b.add_argument("--rep", type=int, default=1)
    args = ap.parse_args()
    if args.cmd == "sweep":
        peak = args.peak
        if peak is None:
            pf = args.exp.parent / "peak_qps.txt"
            if not pf.exists():
                sys.exit(f"no {pf}; pass --peak")
            peak = float(pf.read_text().strip())
        plot_sweep(args.exp, peak)
    else:
        plot_burst(args.exp, args.rep)


if __name__ == "__main__":
    main()
