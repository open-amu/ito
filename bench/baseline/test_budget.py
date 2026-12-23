"""Exercise both admission and runtime write ceilings without device I/O."""

import unittest

from bench.baseline.budget import Budget, Exhausted, GIB, SESSION_MAX, WEEK, check_frequency, forecast


class WriteLimits(unittest.TestCase):
    def test_all_paths_and_per_launch_costs_contribute_to_the_plan(self):
        self.assertEqual(forecast(rounds=5, paths=2, seconds=75, peak=GIB, fixed=GIB), 760 * GIB)
        with self.assertRaises(Exhausted):
            Budget(100, forecast(rounds=5, paths=2, seconds=660))
        with self.assertRaises(ValueError):
            forecast(rounds=1, paths=1, seconds=-1)

    def test_exact_plan_is_allowed_but_reaching_the_device_ceiling_stops_the_session(self):
        budget = Budget(50, SESSION_MAX, 80)
        budget.check(100, reserve=SESSION_MAX-50)
        self.assertEqual(budget.record(), dict(planned_bytes=SESSION_MAX, actual_bytes=50,
                                               series_bytes=130))
        for observed, reserve in [(99, 0), (100, SESSION_MAX-49), (50+SESSION_MAX, 0)]:
            with self.assertRaises(Exhausted):
                budget.check(observed, reserve=reserve)
        with self.assertRaises(Exhausted):
            Budget(0, SESSION_MAX+1)

    def test_weekly_gate_only_restricts_full_development_sessions(self):
        with self.assertRaises(Exhausted):
            check_frequency(WEEK, 1, development=True, full=True)
        for development, full, last in ((True, True, 0), (True, True, None),
                                        (False, True, 1), (True, False, 1)):
            check_frequency(WEEK, last, development=development, full=full)
