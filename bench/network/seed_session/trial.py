"""A failed check keeps the read-only role closed. Print only aggregate evidence."""

import asyncio
import hashlib
import json
from statistics import median
import sys

from .comparison import decide, p95, require
from .isolation import isolation
from .mixed import arm


def emit(kind, results):
    print(kind, json.dumps(results, sort_keys=True, allow_nan=False), flush=True)


async def trial(binary, mode):
    if mode == "isolation":
        async with asyncio.timeout(120):
            emit("isolation", await isolation(binary))
        return

    require(mode == "paired", "unexpected experiment")
    pairs = []
    for index in range(10):
        group = []
        for enabled in (bool(index % 2), not index % 2):
            row = await arm(binary, enabled)
            group.append(row)
            emit("arm", dict(pair=index, **row))
        pairs.append(group)
    decision = decide(pairs)
    for enabled in (False, True):
        rows = [arm for pair in pairs for arm in pair if arm["seeding"] == enabled]
        summary = {}
        for key in ("cpu_s_gib", "logical", "writes", "upload_bytes", "active_waves", "cancels", "repeats"):
            values = [r[key] for r in rows]
            summary[key] = dict(p50=median(values), p95=p95(values), total=sum(values))
        emit("on" if enabled else "off", summary)
    raw = json.dumps(pairs, sort_keys=True, allow_nan=False).encode()
    emit("comparison", dict(decision, digest=hashlib.sha256(raw).hexdigest()))


if __name__ == "__main__":
    asyncio.run(trial(*sys.argv[1:]))
