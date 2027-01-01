"""The only simulated default is an independently verified local NAT-PMP target."""

import json
import os
from pathlib import Path
import runpy
import socket
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import wan
import wan_isolation


NAME = "wan::managed::listening::mapping::managed_mapping_requires_the_observed_gateway"
MARKER = b"ITO_LINK managed_mapping=passed"
GATEWAY = "10.253.0.197"
HOP = format(int.from_bytes(bytes([10, 253, 0, 197]), sys.byteorder), "08X")
HEADER = "Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT\n"
ROW = f"lo 00000000 {HOP} 0003 0 0 0 00000000 0 0 0\n"
ADDRESSES = [{"local": addr, "prefixlen": bits} for addr, bits in
             [("127.0.0.1", 8), ("10.253.0.5", 24), ("11.0.0.1", 32), ("12.0.0.1", 32)]]
LOCAL = [{"type": "local", "dev": "lo", "dst": addr}
         for addr in ("10.253.0.5", "11.0.0.1", "12.0.0.1", GATEWAY)]


class GatewayTests(unittest.TestCase):
    def test_the_guest_bundle_needs_no_native_build_tools(self):
        # The WAN benchmark ships wan_isolation.py without native/check.py.
        # The capacity benchmark has a different check.py in its import cache.
        with patch.dict(sys.modules, {"check": None}):
            runpy.run_path(wan_isolation.__file__)

    def test_setup_is_local_and_fails_before_altering_an_existing_namespace(self):
        shell = """
        readlink() { echo "$CURRENT"; }
        ip() {
            case "$*" in
                '-o link show') echo '1: lo' ;;
                '-4 route show table all') echo "$OLD" ;;
                *) echo "ip $*" ;;
            esac
        }
        wc() { read -r line; echo 1; }
        """
        setup = wan.SETUP.replace("exec setpriv", "echo setpriv")
        for current, old in [("same", ""), ("new", "default"), ("new", "")]:
            result = subprocess.run(
                ["/bin/sh", "-eu", "-c", shell + setup, "wan", "same", "123", "456",
                 "gateway", "python", "wan.py", "gateway", "binary", "dht", "lan", "folder"],
                env={"PATH": "", "CURRENT": current, "OLD": old}, text=True, capture_output=True)
            if old or current == "same":
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(result.stdout, "")
                continue
            self.assertEqual(result.returncode, 0)
            self.assertIn("ip -4 addr add 10.253.0.5/24 dev lo noprefixroute", result.stdout)
            for address in ("11.0.0.1", "12.0.0.1"):
                self.assertIn(address + "/32 scope host dev lo", result.stdout)
            self.assertNotIn("ip -6", result.stdout)
            self.assertIn("ip -4 route add default via 10.253.0.197 dev lo onlink\n"
                          "ip -4 route add local 10.253.0.197/32 dev lo table local", result.stdout)
            self.assertIn("--reuid=123 --regid=456 --clear-groups --no-new-privs", result.stdout)

    def test_no_other_interface_next_hop_prefix_or_nonlocal_router_is_accepted(self):
        check = wan_isolation.gateway_routes
        check(["lo"], HEADER + ROW, "", ADDRESSES, LOCAL)
        # The presence of the test gateway remains fatal for ordinary WAN.
        with self.assertRaises(ValueError):
            wan_isolation.verify_routes(["lo"], HEADER + ROW, "")
        for bad in ("", ROW * 2, ROW.replace(HOP, "00000000"), ROW.replace("0003", "0203"),
                    ROW.replace("0003", "0001"), ROW.replace("lo", "eth0"), ROW.replace("0000", "FFFF", 1)):
            with self.subTest(row=bad), self.assertRaises(ValueError):
                check(["lo"], HEADER + bad, "", ADDRESSES, LOCAL)
        for interfaces, addrs, routes in [
                (["lo", "eth0"], ADDRESSES, LOCAL), (["lo"], ADDRESSES[2:], LOCAL),
                (["lo"], [*ADDRESSES, {"local": GATEWAY, "prefixlen": 32}], LOCAL),
                (["lo"], ADDRESSES, LOCAL[:-1]),
                (["lo"], ADDRESSES, [*LOCAL[:-1], {**LOCAL[-1], "type": "unicast"}])]:
            with self.assertRaises(ValueError):
                check(interfaces, HEADER + ROW, "", addrs, routes)

    def test_os_observations_require_an_independent_local_route(self):
        for routes in (LOCAL, LOCAL[:-1]):
            replies = [json.dumps([{"addr_info": ADDRESSES}]), json.dumps(routes)]
            with (patch.object(subprocess, "check_output", side_effect=replies),
                  patch.object(socket, "if_nameindex", return_value=[(1, "lo")]),
                  patch.object(Path, "exists", return_value=True),
                  patch.object(Path, "read_text", side_effect=[HEADER + ROW, ""])):
                if routes == LOCAL:
                    wan.verify_gateway()
                else:
                    with self.assertRaises(ValueError):
                        wan.verify_gateway()

    def test_evidence_needs_one_exact_selection_both_checks_and_the_expected_marker(self):
        self.assertNotIn("isolated_wan", NAME)
        self.assertEqual(wan.locations(b"panicked at wan/managed/listening/mapping.rs:82:4:"), " at mapping.rs:82")
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            for data, fail in [(b"", False), (MARKER, True), (MARKER + b"\n" + MARKER, False),
                               (b"ITO_LINK managed_ipv6_only=passed", False), (MARKER, False)]:
                with (patch.dict(os.environ, clear=True, ITO_WAN_NETEM="1", ITO_WAN_IPV6_ONLY="1"),
                      patch.object(wan, "verify_gateway", side_effect=[None, ValueError if fail else None]),
                      patch.object(wan, "capture", return_value=f"{NAME}: test\n") as capture,
                      patch.object(wan.subprocess, "run",
                                   return_value=subprocess.CompletedProcess([], 0, data)) as run):
                    if data != MARKER or fail:
                        with self.assertRaises(ValueError):
                            wan.gateway(Path("peer"), directory)
                    else:
                        wan.gateway(Path("peer"), directory)
                capture.assert_called_once_with("peer", "--exact", NAME, "--list")
                self.assertEqual(run.call_args.args[0], ["peer", "--exact", NAME, "--test-threads=1",
                                                        "--nocapture", "--quiet"])
                env = run.call_args.kwargs["env"]
                self.assertEqual(env["ITO_WAN_GATEWAY"], "1")
                self.assertEqual(env["ITO_ISOLATED_WAN"], "1")
                self.assertNotIn("ITO_WAN_NETEM", env)
                self.assertNotIn("ITO_WAN_IPV6_ONLY", env)
                report = json.loads((directory / "gateway.json").read_text())
                if data == MARKER and not fail:
                    self.assertEqual(report["contracts"], {"managed_mapping": "passed"})
                else:
                    self.assertEqual(report["status"], "failed")
                    self.assertNotIn("contracts", report)
