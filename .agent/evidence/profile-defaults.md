# Profile defaults under interruption

2026-12-30, macOS arm64 debug, starting at d3ce154f.
[Resolver](../decisions/system-dns.md) and [key publication](../decisions/managed-keys.md).

## Name resolution

- The client turned a pending query into Unavailable. The private slot
  got Deferred(9s) on its next turn. Preserve a pre-contact Busy and the
  prior minimum. Four [transport tests](../../adapters/ito-tracker/src/tests.rs)
  and 22 discovery contracts including [private failures](../../tests/contracts/selection/discovery/private.rs)
  passed. Both proxy setup orders suppressed the direct resolver.
- A worker still returned Busy at 45 seconds, a negative answer expired
  before a return at 256 seconds and 17 system IPv4 answers returned Limit.
  All three now report a temporary outage. Six [controlled tests](../../crates/ito-profile/src/resolver/tests.rs)
  cover 16 and 17 answers, the 2,048 entry limit, expiry and new opens.
  During a [managed stall](../../crates/ito-profile/src/resolver/tests/managed.rs)
  a second task reported failure. The first task released, the profile closed
  and a new one opened before the first answer. No answer crossed the open.
  No public network, system DNS traffic or end-to-end latency claim.

## Key ownership

- On creation the [provider](../../tests/contracts/libtorrent/profile/keys.rs)
  reported slots already written. The new interface initially lacked
  rotate_key and required an external version. A revoked grant, an empty list
  and reading a receipt never initialize a key. Six ordinary [pin tests](../../tests/contracts/selection/admission/add.rs)
  continue to pass. Close waits for admitted rotation and addition. Revocation
  during the first insertion or a later load still prevents file allocation.
- Sixteen [credential contracts](../../tests/contracts/libtorrent/profile/keys/rotation.rs)
  and [process tests](../../tests/faults/profile/add/rotation.rs) passed.
  Killed after first replay insertion, after reservation, after inserting the
  candidate and after publication. Four further kills cover encryption,
  application delivery, release and restore. A lost insertion reply left an
  unused slot. Old ciphertext remained byte-identical. No fallback to an
  unprotected task on a missing key. Before the restore fix an older backup
  actually created another replay key. Now the old slot must be returned.
- [SQLite](../../adapters/ito-sqlite/src/keys/tests.rs) and [v16](../../adapters/ito-sqlite/src/open/tests/upgrades/v16.rs).
  The upgrade initially lacked source_keys. A changed row after publication
  and a ciphertext without its header were accepted. Both must fail closed.
  27 targeted tests passed including two process kills, two subsequent opens,
  rollback, metadata and released headers. Only one of eight competing
  reservations published. Both documentation examples and 44 digests passed.

## Withdrawal during a failed lookup

The [resolver](../../adapters/ito-tracker/src/tests/withdrawal.rs) and
[vault](../../adapters/ito-credentials/src/tests/trackers.rs) lost their grant
inside a controlled lookup. The original errors were `Unavailable` and
`KeyUnavailable`. Both now return `Cancelled`. With a live grant the same
fixtures retain the original errors, including separate public and private
outcomes for pending, unavailable, oversized, empty and non-public answers.
Five tracker tests, three credential tests and the SOCKS loopback withdrawal
test passed on macOS arm64 in debug. No live DNS or key store was used.

During [managed authentication](../../crates/ito-profile/src/announce/tests/authorization.rs)
two new grants superseded a refusal and a success. The next caller originally
saw `Failed(Keys)`. With no authenticated protocol it now sees `Off`. A current
refusal still reports `Failed(Keys)`. Unlocking resumes discovery, and shutdown
is clean. Fifteen focused native debug tests passed with local providers.

## Platform scope

Linux arm64 in an isolated network. The [default collection](../../adapters/ito-credentials/src/linux/tests.rs)
accepted a private session directory and rejected an alias, missing directory
and shared path without opening a lock or contacting Secret Service.
Android arm64 tracker and credential tests cross-checked with Clippy using
freestanding Clang headers for ring. iOS arm64 simulator libraries cross-checked.
These are adapter checks only. No Android installation, VM invocation, real
account, device, power loss or Windows runtime in these probes.

Quiet macOS arm64 release at a8ee7075, one test thread. All six
resolver probes and sixteen managed key and process contracts passed.
With the first insertion, 128 synthetic sources and 256 files, one
paused addition took 1,145 ms. Replaying took 2.02 ms. No transfer.
One sample with a process-local vault, no system key service timing.
