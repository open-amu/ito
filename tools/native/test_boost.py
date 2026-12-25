"""Exercise cache integrity and offline bootstrapping with tiny local tarballs."""

import hashlib
import io
import os
import subprocess
import tarfile
import tempfile
import unittest
from pathlib import Path
from subprocess import run
from unittest.mock import patch

import boost


DIRECTORY = "boost_1_88_0"
URL = f"https://example.invalid/release/{DIRECTORY}.tar.bz2"
HEADER = "boost/version.hpp"
LICENSE = "LICENSE_1_0.txt"


def release(*extra, files=(HEADER, LICENSE, "libs/other.cpp")):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:bz2", format=tarfile.GNU_FORMAT) as bundle:
        directory = tarfile.TarInfo(DIRECTORY)
        directory.type = tarfile.DIRTYPE
        bundle.addfile(directory)
        for name in files:
            entry = tarfile.TarInfo(f"{DIRECTORY}/{name}")
            content = name.encode("utf-8")
            entry.size = len(content)
            bundle.addfile(entry, io.BytesIO(content))
        for entry in extra:
            bundle.addfile(entry)
    return buffer.getvalue()


class BoostTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.cache = Path(temporary.name) / "cache"
        self.root = self.cache / DIRECTORY
        self.archive = self.root.with_suffix(".tar.bz2")
        self.release = release()
        self.sha256 = hashlib.sha256(self.release).hexdigest()
        curl = patch("boost.subprocess.run")
        self.curl = curl.start()
        self.addCleanup(curl.stop)

    def download(self, command, *, check):
        self.assertTrue(check)
        self.assertEqual(command[-1], URL)
        Path(command[command.index("--output") + 1]).write_bytes(self.release)

    def prepare(self, data=None, **kwargs):
        if data is None:
            data = self.release
        self.cache.mkdir(exist_ok=True)
        self.archive.write_bytes(data)
        return boost.prepare(URL, hashlib.sha256(data).hexdigest(), DIRECTORY,
                             self.cache, offline=True, **kwargs)

    def test_only_headers_and_license_are_extracted_and_reused_offline(self):
        root = self.prepare()
        self.assertEqual(root, self.root)
        self.assertEqual((root / HEADER).read_bytes(), HEADER.encode())
        self.assertEqual((root / LICENSE).read_bytes(), LICENSE.encode())
        self.assertFalse((root / "libs").exists())
        digest = boost.tree_digest(root)
        with patch("boost.tarfile.open", side_effect=AssertionError):
            self.assertEqual(boost.verify(self.sha256, digest, DIRECTORY, self.cache), root)
            self.assertEqual(boost.prepare(URL, self.sha256, DIRECTORY, self.cache,
                                           offline=True, tree_sha256=digest), root)
        self.curl.assert_not_called()

    def test_long_documentation_directories_in_official_boost_do_not_block_headers(self):
        directory = tarfile.TarInfo(f"{DIRECTORY}/libs/optional/doc/" + "x" * 100 + "/")
        directory.type = tarfile.DIRTYPE
        root = self.prepare(release(directory))
        self.assertTrue((root / HEADER).is_file())
        self.assertFalse((root / "libs").exists())

    def test_offline_cache_miss_and_invalid_release_names_do_not_download(self):
        with self.assertRaisesRegex(ValueError, "offline"):
            boost.prepare(URL, self.sha256, DIRECTORY, self.cache, offline=True)
        for url, directory in [(URL, "../boost_1_88_0"), (URL, "boost_1_89_0"),
                               (URL.replace("https:", "http:"), DIRECTORY)]:
            with self.subTest(url=url, directory=directory), self.assertRaises(ValueError):
                boost.prepare(url, self.sha256, directory, self.cache, offline=False)
        self.assertFalse(self.cache.exists())
        self.curl.assert_not_called()

    def test_failed_and_corrupt_downloads_leave_no_cache_entry_and_can_be_retried(self):
        self.curl.side_effect = subprocess.CalledProcessError(28, "curl")
        with self.assertRaisesRegex(OSError, "download failed"):
            boost.prepare(URL, self.sha256, DIRECTORY, self.cache, offline=False)
        self.assertEqual(list(self.cache.iterdir()), [])
        self.curl.side_effect = self.download
        with self.assertRaisesRegex(ValueError, "archive checksum"):
            boost.prepare(URL, "0" * 64, DIRECTORY, self.cache, offline=False)
        self.assertEqual(list(self.cache.iterdir()), [])
        boost.prepare(URL, self.sha256, DIRECTORY, self.cache, offline=False)
        self.assertEqual(self.archive.read_bytes(), self.release)
        self.assertTrue((self.root / HEADER).is_file())

    def test_verified_archive_does_not_allow_an_unverified_header_tree(self):
        with self.assertRaisesRegex(ValueError, "tree checksum"):
            self.prepare(tree_sha256="0" * 64)
        self.assertEqual(list(self.cache.iterdir()), [self.archive])
        with self.assertRaises(FileNotFoundError):
            boost.verify(self.sha256, "0" * 64, DIRECTORY, self.cache)
        self.assertFalse(self.root.exists())

    def test_tree_pin_uses_the_same_case_sensitive_order_on_every_host(self):
        root = self.prepare()
        digest = hashlib.sha256()
        digest.update(b"LICENSE_1_0.txt\0F" + hashlib.sha256(LICENSE.encode()).digest())
        digest.update(b"boost\0D")
        digest.update(b"boost/version.hpp\0F" + hashlib.sha256(HEADER.encode()).digest())
        self.assertEqual(boost.tree_digest(root), digest.hexdigest())

    def test_existing_archive_must_still_match_before_any_unpack_or_reuse(self):
        digest = boost.tree_digest(self.prepare())
        self.archive.write_bytes(b"partial")
        with self.assertRaisesRegex(ValueError, "archive checksum"):
            boost.prepare(URL, self.sha256, DIRECTORY, self.cache, offline=False, tree_sha256=digest)
        with self.assertRaisesRegex(ValueError, "archive checksum"):
            boost.verify(self.sha256, digest, DIRECTORY, self.cache)
        self.curl.assert_not_called()

    def test_extra_modified_and_removed_headers_are_rejected(self):
        digest = boost.tree_digest(self.prepare())
        with self.assertRaisesRegex(ValueError, "require a tree checksum"):
            boost.prepare(URL, self.sha256, DIRECTORY, self.cache, offline=True)
        extra = self.root / "boost/unknown.hpp"
        extra.write_bytes(b"inject")
        with self.assertRaisesRegex(ValueError, "tree checksum"):
            boost.prepare(URL, self.sha256, DIRECTORY, self.cache, offline=True, tree_sha256=digest)
        extra.unlink()
        (self.root / HEADER).write_bytes(b"replacement")
        with self.assertRaisesRegex(ValueError, "tree checksum"):
            boost.verify(self.sha256, digest, DIRECTORY, self.cache)
        (self.root / HEADER).unlink()
        with self.assertRaisesRegex(ValueError, "tree checksum"):
            boost.verify(self.sha256, digest, DIRECTORY, self.cache)

    def test_cache_aliases_are_rejected_even_if_the_content_is_identical(self):
        digest = boost.tree_digest(self.prepare())
        alias = self.cache / "alias"
        os.link(self.root / HEADER, alias)
        with self.assertRaisesRegex(ValueError, "aliases"):
            boost.verify(self.sha256, digest, DIRECTORY, self.cache)
        alias.unlink()
        for path in (self.archive, self.root, self.root / "boost", self.root / HEADER):
            with self.subTest(path=path):
                path.rename(alias)
                if os.name != "nt":
                    path.symlink_to(alias)
                elif alias.is_dir():
                    # Junctions exercise name redirection without elevation.
                    run(["cmd.exe", "/d", "/c", "mklink", "/j", str(path), str(alias)],
                        capture_output=True, check=True)
                else:
                    os.link(alias, path)
                with self.assertRaises(ValueError):
                    boost.verify(self.sha256, digest, DIRECTORY, self.cache)
                if os.name == "nt" and alias.is_dir():
                    path.rmdir()
                else:
                    path.unlink()
                alias.rename(path)

    def test_archive_traversal_aliases_and_special_nodes_cannot_publish_a_tree(self):
        for name, kind in [
            ("../../escaped", tarfile.REGTYPE), ("/absolute", tarfile.REGTYPE),
            (f"{DIRECTORY}/boost/../../escaped", tarfile.REGTYPE),
            (f"{DIRECTORY}/boost/link", tarfile.SYMTYPE),
            (f"{DIRECTORY}/boost/link", tarfile.LNKTYPE),
            (f"{DIRECTORY}/boost/pipe", tarfile.FIFOTYPE),
        ]:
            entry = tarfile.TarInfo(name)
            entry.type = kind
            entry.linkname = f"{DIRECTORY}/{HEADER}"
            with self.subTest(name=name, kind=kind), self.assertRaises(ValueError):
                self.prepare(release(entry))
            self.assertEqual(list(self.cache.iterdir()), [self.archive])

    def test_incomplete_or_unreadable_tarballs_cannot_publish_a_tree(self):
        for data in [release(files=[HEADER]), release(files=[LICENSE]), b"invalid"]:
            with self.assertRaises(ValueError):
                self.prepare(data)
            self.assertEqual(list(self.cache.iterdir()), [self.archive])


if __name__ == "__main__":
    unittest.main(verbosity=2)
