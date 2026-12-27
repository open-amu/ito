"""Refuse incomplete checkpoint traces even when aggregate elapsed time looks valid."""

import sys
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from bench.network.throughput import running
from bench.network.throughput.running import LENGTH, MIB, NS, decode, summarize


def trace():
    return decode(f"""save 0 10 1 0 0
save {30*NS} {30*NS+100} 2 1024 {1024*MIB}
save {60*NS} {60*NS+100} 3 3072 {3072*MIB}
flush 1 5 0
flush {30*NS+10} {30*NS+70} {1024*MIB}
flush {60*NS+10} {60*NS+80} {3072*MIB}
flush {71*NS} {71*NS+500} {LENGTH}
detach {74*NS} {75*NS} {LENGTH}
close {75*NS} {76*NS} {LENGTH}
transfer 20 {73*NS}
read 1000 1001 1002 0 0 0
read {30*NS+20} {30*NS+30} {30*NS+300} {1024*MIB} 1 0
read {40*NS} {40*NS+2} {40*NS+3} 0 0 65536
read {65*NS} {65*NS+1} {65*NS+5} 0 0 0
sample 100 110 {MIB}
sample {71*NS} {72*NS} {LENGTH}
""")


class Checkpoints(unittest.TestCase):
    def test_only_regular_reads_contribute_to_latency_and_full_possession_ends_the_clock(self):
        report = summarize(trace())
        self.assertEqual(report["regular_reads"], 3)
        self.assertEqual(report["read_ns"], {"p50": 3, "p95": 5})
        self.assertEqual(report["elapsed_ns"], 72 * NS - 20)
        self.assertEqual(report["flushes"][1]["reads_ns"], [50])
        self.assertEqual(report["flushes"][1]["polls_ns"], [40])
        self.assertEqual(report["flushes"][2]["reads_ns"], [])
        self.assertEqual(report["flushes"][3]["samples_ns"], [500])

    def test_a_short_download_or_missing_progress_between_saves_is_rejected(self):
        for name, index, field, value in (
                ("transfer", 0, 0, 12 * NS), ("sample", 1, 2, LENGTH-MIB),
                ("save", 2, 2, 2), ("save", 2, 3, 1024),
                ("flush", 2, 2, 2048 * MIB), ("flush", 2, 1, 61 * NS), ("close", 0, 2, LENGTH-1),
                ("read", 2, 3, 1024*MIB), ("read", 2, 1, 41*NS)):
            with self.subTest(name=name, index=index, field=field):
                rows = trace()
                rows[name][index][field] = value
                with self.assertRaises(ValueError):
                    summarize(rows)

    def test_a_stop_flush_or_a_late_sample_cannot_stand_in_for_completion(self):
        rows = trace()
        rows["flush"][-1] = [74 * NS, 74 * NS + 1, LENGTH]
        with self.assertRaises(ValueError):
            summarize(rows)
        rows = trace()
        rows["sample"][0][2] = LENGTH
        with self.assertRaises(ValueError):
            summarize(rows)

    def test_only_canonical_bounded_trace_fields_are_accepted(self):
        for record in ["", "sample 0 2", "other 1 2", "save -1 2 3 4 5", "read 1 0 3 0 0 0"]:
            with self.subTest(record=record), self.assertRaises(ValueError):
                decode(record)

    def test_a_stalled_candidate_cannot_hold_the_supervisor(self):
        with patch.object(running.supervisor, "ready", return_value=False):
            with self.assertRaises(TimeoutError):
                running.collect(Mock(), 0)

    def test_batch_switches_follow_per_file_thresholds_and_exclude_the_first_open(self):
        rows = {"batches": [[4, 2]], "batch": [[15*MIB, 2], [16*MIB, 1], [24*MIB, 1], [32*MIB, 2]]}
        running.check_batches(rows, 2, 32 * MIB)
        for bad in ({"batches": [[4, 3]]}, {"batch": rows["batch"][1:]},
                    {"batch": [[7*MIB, 2], *rows["batch"][1:]]},
                    {"batch": [[15*MIB, 3], *rows["batch"][1:]]},
                    {"batch": [[15*MIB, 1], *rows["batch"][1:]]}):
            with self.subTest(change=bad), self.assertRaises(ValueError):
                running.check_batches({**rows, **bad}, 2, 32 * MIB)

    def test_256_small_files_do_not_pool_their_writes_in_one_batch(self):
        running.check_batches({"batches": [[0, 0]], "batch": []}, 256, 1792 * MIB)
        with self.assertRaises(ValueError):
            running.check_batches({"batches": [[1, 0]], "batch": [[8*MIB, 1]]}, 256, 1792 * MIB)

    def test_batch_and_identity_records_stay_out_of_the_single_file_protocol(self):
        extra = "batch 8388608 1\npayload 2 0 1\nbatches 1 0"
        with self.assertRaises(ValueError):
            decode(extra)
        record = "transfer 0 1\nsave 0 1 1 0 0\nflush 0 1 0\ndetach 1 2 0\nclose 2 3 0\n"
        record += "sample 0 1 0\nread 0 1 1 0 0 0\n"
        self.assertEqual(decode(record + extra, True)["batch"], [[8388608, 1]])
        with self.assertRaises(ValueError):
            decode(record + extra.replace("batch 8388608 1", "batch 1"), True)
