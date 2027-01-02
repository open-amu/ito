"""A mapped file or an unchecked upload must not count as a successful piece trial."""

import hashlib
import io
import struct
import unittest

import pieces
from check import ProtocolError
from piece_peer import BLOCK, deliver, receive_upload


class Fixture(unittest.TestCase):
    def test_each_format_has_two_full_pieces_and_the_wire_topic_hashes_only_info(self):
        # Independent tree reduction with four different contiguous blocks.
        blocks = [struct.pack("<I", n) * (BLOCK // 4) for n in range(4)]
        hashes = [hashlib.sha256(b).digest() for b in blocks]
        roots = b"".join(hashlib.sha256(hashes[i] + hashes[i + 1]).digest() for i in (0, 2))
        file_root = hashlib.sha256(roots).digest()
        v1 = b"".join(hashlib.sha1(blocks[i] + blocks[i + 1]).digest() for i in (0, 2))
        for family in ("v1", "v2", "hybrid"):
            data, topic = pieces.metainfo(family, BLOCK * 2)
            info = data[7:-1].split(b"12:piece layers")[0]
            self.assertEqual(topic, (hashlib.sha256 if family == "v2" else hashlib.sha1)(info).digest()[:20])
            self.assertEqual(b"6:pieces40:" + v1 in info, family != "v2")
            self.assertEqual(b"11:pieces root32:" + file_root in info, family != "v1")
            self.assertEqual(data.endswith(b"12:piece layersd32:" + file_root + b"64:" + roots + b"ee"),
                             family != "v1")
            self.assertIn(b"6:lengthi65536e", info)

    def test_a_duplicate_block_or_unreleased_piece_cannot_substitute_for_coverage(self):
        request = lambda index, offset: struct.pack("!IBIII", 13, 6, index, offset, BLOCK)
        for late in (request(0, 0), request(1, 0), request(0, BLOCK * 2), b""):
            with self.assertRaises(ProtocolError):
                deliver(io.BytesIO(request(0, 0) + late), lambda _: None, 2 * BLOCK, range(1))
        sent = []
        deliver(io.BytesIO(request(0, BLOCK) + request(0, 0)), sent.append, 2 * BLOCK, range(1))
        self.assertEqual([data[13:17] for data in sent], [bytes([1, 0, 0, 0]), bytes(4)])

    def test_upload_must_be_the_requested_block_and_follow_an_unchoke(self):
        unchoke = struct.pack("!IB", 1, 1)
        data = struct.pack("!IBII", 9 + BLOCK, 7, 0, BLOCK) + struct.pack("<I", 1) * (BLOCK // 4)
        for wrong in (data, unchoke + data[:-1], unchoke + data[:-1] + b"x",
                      unchoke + data[:12] + b"x" + data[13:]):
            with self.assertRaises(ProtocolError):
                receive_upload(io.BytesIO(wrong), lambda _: None, 2 * BLOCK)
        sent = []
        receive_upload(io.BytesIO(unchoke + data), sent.append, 2 * BLOCK)
        self.assertEqual(sent, [struct.pack("!IB", 1, 2), struct.pack("!IBIII", 13, 6, 0, BLOCK, BLOCK)])

    def test_the_matrix_covers_three_formats_and_equal_size_v1_controls(self):
        rows = pieces.cases(False)
        self.assertEqual(len(rows), 15)
        self.assertEqual(set(rows), {(f, s << 20) for f in ("v1", "v2", "hybrid") for s in (4, 8, 16, 32, 128)})
        self.assertEqual(pieces.cases(True), [("v1", 1 << 20), ("v1", 4 << 20)])

    def test_control_separates_peer_delivery_from_the_verified_poll(self):
        self.assertEqual(pieces.CONTROL_BYTES, 128 << 20)
        for _, width in pieces.cases(True):
            self.assertEqual(pieces.CONTROL_BYTES % (8 * width), 0)

    def test_sustained_controls_repeat_both_widths_after_the_short_pair(self):
        self.assertEqual(list(pieces.trials(True)), [
            ("v1", width << 20, size << 20)
            for size in (128, 1024) for width in (1, 4)
        ])
        self.assertEqual(list(pieces.trials(False)),
                         [(kind, width, 2 * width) for kind, width in pieces.cases(False)])
