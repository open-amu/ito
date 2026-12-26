"""Refuse biased timing, missing recovery and a partial round before selecting a strategy."""

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from bench.file_io import stalls as run

S = run.SECOND


def trace():
    return dict(arm="A", rate=50, blocks=220000, discarded_ns=0, overlap=0,
                cpu_100ns=100, process_write_bytes=220000 * run.BLOCK,
                checks=[[30*S, 30*S, 30*S+100, 90000], [60*S+100, 60*S+110, 60*S+140, 180000]],
                end=[70*S, 70*S, 71*S], recovery=[69*S, 69*S, 69*S+10],
                write_ns=[1, 4, 6], wait_ns=[1, 5, 9], worst=[1, 4, 10], early=[],
                reads=[[i*S//20, i*S//20+200, i*S//20+201] for i in range(1, 1400)])


def rounds():
    return [dict(arm=arm, rate=rate, read_wait_ns=[1, 2, 50_000_000], write_wait_ns=[1, 2, 3],
                 early_ns=[1, 2, 3], checkpoint_ns=[4, 49_999_999], blocks=rate * 70 * 64)
            for arm, rate in run.ORDER]


class Stalls(unittest.TestCase):
    def test_due_read_wait_includes_owner_delay_and_final_flush_is_separate(self):
        row = run.receipt(trace(), "A", 50)
        self.assertEqual(row["read_wait_ns"], [201]*3)
        self.assertEqual(row["read_ns"], [1]*3)
        self.assertEqual(row["checkpoint_ns"], [100, 40])
        self.assertEqual(row["final_ns"], S)

    def test_either_missing_checkpoint_short_cooldown_or_short_recovery_invalidates_the_arm(self):
        for field, value in (("checks", trace()["checks"][:1]), ("recovery", [64*S]*3),
                             ("reads", trace()["reads"][:-1]), ("blocks", 224001),
                             ("end", [69*S]*3), ("write_ns", [1, 0, 1])):
            with self.subTest(field=field), self.assertRaises(ValueError):
                run.receipt({**trace(), field: value}, "A", 50)
        sample = trace()
        sample["checks"][1][0] -= 1
        with self.assertRaises(ValueError):
            run.receipt(sample, "A", 50)

    def test_every_batch_and_drain_precedes_the_next_owner_flush(self):
        row = dict(trace(), arm="B", early=[[i*S, i*S+100] for i in range(1, 27)])
        run.receipt(row, "B", 50)
        row["early"][-1][1] = 30*S+1
        with self.assertRaises(ValueError):
            run.receipt(row, "B", 50)
        row["early"].pop()
        with self.assertRaises(ValueError):
            run.receipt(row, "B", 50)

    def test_every_speed_and_round_must_meet_the_bounds(self):
        self.assertEqual(run.choose(rounds()), "B")
        for column, value in (("checkpoint_ns", 50_000_000), ("write_wait_ns", 50_000_001),
                              ("read_wait_ns", 50_000_001)):
            data = rounds()
            data[-2][column][-1] = value
            self.assertEqual(run.choose(data), "C")
            data[3]["blocks"] = 207119
            data[5]["blocks"] = 218020
            self.assertEqual(run.choose(data), "A")
            data[3]["blocks"] += 1
            self.assertEqual(run.choose(data), "C")
            data[2]["early_ns"][-1] = 100_000_000
            self.assertEqual(run.choose(data), "A")
        with self.assertRaises(ValueError):
            run.choose(rounds()[:-1])

    def test_no_write_without_an_explicit_run(self):
        with patch.object(sys, "argv", ["stalls"]), patch.object(run, "power") as power:
            with self.assertRaises(ValueError):
                run.main()
            power.assert_not_called()

    def test_failure_stops_before_the_next_arm_and_preserves_the_charge(self):
        with tempfile.TemporaryDirectory() as folder, patch.object(run, "power"), \
                patch.object(run.shutil, "disk_usage") as disk, patch.object(run.counters, "run") as child:
            disk.return_value.free = 20 << 30
            child.side_effect = subprocess.TimeoutExpired("arm", 120)
            with self.assertRaises(subprocess.TimeoutExpired):
                run.measure("worker", Path(folder))
            child.assert_called_once()
            raw = Path(folder) / "arms.jsonl"
            self.assertEqual(json.loads(raw.read_bytes())["planned_bytes"], 3500 * run.MIB)
            self.assertEqual(list(Path(folder).iterdir()), [raw])
