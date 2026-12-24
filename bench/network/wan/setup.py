"""Install netem only inside a new, loopback-only Docker namespace."""

import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[3]
sys.path[:0] = [str(ROOT), str(ROOT / "tools/native")]

from bench.network.wan.scenario import parse, require
from wan_calibration import SEED
from wan_isolation import docker_address, isolated

REVERSE_PROBE = 22127


def tc(*args, check=True):
    return subprocess.run(["tc", *args], check=check, timeout=5,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)


def band(place, handle, link, rate):
    options = ["qdisc", "add", "dev", "lo", *place, "handle", handle, "netem"]
    if link.delay_ms:
        options.extend(["delay", f"{link.delay_ms}ms", f"{link.jitter_ms}ms"])
    if link.loss_ppm:
        options.extend(["loss", f"{link.loss_ppm / 10000}%"])
    options.extend(["rate", f"{rate}mbit"])
    if tc(*options, "seed", str(SEED), check=False).returncode:
        tc(*options)


def reverse(protocol, port):
    tc("filter", "add", "dev", "lo", "parent", "1:", "protocol", "ip",
       "flower", "ip_proto", protocol, "dst_port", str(port), "classid", "1:2")


def shape(link):
    if not link.forward_mbit:
        return 0
    asymmetric = link.reverse_mbit != link.forward_mbit
    if asymmetric:
        tc("qdisc", "add", "dev", "lo", "root", "handle", "1:", "prio",
           "bands", "2", "priomap", *(["0"] * 16))
        band(["parent", "1:1"], "10:", link, link.forward_mbit)
        band(["parent", "1:2"], "20:", link, link.reverse_mbit)
        reverse("udp", REVERSE_PROBE)
    else:
        band(["root"], "10:", link, link.forward_mbit)
    rows = tc("-d", "qdisc", "show", "dev", "lo").stdout.splitlines()
    netem = [line for line in rows if line.startswith("qdisc netem ")]
    require(len(netem) == 1 + int(asymmetric))
    return SEED if all(f"seed {SEED}" in line for line in netem) else 0


def configure_ports(line, request):
    tag, *ports = line.split()
    require(tag == b"ports" and len(ports) == request.peers and len(set(ports)) == request.peers)
    require(all(port.isdigit() and 0 < int(port) <= 65535 for port in ports))
    if request.scenario == "asymmetric":
        # Only client sends toward the seeders use the restricted return band.
        for port in ports:
            reverse("tcp", int(port))


def run(request):
    require(Path("/.dockerenv").is_file() and os.getuid() == 0)
    isolated()
    docker_address()
    seed = shape(request.link)
    isolated()
    work = Path("/bench")
    require(work.is_mount() and not any(work.iterdir()))
    os.chown(work, 65534, 65534)
    command = [
        "setpriv", "--reuid=65534", "--regid=65534", "--clear-groups", "--no-new-privs",
        sys.executable, "-I", "-B", str(ROOT / "bench/network/wan/guest.py"),
        str(seed), *request.arguments(),
    ]
    env = {"PATH": "/usr/sbin:/usr/bin:/sbin:/bin", "TMPDIR": str(work)}
    # The restricted guest may only report distinct, numeric loopback source
    # ports. It cannot change the profile, interface, address or command.
    with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          cwd=work, env=env) as child:
        try:
            if request.mode != "restart":
                configure_ports(child.stdout.readline(64), request)
                child.stdin.write(b"go\n")
                child.stdin.flush()
            report = child.stdout.read((4 << 20) + 1)
            require(0 < len(report) <= 4 << 20 and child.wait(timeout=10) == 0)
            isolated()
            sys.stdout.buffer.write(report)
        finally:
            if child.poll() is None:
                child.kill()


if __name__ == "__main__":
    run(parse(sys.argv[1:]))
