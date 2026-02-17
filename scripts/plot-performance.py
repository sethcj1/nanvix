# Copyright(c) The Maintainers of Nanvix.
# Licensed under the MIT License.

"""
Generate performance plots from benchmark CSV data stored in ``data/``.

The script auto-discovers every ``nanvix_bench_*.csv`` file under the data
directory (and its ``ci/`` subdirectory for GitHub runner results), keeps
only the last *N* commits (default 100), and produces one PNG plot per
benchmark.  CI plots are saved with a ``ci_`` prefix.

Usage
-----
    python scripts/plot-performance.py                 # defaults
    python scripts/plot-performance.py --max-commits 50 --output-dir plots
    python scripts/plot-performance.py --data-dir data --benchmarks boot_time cold_start
"""

# ======================================================================
# Imports
# ======================================================================

import argparse
import csv
import os
import pathlib
import sys
from collections import OrderedDict
from typing import Optional

import matplotlib
import matplotlib.pyplot as plt
import matplotlib.ticker as ticker

# Use a non-interactive backend so the script works in headless CI
# environments without a display server.
matplotlib.use("Agg")

# ======================================================================
# Constants
# ======================================================================

MAX_COMMITS: int = 100
DATA_DIR: str = "data"
CI_SUBDIR: str = "ci"
OUTPUT_DIR: str = "plots"
SHORT_SHA_LEN: int = 7

# Benchmarks whose CSV schema is ``commit,p50,p95,p99``.
PERCENTILE_BENCHMARKS: list[str] = [
    "boot_time",
    "cold_start",
    "cold_start_l2",
    "cold_start_uvm",
    "concurrent",
    "concurrent_l2",
    "warm_start",
    "warm_start_l2",
    "warm_start_vmm",
]

# Human-readable titles for each benchmark.
BENCHMARK_TITLES: dict[str, str] = {
    "boot_time": "Boot Time",
    "cold_start": "Cold Start",
    "cold_start_l2": "Cold Start (L2)",
    "cold_start_uvm": "Cold Start (UserVM)",
    "concurrent": "Concurrent",
    "concurrent_l2": "Concurrent (L2)",
    "echo_breakdown": "Echo Breakdown",
    "echo_breakdown_l2": "Echo Breakdown (L2)",
    "round_trip_latency": "Round-Trip Latency",
    "warm_start": "Warm Start",
    "warm_start_l2": "Warm Start (L2)",
    "warm_start_vmm": "Warm Start (VMM)",
}

# Y-axis label for all latency plots.
Y_LABEL: str = "Latency (μs)"

# ======================================================================
# Helper Functions
# ======================================================================


def short_sha(commit: str) -> str:
    """Return the first ``SHORT_SHA_LEN`` characters of a commit SHA.

    # Parameters

    - ``commit``: Full commit SHA string.

    # Returns

    Shortened commit SHA.
    """
    return commit[:SHORT_SHA_LEN]


def discover_csv_files(data_dir: str) -> dict[str, str]:
    """Discover benchmark CSV files in *data_dir*.

    Files must match the naming convention
    ``nanvix_bench_<benchmark>_<machine>_<arch>.csv``.

    # Parameters

    - ``data_dir``: Directory to scan for CSV files.

    # Returns

    A dictionary mapping benchmark name (e.g. ``boot_time``) to the
    absolute path of its CSV file.
    """
    result: dict[str, str] = {}
    prefix: str = "nanvix_bench_"
    data_path: pathlib.Path = pathlib.Path(data_dir)

    if not data_path.is_dir():
        print(f"ERROR: data directory '{data_dir}' does not exist.")
        sys.exit(1)

    for csv_file in sorted(data_path.glob(f"{prefix}*.csv")):
        # Strip the prefix and the last two underscore-separated tokens
        # (machine type and architecture) to recover the benchmark name.
        stem: str = csv_file.stem  # e.g. nanvix_bench_boot_time_microvm_X64
        tokens: list[str] = stem[len(prefix) :].rsplit("_", 2)
        if len(tokens) < 3:
            continue
        bench_name: str = tokens[0]
        result[bench_name] = str(csv_file.resolve())

    return result


def read_csv(file_path: str) -> tuple[list[str], list[list[str]]]:
    """Read a CSV file and return its header and data rows.

    # Parameters

    - ``file_path``: Path to the CSV file.

    # Returns

    A tuple of (header columns, data rows).
    """
    with open(file_path, "r", newline="") as f:
        reader = csv.reader(f)
        header: list[str] = next(reader)
        rows: list[list[str]] = [row for row in reader if row]
    return header, rows


def unique_commits_ordered(rows: list[list[str]]) -> list[str]:
    """Return unique commit SHAs from data rows, preserving order.

    # Parameters

    - ``rows``: Data rows where the first column is the commit SHA.

    # Returns

    List of unique commit SHAs in order of first appearance.
    """
    seen: set[str] = set()
    ordered: list[str] = []
    for row in rows:
        commit: str = row[0]
        if commit not in seen:
            seen.add(commit)
            ordered.append(commit)
    return ordered


def keep_last_n_commits(
    rows: list[list[str]], max_commits: int
) -> tuple[list[str], list[list[str]]]:
    """Trim rows to only retain the last *max_commits* unique commits.

    # Parameters

    - ``rows``: All data rows.
    - ``max_commits``: Maximum number of commits to keep.

    # Returns

    A tuple of (kept commits in order, filtered rows).
    """
    all_commits: list[str] = unique_commits_ordered(rows)
    if len(all_commits) > max_commits:
        all_commits = all_commits[-max_commits:]
    commit_set: set[str] = set(all_commits)
    filtered: list[list[str]] = [r for r in rows if r[0] in commit_set]
    return all_commits, filtered


def _configure_axes(
    ax: matplotlib.axes.Axes,
    commits: list[str],
    title: str,
    ylabel: str,
) -> None:
    """Apply common visual settings to an axes object.

    # Parameters

    - ``ax``: The matplotlib axes to configure.
    - ``commits``: Ordered list of commit SHAs (used for x-tick labels).
    - ``title``: Plot title.
    - ``ylabel``: Y-axis label.
    """
    ax.set_title(title, fontsize=14, fontweight="bold")
    ax.set_ylabel(ylabel)
    ax.set_xlabel("Commit")
    ax.yaxis.set_major_formatter(ticker.FuncFormatter(lambda v, _: f"{int(v):,}"))
    ax.grid(axis="y", linestyle="--", alpha=0.5)
    ax.legend(fontsize=8, loc="best")

    # Show x-tick labels only when the number of commits is manageable.
    if len(commits) <= 30:
        ax.set_xticks(range(len(commits)))
        ax.set_xticklabels(
            [short_sha(c) for c in commits], rotation=60, ha="right", fontsize=7
        )
    else:
        # For many commits, show a subset of ticks to avoid overlap.
        step: int = max(1, len(commits) // 20)
        positions: list[int] = list(range(0, len(commits), step))
        ax.set_xticks(positions)
        ax.set_xticklabels(
            [short_sha(commits[i]) for i in positions],
            rotation=60,
            ha="right",
            fontsize=7,
        )


# ======================================================================
# Plotting Functions
# ======================================================================


def plot_percentile_benchmark(
    bench_name: str,
    file_path: str,
    output_dir: str,
    max_commits: int,
) -> Optional[str]:
    """Plot a simple percentile benchmark (commit, p50, p95, p99).

    # Parameters

    - ``bench_name``: Short benchmark identifier.
    - ``file_path``: Path to the CSV file.
    - ``output_dir``: Directory where the PNG will be saved.
    - ``max_commits``: Maximum number of commits to plot.

    # Returns

    Path to the generated PNG file, or ``None`` on failure.
    """
    _, rows = read_csv(file_path)
    if not rows:
        print(f"WARNING: no data in {file_path}, skipping.")
        return None

    commits, rows = keep_last_n_commits(rows, max_commits)

    p50: list[int] = []
    p95: list[int] = []
    p99: list[int] = []
    for row in rows:
        p50.append(int(row[1]))
        p95.append(int(row[2]))
        p99.append(int(row[3]))

    x: list[int] = list(range(len(commits)))
    fig, ax = plt.subplots(figsize=(max(10, len(commits) * 0.35), 6))

    ax.plot(x, p50, marker="o", markersize=3, linewidth=1.2, label="p50")
    ax.plot(x, p95, marker="s", markersize=3, linewidth=1.2, label="p95")
    ax.plot(x, p99, marker="^", markersize=3, linewidth=1.2, label="p99")

    title: str = BENCHMARK_TITLES.get(bench_name, bench_name)
    _configure_axes(ax, commits, title, Y_LABEL)
    fig.tight_layout()

    out_path: str = os.path.join(output_dir, f"{bench_name}.png")
    fig.savefig(out_path, dpi=150)
    plt.close(fig)
    return out_path


def plot_round_trip_latency(
    file_path: str,
    output_dir: str,
    max_commits: int,
    file_prefix: str = "",
) -> Optional[str]:
    """Plot round-trip latency benchmark (one sub-plot per message size).

    The CSV schema is ``commit,size,p50,p95,p99`` with multiple rows per
    commit (one for each message size).

    # Parameters

    - ``file_path``: Path to the CSV file.
    - ``output_dir``: Directory where the PNG will be saved.
    - ``max_commits``: Maximum number of commits to plot.
    - ``file_prefix``: Optional prefix for the output filename.

    # Returns

    Path to the generated PNG file, or ``None`` on failure.
    """
    _, rows = read_csv(file_path)
    if not rows:
        print(f"WARNING: no data in {file_path}, skipping.")
        return None

    commits, rows = keep_last_n_commits(rows, max_commits)

    # Group rows by size, preserving insertion order.
    sizes: OrderedDict[str, list[list[str]]] = OrderedDict()
    for row in rows:
        size: str = row[1]
        sizes.setdefault(size, []).append(row)

    num_sizes: int = len(sizes)
    fig, axes = plt.subplots(
        num_sizes,
        1,
        figsize=(max(10, len(commits) * 0.35), 4 * num_sizes),
        sharex=True,
    )
    if num_sizes == 1:
        axes = [axes]

    for idx, (size_label, size_rows) in enumerate(sizes.items()):
        ax = axes[idx]
        p50: list[int] = [int(r[2]) for r in size_rows]
        p95: list[int] = [int(r[3]) for r in size_rows]
        p99: list[int] = [int(r[4]) for r in size_rows]

        x: list[int] = list(range(len(p50)))
        ax.plot(x, p50, marker="o", markersize=3, linewidth=1.2, label="p50")
        ax.plot(x, p95, marker="s", markersize=3, linewidth=1.2, label="p95")
        ax.plot(x, p99, marker="^", markersize=3, linewidth=1.2, label="p99")

        _configure_axes(ax, commits, f"Round-Trip Latency — {size_label}", Y_LABEL)

    fig.tight_layout()
    out_path: str = os.path.join(output_dir, f"{file_prefix}round_trip_latency.png")
    fig.savefig(out_path, dpi=150)
    plt.close(fig)
    return out_path


def plot_echo_breakdown(
    bench_name: str,
    file_path: str,
    output_dir: str,
    max_commits: int,
) -> Optional[str]:
    """Plot echo-breakdown benchmark as a stacked bar chart.

    The CSV schema is ``commit,step,label,p50,p95,p99`` with multiple rows
    per commit (one per step).  Step 0 has no metric values and is skipped.
    A "Total" row (last step) is plotted separately as a line.

    # Parameters

    - ``bench_name``: Benchmark identifier (``echo_breakdown`` or
      ``echo_breakdown_l2``).
    - ``file_path``: Path to the CSV file.
    - ``output_dir``: Directory where the PNG will be saved.
    - ``max_commits``: Maximum number of commits to plot.

    # Returns

    Path to the generated PNG file, or ``None`` on failure.
    """
    _, rows = read_csv(file_path)
    if not rows:
        print(f"WARNING: no data in {file_path}, skipping.")
        return None

    commits, rows = keep_last_n_commits(rows, max_commits)

    # Build a mapping: commit -> OrderedDict(label -> p50 value).
    # Exclude step 0 (no values) and the "Total" row.
    commit_steps: OrderedDict[str, OrderedDict[str, int]] = OrderedDict()
    commit_totals: OrderedDict[str, int] = OrderedDict()
    all_labels: list[str] = []
    seen_labels: set[str] = set()

    for row in rows:
        commit: str = row[0]
        label: str = row[2]
        p50_str: str = row[3]

        # Skip step 0 (first step, no metric values).
        if not p50_str:
            continue

        p50_val: int = int(p50_str)

        if label.lower() == "total":
            commit_totals[commit] = p50_val
            continue

        if commit not in commit_steps:
            commit_steps[commit] = OrderedDict()
        commit_steps[commit][label] = p50_val

        if label not in seen_labels:
            seen_labels.add(label)
            all_labels.append(label)

    if not commit_steps:
        print(f"WARNING: no plottable data in {file_path}, skipping.")
        return None

    ordered_commits: list[str] = [c for c in commits if c in commit_steps]
    x: list[int] = list(range(len(ordered_commits)))

    fig, ax = plt.subplots(figsize=(max(10, len(ordered_commits) * 0.6), 7))

    # Stacked bars (p50 only, for clarity).
    bottoms: list[float] = [0.0] * len(ordered_commits)
    colormap = matplotlib.colormaps.get_cmap("tab20").resampled(len(all_labels))

    for label_idx, label in enumerate(all_labels):
        values: list[int] = [
            commit_steps.get(c, {}).get(label, 0) for c in ordered_commits
        ]
        ax.bar(
            x,
            values,
            bottom=bottoms,
            width=0.6,
            label=label,
            color=colormap(label_idx),
        )
        bottoms = [b + v for b, v in zip(bottoms, values)]

    # Overlay the total as a line.
    if commit_totals:
        totals: list[int] = [commit_totals.get(c, 0) for c in ordered_commits]
        ax.plot(
            x,
            totals,
            marker="D",
            markersize=4,
            linewidth=1.5,
            color="black",
            label="Total (p50)",
            zorder=5,
        )

    title: str = BENCHMARK_TITLES.get(bench_name, bench_name)
    ax.set_title(title + " — p50 Breakdown", fontsize=14, fontweight="bold")
    ax.set_ylabel(Y_LABEL)
    ax.set_xlabel("Commit")
    ax.yaxis.set_major_formatter(ticker.FuncFormatter(lambda v, _: f"{int(v):,}"))
    ax.grid(axis="y", linestyle="--", alpha=0.5)
    ax.legend(fontsize=7, loc="upper left", bbox_to_anchor=(1.01, 1.0))

    if len(ordered_commits) <= 30:
        ax.set_xticks(x)
        ax.set_xticklabels(
            [short_sha(c) for c in ordered_commits],
            rotation=60,
            ha="right",
            fontsize=7,
        )
    else:
        step: int = max(1, len(ordered_commits) // 20)
        positions: list[int] = list(range(0, len(ordered_commits), step))
        ax.set_xticks(positions)
        ax.set_xticklabels(
            [short_sha(ordered_commits[i]) for i in positions],
            rotation=60,
            ha="right",
            fontsize=7,
        )

    fig.tight_layout()
    out_path: str = os.path.join(output_dir, f"{bench_name}.png")
    fig.savefig(out_path, dpi=150, bbox_inches="tight")
    plt.close(fig)
    return out_path


# ======================================================================
# Main
# ======================================================================


def parse_args() -> argparse.Namespace:
    """Parse command-line arguments.

    # Returns

    Parsed argument namespace.
    """
    parser: argparse.ArgumentParser = argparse.ArgumentParser(
        description="Generate performance plots from Nanvix benchmark CSVs.",
    )
    parser.add_argument(
        "--data-dir",
        type=str,
        default=DATA_DIR,
        help=f"Directory containing benchmark CSV files (default: {DATA_DIR}).",
    )
    parser.add_argument(
        "--output-dir",
        type=str,
        default=OUTPUT_DIR,
        help=f"Directory where PNG plots are saved (default: {OUTPUT_DIR}).",
    )
    parser.add_argument(
        "--max-commits",
        type=int,
        default=MAX_COMMITS,
        help=f"Maximum number of recent commits to plot (default: {MAX_COMMITS}).",
    )
    parser.add_argument(
        "--benchmarks",
        nargs="*",
        default=None,
        help="Restrict plotting to these benchmark names (default: all).",
    )
    return parser.parse_args()


def _plot_csv_files(
    csv_files: dict[str, str],
    output_dir: str,
    max_commits: int,
    file_prefix: str = "",
) -> list[str]:
    """Generate plots for a set of discovered CSV files.

    # Parameters

    - ``csv_files``: Mapping of benchmark name to CSV path.
    - ``output_dir``: Directory where PNG plots are saved.
    - ``max_commits``: Maximum number of recent commits to plot.
    - ``file_prefix``: Optional prefix for output filenames (e.g. ``ci_``).

    # Returns

    List of paths to generated PNG files.
    """
    generated: list[str] = []
    for bench_name, file_path in sorted(csv_files.items()):
        out_name: str = f"{file_prefix}{bench_name}"
        print(f"Plotting {out_name} ...")

        out: Optional[str] = None
        if bench_name.startswith("echo_breakdown"):
            out = plot_echo_breakdown(out_name, file_path, output_dir, max_commits)
        elif bench_name == "round_trip_latency":
            out = plot_round_trip_latency(
                file_path, output_dir, max_commits, file_prefix=file_prefix
            )
        elif bench_name in PERCENTILE_BENCHMARKS:
            out = plot_percentile_benchmark(
                out_name, file_path, output_dir, max_commits
            )
        else:
            # Fall back to percentile plot for any unknown benchmark that has
            # the standard ``commit,p50,p95,p99`` schema.
            header, _ = read_csv(file_path)
            if header == ["commit", "p50", "p95", "p99"]:
                out = plot_percentile_benchmark(
                    out_name, file_path, output_dir, max_commits
                )
            else:
                print(f"WARNING: unrecognized CSV schema for '{bench_name}', skipping.")

        if out:
            generated.append(out)

    return generated


def main() -> None:
    """Entry point: discover CSVs, generate plots, and report results."""
    args: argparse.Namespace = parse_args()

    # Discover local (bare-metal) benchmark data.
    csv_files: dict[str, str] = discover_csv_files(args.data_dir)

    # Discover CI (GitHub runner) benchmark data.
    ci_dir: str = os.path.join(args.data_dir, CI_SUBDIR)
    ci_csv_files: dict[str, str] = {}
    if os.path.isdir(ci_dir):
        ci_csv_files = discover_csv_files(ci_dir)

    if not csv_files and not ci_csv_files:
        print(f"ERROR: no CSV files found in '{args.data_dir}'.")
        sys.exit(1)

    # If the user requested specific benchmarks, filter the discovered files.
    if args.benchmarks:
        all_known: set[str] = set(csv_files.keys()) | set(ci_csv_files.keys())
        unknown: list[str] = [b for b in args.benchmarks if b not in all_known]
        if unknown:
            print(f"WARNING: unknown benchmarks ignored: {unknown}")
        bench_set: set[str] = set(args.benchmarks)
        csv_files = {k: v for k, v in csv_files.items() if k in bench_set}
        ci_csv_files = {k: v for k, v in ci_csv_files.items() if k in bench_set}

    os.makedirs(args.output_dir, exist_ok=True)

    generated: list[str] = []

    # Plot local benchmark data.
    if csv_files:
        print("--- Local benchmarks ---")
        generated.extend(_plot_csv_files(csv_files, args.output_dir, args.max_commits))

    # Plot CI benchmark data.
    if ci_csv_files:
        print("\n--- CI (GitHub runner) benchmarks ---")
        generated.extend(
            _plot_csv_files(
                ci_csv_files, args.output_dir, args.max_commits, file_prefix="ci_"
            )
        )

    if generated:
        print(f"\nGenerated {len(generated)} plot(s) in '{args.output_dir}/':")
        for path in generated:
            print(f"  - {path}")
    else:
        print("WARNING: no plots were generated.")


if __name__ == "__main__":
    main()
