# Unreadable pieces and refused uploads

2026-12-28. The starting point was `56adbc73`. The checks used local files, synthetic
pieces and isolated peers. No physical disk was damaged or disconnected.

- A [reader open](../../crates/ito-profile/src/coordinator/slots/tests/reader.rs)
  returned `Some(Storage(Busy))` after the third damaged handoff, with missing or refused
  metainfo and after worker loss. The same error occurred after rejected dispatch or when
  exit proof was unavailable. At `9e1132bb` these opens return `Some(Storage(StalePlan))`
  without adding demand. Timed retries, long checks and a late heartbeat still allow waiting.
- The [short read](../../crates/ito-profile/src/playback/tests/completion/readback/unreadable.rs)
  preserved the original file identity and the caller's buffer. The third handoff formerly
  started another writer and reported `Blocked(NetworkConfirmation)`. At `cdcc8891` it
  reports `Blocked(Damaged)`, retains the claim without a writer and resumes on new intent.
  [Native hash tests](../../drivers/ito-libtorrent/src/backend/transfer/selection/tests/ordinary/unreadable.rs)
  also cover a returning volume, a displaced member during the probe and shutdown before observation.
- In a separate Linux arm64 build the positional read adapter returned `EIO` on every read
  of the 16 KiB payload. Each submission supplied the correct piece without a playback reader.
  The original code started a fourth writer. With the production code at `21aa7cfa`, the
  first two replacements took 1.10 s and 2.11 s including handoff. The third handoff
  stopped without a writer. The [clock tests](../../crates/ito-profile/src/coordinator/parking/tests.rs)
  check the delay independently of scheduling.
- An [encrypted peer](../../tests/contracts/libtorrent_peer/swarm/damage.rs) received no
  bytes after a refusal but `upload_fault` was true. The native contract failed with
  `refused upload diagnosed corruption`. At `21aa7cfa`, an extra hard link, a moved
  payload and a moved root each revoke the grant without losing possession or changing
  the task. Restoring the original requires a new grant. Persistent short reads and
  changed bytes still require verification. The managed client has no upload setting.
- The first failing Linux probe also ended with signal 11 after its assertion failed.
  Explicit close before asserting reproduced the fourth writer without the signal.
  Three runs at `21aa7cfa` dropped the host directly after the third failure and exited
  normally. They do not establish the cause of the earlier signal.

Both workspaces passed formatting, document checks and migration digests on each commit.
Each batch compiled the native contracts and passed the focused tests on Linux arm64.
On macOS arm64 the default suite passed 1,436 Rust tests. The native run passed 652
Rust tests and 18 CTest cases. The driver rerun passed 167 tests including the added
[probe buffer test](../../drivers/ito-libtorrent/src/disk/tests/transfers.rs).
Isolated unshaped Linux networking verified 25 tests and 13 HTTPS scenarios.
The Linux arm64 AddressSanitizer run passed 683 Rust tests and 18 CTest cases.
Both native runs used the same production sources, before the standalone probe test was added.
