"""Keep receipt handling off the event loop that paces all eight sources."""

import asyncio
from pathlib import Path
import sys

from .comparison import require
from .receivers import Receivers


async def line():
    data = await asyncio.to_thread(sys.stdin.buffer.readline, 32)
    require(data.endswith(b"\n"), "missing wave command")
    return data[:-1]


async def serve(root):
    async with Receivers(root, 100) as peers:
        print("baseline", flush=True)
        require(await line() == b"listen", "missing listener")
        print("listen", peers.port, flush=True)
        block = 0
        while (command := await line()) == b"wave":
            await peers.request(range(100), block)
            stamps = await peers.receive(range(100), block)
            print("wave", min(stamps.values()), max(stamps.values()), flush=True)
            block ^= 1
        require(command == b"finish", "unfinished uploads")
        for i in range(100):
            await peers.closed(i)


if __name__ == "__main__":
    asyncio.run(serve(Path(sys.argv[1])))
