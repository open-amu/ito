#!/usr/bin/env python3
"""Pipe-driven stand-ins for the seed and client. No network access is needed."""

import json
import os
import sys
from pathlib import Path


def seed(directory: Path, fault: str) -> None:
    assert directory.is_absolute() and not list(directory.iterdir())
    (directory / "seed.torrent").write_bytes(b"fixture")
    print("65536" if fault == "port" else "16161", flush=True)
    if sys.stdin.read():
        sys.exit("expected EOF")
    if fault == "shutdown":
        sys.exit(17)


def restart(mode: str, output: Path, fault: str) -> dict:
    assert (output / "piece").read_bytes() == b"partial"
    try:
        os.kill(int(Path("resume").read_text()), 0)
    except ProcessLookupError:
        pass
    else:
        sys.exit("previous writer still present")
    if mode == "restart":
        assert not Path("identities.txt").exists()
        return {}
    payload = output / "payload.bin"
    boundary = output / "boundary.bin"
    expected = [(path.stat().st_dev, path.stat().st_ino) for path in (output, payload, boundary)]
    assert Path("identities.txt").read_text() == "".join(f"{d} {i}\n" for d, i in expected)
    for descriptor in range(3, 128):
        try:
            item = os.fstat(descriptor)
        except OSError:
            continue
        assert (item.st_dev, item.st_ino) not in expected
    for path, damaged in ((payload, "managed_corrupt"), (boundary, "managed_boundary")):
        data = path.read_bytes()
        assert data[1:] == b"bc" and (data[0] != ord("a")) == (mode == damaged)
    restored = 3 if mode == "managed_restart" or fault == "stale" else 2
    return dict(claimed_pieces=3, restored_pieces=restored, selected_bytes=12, closed=1, detached=1)


def client(mode: str, torrent: Path, output: Path, port: str, fault: str) -> None:
    assert port == "16161" and torrent.is_absolute() and torrent.read_bytes() == b"fixture"
    assert output.is_absolute() and output.parent == Path.cwd()
    assert torrent.parent.parent != Path.cwd()
    resume = Path("resume")
    counters = {}
    if mode in ("restart", "managed_restart", "managed_corrupt", "managed_boundary"):
        counters = restart(mode, output, fault)
    else:
        assert not resume.exists() and not list(output.iterdir())
        (output / "piece").write_bytes(b"partial")
        resume.write_text(str(os.getpid()))

    if mode == "managed_crash":
        with (output / "payload.bin").open("xb") as payload, (output / "boundary.bin").open("xb") as edge:
            expected = (output.stat(), os.fstat(payload.fileno()), os.fstat(edge.fileno()))
            print("checkpoint" if fault == "skip_pin" else "pin", flush=True)
            assert sys.stdin.readline() == "pinned\n"
            assert Path("identities.txt").read_text() == "".join(
                f"{item.st_dev} {item.st_ino}\n" for item in expected
            )
            if fault == "repeat_pin":
                print("pin", flush=True)
                sys.stdin.read()
                sys.exit("unexpected second pin")
            payload.write(b"abc")
            edge.write(b"abc")
    if mode in ("crash", "managed_crash"):
        print("PRIVATE" if fault == "checkpoint" else "checkpoint", flush=True)
        sys.stdin.read()
        sys.exit("expected SIGKILL")
    if fault == "diagnostic":
        print("sanitizer diagnostic", file=sys.stderr)
        print("PRIVATE")
        sys.exit(23)
    if fault == "leak":
        print(json.dumps(dict(mode=mode, path="/PRIVATE/output")))
        return
    events = ["rechecked", "read_verified"] if counters else ["finished"]
    print(json.dumps(dict(mode=mode, events=events, blocks=1, **counters)))


if __name__ == "__main__":
    scenario = os.environ["ITO_PROBE_TEST_FAULT"]
    if len(sys.argv) == 3:
        seed(Path(sys.argv[1]), scenario)
    else:
        client(sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3]), sys.argv[4], scenario)
