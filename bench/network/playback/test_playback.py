"""The report refuses to publish partial pressure or unverifiable range samples."""

import unittest

from process import LENGTH, MIB, ProtocolError
from report import Evidence, PATTERNS, numbers, quantile


def receiving():
    run = Evidence(MIB, "seed", 1)
    run.event("download", ["100", "1", "4", "2", str(LENGTH), str(LENGTH),
                           "16", "10", "40", "4", "10"])
    return run


def sample(iteration=0, mode="Cold", seek=0, pending=1, width=MIB):
    return list(map(str, [iteration, mode, seek, 9 + iteration, 1, pending,
                          3, 20, width, 1, 0, 0, 1, 7, width // MIB]))


class PlaybackEvidence(unittest.TestCase):
    def test_the_slowest_one_and_five_percent_remain_visible(self):
        values = list(range(100, 0, -1))
        self.assertEqual([quantile(values, p) for p in (50, 95, 99)], [50, 95, 99])
        self.assertEqual(quantile([3, 7], 95), 7)

    def test_untrusted_counters_cannot_change_the_shape_of_a_report(self):
        for fields in ([], ["1", "2"], ["12x"], ["-1"], ["+3"], ["０"], ["00"],
                       [str(2**64 - 1)], ["1" * 22]):
            with self.subTest(fields=fields), self.assertRaises(ProtocolError):
                numbers(["pending"], fields)

    def test_an_active_setting_is_not_evidence_of_outstanding_uploads(self):
        for pending in (0, 33):
            with self.assertRaises(ProtocolError):
                receiving().event("control", sample(pending=pending))
        run = receiving()
        self.assertEqual(run.event("control", sample(pending=32))["pending"], 32)
        with self.assertRaises(ProtocolError):
            run.event("sample", sample(1, pending=0))

    def test_a_seek_inside_the_same_piece_still_reads_the_entire_piece(self):
        for mode, expected in (("Same", MIB), ("Cold", MIB), ("Resident", 0), ("Cross", MIB * 2)):
            run = receiving()
            with self.assertRaises(ProtocolError):
                run.event("control", sample(mode=mode, width=expected + 1))
            run.event("control", sample(mode=mode, width=expected))

    def test_readback_counts_cover_each_piece_without_charging_resident_borrows(self):
        for pattern, pieces, bad in (("Cold", 1, 0), ("Cross", 2, 1), ("Resident", 0, 1)):
            with self.subTest(pattern=pattern):
                fields = sample(mode=pattern, width=pieces * MIB)
                row = receiving().event("control", fields)
                self.assertEqual((row["inspections"], row["collections"]), (7, pieces))
                with self.assertRaises(ProtocolError):
                    receiving().event("control", fields[:-2])
                with self.assertRaises(ProtocolError):
                    receiving().event("control", [*fields[:-1], str(bad)])

    def test_missing_and_duplicate_samples_are_rejected_before_reporting(self):
        run = receiving()
        with self.assertRaises(ProtocolError):
            run.event("sample", sample(1))
        run.event("control", sample())
        with self.assertRaises(ProtocolError):
            run.event("control", sample())
        with self.assertRaises(ProtocolError):
            list(run.summaries())

    def test_warmup_is_excluded_and_each_complete_sink_needs_its_own_evidence(self):
        run = receiving()
        for iteration in (0, 1):
            for mode in PATTERNS:
                width = {"Cross": 2 * MIB, "Resident": 0}.get(mode, MIB)
                for seek in (0, 1):
                    run.event("sample" if iteration else "control", sample(iteration, mode, seek, 1, width))
        run.event("pump", ["1", "2", "2", "4"])
        run.event("measured", ["2", "2", "1", str(MIB), "4", str(LENGTH + 18 * MIB)])
        run.event("paused", ["1", "4", "2"])
        with self.assertRaises(ProtocolError):
            run.event("receiver", ["1", "4", "1", "2"])
        run.event("receiver", [str(LENGTH), "4", "1", "2"])
        run.event("closed", [])
        reports = list(run.summaries())
        self.assertEqual(len(reports), 8)
        for report in reports:
            self.assertEqual(report["inspections"], 7)
            self.assertEqual(report["collections"], report["read_bytes"] // MIB)
            self.assertEqual((report["n"], report["p95_ns"], report["p99_ns"]), (1, 10, 10))
