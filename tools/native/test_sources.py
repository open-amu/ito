"""Exercise the release lock and both checkout levels without any network or SDK."""

import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import fetch
import sources
import verify
from sources import git


class LockTests(unittest.TestCase):
    def test_duplicate_missing_or_unexpected_fields_are_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "sources.lock"
            for data in ('{"boost": {}, "boost": {}}', "[]", "{}",
                         json.dumps({**sources.load(), "unused": {}})):
                with self.subTest(data=data), self.assertRaises(ValueError):
                    path.write_text(data)
                    sources.load(path)

    def test_only_fixed_git_and_boost_release_coordinates_are_accepted(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "sources.lock"
            for package, field, value in (
                ("libtorrent", "tag", "master"),
                ("libtorrent", "commit", "c0ffee"),
                ("try_signal", "url", "file:///different-repository"),
                ("try_signal", "commit", "g" * 40),
                ("boost", "url", "https://example.invalid/boost.tar.bz2"),
                ("boost", "directory", "../headers"),
                ("boost", "sha256", "0" * 63),
                ("boost", "tree_sha256", None),
                ("boost", "extra", "unexpected"),
            ):
                with self.subTest(package=package, field=field):
                    pins = sources.load()
                    pins[package][field] = value
                    path.write_text(json.dumps(pins))
                    with self.assertRaises(ValueError):
                        sources.load(path)


def repository(directory: Path) -> None:
    directory.mkdir()
    git(directory, "init", "--quiet")


def commit(directory: Path) -> str:
    git(directory, "add", ".")
    git(directory, "commit", "--quiet", "--allow-empty", "-m", "record fixture")
    return git(directory, "rev-parse", "HEAD")


def register(parent: Path, path: Path, pin: dict) -> None:
    for key, value in (("path", str(path)), ("url", pin["url"])):
        git(parent, "config", "-f", ".gitmodules", f"submodule.{path}.{key}", value)
    git(parent, "update-index", "--add", "--cacheinfo", f"160000,{pin['commit']},{path}")


class CheckoutTests(unittest.TestCase):
    def using(self, patcher):
        self.addCleanup(patcher.stop)
        return patcher.start()

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        base = Path(tmp.name).resolve()
        self.root = base / "engine"
        self.pins = sources.load()
        self.library, self.signal = sources.checkouts(self.pins, self.root)
        # Mirror only the two required remotes. Git must reject every network
        # protocol even if the fetch code accidentally follows another URL.
        self.using(patch.dict(os.environ, {
            **{key: value for key, value in os.environ.items() if not key.startswith("GIT_")},
            "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
            "GIT_ALLOW_PROTOCOL": "file", "GIT_CONFIG_COUNT": "1",
            "GIT_CONFIG_KEY_0": f"url.{base.as_uri()}/.insteadOf",
            "GIT_CONFIG_VALUE_0": "https://github.com/arvidn/",
            "GIT_AUTHOR_NAME": "Ito", "GIT_COMMITTER_NAME": "Ito",
            "GIT_AUTHOR_EMAIL": "ito@example.invalid", "GIT_COMMITTER_EMAIL": "ito@example.invalid",
        }, clear=True))
        upstream = base / "libtorrent.git"
        nested = base / "try_signal.git"
        for path in (upstream, nested, self.root):
            repository(path)
        (nested / ".gitignore").write_text("ignored.hpp\n")
        self.signal.pin["commit"] = commit(nested)
        version = self.library.pin["tag"][1:]
        header = upstream / "include/libtorrent/version.hpp"
        header.parent.mkdir(parents=True)
        header.write_text(f'#define LIBTORRENT_VERSION "{version}.0"\n')
        register(upstream, self.signal.relative, self.signal.pin)
        register(upstream, Path("deps/unused"), dict(self.signal.pin, url="https://example.invalid"))
        git(upstream, "add", ".gitmodules", "include")
        git(upstream, "commit", "--quiet", "-m", "pin signal")
        self.library.pin["commit"] = git(upstream, "rev-parse", "HEAD")
        register(self.root, self.library.relative, self.library.pin)
        for module in (fetch, verify):
            self.using(patch.object(module, "load", return_value=self.pins))
            self.using(patch.object(module, "checkouts", return_value=(self.library, self.signal)))
        self.prepare = self.using(patch("boost.prepare"))
        self.check = self.using(patch("boost.verify"))
        self.using(patch("builtins.print"))
        output = subprocess.check_output
        self.using(patch("subprocess.check_output", side_effect=lambda *args, **kwargs:
                         output(*args, stderr=subprocess.PIPE, **kwargs)))

    def test_bootstrap_only_fetches_required_gitlinks_and_reuses_them_offline(self):
        fetch.fetch(offline=False)
        self.assertTrue((self.signal.root / ".git").is_file())
        self.assertFalse((self.library.root / "deps/unused/.git").exists())
        with patch("fetch.git", side_effect=AssertionError):
            fetch.fetch(offline=True)
            self.assertTrue(self.prepare.call_args.kwargs["offline"])
            verify.verify()
        self.check.assert_called_once()

    def publish_upgrade(self):
        """Move both pins on the local mirrors after the first shallow clone."""
        nested = self.root.parent / "try_signal.git"
        upstream = self.root.parent / "libtorrent.git"
        (nested / "next.hpp").write_text("next signal\n")
        self.signal.pin["commit"] = commit(nested)
        register(upstream, self.signal.relative, self.signal.pin)
        self.library.pin["tag"] = "v2.0.17"
        header = upstream / "include/libtorrent/version.hpp"
        header.write_text('#define LIBTORRENT_VERSION "2.0.17.0"\n')
        git(upstream, "add", "include")
        git(upstream, "commit", "--quiet", "-m", "new release")
        self.library.pin["commit"] = git(upstream, "rev-parse", "HEAD")
        register(self.root, self.library.relative, self.library.pin)

    def heads(self):
        return tuple(git(item.root, "rev-parse", "HEAD") for item in (self.library, self.signal))

    def test_online_upgrade_advances_both_shallow_checkouts_and_keeps_local_branches(self):
        fetch.fetch(offline=False)
        git(self.library.root, "switch", "--quiet", "-c", "local-work")
        previous = self.heads()
        self.publish_upgrade()
        fetch.fetch(offline=False)
        self.assertEqual(self.heads(), (self.library.pin["commit"], self.signal.pin["commit"]))
        self.assertEqual(git(self.library.root, "rev-parse", "local-work"), previous[0])
        for checkout in (self.library, self.signal):
            self.assertFalse(git(checkout.root, "for-each-ref", "refs/ito/native"))
        self.assertFalse((self.library.root / "deps/unused/.git").exists())
        self.assertEqual((self.signal.root / "next.hpp").read_text(), "next signal\n")
        with patch("fetch.git", side_effect=AssertionError):
            fetch.fetch(offline=False)
            verify.verify()

    def test_offline_calls_do_not_repair_or_fetch_an_old_clean_checkout(self):
        fetch.fetch(offline=False)
        previous = self.heads()
        self.publish_upgrade()
        with patch("fetch.git", side_effect=AssertionError):
            for operation in (lambda: fetch.fetch(offline=True), verify.verify):
                with self.assertRaisesRegex(ValueError, "wrong revision"):
                    operation()
                self.assertEqual(self.heads(), previous)

    def test_dirty_child_blocks_parent_upgrade_before_any_checkout_changes(self):
        fetch.fetch(offline=False)
        previous = self.heads()
        self.publish_upgrade()
        for name in ("extra.hpp", "ignored.hpp", ".gitignore"):
            file = self.signal.root / name
            original = file.read_bytes() if file.exists() else None
            file.write_text("local edit")
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "modified sources"):
                fetch.fetch(offline=False)
            self.assertEqual(self.heads(), previous)
            self.assertEqual(file.read_text(), "local edit")
            if original is None:
                file.unlink()
            else:
                file.write_bytes(original)

    def test_staged_nested_gitlink_blocks_a_parent_upgrade(self):
        fetch.fetch(offline=False)
        previous = self.heads()
        self.publish_upgrade()
        # A staged gitlink is user data even when porcelain ignores checkout drift.
        register(self.library.root, self.signal.relative, self.signal.pin)
        with self.assertRaisesRegex(ValueError, "modified sources"):
            fetch.fetch(offline=False)
        self.assertEqual(self.heads(), previous)
        self.signal.check_registration()

    def test_modified_library_blocks_upgrade_and_preserves_a_local_edit(self):
        fetch.fetch(offline=False)
        previous = self.heads()
        self.publish_upgrade()
        header = self.library.root / "include/libtorrent/version.hpp"
        header.write_text("local edit\n")
        with patch("fetch.git", side_effect=AssertionError), self.assertRaisesRegex(
                ValueError, "modified sources"):
            fetch.fetch(offline=False)
        self.assertEqual(self.heads(), previous)
        self.assertEqual(header.read_text(), "local edit\n")

    def test_bootstrap_rejects_occupied_and_redirected_directories_without_writing(self):
        checkout = self.library.root
        checkout.mkdir(parents=True)
        (checkout / "private").write_text("local")
        with patch("fetch.git", side_effect=AssertionError), self.assertRaisesRegex(
                ValueError, "nonempty checkout"):
            fetch.fetch(offline=False)
        checkout.rename(self.root / "other")
        checkout.symlink_to(self.root / "other", target_is_directory=True)
        with patch("fetch.git", side_effect=AssertionError), self.assertRaisesRegex(
                ValueError, "unexpected symlink"):
            fetch.fetch(offline=False)
        self.assertEqual((checkout / "private").read_text(), "local")

    def test_an_unreferenced_detached_commit_survives_repinning_a_clean_child(self):
        fetch.fetch(offline=False)
        (self.signal.root / "private.hpp").write_text("local work\n")
        previous = commit(self.signal.root)
        fetch.fetch(offline=False)
        self.assertEqual(self.heads()[1], self.signal.pin["commit"])
        reference = f"refs/ito/native/{previous}"
        self.assertEqual(git(self.signal.root, "rev-parse", reference), previous)
        self.assertEqual(git(self.signal.root, "show", f"{reference}:private.hpp"), "local work")

    def test_missing_nested_checkout_cannot_be_replaced_by_its_parent_or_fetched_offline(self):
        fetch.fetch(offline=False)
        self.signal.root.rename(self.root / "gone")
        self.signal.root.mkdir()
        self.prepare.reset_mock()
        with patch("fetch.git", side_effect=AssertionError):
            for operation in (lambda: fetch.fetch(offline=True), verify.verify):
                with self.assertRaisesRegex(ValueError, "not initialized"):
                    operation()
        self.prepare.assert_not_called()
        self.check.assert_not_called()

    def test_wrong_gitlink_or_url_is_rejected_before_checkout(self):
        for field, value in (("commit", "0" * 40), ("url", "https://example.invalid")):
            with patch.dict(self.library.pin, {field: value}), patch("fetch.git") as update:
                with self.assertRaises(ValueError):
                    fetch.fetch(offline=False)
                update.assert_not_called()

    def test_dirty_sources_and_untracked_or_ignored_headers_fail_read_only_verification(self):
        fetch.fetch(offline=False)
        for name in ("ignored.hpp", "extra.hpp", ".gitignore"):
            with self.subTest(name=name):
                header = self.signal.root / name
                header.write_text("modified\n")
                with self.assertRaisesRegex(ValueError, "modified sources"):
                    verify.verify()
                self.assertEqual(header.read_text(), "modified\n")
                header.unlink()
        self.check.assert_not_called()

    def test_another_clean_commit_cannot_be_used_even_if_the_index_is_pinned(self):
        fetch.fetch(offline=False)
        commit(self.signal.root)
        with self.assertRaisesRegex(ValueError, "wrong revision"):
            verify.verify()

    def test_lock_tag_must_match_the_upstream_header(self):
        fetch.fetch(offline=False)
        self.library.pin["tag"] = "v0.0.0"
        with self.assertRaisesRegex(ValueError, "header"):
            verify.verify()


if __name__ == "__main__":
    unittest.main(verbosity=2)
