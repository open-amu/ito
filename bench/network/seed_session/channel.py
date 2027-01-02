"""One bounded command at a time. Kill the probe on any partial trial."""

import asyncio
from contextlib import asynccontextmanager

from .comparison import require


class Channel:
    def __init__(self, child):
        self.child = child

    async def send(self, command):
        self.child.stdin.write(command.encode("ascii") + b"\n")
        await self.child.stdin.drain()

    async def read(self, tag, size):
        data = await self.child.stdout.readline()
        fields = data.rstrip(b"\n").split(b" ")
        require(data.endswith(b"\n") and fields[0] == tag.encode("ascii") and len(fields) == size + 1
                and all(x.isdigit() and len(x) <= 20 for x in fields[1:]), "invalid reply to " + tag)
        return [int(value) for value in fields[1:]]

    async def call(self, command, size=0):
        await self.send(command)
        return await self.read(command.split()[0], size)


@asynccontextmanager
async def process(root, *command):
    child = await asyncio.create_subprocess_exec(*command, cwd=root, stdin=asyncio.subprocess.PIPE,
                                                stdout=asyncio.subprocess.PIPE, limit=1024)
    control = Channel(child)
    try:
        await control.read("baseline", 0)
        yield control
        await control.send("finish")
        child.stdin.close()
        require(not await child.stdout.read(1) and await child.wait() == 0, "late reply or failed exit")
    finally:
        if child.returncode is None:
            try:
                child.kill()
            except ProcessLookupError:
                pass
            # Also drain a pipe whose oversized last frame suspended reads.
            await child.communicate()
