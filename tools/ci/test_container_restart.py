"""A recycled PID namespace number must never select the recovery process."""

from contextlib import contextmanager, redirect_stdout
import io
import unittest
from unittest.mock import Mock, patch

import container_restart as restart


class RestartTests(unittest.TestCase):
    def simulate(self, *, result=0, boot="boot", shared=False):
        active = set()
        self.phases = []
        self.addCleanup(self.assertEqual, active, set())

        @contextmanager
        def container(cli, image, mount, probe, name):
            # Reproduce a kernel that immediately reuses the lowest free number.
            namespace = min({1, 2, 3} - active)
            if "successor" in name:
                self.assertIn((1, b"owner\n"), self.phases)
            active.add(namespace)
            process = Mock(stdin=io.BytesIO())
            process.wait.return_value = result
            try:
                if "successor" in name:
                    yield name, process, boot, "1" if shared else str(namespace)
                else:
                    yield name, process, "boot", str(namespace)
            finally:
                if phase := process.stdin.getvalue():
                    self.phases.append((namespace, phase))
                active.remove(namespace)

        def command(cli, action, *args):
            if action == "wait":
                return "137" if args[0] == "test-owner" else "0"

        with patch.object(restart, "container", container), patch.object(restart, "command", command), \
                patch.object(restart, "barrier", return_value="BOUND"), redirect_stdout(io.StringIO()):
            restart.check([], "image", [], "probe", "test")

    def test_recycling_the_first_free_number_still_allows_one_distinct_successor(self):
        self.simulate()
        self.assertEqual(self.phases, [(1, b"owner\n"), (2, b"recover\n")])

    def test_a_failed_recovery_is_never_retried(self):
        with self.assertRaisesRegex(RuntimeError, "successor failed"):
            self.simulate(result=1)
        self.assertEqual(self.phases, [(1, b"owner\n"), (2, b"recover\n")])

    def test_a_different_boot_or_a_shared_namespace_never_opens_the_profile(self):
        for options in (dict(boot="other"), dict(shared=True)):
            with self.subTest(options=options):
                with self.assertRaisesRegex(RuntimeError, "same boot|distinct PID namespace"):
                    self.simulate(**options)
                self.assertEqual(self.phases, [(1, b"owner\n")])
