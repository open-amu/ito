"""A reply is useful only if it matches its command and the worker exits cleanly."""

import asyncio
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
from unittest import IsolatedAsyncioTestCase

from bench.network.seed_session.channel import process

CHILD = """
import sys
print("baseline", flush=True)
input()
print(sys.argv[1], flush=True)
input()
if sys.argv[2] == "twice":
    print("again")
if sys.argv[2] == "wait":
    sys.stdin.read()
sys.exit(int(sys.argv[2] == "fail"))
"""


class Channel(IsolatedAsyncioTestCase):
    def worker(self, directory, reply, outcome="ok"):
        return process(Path(directory), sys.executable, "-B", "-c", CHILD, reply, outcome)

    async def test_wrong_number_wrong_command_or_signed_counter_cannot_be_an_observation(self):
        with TemporaryDirectory() as temp:
            for text in ("start", "start 0 1", "start -1", "stop 0", "start 0 extra", "start " + "1" * 1200):
                with self.subTest(text=text[:20]), self.assertRaises(ValueError):
                    async with self.worker(temp, text) as probe:
                        await probe.call("start", 1)

    async def test_a_late_second_result_or_failure_after_the_reply_invalidates_it(self):
        with TemporaryDirectory() as temp:
            for end in ("twice", "fail"):
                with self.assertRaises(ValueError):
                    async with self.worker(temp, "start 1", end) as probe:
                        self.assertEqual(await probe.call("start 3", 1), [1])

    async def test_a_cancelled_observer_joins_a_stalled_worker(self):
        with TemporaryDirectory() as temp:
            with self.assertRaises(asyncio.CancelledError):
                async with self.worker(temp, "start 1", "wait") as probe:
                    self.assertEqual(await probe.call("start", 1), [1])
                    raise asyncio.CancelledError
            self.assertIsNotNone(probe.child.returncode)
