"""Charge writes across all paths, including abandoned and replacement rounds."""

from dataclasses import dataclass

GIB = 1 << 30
SESSION_MAX = 1024 * GIB
RATE_LIMIT = 512 << 20
WEEK = 7 * 86400


class Exhausted(Exception):
    """Stop the session immediately and keep its evidence as diagnostic."""


def forecast(*, rounds, paths, seconds, peak=RATE_LIMIT, fixed=0):
    """Use the configured rate ceiling when no earlier series is available."""
    if any(type(x) is not int or x <= 0 for x in (rounds, paths, seconds, peak)):
        raise ValueError("invalid workload")
    if type(fixed) is not int or fixed < 0:
        raise ValueError("invalid fixed cost")
    return rounds * paths * (seconds * peak + fixed)


@dataclass
class Budget:
    initial: int
    planned: int
    previous: int = 0

    def __post_init__(self):
        if min(self.initial, self.previous) < 0 or not 0 < self.planned <= SESSION_MAX:
            raise Exhausted("write forecast exceeds budget")
        self.actual = 0

    def check(self, current, *, reserve=0):
        if current < self.initial + self.actual or reserve < 0:
            raise Exhausted("device counters changed")
        self.actual = current - self.initial
        if self.actual >= SESSION_MAX or self.actual + reserve > SESSION_MAX:
            raise Exhausted("device write limit reached")

    def record(self):
        return {"planned_bytes": self.planned, "actual_bytes": self.actual,
                "series_bytes": self.previous + self.actual}


def check_frequency(now, last_full, *, development, full):
    if development and full and last_full is not None and now - last_full < WEEK:
        raise Exhausted("weekly development session limit")
