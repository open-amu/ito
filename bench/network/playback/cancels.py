"""Compare ordinary and deadline-driven downloads through three delayed loopback peers."""

import asyncio
from contextlib import asynccontextmanager, ExitStack, suppress
import errno
import json
import os
from pathlib import Path
import re
import socket
import sys
import tempfile
import time

from .layout import LENGTH, MEDIA, META, MIB, verify

# The 256 KiB v1 torrent is specific to this diagnostic. Leave the
# nine admitted baseline layouts unchanged.
TORRENTS = {256 * 1024: "321556eaa06d32cbd95830507a5b7e8becb35db58e31fc8493112f74ce1ea82c",
            MIB: META[MIB, "v1"], 4 * MIB: META[4 * MIB, "v1"]}
WIDTHS = tuple(TORRENTS)
BLOCK = 16 * 1024
WINDOW = 8 * MIB
# Share a fresh control in each group. Each comparison sees AB BA AB BA,
# and the order of the two playback arms is reversed just as often.
GROUPS = (("download", "playback", "window"), ("window", "playback", "download"),
          ("download", "window", "playback"), ("playback", "window", "download"))
LOOPBACK = "127.0.0.1"
ONE_WAY_MS = 10
TIMEOUT = 15 + 75 + 5  # Connection, transfer, then teardown of both peers.
WASTE = {"cancelled_bytes", "late_bytes", "end_game_bytes", "unknown_bytes", "timed_out_bytes", "closing_bytes"}
COUNTERS = WASTE | {"requests", "repeated_bytes", "rejected", "payload_bytes", "redundant_bytes",
                    "cancels", "peers", "download_us", "deadlines", "held", "duplicate_bytes",
                    "peak_slots", "peak_deadlines"}


class TrialError(ValueError):
    """Only fixed supervisor messages can appear in the failure report."""


def require(condition, message):
    if not condition:
        raise TrialError(message)


def unique(items):
    result = dict(items)
    require(len(result) == len(items), "duplicate field")
    return result


def validate(line, arm, width):
    require(line.endswith(b"\n") and line.isascii(), "incomplete observation")
    row = json.loads(line, object_pairs_hook=unique)
    require(type(row) is dict and row.keys() == COUNTERS | {"wait_us", "supplier_bytes"}, "unexpected fields")
    waits, suppliers = row["wait_us"], row["supplier_bytes"]
    require(arm in GROUPS[0] and width in WIDTHS, "unexpected workload")
    count = 0 if arm == "download" else LENGTH // width
    pieces = WINDOW // width if arm == "window" else 1
    require(type(waits) is list and len(waits) == count // pieces and type(suppliers) is list and len(suppliers) == 3,
            "incomplete trial")
    require(all(type(n) is int and 0 <= n < 2**63 for n in [*(row[k] for k in COUNTERS), *waits, *suppliers]),
            "invalid counter")
    require(row["peers"] == 3 and min(suppliers) > 0 and sum(suppliers) == row["payload_bytes"],
            "missing supplier bytes")
    require(row["requests"] * BLOCK == LENGTH + row["repeated_bytes"]
            == row["payload_bytes"] + row["rejected"] * BLOCK, "unaccounted requests")
    require(row["duplicate_bytes"] == row["redundant_bytes"] == row["payload_bytes"] - LENGTH
            == sum(row[k] for k in WASTE) and all(n % BLOCK == 0 for n in suppliers + [row[k] for k in WASTE]),
            "unaccounted payload")
    require(row["peak_slots"] == min(count, pieces, 8)
            and int(count > 0) <= row["peak_deadlines"] <= min(row["peak_slots"], row["deadlines"]),
            "inconsistent read concurrency")
    require(row["deadlines"] + row["held"] == count and 0 < row["download_us"] <= 75_000_000
            and max(waits, default=0) < 20_000_000, "inconsistent playback")
    return row


async def together(*jobs):
    """A failed child or relay cancels all pending accepts, reads and writes."""
    tasks = [asyncio.create_task(job) for job in jobs]
    try:
        return await asyncio.gather(*tasks)
    finally:
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)


async def forward(source, target):
    """One FIFO per direction. Timestamp arrivals independently of earlier sends."""
    loop = asyncio.get_running_loop()
    # At most 4 MiB per direction until EOF or cancellation by together().
    pending = asyncio.Queue(maxsize=64)

    async def read():
        while True:
            chunk = await loop.sock_recv(source, 64 * 1024)
            await pending.put((loop.time() + ONE_WAY_MS / 1000, chunk))
            if not chunk:
                return

    async def write():
        while True:
            due, chunk = await pending.get()
            delay = due - loop.time()
            if delay > 0:
                await asyncio.sleep(delay)
            if not chunk:
                target.shutdown(socket.SHUT_WR)
                return
            await loop.sock_sendall(target, chunk)

    await together(read(), write())


async def relay(listener, port):
    loop = asyncio.get_running_loop()
    client, _ = await loop.sock_accept(listener)
    listener.close()
    with client, socket.socket() as seed:
        for stream in (client, seed):
            stream.setblocking(False)
            stream.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        await loop.sock_connect(seed, (LOOPBACK, port))
        try:
            await together(forward(client, seed), forward(seed, client))
        except OSError as error:
            # The receiver may close with late data in flight. Both processes
            # must still confirm completion and account for their own traffic.
            if error.errno not in (errno.EPIPE, errno.ECONNRESET, errno.ENOTCONN):
                raise


@asynccontextmanager
async def child(directory, role, width, *ports):
    directory.mkdir(mode=0o700)
    process = await asyncio.create_subprocess_exec(
        os.environ["ITO_LT_SEED"], role, str(width), *ports, cwd=directory,
        stdin=asyncio.subprocess.PIPE if role == "seed" else asyncio.subprocess.DEVNULL,
        stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.DEVNULL, limit=8192)
    try:
        yield process
    finally:
        if process.returncode is None:
            with suppress(ProcessLookupError):
                process.kill()
            await asyncio.wait_for(process.communicate(), 5)


async def finish(process, role):
    require(not await process.stdout.read(1) and await process.wait() == 0, f"unexpected {role} output or exit")


async def receive(root, seed, arm, width, listeners):
    ports = [str(listener.getsockname()[1]) for listener in listeners]
    async with child(root / arm, arm, width, *ports) as receiver:
        row = validate(await receiver.stdout.readline(), arm, width)
        await finish(receiver, arm)
    seed.stdin.write(b"finish\n")
    await seed.stdin.drain()
    sent = "sent " + " ".join(map(str, row["supplier_bytes"])) + "\n"
    require(await seed.stdout.readline() == sent.encode("ascii"), "supplier totals disagree")
    await finish(seed, "seed")
    return row


def ready(line):
    require(re.fullmatch(rb"ready(?: [1-9][0-9]{0,4}){3}\n", line), "missing seed ports")
    ports = list(map(int, line.split()[1:]))
    require(len(set(ports)) == 3 and max(ports) <= 65535, "invalid seed ports")
    return ports


async def trial(root, arm, width):
    async with child(root / "seed", "seed", width) as seed:
        ports = ready(await asyncio.wait_for(seed.stdout.readline(), 30))
        verify(root / "seed" / "sample.torrent", TORRENTS[width], MIB)
        with ExitStack() as stack:
            listeners = [stack.enter_context(socket.socket()) for _ in ports]
            for listener in listeners:
                listener.setblocking(False)
                listener.bind((LOOPBACK, 0))
                listener.listen(1)
            jobs = together(receive(root, seed, arm, width, listeners),
                            *(relay(listener, port) for listener, port in zip(listeners, ports)))
            row, *_ = await asyncio.wait_for(jobs, TIMEOUT)
            return row


def cpu_us():
    from resource import RUSAGE_CHILDREN, getrusage
    used = getrusage(RUSAGE_CHILDREN)
    return round((used.ru_utime + used.ru_stime) * 1_000_000)


async def measure(width):
    for pair, arms in enumerate(GROUPS, 1):
        for arm in arms:
            with tempfile.TemporaryDirectory(prefix="ito-cancels-") as directory:
                cpu = cpu_us()
                relay_cpu = time.process_time_ns()
                start = time.monotonic_ns()
                row = await trial(Path(directory), arm, width)
                elapsed = (time.monotonic_ns() - start) // 1000
                row.update(width=width, arm=arm, pair=pair, one_way_ms=ONE_WAY_MS,
                           elapsed_us=elapsed, cpu_us=cpu_us() - cpu,
                           relay_cpu_us=(time.process_time_ns() - relay_cpu) // 1000)
                verify(Path(directory) / arm / "sample.bin", MEDIA)
            print(json.dumps(row), flush=True)


if __name__ == "__main__":
    if len(sys.argv) != 1:
        sys.exit("use tools/check.sh network playback --cancels")
    try:
        for size in WIDTHS:
            asyncio.run(measure(size))
    except (ValueError, OSError, KeyError, asyncio.TimeoutError) as error:
        reason = str(error) if isinstance(error, TrialError) else type(error).__name__
        sys.exit(f"FAIL: playback cancellation trial {reason}")
