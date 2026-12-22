"""The plain namespace grants only two local IPv6 destinations and no forwarding."""

import ipaddress
from pathlib import Path
import socket
import struct
import subprocess
import unittest
from unittest.mock import patch

import wan
import wan_isolation as isolation


HEADER = "Iface Destination Gateway Flags\n"


def route(address: str) -> str:
    dest = int(ipaddress.IPv6Address(address))
    return f"{dest:032x} 80 0000 00 0000 0000 0003 0000 80200001 lo\n"


class DualStackTopology(unittest.TestCase):
    def test_only_local_host_routes_are_accepted(self):
        aliases = ("2001:4860:1::1", "2001:4860:1::2")
        self.assertEqual(isolation.IPV6_ADDRESSES, aliases)
        accepted = route("::1") + "".join(map(route, aliases))
        isolation.verify_routes(["lo"], HEADER, accepted)
        for invalid in (route("2001:4860:1::3"), accepted.replace(" 80 ", " 40 "),
                        accepted.replace("80200001", "00200001"),
                        accepted.replace("80200001", "80200003"),
                        accepted.replace(" 80 0000 00", " 80 0001 80"),
                        accepted.replace(" 00 0000 ", " 00 0001 ")):
            with self.subTest(entry=invalid), self.assertRaises(ValueError):
                isolation.verify_routes(["lo"], HEADER, invalid)

    def test_netlink_never_replaces_an_address_or_creates_a_prefix(self):
        for address in isolation.FIXTURES:
            packet = isolation._add_request(address, 7)
            self.assertEqual(struct.unpack_from("=IHHII", packet), (len(packet), 20, 0x605, 1, 0))
            family, prefix, flags, scope, index = struct.unpack_from("=BBBBI", packet, 16)
            self.assertEqual(index, 7)
            if address in isolation.IPV6_ADDRESSES:
                self.assertEqual((family, prefix, flags, scope), (socket.AF_INET6, 128, 2, 0))
                self.assertEqual(struct.unpack_from("=HH16sHHI", packet, 24),
                                 (20, 1, socket.inet_pton(family, address), 8, 8, 0x202))
            else:
                self.assertEqual((family, prefix, flags, scope), (socket.AF_INET, 32, 0, 254))
                self.assertEqual(struct.unpack_from("=HH4s", packet, 24), (8, 2, socket.inet_aton(address)))

    def test_an_existing_alias_must_be_checked_in_the_correct_address_family(self):
        alias = isolation.IPV6_ADDRESSES[0]
        with (patch.object(Path, "is_file", return_value=True),
              patch.object(isolation, "isolated") as isolate,
              patch.object(socket, "socket") as probe):
            with patch.object(isolation, "verify_target") as verify:
                isolation.docker_address(alias)
            probe.assert_called_once_with(socket.AF_INET6, socket.SOCK_DGRAM)
            isolate.assert_called_once()
            verify.assert_called_once_with(alias)
            for address in ("2001:4860:1::3", "::", "::1", "::ffff:11.0.0.1"):
                with self.assertRaises(ValueError):
                    isolation.docker_address(address)
                with self.assertRaises(ValueError):
                    isolation.verify_target(address)
            probe.assert_called_once()

    def test_setup_configures_lan_and_dual_stack_only_on_the_plain_link(self):
        # Execute the exact shell logic with an empty PATH and harmless stubs.
        shell = """
        readlink() { echo new; }
        ip() {
            case "$1 $2" in
                '-o link') echo '1: lo' ;;
                '-4 route') ;;
                *) echo "ip $*" ;;
            esac
        }
        tc() { :; }
        wc() { read -r line; echo 1; }
        grep() { return 1; }
        """
        setup = wan.SETUP.replace('exec setpriv', 'echo setpriv')
        for mode in ("plain", "netem"):
            result = subprocess.run(["/bin/sh", "-eu", "-c", shell + setup, "wan", "old", "123",
                                     "456", mode, "python", "wan.py", mode, "driver", "folder"],
                                    env={"PATH": ""}, text=True, capture_output=True, check=True)
            for address in isolation.FIXTURES:
                suffix = ("/128 dev lo nodad noprefixroute" if address in isolation.IPV6_ADDRESSES
                          else "/32 scope host dev lo")
                self.assertEqual(address + suffix in result.stdout, address == wan.ADDRESS or mode == "plain")
            self.assertIn("--reuid=123 --regid=456 --clear-groups --no-new-privs python wan.py", result.stdout)
