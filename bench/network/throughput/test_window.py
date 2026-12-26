"""Only complete, coherent measurements may reach paired baseline statistics."""

from contextlib import contextmanager
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from bench.network.throughput.channel import counters, participant
from bench.network.throughput.fixtures import GIB, MIB, prepare_fixture, validate
from bench.network.throughput.timeline import Timeline
from bench.network.throughput.window import FIELDS, measure
from run import PYTHON


class Fixtures(unittest.TestCase):
    def test_capacity_respects_the_route_metadata_limit_at_both_piece_sizes(self):
        for width in (MIB, 4 * MIB):
            validate(width, 64 * GIB)
        validate(4 * MIB, 384 * GIB)
        validate(MIB, 200_000 * MIB)
        for width, size in ((MIB, 384 * GIB), (4 * MIB, 384 * GIB + 1),
                            (MIB, 200_000 * MIB + 1), (MIB, 0), (2 * MIB, GIB)):
            with self.assertRaises(ValueError):
                validate(width, size)

    def test_damage_to_cached_metadata_does_not_silently_redefine_the_fixture(self):
        def generate(command, **kwargs):
            Path(command[-1]).write_bytes(b"fixture")
            return "7" * 64

        with tempfile.TemporaryDirectory() as work:
            args = (Path(sys.executable), Path(work), MIB, GIB)
            with patch("subprocess.check_output", side_effect=generate) as prepare:
                first = prepare_fixture(*args)
                self.assertEqual(prepare_fixture(*args), first)
                first[0].write_bytes(b"mutated")
                with self.assertRaises(ValueError):
                    prepare_fixture(*args)
                self.assertEqual(prepare.call_count, 1)

    def test_unserviceable_and_mixed_scenarios_are_rejected_before_launch(self):
        options = dict(native=Path(), managed=Path(), fixtures=Path(), root=Path(),
                       mode="managed", direction="download", seconds=60, length=GIB,
                       peers=1, piece_bytes=MIB, cache="none", pump=True,
                       checkpoint=None, prepare_cache=None, reap=None)
        for invalid in (dict(direction="seed"), dict(peers=2), dict(seconds=661),
                        dict(cache="cold"), dict(mode="ceiling", pump=False),
                        dict(pump=False, direction="seed", cache="hot")):
            with self.assertRaises(ValueError):
                measure(**{**options, **invalid})


class Protocol(unittest.TestCase):
    def test_counters_cannot_smuggle_text_or_a_wrapping_value(self):
        self.assertEqual(counters(["0", str((1 << 64) - 1)], 2), [0, (1 << 64) - 1])
        for invalid in ["-1", "01", " 1", "word", str(1 << 64), "1.0"]:
            with self.assertRaises(ValueError):
                counters([invalid], 1)

    def test_early_exit_and_extra_fields_release_the_child_and_both_pipes(self):
        for script in ("pass", "print('ready 2 3 4', flush=True); input()"):
            script = "import os; print('pid', os.getpid(), flush=True); input(); " + script
            with tempfile.TemporaryDirectory() as directory:
                with self.assertRaises(ValueError):
                    with participant(Path(directory) / "candidate",
                                     [PYTHON, "-B", "-c", script], "candidate", 1,
                                     Mock(), Mock()) as peer:
                        self.assertEqual(peer.expect("pid"), [str(peer.child.pid)])
                        peer.send("go")
                        peer.ready(1)
                self.assertIsNotNone(peer.child.returncode)
                self.assertTrue(peer.child.stdin.closed and peer.child.stdout.closed)

    def test_retries_cannot_make_the_accepted_byte_counter_move_backwards(self):
        peer = Mock()
        peer.sample.side_effect = [(n, 0, 0, 1) for n in (0, 4096, 4095)]
        timeline = Timeline(peer, Mock(), False)
        timeline.capture()
        timeline.capture()
        with self.assertRaises(ValueError):
            timeline.capture()
        self.assertEqual(len(timeline.samples), 2)

    def test_a_calibration_stop_preserves_the_last_observation_and_skips_later_seconds(self):
        peer = Mock()
        peer.sample.side_effect = [(n, 0, 0, 1) for n in (0, 4096)]
        timeline = Timeline(peer, lambda pid, second: second < 1, False)
        with patch("time.sleep"):
            timeline.download(600, True)
        self.assertEqual([item["accepted_bytes"] for item in timeline.samples], [0, 4096])
        self.assertTrue(timeline.samples[-1].keys() <= FIELDS)

    def test_the_cold_pass_stops_at_the_first_complete_receiver(self):
        candidate = Mock()
        candidate.sample.return_value = (4096, 0, 0, 1)
        meter = Mock()
        meter.sample.return_value = (4096, 0, 0, 1)

        @contextmanager
        def receiver(index, cadence):
            self.assertEqual(index, 0)
            yield meter

        timeline = Timeline(candidate, Mock(), False)
        with patch("time.sleep"):
            self.assertEqual(timeline.upload(receiver, 4096, 60, True), 1)
        self.assertEqual(timeline.samples[-1]["accepted_bytes"], 4096)
