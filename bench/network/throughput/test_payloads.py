"""A valid aggregate length is insufficient evidence for a multi-file transfer."""

import hashlib
import os
from pathlib import Path
import stat
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from bench.network.throughput.fixtures import GIB, MIB, check_split, prepare_fixture
from bench.network.throughput.peer import verify as verify_payloads
from tools.windows import volume


class Layouts(unittest.TestCase):
    def test_each_split_has_its_own_cache_and_only_adds_a_trailing_file_count(self):
        def generate(command, **kwargs):
            Path(command[5]).write_bytes(b"fixture")
            return "7" * 64

        with tempfile.TemporaryDirectory() as work, patch(
                "subprocess.check_output", side_effect=generate) as build:
            paths = set()
            for count, length in ((1, 4 * GIB), (2, 4 * GIB), (4, 4 * GIB), (256, 1792 * MIB)):
                args = (Path(sys.executable), Path(work), MIB, length)
                fixture = prepare_fixture(*args, count=count)
                command = build.call_args.args[0]
                self.assertEqual(command[1:5], ["window", "fixture", str(MIB), str(length)])
                self.assertEqual(command[6:], [str(count)] if count > 1 else [])
                paths.add(fixture[0])
                if count == 1:
                    self.assertEqual(fixture[0].parent.name, f"position-v1-{MIB}-{length}")
                    self.assertEqual(prepare_fixture(*args), fixture)
                self.assertEqual(prepare_fixture(*args, count=count), fixture)
            self.assertEqual(len(paths), 4)
            self.assertEqual(build.call_count, 4)

    def test_out_of_range_or_unaligned_splits_fail_before_build(self):
        with self.assertRaises(ValueError):
            check_split(1, 4 * GIB)
        with tempfile.TemporaryDirectory() as work, patch("subprocess.check_output") as build:
            for count, width, length in ((0, MIB, 4 * GIB), (512, MIB, 4 * GIB), (3, MIB, 4 * GIB),
                                         (4, MIB, GIB), (4, 4 * MIB, 4 * GIB)):
                with self.subTest(count=count, width=width), self.assertRaises(ValueError):
                    prepare_fixture(Path(sys.executable), Path(work), width, length, count=count)
            build.assert_not_called()


class Payloads(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name).resolve()
        self.group = self.root / "private" / ("c" * 32)
        self.group.mkdir(parents=True)
        (self.group.parent / ".ito-owner").touch()
        (self.group / "edge").touch()
        (self.group / "checkpoint").touch()
        self.identities = [[1, (1 << 64) - 1, 0], [2, 0, 2]]
        self.first = self.group / ("payload-" + "f" * 16 + "0" * 16)
        self.second = self.group / ("payload-" + "0" * 31 + "2")
        self.second.write_bytes(b"cd")
        self.first.write_bytes(b"ab")
        if os.name != "nt":
            probe = patch.object(volume, "local_directory", side_effect=Path.is_dir)
            probe.start()
            self.addCleanup(probe.stop)

    def verify(self, identities=None):
        rows = self.identities if identities is None else identities
        verify_payloads(self.root, rows, 2, 2, hashlib.sha256(b"abcd").hexdigest())

    def test_the_digest_follows_file_ids_even_when_the_names_sort_in_reverse(self):
        self.verify()
        with self.assertRaises(ValueError):
            self.verify([[1, 0, 2], [2, (1 << 64) - 1, 0]])

    def test_missing_duplicate_out_of_order_and_invalid_identities_are_rejected(self):
        first, second = self.identities
        for rows in ([first], [second, first], [first, first], [[1, 0, 2], second],
                     [[1, 0, 0], second], [[1, 1 << 64, 0], second], [first, [2, 1, -1]]):
            with self.subTest(rows=rows), self.assertRaises(ValueError):
                self.verify(rows)

    def test_an_extra_payload_in_either_container_invalidates_the_download(self):
        other = self.group.parent / ("d" * 32)
        other.mkdir()
        for group in (self.group, other):
            extra = group / "payload-extra"
            extra.touch()
            with self.assertRaises(ValueError):
                self.verify()
            extra.unlink()

    def test_changed_file_boundaries_fail_even_when_the_stream_digest_matches(self):
        self.first.write_bytes(b"a")
        self.second.write_bytes(b"bcd")
        with self.assertRaises(ValueError):
            self.verify()

    def test_a_reparse_point_with_regular_file_metadata_is_rejected_before_reading(self):
        lstat = Path.lstat

        def attributes(path):
            if path == self.first:
                return SimpleNamespace(st_mode=stat.S_IFREG, st_nlink=1, st_size=2,
                                       st_file_attributes=stat.FILE_ATTRIBUTE_REPARSE_POINT)
            return lstat(path)

        with patch.object(Path, "lstat", attributes), patch.object(Path, "open") as read:
            with self.assertRaises(ValueError):
                self.verify()
            read.assert_not_called()

    def test_a_hard_link_or_nonlocal_container_cannot_supply_identical_bytes(self):
        with patch.object(volume, "local_directory", side_effect=lambda path: path != self.group):
            with self.assertRaises(ValueError):
                self.verify()
        (self.root / "alias").hardlink_to(self.second)
        with self.assertRaises(ValueError):
            self.verify()
