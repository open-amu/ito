"""Elapsed time and acceptance use the same monotonic window for both paths."""

import time

from .fixtures import check

SECOND = 1_000_000_000


class Timeline:
    """One sample per elapsed second and a short final sample for one cold pass."""

    def __init__(self, peer, checkpoint, managed):
        self.peer = peer
        self.checkpoint = checkpoint
        self.managed = managed
        self.samples = []
        self.started = time.monotonic_ns()
        self.overhead = 0

    @property
    def remaining_ns(self):
        return self.started + len(self.samples) * SECOND - time.monotonic_ns()

    def capture(self, accepted=None):
        started = time.monotonic_ns()
        received, uploaded, lag, count = self.peer.sample()
        observed = time.monotonic_ns()
        keep = self.checkpoint(self.peer.child.pid, len(self.samples))
        stats = self.peer.stats() if self.managed else {}
        if accepted is None:
            accepted = received
        if self.samples:
            check(self.samples[-1]["accepted_bytes"] <= accepted)
        else:
            check(accepted == 0)
            self.started = observed
        self.samples.append(dict(second=len(self.samples), elapsed_ns=observed - self.started,
                                 accepted_bytes=accepted, write_lag_bytes=lag, upload_bytes=uploaded,
                                 connected=count, sample_ns=self.overhead + time.monotonic_ns() - started,
                                 **stats))
        self.overhead = 0
        return keep is not False

    def download(self, seconds, pump, until=None):
        check(self.capture())
        self.peer.send("go" if pump else "hold")
        for _ in range(seconds):
            delay = self.remaining_ns
            if delay > 0:
                time.sleep(delay / SECOND)
            if not self.capture() or (until and not until(self.samples)):
                break

    def upload(self, next_receiver, length, seconds, cold):
        """Keep only one meter at a time. Account for receiver turnover in elapsed time."""
        passes = 0
        finished = False

        def cadence():
            # A slow handshake between full passes is part of the wall clock.
            # Keep sampling completed transfers during that gap.
            nonlocal finished
            if self.samples and not finished and self.remaining_ns <= 0:
                more = self.capture(passes * length)
                finished = not more or len(self.samples) > seconds
            if not self.samples or finished:
                return 60
            return max(0, self.remaining_ns / SECOND)

        while True:
            with next_receiver(passes, cadence) as meter:
                if finished:
                    return passes
                if not self.samples:
                    check(self.capture(0))
                meter.send("go")
                while True:
                    delay = min(50_000_000, self.remaining_ns)
                    if delay > 0:
                        time.sleep(delay / SECOND)
                    before = time.monotonic_ns()
                    received = meter.sample()[0]
                    self.overhead += time.monotonic_ns() - before
                    check(received <= length)
                    if cold and received == length:
                        self.capture(length)
                        return 1
                    if self.remaining_ns <= 0:
                        more = self.capture(passes * length + received)
                        if not cold and (not more or len(self.samples) > seconds):
                            return passes + int(received == length)
                        check(more and len(self.samples) <= seconds + 60)
                    if received == length:
                        passes += 1
                        break
