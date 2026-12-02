#!/usr/bin/env python3
"""Summarise recorded rendering observations without treating them as GPU-frame causes."""

from __future__ import annotations

import argparse
import csv
import json
import math
from pathlib import Path


BASE_COUNTERS = (
    "placed_texture_uav_null",
    "placed_texture_srv_null",
    "incompatible_format_copies",
    "late_depth_conversions",
    "memory_fault_entries_observed",
    "memory_pages_refused",
    "rt_size_requests_recorded",
)
EXPERIMENT_COUNTERS = (
    "draw_dispatch_no_pipeline",
    "draw_dispatch_intentionally_omitted",
    "draw_dispatch_diagnostic_skip",
    "draw_dispatch_pipeline_pending",
    "draw_dispatch_shader_translation_failed",
    "draw_dispatch_pipeline_refused",
    "other_operation_refusals",
    "texture_conversion_failures",
)
HEAD = ("schema_version", "frame", "elapsed_ms")
TIMERS = (
    "cpu_prepare_ms", "submit_wait_ms", "copyback_ms", "guest_frame_wait_ms",
    "dxgi_present_ms", "swap_resize_ms", "pipeline_wait_ms",
)


def integer(value: str | None, name: str, line: int) -> int:
    if value is None or not value.isascii() or not value.isdigit():
        raise ValueError(f"line {line}: {name} must be an unsigned integer")
    return int(value)


def frame_timings(path: Path, after_ms: float, min_draws: int) -> tuple[dict, set[int]]:
    frames = []
    with path.open(encoding="utf-8-sig", newline="") as handle:
        reader = csv.DictReader(handle)
        required = {"frame", "elapsed_ms", "frame_ms", "draws"}
        fields = set(reader.fieldnames or ())
        if not required <= fields:
            raise ValueError("incomplete frame timing CSV header")
        metrics = ("frame_ms",) + tuple(name for name in TIMERS if name in fields)
        for row in reader:
            line = reader.line_num
            frame = integer(row["frame"], "frame", line)
            draws = integer(row["draws"], "draws", line)
            try:
                elapsed = float(row["elapsed_ms"])
                values = {name: float(row[name]) for name in metrics}
            except (ValueError, TypeError) as error:
                raise ValueError(f"frame timings line {line}: invalid interval or metric") from error
            if any(not math.isfinite(value) or value < 0 for value in (elapsed, *values.values())) or values["frame_ms"] == 0:
                raise ValueError(f"frame timings line {line}: values must be finite and the frame interval must be positive")
            if elapsed >= after_ms and draws >= min_draws:
                frames.append((frame, values))
    if not frames:
        raise ValueError("no frame timings match the requested limits")
    size = len(frames)
    ordered = sorted(frames, key=lambda entry: entry[1]["frame_ms"], reverse=True)
    slow = ordered[:math.ceil(size * 0.05)]
    worst_one_percent = ordered[:math.ceil(size * 0.01)]
    percentiles = {}
    for name in metrics:
        values = sorted(record[name] for _, record in frames)
        percentiles[name] = {
            f"p{p}": round(values[math.ceil(size * p / 100) - 1], 3)
            for p in (50, 95, 99)
        }
    return {
        "source_file": path.name,
        "after_ms": after_ms,
        "minimum_draws": min_draws,
        "present_intervals": size,
        "one_percent_low_fps": round(1000 * len(worst_one_percent) /
            sum(values["frame_ms"] for _, values in worst_one_percent), 2),
        "percentiles_ms": percentiles,
        "slowest_five_percent_intervals": len(slow),
        "slow_intervals_with_timer_at_least_70_percent_of_interval": {
            name: sum(values[name] >= values["frame_ms"] * .7 for _, values in slow)
            for name in metrics[1:]
        },
    }, {frame for frame, _ in slow}


def summarise(path: Path, timings: Path | None = None, after_ms: float = 0, min_draws: int = 0) -> dict:
    timing_report, slow_frames = frame_timings(timings, after_ms, min_draws) if timings is not None else (None, set())
    with path.open(encoding="utf-8-sig", newline="") as handle:
        reader = csv.DictReader(handle)
        fields = tuple(reader.fieldnames or ())
        if fields == HEAD + BASE_COUNTERS:
            schema, counters = 1, BASE_COUNTERS
        elif fields == HEAD + BASE_COUNTERS + EXPERIMENT_COUNTERS:
            schema, counters = 2, BASE_COUNTERS + EXPERIMENT_COUNTERS
        else:
            raise ValueError("unrecognised or incomplete rendering-health CSV header")
        totals = dict.fromkeys(counters, 0)
        observed_rows = dict.fromkeys(counters, 0)
        first_observation = dict.fromkeys(counters, None)
        slow_events = dict.fromkeys(counters, 0)
        matched = set()
        rows, first_frame, last_frame = 0, None, None
        first_ms, last_ms = None, None
        for row in reader:
            line = reader.line_num
            if None in row or any(value is None for value in row.values()):
                raise ValueError(f"line {line}: truncated row or extra columns")
            if integer(row["schema_version"], "schema_version", line) != schema:
                raise ValueError(f"line {line}: schema version does not match the header")
            frame = integer(row["frame"], "frame", line)
            try:
                elapsed = float(row["elapsed_ms"])
            except (TypeError, ValueError) as error:
                raise ValueError(f"line {line}: invalid elapsed_ms") from error
            if not math.isfinite(elapsed) or elapsed < 0:
                raise ValueError(f"line {line}: elapsed_ms must be finite and nonnegative")
            if last_frame is not None and (frame < last_frame or elapsed < last_ms):
                raise ValueError(f"line {line}: observation order moved backwards")
            if rows == 0:
                first_frame, first_ms = frame, elapsed
            slow = frame in slow_frames
            if slow:
                matched.add(frame)
            for name in counters:
                count = integer(row[name], name, line)
                totals[name] += count
                if slow:
                    slow_events[name] += count
                if count:
                    observed_rows[name] += 1
                    if first_observation[name] is None:
                        first_observation[name] = {"present_id": frame, "elapsed_ms": elapsed}
            rows += 1
            last_frame, last_ms = frame, elapsed
    if rows == 0:
        raise ValueError("the CSV has no present observations; rendering was not validated")
    report = {
        "report_schema": 1,
        "input_schema": schema,
        "source_file": path.name,
        "present_observations": rows,
        "first_present_id": first_frame,
        "last_present_id": last_frame,
        "first_observation_ms": first_ms,
        "last_observation_ms": last_ms,
        "counters": {
            name: {
                "observed_events": totals[name],
                "present_rows_with_events": observed_rows[name],
                "first_observed_after_present": first_observation[name],
            }
            for name in counters
        },
        "not_recorded_by_this_schema": list(EXPERIMENT_COUNTERS) if schema == 1 else [],
        "interpretation": [
            "Rows are host observations at successful presents; the first row includes startup events.",
            "Counts do not identify the GPU frame or pixel that caused an observation.",
            "Draw/dispatch counters count rejected API requests; one indirect request can contain many GPU commands.",
            "Intentional omissions, diagnostic skips and pending compilation remain separate from completed failures.",
            "For unavailable pipelines, the state is sampled while recording the rejected request; a compiler worker can finish between rejection and this observation.",
            "RT size requests count requests, not failures. Refused memory candidates do not prove executed invalid access.",
            "Only instrumented paths are covered. Zero counters do not establish correct rendering or visual parity.",
        ],
    }
    if timing_report is not None:
        timing_report["slow_present_ids_with_health_observations"] = len(matched)
        timing_report["health_events_at_slow_present_ids"] = slow_events
        report["frame_timings"] = timing_report
        report["interpretation"].append(
            "Timing associations use present IDs from the same session. Timers overlap and can span intervals."
        )
    return report


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("csv", type=Path, help="the per-session rendering-health CSV")
    parser.add_argument("--frames", type=Path, help="the frame timing CSV from the same session")
    parser.add_argument("--after-seconds", type=float, default=0, help="omit initial intervals")
    parser.add_argument("--min-draws", type=int, default=0, help="minimum draws per sampled interval")
    args = parser.parse_args()
    if not math.isfinite(args.after_seconds) or args.after_seconds < 0 or args.min_draws < 0:
        parser.error("frame filters must be finite and nonnegative")
    try:
        report = summarise(args.csv, args.frames, args.after_seconds * 1000, args.min_draws)
    except (OSError, UnicodeError, ValueError, csv.Error) as error:
        parser.exit(2, f"Cannot summarise rendering-health data: {error}\n")
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
