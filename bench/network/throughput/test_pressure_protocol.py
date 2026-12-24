"""Pressure and disposable-slot diagnostics require a complete local transfer protocol."""

from contextlib import contextmanager
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import Mock, call, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from bench.network.throughput.channel import COUNTERS
from bench.network.throughput.fixtures import GIB, MIB
from bench.network.throughput.window import FIELDS, measure


class Pressure(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        root = Path(work.name).resolve()
        self.options = dict(native=Path(sys.executable), managed=root, fixtures=root, root=root,
                            mode="pressure", direction="download", seconds=6, length=8 * GIB,
                            peers=4, piece_bytes=MIB, cache="none", checkpoint=Mock(),
                            prepare_cache=None, reap=None)

    def test_pressure_rejects_other_workloads_before_generating_the_fixture(self):
        with patch("bench.network.throughput.window.prepare_fixture") as prepare:
            for invalid in (dict(seconds=5), dict(seconds=7), dict(peers=1), dict(length=64 * GIB),
                            dict(piece_bytes=4 * MIB), dict(cache="hot"), dict(pump=1), dict(peers=4.0),
                            dict(direction="seed", cache="hot"), dict(source_ports=Mock()),
                            dict(until=Mock())):
                for mode in ("pressure", "reuse"):
                    with self.subTest(mode=mode, invalid=invalid), self.assertRaises(ValueError):
                        measure(**{**self.options, "mode": mode, **invalid})
            prepare.assert_not_called()

    def trial(self, *, mode="pressure", pump=True, limits=None, invalid_source=None,
              invalid_snapshot=None, size=MIB):
        candidate = Mock()
        snapshots = []
        for i in range(7):
            disk = dict(jobs=i, read_bytes=i * MIB, write_bytes=i * MIB)
            stats = [str(disk.get(key, 0)) for key in COUNTERS]
            snapshots.append([str(i * MIB), "0", "0", "4", *stats, "0", str(i)] + ["0"] * 63)
        if invalid_snapshot is not None:
            snapshots[2] = invalid_snapshot
        candidate.expect.side_effect = [[str(GIB)] * 2 if limits is None else limits, *snapshots]
        candidate.sample.side_effect = [(i * MIB, 0, 0, 4) for i in range(7)]
        candidate.stats.return_value = {}
        sources = []

        @contextmanager
        def launch(directory, command, role, *_):
            if role == "source":
                self.assertEqual(command[1:3], ["window", "source"])
                source = Mock()
                sources.append(source)
                source.source.return_value = (str(4000 + len(sources)), "topic")
                source.expect.return_value = [str(len(sources) * MIB), "0", "0", "0"]
                if len(sources) == 3 and invalid_source is not None:
                    source.expect.return_value = invalid_source
                yield source
            else:
                self.assertEqual(role, "candidate")
                entry = "window" if mode == "managed" else mode
                self.assertEqual(command[:2], [self.options["managed"], entry])
                with patch("bench.network.throughput.window.payload") as payload:
                    payload.return_value.stat.return_value.st_size = size
                    yield candidate
                    if mode == "reuse":
                        payload.assert_called_once_with(directory, True)
                        payload.return_value.stat.assert_called_once_with()
                    else:
                        payload.assert_not_called()
                for source in sources:
                    source.send.assert_not_called()

        with (
            patch("bench.network.throughput.window.participant", launch),
            patch("bench.network.throughput.window.prepare_fixture", return_value=("data", None)),
            patch("time.sleep"),
        ):
            evidence = measure(**{**self.options, "mode": mode, "pump": pump})
        candidate.ready.assert_called_once_with(4)
        return evidence, candidate, sources

    def test_pressure_uses_one_snapshot_per_sample_and_reads_sources_after_retirement(self):
        snapshot = [call.send("snapshot"), call.expect("snapshot")]
        for mode in ("pressure", "reuse"):
            for pump, start in ((True, "go"), (False, "hold")):
                with self.subTest(mode=mode, pump=pump):
                    evidence, peer, sources = self.trial(mode=mode, pump=pump)
                    self.assertEqual(peer.method_calls, [
                        call.ready(4), call.send("limits"), call.expect("limits"),
                        *snapshot, call.send(start), *(snapshot * 6)])
                    self.assertEqual(evidence["limit_bytes_s"], GIB)
                    self.assertEqual(evidence["source_bytes"], [i * MIB for i in range(1, 5)])
                    self.assertEqual("reused_file_bytes" in evidence, mode == "reuse")
                    self.assertEqual([(s["accepted_bytes"], s["jobs"]) for s in evidence["timeline"]],
                                     [(i * MIB, i) for i in range(7)])
                    for source in sources:
                        source.send.assert_called_once_with("sent")
                        source.expect.assert_called_once_with("sent")

    def test_reuse_checks_payload_size_before_retirement_and_reports_the_actual_length(self):
        for size in (MIB, 127 * MIB, 128 * MIB):
            evidence, _, _ = self.trial(mode="reuse", size=size)
            self.assertEqual(evidence["reused_file_bytes"], size)
        for size in (MIB - 1, 128 * MIB + 1, 8 * GIB):
            with self.subTest(size=size), self.assertRaises(ValueError):
                self.trial(mode="reuse", size=size)

    def test_pressure_refuses_incomplete_or_inconsistent_snapshot_replies(self):
        for mode in ("pressure", "reuse"):
            for reply in (["0"] * 4, ["0", "0", "1", "4"] + ["0"] * (len(COUNTERS) + 65)):
                with self.subTest(mode=mode, reply=reply), self.assertRaises(ValueError):
                    self.trial(mode=mode, invalid_snapshot=reply)

    def test_standard_windows_do_not_request_or_export_diagnostic_counters(self):
        evidence, peer, sources = self.trial(mode="managed")
        peer.send.assert_called_once_with("go")
        self.assertEqual((peer.sample.call_count, peer.stats.call_count), (7, 7))
        peer.expect.assert_not_called()
        self.assertTrue(evidence.keys() <= FIELDS)
        self.assertTrue(FIELDS.isdisjoint({"limit_bytes_s", "source_bytes", "reused_file_bytes"}))
        for source in sources:
            source.send.assert_not_called()

    def test_wrong_limits_reverse_payload_and_malformed_source_reports_fail_closed(self):
        for mode in ("pressure", "reuse"):
            for limits in ([], [str(GIB), "0"], ["0", str(GIB)], [str(GIB // 2)] * 2):
                with self.subTest(mode=mode, limits=limits), self.assertRaises(ValueError):
                    self.trial(mode=mode, limits=limits)
            for reply in (["1", "1", "0", "0"], ["1", "0", "1", "0"], ["1", "0", "0", "1"],
                          ["-1", "0", "0", "0"], ["1", "0", "0"]):
                with self.subTest(mode=mode, reply=reply), self.assertRaises(ValueError):
                    self.trial(mode=mode, invalid_source=reply)

    def test_early_stopped_pressure_data_cannot_describe_a_full_window(self):
        self.options["checkpoint"].side_effect = lambda pid, second: second != 4
        for mode in ("pressure", "reuse"):
            with self.subTest(mode=mode), self.assertRaises(ValueError):
                self.trial(mode=mode)
