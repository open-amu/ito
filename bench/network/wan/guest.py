"""The guest drops all capabilities before creating test data or running probes."""

from contextlib import redirect_stdout
import io
import json
import os
from pathlib import Path
import platform
import re
import shutil
import socket
import sys

ROOT = Path(__file__).resolve().parents[3]
sys.path[:0] = [str(ROOT), str(ROOT / "tools/native")]

from bench.network.throughput.window import measure
from bench.network.wan.linux import Window
from bench.network.wan.scenario import MIB, parse, require
from bench.network.wan.setup import REVERSE_PROBE
from bench.network.wan.validation import derive, link
from bench.network.wan.bundle import PROGRAMS, verify
from bench.network.wan.playback import sample as playback_sample
from wan_calibration import latencies, loss, throughput
from wan_evidence import collect
from wan_isolation import ADDRESS, verify_target


def calibration(request):
    def sample(function, port=0):
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as channel:
            channel.settimeout(0.25)
            channel.bind((ADDRESS, port))
            channel.connect(channel.getsockname())
            return function(channel)

    timing = [round(value * 1000) for value in sample(latencies)]
    result = dict(rtt_us=timing, rate_kbps=0, reverse_rate_kbps=0, loss_ppm=0)
    if request.link.forward_mbit:
        result["loss_ppm"] = round(sample(loss) * 10000)
        result["rate_kbps"] = round(sample(throughput) * 1000)
        if request.scenario == "asymmetric":
            result["reverse_rate_kbps"] = round(sample(throughput, REVERSE_PROBE) * 1000)
    return result


def restart():
    name = "wan::isolated_wan_rechecks_partial_bytes_and_shares_only_after_a_new_grant"
    test = [str(ROOT / "libtorrent_peer"), "--exact", name, "--nocapture", "--quiet"]
    env = dict(os.environ, ITO_ISOLATED_WAN="1", ITO_WAN_NETEM="1")
    evidence = dict(listed_tests=1)
    with redirect_stdout(io.StringIO()):
        collect(test, env, evidence)
    require(len(evidence["samples"]) == 5)
    return {row["phase"] + "_" + key: row[field] for row in evidence["samples"]
            for key, field in (("bytes", "bytes"), ("us", "elapsed_us"))}


def configure(ports):
    print("ports", *ports, flush=True)
    require(sys.stdin.buffer.readline(4) == b"go\n")


def throughput_sample(request):
    root = Path.cwd()
    limit = request.link.forward_mbit
    ceiling = limit * 125_000 * request.seconds if limit else request.length
    if request.mode == "ceiling":
        ceiling = 128 * MIB
    require(shutil.disk_usage(root).free >= 3 * ceiling // 2)
    readings = Window(request)
    data = measure(native=ROOT / "probe_throughput", managed=ROOT / "network_throughput",
                   fixtures=ROOT / "fixtures", root=root, mode=request.mode,
                   piece_bytes=request.piece_bytes, peers=request.peers, direction="download",
                   cache="none", length=request.length, seconds=request.seconds,
                   checkpoint=readings.observe, prepare_cache=None, reap=readings.reap,
                   source_ports=configure)
    data.update(readings.results())
    return data


def main(request, seed):
    require(os.getuid() == 65534 and Path("/.dockerenv").is_file())
    status = Path("/proc/self/status").read_text()
    require(re.search(r"^CapEff:\s+0+$", status, re.MULTILINE))
    require(Path.cwd() == Path("/bench") and os.environ["TMPDIR"] == "/bench")
    verify_target()
    inventory = verify(ROOT, request.revision)
    kernel = re.match(r"([0-9]+)\.([0-9]+)\.([0-9]+)", platform.release())
    require(kernel)
    result = dict(vm=1, smoke=int(request.smoke), kernel=list(map(int, kernel.groups())),
                  seed=seed, delay_us=request.link.delay_ms * 1000,
                  jitter_us=request.link.jitter_ms * 1000,
                  binary_digest=[list(bytes.fromhex(inventory[name]))
                                 for name in PROGRAMS])
    result.update(calibration(request))
    link(result, request)
    if request.playback:
        result.update(playback_sample(ROOT, request, configure))
    else:
        result.update(restart() if request.mode == "restart" else throughput_sample(request))
    verify_target()
    derive(result, request)
    print(json.dumps(result, separators=(",", ":")))


if __name__ == "__main__":
    main(parse(sys.argv[2:]), int(sys.argv[1]))
