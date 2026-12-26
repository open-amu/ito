"""Bound peer exchanges and reap children even after a malformed observation."""

import os
import re
import subprocess
import sys
import time
from pathlib import Path

PROBE = Path(__file__).resolve().parents[3] / "native" / "ito-lt-sys" / "probe"
sys.path.insert(0, str(PROBE))
from run import ProtocolError, finish, message, require


def payload(directory: Path) -> Path:
    # session.rs creates the Windows root with a protected DACL before registration.
    root = directory / "private" if os.name == "nt" else directory
    files = list(root.glob("*/payload-*"))
    require(len(files) == 1, "expected one managed payload")
    return files[0]


def parse(data: bytes, role: str, tag: str, fields: int) -> list[str]:
    require(data.isascii(), "invalid peer response")
    parts = data.decode("ascii").split(" ")
    require(len(parts) == fields + 1 and parts[0] == tag, f"{role} expected {tag}")
    counters = parts[1:]
    if tag == "source":
        require(re.fullmatch(r"magnet:\?xt=urn:btih:[0-9a-fA-F]{40}", counters[-1]),
                "invalid topic")
        counters = counters[:-1]
    for number in counters:
        require(re.fullmatch(r"0|[1-9][0-9]{0,15}", number), "invalid counter")
    if tag in ("source", "ready"):
        require(0 < int(counters[0]) <= 65535, "invalid peer port")
    return parts[1:]


class Peer:
    """The supervisor controls one child through a single command/reply pipe."""

    def __init__(self, directory: Path, *command):
        directory.mkdir()
        self.role = directory.name
        # A killed writer cannot delete its own temporary profile.
        env = dict(os.environ, TMPDIR=str(directory.parent))
        if os.name == "nt":
            # Windows chooses the temporary directory from TMP and TEMP.
            temporary = str(directory.parent.resolve())
            env.update(TMP=temporary, TEMP=temporary)
        self.child = subprocess.Popen(command, cwd=directory, stdin=subprocess.PIPE,
                                      stdout=subprocess.PIPE, env=env)

    def __enter__(self):
        return self

    def __exit__(self, *args):
        if self.child.poll() is None:
            self.child.kill()
        self.child.wait(timeout=10)
        self.child.stdin.close()
        self.child.stdout.close()

    def send(self, command: str):
        self.child.stdin.write((command + "\n").encode("ascii"))
        self.child.stdin.flush()

    def expect(self, tag: str, fields: int = 0) -> list[str]:
        data = message(self.child, time.monotonic() + 75)
        return parse(data, self.role, tag, fields)

    def finish(self):
        finish(self.child, time.monotonic() + 15)
