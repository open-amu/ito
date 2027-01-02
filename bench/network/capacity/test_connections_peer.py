"""Interleave handshakes, request queues and payload on a deterministic virtual wire."""

import json
import socket
import struct
import unittest
from collections import deque
from contextlib import contextmanager
from unittest.mock import patch

import connections_peer as swarm
from check import ProtocolError

TOPIC, PEER = b"t" * 20, b"p" * 20
HEADER = b"\x13BitTorrent protocol" + b"\xff" * 8 + TOPIC + PEER
BLOCK, PIECE, LENGTH = 16 << 10, 256 << 10, 128 << 20
BLOCKS = LENGTH // BLOCK
HAVES = b"".join(struct.pack("!IBI", 5, 4, index) for index in range(LENGTH // PIECE))
RATES = (768 << 10, 256 << 10)
GAPS = tuple((BLOCK * 10**9 + rate - 1) // rate for rate in RATES)


def frame(number, kind=6):
    index, begin = divmod(number * BLOCK, PIECE)
    return struct.pack("!IBIII", 13, kind, index, begin, BLOCK)


class Listener:
    def __init__(self, client, index):
        self.client, self.port = client, 20000 + index
        self.pending = True

    def getsockname(self):
        return "11.0.0.1", self.port

    def accept(self):
        if not self.pending:
            raise AssertionError("listener empty")
        self.pending = False
        return self.client, ("11.0.0.1", 30313)


class Client:
    def __init__(self, wire, index):
        self.wire, self.index = wire, index
        self.parts = deque([(0, HEADER[:15]), (0, HEADER[15:]), (index, frame(index))])
        self.closed = False
        self.headers = bytearray()
        self.options = []
        self.sends = []

    def __enter__(self):
        return self

    def __exit__(self, *args):
        self.close()

    def close(self):
        self.closed = True

    def settimeout(self, seconds):
        self.timeout = seconds

    def setsockopt(self, level, option, value):
        self.options.append((level, option, value))

    def recv(self, size):
        when, data = self.parts.popleft()
        if self.wire.now < when:
            raise AssertionError("read ahead of readiness")
        if len(data) > size:
            self.parts.appendleft((when, data[size:]))
        return data[:size]

    def sendall(self, data):
        if len(data) < BLOCK:
            self.headers.extend(data)
            return
        length, kind, index, begin = struct.unpack("!IBII", data[:13])
        block = (index * PIECE + begin) // BLOCK
        if (length, kind, data[13:]) != (BLOCK + 9, 7, struct.pack("<I", block) * 4096):
            raise AssertionError("incorrect block")
        if not self.wire.started:
            raise AssertionError("sent before gate")
        if self.wire.stall and not self.sends and not self.index:
            self.wire.now += 3 * GAPS[1]
        self.sends.append((block, self.wire.now))
        self.wire.covered.add(block)
        if self.wire.continue_download and block % len(self.wire.clients) == self.index:
            following = block + len(self.wire.clients)
            if following < BLOCKS:
                self.parts.append((self.wire.now, frame(following)))
        if self.wire.haves and len(self.wire.covered) == BLOCKS:
            self.wire.haves = False
            for other in self.wire.clients:
                data = self.wire.first_haves if not other.index else HAVES
                other.parts.append((self.wire.now + other.index + 1, data))


class Wire:
    def __init__(self, count=16):
        self.now = 0
        self.clients = [Client(self, index) for index in range(count)]
        self.seeds = [Listener(c, c.index) for c in self.clients]
        self.covered = set()
        self.continue_download = self.haves = True
        self.first_haves = HAVES
        self.stall = False
        self.started = []

    def wait(self, readers, writers, errors, timeout):
        wake = self.now + round(timeout * 1e9)
        ready = {}
        for item in readers:
            if isinstance(item, Listener):
                if item.pending:
                    ready[item] = self.now
            elif item.parts:
                ready[item] = item.parts[0][0]
        self.now = max(self.now, min(wake, min(ready.values(), default=wake)))
        return [item for item, at in ready.items() if at <= self.now], [], []

    def start(self):
        self.now += 10
        self.started.append(self.now)
        return self.now

    @contextmanager
    def supply(self):
        with patch("time.monotonic_ns", lambda: self.now), patch("select.select", self.wait), \
                swarm.supply(self.seeds, TOPIC, PEER, self.start) as report:
            yield report

    def run(self):
        with self.supply() as report:
            return report


class Connections(unittest.TestCase):
    def test_one_hundred_distinct_senders_survive_until_supervisor_acknowledgement(self):
        wire = Wire(100)
        wire.stall = True
        with wire.supply() as result:
            report = json.loads(json.dumps(result))
            self.assertTrue(all(not c.closed for c in wire.clients))
        self.assertTrue(all(c.closed for c in wire.clients))
        self.assertEqual(wire.started, [109])
        self.assertEqual(report["start_ns"], 109)
        self.assertEqual((report["payload_bytes"], report["repeat_requests"]), (LENGTH, 0))
        self.assertEqual((report["senders"], report["peak_senders"]), (100, 100))
        self.assertEqual(report["senders_per_250ms"][0], 100)
        self.assertEqual(report["have_ns"], max(c.sends[-1][1] for c in wire.clients) + 100 - 109)
        self.assertEqual(len({c.headers[48:68].hex() for c in wire.clients}), 100)
        for c in wire.clients:
            self.assertEqual(c.options, [(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)])
            self.assertEqual(c.headers[:48], HEADER[:20] + bytes(8) + TOPIC)
            self.assertEqual(c.headers[68:], struct.pack("!IB", 65, 5) + b"\xff" * 64
                             + struct.pack("!IB", 1, 1))
            gap = GAPS[c.index % 2]
            times = [109] + [sent for _, sent in c.sends]
            self.assertEqual(min(b - a for a, b in zip(times, times[1:])), gap)
            self.assertEqual([block for block, _ in c.sends], list(range(c.index, BLOCKS, 100)))

    def test_each_arm_announces_the_exact_set_of_distinct_ports(self):
        for count in (16, 32, 64, 100):
            wire = Wire(count)
            client = Client(wire, 101)
            header = (b"GET /announce?info_hash=" + TOPIC + b"&peer_id=" + PEER
                      + b"&numwant=128&compact=1&no_peer_id=1&event=started HTTP/1.1\r\n\r\n")
            client.parts = deque([(0, header[:31]), (0, header[31:])])
            self.assertEqual(swarm.announce(Listener(client, 101), wire.seeds, TOPIC), PEER)
            self.assertTrue(client.closed)
            prefix, response = client.headers.split(b"\r\n\r\n")
            compact = b"".join(struct.pack("!4BH", 11, 0, 0, 1, item.port) for item in wire.seeds)
            self.assertEqual(response, f"d8:intervali60e5:peers{count * 6}:".encode() + compact + b"e")
            self.assertIn(f"Content-Length: {len(response)}".encode(), prefix)

    def test_invalid_tracker_inputs_do_not_publish_any_address(self):
        wire = Wire()
        for topic, peer, want in ((PEER, PEER, b"128"), (TOPIC, PEER[:-1], b"128"), (TOPIC, PEER, b"16")):
            client = Client(wire, 101)
            header = (b"GET /announce?info_hash=" + topic + b"&peer_id=" + peer
                      + b"&numwant=" + want + b"&compact=1&no_peer_id=1&event=started HTTP/1.1\r\n\r\n")
            client.parts = deque([(0, header)])
            with self.assertRaises(ProtocolError):
                swarm.announce(Listener(client, 101), wire.seeds, TOPIC)
            self.assertTrue(client.closed)
            self.assertFalse(client.headers)

    def test_a_single_port_or_handshake_cannot_count_twice(self):
        for count in (0, 1, 15, 17, 99, 101, 129):
            with self.subTest(count=count), self.assertRaises(ProtocolError):
                Wire(count).run()
        wire = Wire()
        wire.seeds[1].port = wire.seeds[0].port
        with self.assertRaises(ProtocolError):
            wire.run()
        for header in (HEADER[:-1] + b"q", HEADER[:28] + b"a" * 20 + PEER):
            wire = Wire()
            wire.clients[-1].parts = deque([(0, header)])
            with self.assertRaisesRegex(ProtocolError, "handshake"):
                wire.run()
            self.assertEqual(wire.started, [])

    def test_the_gate_needs_every_handshake_and_every_first_request(self):
        for count in (16, 32, 64, 100):
            wire = Wire(count)
            wire.clients[-1].parts.pop()
            with self.subTest(count=count), self.assertRaisesRegex(ProtocolError, "timeout"):
                wire.run()
            self.assertEqual(wire.started, [])
            self.assertTrue(all(c.closed and not c.sends for c in wire.clients))

    def test_a_last_request_at_the_deadline_cannot_release_the_host(self):
        wire = Wire()
        wire.clients[-1].parts[-1] = 45 * 10**9, frame(15)
        with self.assertRaisesRegex(ProtocolError, "timeout"):
            wire.run()
        self.assertFalse(wire.started)
        self.assertTrue(all(c.closed and not c.sends for c in wire.clients))

    def test_endgame_copies_count_and_a_queued_cancel_suppresses_only_its_own_reply(self):
        wire = Wire(32)
        wire.clients[0].parts.append((0, frame(32) + frame(32, 8) + frame(0, 8)))
        wire.clients[1].parts.append((1, frame(0)))
        wire.clients[2].parts.append((GAPS[0] + 100, frame(2, 8)))
        report = wire.run()
        self.assertEqual([block for block, _ in wire.clients[0].sends], list(range(0, BLOCKS, 32)))
        self.assertEqual(wire.clients[1].sends[1][0], 0)
        self.assertEqual(report["repeat_requests"], 2)
        self.assertEqual(report["payload_bytes"], LENGTH + BLOCK)
        self.assertEqual((report["cancel_count"], report["late_cancels"]), (3, 2))
        self.assertEqual(report["send_count"], BLOCKS + 1)
        self.assertEqual(report["request_count"], BLOCKS + 2)
        self.assertEqual(report["senders"], 32)
        self.assertEqual(report["cancelled_queued"], 1)
        self.assertEqual(report["late_replies"], 1)
        self.assertEqual(report["cancels_after_send"], 1)
        self.assertEqual(report["duplicate_after_cancel"], 0)
        self.assertEqual(report["duplicate_sends"], 1)
        self.assertEqual(report["duplicate_blocks"], 1)
        self.assertEqual(report["max_copies"], 2)
        self.assertEqual(report["duplicate_by_progress"], [1, 0, 0, 0, 0])
        self.assertEqual(report["requests_after_reply"], 0)
        self.assertEqual(report["duplicates_requested_after_reply"], 0)

    def test_a_repeated_request_after_a_reply_counts_as_extra_traffic_only_if_it_is_sent(self):
        wire = Wire()
        wire.first_haves = frame(1) + frame(2) + frame(3) + frame(2, 8) + HAVES
        report = wire.run()
        self.assertEqual(report["requests_after_reply"], 3)
        self.assertEqual(report["cancelled_queued"], 1)
        self.assertEqual(report["duplicates_requested_after_reply"], 2)
        self.assertEqual(report["duplicate_sends"], 2)
        self.assertEqual(report["payload_bytes"], LENGTH + 2 * BLOCK)

    def test_sender_windows_include_late_copies_without_moving_the_verification_clock(self):
        wire = Wire()
        wire.first_haves = b"".join(frame(i) for i in range(1, 15)) + frame(1, 8) + HAVES
        report = wire.run()
        self.assertEqual(report["have_ns"], 32 * 10**9 + 16)
        self.assertEqual(report["late_cancels"], 1)
        self.assertEqual(report["payload_bytes"], LENGTH + 14 * BLOCK)
        self.assertEqual(len(report["senders_per_250ms"]), 130)
        self.assertEqual(report["senders_per_250ms"][-1], 1)
        self.assertEqual(report["requests_after_reply"], 14)
        self.assertEqual(report["duplicate_after_cancel"], 1)
        # Sender zero has been idle. Its first queued block leaves after the
        # final distinct block, but before sender 15 receives its last HAVE.
        copies = wire.clients[0].sends[-14:]
        final_have = report["start_ns"] + report["have_ns"]
        self.assertLess(copies[0][1], final_have)
        self.assertGreater(copies[1][1], final_have)
        self.assertEqual(report["duplicate_by_progress"], [0, 0, 0, 1, 13])
        self.assertGreater(report["last_send_ns"], report["have_ns"])

    def test_a_cancelled_commit_and_its_cancelled_reissue_have_different_outcomes(self):
        wire = Wire()
        # One late reply wins the race for the file. Cancelling the new
        # queued copy of that block cannot turn it into a second send.
        wire.clients[0].parts.append((0, frame(0, 8) + frame(0) + frame(0, 8)))
        report = wire.run()
        self.assertEqual(report["cancelled_queued"], 1)
        self.assertEqual(report["late_replies"], 1)
        self.assertEqual(report["cancels_after_send"], 0)
        self.assertEqual(report["duplicate_sends"], 0)
        self.assertEqual(report["duplicate_after_cancel"], 0)
        self.assertEqual(report["max_copies"], 1)
        self.assertEqual(report["payload_bytes"], LENGTH)

    def test_duplicate_unmatched_oversize_or_unaligned_requests_abort_before_start(self):
        for extra in (frame(0), frame(0, 8) * 2, frame(1, 8), frame(BLOCKS), HAVES[:9],
                      struct.pack("!IBIII", 13, 6, 0, 1, BLOCK),
                      struct.pack("!IBIII", 13, 6, 0, PIECE, BLOCK), struct.pack("!I", 65537),
                      b"".join(frame(i) for i in range(1, 501))):
            wire = Wire()
            wire.clients[0].parts.append((0, extra))
            with self.subTest(size=len(extra)), self.assertRaises(ProtocolError):
                wire.run()
            self.assertEqual(wire.started, [])

    def test_a_held_clock_cannot_invent_an_earlier_gate_or_a_future_origin(self):
        for origin in (14, 16):
            wire = Wire()
            wire.start = lambda: origin
            with self.assertRaisesRegex(ProtocolError, "start clock"):
                wire.run()

    def test_disconnect_after_start_fails_the_trial_and_closes_all_streams(self):
        wire = Wire()
        wire.clients[-1].parts.append((GAPS[0] + 100, b""))
        with self.assertRaisesRegex(ProtocolError, "closed"):
            wire.run()
        self.assertTrue(all(c.closed for c in wire.clients))
        self.assertEqual(sum(len(c.sends) for c in wire.clients), 8)

    def test_the_supervisor_can_abort_after_the_results_without_leaking_any_stream(self):
        wire = Wire(64)
        with self.assertRaisesRegex(ValueError, "broken pipe"):
            with wire.supply():
                self.assertTrue(all(not c.closed for c in wire.clients))
                raise ValueError("broken pipe")
        self.assertTrue(all(c.closed for c in wire.clients))

    def test_no_sender_can_hide_a_missing_or_repeated_have_on_another_socket(self):
        for tail in (HAVES[:-1], HAVES + HAVES[:9]):
            wire = Wire(64)
            wire.first_haves = tail
            with self.subTest(size=len(tail)), self.assertRaises(ProtocolError):
                wire.run()
            self.assertEqual(len(wire.covered), BLOCKS)
            self.assertTrue(all(c.closed for c in wire.clients))
