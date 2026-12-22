"""Only a live producer with a complete receipt can attest forced process exit."""

from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock, patch

import store_desktop


class ProvisionTests(unittest.TestCase):
    def test_creation_before_the_write_does_not_trigger_an_early_kill(self):
        marker = Mock()
        marker.read_bytes.side_effect = [FileNotFoundError(), b"", b"1"]
        child = Mock()
        child.poll.return_value = None
        with patch.object(store_desktop.time, "sleep"):
            store_desktop.await_provision(child, marker)
        self.assertEqual(marker.read_bytes.call_count, 3)
        self.assertEqual(child.poll.call_count, 3)

    def test_an_incomplete_or_invalid_acknowledgement_prevents_verification(self):
        for data, exit_code in [(b"1", 1), (b"11", None), (b"\x01", None), (b"", 0)]:
            with (self.subTest(data=data, exit_code=exit_code),
                  tempfile.TemporaryDirectory() as directory,
                  patch.object(store_desktop.subprocess, "Popen") as start,
                  patch.object(store_desktop.subprocess, "run") as verify):
                child = start.return_value.__enter__.return_value
                child.poll.return_value = exit_code
                child.wait.return_value = 1
                root = Path(directory)
                (root / "ready").write_bytes(data)
                (root / "verified").write_bytes(b"1")
                with self.assertRaises(RuntimeError):
                    store_desktop.exercise("probe", root, {})
                child.kill.assert_called_once()
                verify.assert_not_called()

    def test_waiting_for_an_empty_file_has_a_deadline(self):
        marker = Mock()
        marker.read_bytes.return_value = b""
        child = Mock()
        child.poll.return_value = None
        with (patch.object(store_desktop.time, "monotonic", side_effect=[0, 1, 30]),
              patch.object(store_desktop.time, "sleep"),
              self.assertRaisesRegex(RuntimeError, "did not acknowledge")):
            store_desktop.await_provision(child, marker)
