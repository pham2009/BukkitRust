#!/usr/bin/env python3
"""
Side-by-side comparison tool for Paper baseline and BukkitRust chunk-bench JSON reports.
Usage:
  python3 compare_both.py bench-paper-r32.json bench-bukkitrust-r32.json
"""
import json
import sys


def load_reports(paths):
    rows = []
    for p in paths:
        with open(p, "r", encoding="utf-8") as f:
            data = json.load(f)
        for item in data:
            rows.append(item)
    return rows


def main():
    if len(sys.argv) < 2:
        print("Usage: python3 compare_both.py <report1.json> [report2.json ...]")
        sys.exit(1)

    rows = load_reports(sys.argv[1:])
    print("| Server | Dimension | View | Chunks | Wall (ms) | ms/chunk | chunks/s | CPU% | Heap (MB) | RSS Peak (MB) | HWM (MB) |")
    print("|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
    for r in rows:
        print(
            f"| {r['server']} | {r['world']} | {r.get('view_distance', 32)} | {r['chunks']} "
            f"| {r['wall_ms']:.1f} | {r['ms_per_chunk']:.3f} | {r['chunks_per_sec']:.1f} "
            f"| {r['cpu_pct']:.0f}% | {r.get('heap_mb', 0):.1f} | {r['rss_peak_mb']:.1f} | {r['hwm_mb']:.1f} |"
        )


if __name__ == "__main__":
    main()
