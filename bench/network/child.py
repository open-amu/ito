"""One bounded duplex channel per child. Reap all workers on cancellation."""

from contextlib import contextmanager
import os
import selectors
import subprocess
import time


class Pipe:
    """Limit every partial or complete observation, including a stalled sender."""

    def __init__(self, child):
        self.child = child
        self.pending = b""

    def send(self, command="go"):
        self.child.stdin.write(command.encode("ascii") + b"\n")
        self.child.stdin.flush()

    def read(self, seconds=75):
        deadline = time.monotonic() + seconds
        with selectors.DefaultSelector() as selector:
            selector.register(self.child.stdout, selectors.EVENT_READ)
            while b"\n" not in self.pending:
                remaining = deadline - time.monotonic()
                if remaining <= 0 or not selector.select(remaining):
                    raise TimeoutError("benchmark observer stalled")
                data = os.read(self.child.stdout.fileno(), 4096)
                if not data or len(self.pending) > 512:
                    raise ValueError("truncated benchmark evidence")
                self.pending += data
        line, self.pending = self.pending.split(b"\n", 1)
        if not line.isascii() or len(line) > 512:
            raise ValueError("invalid benchmark reply")
        return line.decode("ascii")

    def finish(self, reap, role):
        reap(self.child, role)
        if self.child.returncode != 0 or self.pending or self.child.stdout.read(1):
            raise ValueError("unexpected benchmark exit")


@contextmanager
def peer(root, *command):
    root.mkdir(mode=0o700)
    env = dict(os.environ, TMPDIR=str(root.parent))
    with subprocess.Popen(command, cwd=root, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, env=env) as child:
        try:
            yield Pipe(child)
        finally:
            # Successful reapers set returncode after wait4. A timeout or
            # malformed observation must never strand a writer or listener.
            if child.poll() is None:
                child.kill()
                child.wait(timeout=10)
