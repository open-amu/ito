"""Prove a loopback-only Linux namespace before using simulated public addresses."""

import errno
import ipaddress
import json
import os
from pathlib import Path
import socket
import struct
import subprocess
import sys
import time

from sources import require

ADDRESS = "11.0.0.1"
DHT_ADDRESS = "12.0.0.1"
MAPPING_LOCAL = "10.253.0.5"
MAPPING_GATEWAY = "10.253.0.197"
LAN_ADDRESSES = ("192.168.253.1", "192.168.253.2")
IPV6_ADDRESSES = ("2001:4860:1::1", "2001:4860:1::2")
LOCAL_V6 = {int(ipaddress.IPv6Address(addr)) for addr in ("::1", *IPV6_ADDRESSES)}
FIXTURES = (ADDRESS, DHT_ADDRESS, *LAN_ADDRESSES, *IPV6_ADDRESSES)


# Only configure a newly unshared empty network, before dropping privileges.
NAMESPACE = rf"""
namespace=$(readlink /proc/self/ns/net)
[ "$namespace" != "$1" ]
[ "$(ip -o link show | wc -l)" -eq 1 ]
routes=$(ip -4 route show table all)
[ -z "$routes" ]
ip link set lo up
if [ "$4" = ipv6 ]; then
    # A newly activated lo may acquire a local IPv4 route automatically.
    ip -4 addr flush dev lo
    routes=$(ip -4 route show table all)
    [ -z "$routes" ]
else
    ip -4 addr add {ADDRESS}/32 scope host dev lo
fi
if [ "$4" = plain ]; then
    for addr in {DHT_ADDRESS} {" ".join(LAN_ADDRESSES)}; do
        ip -4 addr add "$addr/32" scope host dev lo
    done
elif [ "$4" = gateway ]; then
    # The router must be reachable locally without becoming a candidate
    # source address in the system interface survey.
    ip -4 addr add {DHT_ADDRESS}/32 scope host dev lo
    ip -4 addr add {MAPPING_LOCAL}/24 dev lo noprefixroute
    ip -4 route add default via {MAPPING_GATEWAY} dev lo onlink
    ip -4 route add local {MAPPING_GATEWAY}/32 dev lo table local
fi
if [ "$4" = plain ] || [ "$4" = ipv6 ]; then
    for addr in {" ".join(IPV6_ADDRESSES)}; do
        ip -6 addr add "$addr/128" dev lo nodad noprefixroute
    done
fi
"""


def verify_routes(interfaces: list[str], ipv4: str, ipv6: str) -> None:
    require(interfaces == ["lo"], "the test requires a dedicated loopback-only namespace")
    routes = ipv4.splitlines()
    require(len(routes) == 1 and routes[0].split()[:3] == ["Iface", "Destination", "Gateway"],
            "unexpected IPv4 route")
    for entry in ipv6.splitlines():
        parts = entry.split()
        require(len(parts) == 10 and parts[-1] == "lo"
                and all(int(field, 16) == 0 for field in parts[2:5]),
                "unexpected IPv6 interface or gateway")
        # Linux installs a reject route to ::/0 even in an empty namespace.
        dest = (int(parts[0], 16), int(parts[1], 16))
        flags = int(parts[8], 16)
        rejected = dest == (0, 0) and flags & 0x200
        local = dest[0] in LOCAL_V6 and dest[1] == 128 and flags & 0x80000001 == 0x80000001
        require(not flags & 0x2 and (rejected or local), "unexpected IPv6 route")


def isolated() -> None:
    require(sys.platform == "linux", "the WAN contracts require Linux network namespaces")
    table = Path("/proc/net")
    verify_routes([name for _, name in socket.if_nameindex()], (table / "route").read_text(),
                  (table / "ipv6_route").read_text() if (table / "ipv6_route").exists() else "")


def gateway_routes(interfaces: list[str], ipv4: str, ipv6: str, addresses: list[dict], local: list[dict]) -> None:
    """Only this fresh namespace has a default, with a local-only next hop."""
    routes = ipv4.splitlines()
    require(len(routes) == 2, "expected exactly one route")
    verify_routes(interfaces, routes[0], ipv6)
    row = routes[1].split()
    require(len(row) == 11 and row[0] == "lo" and row[1] == row[7] == "00000000"
            and int(row[3], 16) & 0x203 == 3
            and int(row[2], 16) == int.from_bytes(socket.inet_aton(MAPPING_GATEWAY), sys.byteorder),
            "unexpected default route")
    assigned = {(a["local"], a["prefixlen"]) for a in addresses}
    required = {(MAPPING_LOCAL, 24), (ADDRESS, 32), (DHT_ADDRESS, 32)}
    require(len(assigned) == len(addresses) and assigned - {("127.0.0.1", 8)} == required,
            "unexpected gateway fixture addresses")
    destinations = {r["dst"] for r in local if r.get("dev") == "lo" and r.get("type") == "local"}
    require({MAPPING_LOCAL, ADDRESS, DHT_ADDRESS, MAPPING_GATEWAY} <= destinations,
            "missing local-only host route")


def verify_gateway() -> None:
    table = Path("/proc/net")
    addresses = json.loads(subprocess.check_output(["ip", "-j", "-4", "addr", "show", "dev", "lo"]))
    local = json.loads(subprocess.check_output(["ip", "-j", "-4", "route", "show", "table", "local"]))
    require(len(addresses) == 1, "missing loopback assignments")
    gateway_routes([name for _, name in socket.if_nameindex()], (table / "route").read_text(),
                   (table / "ipv6_route").read_text() if (table / "ipv6_route").exists() else "",
                   addresses[0]["addr_info"], local)


def _family(address: str) -> int:
    require(address in FIXTURES, "unrecognized fixture")
    return socket.AF_INET6 if address in IPV6_ADDRESSES else socket.AF_INET


def _add_request(address: str, index: int) -> bytes:
    """RTM_NEWADDR with EXCL|CREATE|ACK|REQUEST, never replace an address."""
    family = _family(address)
    if family == socket.AF_INET6:
        # IFA_ADDRESS, IFA_FLAGS: NODAD | NOPREFIXROUTE on a single local /128.
        request = struct.pack("=BBBBI", family, 128, 2, 0, index)
        local = struct.pack("=HH16s", 20, 1, socket.inet_pton(family, address))
        local += struct.pack("=HHI", 8, 8, 0x202)
    else:
        request = struct.pack("=BBBBI", family, 32, 0, 254, index)
        local = struct.pack("=HH4s", 8, 2, socket.inet_aton(address))  # IFA_LOCAL
    return struct.pack("=IHHII", 16 + len(request) + len(local), 20, 0x605, 1, 0) + request + local


def docker_address(address: str = ADDRESS) -> None:
    """Docker --network none --cap-add NET_ADMIN, no iproute2 tools required."""
    family = _family(address)
    require(Path("/.dockerenv").is_file(), "unshaped mode requires a disposable Docker container")
    isolated()
    # A second invocation may run after NET_ADMIN has been dropped.
    # Test a previously configured address before issuing any netlink writes.
    with socket.socket(family, socket.SOCK_DGRAM) as probe:
        try:
            probe.bind((address, 0))
        except OSError as error:
            if error.errno != errno.EADDRNOTAVAIL:
                raise
        else:
            verify_target(address)
            return
    request = _add_request(address, socket.if_nametoindex("lo"))
    with socket.socket(socket.AF_NETLINK, socket.SOCK_RAW, socket.NETLINK_ROUTE) as control:
        control.settimeout(2)
        control.sendto(request, (0, 0))
        data, sender = control.recvfrom(4096)
        require(len(data) >= 20 and sender[0] == 0, "missing kernel acknowledgement")
        kind, seq, error = struct.unpack_from("=H2xI4xi", data, 4)
        require(kind == 2 and seq == 1, "unexpected RTM_NEWADDR reply")
        # Debug and release may share a disposable container. In either
        # case, demand the same local-only routes and an actual round trip.
        if error and error != -errno.EEXIST:
            raise OSError(-error, os.strerror(-error))
    verify_target(address)


def verify_target(address: str = ADDRESS) -> None:
    family = _family(address)
    isolated()
    # A successful bind alone is insufficient if ip_nonlocal_bind is enabled.
    with socket.socket(family, socket.SOCK_DGRAM) as probe:
        probe.settimeout(1)
        probe.bind((address, 0))
        # IFA_F_NODAD still allows RTM_NEWADDR to complete just before
        # the local IPv6 route is usable. Never send until it is verified.
        for attempt in range(20):
            try:
                probe.connect(probe.getsockname())
                break
            except OSError as error:
                if family != socket.AF_INET6 or error.errno != errno.ENETUNREACH or attempt == 19:
                    raise
                time.sleep(0.05)
                isolated()
        for _ in range(3):
            probe.send(b"local")
            try:
                require(probe.recv(16) == b"local", "local route verification failed")
                return
            except socket.timeout:
                pass
    raise ValueError("missing local route for the simulated tracker")
