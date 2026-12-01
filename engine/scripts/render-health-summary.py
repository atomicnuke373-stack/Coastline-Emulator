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


def integer(value: str | None, name: str, line: int) -> int:
    if value is None or not value.isascii() or not value.isdigit():
        raise ValueError(f"line {line}: {name} must be an unsigned integer")
    return int(value)


def summarise(path: Path) -> dict:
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
            for name in counters:
                count = integer(row[name], name, line)
                totals[name] += count
                if count:
                    observed_rows[name] += 1
                    if first_observation[name] is None:
                        first_observation[name] = {"present_id": frame, "elapsed_ms": elapsed}
            rows += 1
            last_frame, last_ms = frame, elapsed
    if rows == 0:
        raise ValueError("the CSV has no present observations; rendering was not validated")
    return {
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


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("csv", type=Path, help="the per-session rendering-health CSV")
    args = parser.parse_args()
    try:
        report = summarise(args.csv)
    except (OSError, UnicodeError, ValueError, csv.Error) as error:
        parser.exit(2, f"Cannot summarise rendering-health data: {error}\n")
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
