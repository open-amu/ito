"""Bound one playback session using lifetime counters, including failed arms."""

from contextlib import contextmanager
import os
import signal
import threading

from bench.baseline import budget, rusage
from .layout import MIB


LIMIT = 1536 * MIB
# Admit whole pairs, leaving headroom for SQLite and outstanding writeback.
MARGIN = 16 * MIB


class Writes:
    """The supervisor owns at most a source and a reader, sampled until their
    shutdown barriers. A fault cancels the supervisor, whose peer contexts kill
    and reap any outstanding children. The sampler joins before evidence closes.
    """

    def __init__(self, read=rusage.sample, *, prior_mib=0):
        if type(prior_mib) is not int or not 0 <= prior_mib < LIMIT // MIB:
            raise ValueError("invalid prior charge")
        self._prior = prior_mib * MIB
        self._lock = threading.Lock()
        self._read = read
        self._initial = read(os.getpid())
        self._active = {}
        self._source_bytes = 0
        self._supervisor = 0
        self._complete = 0
        self._peak = 0
        self.closed = []

    def _refresh(self, reserve=0):
        parent = rusage.delta(self._initial, self._read(os.getpid()))
        self._supervisor = max(parent["disk_bytes"], parent["logical_bytes"], self._source_bytes)
        total = self._complete + self._supervisor
        for role, (pid, previous) in self._active.items():
            latest = self._read(pid)
            if previous is not None:
                rusage.delta(previous, latest)
            self._active[role] = (pid, latest)
            total += max(latest.disk_bytes, latest.logical_bytes)
        if total < self._peak:
            raise budget.Exhausted("process counters moved backwards")
        self._peak = total
        if self._prior + total + reserve >= LIMIT:
            raise budget.Exhausted("playback process write limit")

    def prepare(self, size):
        with self._lock:
            self._refresh(size + MARGIN)
            self._source_bytes += size
            self._refresh()

    def reserve(self, size):
        with self._lock:
            self._refresh(size + MARGIN)

    def start(self, role, pid):
        with self._lock:
            if role not in ("source", "candidate") or role in self._active:
                raise ValueError("unexpected playback child")
            self._active[role] = (pid, None)
            self._refresh()

    def close(self, role, payload=0):
        # Both programs wait for a final acknowledgement after closing files.
        with self._lock:
            self._refresh()
            _, last = self._active.pop(role)
            charge = max(payload, last.disk_bytes, last.logical_bytes)
            self._complete += charge
            self.closed.append(dict(role=role, disk_bytes=last.disk_bytes,
                                    logical_bytes=last.logical_bytes, payload_bytes=payload,
                                    charged_bytes=charge))
            self._refresh()

    def record(self):
        with self._lock:
            return dict(limit_bytes=LIMIT, observed_bytes=self._peak,
                        prior_bytes=self._prior, charged_bytes=self._prior + self._peak,
                        supervisor_bytes=self._supervisor, source_bytes=self._source_bytes,
                        incomplete=sorted(self._active), children=list(self.closed))

    @contextmanager
    def watch(self):
        stop, fault = threading.Event(), threading.Event()

        def poll():
            while not stop.wait(0.25):
                try:
                    with self._lock:
                        self._refresh()
                except Exception:
                    # Never continue measuring after losing the sampler.
                    fault.set()
                    if not stop.is_set():
                        os.kill(os.getpid(), signal.SIGINT)
                    return

        sampler = threading.Thread(target=poll, name="playback-writes")
        sampler.start()
        try:
            yield
            self.reserve(0)
        except KeyboardInterrupt:
            if fault.is_set():
                raise budget.Exhausted("playback write guard") from None
            raise
        finally:
            stop.set()
            sampler.join()
        if fault.is_set() or self._active:
            raise budget.Exhausted("missing final process counters")
