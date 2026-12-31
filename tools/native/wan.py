"""Exercise the network contracts in a loopback-only Linux namespace."""

import json
import os
from pathlib import Path
import subprocess
import sys
from typing import Callable

import dht_check
import wan_lan
import wan_tls
from check import artifacts, capture, contract_artifacts, prepare, run
from sources import ROOT, require
from wan_calibration import NETEM, SEED, calibrate
from wan_evidence import LINK, MAX_OUTPUT, collect, environment, folder, locations, record
from wan_isolation import ADDRESS, FIXTURES, IPV6_ADDRESSES, NAMESPACE, docker_address, verify_gateway, verify_target


# This is the only contract whose tracker and peer both use TCP under netem.
SHAPED_TEST = "wan::isolated_wan_rechecks_partial_bytes_and_shares_only_after_a_new_grant"
IPV6_TEST = "wan::discovery::ipv6_only::a_managed_ipv6_only_download_needs_no_listener_or_tracker"
GATEWAY_TEST = "wan::managed::listening::mapping::managed_mapping_requires_the_observed_gateway"
SWITCHES = ("ITO_ISOLATED_LAN", "ITO_WAN_NETEM", "ITO_WAN_IPV6_ONLY", "ITO_WAN_GATEWAY")


# Only namespace setup needs privilege. Use positional arguments and drop
# privilege before loading any project code, including the calibration.
SETUP = NAMESPACE + rf"""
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


def contract_env() -> dict[str, str]:
    env = dict(os.environ, ITO_ISOLATED_WAN="1")
    for key in (*SWITCHES, "ITO_LT_SEED"):
        env.pop(key, None)
    return env


def ipv6_only(binary: Path, directory: Path) -> None:
    def verify() -> None:
        require(not capture("ip", "-4", "route", "show", "table", "all").strip(), "unexpected IPv4 route")
        for address in IPV6_ADDRESSES:
            verify_target(address)

    single(binary, directory, "ipv6", IPV6_TEST, "ITO_WAN_IPV6_ONLY", "managed_ipv6_only", verify)


def gateway(binary: Path, directory: Path) -> None:
    single(binary, directory, "gateway", GATEWAY_TEST, "ITO_WAN_GATEWAY", "managed_mapping", verify_gateway)


def single(binary: Path, directory: Path, mode: str, test: str, flag: str, marker: str,
           verify: Callable[[], None]) -> None:
    with record(directory / f"{mode}.json", stage="isolation", mode=mode) as evidence:
        verify()
        suite = [str(binary), "--exact", test]
        listed = capture(*suite, "--list").splitlines()
        require([row for row in listed if row.endswith(": test")] == [test + ": test"],
                f"wrong {mode} selection")
        evidence.update(stage="contract", listed_tests=1)
        env = contract_env()
        env[flag] = "1"
        result = subprocess.run([*suite, "--test-threads=1", "--nocapture", "--quiet"], cwd=ROOT / "tests",
                                env=env, timeout=180, umask=0o077, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        data = result.stdout
        require(len(data) <= MAX_OUTPUT, f"excessive {mode} output")
        require(result.returncode == 0, f"{mode} contract failed" + locations(data))
        reports = [LINK.fullmatch(row) for row in data.splitlines() if b"ITO_" in row]
        require(len(reports) == 1 and reports[0] and reports[0][1] == marker.encode("ascii"),
                f"missing or invalid {mode} evidence")
        evidence["stage"] = "postflight"
        verify()
        evidence.update(verified_tests=1, contracts={marker: "passed"})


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
        env = contract_env()
        if shaped:
            env["ITO_WAN_NETEM"] = "1"
        evidence.update(stage="contract", listed_tests=count)
        collect([*suite, "--test-threads=1", "--nocapture", "--quiet"], env, evidence)
        evidence["stage"] = "postflight"
        for address in targets:
            verify_target(address)


def check(release: bool, unshaped: bool) -> None:
    require(sys.platform == "linux", "isolated WAN requires Linux")
    for name in ("ITO_ISOLATED_WAN", *SWITCHES):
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
    require(len(sys.argv) == 6 and sys.argv[1] in ("plain", "netem", "ipv6", "gateway"),
            "run via ./tools/check.sh network wan")
    require(os.getuid() != 0, "run the fixture as the original unprivileged user")
    destination = Path(sys.argv[5]).resolve(strict=True)
    require(destination.parent.parent == ROOT / "target/ci/wan", "unexpected evidence path")
    if sys.argv[1] == "ipv6":
        ipv6_only(Path(sys.argv[2]), destination)
    elif sys.argv[1] == "gateway":
        gateway(Path(sys.argv[2]), destination)
    else:
        exercise(Path(sys.argv[2]), Path(sys.argv[3]), Path(sys.argv[4]),
                 sys.argv[1] == "netem", destination)
