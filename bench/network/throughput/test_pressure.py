"""A short pressure run can only explain disk work observed in its own interval."""

import io
import json
import os
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from bench.baseline.rounds import TrialFailure
from bench.network.throughput import pressure
from bench.network.throughput.fixtures import GIB, MIB


def four_active_sources():
    samples = [
        dict(second=i, elapsed_ns=i * 10**9, sample_ns=1000, connected=4,
             accepted_bytes=i * MIB, write_bytes=(i + 1) * MIB, read_bytes=i * MIB,
             upload_bytes=0, disk_upload_bytes=0, throttled_ns=5 * i, service_ns=7 * i,
             jobs=2 * i, queue_ns=120 * i, batches=[i, 2 * i, i] + [0] * 62)
        for i in range(7)
    ]
    return dict(timeline=samples, limit_bytes_s=GIB, source_bytes=[2 * MIB] * 4,
                piece_bytes=MIB, length=8 * GIB, plaintext_peers=4, source_count=4)


class Pressure(unittest.TestCase):
    def test_only_the_last_three_seconds_contribute_to_service_and_throughput(self):
        result = pressure.summarize(four_active_sources())
        self.assertEqual(result["goodput"], MIB)
        self.assertEqual(result["queue_ns_per_job"], 60)
        self.assertEqual(result["service_ns"], 21)
        self.assertEqual(result["throttled_ns"], 15)
        self.assertEqual(result["empty_turns"], 3)
        self.assertEqual(result["nonempty_turns"], 9)
        self.assertEqual(result["disk_requests"], 12)
        self.assertEqual(result["write_bytes"], 3 * MIB)

    def test_missing_reverse_or_unaccounted_payload_invalidates_the_run(self):
        for change in (dict(source_bytes=[0, GIB, GIB, GIB]), dict(source_bytes=[MIB] * 4),
                       dict(source_bytes=[GIB] * 3), dict(limit_bytes_s=GIB // 2)):
            with self.subTest(change=change), self.assertRaises(ValueError):
                pressure.summarize({**four_active_sources(), **change})
        for field, bad in (("connected", 3), ("upload_bytes", 1), ("disk_upload_bytes", 1),
                           ("accepted_bytes", 1), ("queue_ns", 0), ("batches", [0]),
                           ("batches", [0] * 65)):
            row = four_active_sources()
            row["timeline"][4][field] = bad
            with self.subTest(field=field), self.assertRaises(ValueError):
                pressure.summarize(row)

    def test_excess_sample_cost_or_no_steady_progress_cannot_produce_a_rate(self):
        for reason in ("sampling", "integrity"):
            row = four_active_sources()
            if reason == "sampling":
                row["timeline"][4]["sample_ns"] = 30_000_000
            else:
                for sample in row["timeline"][4:]:
                    sample["accepted_bytes"] = 3 * MIB
            with self.subTest(reason=reason), self.assertRaisesRegex(TrialFailure, reason):
                pressure.summarize(row)

    def test_disposable_slots_require_explicit_mode_and_a_bounded_physical_file(self):
        for length in (0, MIB - 1, 128 * MIB + 1):
            with self.subTest(length=length), self.assertRaises(ValueError):
                pressure.summarize(dict(four_active_sources(), reused_file_bytes=length), True)
        row = dict(four_active_sources(), reused_file_bytes=4 * MIB)
        self.assertEqual(pressure.summarize(row, True)["goodput"], MIB)
        with self.assertRaises(ValueError):
            pressure.summarize(row)
        with self.assertRaises(ValueError):
            pressure.summarize(four_active_sources(), True)

    def test_unsupported_mode_refuses_to_launch_any_participant(self):
        with patch.object(pressure, "measure") as launch:
            with self.assertRaises(ValueError):
                pressure.run("bare")
            launch.assert_not_called()

    def test_rejected_complete_runs_retain_the_timeline_without_publishing_a_rate(self):
        for reason, failure in (("integrity", ValueError), ("sampling", TrialFailure)):
            row = four_active_sources()
            if reason == "integrity":
                row["source_bytes"][0] = 0
            else:
                row["timeline"][4]["sample_ns"] = 31_000_000
            with (self.subTest(reason=reason), patch.object(sys, "platform", "linux"),
                  patch.dict(os.environ, ITO_LT_SEED="source", ITO_LT_BENCH="candidate"),
                  patch.object(pressure, "measure", return_value=row),
                  patch.object(pressure.shutil, "disk_usage") as usage,
                  patch.object(sys, "stdout", new_callable=io.StringIO) as output):
                usage.return_value.free = 16 * GIB
                with self.assertRaises(failure):
                    pressure.run("owner")
                record = json.loads(output.getvalue())
                self.assertEqual(record["rejected"], reason)
                self.assertTrue(record["diagnostic_only"])
                self.assertEqual(record["timeline"], row["timeline"])
                self.assertNotIn("window", record)
