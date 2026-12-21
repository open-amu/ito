"""Throughput samples require exact content, complete groups and bounded peers."""

import hashlib
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import check
from peer import Peer, ProtocolError, parse


class Exchange(unittest.TestCase):
    def test_identity_carries_only_one_v1_topic_and_a_real_port(self):
        topic = "magnet:?xt=urn:btih:" + "a" * 40
        for port in ("1", "65535"):
            data = f"source {port} {topic}".encode()
            self.assertEqual(parse(data, "source", "source", 2), [port, topic])
        for port in ("0", "65536", "-1", "1.1", "02", "+80"):
            with self.subTest(port=port), self.assertRaises(ProtocolError):
                parse(f"source {port} {topic}".encode(), "source", "source", 2)
        for invalid in (topic[:-1], topic + "&tr=http://example.invalid", topic + " 1"):
            with self.subTest(invalid=invalid), self.assertRaises(ProtocolError):
                parse(f"source 1 {invalid}".encode(), "source", "source", 2)

    def test_wrong_stage_non_ascii_and_oversized_counters_fail_closed(self):
        self.assertEqual(parse(b"held 0", "candidate", "held", 1), ["0"])
        for data in (b"sent 0", b"held \xff", b"held 1 2", b"held 12345678901234567"):
            with self.subTest(data=data), self.assertRaises(ProtocolError):
                parse(data, "candidate", "held", 1)

    def test_early_exit_or_malformed_reply_reaps_the_peer(self):
        for code in ("pass", "print('invalid', flush=True); input()"):
            with self.subTest(code=code), tempfile.TemporaryDirectory() as directory:
                peer = Peer(Path(directory) / "sink", sys.executable, "-B", "-c", code)
                with self.assertRaises(ProtocolError), peer:
                    peer.expect("ready", 1)
                self.assertIsNotNone(peer.child.returncode)
                self.assertTrue(peer.child.stdout.closed and peer.child.stdin.closed)


class Measurement(unittest.TestCase):
    def test_both_receivers_must_match_the_pinned_source_through_eof(self):
        data = b"abcdefgh"
        with tempfile.TemporaryDirectory() as directory, patch.multiple(
                check, MIB=4, LENGTH=len(data), FIXTURE=hashlib.sha256(data).hexdigest()):
            root = Path(directory)
            files = [root / "source/sample.bin", root / "candidate/sample.bin",
                     root / "candidate/task/payload-1", root / "sink/sample.bin"]
            for path in files:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(data)
            for managed in (False, True):
                check.compare(root, managed)
                for path in (files[0], files[2 if managed else 1], files[3]):
                    for bad in (data[::-1], data[:-1], data + b"x"):
                        path.write_bytes(bad)
                        with self.subTest(path=path.name, bad=bad), self.assertRaises(ProtocolError):
                            check.compare(root, managed)
                        path.write_bytes(data)
            files[2].with_name("payload-2").write_bytes(data)
            with self.assertRaises(ProtocolError):
                check.compare(root, True)

    def test_incomplete_and_duplicate_groups_cannot_yield_a_ratio(self):
        rows = [dict(mode=mode, bytes=rate * check.MIB, seed_us=duration)
                for mode, duration in (("bare", 1_000_000), ("managed", 2_000_000))
                for rate in (32, 48, 96)]
        result = check.summary([dict(mode="unserviced"), *rows], "seed")
        self.assertEqual(result["bare"], dict(median_mib_s=48, mad_mib_s=16))
        self.assertEqual(result["managed"], dict(median_mib_s=24, mad_mib_s=8))
        self.assertEqual(result["ratio"], 0.5)
        for malformed in (rows[:-1], [*rows, rows[0]]):
            with self.assertRaises(ProtocolError):
                check.summary(malformed, "seed")

    def test_unknown_width_or_mode_cannot_launch_a_peer(self):
        for width, mode in ((check.MIB + 1, "bare"), (check.MIB, "unknown")):
            with self.subTest(width=width, mode=mode), self.assertRaises(ProtocolError):
                check.sample(width, mode, Path("."))
