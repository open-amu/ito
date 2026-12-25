"""A failed path invalidates its entire group. Only complete pairs enter statistics."""

from collections import deque
from contextlib import nullcontext
import time

from bench.baseline.stats import MAX_ROUNDS, MIN_ROUNDS


class Invalid(Exception):
    """The session must stay diagnostic even if earlier groups succeeded."""


class DiagnosticFailure(Invalid):
    """A single diagnostic attempt failed and its observations were archived."""


class TrialFailure(Exception):
    """Only a fixed reason code may reach the session log."""


def order(paths, number):
    if not 1 <= len(paths) <= 3 or len(set(paths)) != len(paths) or number < 1:
        raise ValueError("invalid comparison")
    offset = number % 2 if len(paths) == 2 else (number - 1) % len(paths)
    return paths[offset:] + paths[:offset]


def recover(inspect, now=time.monotonic, delay=time.sleep):
    """Require sustained recovery without changing the deadline or either round gate."""
    deadline = now() + 600
    consecutive = 0
    while now() < deadline:
        delay(max(0, min(10, deadline - now())))
        consecutive = consecutive + 1 if inspect("recovery") else 0
        if consecutive == 3 and now() <= deadline:
            return
    raise Invalid("environment")


def collect(paths, launch, inspect, save, decide, *, initial=MIN_ROUNDS, fixed=False,
            validate=None, prepare=None, diagnostic=False, now=time.monotonic, delay=time.sleep):
    """Run the comparison in order, appending replacements to the group tail."""
    if fixed:
        if diagnostic or type(initial) is not int or not MIN_ROUNDS <= initial <= MAX_ROUNDS:
            raise ValueError("invalid fixed pair count")
    elif initial not in (1, MIN_ROUNDS) or diagnostic and initial != 1:
        raise ValueError("invalid number of rounds")
    target = initial
    pending = deque(range(1, target + 1))
    valid = {}
    failures = 0
    sequence = 0
    while pending:
        number = pending.popleft()
        sequence += 1
        row = {}
        reason = None
        # Fixtures belong to this attempt only. Never include mount operations
        # in the host load check, or reuse a failed attempt's storage.
        with (prepare() if prepare else nullcontext(launch)) as run:
            if prepare and not inspect("setup"):
                recover(inspect, now, delay)
            if inspect("before"):
                try:
                    for path in order(paths, number):
                        row[path] = run(path)
                    # Some gates depend on a window shared by all participants.
                    if validate is not None:
                        validate(row)
                except TrialFailure as failure:
                    if fixed:
                        raise  # Only a failed environment gate permits a replacement.
                    reason = str(failure)
            else:
                reason = "environment"
            if not inspect("after"):
                reason = "environment"
        save({"round": number, "sequence": sequence, "observations": row,
              "result": reason or "valid"})
        if reason:
            if diagnostic:
                raise DiagnosticFailure("invalid_rounds")
            failures += 1
            if failures > 2:
                raise Invalid("invalid_rounds")
            if reason == "environment":
                recover(inspect, now, delay)
            pending.append(number)
            continue
        valid[number] = row
        if not pending:
            summary = decide([valid[key] for key in range(1, target + 1)])
            if fixed or not (summary.get("extend") or summary.get("decision") == "extend"):
                return summary
            if diagnostic:
                raise ValueError("a diagnostic cannot extend its window")
            if target + 2 > MAX_ROUNDS:
                raise Invalid("round_limit")
            pending.extend((target + 1, target + 2))
            target += 2
