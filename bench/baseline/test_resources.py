"""All offline checks inject counters and never purge the machine cache."""

from pathlib import Path
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

from bench.baseline import cache, rusage
from bench.baseline.rusage import Counters, Meter, delta


class Resources(unittest.TestCase):
    def test_cold_and_hot_pages_have_inclusive_opposite_bounds(self):
        for mode, good, bad in (("cold", 1, 2), ("hot", 99, 98)):
            invoke = Mock()
            stats = cache.prepare(Path(__file__), mode, measure=lambda _: (good, 100), invoke=invoke)
            self.assertEqual(stats["resident_pages"], good)
            self.assertEqual(invoke.call_count, int(mode == "cold"))
            if mode == "cold":
                self.assertEqual(invoke.call_args.args[0], ["sudo", "-n", "/usr/sbin/purge"])
            with self.assertRaises(ValueError):
                cache.prepare(Path(__file__), mode, measure=lambda _: (bad, 100), invoke=invoke)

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
