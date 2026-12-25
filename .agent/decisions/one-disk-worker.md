# One disk worker

**Decision.** One serial native worker per session writes and hashes. No second hash thread, and the download is
throttled at 64 queued jobs as upstream does.

**Why.** With files in memory the download reaches the rate limit of the test before the worker is saturated. On a
real disk the limit was the cost of scattered writes, not hashing. Fixing writeback raised the rate from 654 to
1,000 MiB/s with the same single worker.

**Also kept.** Pieces longer than 1 MiB read the next part while hashing the previous one, on the same worker.

**Rejected.** A higher throttle level did not make downloads faster. A separate hash thread was not built, because
no measurement shows hashing as the limit.

**Open again when** the judged throughput comparison misses 95%, and a profile shows hashing as the limit.

Numbers: [download-and-writeback](../evidence/download-and-writeback.md), [hashing](../evidence/hashing.md). Code:
[disk/jobs.hpp](../../native/ito-lt-sys/cpp/disk/jobs.hpp).
