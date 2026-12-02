#!/usr/bin/env python3
"""Independent CSV fixtures for the rendering observation report."""

import importlib.util
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("render_health_summary", Path(__file__).with_name("render-health-summary.py"))
summary = importlib.util.module_from_spec(spec)
spec.loader.exec_module(summary)

LEGACY = "schema_version,frame,elapsed_ms,placed_texture_uav_null,placed_texture_srv_null,incompatible_format_copies,late_depth_conversions,memory_fault_entries_observed,memory_pages_refused,rt_size_requests_recorded"
CURRENT = LEGACY + ",draw_dispatch_no_pipeline,draw_dispatch_intentionally_omitted,draw_dispatch_diagnostic_skip,draw_dispatch_pipeline_pending,draw_dispatch_shader_translation_failed,draw_dispatch_pipeline_refused,other_operation_refusals,texture_conversion_failures"


class SummaryTests(unittest.TestCase):
    def parse(self, text):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "session-render-health.csv"
            path.write_text(text, encoding="utf-8")
            return summary.summarise(path)

    def test_current_counts_are_deltas_and_keep_pending_omitted_and_failed_separate(self):
        result = self.parse(CURRENT + "\n"
            "2,10,25.000,0,0,0,0,0,0,3,0,7,0,11,2,0,0,1\n"
            "2,11,60.000,0,0,0,0,0,0,0,0,0,0,5,0,0,0,1\n")
        self.assertEqual(result["present_observations"], 2)
        self.assertEqual(result["counters"]["draw_dispatch_pipeline_pending"]["observed_events"], 16)
        self.assertEqual(result["counters"]["draw_dispatch_intentionally_omitted"]["observed_events"], 7)
        self.assertEqual(result["counters"]["draw_dispatch_shader_translation_failed"]["observed_events"], 2)
        self.assertEqual(result["counters"]["texture_conversion_failures"]["present_rows_with_events"], 2)
        self.assertEqual(result["counters"]["rt_size_requests_recorded"]["observed_events"], 3)
        self.assertEqual(result["counters"]["texture_conversion_failures"]["first_observed_after_present"], {"present_id": 10, "elapsed_ms": 25.0})

    def test_legacy_does_not_invent_zero_counts_for_unrecorded_events(self):
        result = self.parse(LEGACY + "\n1,1,0,0,0,0,0,0,0,0\n")
        self.assertNotIn("texture_conversion_failures", result["counters"])
        self.assertIn("texture_conversion_failures", result["not_recorded_by_this_schema"])

    def test_empty_truncated_mixed_schema_and_invalid_counts_fail(self):
        cases = [
            LEGACY + "\n",
            LEGACY + "\n1,1,0,0,0\n",
            LEGACY + "\n2,1,0,0,0,0,0,0,0,0\n",
            LEGACY + "\n1,1,0,-1,0,0,0,0,0,0\n",
            LEGACY + "\n1,1,0,1.5,0,0,0,0,0,0\n",
            LEGACY + "\n1,1,nan,0,0,0,0,0,0,0\n",
            LEGACY + "\n1,1,inf,0,0,0,0,0,0,0\n",
            LEGACY + "\n1,2,20,0,0,0,0,0,0,0\n1,1,30,0,0,0,0,0,0,0\n",
            LEGACY + "\n1,1,20,0,0,0,0,0,0,0\n1,2,10,0,0,0,0,0,0,0\n",
        ]
        for text in cases:
            with self.subTest(text=text):
                with self.assertRaises(ValueError):
                    self.parse(text)

    def test_shared_present_identifiers_are_allowed_without_assuming_gpu_attribution(self):
        result = self.parse(LEGACY + "\n1,4,20,0,0,0,0,1,0,0\n1,4,21,0,0,0,0,2,0,0\n")
        self.assertEqual(result["counters"]["memory_fault_entries_observed"]["observed_events"], 3)
        self.assertEqual(result["present_observations"], 2)

    def test_matching_frame_ids_highlight_slow_intervals_with_overlapping_timers(self):
        with tempfile.TemporaryDirectory() as folder:
            home = Path(folder)
            observations = home / "session-render-health.csv"
            observations.write_text(LEGACY + "\n1,1,20,0,0,0,1,0,0,0\n1,2,180,0,0,0,3,0,0,0\n", encoding="utf-8")
            timings = home / "session-frames.csv"
            timings.write_text("frame,elapsed_ms,frame_ms,draws,cpu_prepare_ms,pipeline_wait_ms\n"
                "1,20,20,100,2,0\n2,170,150,1001,120,110\n3,200,30,2000,19,0\n", encoding="utf-8")
            result = summary.summarise(observations, timings, after_ms=50, min_draws=1000)["frame_timings"]
            self.assertEqual(result["present_intervals"], 2)
            self.assertEqual(result["percentiles_ms"]["frame_ms"]["p99"], 150)
            self.assertEqual(result["slow_present_ids_with_health_observations"], 1)
            self.assertEqual(result["health_events_at_slow_present_ids"]["late_depth_conversions"], 3)
            self.assertEqual(result["slow_intervals_with_timer_at_least_70_percent_of_interval"],
                {"cpu_prepare_ms": 1, "pipeline_wait_ms": 1})


if __name__ == "__main__":
    unittest.main()
