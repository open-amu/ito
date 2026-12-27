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


def rounds(order=run.ORDER):
    return [dict(arm=arm, rate=rate, read_wait_ns=[1, 2, 50_000_000], write_wait_ns=[1, 2, 3],
                 write_ns=[1, 2, 3], early_ns=[1, 2, 3], checkpoint_ns=[4, 49_999_999],
                 blocks=rate * 70 * 64) for arm, rate in order]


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
        for args in ([], ["--scattered"], ["--run", "--scattered", "C"]):
            with patch.object(sys, "argv", ["stalls", *args]), patch.object(run, "power") as power:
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


class Scattered(unittest.TestCase):
    def test_only_the_extra_flag_switches_the_explicit_run_to_scattered(self):
        for flags, scattered in (([], False), (["--scattered"], True)):
            with (patch.object(sys, "platform", "win32"), patch("builtins.print"),
                  patch.object(sys, "argv", ["stalls", "--run", *flags]), patch.object(run, "power"),
                  patch.object(run.diagnostic, "prepare", return_value=("worker", Path("parent"))),
                  patch.object(run.tempfile, "mkdtemp", return_value="output"),
                  patch.object(run, "measure", return_value={}) as measure):
                run.main()
                measure.assert_called_once_with("worker", Path("output"), scattered=scattered)

    def test_only_the_paired_control_service_can_relax_waits_and_never_checkpoints(self):
        rows = rounds(run.SCATTERED_ORDER)
        for row in rows:
            if row["arm"] == "A":
                row["write_ns"][2] = 200_000_000
                row["write_wait_ns"][2] = 700_000_000
        control, helper = rows[3], rows[2]
        control["write_ns"][2] = 50_000_000
        self.assertEqual(run.choose(rows, scattered=True), "B")
        helper["read_wait_ns"][2] += 1
        self.assertEqual(run.choose(rows, scattered=True), "A")
        control["write_ns"][2] = 60_000_003
        for key in ("read_wait_ns", "write_wait_ns"):
            helper[key][2] = 75_000_003
            self.assertEqual(run.choose(rows, scattered=True), "B")
            helper[key][2] += 1
            self.assertEqual(run.choose(rows, scattered=True), "A")
            helper[key][2] -= 1
        helper["checkpoint_ns"][1] = 50_000_000
        self.assertEqual(run.choose(rows, scattered=True), "A")

    def test_incomplete_reordered_and_append_rounds_are_rejected(self):
        rows = rounds(run.SCATTERED_ORDER)
        for sample in (rows[:-1], rows[4:] + rows[:4], rounds()):
            with self.assertRaises(ValueError):
                run.choose(sample, scattered=True)
        rows[6]["write_wait_ns"][2] = 50_000_001
        self.assertEqual(run.choose(rows, scattered=True), "A")

    def test_append_and_impossible_scattered_layouts_cannot_produce_a_sample(self):
        row = dict(trace(), scattered_first_piece=1445, eof_bytes=3500 * run.MIB)
        run.receipt(row, "A", 50, scattered=True)
        with self.assertRaises(ValueError):
            run.receipt(row, "A", 50)
        for sample in (trace(), dict(row, scattered_first_piece=2945), dict(row, eof_bytes=1),
                       dict(row, eof_bytes=3501 * run.MIB), dict(row, eof_bytes=3000 * run.MIB)):
            with self.assertRaises(ValueError):
                run.receipt(sample, "A", 50, scattered=True)

    def test_scattered_arms_charge_two_reversed_rounds_without_reusing_a_payload(self):
        first = ["A 50 scattered", "B 50 scattered", "B 150 scattered", "A 150 scattered"]
        with tempfile.TemporaryDirectory() as folder, patch.object(run, "power"), \
                patch.object(run.shutil, "disk_usage") as disk, patch.object(run.counters, "run") as child, \
                patch("builtins.print"):
            disk.return_value.free = 20 << 30
            child.side_effect = [
                dict(trace(), arm=arm, rate=rate, scattered_first_piece=run.FIRST[rate],
                     eof_bytes=rate * 70 * run.MIB,
                     early=[] if arm == "A" else [[i*S, i*S+100] for i in range(1, 27)])
                for arm, rate in run.SCATTERED_ORDER]
            result = run.measure("worker", Path(folder), scattered=True)
            self.assertEqual(result["choice"], "B")
            self.assertEqual([c.args[2] for c in child.call_args_list], first + first[::-1])
            self.assertEqual(len({c.args[1] for c in child.call_args_list}), 8)
            raw = (Path(folder) / "arms.jsonl").read_bytes().splitlines()
            attempts = [json.loads(line) for line in raw[::2]]
            self.assertTrue(all(a["scattered"] for a in attempts))
            self.assertEqual(sum(a["planned_bytes"] for a in attempts), 56000 * run.MIB)
