"""A shared sampling interval establishes progress, not the order of individual operations."""

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from bench.network.contention.check import assess
from bench.network.contention.mixed import summarize

MIB = 1 << 20
PROGRESS = ("write_bytes", "accepted_bytes", "upload_bytes", "meter_bytes")
COUNTERS = (*PROGRESS, "upload_hits", "upload_misses", "jobs")


def evidence():
    rows = [dict(second=i, elapsed_ns=i * 10**9, sample_ns=0, service_ns=i * 100,
                 batches=[0, i], write_bytes=i * MIB, accepted_bytes=i * MIB,
                 upload_bytes=i * MIB, meter_bytes=i * MIB, jobs=i * 70,
                 upload_hits=i * 63, upload_misses=i) for i in range(5)]
    return dict(valid=True, seconds=4, warmup=0, sampling_protocol=2, start_bounds_ns=[10, 20], length=1 << 30,
                rate_bytes=16 * MIB, piece_bytes=MIB, timeline=rows, meter_bytes=4 * MIB)


class MixedProgress(unittest.TestCase):
    def test_each_interval_requires_writes_acceptance_and_both_upload_counters(self):
        for field in PROGRESS:
            with self.subTest(field=field):
                record = evidence()
                rows = record["timeline"]
                rows[2][field] = rows[1][field]
                summary = summarize(record)
                self.assertEqual(summary["active_seconds"], [1, 3, 4])
                self.assertTrue(summary["valid"])
                self.assertNotIn("start_lag_ns", summary)
                self.assertNotIn("execution_ns", summary)

    def test_separate_download_and_upload_intervals_fail_despite_window_progress(self):
        record = evidence()
        for row in record["timeline"]:
            second = row["second"]
            row["write_bytes"] = row["accepted_bytes"] = min(second, 2) * 2 * MIB
            row["upload_bytes"] = row["meter_bytes"] = max(0, second - 2) * 2 * MIB
        record.update(assess(record, "duplex"))
        self.assertTrue(record["valid"])
        summary = summarize(record)
        self.assertEqual(summary["active_seconds"], [])
        self.assertFalse(summary["valid"])

    def test_progress_cannot_rescue_excessive_sampling_cost(self):
        record = evidence()
        record["timeline"][2]["sample_ns"] = 40_000_001
        record.update(assess(record, "duplex"))
        self.assertFalse(record["sampling_ok"])
        summary = summarize(record)
        self.assertEqual(summary["active_seconds"], [1, 2, 3, 4])
        self.assertFalse(summary["valid"])

    def test_nonzero_origins_and_recovered_counter_rollbacks_are_rejected(self):
        for field in COUNTERS:
            for second in (0, 3):
                with self.subTest(field=field, second=second):
                    record = evidence()
                    record["timeline"][second][field] = 1
                    with self.assertRaises(ValueError):
                        summarize(record)

    def test_missing_extra_or_misnumbered_samples_are_rejected(self):
        for seconds in ([0, 1, 2, 3], [0, 1, 2, 3, 4, 5], [0, 1, 2, 2, 4], [1, 2, 3, 4, 5]):
            with self.subTest(seconds=seconds):
                record = evidence()
                rows = record["timeline"]
                record["timeline"] = [dict(rows[min(i, 4)], second=s)
                                      for i, s in enumerate(seconds)]
                with self.assertRaises(ValueError):
                    summarize(record)

    def test_other_protocols_and_fixture_settings_are_rejected(self):
        for field, value in dict(sampling_protocol=1, seconds=5, warmup=1, length=256 * MIB,
                                 rate_bytes=512 * MIB, piece_bytes=4 * MIB).items():
            with self.subTest(field=field):
                record = evidence()
                record[field] = value
                with self.assertRaises(ValueError):
                    summarize(record)


class MixedPlayback(unittest.TestCase):
    def test_a_read_before_the_receiver_starts_or_across_an_uncertain_boundary_does_not_count(self):
        record = evidence()
        record["timeline"][1]["meter_bytes"] = 0
        offers = [dict(ordinal=i, lag_ns=2, elapsed_ns=15, outcome=0 if i in (1, 4) else 3)
                  for i in range(16)]
        record["playback"] = dict(arrivals=offers, completed=2)
        # The second read may have started before the receiver was sampled.
        record["timeline"][1]["sample_ns"] = 13
        summary = summarize(record)
        self.assertEqual(summary["active_seconds"], [2, 3, 4])
        self.assertEqual(summary["active_reads"], [])
        self.assertFalse(summary["valid"])
        record["timeline"][1]["sample_ns"] = 12
        self.assertEqual(summarize(record)["active_reads"], [4])
        record["start_bounds_ns"] = [10, 10**9]
        self.assertFalse(summarize(record)["valid"])

    def test_all_offers_count_toward_lag_and_each_completed_read_excludes_its_own_lag(self):
        record = evidence()
        rows = []
        for i in range(16):
            outcome = i % 4
            rows.append(dict(ordinal=i, lag_ns=i + 1, outcome=outcome,
                             elapsed_ns=10**9 if outcome == 2 else 20,
                             accepted_ns=17 if outcome in (0, 2) else 0, pause=0))
        record["playback"] = dict(arrivals=rows, completed=4)
        summary = summarize(record)
        self.assertTrue(summary["valid"])
        self.assertEqual(summary["start_lag_ns"], {"count": 16, "p50": 8, "p95": 16})
        self.assertEqual(summary["execution_ns"], {"count": 4, "p50": 11, "p95": 19})

    def test_missing_pieces_leave_lag_observations_without_execution_percentiles(self):
        record = evidence()
        rows = [dict(ordinal=i, lag_ns=3, outcome=3, elapsed_ns=5, accepted_ns=0, pause=0)
                for i in range(16)]
        record["playback"] = dict(arrivals=rows, completed=0)
        record.update(assess(record, "playback"))
        summary = summarize(record)
        self.assertFalse(summary["valid"])
        self.assertEqual(summary["start_lag_ns"], {"count": 16, "p50": 3, "p95": 3})
        self.assertEqual(summary["execution_ns"], {"count": 0})


if __name__ == "__main__":
    unittest.main()
