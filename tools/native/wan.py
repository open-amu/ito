"""Exercise the network contracts in a loopback-only Linux namespace."""

import json
import os
from pathlib import Path
import subprocess
import sys

import dht_check
import wan_lan
import wan_tls
from check import artifacts, capture, contract_artifacts, prepare, run
from sources import ROOT, require
from wan_calibration import NETEM, SEED, calibrate
from wan_evidence import LINK, MAX_OUTPUT, collect, environment, folder, locations, record
from wan_isolation import ADDRESS, DHT_ADDRESS, FIXTURES, IPV6_ADDRESSES, LAN_ADDRESSES, docker_address, verify_target


# This is the only contract whose tracker and peer both use TCP under netem.
SHAPED_TEST = "wan::isolated_wan_rechecks_partial_bytes_and_shares_only_after_a_new_grant"
IPV6_TEST = "wan::discovery::ipv6_only::a_managed_ipv6_only_download_needs_no_listener_or_tracker"


# Only namespace setup needs privilege. Use positional arguments and drop
# privilege before loading any project code, including the calibration.
SETUP = rf"""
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
fi
if [ "$4" != netem ]; then
    for addr in {" ".join(IPV6_ADDRESSES)}; do
        ip -6 addr add "$addr/128" dev lo nodad noprefixroute
    done
fi
unset ITO_NETEM_SEED
if [ "$4" = netem ]; then
    # Older iproute2 builds do not accept a seed. Never claim that an
    # unverified RNG sequence can be replayed on that toolchain.
    if ! tc qdisc add dev lo root netem {NETEM} seed {SEED} 2>/dev/null; then
        tc qdisc add dev lo root netem {NETEM}
    elif tc -d qdisc show dev lo | grep -qw 'seed {SEED}'; then
        export ITO_NETEM_SEED={SEED}
    fi
    tc qdisc show dev lo
fi
uid=$2
gid=$3
shift 4
exec setpriv --reuid="$uid" --regid="$gid" --clear-groups --no-new-privs "$@"
"""


def binaries(release: bool) -> tuple[Path, Path, Path]:
    """Build the isolated contracts and discovery fixtures even on a cold target."""
    host = prepare(release, "")
    flags = ["--offline", "--locked", "--target", host, "--no-default-features",
             "--features", "native", "--message-format=json-render-diagnostics"]
    if release:
        flags.append("--release")
    report = capture("cargo", "build", *flags, "-p", "ito-lt-sys", "--example", "abi", "--example", "discovery")
    messages = [json.loads(line) for line in report.splitlines()]
    _, build = artifacts(messages)
    discovery = dht_check.executable(messages, build)
    lan = wan_lan.executable(flags, build)
    report = capture("cargo", "test", *flags, "--no-run", "--manifest-path", "tests/Cargo.toml",
                     "--test", "libtorrent_peer")
    binary, _ = contract_artifacts([json.loads(line) for line in report.splitlines()],
                                   "libtorrent_peer")
    return binary, discovery, lan


def ipv6_only(binary: Path, directory: Path) -> None:
    def verify() -> None:
        require(not capture("ip", "-4", "route", "show", "table", "all").strip(), "unexpected IPv4 route")
        for address in IPV6_ADDRESSES:
            verify_target(address)

    with record(directory / "ipv6.json", stage="isolation", mode="ipv6") as evidence:
        verify()
        suite = [str(binary), "--exact", IPV6_TEST]
        listed = capture(*suite, "--list").splitlines()
        require([row for row in listed if row.endswith(": test")] == [IPV6_TEST + ": test"],
                "wrong IPv6-only selection")
        evidence.update(stage="contract", listed_tests=1)
        env = dict(os.environ, ITO_ISOLATED_WAN="1", ITO_WAN_IPV6_ONLY="1")
        for key in ("ITO_LT_SEED", "ITO_WAN_NETEM", "ITO_ISOLATED_LAN"):
            env.pop(key, None)
        result = subprocess.run([*suite, "--test-threads=1", "--nocapture", "--quiet"], cwd=ROOT / "tests",
                                env=env, timeout=180, umask=0o077, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        data = result.stdout
        require(len(data) <= MAX_OUTPUT, "excessive IPv6-only output")
        require(result.returncode == 0, "IPv6-only transfer failed" + locations(data))
        reports = [LINK.fullmatch(row) for row in data.splitlines() if b"ITO_" in row]
        require(len(reports) == 1 and reports[0] and reports[0][1] == b"managed_ipv6_only",
                "missing or invalid IPv6-only evidence")
        evidence["stage"] = "postflight"
        verify()
        evidence.update(verified_tests=1, contracts={"managed_ipv6_only": "passed"})


def exercise(binary: Path, discovery: Path, lan: Path, shaped: bool, directory: Path) -> None:
    mode = "netem" if shaped else "plain"
    with record(directory / f"{mode}.json", stage="isolation", mode=mode) as evidence:
        targets = (ADDRESS,) if shaped else (ADDRESS, *IPV6_ADDRESSES)
        for address in targets:
            verify_target(address)
        if shaped:
            evidence["stage"] = "calibration"
            fixed = os.environ.get("ITO_NETEM_SEED") == str(SEED)
            link = evidence["calibration"] = {"netem": NETEM, "seed": SEED if fixed else None}
            calibrate(link)
        else:
            evidence["stage"] = "lan"
            evidence["isolated_lan"] = wan_lan.exercise(lan)
            evidence["stage"] = "dht"
            dht_check.exercise(discovery)
            evidence["isolated_dht"] = "passed"
            evidence["isolated_pex"] = "passed"
            evidence["stage"] = "https"
            evidence["isolated_https"] = wan_tls.exercise(binary)
        evidence["stage"] = "discovery"
        # The other contracts require unshaped links. Exclude them from
        # the list as well as the run so a guard returning early cannot count.
        suite = [str(binary), "--exact", SHAPED_TEST] if shaped else [str(binary), "isolated_wan"]
        listing = capture(*suite, "--list")
        count = sum(line.endswith(": test") for line in listing.splitlines())
        require(count > 0, "no isolated tracker contracts in libtorrent_peer")
        # A separate plain run covers loss of the initial UDP connect packet.
        # Under netem only TCP runs, so random loss cannot invalidate a BEP 15 deadline.
        env = os.environ.copy()
        env.pop("ITO_LT_SEED", None)
        env.pop("ITO_WAN_NETEM", None)
        env.pop("ITO_ISOLATED_LAN", None)
        if shaped:
            env["ITO_WAN_NETEM"] = "1"
        env["ITO_ISOLATED_WAN"] = "1"
        evidence.update(stage="contract", listed_tests=count)
        collect([*suite, "--test-threads=1", "--nocapture", "--quiet"], env, evidence)
        evidence["stage"] = "postflight"
        for address in targets:
            verify_target(address)


def check(release: bool, unshaped: bool) -> None:
    require(sys.platform == "linux", "isolated WAN requires Linux")
    for name in ("ITO_ISOLATED_WAN", "ITO_ISOLATED_LAN", "ITO_WAN_NETEM", "ITO_WAN_IPV6_ONLY"):
        os.environ.pop(name, None)
    directory = folder(release)
    print("WAN evidence:", directory.relative_to(ROOT), flush=True)
    with record(directory / "run.json", stage="preflight", **environment(release, unshaped)) as run_info:
        if unshaped:
            for address in FIXTURES:
                docker_address(address)
        else:
            require(os.getuid() != 0, "start the shaped check as an unprivileged Linux user")
        run_info["stage"] = "build"
        binary, discovery, lan = binaries(release)
        for mode in run_info["expected_modes"]:
            print(f"Isolated WAN: {mode}", flush=True)
            run_info["stage"] = mode
            if unshaped:
                exercise(binary, discovery, lan, False, directory)
            else:
                try:
                    run("sudo", "-n", "--", "unshare", "--net", "--", "/bin/sh", "-eu", "-c", SETUP,
                        "wan", os.readlink("/proc/self/ns/net"), str(os.getuid()), str(os.getgid()),
                        mode, sys.executable, "-B", str(Path(__file__).resolve()), mode,
                        str(binary), str(discovery), str(lan), str(directory))
                except subprocess.CalledProcessError:
                    raise ValueError(f"isolated {mode} process failed") from None
            require((directory / f"{mode}.json").is_file(), "missing WAN evidence")


if __name__ == "__main__":
    require(len(sys.argv) == 6 and sys.argv[1] in ("plain", "netem", "ipv6"),
            "run via ./tools/check.sh network wan")
    require(os.getuid() != 0, "run the fixture as the original unprivileged user")
    destination = Path(sys.argv[5]).resolve(strict=True)
    require(destination.parent.parent == ROOT / "target/ci/wan", "unexpected evidence path")
    if sys.argv[1] == "ipv6":
        ipv6_only(Path(sys.argv[2]), destination)
    else:
        exercise(Path(sys.argv[2]), Path(sys.argv[3]), Path(sys.argv[4]),
                 sys.argv[1] == "netem", destination)
