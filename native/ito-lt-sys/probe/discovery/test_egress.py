"""Fail closed when a replacement no longer covers the pinned call sites."""
import io
import json
import shlex
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

import check
import egress


class EgressTests(unittest.TestCase):
    def test_discovery_variants_require_the_socket_headers_of_the_current_build(self):
        with tempfile.TemporaryDirectory(prefix="discovery build ") as directory:
            build = Path(directory).resolve()
            for name, body in egress.inputs().items():
                egress.emit(build / name, body)
            boost = (check.CACHE / check.load()["boost"]["directory"]).resolve()
            overlay = build / "ito_asio_headers"
            flags = ["c++", "-DTORRENT_NO_DEPRECATE", "-DTORRENT_DISABLE_MUTABLE_TORRENTS",
                     "-DTORRENT_USE_I2P=0", "-fexceptions", "-isystem", str(overlay),
                     "-isystem", str(boost)]
            commands = []

            def record(target, source, options):
                output = f"CMakeFiles/{target}.dir/{source.name}.o"
                command = shlex.join([*flags, *options, "-o", output, "-c", str(source)])
                commands.append({"file": str(source), "command": command})

            for target, source in (("original_exit", build / egress.CONTROL),
                                   ("checked_exit", build / egress.GENERATED),
                                   ("original_listener", egress.LISTENER),
                                   ("udp_listener", build / egress.UDP_ONLY)):
                record(target, source, [])
            warnings = ["-Wall", "-Wextra", "-Wpedantic", "-Werror"]
            for name, (defines, _, _) in check.VARIANTS.items():
                record(name, check.HERE / "discovery.cpp", [*warnings, *defines])
            database = build / "compile_commands.json"
            database.write_text(json.dumps(commands), encoding="utf-8")
            # Keep the synthetic audit out of the real build's evidence.
            with redirect_stdout(io.StringIO()):
                check.audit(build, "")
            commands[-1]["command"] = commands[-1]["command"].replace(str(overlay), str(build / "stale"))
            database.write_text(json.dumps(commands), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "Boost socket headers"):
                check.audit(build, "")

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
