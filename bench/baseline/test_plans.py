"""Offline exercises of the real group catalogue, launcher and verdict boundaries."""

import os
from pathlib import Path
import tempfile
import unittest

from bench.baseline import assessment, budget, groups, participants, plans, report, rounds
from bench.baseline.run import parser


class Acceptance(unittest.TestCase):
    def test_matrix_covers_distinct_fixed_cases_and_all_three_interruptions(self):
        self.assertEqual(len(groups.GROUPS), len(list(groups.catalog())))
        counts = {}
        for group in groups.GROUPS.values():
            self.assertTrue(report.SAFE.fullmatch(group.name))
            counts[group.bench] = counts.get(group.bench, 0) + 1
        self.assertEqual(counts, dict(throughput=12, playback=72, control=4, seeding=2,
                                      isolation=3, recheck=36, contention=16))

    def test_one_shell_entry_expands_each_reproduction_command_without_paths(self):
        top = parser()
        for command in (["calibrate"], ["session", "--group", "control-fake", "--smoke"],
                        ["session", "--group", "download-1m-1", "--compare", "a"*40]):
            args = top.parse_args([*command, "--series", "series"])
            group, = plans.select(args)
            revisions = ["b"*40] + ([args.compare] if args.compare else [])
            line = plans.command(args, group, revisions)
            self.assertEqual(plans.select(top.parse_args(line[2:])), [group])

    def test_the_series_must_calibrate_before_download_and_cannot_outgrow_its_sample(self):
        group = groups.GROUPS["download-1m-1"]
        free = 200 * budget.GIB
        with self.assertRaises(rounds.Invalid):
            plans.prepare([group], None, budget.RATE_LIMIT, free, False)
        with self.assertRaises(rounds.Invalid):
            plans.prepare([group], {"short": False}, budget.RATE_LIMIT, free, False)
        selected, planned = plans.prepare([group], {"short": True}, budget.RATE_LIMIT, free, True)
        self.assertEqual(selected, [group])
        self.assertEqual(planned, 15 * 75 * budget.RATE_LIMIT)

    def test_cold_diagnostics_require_explicit_purge_and_replay_only_for_cold_groups(self):
        top = parser()
        base = ["session", "--series", "short", "--group", "seed-1m-1-hot"]
        cold = ["--group", "seed-1m-1-cold", "--group", "play-v1-4096k-cold"]
        for flags in (["--smoke", *cold], ["--allow-purge", *cold], ["--smoke", "--allow-purge"]):
            with self.subTest(flags=flags), self.assertRaises(ValueError):
                plans.select(top.parse_args(base + flags))
        args = top.parse_args(base + cold + ["--smoke", "--allow-purge"])
        selected = plans.select(args)
        self.assertEqual(len(selected), 3)
        for group in selected:
            self.assertTrue(group.smoke)
            self.assertEqual(group.seconds, 3)
            command = plans.command(args, group, ["a" * 40])
            self.assertEqual("--allow-purge" in command, group.cache == "cold")
            self.assertEqual(plans.select(top.parse_args(command[2:])), [group])
            self.assertEqual(assessment.assess(group, [{}])["decision"], "diagnostic")
        unchanged = plans.select(top.parse_args(base + cold))
        self.assertTrue(all(not group.smoke and group.seconds == 75 for group in unchanged))

    def test_paired_threshold_at_exact_limit_consumes_fifteen_complete_rounds(self):
        group = groups.GROUPS["download-1m-1"]
        def launch(path):
            return {"goodput": 100 if path == "bare" else 95}
        samples = []
        summary = rounds.collect(group.paths(False), launch, lambda _: True, samples.append,
                                 lambda rows: assessment.assess(group, rows, 200))
        self.assertEqual((summary["decision"], len(samples)), ("undecided", 15))
        report.numeric(summary, assessment.SUMMARY)
        summary = assessment.assess(group, [r["observations"] for r in samples], 124)
        self.assertEqual(summary["decision"], "source_limited")

    def test_zero_measured_writes_do_not_become_an_infinite_improvement(self):
        group = groups.GROUPS["seed-1m-1-hot"]
        paths = group.paths(True)
        row = {key: {"goodput": 1, "write_amplification": 0} for key in paths}
        result = assessment.assess(group, [row] * 5, 100)
        self.assertEqual(result["ratios"]["write_amplification"]["decision"], "unavailable")

    def test_failure_restores_process_environment_and_removes_partial_downloads(self):
        original = (Path.cwd(), os.environ.get("TMPDIR"), tempfile.gettempdir())
        with tempfile.TemporaryDirectory() as parent:
            with self.assertRaises(InterruptedError):
                with participants.workspace(Path(parent)) as path:
                    self.assertEqual(Path.cwd(), path)
                    self.assertEqual(Path(tempfile.gettempdir()), path)
                    Path("output").write_bytes(b"partial")
                    raise InterruptedError
            self.assertFalse(list(Path(parent).iterdir()))
        self.assertEqual(original, (Path.cwd(), os.environ.get("TMPDIR"), tempfile.gettempdir()))
