"""Compare like-for-like four-round samples without choosing the shipping defaults."""

import json
import os
import sys
import tempfile
import unittest
from contextlib import contextmanager, nullcontext, redirect_stdout
from io import StringIO
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

import paced
import connections as study
import connections_peer as swarm
from check import ProtocolError

ARMS = (("download", 16), ("playback", 16), ("download", 100), ("playback", 100))
BLOCKS = study.LENGTH // paced.BLOCK


def row(mode, limit, elapsed=20_000_000_000, extra=0):
    return dict(mode=mode, limit=limit, senders=limit, rss_kib=20000, have_ns=elapsed, valid=True,
                waits=[1000] * (24 if mode == "playback" else 0), queue_peak=10, jobs=9000, queue_ns=90000,
                throttles=6, throttled_ns=500, payload_bytes=study.LENGTH + extra * paced.BLOCK,
                cpu_ns=125_000_000, disk_bytes=130 << 20, logical_bytes=129 << 20,
                request_count=BLOCKS + extra + 2, repeat_requests=extra + 2, requests_after_reply=1,
                send_count=BLOCKS + extra, cancel_count=3, late_cancels=1, cancelled_queued=2,
                late_replies=1, cancels_after_send=0, duplicate_after_cancel=0,
                duplicate_sends=extra, duplicate_blocks=extra, max_copies=2 if extra else 1,
                duplicates_requested_after_reply=int(extra > 0),
                duplicate_by_progress=[0, 0, extra, 0, 0])


def rows():
    return [dict(row(mode, limit), trial=i) for i, (mode, limit) in enumerate(study.ORDER, 1)]


class Comparison(unittest.TestCase):
    def test_only_the_production_ceiling_runs_all_arms_on_one_binary(self):
        checks = Mock()
        isolation = SimpleNamespace(ADDRESS="11.0.0.1", verify_target=checks)
        with tempfile.TemporaryDirectory() as directory, patch.object(study, "ROOT", Path(directory)), \
                patch.dict(sys.modules, wan_isolation=isolation), patch.dict(os.environ), \
                patch.object(sys, "path", sys.path.copy()), patch.object(study, "trial") as trial:
            cap = Path(directory) / "limits/bt_session_connections.inc"
            cap.parent.mkdir()
            for value in (16, 100, 201):
                cap.write_text(f"{value}\n")
                with self.assertRaisesRegex(ProtocolError, "ceiling"):
                    study.compare(None)
            trial.assert_not_called()
            cap.write_text("200\n")
            executable = object()

            def sample(bench, address, limit, mode):
                self.assertIs(bench, executable)
                self.assertEqual(address, isolation.ADDRESS)
                return {k: v for k, v in row(mode, limit).items() if k not in ("mode", "limit", "valid")}

            trial.side_effect = sample
            with redirect_stdout(StringIO()) as output:
                study.compare(executable)
            records = [json.loads(line) for line in output.getvalue().splitlines()]
            self.assertEqual(len(records), 17)
            self.assertEqual(checks.call_count, 17)
            self.assertEqual([(r["mode"], r["limit"]) for r in records[:-1]], list(study.ORDER))
            self.assertTrue(all(r["duplicate_bytes"] == 0 and not r["over_five_percent"] for r in records[:-1]))
            self.assertNotIn("chosen", records[-1])
            self.assertEqual(len(records[-1]["results"]), 4)

    def test_both_pipe_commands_match_the_reader_gate_payload_report_and_final_shutdown(self):
        child = SimpleNamespace(pid=42)
        before = dict(cpu_ns=1, timestamp_ns=1, logical_bytes=0, disk_bytes=0)
        after = dict(cpu_ns=200, timestamp_ns=30_000_000_000, logical_bytes=study.LENGTH, disk_bytes=0)

        @contextmanager
        def supply(seeds, topic, identity, start):
            self.assertEqual((len(seeds), topic, identity), (16, b"topic", b"id"))
            yield dict(start_ns=start(), senders=len(seeds), have_ns=20_000_000_000, payload_bytes=study.LENGTH)

        for mode in ("download", "playback"):
            report = f"verified {study.LENGTH} {study.LENGTH} 9 9000 90000 5 100"
            if mode == "playback":
                times = " ".join(f"{i * (5 << 20)},{i * 100000000},1000" for i in range(24))
                report += f" 24 {times}"
            else:
                report += " 0"
            signals = [b"armed 0", b"started", report.encode(), b"closed 0"]
            server = SimpleNamespace(getsockname=lambda: ("11.0.0.1", 30313))
            with patch.object(study, "measured", return_value=nullcontext(child)), \
                    patch.object(study, "endpoint", side_effect=lambda _: nullcontext(server)), \
                    patch.object(paced, "torrent", return_value=b"topic"), patch.object(paced, "verify") as verify, \
                    patch.object(swarm, "announce", return_value=b"id"), patch.object(swarm, "supply", supply), \
                    patch.object(study, "sample", side_effect=[SimpleNamespace(sockets=n) for n in (16, 0)]), \
                    patch.object(study, "counters", side_effect=[before, after]), \
                    patch.object(study.time, "monotonic_ns", side_effect=[1, 21_000_000_000]), \
                    patch.object(study, "message", side_effect=signals), patch.object(study, "send") as send, \
                    patch.object(study, "high_water", return_value=20000), patch.object(study, "finish") as finish:
                observed = study.trial(None, "11.0.0.1", 16, mode)
            self.assertEqual(observed["playback_hashes"], 24 if mode == "playback" else 0)
            self.assertEqual([call.args[1] for call in send.call_args_list],
                             [f"connections\n30313\n16\n{mode}\n".encode(), b"next\n",
                              f"{study.LENGTH}\n".encode(), b"next\n", b"next\n"])
            finish.assert_called_once()
            verify.assert_called_once()

    def test_four_balanced_orders_include_every_directed_transition(self):
        orders = [study.ORDER[i:i + 4] for i in range(0, 16, 4)]
        self.assertEqual(len(study.ORDER), 16)
        for group in [*orders, *zip(*orders)]:
            self.assertEqual(sorted(group), sorted(ARMS))
        self.assertEqual(len({pair for group in orders for pair in zip(group, group[1:])}), 12)

    def test_only_download_excess_above_five_percent_requires_investigation(self):
        samples = rows()
        for sample in samples:
            arm = sample["mode"], sample["limit"]
            extra = 409 if arm == ("download", 16) else 410
            sample.update(row(*arm, extra=extra))
        result = study.summary(samples)
        self.assertNotIn("chosen", result)
        self.assertEqual(result["investigate"], [s["trial"] for s in samples
                                                if s["mode"] == "download" and s["limit"] == 100])
        for arm in result["results"]:
            self.assertNotIn("eligible", arm)
            over = (arm["mode"], arm["limit"]) != ("download", 16)
            self.assertEqual(len(arm["over_five_percent"]), 4 if over else 0)
            self.assertEqual(arm["duplicate_bytes"], (410 if over else 409) * 4 * paced.BLOCK)
            self.assertEqual(arm["duplicates_requested_after_reply"], 4)
            self.assertEqual(arm["cancelled_queued"], 8)
            self.assertEqual(arm["late_replies"], 4)

    def test_download_has_no_seek_and_no_playback_sample_can_omit_one(self):
        sent = 128 << 20
        download = f"verified {sent} {sent} 9 9000 90000 5 100 0".encode()
        self.assertEqual(study.parse(download, sent, 16, "download")["waits"], [])
        for mode, payload in (("playback", download), ("download", download + b" 0,0,1"),
                              ("download", download[:-1] + b"1"),
                              ("invalid", download)):
            with self.assertRaises(ProtocolError):
                study.parse(payload, sent, 16, mode)

    def test_pool_only_the_96_matching_waits_without_a_default_selection_gate(self):
        samples = rows()
        for sample in samples:
            if sample["mode"] == "playback" and sample["limit"] == 100:
                sample.update(rss_kib=23000, have_ns=5_000_000_000)
        waits = next(s["waits"] for s in samples if s["mode"] == "playback" and s["limit"] == 100)
        waits[:4] = [4000] * 4
        for expected in (1000, 4000):
            arms = {(r["mode"], r["limit"]): r for r in study.summary(samples)["results"]}
            self.assertIsNone(arms["download", 16]["wait_ns"])
            self.assertEqual(arms["playback", 16]["wait_ns"], [1000, 1000])
            self.assertEqual(arms["playback", 100]["wait_ns"], [1000, expected])
            self.assertEqual(arms["playback", 100]["rss_kib"], 23000)
            self.assertEqual(arms["playback", 100]["bytes_s"], round(study.LENGTH / 5))
            waits[4] = 4000

    def test_missing_round_idle_peer_or_lost_queue_statistics_invalidates_every_arm(self):
        for invalid in (rows()[:-1], list(reversed(rows()))):
            with self.assertRaises(ProtocolError):
                study.summary(invalid)
        for key, bad in dict(valid=False, waits=[1] * 23, senders=15, queue_peak=0,
                             have_ns=1000, jobs=0, rss_kib=0, payload_bytes=1,
                             repeat_requests=1, duplicate_sends=1, late_replies=2, late_cancels=2,
                             cancelled_queued=0, duplicate_after_cancel=1, send_count=BLOCKS + 1,
                             requests_after_reply=3, duplicates_requested_after_reply=1,
                             duplicate_by_progress=[0, 0, 0, 1, 0]).items():
            samples = rows()
            samples[0][key] = bad
            with self.subTest(key=key), self.assertRaises(ProtocolError):
                study.summary(samples)

    def test_the_peer_and_client_must_agree_on_payload_and_positions(self):
        sent = 128 << 20
        times = " ".join(f"{i * (5 << 20)},{i * 100000000},1000" for i in range(24))
        good = f"verified {sent} {sent} 9 9000 90000 5 100 24 {times}".encode()
        self.assertEqual(study.parse(good, sent, 16, "playback")["waits"], [1000] * 24)
        for line in [good[:-5], good + b" 1", good.replace(b"0,0,", b"1,0,", 1),
                     good.replace(b" 9 ", b" 0 "), good.replace(b" 24 ", b" 23 "),
                     good.replace(b"100000000,", b"1,", 1)]:
            with self.assertRaises(ProtocolError):
                study.parse(line, sent, 100, "playback")
        with self.assertRaises(ProtocolError):
            study.parse(good, sent + 16384, 16, "playback")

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
            line = f"verified {sent} {sent} 9 9000 90000 5 100 24 {times}".encode()
            with self.assertRaises(ProtocolError):
                study.parse(line, sent, 100, "playback")

    def test_each_of_a_hundred_peers_can_pause_for_the_same_64_disk_jobs(self):
        sent = 128 << 20
        times = " ".join(f"{i * (5 << 20)},{i * 100000000},1000" for i in range(24))
        line = f"verified {sent} {sent} 64 9000 90000 14000 100 24 {times}".encode()
        self.assertEqual(study.parse(line, sent, 100, "playback")["throttles"], 14000)
        with self.assertRaises(ProtocolError):
            study.parse(line, sent, 16, "playback")
        for bad in [line.replace(b"14000 ", b"14001 "), line.replace(b"14000 ", b"0 "),
                    line.replace(b"14000 100 ", b"1 45000000001 ")]:
            with self.assertRaises(ProtocolError):
                study.parse(bad, sent, 100, "playback")

    def test_the_large_object_uses_the_same_numbered_blocks_and_a_distinct_identity(self):
        with tempfile.TemporaryDirectory() as directory:
            target = Path(directory) / "sample.torrent"
            old = paced.torrent(target, 256 << 10)
            new = paced.torrent(target, 256 << 10, length=128 << 20)
            self.assertNotEqual(old, new)
            self.assertIn(b"lengthi134217728e", target.read_bytes())
            self.assertIn(b"6:pieces10240:", target.read_bytes())
