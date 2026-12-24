"""Controlled B01 mix. One independent run, with no retry after a transport error."""

from contextlib import ExitStack
import os
from pathlib import Path
import tempfile
import time
from typing import Optional

from bench.baseline import rusage
from bench.network.throughput.channel import counters, participant
from bench.network.throughput.fixtures import GIB, MIB, check, prepare_fixture
from bench.network.throughput.timeline import SECOND, Timeline
from bench.network.throughput.window import FIELDS as WINDOW_FIELDS
from . import arrivals, snapshot

MODES = ("download", "duplex", "playback", "control")
FIELDS = WINDOW_FIELDS | arrivals.FIELDS | frozenset({
    "mode", "pump", "smoke", "seconds", "warmup", "owner_busy_ns", "window_ns", "rate_bytes", "duplex", "playback", "controls",
    "sampling_protocol", "meter_bytes", "meter_sample_ns", "host_turns", "stop_ns",
    "download_progress", "upload_progress",
    "playback_progress", "control_progress", "valid", "sampling_ok", "owner_progress",
})


def drain(child, role):
    rusage.wait(child)


def finished(fields, pump, wait):
    """Only a waiting host reports hints, deadlines and the final join."""
    turns, stop_ns, *stats = counters(fields, 7 if wait else 2)
    check((turns > 0) == pump)
    facts = dict(host_turns=turns, stop_ns=stop_ns)
    if wait:
        notified, timed_out, total_ns, peak_ns, join_ns = stats
        check(notified > 0 and turns == 1 + notified + timed_out)
        check(0 < peak_ns <= total_ns <= (turns - 1) * peak_ns)
        facts.update(notifications=notified, timeouts=timed_out, wait_ns=total_ns,
                     peak_wait_ns=peak_ns, host_join_ns=join_ns)
    return facts


def drive(stack, peer, readback, meter, seconds, pump, checkpoint, *, locate_reads=False, wait=False):
    """Include the sink handshake in the warmup. Never slow the independent offer clocks."""
    serving = None

    def capture():
        check(timeline.capture())
        begin = time.monotonic_ns()
        received = 0 if serving is None else serving.sample()[0]
        previous = timeline.samples[-2]["meter_bytes"] if len(timeline.samples) > 1 else 0
        check(previous <= received)
        timeline.samples[-1]["meter_bytes"] = received
        meter_ns = time.monotonic_ns() - begin
        timeline.samples[-1]["meter_sample_ns"] = meter_ns
        timeline.samples[-1]["sample_ns"] += meter_ns

    timeline = Timeline(readback, checkpoint, True)
    capture()
    # The candidate starts its offer clock after go and before active.
    # Keep both bounds, without assuming matching process clock origins.
    first = time.monotonic_ns() - timeline.started if locate_reads else None
    peer.send("wait" if wait else "go" if pump else "hold")
    check(not peer.expect("active"))
    timing = dict(start_bounds_ns=[first, time.monotonic_ns() - timeline.started]) if locate_reads else {}

    def cadence():
        if timeline.remaining_ns <= 0 and len(timeline.samples) <= seconds:
            capture()
        check(len(timeline.samples) <= seconds)
        return max(0, timeline.remaining_ns / SECOND)

    if meter is not None:
        sink = stack.enter_context(meter)
        sink.ready(1, cadence)
        sink.send("go")
        serving = sink
    while len(timeline.samples) <= seconds:
        delay = timeline.remaining_ns
        if delay > 0:
            time.sleep(delay / SECOND)
        capture()
    peer.send("finish")
    facts = finished(peer.expect("finished"), pump, wait)
    received = timeline.samples[-1]["meter_bytes"]
    return dict(timeline=timeline.samples, meter_bytes=received, **facts, **timing)


def assess(result, workload):
    """Zero progress is evidence of starvation, never a valid speed comparison."""
    rows = result["timeline"]
    check(rows[0]["accepted_bytes"] == rows[0]["upload_bytes"] == rows[0]["meter_bytes"] == 0)
    warmup = result["warmup"]
    first, last = rows[warmup], rows[-1]
    check(last["accepted_bytes"] < result["length"] and last["elapsed_ns"] > 0)
    duplex = workload != "download"
    if not duplex:
        check(last["upload_bytes"] == result["meter_bytes"] == 0)
    window_ns = last["elapsed_ns"] - first["elapsed_ns"]
    busy = last["service_ns"] - first["service_ns"]
    check(busy >= 0 and window_ns > 0)
    sampled = sum(row["sample_ns"] for row in rows[warmup:]) * 100 <= window_ns
    owner = sum(last["batches"][1:]) > sum(first["batches"][1:])
    download = last["accepted_bytes"] > first["accepted_bytes"]
    upload = last["upload_bytes"] > first["upload_bytes"] and result["meter_bytes"] > first["meter_bytes"]
    controls = "controls" in result and result["controls"]["completed"] > 0
    reads = "playback" in result and result["playback"]["completed"] > 0
    valid = (owner and download and sampled and (not duplex or upload)
             and (workload not in ("playback", "control") or reads)
             and (workload != "control" or controls))
    return dict(owner_progress=owner, download_progress=download, upload_progress=upload,
                control_progress=controls, playback_progress=reads, sampling_ok=sampled,
                window_ns=window_ns, owner_busy_ns=busy, valid=valid)


def execute(binary: Path, workload: str, pump: bool, *, smoke: bool = False,
            piece_bytes: int = MIB, seconds: int = 75, fixtures: Optional[Path] = None,
            checkpoint=None, reap=None) -> dict:
    """Use 5s/256 MiB/16 MiB per second only in smoke. Full transfers match B01."""
    check(workload in MODES and type(pump) is bool and type(smoke) is bool)
    check(1 <= seconds <= 660 and piece_bytes in (MIB, 4 * MIB))
    seconds = 5 if smoke else seconds
    length = 256 * MIB if smoke else 64 * GIB
    rate = (16 if smoke else 512) * MIB
    return transfer(binary, workload, pump, profile="smoke" if smoke else "full",
                    seconds=seconds, piece_bytes=piece_bytes, length=length, rate=rate,
                    fixtures=fixtures, checkpoint=checkpoint, reap=reap)


def transfer(binary, workload, pump, *, profile, seconds, piece_bytes, length, rate,
             fixtures=None, checkpoint=None, reap=None):
    """All profiles use the same observation clock, participants and shutdown sequence."""
    waiting = profile == "mixed-wait"
    if waiting:
        check(pump is True and workload in ("playback", "duplex"))
        check((seconds, piece_bytes, length, rate) == (4, MIB, GIB, 16 * MIB))
    warmup = {75: 15, 660: 60}.get(seconds, 0)
    native = Path(os.environ["ITO_LT_SEED"]).resolve(strict=True)
    checkpoint = checkpoint or (lambda *_: True)
    reap = reap or drain
    with tempfile.TemporaryDirectory(dir=Path.cwd()) as directory, ExitStack() as stack:
        root = Path(directory)
        fixture, _ = prepare_fixture(native, fixtures or root / "fixtures", piece_bytes, length)
        args = [str(piece_bytes), str(length)]
        source = [native, "window", "source", *args, fixture, str(seconds)]
        seed = stack.enter_context(participant(root / "source", source, "source", seconds,
                                                None, reap))
        port, topic = seed.source()
        command = [binary.resolve(strict=True), workload, str(seconds), str(piece_bytes),
                   profile, port, topic]
        folder = root / "candidate"
        peer = stack.enter_context(participant(folder, command, "candidate", seconds,
                                               checkpoint, reap))
        listener, protocol, readback = snapshot.negotiate(peer)
        check(listener != port)
        meter = None
        if workload != "download":
            command = [native, "window", "meter", *args, topic, str(seconds), listener]
            meter = participant(root / "receiver", command, "receiver", seconds, None, reap)
        measured = drive(stack, peer, readback, meter, seconds, pump, checkpoint, wait=waiting,
                         locate_reads=profile in ("mixed", "mixed-wait") and workload == "playback")
        result = dict(mode=MODES.index(workload), warmup=warmup, pump=pump, smoke=profile == "smoke",
                      seconds=seconds, sampling_protocol=protocol, source_count=1, piece_bytes=piece_bytes,
                      length=length, rate_bytes=rate,
                      plaintext_peers=1, duplex=workload != "download", **measured)
        if workload in ("playback", "control"):
            result["playback"] = arrivals.collect(folder / "reads.dat", seconds, False, warmup)
        if workload == "control":
            result["controls"] = arrivals.collect(folder / "controls.dat", seconds, True, warmup)
            check(result["stop_ns"] > 0)
        result.update(assess(result, workload))
    return result
