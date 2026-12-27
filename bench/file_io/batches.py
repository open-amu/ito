"""Choose only from complete reversed rounds. Never trade a long checkpoint for throughput."""

ROUND = [(arm, 50) for arm in "ABC"] + [(arm, 150) for arm in "CBA"]
ORDER = ROUND + ROUND[::-1]
SCATTERED_ROUND = [(arm, rate) for arm, rate in ROUND if arm != "C"]
SCATTERED_ORDER = SCATTERED_ROUND + SCATTERED_ROUND[::-1]
LIMIT = 50_000_000
SIZES = (128, 32, 8)
HIGH = SIZES + SIZES[::-1]


def check(valid):
    if not valid:
        raise ValueError("invalid writeback measurement")


def choose(rows, *, scattered=False):
    order = SCATTERED_ORDER if scattered else ORDER
    check([(r["arm"], r["rate"]) for r in rows] == order)
    keep = {"B": True, "C": not scattered}
    half = len(order) // 2
    for offset in (0, half):
        group = rows[offset:offset + half]
        for row in group:
            arm = row["arm"]
            if arm == "A":
                continue
            stall = max(row["read_wait_ns"][2], row["write_wait_ns"][2])
            fence = max(row["checkpoint_ns"])
            reference = next(r for r in group if r["arm"] == "A" and r["rate"] == row["rate"])
            if arm == "B":
                # A runs writes and flushes serially. Its service maximum
                # excludes time queued behind its own checkpoints.
                limit = LIMIT
                if scattered and reference["write_ns"][2] > LIMIT:
                    limit = reference["write_ns"][2] * 5 // 4
                keep[arm] &= stall <= limit and fence < LIMIT
            else:
                # Equal windows and blocks make the strict 5% boundary exact.
                keep[arm] &= (max(stall, fence, row["early_ns"][2]) < 100_000_000
                              and row["blocks"] * 100 > reference["blocks"] * 95)
    return "B" if keep["B"] else "C" if keep["C"] else "A"


def meets_limits(row):
    """Batch sizes compete on absolute waits, including time queued behind the owner."""
    check(len(row["checkpoint_ns"]) == 2)
    return (max(row["checkpoint_ns"]) < LIMIT
            and max(row["read_wait_ns"][2], row["write_wait_ns"][2]) <= LIMIT)


def select(rows):
    """Pair the two visits to each batch size before selecting the largest survivor."""
    check([(r["arm"], r["rate"], r["batch_mib"]) for r in rows] ==
          [("B", 150, size) for size in HIGH])
    for size in SIZES:
        if all(meets_limits(row) for row in rows if row["batch_mib"] == size):
            return size
    return None


def compare(trial):
    rows = [trial("B", 150, size) for size in HIGH]
    candidate = select(rows)
    if candidate is not None:
        # Complete both confirmations even when the first valid run misses a limit.
        low = [trial("B", 50, candidate) for _ in range(2)]
        if all(map(meets_limits, low)):
            return dict(choice="B", batch_mib=candidate)
    return dict(choice="A", batch_mib=None)
