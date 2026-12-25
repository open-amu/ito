"""Run an isolated transfer. Only pressure diagnostics collect source totals after retirement."""

from contextlib import ExitStack, contextmanager
from pathlib import Path
import tempfile
import time

from .channel import COUNTERS, Snapshot, counters, participant
from .fixtures import GIB, MIB, check, digest, prepare_fixture
from .timeline import Timeline

PRESSURE_SECONDS = 6
PRESSURE_LENGTH = 8 * GIB
PRESSURE_LIMIT = GIB
REUSED_FILE_LIMIT = 128 * MIB

FIELDS = frozenset((*COUNTERS, "batches", "timeline", "second", "elapsed_ns", "sample_ns",
                    "accepted_bytes", "upload_bytes", "write_lag_bytes", "connected",
                    "source_count", "plaintext_peers", "length", "piece_bytes", "seed_passes",
                    "resident_pages", "total_pages"))


def _source_bytes(source):
    source.send("sent")
    sent, reverse, upload, download = counters(source.expect("sent"), 4)
    check(reverse == upload == download == 0)
    return sent


def payload(directory, managed):
    if managed:
        paths = list(directory.glob("*/payload-*"))
        check(len(paths) == 1)
        path = paths[0]
    else:
        path = directory / "sample.bin"
    check(not path.is_symlink() and path.is_file())
    return path


def measure(*, native: Path, managed: Path, fixtures: Path, root: Path, mode: str,
            piece_bytes: int, peers: int, direction: str, cache: str, length: int, seconds: int,
            checkpoint, prepare_cache, reap, pump: bool = True, source_ports=None, until=None,
            seed_limits=None) -> dict:
    """Use seconds including warmup. The caller owns admission, cache checks and wait4.

    checkpoint(pid, second) receives -1 before setup and -2 after retirement.
    Returning False at a positive second shortens a calibration run.
    Both pressure diagnostics require a full local download window. Their
    additional counters are deliberately excluded from baseline FIELDS.
    """
    pressure = mode in ("pressure", "reuse")
    is_managed = mode == "managed" or pressure
    check((is_managed or mode in ("bare", "ceiling")) and peers in (1, 4))
    if seed_limits is not None:
        check(direction == "seed" and mode in ("managed", "bare")
              and source_ports is None and until is None)
    if pressure:
        workload = (piece_bytes, peers, length, seconds)
        check(all(type(value) is int for value in workload)
              and workload == (MIB, 4, PRESSURE_LENGTH, PRESSURE_SECONDS)
              and direction == "download" and type(pump) is bool
              and source_ports is None and until is None)
    check(1 <= seconds <= 660 and (pump or (is_managed and direction == "download")))
    check(direction == "download" and cache == "none" or
          direction == "seed" and cache in ("hot", "cold") and mode != "ceiling"
          and length <= 16 * GIB)
    native = native.resolve(strict=True)
    fixture, full_digest = prepare_fixture(native, fixtures, piece_bytes, length)
    with tempfile.TemporaryDirectory(dir=root) as directory, ExitStack() as sources:
        work = Path(directory).resolve()

        def launch(name, role, program, kind, data, *ports):
            entry = mode if pressure and role == "candidate" else "window"
            if seed_limits is not None and role == "candidate":
                # Historical binaries must reject this route before accepting payload.
                if is_managed:
                    entry = "seed-window"
                else:
                    kind = ["seed-candidate"]
            command = [program, entry, *kind, str(piece_bytes), str(length),
                       str(data), str(seconds), *ports]
            return participant(work / name, command, role, seconds, checkpoint, reap)

        ports = []
        topics = set()
        senders = []
        for index in range(peers):
            source = sources.enter_context(launch(f"source{index}", "source", native,
                                                  ["source"], fixture))
            port, topic = source.source()
            if pressure:
                senders.append(source)
            ports.append(port)
            topics.add(topic)
        check(len(set(ports)) == peers and len(topics) == 1)
        topic = topics.pop()
        if source_ports is not None:
            # Isolated WAN fixtures shape the serving port before any connections.
            source_ports(tuple(int(port) for port in ports))
        executable = managed.resolve(strict=True) if is_managed else native
        kind = [] if is_managed else [mode]
        with launch("candidate", "candidate", executable, kind, topic, *ports) as peer:
            listener = peer.ready(peers)
            peer.deadline = time.monotonic() + seconds + 60
            evidence = dict(plaintext_peers=peers, source_count=peers, length=length,
                            piece_bytes=piece_bytes, seed_passes=0)
            if pressure or seed_limits is not None:
                peer.send("limits")
                download, upload = counters(peer.expect("limits"), 2)
                if pressure:
                    check(download == upload == PRESSURE_LIMIT)
                    evidence["limit_bytes_s"] = download
                else:
                    check((download, upload) == seed_limits)
                    evidence.update(download_limit_bytes_s=download, upload_limit_bytes_s=upload)
            timeline = Timeline(Snapshot(peer) if pressure else peer, checkpoint, is_managed)
            if direction == "download":
                timeline.download(seconds, pump, until)
                # A full dataset before the deadline measures an idle tail.
                check(timeline.samples[-1]["accepted_bytes"] < length)
                if pressure:
                    check(len(timeline.samples) == PRESSURE_SECONDS + 1)
                if mode == "reuse":
                    # Retirement releases the managed payload. Check its real
                    # size while the candidate still owns the write handle.
                    size = payload(work / "candidate", True).stat().st_size
                    check(MIB <= size <= REUSED_FILE_LIMIT)
                    evidence["reused_file_bytes"] = size
            else:
                check(listener != "0" and listener not in ports)
                peer.send("go")
                check(peer.sample(complete=True)[0] == length)
                sources.close()
                candidate = payload(work / "candidate", is_managed)
                check(candidate.stat().st_size == length)
                residency = prepare_cache(candidate, cache)
                if residency:
                    evidence.update(residency)
                if is_managed:
                    peer.send("serve")
                peer.deadline = time.monotonic() + seconds + 60

                @contextmanager
                def meter(index, cadence):
                    with launch(f"meter{index}", "receiver", native, ["meter"], topic,
                                listener) as receiver:
                        receiver.ready(1, cadence)
                        yield receiver

                evidence["seed_passes"] = timeline.upload(meter, length, seconds, cache == "cold")
                # Verify using the real disk backend with piece checks enabled.
                # Account neither setup nor this second transfer as measured goodput.
                if is_managed:
                    peer.send("serve")
                peer.deadline = time.monotonic() + seconds + 60
                with launch("verify", "receiver", native, ["verify"], topic, listener) as sink:
                    sink.ready(1)
                    sink.send("go")
                    check(sink.sample(complete=True)[0] == length)
                check(digest(work / "verify/sample.bin") == full_digest)
            evidence["timeline"] = timeline.samples
            evidence["write_lag_bytes"] = timeline.samples[-1]["write_lag_bytes"]
            evidence["upload_bytes"] = timeline.samples[-1]["upload_bytes"]
        if pressure:
            # Read each source after the candidate exits so that the order
            # of the queries cannot give later senders extra transfer time.
            evidence["source_bytes"] = [_source_bytes(source) for source in senders]
    return evidence
