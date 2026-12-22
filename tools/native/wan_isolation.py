"""Prove a local-only Linux network before any simulated public IPv4 is used."""

import errno
import os
from pathlib import Path
import socket
import struct
import sys

from sources import require

ADDRESS = "11.0.0.1"
DHT_ADDRESS = "12.0.0.1"


def verify_routes(interfaces: list[str], ipv4: str, ipv6: str) -> None:
    require(interfaces == ["lo"], "the test requires a dedicated loopback-only namespace")
    routes = ipv4.splitlines()
    require(len(routes) == 1 and routes[0].split()[:3] == ["Iface", "Destination", "Gateway"],
            "unexpected IPv4 route")
    for entry in ipv6.splitlines():
        parts = entry.split()
        require(len(parts) == 10 and parts[-1] == "lo" and int(parts[4], 16) == 0,
                "unexpected IPv6 interface or gateway")
        # Linux installs a reject route to ::/0 even in an empty namespace.
        dest = (int(parts[0], 16), int(parts[1], 16))
        require(dest == (1, 128) or (dest == (0, 0) and int(parts[8], 16) & 0x200),
                "unexpected IPv6 route")


def isolated() -> None:
    require(sys.platform == "linux", "the WAN contracts require Linux network namespaces")
    table = Path("/proc/net")
    verify_routes([name for _, name in socket.if_nameindex()], (table / "route").read_text(),
                  (table / "ipv6_route").read_text() if (table / "ipv6_route").exists() else "")


def docker_address(address: str = ADDRESS) -> None:
    """Docker --network none --cap-add NET_ADMIN, no iproute2 tools required."""
    require(address in (ADDRESS, DHT_ADDRESS), "unrecognized fixture")
    require(Path("/.dockerenv").is_file(), "unshaped mode requires a disposable Docker container")
    isolated()
    # A second invocation may run after NET_ADMIN has been dropped.
    # Test a previously configured address before issuing any netlink writes.
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        try:
            probe.bind((address, 0))
        except OSError as error:
            if error.errno != errno.EADDRNOTAVAIL:
                raise
        else:
            verify_target(address)
            return
    # RTM_NEWADDR, EXCL|CREATE|ACK|REQUEST. Never replace a container's
    # loopback address and never create a broader prefix route.
    index = socket.if_nametoindex("lo")
    request = struct.pack("=BBBBI", socket.AF_INET, 32, 0, 254, index)
    local = struct.pack("=HH4s", 8, 2, socket.inet_aton(address))  # IFA_LOCAL
    header = struct.pack("=IHHII", 16 + len(request) + len(local), 20, 0x605, 1, 0)
    with socket.socket(socket.AF_NETLINK, socket.SOCK_RAW, socket.NETLINK_ROUTE) as control:
        control.settimeout(2)
        control.sendto(header + request + local, (0, 0))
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
    require(address in (ADDRESS, DHT_ADDRESS), "unrecognized fixture")
    isolated()
    # A successful bind alone is insufficient if ip_nonlocal_bind is enabled.
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        probe.settimeout(1)
        probe.bind((address, 0))
        probe.connect(probe.getsockname())
        for _ in range(3):
            probe.send(b"local")
            try:
                require(probe.recv(16) == b"local", "local route verification failed")
                return
            except socket.timeout:
                pass
    raise ValueError("missing local route for the simulated tracker")
