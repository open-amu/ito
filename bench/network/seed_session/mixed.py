"""The only variable is one additional seeding session under continuous demand."""

import asyncio
from contextlib import asynccontextmanager
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

from . import sources
from .channel import process
from .comparison import BLOCK, LENGTH, TASKS, record, require, verify_load
from .isolation import baseline, counters, fingerprint
from .receivers import prepare


def usage(pid):
    if sys.platform == "darwin":
        from bench.baseline.rusage import sample
        stat = sample(pid)
        return stat.cpu_ns, stat.logical_bytes, stat.disk_bytes
    from bench.network.wan.linux import cpu
    fields = (Path("/proc") / str(pid) / "io").read_text().splitlines()
    stat = dict(field.split(": ") for field in fields)
    return cpu(pid), int(stat["wchar"]), int(stat["write_bytes"])


@asynccontextmanager
async def seeding(probe, root, enabled):
    if not enabled:
        yield None
        return
    async with process(Path.cwd(), sys.executable, "-B", "-m",
                       "bench.network.seed_session.waves", root) as receiver:
        port, = await receiver.call("listen", 1)
        await probe.call(f"start {port}")
        await probe.call("add 0 100")
        yield receiver
        await probe.call("drain")
        await probe.call("stop")


async def hold(probe, receiver):
    await probe.call("hold")
    await receiver.send("wave")
    state = await probe.call("held 100", 10)
    require(state[:7] == [100, 100, 0, 0, 100, 0, 0] and state[9] == 100, "early or missing read")


def coverage(start, end, first_deadline, last, stamps):
    previous = start
    for begin, finish in stamps:
        require(previous < begin <= finish, "out-of-order wave")
        previous = finish
    require(stamps and stamps[0][0] <= first_deadline and previous >= end,
            "incomplete upload coverage")
    active = sum(first_deadline <= first <= final <= last for first, final in stamps)
    require(active > 0, "no complete upload round during all downloads")
    return active


async def send(receiver, stop, stamps):
    if receiver:
        stamps.append(await receiver.read("wave", 2))
        while not stop.is_set():
            require(len(stamps) < 512, "too many upload rounds")
            stamps.append(await receiver.call("wave", 2))


async def run(probe, receiver):
    stamps = []
    stop = asyncio.Event()
    async with sources.serve() as group:
        if receiver:
            # The native start callback opens this gate only after all eight
            # playback requests and the supervisor's common start timestamp.
            await hold(probe, receiver)
        await probe.send(f"downloads {group.port}")
        await probe.read("ready", 0)
        await group.ready()
        files = []
        async with asyncio.TaskGroup() as tasks:
            tasks.create_task(send(receiver, stop, stamps))
            before = usage(probe.child.pid)
            start = group.start()
            await probe.send(str(start))
            for _ in range(TASKS):
                index, end, size, *observations = await probe.read("download", 11)
                files.append(dict(index=index, end_ns=end, bytes=size, wait_ns=observations[:4], pieces=observations[4:]))
            origin, end = await probe.read("done", 2)
            after = usage(probe.child.pid)
            stop.set()
        rows = await group.finish()
    require(start == origin and end == max(f["end_ns"] for f in files), "inconsistent clock")
    result = record(start, files, rows)
    cpu, logical, writes = [b - a for a, b in zip(before, after)]
    require(cpu > 0 and min(logical, writes) >= 0, "missing process counters")
    active = 0
    if receiver:
        loaded = await probe.call("settled", 10)
        verify_load(loaded, 100, len(stamps) * 100)
        first = start + min(result["first"])
        last = min(peer["last_ns"] for peer in rows)
        active = coverage(start, end, first, last, stamps)
        result.update(peak_files=loaded[7], peak_buffers=loaded[8], peak_queue=loaded[9])
    return dict(result, seeding=bool(receiver), active_waves=active, upload_bytes=len(stamps) * 100 * BLOCK,
                cpu_s_gib=cpu * (1 << 30) / (1e9 * TASKS * LENGTH), logical=logical, writes=writes)


async def arm(binary, enabled):
    with TemporaryDirectory() as temp:
        root = Path(temp).resolve()
        prepare(root, 100)
        original = fingerprint(root)
        (root / "downloads").mkdir()
        async with asyncio.timeout(120), process(root, binary) as probe:
            before = counters(probe)
            async with seeding(probe, root, enabled) as receiver:
                results = await run(probe, receiver)
            baseline(before, counters(probe))
        require(fingerprint(root) == original, "modified seed file")
        return results
