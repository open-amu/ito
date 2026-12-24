"""Order, invalidation and bounded retries are tested with a controlled clock."""

import unittest

from bench.baseline.rounds import Invalid, TrialFailure, collect, order


class RoundGroups(unittest.TestCase):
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
