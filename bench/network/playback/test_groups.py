"""A failed Windows sender must remain visible after the other widths run."""

from types import SimpleNamespace
import sys
import unittest
from unittest.mock import Mock, patch

import process
from bench.network.playback import check as playback


class PlaybackGroups(unittest.TestCase):
    def exercise(self, platform, failure, *, truncated=False):
        visits = []
        output = []

        def trial(directory, width, mode, rounds):
            self.assertEqual(rounds, 100)
            self.assertTrue(directory.is_dir())
            visits.append((width, mode))
            if (width, mode) == failure:
                child = Mock(returncode=101)
                blocks = [b"download ", b""] if truncated else [b""]
                with patch.object(process, "receive", side_effect=blocks):
                    yield from process.records(SimpleNamespace(child=child))

        with (patch.object(sys, "argv", ["playback", "--rounds", "100"]),
              patch.object(sys, "platform", platform),
              patch.object(playback, "trial", trial),
              patch.object(playback, "Evidence") as evidence,
              patch.object(playback, "emit", output.append)):
            evidence.return_value.events = {}
            evidence.return_value.summaries.return_value = [dict(n=100)]
            with self.assertRaises(process.ProtocolError):
                playback.check()
        groups = [(row["piece_bytes"], row["mode"]) for row in output[1:]]
        self.assertEqual(groups, visits)
        self.assertEqual([group for row, group in zip(output[1:], groups) if row.get("failed")], [failure])
        for row, group in zip(output[1:], groups):
            if group == failure:
                self.assertNotIn("event", row)
            else:
                self.assertEqual(row["event"], "summary")
        return visits

    def test_windows_keeps_the_failed_small_seed_and_finishes_both_larger_pairs(self):
        mib = process.MIB
        self.assertEqual(self.exercise("win32", (16384, "seed")), [
            (16384, "off"), (16384, "seed"), (mib, "seed"), (mib, "off"),
            (4 * mib, "off"), (4 * mib, "seed")])

    def test_unix_other_arms_and_truncated_replies_still_stop_immediately(self):
        for platform, failure, truncated in (
                ("darwin", (16384, "seed"), False), ("linux", (16384, "seed"), False),
                ("win32", (16384, "off"), False), ("win32", (process.MIB, "seed"), False),
                ("win32", (16384, "seed"), True)):
            with self.subTest(platform=platform, failure=failure, truncated=truncated):
                self.assertEqual(self.exercise(platform, failure, truncated=truncated)[-1], failure)
