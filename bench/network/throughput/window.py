"""Run one B01 participant on an isolated route. No machine or user identity leaves this module."""

from contextlib import ExitStack, contextmanager
from pathlib import Path
import tempfile
import time

from .channel import COUNTERS, participant
from .fixtures import GIB, check, digest, prepare_fixture
from .timeline import Timeline

FIELDS = frozenset((*COUNTERS, "batches", "timeline", "second", "elapsed_ns", "sample_ns",
                    "accepted_bytes", "upload_bytes", "write_lag_bytes", "connected",
                    "source_count", "plaintext_peers", "length", "piece_bytes", "seed_passes",
                    "resident_pages", "total_pages"))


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
            checkpoint, prepare_cache, reap, pump: bool = True, source_ports=None, until=None) -> dict:
    """Use seconds including warmup. The caller owns admission, cache checks and wait4.

    checkpoint(pid, second) receives -1 before setup and -2 after retirement.
    Returning False at a positive second shortens a calibration run.
    """
    check(mode in ("bare", "managed", "ceiling") and peers in (1, 4))
    check(1 <= seconds <= 660 and (pump or (mode == "managed" and direction == "download")))
    check(direction == "download" and cache == "none" or
          direction == "seed" and cache in ("hot", "cold") and mode != "ceiling"
          and length <= 16 * GIB)
    native = native.resolve(strict=True)
    is_managed = mode == "managed"
    fixture, full_digest = prepare_fixture(native, fixtures, piece_bytes, length)
    with tempfile.TemporaryDirectory(dir=root) as directory, ExitStack() as sources:
        work = Path(directory).resolve()

        def launch(name, role, program, kind, data, *ports):
            command = [program, "window", *kind, str(piece_bytes), str(length),
                       str(data), str(seconds), *ports]
            return participant(work / name, command, role, seconds, checkpoint, reap)

        ports = []
        topics = set()
        for index in range(peers):
            source = sources.enter_context(launch(f"source{index}", "source", native,
                                                  ["source"], fixture))
            port, topic = source.source()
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
            timeline = Timeline(peer, checkpoint, is_managed)
            if direction == "download":
                timeline.download(seconds, pump, until)
                # A full dataset before the deadline measures an idle tail.
                check(timeline.samples[-1]["accepted_bytes"] < length)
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
    return evidence
