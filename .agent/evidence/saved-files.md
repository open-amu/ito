# Visible payloads

2026-12-30. Local macOS arm64. Tests use separate private directories.
The [decision](../decisions/saved-files.md) covers compatibility and rollback.

## Regressions

- On b1c6e22d a missing root returned `Storage(Unavailable)`. Selecting one file
  did not create the expected suffixed directory. Both [contracts](../../tests/contracts/libtorrent/profile/saved.rs)
  pass with exclusive allocation. An old root fails before any change to the
  database, lifetime record or ownership file.
- Dropping the seal left an apparently unused root. A parent flush could
  precede the first read of a new directory. [Hold the first pin](../../adapters/ito-fs/src/os/unix/lineage.rs)
  across the flush. Recheck the root stamp and reject nested registration.
- A legal stem lost a space, two nested choices used separate suffixes,
  and a different logical directory reused one of them. Retain the stem
  and verify the [logical component](../../adapters/ito-fs/src/stamp.rs) on reuse.
  A one-byte leaf at the full 1,024-byte path limit now survives a collision.
  A vacated `b(1)` no longer causes an unavailable selection on a later choice.
- A [listing](../../adapters/ito-fs/src/container/saved/tests/search.rs)
  containing five moved objects in two directories used five cursors. It now
  uses two. A normal pin uses none. The last entry in the 4,096 budget,
  the first beyond it and a copied or reused identity are covered separately.
  A decomposed spelling exceeding 255 component or 1,024 path bytes requires
  exact canonical equivalence and a verified original on macOS.
- [Complete inventory](../../adapters/ito-fs/src/container/saved/tests/search/complete.rs)
  allowed replacements after a rename from 1,024 to 1,025 relative bytes,
  a hidden rename and a second hard link. All three now stop the group before
  creation. A reused number with another member's stamp still permits replacing
  only the missing member. Stamp read failures do not establish a mismatch.
  Saved-file and Unix adapter tests passed on macOS arm64 (44) and Linux
  arm64 (42). The Windows case renames from 259 to 260 visible UTF-16 units.
- A displaced member never came back after either one or two reopens.
  [Store probes](../../adapters/ito-sqlite/src/commit/tests/sources/metainfo/names/saved/displaced.rs)
  cover a superseding choice, refusal by the driver, lost dispatch reply and
  deletion of the entire inherited group after event pruning. No extra command.
  [Kill tests](../../tests/faults/profile/saved.rs) retain a renamed file during
  direct reading and the exact refusal before or after orderly retirement.
  Two reopens each preserve claims, receipts and foreign replacements at the original spellings.
- The 256-member picker undercounted path copies by 522,240 bytes. Two
  admission snapshots also reserve up to 524,288 bytes for prior names.
  [The maximum selection](../../crates/ito-profile/src/client/names.rs)
  lists all renamed members and rejects a 257th before creating a directory.
  A long run of separators no longer multiplies the output prefix.
- A 1,024-byte relative spelling passed the file pin but macOS rejected
  an external read with OS error 63. [Absolute path tests](../../adapters/ito-fs/src/container/saved/tests/absolute.rs)
  now open both a UTF-8 name and its suffixed sibling at exactly 1,023 bytes.
  They cover expanded aliases, repeated separators, decomposition and a
  root with only ten bytes left. [Managed reopening](../../crates/ito-profile/src/client/names.rs)
  previously advertised an unusable path after a move. Only that spelling is
  now absent. Both original identities survive and the bytes are intact
  after return. Local debug checks passed 28 filesystem tests and one
  managed test. At e73de50c on Linux arm64 Btrfs, 25 debug cases
  passed including the 4,095-byte boundary. No external network.
  Windows x64 adapter Clippy passed with warnings denied on a cross build.

## Release check

2026-12-30 at 4822680f, macOS arm64, one test thread, no other builds.
A paused torrent with 257 payloads rejected the full set before allocation.
Selecting 256 took 1,188 ms. Listing after renaming all 256 in one directory
took 19.6 ms. All original files matched and replay allocated nothing.
Single observations, including ordinary filesystem and database work.
Nine contracts passed, including both forced termination cases and recovery
on the second reopen. All 411 SQLite unit tests passed on the fixed debug build.

## Scope

Cross-compilation checks Rust types for Windows x64 and Linux arm64.
No physical Windows or HFS+ run, real ejection, power cut, public download,
memory-residency or throughput claim. An arbitrary change after a listing
can invalidate a path before a separate player opens it.
