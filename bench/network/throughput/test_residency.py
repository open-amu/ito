"""A cache label must describe the file at the start of the transfer."""

import ctypes as c
import mmap
import os
from pathlib import Path
import stat
import sys
from types import SimpleNamespace
import unittest
from unittest.mock import call, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from bench.network.throughput import residency


SIZE = 100 * mmap.PAGESIZE
WAIT = 5_000_000_000
PAYLOAD = Path("fixture")


class Preparation(unittest.TestCase):
    def setUp(self):
        def replace(obj, field, **kwargs):
            handle = patch.object(obj, field, **kwargs)
            self.addCleanup(handle.stop)
            return handle.start()

        if sys.platform == "win32":
            # Only the mocked Darwin open sees these two distinct flags.
            replace(os, "O_NOFOLLOW", new=0x100, create=True)
            replace(os, "O_NONBLOCK", new=0x4, create=True)
        replace(sys, "platform", new="darwin")
        self.open = replace(os, "open", return_value=17)
        self.info = SimpleNamespace(st_mode=stat.S_IFREG, st_size=SIZE, st_nlink=1)
        replace(os, "fstat", return_value=self.info)
        self.sync = replace(os, "fsync")
        self.close = replace(os, "close")
        self.observe = replace(residency.cache, "resident_pages")
        self.invalidate = replace(residency, "_invalidate")
        self.warm = replace(residency, "_warm")
        self.delay = replace(residency.time, "sleep")
        self.clock = replace(residency.time, "monotonic_ns", side_effect=[1, WAIT + 1])

    def check_pass(self, mode, samples):
        self.observe.side_effect = [(count, 100) for count in samples]
        evidence = residency.prepare(PAYLOAD, mode)
        self.assertEqual(evidence, dict(total_pages=100, initial_pages=samples[0],
                                        prepared_pages=samples[1], resident_pages=samples[2],
                                        settle_ns=WAIT))
        self.assertEqual(residency.confirm(PAYLOAD, mode, evidence), samples[3])
        self.assertEqual(self.observe.call_args_list, [call(PAYLOAD)] * 4)
        self.open.assert_called_once_with(PAYLOAD, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        self.sync.assert_called_once_with(17)
        self.close.assert_called_once_with(17)
        self.delay.assert_called_once_with(5)

    def test_only_cold_invalidates_and_one_percent_resident_is_allowed(self):
        self.check_pass("cold", [100, 1, 0, 1])
        self.invalidate.assert_called_once_with(17, SIZE)
        self.warm.assert_not_called()

    def test_hot_reads_the_entire_file_and_waits_as_long_as_cold(self):
        self.check_pass("hot", [0, 99, 100, 99])
        self.invalidate.assert_not_called()
        self.warm.assert_called_once_with(17, SIZE)

    def test_a_missed_target_at_any_gate_rejects_the_sample_with_page_counts(self):
        for mode, valid, invalid in (("cold", 0, 2), ("hot", 100, 98)):
            for gate in (1, 2, 3):
                counts = [(valid, 100)] * 4
                counts[gate] = (invalid, 100)
                self.observe.side_effect = counts
                self.clock.side_effect = [1, WAIT + 1]
                with self.subTest(mode=mode, gate=gate), self.assertRaisesRegex(
                        ValueError, f"{invalid}/100 resident"):
                    evidence = residency.prepare(PAYLOAD, mode)
                    residency.confirm(PAYLOAD, mode, evidence)

    def test_page_count_changes_and_invalid_counts_fail_even_with_a_valid_ratio(self):
        self.observe.side_effect = [(0, 99), (-1, 100), (101, 100), (0, 0)]
        for _ in range(4):
            with self.assertRaisesRegex(ValueError, "cache changed"):
                residency.confirm(PAYLOAD, "cold", {"total_pages": 100})

    def test_an_incomplete_settle_interval_invalidates_the_pair(self):
        self.observe.return_value = (0, 100)
        self.clock.side_effect = [1, WAIT]
        with self.assertRaisesRegex(ValueError, "incomplete"):
            residency.prepare(PAYLOAD, "cold")
        self.assertEqual(self.observe.call_count, 2)

    def test_unsupported_modes_and_platforms_never_open_a_file(self):
        for platform, mode in (("darwin", "purge"), ("linux", "hot"), ("linux", "cold")):
            with patch.object(sys, "platform", platform), self.assertRaises(ValueError):
                residency.prepare(PAYLOAD, mode)
        self.open.assert_not_called()

    def test_invalid_file_shapes_close_the_descriptor_without_cache_changes(self):
        for length, kind, links in ((0, stat.S_IFREG, 1), (SIZE - 1, stat.S_IFREG, 1),
                                    (SIZE, stat.S_IFREG, 2), (SIZE, stat.S_IFIFO, 1)):
            self.info.st_size, self.info.st_mode, self.info.st_nlink = length, kind, links
            with self.assertRaises(ValueError):
                residency.prepare(PAYLOAD, "cold")
        self.assertEqual(self.close.call_args_list, [call(17)] * 4)
        self.sync.assert_not_called()
        self.invalidate.assert_not_called()

    def test_a_failed_invalidation_closes_the_file_without_retry_or_purge(self):
        self.observe.return_value = (100, 100)
        self.invalidate.side_effect = OSError("busy")
        with self.assertRaises(OSError):
            residency.prepare(PAYLOAD, "cold")
        self.invalidate.assert_called_once_with(17, SIZE)
        self.close.assert_called_once_with(17)
        self.delay.assert_not_called()


class FilePages(unittest.TestCase):
    def test_short_reads_must_fill_the_entire_warm_range(self):
        with patch.object(os, "read", side_effect=[b"abc", b"d", b""]) as read:
            residency._warm(17, 4)
            self.assertEqual(read.call_args_list, [call(17, 4), call(17, 1)])
            with self.assertRaises(ValueError):
                residency._warm(17, 1)

    @unittest.skipIf(sys.platform == "win32", "requires POSIX mmap flags")
    def test_mapping_failure_does_not_invalidate_or_unmap_an_invalid_address(self):
        with patch.object(c, "CDLL") as library:
            lib = library.return_value
            lib.mmap.return_value = c.c_void_p(-1).value
            with self.assertRaisesRegex(OSError, "cannot map"):
                residency._invalidate(17, SIZE)
            lib.msync.assert_not_called()
            lib.munmap.assert_not_called()

    @unittest.skipIf(sys.platform == "win32", "requires POSIX mmap flags")
    def test_sync_uses_darwin_flags_and_always_releases_the_exact_mapping(self):
        address = 1 << 36
        for sync, release in ((0, 0), (-1, 0), (0, -1)):
            with self.subTest(sync=sync, release=release), patch.object(c, "CDLL") as library:
                lib = library.return_value
                lib.mmap.return_value = address
                lib.msync.return_value = sync
                lib.munmap.return_value = release
                if sync or release:
                    with self.assertRaises(OSError):
                        residency._invalidate(17, SIZE)
                else:
                    residency._invalidate(17, SIZE)
                self.assertEqual(lib.mock_calls, [
                    call.mmap(None, SIZE, mmap.PROT_READ, mmap.MAP_SHARED, 17, 0),
                    call.msync(address, SIZE, 0x12),
                    call.munmap(address, SIZE),
                ])


if __name__ == "__main__":
    unittest.main()
