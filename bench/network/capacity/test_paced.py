"""Drive the playback peer with a fragmentable wire and a clock that never sleeps."""

import hashlib
import io
import json
import socket
import struct
import tempfile
import unittest
from collections import deque
from pathlib import Path
from unittest.mock import patch

import paced
from check import ProtocolError

TOPIC, PEER = b"t" * 20, b"p" * 20
HEADER = b"\x13BitTorrent protocol" + b"\xff" * 8 + TOPIC + PEER
BLOCK, PIECE, COUNT = 16384, 1 << 20, 2048
GAP = 3_906_250


def frame(number, kind=6):
    index, offset = divmod(number * BLOCK, PIECE)
    return struct.pack("!IBIII", 13, kind, index, offset, BLOCK)


def remaining(first):
    return b"".join(frame(i) for i in range(first, COUNT))


def have(index):
    return struct.pack("!IBI", 5, 4, index)


HAVES = b"".join(have(i) for i in range(COUNT * BLOCK // PIECE))
LAST_SEND = (COUNT + 8) * GAP


class Client:
    def __init__(self, *messages, header=HEADER, announce=True):
        self.now = 0
        self.announce = announce
        self.covered = set()
        self.wire = deque([(0, header[:9]), (0, header[9:]), *messages])
        self.headers = []
        self.options = []
        self.sends = []
        self.starts = []
        self.first_delay = 0
        self.last_delay = 0

    def settimeout(self, seconds):
        self.timeout = seconds

    def setsockopt(self, level, option, value):
        self.options.append((level, option, value))

    def wait(self, readers, writers, errors, seconds):
        end = self.now + round(seconds * 1e9)
        if self.wire and self.wire[0][0] <= end:
            self.now = max(self.now, self.wire[0][0])
            return readers, [], []
        self.now = end
        return [], [], []

    def recv(self, size):
        when, data = self.wire.popleft()
        if when > self.now:
            raise AssertionError("read before ready")
        if len(data) > size:
            self.wire.appendleft((when, data[size:]))
        return data[:size]

    def sendall(self, data):
        if len(data) < BLOCK:
            self.headers.append(data)
            return
        length, kind, index, begin = struct.unpack("!IBII", data[:13])
        offset = index * PIECE + begin
        if (length, kind, data[13:]) != (BLOCK + 9, 7, struct.pack("<I", offset // BLOCK) * 4096):
            raise AssertionError("wrong block content")
        if not self.sends:
            self.now += self.first_delay
        if len(self.sends) == COUNT - 1:
            self.now += self.last_delay
        self.sends.append(dict(offset=offset, bytes=BLOCK, timestamp_ns=self.now))
        self.covered.add(offset)
        if self.announce and len(self.covered) == COUNT:
            self.wire.append((self.now + 2 * GAP, HAVES))
            self.announce = False

    def start(self):
        self.now += 8 * GAP
        self.starts.append(self.now)
        return self.now

    def run(self):
        with patch("time.monotonic_ns", lambda: self.now), patch("select.select", self.wait):
            return paced.supply(self, TOPIC, PEER, PIECE, self.start)


class Playback(unittest.TestCase):
    def test_a_full_replacement_after_the_last_send_and_before_have_still_counts(self):
        tail = frame(COUNT - 1, 8) + frame(COUNT - 1)
        client = Client((0, remaining(0)), (LAST_SEND + 1, tail), (LAST_SEND + 2, HAVES),
                        announce=False)
        result = client.run()
        self.assertEqual(result["repeat_requests"], 1)
        self.assertEqual(result["late_cancels"], 1)
        self.assertEqual(result["payload_bytes"], (COUNT + 1) * BLOCK)
        self.assertEqual(result["cancels"][0]["request_index"], COUNT - 1)
        self.assertEqual(result["sends"][-1]["request_index"], COUNT)
        self.assertEqual(result["sends"][-1]["timestamp_ns"], LAST_SEND + GAP)
        self.assertEqual(result["have_ns"], COUNT * GAP + 2)

    def test_only_the_final_complete_have_stops_the_receiver_clock(self):
        client = Client((0, remaining(0)), ((8 + 2 * PIECE // BLOCK) * GAP + 1, have(1)),
                        (LAST_SEND + 3, have(0) + HAVES[18:-1]), (LAST_SEND + 6, HAVES[-1:]),
                        announce=False)
        self.assertEqual(client.run()["have_ns"], COUNT * GAP + 6)

    def test_a_verified_piece_cannot_be_requested_again_even_after_a_cancel(self):
        messages = frame(0, 8) + have(0) + frame(0)
        client = Client((0, remaining(0)), (LAST_SEND + 1, messages))
        with self.assertRaisesRegex(ProtocolError, "verified"):
            client.run()
        self.assertEqual(len(client.sends), COUNT)

    def test_have_rejects_wrong_indices_lengths_early_or_duplicate_confirmations(self):
        last_block = (8 + PIECE // BLOCK) * GAP
        for when, message in ((last_block - 1, have(0)), (last_block + 1, have(0) * 2),
                              (LAST_SEND + 1, have(COUNT * BLOCK // PIECE)),
                              (LAST_SEND + 1, struct.pack("!IB", 1, 4))):
            client = Client((0, remaining(0)), (when, message))
            with self.subTest(message=message), self.assertRaisesRegex(ProtocolError, "have"):
                client.run()

    def test_a_missing_or_truncated_have_never_proves_completion(self):
        for data in (HAVES[:-9], HAVES[:-1]):
            client = Client((0, remaining(0)), (LAST_SEND + 1, data), announce=False)
            with self.subTest(size=len(data)), self.assertRaisesRegex(ProtocolError, "timeout"):
                client.run()
            self.assertEqual(len(client.sends), COUNT)

    def test_a_delayed_send_never_earns_credit_for_the_next_block(self):
        client = Client((0, remaining(0)))
        client.first_delay = 4 * GAP
        result = json.loads(json.dumps(client.run()))
        self.assertEqual(client.starts, [8 * GAP])
        self.assertEqual(client.options, [(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)])
        self.assertEqual(result["start_ns"], client.starts[0])
        self.assertEqual(client.sends[0]["timestamp_ns"], client.starts[0] + GAP + client.first_delay)
        self.assertEqual(client.headers[0], HEADER[:20] + bytes(8) + TOPIC + b"-ITEST0-abcdefghijkl")
        self.assertEqual(b"".join(client.headers[1:]), struct.pack("!IB", 5, 5) + b"\xff" * 4
                         + struct.pack("!IB", 1, 1))
        self.assertEqual(result["sends"], [dict(row, request_index=i) for i, row in enumerate(client.sends)])
        self.assertEqual(result["request_count"], COUNT)
        self.assertEqual(result["send_count"], COUNT)
        self.assertEqual((result["repeat_requests"], result["cancel_count"]), (0, 0))
        self.assertEqual(result["payload_bytes"], COUNT * BLOCK)
        times = [record["timestamp_ns"] for record in client.sends]
        self.assertEqual(min(b - a for a, b in zip(times, times[1:])), GAP)
        self.assertEqual(result["min_gap_ns"], GAP)
        self.assertEqual(result["have_ns"], times[-1] + 2 * GAP - client.starts[0])

    def test_only_a_committed_block_survives_cancellation_and_replacement(self):
        cancels = frame(0, 8) + frame(1, 8)
        client = Client((0, frame(0) + frame(1) + cancels[:2]),
                        (8 * GAP + 1, cancels[2:] + frame(1) + frame(0) + remaining(2)))
        result = client.run()
        self.assertEqual([row["offset"] for row in result["requests"][:4]], [0, BLOCK, BLOCK, 0])
        self.assertEqual([row["late"] for row in result["cancels"]], [True, False])
        self.assertEqual([row["request_index"] for row in result["cancels"]], [0, 1])
        self.assertEqual([row["request_index"] for row in result["sends"][:3]], [0, 2, 3])
        self.assertEqual([row["offset"] for row in client.sends[:3]], [0, BLOCK, 0])
        self.assertEqual(result["repeat_requests"], 2)
        self.assertEqual((result["cancel_count"], result["late_cancels"]), (2, 1))
        self.assertEqual(result["payload_bytes"], (COUNT + 1) * BLOCK)
        self.assertEqual({row["offset"] // BLOCK for row in client.sends}, set(range(COUNT)))

    def test_a_cancel_after_delivery_allows_one_replacement_on_that_block(self):
        client = Client((0, frame(0)), (11 * GAP, frame(0, 8) + remaining(0)))
        result = client.run()
        self.assertEqual(result["late_cancels"], 1)
        self.assertEqual(result["repeat_requests"], 1)
        self.assertEqual(result["send_count"], COUNT + 1)
        self.assertEqual(client.sends[1]["offset"], 0)
        self.assertEqual(client.sends[1]["timestamp_ns"], 11 * GAP)

    def test_unmatched_cancel_or_repeat_fails_before_a_reply(self):
        for messages in (frame(0, 8), frame(0) * 2, frame(0) + frame(0, 8) * 2,
                         frame(0) + frame(1) + frame(0, 8) + frame(1)):
            client = Client((0, messages))
            with self.subTest(messages=messages), self.assertRaisesRegex(ProtocolError, "cancel"):
                client.run()
            self.assertFalse(client.sends)

    def test_invalid_ranges_and_lengths_cannot_reserve_a_block(self):
        for message in (frame(COUNT), struct.pack("!I", 65537), struct.pack("!IB", 1, 6),
                        struct.pack("!IBIII", 13, 6, 2, PIECE, BLOCK),
                        struct.pack("!IBIII", 13, 6, 2, 3, BLOCK),
                        struct.pack("!IBIII", 13, 6, 2, 0, BLOCK - 1)):
            client = Client((0, message))
            with self.subTest(message=message), self.assertRaises(ProtocolError):
                client.run()
            self.assertFalse(client.starts)

    def test_wrong_identity_truncated_cancel_and_early_disconnect_refuse_a_sample(self):
        for client in (Client(header=HEADER[:-1] + b"q"), Client((0, frame(0) + frame(0, 8)[:-1]),
                         (0, b"")), Client((0, frame(0)), (11 * GAP, b""))):
            with self.subTest(client=client), self.assertRaises(ProtocolError):
                client.run()

    def test_the_clock_still_bounds_an_idle_peer_after_a_cancel(self):
        client = Client((0, frame(0) + frame(1) + frame(1, 8)))
        with self.assertRaisesRegex(ProtocolError, "timeout"):
            client.run()
        self.assertEqual(len(client.sends), 1)
        self.assertLessEqual(client.now, 45 * 10**9)

    def test_the_gate_cannot_predate_the_first_request_or_use_a_future_origin(self):
        for origin in (1, 10 * GAP):
            client = Client((GAP, frame(0)))
            client.start = lambda: origin
            with self.subTest(origin=origin), self.assertRaisesRegex(ProtocolError, "start clock"):
                client.run()
            self.assertFalse(client.sends)

    def test_the_final_send_must_also_finish_inside_the_budget(self):
        client = Client((0, remaining(0)))
        client.last_delay = 40 * 10**9
        with self.assertRaisesRegex(ProtocolError, "timeout"):
            client.run()

    def test_a_fragment_before_the_last_send_keeps_its_place_until_the_frame_completes(self):
        cancel = frame(0, 8)
        client = Client((0, remaining(0) + cancel[:6]), ((COUNT + 9) * GAP, cancel[6:]))
        result = client.run()
        self.assertEqual(result["late_cancels"], 1)
        self.assertEqual(result["cancels"][0]["offset"], 0)
        self.assertEqual(result["send_count"], COUNT)

    def test_excessive_cancel_replacement_cycles_exhaust_the_trace_budget(self):
        with patch.object(paced, "MAX_REQUESTS", COUNT + 1):
            valid = (frame(0) + frame(0, 8)) + remaining(0)
            self.assertEqual(Client((0, valid)).run()["request_count"], COUNT + 1)
            with self.assertRaisesRegex(ProtocolError, "budget"):
                Client((0, frame(0) + frame(0, 8) + valid)).run()

    def test_each_block_accepts_at_most_one_cancel_per_read_even_with_trace_capacity_left(self):
        cycle = frame(0) + frame(0, 8)
        result = Client((0, cycle * 24 + remaining(0))).run()
        self.assertEqual(result["repeat_requests"], 24)
        self.assertEqual(result["late_cancels"], 1)
        self.assertEqual(result["send_count"], COUNT + 1)
        self.assertEqual([row["request_index"] for row in result["cancels"]], list(range(24)))
        self.assertEqual([row["request_index"] for row in result["sends"]], [0, *range(24, COUNT + 24)])
        with self.assertRaisesRegex(ProtocolError, "cancellation budget"):
            Client((0, cycle * 25)).run()

    def test_all_piece_sizes_cover_the_same_position_specific_file(self):
        data = io.BytesIO()
        for number in range(COUNT):
            data.write(number.to_bytes(4, "little") * 4096)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            downloads = root / "downloads"
            (downloads / ".ito").mkdir(parents=True)
            (downloads / ".ito-owner").touch()
            payload = downloads / "x"
            payload.write_bytes(data.getbuffer())
            paced.verify(root)
            for piece in (256 << 10, PIECE, 4 << 20):
                metainfo = Path(tmp) / "sample.torrent"
                topic = paced.torrent(metainfo, piece)
                data.seek(0)
                hashes = b"".join(hashlib.sha1(chunk).digest() for chunk in iter(lambda: data.read(piece), b""))
                info = (f"d6:lengthi33554432e4:name1:x12:piece lengthi{piece}e6:pieces{len(hashes)}:"
                        .encode() + hashes + b"e")
                self.assertEqual(metainfo.read_bytes(), b"d4:info" + info + b"e")
                self.assertEqual(topic, hashlib.sha1(info).digest())
            with payload.open("r+b") as damaged:
                damaged.seek(-1, 2)
                damaged.write(b"\xff")
            with self.assertRaises(ProtocolError):
                paced.verify(root)
