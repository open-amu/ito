"""An isolated v6 result cannot come from a dual-stack fixture or an empty test run."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import call, patch

import wan


NAME = "wan::discovery::ipv6_only::a_managed_ipv6_only_download_needs_no_listener_or_tracker"
MARKER = b"ITO_LINK managed_ipv6_only=passed"


class IPv6OnlyTests(unittest.TestCase):
    def test_ipv6_is_an_additional_namespace_not_a_plain_or_shaped_sample(self):
        for release in (False, True):
            self.assertEqual(wan.environment(release, False)["expected_modes"],
                             ["plain", "netem", "ipv6", "gateway"])
            self.assertEqual(wan.environment(release, True)["expected_modes"], ["plain"])
        self.assertNotIn("isolated_wan", NAME)

    def test_v6_setup_never_adds_an_ipv4_address_and_rejects_residual_routes(self):
        shell = """
        readlink() { echo new; }
        ip() {
            case "$1 $2" in
                '-o link') echo '1: lo' ;;
                '-4 route') if [ "$LEFT" = yes ] && [ "$UP" = yes ]; then echo local; fi ;;
                'link set') UP=yes ;;
                *) echo "ip $*" ;;
            esac
        }
        wc() { read -r line; echo 1; }
        """
        setup = wan.SETUP.replace("exec setpriv", "echo setpriv")
        for leftover in ("no", "yes"):
            result = subprocess.run(
                ["/bin/sh", "-eu", "-c", shell + setup, "wan", "old", "123", "456",
                 "ipv6", "python", "wan.py", "ipv6", "binary", "dht", "lan", "folder"],
                env={"PATH": "", "LEFT": leftover, "UP": "no"}, text=True, capture_output=True)
            self.assertNotIn("ip -4 addr add", result.stdout)
            self.assertEqual(result.returncode == 0, leftover == "no")
            if leftover == "yes":
                self.assertNotIn("setpriv", result.stdout)
                continue
            for ip in wan.IPV6_ADDRESSES:
                self.assertIn(f"{ip}/128 dev lo nodad noprefixroute", result.stdout)
            self.assertIn("--reuid=123 --regid=456 --clear-groups --no-new-privs", result.stdout)

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = Path(directory.name)
        self.report = self.directory / "ipv6.json"

    def test_every_required_phase_is_checked_and_the_delivery_is_bounded(self):
        with (patch.dict(os.environ, clear=True, ITO_WAN_NETEM="1", ITO_LT_SEED="unused", ITO_ISOLATED_LAN="1",
                         ITO_WAN_GATEWAY="1"),
              patch.object(wan, "capture", side_effect=["", f"{NAME}: test\n", ""]) as capture,
              patch.object(wan, "verify_target") as verify,
              patch.object(wan.subprocess, "run",
                           return_value=subprocess.CompletedProcess([], 0, b"test " + NAME.encode()
                                                                    + b" ... " + MARKER + b"\nok\n")) as run):
            wan.ipv6_only(Path("peer"), self.directory)
        routes = call("ip", "-4", "route", "show", "table", "all")
        self.assertEqual(capture.call_args_list, [routes, call("peer", "--exact", NAME, "--list"), routes])
        self.assertEqual(verify.call_args_list, [call(address) for address in wan.IPV6_ADDRESSES] * 2)
        self.assertEqual(run.call_args.args[0],
                         ["peer", "--exact", NAME, "--test-threads=1", "--nocapture", "--quiet"])
        env = run.call_args.kwargs["env"]
        self.assertEqual(env["ITO_ISOLATED_WAN"], "1")
        self.assertEqual(env["ITO_WAN_IPV6_ONLY"], "1")
        for key in ("ITO_LT_SEED", "ITO_WAN_NETEM", "ITO_ISOLATED_LAN", "ITO_WAN_GATEWAY"):
            self.assertNotIn(key, env)
        result = json.loads(self.report.read_text())
        self.assertEqual(result["status"], "passed")
        self.assertEqual(result["verified_tests"], 1)
        self.assertEqual(result["contracts"], {"managed_ipv6_only": "passed"})

    def test_wrong_namespace_or_empty_selection_stops_before_running_a_binary(self):
        for calls in (["local route"], ["", "0 tests"], ["", "wan::other: test"]):
            with (self.subTest(calls=calls), patch.object(wan, "capture", side_effect=calls),
                  patch.object(wan, "verify_target"), patch.object(wan.subprocess, "run") as run,
                  self.assertRaises(ValueError)):
                wan.ipv6_only(Path("peer"), self.directory)
            run.assert_not_called()

    def test_a_skip_duplicate_failure_or_lost_isolation_cannot_publish_a_pass(self):
        for data, code, routes in ((b"", 0, ""), (MARKER, 1, ""), (MARKER, 0, "v4"),
                                   (MARKER + b"\n" + MARKER, 0, ""), (MARKER + b"?", 0, ""),
                                   (MARKER + b"\nITO_WIRE request=1", 0, "")):
            with (self.subTest(code=code, routes=routes),
                  patch.object(wan, "capture", side_effect=["", f"{NAME}: test\n", routes]),
                  patch.object(wan, "verify_target"),
                  patch.object(wan.subprocess, "run",
                               return_value=subprocess.CompletedProcess([], code, data)),
                  self.assertRaises(ValueError)):
                wan.ipv6_only(Path("peer"), self.directory)
            result = json.loads(self.report.read_text())
            self.assertEqual(result["status"], "failed")
            self.assertNotIn("verified_tests", result)
