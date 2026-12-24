"""Diagnostic profiles must not change baseline commands or discard rejected observations."""

from copy import deepcopy
import io
import json
import os
from pathlib import Path
import sys
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from bench.network.contention import check, mixed
from bench.network.throughput.fixtures import GIB, MIB


def separate_directions():
    rows = []
    for second in range(5):
        received = min(second, 2)
        sent = max(0, second - 2)
        rows.append(dict(second=second, elapsed_ns=second * 10**9, sample_ns=1000,
                         service_ns=second * 10000, batches=[0, second] + [0] * 63,
                         write_bytes=received * MIB, accepted_bytes=received * MIB,
                         upload_bytes=sent * MIB, meter_bytes=sent * MIB,
                         upload_hits=63 * sent, upload_misses=sent, jobs=65 * received + 2 * sent))
    record = dict(timeline=rows, seconds=4, warmup=0, sampling_protocol=2, length=GIB,
                  piece_bytes=MIB, rate_bytes=16 * MIB, meter_bytes=2 * MIB)
    record.update(check.assess(record, "duplex"))
    return record


class Profiles(unittest.TestCase):
    def test_full_and_smoke_keep_their_original_transfer_settings_even_for_four_seconds(self):
        binary = Path("candidate")
        fixtures = Path("fixtures")
        checkpoint, reap = Mock(), Mock()
        for seconds, width, smoke in ((4, MIB, False), (75, MIB, False), (660, 4 * MIB, False),
                                      (4, MIB, True), (75, 4 * MIB, True)):
            with (self.subTest(seconds=seconds, width=width, smoke=smoke),
                  patch.object(check, "transfer") as transfer):
                result = check.execute(binary, "duplex", True, seconds=seconds, piece_bytes=width,
                                       smoke=smoke, fixtures=fixtures, checkpoint=checkpoint, reap=reap)
                self.assertIs(result, transfer.return_value)
                transfer.assert_called_once_with(
                    binary, "duplex", True, profile="smoke" if smoke else "full",
                    seconds=5 if smoke else seconds, piece_bytes=width,
                    length=256 * MIB if smoke else 64 * GIB, rate=(16 if smoke else 512) * MIB,
                    fixtures=fixtures, checkpoint=checkpoint, reap=reap)

    def test_mixed_preserves_samples_before_rejecting_nonoverlapping_directions(self):
        for host, pump in (("owner", False), ("pump", True), ("wait", True)):
            record = separate_directions()
            self.assertTrue(record["valid"])
            with (self.subTest(host=host), patch.object(sys, "platform", "linux"),
                  patch.dict(os.environ, ITO_LT_BENCH="candidate"),
                  patch.object(mixed, "transfer", return_value=deepcopy(record)) as transfer,
                  patch.object(sys, "stdout", new_callable=io.StringIO) as output):
                with self.assertRaises(ValueError):
                    mixed.run("duplex", host)
                transfer.assert_called_once_with(
                    Path("candidate"), "duplex", pump,
                    profile="mixed-wait" if host == "wait" else "mixed", seconds=4,
                    piece_bytes=MIB, length=GIB, rate=16 * MIB, checkpoint=None, reap=None)
                rejected = json.loads(output.getvalue())
                self.assertTrue(rejected["diagnostic_only"])
                self.assertEqual((rejected["workload"], rejected["host"]), ("duplex", host))
                self.assertEqual(rejected["timeline"], record["timeline"])
                self.assertFalse(rejected["valid"])
                self.assertFalse(rejected["summary"]["valid"])
                self.assertNotIn("playback", rejected)

    def test_wait_evidence_matches_each_extra_turn_and_cannot_replace_an_ordinary_reply(self):
        raw = "6 0 3 2 90 20 103".split()
        self.assertEqual(check.finished(raw, True, True),
                         dict(host_turns=6, stop_ns=0, notifications=3, timeouts=2,
                              wait_ns=90, peak_wait_ns=20, host_join_ns=103))
        for fields, pump, wait in (
            (raw, True, False), (raw, False, True), (raw[:2], True, True),
            ("6 0 0 5 90 20 103".split(), True, True),
            ("7 0 3 2 90 20 103".split(), True, True),
            ("6 0 3 2 101 20 103".split(), True, True),
            ("6 0 3 2 19 20 103".split(), True, True),
        ):
            with self.assertRaises(ValueError):
                check.finished(fields, pump, wait)

    def test_wait_only_accepts_the_bounded_mixed_profile_before_launch(self):
        valid = dict(binary=Path("candidate"), workload="duplex", pump=True, profile="mixed-wait",
                     seconds=4, piece_bytes=MIB, length=GIB, rate=16 * MIB)
        with patch.object(check, "participant") as launch:
            for change in (dict(workload="control"), dict(pump=False), dict(seconds=5),
                           dict(piece_bytes=4 * MIB), dict(length=64 * GIB), dict(rate=MIB)):
                with self.assertRaises(ValueError):
                    check.transfer(**dict(valid, **change))
            launch.assert_not_called()
