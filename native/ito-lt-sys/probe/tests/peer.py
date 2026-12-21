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


def client(mode: str, torrent: Path, output: Path, port: str, fault: str) -> None:
    assert port == "16161" and torrent.is_absolute() and torrent.read_bytes() == b"fixture"
    assert output.is_absolute() and output.parent == Path.cwd()
    assert torrent.parent.parent != Path.cwd()
    resume = Path("resume")
    part = output / "piece"
    if mode == "restart":
        assert part.read_bytes() == b"partial"
        try:
            os.kill(int(resume.read_text()), 0)
        except ProcessLookupError:
            pass
        else:
            sys.exit("previous writer still present")
    else:
        assert not resume.exists() and not list(output.iterdir())
        part.write_bytes(b"partial")
        resume.write_text(str(os.getpid()))

    if mode == "crash":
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
    print(json.dumps(dict(mode=mode, events=["finished"], blocks=1)))


if __name__ == "__main__":
    scenario = os.environ["ITO_PROBE_TEST_FAULT"]
    if len(sys.argv) == 3:
        seed(Path(sys.argv[1]), scenario)
    else:
        client(sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3]), sys.argv[4], scenario)
