"""Reject the wrong sample, incomplete evidence or a relaxed selection rule."""

import tempfile
import unittest
from unittest.mock import patch
from pathlib import Path

import paced
import connections as study
from check import ProtocolError


def row(limit, elapsed=20_000_000_000, rss=20000, wait=1000):
    return dict(limit=limit, senders=limit, rss_kib=rss, have_ns=elapsed, valid=True,
                waits=[wait] * 24, queue_peak=10, jobs=9000, queue_ns=90000,
                throttles=6, throttled_ns=500, payload_bytes=128 << 20, cpu_ns=125_000_000,
                disk_bytes=130 << 20, logical_bytes=129 << 20)


def rows(**values):
    return [row(n, **values.get(f"n{n}", {})) for n in study.ORDER]


class Comparison(unittest.TestCase):
    def test_a_normal_build_below_the_largest_trial_refuses_before_starting_any_client(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(study, "ROOT", Path(directory)), \
                patch.object(study, "trial") as trial:
            cap = Path(directory) / "limits/bt_session_connections.inc"
            cap.parent.mkdir()
            cap.write_text("16\n")
            with self.assertRaisesRegex(ProtocolError, "trial ceiling"):
                study.compare(None)
            trial.assert_not_called()

    def test_four_balanced_orders_include_every_directed_transition(self):
        orders = [study.ORDER[i:i+4] for i in range(0, 16, 4)]
        self.assertEqual(len(study.ORDER), 16)
        for group in [*orders, *zip(*orders)]:
            self.assertEqual(sorted(group), [16, 32, 64, 100])
        self.assertEqual(len({pair for group in orders for pair in zip(group, group[1:])}), 12)

    def test_a_speed_gap_of_exactly_five_percent_is_not_eligible(self):
        best = dict(elapsed=19_000_000_000)
        self.assertEqual(study.summary(rows(n64=best, n100=best))["chosen"], 64)
        self.assertEqual(study.summary(rows(n16=dict(elapsed=19_999_999_999), n64=best))["chosen"], 16)

    def test_ten_percent_is_inclusive_and_neither_guard_can_be_traded(self):
        start = dict(elapsed=24_000_000_000)
        exact = dict(wait=1100, rss=22000)
        for outside in [dict(wait=1101), dict(rss=22001)]:
            self.assertEqual(study.summary(rows(n16=start, n32=outside, n64=exact))["chosen"], 64)
            self.assertEqual(study.summary(rows(n16=start, n32=outside, n64=outside, n100=outside))["chosen"], 16)
        self.assertEqual(study.summary(rows(n16=start, n32=exact))["chosen"], 32)

    def test_pool_all_96_observations_and_use_nearest_rank(self):
        samples = rows(n16=dict(elapsed=24_000_000_000))
        waits = next(r["waits"] for r in samples if r["limit"] == 32)
        waits[:4] = [4000] * 4
        self.assertEqual(study.summary(samples)["chosen"], 32)
        waits[4] = 4000
        self.assertEqual(study.summary(samples)["chosen"], 64)

    def test_missing_round_idle_peer_or_lost_queue_statistics_invalidates_every_arm(self):
        for invalid in (rows()[:-1], list(reversed(rows()))):
            with self.assertRaises(ProtocolError):
                study.summary(invalid)
        for key, bad in dict(valid=False, waits=[1] * 23, senders=15, queue_peak=0,
                             have_ns=1000, jobs=0, rss_kib=0, payload_bytes=1).items():
            samples = rows()
            samples[0][key] = bad
            with self.assertRaises(ProtocolError):
                study.summary(samples)

    def test_the_peer_and_client_must_agree_on_payload_and_positions(self):
        sent = 128 << 20
        times = " ".join(f"{i * (5 << 20)},{i * 100000000},1000" for i in range(24))
        good = f"verified {sent} {sent} 9 9000 90000 5 100 {times}".encode()
        self.assertEqual(study.parse(good, sent, 16)["waits"], [1000] * 24)
        for line in [good[:-5], good + b" 1", good.replace(b"0,0,", b"1,0,", 1),
                     good.replace(b" 9 ", b" 0 "), good.replace(b"100000000,", b"1,", 1)]:
            with self.assertRaises(ProtocolError):
                study.parse(line, sent, 100)
        with self.assertRaises(ProtocolError):
            study.parse(good, sent + 16384, 16)

    def test_report_process_costs_for_the_same_work_and_reject_missing_counters(self):
        sample = rows()
        result = study.summary(sample)["results"][0]
        self.assertEqual(result["cpu_s_gib"], 1)
        self.assertEqual(result["disk_bytes"], 130 << 20)
        self.assertEqual(result["logical_bytes"], 129 << 20)
        for key, value in dict(cpu_ns=0, disk_bytes=-1, logical_bytes=(128 << 20) - 1).items():
            sample = rows()
            sample[0][key] = value
            with self.assertRaises(ProtocolError):
                study.summary(sample)

    def test_the_first_seek_must_start_before_the_fastest_block(self):
        sent = 128 << 20
        for first in [20_833_334, 100_000_000]:
            times = " ".join(f"{i * (5 << 20)},{first + i * 100000000},1000" for i in range(24))
            line = f"verified {sent} {sent} 9 9000 90000 5 100 {times}".encode()
            with self.assertRaises(ProtocolError):
                study.parse(line, sent, 100)

    def test_each_of_a_hundred_peers_can_pause_for_the_same_64_disk_jobs(self):
        sent = 128 << 20
        times = " ".join(f"{i * (5 << 20)},{i * 100000000},1000" for i in range(24))
        line = f"verified {sent} {sent} 64 9000 90000 14000 100 {times}".encode()
        self.assertEqual(study.parse(line, sent, 100)["throttles"], 14000)
        with self.assertRaises(ProtocolError):
            study.parse(line, sent, 64)
        for bad in [line.replace(b"14000 ", b"14001 "), line.replace(b"14000 ", b"0 "),
                    line.replace(b"14000 100 ", b"1 45000000001 ")]:
            with self.assertRaises(ProtocolError):
                study.parse(bad, sent, 100)

    def test_the_large_object_uses_the_same_numbered_blocks_and_a_distinct_identity(self):
        with tempfile.TemporaryDirectory() as directory:
            target = Path(directory) / "sample.torrent"
            old = paced.torrent(target, 256 << 10)
            new = paced.torrent(target, 256 << 10, length=128 << 20)
            self.assertNotEqual(old, new)
            self.assertIn(b"lengthi134217728e", target.read_bytes())
            self.assertIn(b"6:pieces10240:", target.read_bytes())
