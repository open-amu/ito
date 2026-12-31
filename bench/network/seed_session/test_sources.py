"""Exercise the same BEP 9 setup, deadline cancellations and byte clock without sockets."""

import asyncio
import hashlib
import struct
from unittest import IsolatedAsyncioTestCase, TestCase
from unittest.mock import patch

from bench.network.seed_session import sources

BLOCK, PIECE, GAP = 16_384, 262_144, 7_812_500


def block(n, kind=6):
    piece, begin = divmod(n * BLOCK, PIECE)
    return struct.pack("!BIII", kind, piece, begin, BLOCK)


def frame(data):
    return struct.pack("!I", len(data)) + data


class Transfer(TestCase):
    def test_excess_demand_cannot_grow_the_advertised_queue(self):
        peer = sources.Peer(0)
        for n in range(sources.DEPTH):
            peer.receive(block(n))
        with self.assertRaises(ValueError):
            peer.receive(block(sources.DEPTH))
        peer.receive(block(0, 8))
        peer.receive(block(sources.DEPTH))
        self.assertEqual(len(peer.pending), sources.DEPTH)

    def test_cancelled_blocks_are_replaced_before_sending_and_late_cancels_do_not_uncharge(self):
        peer = sources.Peer(5)
        peer.receive(block(3))
        peer.receive(block(3, 8))
        self.assertFalse(peer.pending)
        peer.receive(block(3))
        sent = peer.reply(42 + GAP)
        self.assertEqual(sent, frame(struct.pack("!BII", 7, 0, 3 * BLOCK)
                                     + struct.pack("<I", 5 * 1024 + 3) * 4096))
        peer.receive(block(3, 8))
        for n in range(1024):
            if n != 3:
                peer.receive(block(n))
                peer.reply(42 + (n + 2) * GAP)
        self.assertEqual(peer.report(42), dict(index=5, payload_bytes=16 << 20, cancels=2,
                         repeats=1, first_ns=42 + GAP, last_ns=42 + 1025 * GAP, min_gap_ns=GAP))

    def test_duplicated_or_unmatched_requests_and_invalid_ranges_are_rejected(self):
        peer = sources.Peer(0)
        peer.receive(block(0))
        for data in [block(0), block(1, 8), block(1024), block(0)[:-1],
                     struct.pack("!BIII", 6, 0, 1, BLOCK), b"\x04" + bytes(4)]:
            with self.assertRaises(ValueError):
                peer.receive(data)
        with self.assertRaises(ValueError):
            peer.report(0)

    def test_a_stall_cannot_pay_for_a_burst_and_a_reply_requires_a_request(self):
        peer = sources.Peer(1)
        for n in range(2):
            peer.receive(block(n))
        peer.reply(20 * GAP)
        with self.assertRaises(ValueError):
            peer.reply(21 * GAP - 1)
        peer.reply(21 * GAP)
        with self.assertRaises(ValueError):
            peer.reply(22 * GAP)


class Wire(IsolatedAsyncioTestCase):
    async def test_a_stalled_drain_does_not_authorize_an_immediate_follow_up(self):
        group = sources.Sources()
        for peer in group.peers:
            peer.receive(block(0))
            peer.receive(block(1))

        class Writer:
            now = GAP
            sent = []

            def write(self, data):
                self.sent.append(self.now)

            async def drain(self):
                if len(self.sent) == 2:
                    raise asyncio.CancelledError
                self.now += 10 * GAP

            async def advance(self, seconds):
                self.now += round(seconds * 1e9)

        writer = Writer()
        with patch("time.monotonic_ns", lambda: writer.now), patch("asyncio.sleep", writer.advance):
            start = group.start()
            with self.assertRaises(asyncio.CancelledError):
                await group.peers[0].send(writer, group)
        self.assertEqual(writer.sent, [start + GAP, start + 12 * GAP])

    async def test_all_eight_distinct_topics_must_be_requesting_before_the_start(self):
        group = sources.Sources()
        self.assertEqual(len(group.topics), 8)
        with self.assertRaises(ValueError):
            group.start()
        for peer in group.peers:
            peer.receive(block(0))
        await group.ready()
        group.peers[0].receive(block(0, 8))
        with self.assertRaises(ValueError):
            group.start()
        group.peers[0].receive(block(1))
        with patch("time.monotonic_ns", return_value=97):
            self.assertEqual(group.start(), 97)
        with self.assertRaises(ValueError):
            group.start()

    async def test_metadata_on_the_single_negotiated_topic_precedes_an_unchoke(self):
        group = sources.Sources()
        info = sources.info(2)
        topic = hashlib.sha1(info).digest()
        wire = asyncio.StreamReader()
        sent = bytearray()
        header = b"\x13BitTorrent protocol" + bytes(5) + b"\x10\0\0" + topic
        wire.feed_data(header + bytes(20) + frame(b"\x14\0d1:md11:ut_metadatai2eee")
                       + frame(b"\x14\x01d8:msg_typei0e5:piecei0ee"))
        wire.feed_eof()
        self.assertIs(await group.handshake(wire, sent.extend), group.peers[2])
        self.assertEqual(sent[:48], header)
        self.assertTrue(sent.endswith(info + frame(b"\x01")))
        self.assertEqual(sent.count(info), 1)
        other = asyncio.StreamReader()
        other.feed_data(header + bytes(20))
        with self.assertRaises(ValueError):
            await group.handshake(other, sent.extend)

    async def test_cutoff_and_unbounded_messages_are_not_harmless_disconnects(self):
        for data, error in [(b"\0\0", asyncio.IncompleteReadError),
                            (b"\0\0\0\r\x06", asyncio.IncompleteReadError),
                            (b"\xff" * 4, ValueError)]:
            reader = asyncio.StreamReader()
            reader.feed_data(data)
            reader.feed_eof()
            with self.assertRaises(error):
                await sources.read_frame(reader)
