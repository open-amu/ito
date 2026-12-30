"""Closed sessions must give every descriptor and worker back to the process."""

import unittest
import struct

import lifecycle
from check import ProtocolError


class Lifecycle(unittest.TestCase):
    def test_resource_evidence_rejects_incomplete_cycles_and_leaks_without_requiring_zero_rss(self):
        base = dict(threads=1, handles=3, sockets=0, rss_kib=80)
        active = dict(threads=9, handles=21, sockets=0, rss_kib=240)
        closed = dict(base, rss_kib=190)
        sample = dict(active=active, closed=closed, elapsed_ns=2_000_000_000, cpu_ns=10_000_000)
        cycles = [sample] * 11
        lifecycle.validate(base, cycles, 8)
        with self.assertRaises(ProtocolError):
            lifecycle.validate(base, cycles[:-1], 8)
        for changed in (dict(active=base), dict(cpu_ns=100_000_001), dict(elapsed_ns=0),
                        dict(closed=dict(closed, handles=4)), dict(closed=dict(closed, sockets=1)),
                        dict(closed=dict(closed, threads=2)), dict(active=dict(active, sockets=1))):
            with self.subTest(changed=changed), self.assertRaises(ProtocolError):
                lifecycle.validate(base, [sample, dict(sample, **changed), *cycles[2:]], 8)

    def test_download_requires_exactly_one_aligned_request_per_block(self):
        import workload
        seen = set()
        request = lambda piece, offset, size: struct.pack("!BIII", 6, piece, offset, size)
        block = request(0, 0, 16384)
        reply = workload.block(block, seen)
        self.assertEqual(reply[:13], struct.pack("!IBII", 9 + 16384, 7, 0, 0))
        self.assertEqual(reply[13:], workload.piece(0)[:16384])
        for wrong in (block, request(128, 0, 16384), request(1, 1, 16384),
                      request(1, 0, 32768), request(2, 1 << 20, 16384), block[:-1]):
            with self.subTest(wrong=wrong), self.assertRaises(ProtocolError):
                workload.block(wrong, seen)
        self.assertEqual(len(seen), 1)

    def test_budget_comparison_requires_balanced_matching_verified_transfers(self):
        import download
        import workload
        modes = ("limited", "managed", "managed", "limited") * 2
        samples = [dict(mode=mode, valid=True, bytes=32 << 20, elapsed_ns=seconds * 10**9)
                   for mode, seconds in zip(modes, [32, 2, 4, 16, 32, 2, 4, 16])]
        self.assertEqual(download.rates(samples), {"limited": 1.5 * 2**20, "managed": 12 * 2**20})
        for wrong in (dict(mode="managed"), dict(valid=False), dict(bytes=128 << 20),
                      dict(elapsed_ns=0), dict(elapsed_ns=10**9)):
            with self.assertRaises(ProtocolError):
                download.rates([dict(samples[0], **wrong), *samples[1:]])
        with self.assertRaises(ProtocolError):
            download.rates(samples[:-1])
        with self.assertRaises(ProtocolError):
            workload.block(struct.pack("!BIII", 6, 32, 0, 16384), set(), 32)

    def test_download_pairs_are_balanced_and_cpu_ratios_use_verified_bytes(self):
        import download
        pairs = [("manual", "managed"), ("managed", "manual")] * 2
        samples = [dict(mode=mode, bytes=128 << 20, cpu_ns=100 if mode == "manual" else 105,
                        disk_bytes=100, elapsed_ns=10, valid=True) for pair in pairs for mode in pair]
        self.assertEqual(download.summary(samples)["cpu_ratio"], 1.05)
        for damaged in (samples[:-1], list(reversed(samples[0:2])) + samples[2:],
                        [dict(samples[0], valid=False), *samples[1:]],
                        [dict(samples[0], bytes=1), *samples[1:]]):
            with self.assertRaises(ProtocolError):
                download.summary(damaged)
