"""Fail closed when a replacement no longer covers the pinned call sites."""
import tempfile
import unittest
from pathlib import Path

import check
import egress


class EgressTests(unittest.TestCase):
    def test_both_send_branches_follow_the_session_gate_and_loopback_cap(self):
        original = egress.SOURCE.read_bytes()
        for control in (False, True):
            body = egress.filtered(original, control)
            cap = body.index(b"if (!addr.address().is_loopback())")
            self.assertEqual(body[cap:].count(b"m_send_fun("), 2)
            self.assertEqual(body[:cap].count(b"::ito::discovery::allow("), int(not control))

    def test_a_missing_duplicate_or_new_send_site_fails_configuration(self):
        original = egress.SOURCE.read_bytes()
        for change in (original.replace(b"m_send_fun(s,", b"other(s,"),
                       original + original, original + b"m_send_fun(another);"):
            with self.assertRaisesRegex(ValueError, "send sites"):
                egress.filtered(change, False)

    def test_a_second_listener_creation_site_fails_configuration(self):
        original = egress.LISTENER.read_bytes()
        for change in (original + original, original.replace(b"interface_to_endpoints", b"other")):
            with self.assertRaisesRegex(ValueError, "listener"):
                egress.udp_only(change)

    def test_the_control_source_cannot_replace_the_checked_sender(self):
        with tempfile.TemporaryDirectory() as directory:
            build = Path(directory)
            for name, body in egress.inputs().items():
                egress.emit(build / name, body)
            egress.verify(build)
            egress.emit(build / egress.GENERATED, (build / egress.CONTROL).read_bytes())
            with self.assertRaisesRegex(ValueError, "modified"):
                egress.verify(build)

    def test_a_stale_variant_cannot_supply_the_udp_only_result(self):
        with tempfile.TemporaryDirectory() as directory:
            binary = Path(directory) / "discovery_udp"
            inputs = binary.parent / "CMakeFiles/discovery_udp.dir/link.txt"
            inputs.parent.mkdir(parents=True)
            inputs.write_text("CMakeFiles/discovery_udp.dir/discovery.cpp.o "
                              "CMakeFiles/checked_exit.dir/ito_dht_tracker.cpp.o "
                              "CMakeFiles/udp_listener.dir/ito_session_impl.cpp.o")
            check.check_inputs(binary)
            inputs.write_text(inputs.read_text().replace("udp_listener", "original_listener"))
            with self.assertRaisesRegex(ValueError, "link input"):
                check.check_inputs(binary)
