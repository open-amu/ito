"""All offline checks inject counters and never purge the machine cache."""

from pathlib import Path
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

from bench.baseline import cache, participants, report, rusage
from bench.baseline.rusage import Counters, Meter, delta


class Resources(unittest.TestCase):
    def test_cold_and_hot_pages_have_inclusive_opposite_bounds(self):
        for mode, good, bad in (("cold", 1, 2), ("hot", 99, 98)):
            invoke = Mock()
            wait = Mock()
            stats = cache.prepare(Path(__file__), mode, measure=lambda _: (good, 100),
                                  invoke=invoke, delay=wait, now=Mock(side_effect=[1, 5_000_000_001]))
            self.assertEqual(stats["resident_pages"], good)
            self.assertEqual(invoke.call_count, int(mode == "cold"))
            if mode == "cold":
                self.assertEqual(invoke.call_args.args[0], ["sudo", "-n", "/usr/sbin/purge"])
                wait.assert_called_once_with(5)
            else:
                wait.assert_not_called()
                self.assertEqual(set(stats), {"resident_pages", "total_pages"})
            with self.assertRaises(ValueError):
                cache.prepare(Path(__file__), mode, measure=lambda _: (bad, 100),
                              invoke=invoke, delay=wait)

    def test_a_cold_window_requires_the_same_capacity_and_cold_pages_after_settling(self):
        for first, last in [((2, 100), (0, 100)), ((0, 100), (2, 100)), ((1, 100), (0, 101))]:
            with self.subTest(first=first, last=last):
                measure = Mock(side_effect=[first, last])
                purge, wait = Mock(), Mock()
                with self.assertRaises(ValueError):
                    cache.prepare(Path(__file__), "cold", measure=measure, invoke=purge,
                                  delay=wait, now=Mock(side_effect=[10, 5_000_000_010]))
                purge.assert_called_once()
                self.assertEqual(wait.call_count, int(first[0] <= 1))

    def test_one_fixed_interval_separates_purge_from_the_final_residency_proof(self):
        events = []
        counts = iter([(0, 100), (1, 100)])
        def measure(_):
            events.append("probe")
            return next(counts)
        result = cache.prepare(Path(__file__), "cold", measure=measure,
                               invoke=lambda *args, **kwargs: events.append("purge"),
                               delay=events.append, now=Mock(side_effect=[100, 5_001_000_100]))
        self.assertEqual(events, ["purge", "probe", 5, "probe"])
        self.assertEqual(result, {"post_purge_pages": 0, "cold_settle_ns": 5_001_000_000,
                                  "resident_pages": 1, "total_pages": 100})
        report.numeric(result, participants.WINDOW)
        with self.assertRaises(ValueError):
            report.numeric(dict(result, absolute_path=1), participants.WINDOW)

    def test_a_short_or_reversed_clock_cannot_start_a_cold_window(self):
        for interval in (-1, 0, 4_999_999_999):
            with self.subTest(interval=interval), self.assertRaisesRegex(ValueError, "incomplete"):
                cache.prepare(Path(__file__), "cold", measure=lambda _: (0, 100),
                              invoke=Mock(), delay=Mock(), now=Mock(side_effect=[0, interval]))

    def test_wait4_checks_lifetime_cpu_but_only_the_sample_delta_counts(self):
        values = iter([Counters(200, 0, 400, 5), Counters(700, 300, 600, 7),
                       Counters(980, 500, 700, 9)])
        meter = Meter(lambda _: next(values), lambda _: (1000, 2000))
        child = SimpleNamespace(pid=7)
        meter.observe(7, 15)
        meter.observe(7, 75)
        meter.observe(7, -2)
        with self.assertRaises(ValueError):
            meter.metrics(15, 75)
        meter.reap(child, "candidate")
        for role in ("source", "source", "receiver"):
            meter.reap(SimpleNamespace(pid=11), role)
        self.assertEqual(meter.metrics(15, 75), {"cpu_ns": 500, "disk_bytes": 300,
                         "logical_bytes": 200, "footprint": 7, "rss": 2000, "source_cpu_ns": 2000})

    def test_stale_processes_regressing_counters_and_excess_error_are_rejected(self):
        meter = Meter(lambda _: Counters(1021, 3, 3, 3), lambda _: (1000, 2000))
        meter.observe(1, 1)
        for pid, tick in ((2, 2), (1, 1)):
            with self.assertRaises(ValueError):
                meter.observe(pid, tick)
        with self.assertRaises(ValueError):
            meter.reap(SimpleNamespace(pid=1), "candidate")
        with self.assertRaises(ValueError):
            delta(Counters(1, 2, 3, 4), Counters(5, 1, 4, 5))

    def test_detaching_a_disk_image_neither_reverses_nor_inflates_ssd_write_totals(self):
        def driver(name, identity, written):
            return {"IOClass": "IOBlockStorageDriver", "IORegistryEntryID": identity,
                    "Statistics": {"Bytes (Write)": written},
                    "IORegistryEntryChildren": [{"BSD Name": name, "Whole": True}]}

        internal = driver("disk0", 1, 90)
        image = driver("disk9", 2, 100)
        cases = [[image, internal], [driver("disk0", 1, 91)], [image], [internal, internal],
                 [driver("disk0", 3, 95)], [driver("disk0", 1, -1)]]
        with patch.object(rusage, "_physical_source", return_value=("disk0", 1)), \
                patch.object(rusage, "_drivers", side_effect=cases):
            self.assertEqual((rusage.device_written(), rusage.device_written()), (90, 91))
            for _ in range(4):
                with self.assertRaises(ValueError):
                    rusage.device_written()
