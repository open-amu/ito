# Portable names and file progress

2026-12-30. Code 4c4a8123, macOS arm64. The tests use local data. No public
swarm, physical device, power cut, cold cache or cross-platform timing claim.

## Release diagnostics

Native release, one thread, no concurrent build. All seven
[listing](../../crates/ito-profile/src/client/names.rs) and
[replay](../../crates/ito-profile/src/subscription/tests/replay.rs) cases passed.

- 8,192 one-byte files. A shared 231-byte directory, a 255-byte title,
  2,179,409 envelope bytes and 1,966,080 relative spelling bytes. All IDs,
  names, lengths and unselected states matched. No transfer or writer.
  Single readings of 34.0 ms to parse, 139.0 ms for the original create
  including name extraction, and 11.4 ms to list. No speed target.
- 16 full lists of 65 tasks, every title checked. All four temporary credits
  and all 16 subscriptions returned. The durable projection was 120 bytes,
  status 104 bytes and the managed row 480 bytes. Four 1 MiB credits can
  hold 8,738 rows by arithmetic. [Exact fill and overflow](../../crates/ito-runtime/src/watch/subscription/reservation/pages/tests.rs)
  covered that width. A maximum changed vector takes 522,240 inline bytes.
  [The compile-time bound](../../crates/ito-profile/src/subscription/polling.rs)
  also charges the scan, statuses and the 64-title join. These are layout
  bounds, excluding host-retained results, allocator overhead and database cache.

## Adversarial checks

- [Real native layouts](../../tests/contracts/libtorrent/sources/metainfo/names.rs)
  included a five-slot v2 tree and a four-slot hybrid with different empty
  and padding positions. Both yielded payloads 1, 3 and 4, with the middle
  one empty. The 8,193rd slot was refused. Missing required layers prevented
  managed parsing. Canonical labels changed neither content nor privacy.
- [14 cleaner tests](../../drivers/ito-libtorrent/src/sources/names/tests.rs)
  covered old encodings, a decoder boundary, suffix width changes, exact
  length, decomposition and repeated siblings. Native rejection of invalid
  layouts still precedes cleaning, including nameless v1 single files.
- [Storage faults](../../adapters/ito-sqlite/src/commit/tests/sources/metainfo/names.rs)
  included a suppressed row, append after acceptance, missing row, same-length
  name substitution and changed size. Replays kept the first title. The
  [v16 upgrade](../../adapters/ito-sqlite/src/open/tests/upgrades/v16.rs)
  invented no names. A kill after [delivery](../../tests/faults/profile/subscription.rs)
  preserved the title and pending choice on both reopens.
- After the [kill and changed tail](../../tests/faults/profile/steps/completion.rs)
  only 16,381 of the first 16,384 verified bytes belonged to the selected
  file. With the good tail all 16,384 file bytes matched, against 16,391
  logical bytes. [Handoff](../../adapters/ito-sqlite/src/checkpoint/tests/retirement/files.rs)
  covered refusal, replacement, a damaged head and repeated inheritance.
