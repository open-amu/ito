"""Check the supervisor's authority before and after the writer exits."""

import fcntl
import os
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import checkpoint


class CheckpointTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.work = Path(directory.name)
        self.output = self.work / "output"
        self.output.mkdir()
        self.payload = self.output / "payload.bin"
        self.boundary = self.output / "boundary.bin"
        self.payload.write_bytes(b"data")
        self.boundary.write_bytes(b"edge")
        self.proof = self.work / "identities.txt"

    def test_objects_are_pinned_read_only_and_released_on_failure(self):
        with self.assertRaisesRegex(ValueError, "stop trial"):
            with checkpoint.pin(self.work) as held:
                descriptors = [held.directory, *held.files.values()]
                self.assertEqual(len(descriptors), 3)
                for fd in descriptors:
                    self.assertFalse(os.get_inheritable(fd))
                    self.assertEqual(fcntl.fcntl(fd, fcntl.F_GETFL) & os.O_ACCMODE, os.O_RDONLY)
                expected = [p.stat() for p in (self.output, self.payload, self.boundary)]
                self.assertEqual(self.proof.read_text(),
                                 "".join(f"{s.st_dev} {s.st_ino}\n" for s in expected))
                raise ValueError("stop trial")
        for fd in descriptors:
            with self.assertRaises(OSError):
                os.fstat(fd)

    def test_pin_refuses_links_and_existing_proofs(self):
        self.payload.unlink()
        self.payload.symlink_to(self.boundary)
        with self.assertRaises(OSError), checkpoint.pin(self.work):
            self.fail("followed link")
        self.payload.unlink()
        os.link(self.boundary, self.payload)
        with self.assertRaises(ValueError), checkpoint.pin(self.work):
            self.fail("accepted alias")
        self.assertFalse(self.proof.exists())
        self.payload.unlink()
        self.payload.write_bytes(b"data")
        self.proof.write_bytes(b"prior")
        with self.assertRaises(FileExistsError), checkpoint.pin(self.work):
            self.fail("replaced proof")
        self.assertEqual(self.proof.read_bytes(), b"prior")

    def test_damage_cannot_retarget_a_replaced_or_aliased_object(self):
        original = self.work / "original"
        with checkpoint.pin(self.work) as held:
            self.payload.rename(original)
            self.payload.write_bytes(b"replacement")
            with self.assertRaises(ValueError):
                held.damage("managed_corrupt")
            self.assertEqual(self.payload.read_bytes(), b"replacement")
            self.assertEqual(original.read_bytes(), b"data")
            os.link(self.boundary, self.work / "alias")
            with self.assertRaises(ValueError):
                held.damage("managed_boundary")
            self.assertEqual(self.boundary.read_bytes(), b"edge")

    def test_damage_requires_a_free_directory_and_a_real_byte(self):
        with checkpoint.pin(self.work) as held:
            other = os.open(self.output, os.O_RDONLY | os.O_DIRECTORY)
            try:
                fcntl.flock(other, fcntl.LOCK_EX | fcntl.LOCK_NB)
                with self.assertRaises(BlockingIOError):
                    held.damage("managed_corrupt")
                self.assertEqual(self.payload.read_bytes(), b"data")
            finally:
                os.close(other)
            for missing in (b"", b"\x00data"):
                self.payload.write_bytes(missing)
                with self.assertRaises(ValueError):
                    held.damage("managed_corrupt")
                self.assertEqual(self.payload.read_bytes(), missing)
            held.damage("managed_boundary")
            self.assertEqual(self.boundary.read_bytes(), b"\xe5dge")
            self.assertEqual(self.payload.read_bytes(), b"\x00data")


if __name__ == "__main__":
    unittest.main()
