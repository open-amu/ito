"""Compare encrypted loopback payload paths, excluding setup and cleanup.

Run only via tools/check.sh network throughput. Every measured transfer uses
a fresh filesystem, full v1 picker and exactly one already connected peer.
The no-pump control uses pipe barriers and contributes no timed samples.
"""

import hashlib
import json
import os
import platform
import statistics
import subprocess
import sys
import tempfile
from pathlib import Path

from peer import Peer, ProtocolError, require

MIB = 1 << 20
LENGTH = 64 * MIB
ROUNDS = 3
# Both piece lengths use precisely the same payload.
FIXTURE = "c5e19be61c942bcfb84436bbf6875e89a99033d2f82cd8bc9db23a441355ded8"


def managed_payload(root: Path) -> Path:
    files = list((root / "candidate").glob("*/payload-*"))
    require(len(files) == 1, "expected one managed payload")
    return files[0]


def compare(root: Path, managed: bool):
    payload = managed_payload(root) if managed else root / "candidate/sample.bin"
    source = root / "source/sample.bin"
    require(source.stat().st_size == LENGTH, "incorrect fixture size")
    digest = hashlib.sha256()
    with source.open("rb") as data:
        for chunk in iter(lambda: data.read(MIB), b""):
            digest.update(chunk)
    require(digest.hexdigest() == FIXTURE, "fixture bytes changed")
    for path in (payload, root / "sink/sample.bin"):
        with path.open("rb") as actual, source.open("rb") as expected:
            for _ in range(LENGTH // MIB):
                require(actual.read(MIB) == expected.read(MIB), "content mismatch")
            require(not actual.read(1), "unexpected extra bytes")


def sample(width: int, mode: str, root: Path) -> dict:
    require(width in (MIB, 4 * MIB) and mode in ("managed", "bare", "unserviced"),
            "unknown workload")
    native = Path(os.environ["ITO_LT_SEED"]).resolve(strict=True)
    managed = mode != "bare"
    hold = mode == "unserviced"
    command = [os.environ["ITO_LT_BENCH"]] if managed else [native, "bare"]
    record = {"mode": mode, "piece_bytes": width, "bytes": LENGTH}
    with Peer(root / "source", native, "source", str(width)) as seed:
        port, magnet = seed.expect("source", 2)
        with Peer(root / "candidate", *command, str(width), port, magnet) as peer:
            [listener] = peer.expect("ready", 1)
            require(listener != port, "invalid transfer listener")
            peer.send("hold" if hold else "go")
            if hold:
                seed.send("sent")
                [sent] = seed.expect("sent", 1)
                require(16384 <= int(sent) <= LENGTH, "invalid sender progress")
                peer.send("check")
                [verified] = peer.expect("held", 1)
                require(int(verified) == 0, "owner progressed without a pump")
                require(managed_payload(root).stat().st_size == 0, "write without a pump")
                record.update(offered_bytes=int(sent), verified_without_pump=int(verified))
                peer.send("pump")

            received, elapsed, first, *turns = peer.expect("received", 4 if managed else 3)
            require(int(received) == LENGTH and 0 < int(first) <= int(elapsed),
                    "incomplete download")
            seed.send("finish")
            require(seed.expect("sent", 1) == [received], "source counters differ")
            seed.finish()
            if managed:
                peer.send("seed")
                peer.expect("sharing")
            with Peer(root / "sink", native, "sink", str(width), listener, magnet) as sink:
                sink.expect("ready", 1)
                if managed:
                    peer.send("serve")
                sink.send("go")
                if hold:
                    [pending] = peer.expect("queued", 1)
                    require(0 < int(pending) <= 32, "no pending upload")
                    record.update(queued_without_pump=int(pending))
                    peer.send("pump")
                uploaded, duration, delay = sink.expect("received", 3)
                require(int(uploaded) == LENGTH and 0 < int(delay) <= int(duration),
                        "incomplete upload")
                sink.finish()

            peer.send("finish")
            counter, *calls = peer.expect("sent", 2 if managed else 1)
            require(counter == uploaded, "sender counters differ")
            peer.finish()
            if not hold:
                record.update(download_us=int(elapsed), seed_us=int(duration),
                              download_first_payload_us=int(first), seed_first_payload_us=int(delay))
                if managed:
                    require(int(turns[0]) and int(calls[0]), "missing pump count")
                    record.update(download_pumps=int(turns[0]), seed_pumps=int(calls[0]))
    compare(root, managed)
    return record


def summary(samples, phase):
    report = {"phase": phase}
    for mode in ("bare", "managed"):
        rates = [row["bytes"] * 1e6 / MIB / row[phase + "_us"]
                 for row in samples if row["mode"] == mode]
        require(len(rates) == ROUNDS, "missing sample")
        median = statistics.median(rates)
        report[mode] = {"median_mib_s": median,
                        "mad_mib_s": statistics.median(abs(x - median) for x in rates)}
    report["ratio"] = report["managed"]["median_mib_s"] / report["bare"]["median_mib_s"]
    return report


def run():
    print(json.dumps(dict(platform=sys.platform, arch=platform.machine(), cap_mib_s=512,
                          sha256=FIXTURE, protocol="v1/TCP/pe_forced")), flush=True)
    for width in (MIB, 4 * MIB):
        samples = []
        for trial in range(ROUNDS + 1):
            modes = ["unserviced"] if not trial else ["bare", "managed"]
            if trial % 2 == 0:
                modes.reverse()
            for mode in modes:
                with tempfile.TemporaryDirectory(prefix="ito-throughput-") as directory:
                    try:
                        measurement = sample(width, mode, Path(directory))
                    except Exception:
                        print(json.dumps(dict(failed=True, trial=trial, mode=mode,
                                              piece_bytes=width)), flush=True)
                        raise
                print(json.dumps(dict(measurement, trial=trial)), flush=True)
                if trial:
                    samples.append(measurement)
        for phase in ("download", "seed"):
            print(json.dumps(dict(summary(samples, phase), piece_bytes=width)), flush=True)


if __name__ == "__main__":
    try:
        run()
    except ProtocolError as error:
        sys.exit(f"FAIL: {error}")
    except (OSError, ValueError, KeyError, subprocess.SubprocessError):
        sys.exit("FAIL: throughput process or measurement failed")
