# Download session pressure

2026-12-30, macOS arm64, offline native sessions. [Policy and limits](../decisions/session-queue.md).
At `c528d9fa` in debug, the ninth download made no progress after the controlled clock
reached 600 seconds. An open under pressure failed with `Storage(Busy)`, including in
the child process before the first handoff. No time limit was extended.

## Release checks at `80fb2cd8`

One test thread, one run at a time. The two profile tests submitted 23 pieces of
16 KiB each (376,832 logical bytes). Setup, database and metainfo writes are separate.

- [Eight stalled sessions](../../crates/ito-profile/src/playback/tests/completion/pressure.rs).
  The first began at zero, seven others at one second. All stayed through 599.
  At 600 the first yielded. The ninth verified and delivered one whole piece.
  Removing it let the successor run inside its first delay. Seven executions stayed
  unchanged. The replacement retained the original intent, progress and selection.
- [Playing the tenth](../../crates/ito-profile/src/playback/tests/queueing.rs).
  Eight incomplete choices of four files had 1, 3, 3, 2, 3, 3, 3 and 3 pieces.
  The first had a reader. Only the two-piece writer closed. The tenth outranked an
  earlier ninth download, received a piece and delivered it. Exactly eight drivers
  remained. Seven old driver identities survived. After cancellation and making room,
  the replacement rechecked both pieces and delivered both files. Shutdown left
  zero playback bytes and no registrations.
- Three [interruption tests](../../tests/faults/profile/steps/queueing.rs) passed.
  Kill after retirement and after reassignment. Two reopens checked the exact
  bitmap, authorized prefix, unreadable suffix, intent and custody. A changed
  three-byte neighbor invalidated 16,381 selected bytes. Without the lifetime
  mark, eight sealed bindings restarted exactly once. With exit proof, a bound
  ninth task behind eight earlier unsent choices obtained a fresh writer.

## Review probes

In debug before the respective fixes, two failed metainfo reservations left two
bindings outside shutdown. A proven exit at capacity also failed to play.
The last cancelled renewal retained demand until its call returned. An excluded
file retained priority. A duplicate reservation covered the wrong waiting task.
An earlier blocked restart consumed the only offer eligible for playback.
The [claim tests](../../crates/ito-profile/src/coordinator/slots/tests/pressure.rs)
and [ranking tests](../../crates/ito-profile/src/coordinator/queue/tests.rs)
exercise these races, stale intent, bounds across pages, failed file probes and
expiry between ranking and admission. [Clock tests](../../crates/ito-engine/src/drive/queue/tests.rs)
cover increasing partial payload, duplicate and lower samples and the hour cap.

Controlled time checks ranking only. These results give no real peer, cold-cache,
throughput, power-loss, physical ejection or Windows timing result.
