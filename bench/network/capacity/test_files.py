"""An incomplete folder, a repeated transfer or a stale checkpoint cannot count."""

import hashlib
import io
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from check import ProtocolError
import files
from file_payload import prepare, verify
from piece_peer import BLOCK, deliver


class Files(unittest.TestCase):
    def test_prepared_replies_match_the_advertised_pieces_in_any_request_order(self):
        data, topic, replies = prepare(2, 2 * BLOCK)
        chunks = [struct.pack("<I", n) * (BLOCK // 4) for n in range(4)]
        hashes = b"".join(hashlib.sha1(chunks[i] + chunks[i + 1]).digest() for i in (0, 2))
        info = (b"d5:filesld6:lengthi32768e4:pathl4:0000eed6:lengthi32768e4:pathl4:0001eee"
                b"4:name1:x12:piece lengthi32768e6:pieces40:" + hashes + b"e")
        self.assertEqual(data, b"d4:info" + info + b"e")
        self.assertEqual(topic, hashlib.sha1(info).digest())
        requests, expected = bytearray(), []
        for n in (1, 3, 0, 2):
            slot, offset = n // 2, n % 2 * BLOCK
            requests.extend(struct.pack("!IBIII", 13, 6, slot, offset, BLOCK))
            expected.append(struct.pack("!IBII", BLOCK + 9, 7, slot, offset) + chunks[n])
        sent = []
        with patch("piece_peer._block", side_effect=AssertionError("expensive timed generation")):
            deliver(io.BytesIO(requests), sent.append, 2 * BLOCK, range(2), prepared=replies)
        self.assertEqual(sent, expected)
        with self.assertRaises(ProtocolError):
            deliver(io.BytesIO(requests[:17] * 4), sent.append, 2 * BLOCK, range(2), prepared=replies)

    def test_only_owned_outputs_in_the_right_order_count(self):
        with tempfile.TemporaryDirectory() as temporary:
            work = Path(temporary)
            root = work / "managed"
            payload = root / "x"
            payload.mkdir(parents=True)
            (root / ".ito-owner").touch()
            (root / ".ito").mkdir()
            first, second = payload / "0000", payload / "0001"
            first.write_bytes(bytes(BLOCK))
            second.write_bytes(struct.pack("<I", 1) * (BLOCK // 4))
            self.assertEqual(verify(work, 2, BLOCK), 2 * BLOCK)
            second.write_bytes(first.read_bytes())
            with self.assertRaises(ProtocolError):
                verify(work, 2, BLOCK)
            second.unlink()
            with self.assertRaises(ProtocolError):
                verify(work, 2, BLOCK)
            second.hardlink_to(first)
            with self.assertRaises(ProtocolError):
                verify(work, 2, BLOCK)

    def test_each_client_gets_a_new_supervisor_before_allocating_the_response_buffer(self):
        rows = [dict(supervisor_pid=i, verified_peak_rss_kib=15360) for i in (91, 93, 95)]
        completed = [subprocess.CompletedProcess([], 0, json.dumps(row).encode()) for row in rows]
        binary = Path("/test/client")
        with patch("subprocess.run", side_effect=completed) as launch:
            actual = [files.isolated(binary, n) for n in (256, 256, 2000)]
        self.assertEqual(actual, rows)
        self.assertEqual(launch.call_count, 3)
        for call, count in zip(launch.call_args_list, (256, 256, 2000), strict=True):
            command = call.args[0]
            self.assertEqual(command, [sys.executable, "-B", str(Path(files.__file__).resolve()),
                                       "--trial", str(binary), str(count)])
            self.assertIs(call.kwargs["check"], True)
            self.assertEqual(call.kwargs["stdout"], subprocess.PIPE)

    def test_kernel_peak_is_observed_while_the_client_is_held_at_the_verified_barrier(self):
        with patch("pathlib.Path.read_text", return_value="VmHWM:\t  31420 kB\nVmRSS:\t 20000 kB\n"):
            self.assertEqual(files.peak_rss(91), 31420)
        for value in ("VmRSS: 100 kB", "VmHWM: 0 kB", "VmHWM: 1024 bytes"):
            with patch("pathlib.Path.read_text", return_value=value), self.assertRaises(ProtocolError):
                files.peak_rss(91)

    def test_three_pairs_and_rechecks_must_all_succeed_before_taking_medians(self):
        self.assertEqual(files.ORDER, (
            ("before", 256), ("after", 256), ("after", 256), ("before", 256),
            ("before", 256), ("after", 256), ("after", 2000), ("after", 2000), ("after", 2000)))
        self.assertEqual(files.WIDTH, {256: 1 << 20, 2000: BLOCK})
        rows = []
        for index, (arm, count) in enumerate(files.ORDER):
            item = files.measurements(count, 2, 7, 10, 22 + index, 32 + index, 8, 9,
                                      (3, 7) if count == 2000 else None)
            rows.append(dict(candidate=arm, files=count, checked_bytes=count * files.WIDTH[count],
                             **item, valid=True))
        summary = files.summary(rows)
        self.assertEqual(len(summary), 3)
        self.assertEqual(summary[0]["sent_ns"], 18)
        self.assertEqual(summary[1]["first_byte_ns"], 8)
        self.assertEqual(summary[2]["reopen_recheck_ns"], 7)
        for bad in (rows[:-1], rows[::-1], [*rows[:-1], dict(rows[-1], valid=False)],
                    [*rows[:-1], dict(rows[-1], checked_bytes=0)]):
            with self.assertRaises(ProtocolError):
                files.summary(bad)
        for wrong in (None, (0, 10), (5, 4)):
            with self.assertRaises(ProtocolError):
                files.measurements(2000, 2, 7, 10, 22, 32, 8, 9, wrong)
