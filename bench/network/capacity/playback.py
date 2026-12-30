"""One fresh profile per arm. The independent peer starts the host at the first request."""

import json
import os
from pathlib import Path
import platform
import sys
import tempfile
import time

import paced
import waits
import workload
from check import finish, measured, message, require, send
from download import ROOT, counters, endpoint


def trial(bench, address, piece_size, arm):
    with tempfile.TemporaryDirectory(prefix="ito-playback-") as directory, \
            measured(bench, Path(directory) / "client") as child, \
            endpoint(address) as tracker, endpoint(address) as seed:
        work = Path(directory) / "client"
        topic = paced.torrent(work / "sample.torrent", piece_size)
        send(child, f"{arm}\n{tracker.getsockname()[1]}\n".encode())
        peer = workload.announce(tracker, seed.getsockname()[1], topic)
        client, _ = seed.accept()
        before = {}

        def start():
            require(not before and message(child, time.monotonic() + 15) == b"armed 0",
                    "missing first request gate")
            before.update(counters(child.pid))
            send(child, b"next\n")
            require(message(child, time.monotonic() + 15) == b"started", "missing gate acknowledgement")
            return time.monotonic_ns()

        with client:
            wire = paced.supply(client, topic, peer, piece_size, start)
            send(child, f"{wire['payload_bytes']}\n".encode())
            reply = message(child, time.monotonic() + 45)
            after = counters(child.pid)
            parsed = waits.parse(reply, arm, wire["payload_bytes"])
            require(paced.LENGTH * 10**9 // paced.RATE <= wire["have_ns"] <= after["timestamp_ns"] - wire["start_ns"],
                    "impossible peer completion")
            require(arm != "control" or wire["repeat_requests"] == 0, "repeated control request")
            send(child, b"next\n")
            finish(child, time.monotonic() + 45)
        paced.verify(work)
        process = {key: after[key] - before[key] for key in after}
        require(min(process.values()) >= 0, "backwards process counters")
        require(parsed["completion_ns"] <= process.pop("timestamp_ns"), "clock disagreement")
        return dict(**process, **parsed, have_ns=wire["have_ns"], wire=wire)


def compare(bench):
    sys.path.append(str(ROOT / "tools/native"))
    from wan_isolation import ADDRESS, verify_target
    verify_target()
    os.environ["ITO_ISOLATED_WAN"] = "1"
    samples = []
    for size, group, arm in waits.matrix():
        identity = dict(diagnostic_only=True, group=group, piece_bytes=size, arm=arm)
        try:
            row = trial(bench, ADDRESS, size, arm)
            verify_target()
        except Exception:
            print(json.dumps(dict(identity, valid=False)), flush=True)
            raise
        print(json.dumps(dict(identity, valid=True, **row), separators=(",", ":")), flush=True)
        del row["wire"]
        samples.append(dict(identity, valid=True, **row))
    print(json.dumps(dict(diagnostic_only=True, platform=sys.platform, arch=platform.machine(),
                          paced_bytes_s=paced.RATE, summary=waits.summary(samples))), flush=True)
