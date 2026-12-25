"""Repeat bounded, offline rechecks across normal and forced worker exits.

This is an experiment with the custom-disk probe. It does not weaken the
production restart barrier or issue an upload, playback or completion grant.
"""

from contextlib import ExitStack
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

from segments.ledger import ALL, PIECES, QUANTUM, WIDTH, Ledger, count_bits, select
from segments.session import BLOCK, custody, piece, run


def rejected(operation):
    try:
        operation()
    except ValueError:
        return
    raise AssertionError("invalid segment accepted")


def schedule(worker, directory):
    root = directory / "payload"
    root.mkdir()
    (root / "boundary.bin").touch()
    payload = root / "payload.bin"
    # One missing piece at each quantum, plus the requested tail. Preallocation
    # must not make any of these bytes eligible for playback.
    missing = set(range(0, PIECES, QUANTUM)) | {PIECES - 1}
    with payload.open("wb") as output:
        for index in range(PIECES):
            output.write(bytes(BLOCK) if index in missing else piece(index))
    with ExitStack() as stack:
        pins = custody(stack, root)
        context = f"v1-2048/selection-1/{pins}".encode()
        ledger = Ledger(directory / "experiment.db", context)
        stack.callback(ledger.db.close)
        rejected(lambda: ledger.record((1 << (QUANTUM + 1)) - 1))
        rejected(lambda: select(ALL, PIECES))
        rejected(lambda: select(ALL, -1))
        rejected(lambda: ledger.load(context + b"/selection-2"))
        run(worker, root, pins, 1, reject=True)
        with payload.open("rb") as file:
            assert file.read(BLOCK) == bytes(BLOCK)
        if sys.platform == "win32":
            # Piece 1 is intact. Reach READY without changing the payload.
            run(worker, root, pins, 1 << 1, eof=True)
        foreground = PIECES - 1
        checked = seen = repairs = first_ns = max_control = 0
        crashes = 0
        for turn in range(2 * (PIECES // QUANTUM + 2)):
            serial, _, remaining = ledger.load(context)
            if not remaining:
                break
            segment = select(remaining, foreground)
            if turn == 0:
                assert segment & (1 << foreground)
                assert count_bits(segment) == QUANTUM
            before = ledger.load(context)
            # Keep the first successful repair across two kills, but never
            # depend on an uncommitted bitmap or on the contents of an old prefix.
            crash = turn in (0, 1) or turn % 2 == 1
            sample = run(worker, root, pins, segment, kill=crash)
            first_ns = first_ns or sample.work_ns
            max_control = max(max_control, sample.drain_ns)
            checked += count_bits(segment)
            seen |= segment
            expected = {i for i in missing if (1 << i) & segment}
            assert sample.repaired == expected
            missing -= expected
            repairs += len(expected)
            if crash:
                crashes += 1
                assert ledger.load(context) == before
                continue
            assert ledger.record(segment) == serial + 1
            assert ledger.load(context) == (serial + 1, segment, remaining & ~segment)
            if serial == 0:
                # Change a checked byte without changing inode or size. The
                # next foreground request must force verification again.
                with payload.open("r+b") as file:
                    file.seek(foreground * BLOCK)
                    file.write(b"\\0")
                missing.add(foreground)
            else:
                foreground = None
        assert not missing and not ledger.load(context)[2] and seen == ALL
        assert crashes >= 2 and repairs == PIECES // QUANTUM + 2
        count, maps = ledger.db.execute(
            "SELECT count(*),sum(length(checked)+length(pending)) FROM hints"
        ).fetchone()
        assert count == 2 and maps == 4 * WIDTH
        # A completed sweep is a scheduling fact only. A fresh process still
        # has no possession. Full validation remains an independent control.
        full = run(worker, root, pins, ALL)
        assert not full.repaired
        with payload.open("rb") as file:
            for index in range(PIECES):
                assert file.read(BLOCK) == piece(index)
            assert not file.read(1)
        ledger.db.execute("UPDATE hints SET digest=zeroblob(32) WHERE serial=(SELECT max(serial) FROM hints)")
        rejected(lambda: ledger.load(context))
        wal = (directory / "experiment.db-wal").stat().st_size
        print(f"segment: turns={turn} crashes={crashes} repaired={repairs * BLOCK} "
              f"checked={checked * BLOCK} repeated={(checked - PIECES) * BLOCK} "
              f"first_ns={first_ns} full_ns={full.work_ns} max_drain_ns={max_control} "
              f"wal={wal} maps={maps}")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("probe requires Python assertions")
    with TemporaryDirectory() as directory:
        schedule(sys.argv[1], Path(directory))
