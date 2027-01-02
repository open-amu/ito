# Rechecking a completed selection

Native debug on macOS arm64, 2026-12-31 UTC, changes based on 7d365c30.
Temporary local profiles, real SQLite commits and filesystem pins, offline piece submissions.
See [the worker path](../map/playback.md#rechecking-a-sealed-selection).
Run the `ito-profile` native library tests matching
`playback::tests::completion::direct::recheck::` with one test thread.
The initial eleven cases passed alongside ten existing direct playback, queueing and worker tests.
[Publication under displaced pins](requested-recheck.md) adds a twelfth case.

## Admission and progress

- On 7d365c30 [checking a retired completion](../../crates/ito-profile/src/playback/tests/completion/direct/recheck.rs)
  failed at the call with `Storage(InvalidPlan)`. With eight incomplete downloads running,
  all eight original driver instances now survive. The checked task keeps its execution,
  selection and seal without a writer. Its revision advances once for acceptance and once
  for completion. Only acceptance advances the control version.
- A paused live completion retired its original writer before the first direct result.
  A choice containing only an empty file waited for one of eight occupied direct places.
  On admission the group was pinned with zero bytes to check. Repeating a pending command
  returned the original control version.
- [Eight unpolled windows](../../crates/ito-profile/src/playback/tests/completion/direct/recheck/capacity.rs)
  held all 64 MiB of delivery credits. The first probe found a new worker on each refusal.
  With capacity reported to the host, releasing one 8 MiB window let the same worker check
  the sealed file. All delivery credits were available after shutdown. These are scheduler
  charges. No bytes were requested from peers.

## Files and authority

- [Three chosen files out of four](../../crates/ito-profile/src/playback/tests/completion/direct/recheck/cache.rs)
  covered 49,152 logical bytes. A reader joined after the first 16,384 bytes, read the
  last file using the same worker and left its verified piece in the shared cache. Truncating
  that file by one byte before the last check still withdrew completion. The paused task
  retained its execution and had no writer after reopen. With running intent a changed
  piece admitted a repair picker and one offline submission restored the original file.
- [Interruptions after hashing](../../crates/ito-profile/src/playback/tests/completion/direct/recheck/interruption.rs)
  covered pause, another pause while already paused, removal, revocation and shutdown.
  Removal waited for physical release. Revocation kept the request pending. A changed
  file was caught after a fresh grant. Shutdown with zero wait reported a timeout and
  a second call completed. A change while closed was caught on reopen.
- [Moving an open file](../../crates/ito-profile/src/playback/tests/completion/direct/recheck/missing.rs)
  on Unix just before requesting a check initially gave `Storage(Unauthorized)`.
  One command now retires the old writer and creates an empty replacement while paused.
  In a separate case with the writer already stopped, another file occupied the old
  name. Both the moved original and the unrelated file survived replacement and reopen.

These cases cover orderly interruption. They do not simulate power loss, physical media
removal, concurrent changes to every checked byte, external peers or another operating system.

## Renewal between sweep and admission

2027-01-02, base ea886e44. Native Linux ext4 replay in run 53270758506 failed
with `audit: Storage(Unauthorized)` after a paused request survived shutdown.
The job did not record the thread order. On macOS arm64 native debug the
[ordered regression](../../crates/ito-profile/src/playback/tests/completion/direct/recheck/interruption.rs)
reproduced the same result at the same lookup. Stop the coordinator after its
sweep, renew the grant, run the old check to exit, then resume admission.
On the base the new call harvested the old refusal and the coordinator
failed the entire profile. The scan would have discarded the same refusal.

With shared retirement the old client is still denied, the duplicate request
keeps its version and the renewed check commits exactly one revision. The
task stays paused and writerless. The media ledger returns to zero after
physical release. Terminal store failures and panics still prevent replacement.
The 21 direct recheck, worker and exit cases passed. The original shutdown
case and forced order each passed 20 consecutive runs with one test thread.
