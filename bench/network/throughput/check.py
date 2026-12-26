"""Compare encrypted loopback payload paths, excluding setup and cleanup.

Run only via the network throughput entry. Every measured transfer uses
a fresh filesystem, full v1 picker and exactly one already connected peer.
The no-pump control uses pipe barriers and contributes no timed samples.
"""

import argparse
from contextlib import nullcontext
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

if sys.platform == "win32":
    sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
    from bench.file_io.counters import observe


def candidate_usage(child):
    # The candidate serves both directions. Never charge the builder, source or sink.
    return observe(child) if sys.platform == "win32" else nullcontext({})


MIB = 1 << 20
LENGTH = 64 * MIB
ROUNDS = 3
RATE = 512 * MIB
SOURCE_LIMITS = {"uncapped": (0, 0), "upload-only": (RATE, 0), "bidirectional": (RATE, RATE)}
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


def verify_source(fields: list[str], quota: str):
    sent, reverse, upload, download = map(int, fields)
    require((sent, reverse) == (LENGTH, 0), "source counters differ")
    require((upload, download) == SOURCE_LIMITS[quota], "incorrect source limits")
    return dict(source_upload_limit_bytes_s=upload, source_download_limit_bytes_s=download,
                source_reverse_bytes=reverse)


def timings(phase: str, fields: list[str]) -> dict:
    # An initial block can precede a quota stall. Retain both diagnostics,
    # but never subtract either one from the elapsed time for goodput.
    received, elapsed, first, four = map(int, fields)
    require(received == LENGTH and 0 < first <= four <= elapsed, "incomplete transfer")
    return {phase + "_us": elapsed, phase + "_first_payload_us": first, phase + "_four_mib_us": four}


def sample(width: int, mode: str, root: Path, quota: str) -> dict:
    require(width in (MIB, 4 * MIB) and mode in ("managed", "bare", "unserviced")
            and quota in SOURCE_LIMITS, "unknown workload")
    native = Path(os.environ["ITO_LT_SEED"]).resolve(strict=True)
    managed = mode != "bare"
    hold = mode == "unserviced"
    command = [os.environ["ITO_LT_BENCH"]] if managed else [native, "bare"]
    record = {"mode": mode, "piece_bytes": width, "bytes": LENGTH, "source_quota": quota}
    with Peer(root / "source", native, "source", str(width), quota) as seed:
        port, magnet = seed.expect("source", 2)
        with (Peer(root / "candidate", *command, str(width), port, magnet) as peer,
              candidate_usage(peer.child) as usage):
            [listener] = peer.expect("ready", 1)
            require(listener != port, "invalid transfer listener")
            peer.send("hold" if hold else "go")
            if hold:
                seed.send("sent")
                [sent] = seed.expect("sent", 1)
                require(16384 <= int(sent) <= LENGTH, "invalid sender progress")
                peer.send("check")
                [verified] = peer.expect("held", 1)
                require(int(verified) == LENGTH // width, "owner stalled without a pump")
                require(managed_payload(root).stat().st_size == LENGTH, "payload incomplete without a pump")
                record.update(offered_bytes=int(sent), verified_without_pump=int(verified))
                peer.send("pump")

            report = peer.expect("received", 5 if managed else 4)
            download = timings("download", report[:4])
            seed.send("finish")
            record.update(verify_source(seed.expect("sent", 4), quota))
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
                    [served] = peer.expect("served", 1)
                    require(int(served) == LENGTH, "upload stalled without a pump")
                    record.update(served_without_pump=int(served))
                    peer.send("pump")
                upload = timings("seed", sink.expect("received", 4))
                sink.finish()

            peer.send("finish")
            counter, *calls = peer.expect("sent", 2 if managed else 1)
            require(int(counter) == LENGTH, "sender counters differ")
            peer.finish()
            if not hold:
                record.update(download)
                record.update(upload)
                if managed:
                    require(int(report[4]) and int(calls[0]), "missing pump count")
                    record.update(download_pumps=int(report[4]), seed_pumps=int(calls[0]))
        record.update(usage)
    compare(root, managed)
    return record


def summary(samples, phase):
    groups = {(row["piece_bytes"], row["source_quota"]) for row in samples
              if row["mode"] in ("bare", "managed")}
    require(len(groups) == 1, "inconsistent comparison")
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
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--source-quota", choices=SOURCE_LIMITS, default="uncapped")
    quota = parser.parse_args().source_quota
    print(json.dumps(dict(platform=sys.platform, arch=platform.machine(),
                          candidate_cap_mib_s=RATE // MIB, source_quota=quota,
                          connections_limit=16, connections_slack=0, receive_buffer_kib=512,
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
                        measurement = sample(width, mode, Path(directory), quota)
                    except Exception:
                        print(json.dumps(dict(failed=True, trial=trial, mode=mode,
                                              piece_bytes=width, source_quota=quota)), flush=True)
                        raise
                print(json.dumps(dict(measurement, trial=trial)), flush=True)
                if trial:
                    samples.append(measurement)
        for phase in ("download", "seed"):
            print(json.dumps(dict(summary(samples, phase), piece_bytes=width,
                                  source_quota=quota)), flush=True)


if __name__ == "__main__":
    try:
        run()
    except ProtocolError as error:
        sys.exit(f"FAIL: {error}")
    except (OSError, ValueError, KeyError, subprocess.SubprocessError):
        sys.exit("FAIL: throughput process or measurement failed")
