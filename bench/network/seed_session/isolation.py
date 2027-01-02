"""Exercise one shared session, the wire, storage retirement and process exit."""

import asyncio
import hashlib
from pathlib import Path
import signal
import sys
from tempfile import TemporaryDirectory

from bench.network.capacity.resources import open_handles, sample
from .channel import process
from .comparison import require, verify_load
from .receivers import BLOCK, Receivers, prepare

ALL = range(100)
OTHERS = range(1, 100)


def counters(probe):
    pid = probe.child.pid
    return dict(sample(pid)._asdict(), handles=open_handles(pid))


def baseline(before, after):
    for key in ("threads", "sockets", "handles"):
        require(before[key] == after[key], "leak after shutdown: " + key)


async def retired(directory, pid):
    """The supervisor's existing deadline includes kernel task removal."""
    while True:
        tasks = set(directory.iterdir())
        leader = directory / str(pid)
        require(leader in tasks, "missing process at shutdown")
        tasks.remove(leader)
        if not tasks:
            return
        # Linux can wake pthread_join before dropping the task from procfs.
        # Refuse any worker still capable of executing application code.
        for task in tasks:
            try:
                fields = (task / "stat").read_bytes().rsplit(b")", 1)[1].split()
            except (FileNotFoundError, ProcessLookupError):
                continue
            require(int(fields[6]) & 4, "live thread after shutdown")  # PF_EXITING
        checkpoint = asyncio.Event()
        asyncio.get_running_loop().call_soon(checkpoint.set)
        await checkpoint.wait()


async def released(probe, before):
    if sys.platform == "linux":
        pid = probe.child.pid
        await retired(Path("/proc") / str(pid) / "task", pid)
    after = counters(probe)
    baseline(before, after)
    return after


def fingerprint(root):
    digest = hashlib.sha256()
    for index in ALL:
        path = root / f"seed{index}"
        data = path.read_bytes()
        require(data == bytes([index + 1]) * BLOCK + bytes([index + 101]) * BLOCK, "invalid fixture")
        digest.update(data)
        digest.update(path.with_suffix(".torrent").read_bytes())
    return digest.hexdigest()


async def blocked(probe, peers):
    await probe.call("hold")
    await peers.request(ALL)
    state = await probe.call("held 100", 10)
    require(state[0] == state[4] == 100 and state[5:7] == [0, 0] and state[9] >= 100,
            "missing simultaneous disk demand")


async def cut(root, binary):
    # No successful 'finish' exchange is possible on this path.
    async with Receivers(root, 100) as peers:
        try:
            async with process(root, binary) as probe:
                await probe.call(f"start {peers.port}")
                await probe.call("add 0 100")
                await blocked(probe, peers)
                probe.child.kill()
                require(await probe.child.wait() == -signal.SIGKILL, "child survived cut")
                raise InterruptedError
        except InterruptedError:
            require(probe.child.returncode == -signal.SIGKILL, "missing interruption evidence")
        for index in ALL:
            await peers.closed(index)


async def stop_blocked(root, binary):
    async with Receivers(root, 100) as peers, process(root, binary) as probe:
        before = counters(probe)
        await probe.call(f"start {peers.port}")
        await probe.call("add 0 100")
        await blocked(probe, peers)
        await probe.call("stop")
        for index in ALL:
            await peers.closed(index)
        await released(probe, before)


async def detach(probe, peers, index, verified, denied, *, bad_hash=0, missing=0):
    generation, *counts = await probe.call(f"member {index}", 8)
    require(generation > 0 and counts[1] == verified, "unexpected generation")
    await probe.call(f"remove {index}")
    await peers.closed(index)
    old = await probe.call(f"member {index}", 8)
    require(old == [generation, verified + denied, verified, denied, 0, 1, bad_hash, missing], "incomplete retirement")
    return generation


async def replace(probe, peers, previous):
    await probe.call("add 0 1")
    await peers.ready([0])
    generation, *counts = await probe.call("member 0", 8)
    require(generation > previous and counts == [0] * 7, "replacement inherited stale work")


async def faults(probe, peers, root):
    # Block zero was sent before this edit. Only checking that block again
    # would miss damage in its neighbour within the same piece.
    path = root / "seed0"
    with path.open("r+b") as stream:
        stream.seek(BLOCK)
        stream.write(b"!")
    results = []
    for missing in (False, True):
        if missing:
            path.rename(root / "displaced")
        await probe.call("fault 0")
        await peers.request(ALL)
        await probe.call("denied 0", 10)
        await peers.receive(OTHERS)
        failed = await probe.call("settled", 10)
        require(failed[3:7] == [1, 0, 0, 0] and failed[1] == failed[2] + 1, "uncertain refusal")
        version = await detach(probe, peers, 0, 1 if missing else 2, 1,
                               bad_hash=int(not missing), missing=int(missing))
        if missing:
            (root / "displaced").rename(path)
        else:
            with path.open("r+b") as stream:
                stream.seek(BLOCK)
                stream.write(bytes([101]))
        await replace(probe, peers, version)
        await peers.request([0])
        await peers.receive([0])
        results.append(failed)
    return results


async def exercise(root, binary):
    async with Receivers(root, 100) as peers, process(root, binary) as probe:
        before = counters(probe)
        await probe.call(f"start {peers.port}")
        await probe.call("add 0 1")
        await peers.request([0])
        await peers.receive([0])
        verify_load(await probe.call("settled", 10), 1, 1)
        one = counters(probe)
        await probe.call("add 1 100")
        await blocked(probe, peers)
        full = counters(probe)
        require(one["threads"] == full["threads"] and full["sockets"] == one["sockets"] + 99,
                "unexpected scaling")
        await probe.call("release")
        stamps = await peers.receive(ALL)
        success = await probe.call("settled", 10)
        verify_load(success, 100, 101)

        # Cancel exactly one request before its first read. The other 99
        # remain gated while the same topic is attached to a fresh generation.
        await blocked(probe, peers)
        version = await detach(probe, peers, 0, 2, 1)
        await replace(probe, peers, version)
        await probe.call("release")
        await peers.receive(OTHERS)
        for block in (1, 0):
            await peers.request([0], block)
            await peers.receive([0], block)
        verify_load(await probe.call("settled", 10), 100, 200)
        rejected = await faults(probe, peers, root)
        await peers.request(ALL, 1)
        await peers.receive(ALL, 1)
        final = await probe.call("settled", 10)
        verify_load(final, 100, 497)
        await probe.call("drain")
        for index in ALL:
            await peers.closed(index)
        await probe.call("stop")
        after = await released(probe, before)
        return dict(before=before, one=one, full=full, after=after, simultaneous=success,
                    spread_ns=max(stamps.values()) - min(stamps.values()), faults=rejected, final=final)


async def isolation(binary):
    with TemporaryDirectory() as directory:
        root = Path(directory).resolve()
        prepare(root, 100)
        original = fingerprint(root)
        await cut(root, binary)
        require(original == fingerprint(root), "file changed across forced exit")
        await stop_blocked(root, binary)
        report = await exercise(root, binary)
        require(original == fingerprint(root), "changed payload at shutdown")
        return dict(report, fixture=original)
