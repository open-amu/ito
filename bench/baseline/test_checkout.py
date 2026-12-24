"""Replace only a checkout created by this session and still detached at the expected commit."""

from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from bench.baseline import checkout


class Worktrees(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.git("init", "--quiet")
        self.git("-c", "user.email=probe@example.invalid", "-c", "user.name=Probe",
                 "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null",
                 "commit", "--quiet", "--allow-empty", "-m", "fixture")
        self.revision = checkout.revision(self.root, "HEAD")
        self.tree = self.root / "target/baseline/worktrees" / self.revision

    def git(self, *args):
        subprocess.run(["git", *args], cwd=self.root, check=True,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def test_failed_population_and_interrupted_session_unregister_owned_worktrees(self):
        for failure in (OSError, KeyboardInterrupt):
            populate = OSError if failure == OSError else None
            with patch.object(checkout, "populate", side_effect=populate), self.assertRaises(failure):
                with checkout.detached(self.root, self.revision) as tree:
                    (tree / "discard").touch()
                    raise KeyboardInterrupt
            self.assertFalse(self.tree.exists())
            self.assertEqual(checkout.run(self.root, "git", "worktree", "list").count("\n"), 0)

    def test_preexisting_directory_and_invalid_revision_are_never_reused(self):
        self.tree.mkdir(parents=True)
        sentinel = self.tree / "keep"
        sentinel.touch()
        for revision in (self.revision, "--all", "main", self.revision[:8]):
            with self.assertRaises(ValueError), checkout.detached(self.root, revision):
                self.fail("unowned directory admitted")
            self.assertTrue(sentinel.exists())

    def test_a_new_branch_inside_the_checkout_prevents_removal(self):
        with patch.object(checkout, "populate"), self.assertRaises(ValueError):
            with checkout.detached(self.root, self.revision) as tree:
                self.git("-C", str(tree), "switch", "-q", "-c", "retained")
        self.assertTrue(self.tree.exists())
