"""The disk-pressure harness has no fallback to a host volume or larger target."""

import errno
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock, patch

from bench.network.isolation.pressure import LIMIT, check_target, fill, pressure


IMAGE = dict(FilesystemType="apfs", GlobalPermissionsEnabled=True, BusProtocol="Disk Image",
             Internal=False, TotalSize=LIMIT)


class Pressure(unittest.TestCase):
    def test_both_device_and_filesystem_need_an_independent_size_bound(self):
        check_target(IMAGE, LIMIT)
        for key, value in (("FilesystemType", "hfs"), ("GlobalPermissionsEnabled", False),
                           ("BusProtocol", "PCI"), ("Internal", True), ("TotalSize", LIMIT+1)):
            with self.subTest(key=key), self.assertRaises(ValueError):
                check_target({**IMAGE, key: value}, LIMIT)
        for count in (0, LIMIT+1):
            with self.assertRaises(ValueError):
                check_target(IMAGE, count)

    def test_a_directory_is_never_a_disposable_disk(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            with self.assertRaises(ValueError), pressure(root):
                self.fail("ordinary directory accepted")
            self.assertFalse(list(root.iterdir()))

    def test_short_writes_are_counted_and_no_space_is_confirmed_at_block_granularity(self):
        exhausted = OSError(errno.ENOSPC, "fixture")
        write = Mock(side_effect=[65536, exhausted, 4096, exhausted])
        self.assertEqual(fill(write), 69632)
        self.assertEqual([len(call.args[0]) for call in write.call_args_list],
                         [1 << 20, 1 << 20, 4096, 4096])

    def test_unexpected_capacity_and_io_errors_cannot_be_mistaken_for_a_full_image(self):
        with patch("bench.network.isolation.pressure.LIMIT", 8192):
            for write in (len, lambda _: 0, lambda _: 8193):
                with self.assertRaises(ValueError):
                    fill(write)
            with self.assertRaises(OSError) as error:
                fill(Mock(side_effect=OSError(errno.EIO, "fixture")))
            self.assertEqual(error.exception.errno, errno.EIO)
            with self.assertRaises(ValueError):
                fill(Mock(side_effect=OSError(errno.ENOSPC, "empty")))
