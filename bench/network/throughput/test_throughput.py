"""Throughput samples require exact content, complete groups and bounded peers."""

import hashlib
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import check
from peer import Peer, ProtocolError, parse
from run import PYTHON


class Exchange(unittest.TestCase):
    def test_candidate_usage_covers_the_process_through_its_last_write_on_windows(self):
        code = """
from pathlib import Path
input()
Path("payload").write_bytes(bytes(65536))
"""
        with tempfile.TemporaryDirectory() as directory:
            with Peer(Path(directory) / "candidate", PYTHON, "-B", "-c", code) as peer:
                with check.candidate_usage(peer.child) as usage:
                    self.assertEqual(usage, {})
                    peer.send("go")
                    peer.finish()
                if os.name == "nt":
                    self.assertGreaterEqual(usage["process_write_bytes"], 65536)
                    self.assertGreaterEqual(usage["cpu_100ns"], 0)
                else:
                    self.assertEqual(usage, {})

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
                peer = Peer(Path(directory) / "sink", PYTHON, "-B", "-c", code)
                with self.assertRaises(ProtocolError), peer:
                    peer.expect("ready", 1)
                self.assertIsNotNone(peer.child.returncode)
                self.assertTrue(peer.child.stdout.closed and peer.child.stdin.closed)

    def test_killed_writer_leaves_temporary_profiles_under_supervisor_cleanup(self):
        code = """
import os
from pathlib import Path
for key in ("TMPDIR", "TMP", "TEMP"):
    (Path(os.environ[key]) / key).touch()
print("saved", flush=True)
input()
"""
        with tempfile.TemporaryDirectory() as parent, patch.dict(os.environ, TMP=parent, TEMP=parent):
            with tempfile.TemporaryDirectory(dir=parent) as directory:
                trial = Path(directory).resolve()
                with Peer(trial / "sender", PYTHON, "-B", "-c", code) as peer:
                    peer.expect("saved")
                self.assertNotEqual(peer.child.returncode, 0)
                self.assertTrue((trial / "TMPDIR").is_file())
                expected = trial if os.name == "nt" else Path(parent)
                for key in ("TMP", "TEMP"):
                    with self.subTest(key=key):
                        self.assertTrue((expected / key).is_file(), key)
                        self.assertEqual(os.environ[key], parent)
            self.assertFalse(trial.exists())


class Measurement(unittest.TestCase):
    def test_source_cannot_report_unexpected_limits_or_reverse_payload(self):
        rate = str(check.RATE)
        for quota, limits in (("uncapped", ("0", "0")), ("upload-only", (rate, "0")),
                              ("bidirectional", (rate, rate))):
            with self.subTest(quota=quota):
                report = [str(check.LENGTH), "0", *limits]
                check.verify_source(report, quota)
                for index in range(len(report)):
                    changed = report.copy()
                    changed[index] = "1"
                    with self.subTest(index=index), self.assertRaises(ProtocolError):
                        check.verify_source(changed, quota)

    def test_startup_timing_cannot_replace_or_exceed_the_full_transfer(self):
        record = check.timings("seed", [str(check.LENGTH), "900", "10", "600"])
        self.assertEqual(record, {"seed_us": 900, "seed_first_payload_us": 10,
                                  "seed_four_mib_us": 600})
        for total, first, four in ((900, 0, 600), (900, 601, 600), (900, 10, 901)):
            with self.subTest(total=total, first=first, four=four), self.assertRaises(ProtocolError):
                check.timings("download", [str(check.LENGTH), str(total), str(first), str(four)])
        with self.assertRaises(ProtocolError):
            check.timings("download", [str(check.LENGTH - 1), "900", "10", "600"])

    def test_both_receivers_must_match_the_pinned_source_through_eof(self):
        data = b"abcdefgh"
        with tempfile.TemporaryDirectory() as directory, patch.multiple(
                check, MIB=4, LENGTH=len(data), FIXTURE=hashlib.sha256(data).hexdigest()):
            root = Path(directory)
            parent = root / "candidate"
            if os.name == "nt":
                parent /= "private"
            files = [root / "source/sample.bin", root / "candidate/sample.bin",
                     parent / "task/payload-1", root / "sink/sample.bin"]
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

    @unittest.skipUnless(os.name == "nt", "Windows registers a protected child directory")
    def test_an_inherited_directory_cannot_supply_the_managed_payload(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            wrong = root / "candidate/task/payload-1"
            wrong.parent.mkdir(parents=True)
            wrong.touch()
            with self.assertRaises(ProtocolError):
                check.managed_payload(root)

    def test_incomplete_and_duplicate_groups_cannot_yield_a_ratio(self):
        rows = [dict(mode=mode, bytes=rate * check.MIB, seed_us=duration,
                     piece_bytes=check.MIB, source_quota="uncapped")
                for mode, duration in (("bare", 1_000_000), ("managed", 2_000_000))
                for rate in (32, 48, 96)]
        result = check.summary([dict(mode="unserviced"), *rows], "seed")
        self.assertEqual(result["bare"], dict(median_mib_s=48, mad_mib_s=16))
        self.assertEqual(result["managed"], dict(median_mib_s=24, mad_mib_s=8))
        self.assertEqual(result["ratio"], 0.5)
        for malformed in (rows[:-1], [*rows, rows[0]],
                          [*rows[:-1], dict(rows[-1], piece_bytes=4 * check.MIB)],
                          [*rows[:-1], dict(rows[-1], source_quota="bidirectional")]):
            with self.assertRaises(ProtocolError):
                check.summary(malformed, "seed")

    def test_unknown_width_or_mode_cannot_launch_a_peer(self):
        for width, mode in ((check.MIB + 1, "bare"), (check.MIB, "unknown")):
            with self.subTest(width=width, mode=mode), self.assertRaises(ProtocolError):
                check.sample(width, mode, Path("."), "uncapped")
        with self.assertRaises(ProtocolError):
            check.sample(check.MIB, "bare", Path("."), "unknown")
