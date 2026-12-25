"""Replay the candidate protocol without a socket, payload, real clock or cache purge."""

from contextlib import contextmanager
from dataclasses import replace
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import Mock, call, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from bench.baseline import groups, participants, report
from bench.network.throughput import window

GIB = 1 << 30
RATE = 512 << 20


class SeedWindow(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()

    def run_case(self, name, mode, *, smoke=False, limits=(RATE, GIB)):
        group = groups.GROUPS[name]
        if smoke:
            group = replace(group, smoke=True, seconds=3, warmup=0)
        self.commands = []
        self.candidate = Mock()
        self.candidate.ready.return_value = "5002"
        self.candidate.expect.return_value = [str(n) for n in limits]
        self.candidate.sample.return_value = (group.length, 0, 0, group.peers)

        @contextmanager
        def launch(directory, command, role, *_):
            self.commands.append(command[1:3])
            if role == "candidate":
                yield self.candidate
            else:
                peer = Mock()
                peer.source.return_value = (str(4000 + len(self.commands)), "magnet")
                peer.sample.return_value = (group.length, 0, 0, 1)
                yield peer

        def upload(receiver, length, seconds, cold):
            self.assertEqual((length, cold), (group.length, group.cache == "cold"))
            with receiver(0, None):
                return 1

        program = Mock()
        program.get.return_value = self.root
        timeline = Mock()
        timeline.samples = [dict(second=i, elapsed_ns=i * 10**9, sample_ns=1,
                                 accepted_bytes=i * 10, upload_bytes=i * 10, write_lag_bytes=0)
                            for i in range(group.seconds + 1)]
        timeline.upload.side_effect = upload
        with patch.object(window, "participant", launch), \
                patch.object(window, "Timeline", return_value=timeline), \
                patch.object(window, "prepare_fixture", return_value=("file", "checksum")), \
                patch.object(window, "digest", return_value="checksum"), \
                patch.object(window, "payload") as payload, \
                patch.object(participants.rusage, "Meter") as meter:
            payload.return_value.stat.return_value.st_size = group.length
            meter.return_value.metrics.return_value = dict(cpu_ns=10, disk_bytes=0)
            data, fields = participants.transfer(program, group, mode, self.root, self.root,
                                                  group.seconds, lambda *_: None)
        report.numeric(data, fields)
        return data

    def test_formal_seed_limits_are_read_before_go_and_never_applied_to_sources_or_receivers(self):
        for mode in ("managed", "bare"):
            for name, count in (("seed-1m-1-cold", 1), ("seed-4m-4-hot", 4)):
                with self.subTest(mode=mode, name=name):
                    row = self.run_case(name, mode)
                    self.assertEqual(self.commands[:count], [["window", "source"]] * count)
                    self.assertEqual(self.commands[-2:], [["window", "meter"], ["window", "verify"]])
                    candidate = self.commands[count]
                    if mode == "managed":
                        self.assertEqual(candidate[0], "seed-window")
                    else:
                        self.assertEqual(candidate, ["window", "seed-candidate"])
                    self.assertEqual(self.candidate.send.call_args_list[:2], [call("limits"), call("go")])
                    self.candidate.expect.assert_called_once_with("limits")
                    self.assertEqual(row["download_limit_bytes_s"], RATE)
                    self.assertEqual(row["upload_limit_bytes_s"], GIB)

    def test_a_legacy_rate_swapped_direction_or_short_readback_stops_before_payload(self):
        for mode in ("managed", "bare"):
            for limits in ((RATE, RATE), (GIB, RATE), (GIB, GIB), (GIB,), (RATE, GIB, 0)):
                with self.subTest(mode=mode, limits=limits), self.assertRaises(ValueError):
                    self.run_case("seed-1m-1-hot", mode, limits=limits)
                self.candidate.send.assert_called_once_with("limits")
                self.candidate.sample.assert_not_called()

    def test_smoke_runs_keep_the_existing_candidate_and_evidence_protocol(self):
        for mode in ("managed", "bare"):
            row = self.run_case("seed-1m-1-hot", mode, smoke=True)
            self.assertEqual(self.commands[1][0], "window")
            self.assertEqual(self.commands[1][1], "bare" if mode == "bare" else str(1 << 20))
            self.candidate.expect.assert_not_called()
            self.assertNotIn("upload_limit_bytes_s", row)
