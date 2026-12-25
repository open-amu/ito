# Reuse of a playback authorization

**Decision.** The store keeps the last successful playback decision of an open profile. It may answer the next
check without running the queries again when all of these hold in the same read snapshot:

- the writer generation is even and unchanged (odd means that a job is running);
- `PRAGMA main.data_version` on that same connection is unchanged;
- caller scope, task, selection and file are identical.

**Why.** A read checks permission before and after each delivery. For small pieces these queries cost more than
hashing. Reuse lowered the p95 of 16 KiB reads from about 170 to about 107 µs.

**What it does not do.** Nothing negative is remembered. The decision grants no file, piece or physical right.
Reopening starts empty. An unknown, changed or exhausted version falls back to the full check.

**Not enough on its own.** `data_version` alone: it does not cover jobs that are still running, failed writes, lost
acknowledgements or deferred cleanup. The writer generation does.

**Open again when** several readers per profile are common. There is one entry, so they displace each other.

Code: [playback/decision.rs](../../adapters/ito-sqlite/src/playback/decision.rs),
[writer/generation.rs](../../adapters/ito-sqlite/src/writer/generation.rs). Merged as `76f0114`.
