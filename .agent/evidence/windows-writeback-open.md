# Windows writeback handle cost

After 8 MiB of new writes, removing `FILE_READ_DATA` cut the owner's median cost of
opening, verifying, locking and closing a writeback handle by about 94% in both rounds.
Keep one cached handle. The [single-file playback runs](windows-engine-writeback.md)
reused one open and could not expose this cost on file changes.

## Method

On 2026-12-27 UTC an isolated archive of `2e047f1` ran on the [Windows candidate](windows-host.md#environment).
Local NTFS, ordinary user, AC power, Defender real-time protection enabled, no cache
purge, competing build or download. Rust 1.99.1, MSVC x64 Release and uv Python.
The timing hooks were confined to the archive.

Use the [paired audit method](windows-audit-open.md#method) with 64 pairs per round.
In each round create a fresh sparse payload and keep its original writer pin live.
For each pair write 512 new sequential 16 KiB blocks through `Pin::write_at`. This
keeps the normal 4 MiB and 250 ms audit limits. Call the two reopens directly in
place of scheduling the worker, so it cannot open or flush ahead of the pair.
Alternate AB and BA, starting round two with BA. Each arm opens the same file and
closes it before the next open. After each round the owner flushes and audits the
pins, verifies the exact file size and reads back every byte. Total 1 GiB, no retries.

- Both arms run [the same reopen](../../adapters/ito-fs/src/pin.rs) with the container
  check, privacy checks, stamp comparison, identity check and shared member lock.
  A uses `Positioned`, B uses `Writeback`. Both [request](../../adapters/ito-winfs-sys/src/open/native.rs)
  `READ_CONTROL | FILE_READ_ATTRIBUTES | FILE_WRITE_DATA | SYNCHRONIZE`. Only A adds
  `FILE_READ_DATA`. The stamp stream retains its separate read access.
- No sync inside a timed pair. A separate [adapter test](../../adapters/ito-fs/src/write_handle/tests/writeback.rs)
  exercises real sync on B and verifies that payload and boundary data reads on B
  fail while the original pins can still read. This is a result for the tested NTFS
  implementation. The [Win32 flush documentation](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-flushfilebuffers)
  describes generic write access. The [native rights](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-zwcreatefile)
  used here are narrower.
- Require both the leaf and full owner medians to fall by at least half per round.
  Treat a paired interval containing 0.5 as undecided. Close is a separate observation
  included in owner time. No independent cutoff applies to close.

## Results

Median / nearest-rank p95 in microseconds. Each cell has 64 observations. Leaf is the
payload `NtCreateFile` inside the verified open. Close measures `drop(file)`. Owner
is open through close for each observation. Medians of the parts need not add up.

| Interval | Round 1 A | Round 1 B | Round 2 A | Round 2 B |
|---|---:|---:|---:|---:|
| Leaf | 9,564.60 / 11,444.20 | 11.80 / 13.80 | 9,589.35 / 11,122.50 | 12.00 / 17.90 |
| Verified open | 10,378.35 / 12,097.20 | 549.80 / 935.80 | 10,297.80 / 11,776.30 | 590.35 / 1,159.90 |
| Close | 50.55 / 57.30 | 14.30 / 31.90 | 47.80 / 78.30 | 15.30 / 30.00 |
| Owner | 10,415.75 / 12,139.80 | 575.00 / 941.70 | 10,363.00 / 11,813.60 | 617.90 / 1,165.40 |

B/A divides medians. The central 95% intervals use 4,096 resamples of 32 adjacent
two-pair blocks per round, retaining both orders in each block, Python 3.13 seed 72.
The last columns split owner medians by order, 32 samples per arm in each position.

| Round | Leaf B/A (interval) | Owner B/A (interval) | First A / B µs | Second A / B µs |
|---|---|---|---|---|
| 1 | 0.00123 (0.00115–0.00133) | 0.0552 (0.0513–0.0601) | 10,691.35 / 558.85 | 9,968.15 / 696.75 |
| 2 | 0.00125 (0.00120–0.00147) | 0.0596 (0.0562–0.0625) | 10,508.00 / 563.45 | 10,328.20 / 866.70 |

Both orders favor B. This isolates the cost of a cache miss on one volume. It cannot
predict the frequency of handle switches, the cost of waiting for a previous flush
on slower storage, or dirty data spread across [many files](../../docs/plans/windows-port.md).

## Receipt

[256 JSON lines](https://github.com/open-amu/ito/pull/74#issuecomment-8110605736), one LF after each, SHA-256
`e8316801625596e0d9d72a065a09982f1bf647869951bdfee8e259204deab69c`.
The first offline summary failed on a misspelled variable after both rounds had
passed verification. The corrected summary used the saved records unchanged.
