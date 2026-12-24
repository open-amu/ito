"""A reference session can wait for an idle host without ignoring other admission failures."""

import unittest
from unittest.mock import patch

from bench.baseline import preflight, rounds


def attempt(states):
    elapsed = [0]

    def delay(seconds):
        elapsed[0] += seconds

    recover = rounds.recover
    with patch.object(preflight, "inspect", side_effect=states) as inspect, \
            patch("builtins.print"), \
            patch.object(rounds, "recover", side_effect=lambda probe: recover(
                probe, now=lambda: elapsed[0], delay=delay)):
        preflight.admit(10, 20, 30)
    return elapsed[0], inspect


class Admission(unittest.TestCase):
    def test_only_the_background_gate_defers_a_clean_build(self):
        busy = {"background": False, "valid": False}
        idle = {"background": True, "valid": True}
        elapsed, probe = attempt([idle])
        self.assertEqual(elapsed, 0)
        probe.assert_called_once_with(10, 20, 30)
        elapsed, probe = attempt([busy, idle, busy, idle, idle, idle])
        self.assertEqual(elapsed, 50)
        self.assertEqual(probe.call_count, 6)
        self.assertTrue(all(call.args == (10, 20, 30) for call in probe.call_args_list))

    def test_any_new_failure_ends_the_wait_without_echoing_local_values(self):
        busy = {"background": False, "valid": False}
        for state, message in [
            (dict(busy, backup=False, private_name=False), "background, backup"),
            ({"valid": False, "probe_failed": True}, "probe_failed"),
            ({"valid": False, "private_name": False}, "probe_failed"),
            ({"valid": False, "awake": False}, "awake"),
        ]:
            for start in ([], [busy]):
                with self.assertRaises(preflight.NotReady) as failure:
                    attempt(start + [state])
                self.assertEqual(str(failure.exception), message)

    def test_preflight_exhaustion_never_starts_a_partial_session(self):
        with self.assertRaisesRegex(rounds.Invalid, "environment"):
            attempt([{"valid": False, "background": False}] * 61)
