"""A native join must precede removal of the last kernel task and full release."""

import asyncio
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import IsolatedAsyncioTestCase

from bench.network.seed_session.isolation import retired


class Tasks(IsolatedAsyncioTestCase):
    def setUp(self):
        work = TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        (self.root / "10").mkdir()
        self.thread = self.root / "12"
        self.thread.mkdir()

    def flags(self, value):
        (self.thread / "stat").write_text(f"12 (ex)it) R 1 2 3 4 5 {value} 0 0 0\n")

    async def test_an_extra_worker_that_can_still_run_is_a_leak(self):
        self.flags(4194368)
        with self.assertRaisesRegex(ValueError, "live thread"):
            await retired(self.root, 10)

    async def test_exit_flag_alone_never_releases_a_task(self):
        self.flags(4194380)
        checking = asyncio.create_task(retired(self.root, 10))
        try:
            async with asyncio.timeout(1):
                await asyncio.to_thread(self.thread.exists)
                self.assertFalse(checking.done())
                (self.thread / "stat").unlink()
                self.thread.rmdir()
                await checking
        finally:
            checking.cancel()

    async def test_missing_leader_cannot_look_like_a_clean_join(self):
        (self.root / "10").rmdir()
        self.flags(4194380)
        with self.assertRaisesRegex(ValueError, "missing process"):
            await retired(self.root, 10)
