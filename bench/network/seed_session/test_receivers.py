"""Drive the actual framing callbacks with fragmented, reordered and late replies."""

import asyncio
from contextlib import asynccontextmanager
import hashlib
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import AsyncMock, Mock, patch

from bench.network.seed_session.receivers import Receivers, prepare


def frame(payload):
    return struct.pack("!I", len(payload)) + payload


def piece(block, data):
    return frame(struct.pack("!BII", 7, 0, block * 16384) + data)


class Fixtures(unittest.TestCase):
    def test_one_hundred_distinct_topics_have_one_piece_and_two_nonzero_blocks_each(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "seeds"
            prepare(root, 100)
            blocks = set()
            for i in range(100):
                name = f"seed{i}"
                body = (root / name).read_bytes()
                self.assertEqual(len(body), 32768)
                self.assertNotIn(0, body)
                blocks.update((body[:16384], body[16384:]))
                self.assertEqual((root / f"{name}.torrent").read_bytes(),
                                 f"d4:infod6:lengthi32768e4:name{len(name)}:{name}".encode()
                                 + b"12:piece lengthi32768e6:pieces20:" + hashlib.sha1(body).digest() + b"ee")
            self.assertEqual(len(blocks), 200)
            with self.assertRaises((ValueError, FileExistsError)):
                prepare(root, 1)

    def test_invalid_counts_write_nothing(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for count in (0, -1, 101):
                with self.assertRaises(ValueError):
                    prepare(root, count)
            self.assertEqual(list(root.iterdir()), [])


class Wire(unittest.IsolatedAsyncioTestCase):
    @asynccontextmanager
    async def receivers(self, count=2):
        loop = asyncio.get_running_loop()
        server = Mock()
        server.sockets = [Mock()]
        server.sockets[0].getsockname.return_value = ("127.0.0.1", 3456)
        server.wait_closed = AsyncMock()
        with tempfile.TemporaryDirectory() as directory, \
                patch.object(loop, "create_server", return_value=server) as listen:
            self.root = Path(directory)
            prepare(self.root, count)
            async with asyncio.timeout(3), Receivers(self.root, count) as receivers:
                self.factory, host, port = listen.call_args.args
                self.assertEqual((host, port, receivers.port), ("127.0.0.1", 0, 3456))
                yield receivers
            server.close.assert_called_once()
            server.wait_closed.assert_awaited_once()

    def peer(self, index, *, announce=True, topic=None):
        protocol = self.factory()
        writer = Mock()
        protocol.connection_made(writer)
        info = (self.root / f"seed{index}.torrent").read_bytes()[7:-1]
        header = b"\x13BitTorrent protocol"
        digest = hashlib.sha1(info).digest()
        hello = header + b"\0" * 7 + b"\x04" + (topic or digest) + b"-ITEST0-abcdefghijkl"
        protocol.data_received(hello[:25])
        writer.write.assert_not_called()
        protocol.data_received(hello[25:])
        if announce:
            self.assertEqual(writer.write.call_args_list[0].args[0][:48], header + bytes(8) + digest)
            protocol.data_received(frame(b"\x05\x80") + frame(b"\x01"))
            writer.write.assert_called_with(frame(b"\x02"))
        return protocol, writer

    def data(self, index, block):
        return (self.root / f"seed{index}").read_bytes()[block * 16384:(block + 1) * 16384]

    async def test_an_earlier_unchoke_cannot_start_a_partial_round(self):
        async with self.receivers() as peers:
            first, writer = self.peer(0)
            last, _ = self.peer(1, announce=False)
            last.data_received(frame(b"\x05\x80"))
            count = writer.write.call_count
            task = asyncio.create_task(peers.request([0, 1]))
            seen = []

            def release():
                seen.append(writer.write.call_count)
                last.data_received(frame(b"\x01"))

            asyncio.get_running_loop().call_soon(release)
            await task
            self.assertEqual(seen, [count])
            for index, protocol in enumerate((first, last)):
                protocol.data_received(piece(0, self.data(index, 0)))
                protocol.connection_lost(None)
            await peers.receive([0, 1])

    async def test_cancelled_receive_preserves_the_single_inflight_block_until_the_reply(self):
        async with self.receivers() as peers:
            protocol, _ = self.peer(0)
            await peers.request([0])
            waiting = asyncio.create_task(peers.receive([0]))
            asyncio.get_running_loop().call_soon(waiting.cancel)
            with self.assertRaises(asyncio.CancelledError):
                await waiting
            with self.assertRaises(ValueError):
                await peers.request([0])
            protocol.data_received(piece(0, self.data(0, 0)))
            await peers.receive([0])
            protocol.connection_lost(None)

    async def test_a_failed_trial_aborts_each_live_transport_without_waiting_for_the_source(self):
        with self.assertRaises(InterruptedError):
            async with self.receivers() as peers:
                writers = [self.peer(i)[1] for i in range(2)]
                await peers.request([0, 1])
                raise InterruptedError()
        for writer in writers:
            writer.abort.assert_called_once()

    async def test_a_second_waiter_cannot_confirm_an_old_close_twice(self):
        async with self.receivers() as peers:
            protocol, _ = self.peer(0)
            a, b = (asyncio.create_task(peers.closed(0)) for _ in range(2))
            asyncio.get_running_loop().call_soon(protocol.connection_lost, None)
            results = await asyncio.gather(a, b, return_exceptions=True)
            self.assertEqual(results.count(None), 1)
            self.assertEqual(sum(isinstance(result, ValueError) for result in results), 1)

    async def test_reversed_replies_and_split_frames_verify_every_torrent_and_offset(self):
        async with self.receivers(100) as peers:
            indices = range(100)
            streams = [self.peer(index) for index in indices]
            await peers.ready(indices)
            for block in (0, 1):
                await peers.request(indices, block)
                for index in reversed(indices):
                    protocol, writer = streams[index]
                    writer.write.assert_called_with(frame(struct.pack("!BIII", 6, 0, block * 16384, 16384)))
                    packet = piece(block, self.data(index, block))
                    protocol.data_received(packet[:7])
                    protocol.data_received(packet[7:])
                stamps = await peers.receive(indices, block)
                self.assertEqual(set(stamps), set(indices))
                self.assertGreater(min(stamps.values()), 0)
            for protocol, _ in streams:
                protocol.connection_lost(None)

    async def test_one_damaged_source_closes_without_a_piece_and_can_reconnect_after_removal(self):
        async with self.receivers() as peers:
            bad, _ = self.peer(0)
            good, _ = self.peer(1)
            await peers.ready([0, 1])
            await peers.request([0, 1])
            bad.data_received(frame(b"\x00"))
            bad.connection_lost(None)
            good.data_received(piece(0, self.data(1, 0)))
            await peers.closed(0)
            await peers.receive([1])
            replacement, _ = self.peer(0)
            await peers.ready([0])
            await peers.request([0])
            replacement.data_received(piece(0, self.data(0, 0)))
            await peers.receive([0])
            replacement.connection_lost(None)
            good.connection_lost(None)

    async def test_bad_file_rejection_cannot_hide_a_valid_piece_or_a_truncated_piece(self):
        for end in (None, 8):
            with self.subTest(end=end), self.assertRaises(ValueError):
                async with self.receivers() as peers:
                    protocol, _ = self.peer(0)
                    await peers.request([0])
                    protocol.data_received(piece(0, self.data(0, 0))[:end])
                    protocol.connection_lost(None)
                    await peers.closed(0)

    async def test_an_unknown_topic_or_a_second_live_connection_is_fatal(self):
        for duplicate in (True, False):
            with self.subTest(duplicate=duplicate), self.assertRaises(ValueError):
                async with self.receivers() as peers:
                    self.peer(0)
                    self.peer(0, announce=False, topic=None if duplicate else bytes(20))
                    await peers.ready([0])

    async def test_negotiating_no_extensions_requires_the_exact_bitfield_before_unchoke(self):
        for message in (b"\x05\x81", b"\x05\x00", b"\x0e", b"\x01"):
            with self.subTest(message=message), self.assertRaises(ValueError):
                async with self.receivers() as peers:
                    protocol, _ = self.peer(0, announce=False)
                    protocol.data_received(frame(message))
                    await peers.ready([0])

    async def test_wrong_block_offset_contents_duplicates_and_unrequested_pieces_fail(self):
        for fault in ("offset", "data", "duplicate", "late", "early", "oversize"):
            with self.subTest(fault=fault), self.assertRaises(ValueError):
                async with self.receivers() as peers:
                    protocol, _ = self.peer(0)
                    if fault != "early":
                        await peers.request([0])
                    packet = piece(int(fault == "offset"), self.data(int(fault == "data"), 0))
                    if fault == "oversize":
                        packet = b"\xff" * 4
                    protocol.data_received(packet * (2 if fault == "duplicate" else 1))
                    await peers.receive([0])
                    if fault == "late":
                        protocol.data_received(packet)
                    protocol.connection_lost(None)

    async def test_double_request_or_wrong_receive_cannot_consume_the_original(self):
        async with self.receivers() as peers:
            protocol, writer = self.peer(0)
            await peers.request([0])
            count = writer.write.call_count
            with self.assertRaises(ValueError):
                await peers.request([0])
            self.assertEqual(writer.write.call_count, count)
            protocol.data_received(piece(0, self.data(0, 0)))
            with self.assertRaises(ValueError):
                await peers.receive([0], 1)
            await peers.receive([0])
            protocol.connection_lost(None)
