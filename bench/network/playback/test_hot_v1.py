"""Use scripted gates and counters without running real disks or networks."""

import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

if sys.platform == "win32":
    raise unittest.SkipTest("hot-v1 requires macOS file locks and resource counters")

import fcntl

from bench.baseline import budget, rounds, rusage
from bench.network.playback import hot, hot_host, hot_media
from bench.network.playback.hot_writes import LIMIT, MARGIN, Writes
from bench.network.playback.layout import MIB, verify


def sample(logical=0, disk=0):
    return rusage.Counters(0, disk, logical, 0)


def scores(value):
    return dict(starts_p95=value, seeks_p95=value)


class StartConditions(unittest.TestCase):
    def test_the_session_stays_exclusive_while_a_reader_can_pin_every_ancestor(self):
        def shared(directory):
            fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY)
            try:
                fcntl.flock(fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
            finally:
                os.close(fd)

        def register(out, host, device, prior_mib):
            self.assertTrue(out.name.endswith(".noindex"))
            self.assertEqual(out.stat().st_mode & 0o777, 0o700)
            with self.assertRaises(BlockingIOError):
                shared(lock)
            # Mirror Lineage::open, without touching any external ancestor.
            for parent in (out, *out.parents):
                shared(parent)
                if parent == root:
                    return
            self.fail("workspace outside the test root")

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            lock = root / "target/baseline"
            with (patch.object(Path, "cwd", return_value=root), patch.object(hot.series, "awake"),
                  patch.object(hot_host, "Host"), patch.object(hot_host, "machine"),
                  patch.object(hot, "run", side_effect=register) as run, patch("builtins.print")):
                hot.main("run")
                run.assert_called_once()
            shared(lock)

    def test_build_admission_only_waits_for_an_excess_of_background_cpu(self):
        load = Mock(side_effect=[dict(valid=False, background=False), dict(valid=True)])
        with patch.object(rounds, "recover", side_effect=lambda gate: gate("recovery")) as recover:
            hot_host.admit(load)
            self.assertEqual(load.call_count, 2)
            with self.assertRaises(ValueError):
                hot_host.admit(lambda: dict(valid=False, background=False, thermal=False))
            self.assertEqual(recover.call_count, 1)

    def test_prepare_audits_products_without_creating_a_session(self):
        with patch.object(hot.sys, "platform", "darwin"), patch.object(hot, "run") as run, \
                patch.object(hot_host, "artifacts") as audit, patch("builtins.print"):
            hot.main("prepare")
            audit.assert_called_once_with()
            run.assert_not_called()


class SessionWrites(unittest.TestCase):
    def test_prior_writes_reduce_admission_and_live_headroom_without_becoming_observations(self):
        for invalid in (-1, 0.5, True, LIMIT // MIB):
            with self.assertRaises(ValueError):
                Writes(sample, prior_mib=invalid)
        read = Mock(return_value=sample())
        ledger = Writes(read, prior_mib=64)
        remaining = LIMIT - 64 * MIB
        ledger.reserve(remaining - MARGIN - 1)
        with self.assertRaises(budget.Exhausted):
            ledger.reserve(remaining - MARGIN)
        read.side_effect = lambda pid: sample(remaining if pid == -1 else 0)
        with self.assertRaises(budget.Exhausted):
            ledger.start("candidate", -1)
        self.assertEqual(ledger.record()["prior_bytes"], 64 * MIB)
        self.assertEqual(ledger.record()["observed_bytes"], remaining)
        self.assertEqual(ledger.record()["charged_bytes"], LIMIT)

    def test_all_replacement_pairs_fit_without_repeating_the_source(self):
        self.assertEqual(hot_media.PAIRS, {16384: 6, MIB: 12, 4 * MIB: 6})
        self.assertEqual(hot_media.forecast(), dict(source_bytes=40 * MIB + MIB // 8,
                                                    reader_bytes=577 * MIB + MIB // 2,
                                                    retry_bytes=160 * MIB + MIB // 2,
                                                    max_payload_bytes=778 * MIB + MIB // 8))

    def test_only_the_supervisor_creates_the_pinned_v1_source(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "sample"
            hot_media.create(path, 16384)
            self.assertEqual(path.stat().st_size, 8 * 16384)
            verify(path, hot_media.PINS[16384][0])
            with self.assertRaises(FileExistsError):
                hot_media.create(path, 16384)
            path.chmod(0o600)

    def test_early_and_late_writes_survive_reaping_and_pid_reuse(self):
        values = {}
        ledger = Writes(lambda pid: values.get(pid, sample()))
        ledger.prepare(100)
        ledger.start("source", -101)
        values[-101] = sample(3, 5)
        ledger.start("candidate", -102)
        ledger.close("source")
        values[-102] = sample(55, 7)
        ledger.close("candidate", 80)
        values[-102] = sample(88, 3)
        ledger.start("candidate", -102)
        ledger.close("candidate", 80)
        result = ledger.record()
        self.assertEqual([row["charged_bytes"] for row in result["children"]], [5, 80, 88])
        self.assertEqual(result["observed_bytes"], 100 + 5 + 80 + 88)
        self.assertEqual(result["incomplete"], [])

    def test_regressing_child_counters_block_retirement_of_the_active_child(self):
        readings = iter([sample(60), sample(40)])
        ledger = Writes(lambda pid: next(readings) if pid == -1 else sample())
        ledger.start("source", -1)
        with self.assertRaises(ValueError):
            ledger.close("source")
        self.assertEqual(ledger.record()["incomplete"], ["source"])
        self.assertEqual(ledger.closed, [])

    def test_a_pair_is_refused_before_launch_and_a_live_overrun_stops_the_session(self):
        counter = Mock(return_value=sample())
        ledger = Writes(counter)
        counter.return_value = sample(LIMIT - MARGIN - 8)
        with self.assertRaises(budget.Exhausted):
            ledger.reserve(8)
        self.assertEqual(ledger.closed, [])
        counter.return_value = sample(LIMIT)
        with self.assertRaises(budget.Exhausted):
            ledger.reserve(0)
        self.assertEqual(ledger.record()["observed_bytes"], LIMIT)

    def test_background_device_writes_are_recorded_but_do_not_spend_the_process_budget(self):
        with patch.object(hot_host, "private", return_value=(1, 2)), \
                patch.object(rusage, "device_written", side_effect=[100, 100 + LIMIT, 1]):
            host = hot_host.Host(None, 1)
            self.assertEqual(host.device_bytes(), LIMIT)
            with self.assertRaises(ValueError):
                host.device_bytes()

    def test_a_lost_device_or_replaced_directory_invalidates_the_run(self):
        with patch.object(hot_host, "private", side_effect=[(1, 2), (1, 3)]), \
                patch.object(rusage, "device_written", return_value=0):
            host = hot_host.Host(None, 1)
            with self.assertRaises(ValueError):
                host.inspect()


class PlaybackPairs(unittest.TestCase):
    def test_the_smallest_width_is_record_only_and_unresolved_intervals_remain_unresolved(self):
        rows = [{"bare": scores(100), "managed": scores(110)} for _ in range(12)]
        self.assertEqual(hot.compare(16384, rows[:6])["starts_p95"]["decision"], "observed")
        self.assertEqual(hot.compare(MIB, rows)["seeks_p95"]["decision"], "undecided")
        with self.assertRaises(ValueError):
            hot.compare(MIB, rows[:6])

    def test_each_pair_reserves_both_downloads_in_advance(self):
        ledger = Mock()
        with tempfile.TemporaryDirectory() as tmp, patch.object(hot, "arm", return_value=scores(100)) as arm:
            result = hot.measure(Path(tmp), None, 4 * MIB, lambda *_: True, ledger)
            self.assertEqual(result["starts_p95"]["decision"], "pass")
            self.assertEqual(arm.call_count, 12)
            self.assertEqual(ledger.reserve.call_count, 6)
            ledger.reserve.assert_called_with(64 * MIB)
