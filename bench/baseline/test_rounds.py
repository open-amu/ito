"""Order, invalidation and bounded retries are tested with a controlled clock."""

import unittest
from unittest.mock import Mock

from bench.baseline.rounds import Invalid, TrialFailure, collect, order


class RoundGroups(unittest.TestCase):
    def test_a_brief_drop_in_background_load_cannot_consume_another_attempt(self):
        elapsed, trials, samples = [0], [], []
        readings = iter([True, False, True, True, False, True, True, True])

        def inspect(phase):
            return next(readings) if phase == "recovery" else phase != "after" or elapsed[0] > 0

        def delay(seconds):
            elapsed[0] += seconds

        result = collect("AB", lambda name: trials.append((name, elapsed[0])) or elapsed[0],
                         inspect, samples.append, lambda rows: rows[0], initial=1,
                         now=lambda: elapsed[0], delay=delay)
        self.assertEqual(trials, [("B", 0), ("A", 0), ("B", 80), ("A", 80)])
        self.assertEqual([row["result"] for row in samples], ["environment", "valid"])
        self.assertEqual(result, {"A": 80, "B": 80})

    def test_intermittent_recovery_does_not_extend_the_ten_minute_deadline(self):
        time = [0]
        samples = []

        def delay(seconds):
            time[0] += seconds

        def inspect(phase):
            return phase == "recovery" and time[0] % 30 != 0

        with self.assertRaisesRegex(Invalid, "environment"):
            collect("AB", self.fail, inspect, samples.append, self.fail,
                    now=lambda: time[0], delay=delay)
        self.assertEqual(time[0], 600)
        self.assertEqual(len(samples), 1)

    def test_order_rotates_without_changing_membership(self):
        self.assertEqual([order("AB", i) for i in range(1, 5)], ["BA", "AB"] * 2)
        self.assertEqual([order("ABC", i) for i in range(1, 5)], ["ABC", "BCA", "CAB", "ABC"])
        for paths in ("", "AA", "ABCD"):
            with self.assertRaises(ValueError):
                order(paths, 1)

    def test_failed_second_path_replays_its_pair_last_before_adding_balanced_rounds(self):
        runs, samples, groups = [], [], []

        def launch(path):
            runs.append(path)
            if len(runs) == 2:
                raise TrialFailure("integrity")
            return len(runs)

        def decide(rows):
            groups.append(rows)
            return {"extend": len(rows) == 5}

        collect("AB", launch, lambda _: True, samples.append, decide)
        self.assertEqual([sample["round"] for sample in samples], [1, 2, 3, 4, 5, 1, 6, 7])
        self.assertEqual(samples[0]["result"], "integrity")
        self.assertEqual(samples[0]["observations"], {"B": 1})
        self.assertEqual(groups[0][0], {"B": 11, "A": 12})
        self.assertEqual(groups[1][5:], [{"A": 13, "B": 14}, {"B": 15, "A": 16}])

    def test_third_invalid_group_aborts_and_keeps_all_failures(self):
        samples = []
        def fail(_):
            raise TrialFailure("sampling")
        with self.assertRaisesRegex(Invalid, "invalid_rounds"):
            collect("AB", fail, lambda _: True, samples.append, self.fail)
        self.assertEqual(len(samples), 3)

    def test_unhealthy_postcheck_invalidates_even_a_complete_group(self):
        elapsed = [0]
        samples = []
        def delay(seconds):
            elapsed[0] += seconds
        with self.assertRaisesRegex(Invalid, "environment"):
            collect("AB", lambda _: 1, lambda phase: phase == "before", samples.append,
                    self.fail, now=lambda: elapsed[0], delay=delay)
        self.assertEqual(elapsed[0], 600)
        self.assertEqual(samples[0]["observations"], {"B": 1, "A": 1})
        self.assertEqual(samples[0]["result"], "environment")

    def test_failed_shared_window_replaces_the_whole_pair_and_preserves_the_observations(self):
        samples = []
        def validate(row):
            if not samples:
                raise TrialFailure("sampling")
        result = collect("AB", lambda path: path, lambda _: True, samples.append,
                         lambda rows: {"complete": len(rows)}, initial=1, validate=validate)
        self.assertEqual(result, {"complete": 1})
        self.assertEqual([s["result"] for s in samples], ["sampling", "valid"])
        self.assertEqual([list(s["observations"]) for s in samples], [["B", "A"]] * 2)


class FixedPairs(unittest.TestCase):
    def test_a_noisy_or_crossing_result_is_never_used_to_select_a_replacement(self):
        calls = []

        def launch(mode):
            calls.append(mode)
            return 100

        result = collect(("bare", "managed"), launch, lambda _: True, lambda _: None,
                         lambda rows: {"decision": "extend"}, fixed=True, initial=12)
        self.assertEqual(result["decision"], "extend")
        self.assertEqual(calls, ["managed", "bare", "bare", "managed"] * 6)

    def test_a_failed_end_gate_repeats_the_whole_pair_at_the_tail_in_its_original_order(self):
        elapsed, rows = [0], []

        def inspect(phase):
            return phase != "after" or len(rows) >= 2

        def advance(seconds):
            elapsed[0] += seconds

        summary = collect(("bare", "managed"), lambda mode: 100,
                          inspect, rows.append, lambda batch: {"pairs": len(batch)},
                          initial=6, fixed=True, now=lambda: elapsed[0], delay=advance)
        self.assertEqual(summary["pairs"], 6)
        self.assertEqual([r["round"] for r in rows], [1, 2, 3, 4, 5, 6, 1, 2])
        self.assertEqual([r["result"] for r in rows], ["environment"] * 2 + ["valid"] * 6)
        self.assertEqual([list(r["observations"]) for r in rows[:2]],
                         [list(r["observations"]) for r in rows[-2:]])
        self.assertEqual(elapsed, [60])

    def test_an_integrity_fault_never_spends_an_environment_replacement(self):
        launch = Mock(side_effect=TrialFailure("integrity"))
        with self.assertRaises(TrialFailure):
            collect(("bare", "managed"), launch, lambda _: True, self.fail, self.fail,
                    initial=6, fixed=True)
        self.assertEqual(launch.call_count, 1)
