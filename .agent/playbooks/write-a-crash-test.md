# Write a crash test

Use one when a claim is about what survives the death of a process. Dropping a value or
returning early is not a crash.

## Choose the place

| What dies | Real driver needed | Put it in |
|---|---|---|
| Host only, simulated writer | no | `tests/faults/restart/`, `managed/`, `lost_reply.rs` |
| Host, writer survives | yes | `tests/faults/lost_writer/` |
| Host and writer together | yes | `tests/faults/checkpoint/` when the checkpoint is sealed and settled, `tests/faults/offline/` when something was unanswered |
| A migration, backup or restore | no | `adapters/ito-sqlite/src/open/tests/interruption.rs` |

Real driver tests are compiled into the `libtorrent` and `libtorrent_peer` targets by `#[path]`
modules. Only a new top-level target needs an entry in [Cargo.toml](../../tests/Cargo.toml).

## Shape

1. The parent starts the current test binary again with `--exact <test name>` and an
   environment variable that selects the child role and its directory.
2. The child brings the system to the exact state, prints one marker line, flushes, and blocks
   reading stdin.
3. The parent waits for the marker, then calls `kill_at_barrier` from
   [crash.rs](../../tests/src/crash.rs). Keep stdin open until the child dies. Check SIGKILL on Unix.
   On Windows require exit code 1, drain stdout to EOF and reject any normal exit frame.
   A broken reader cannot prove EOF. Use `reap` for cleanup only.
4. The parent reopens the store as a new host and asserts the durable state first, then the
   recovery, then that a second reopen gives the same answer. Only after a confirmed kill
   may Windows retry `Busy` until the deadline. Use `reopen_after_kill`,
   `register_after_kill` or `drain_after_kill`. A live owner must still block immediately.

[offline/creation.rs](../../tests/faults/offline/creation.rs) is a complete example with the real driver.

## Check these

- The marker is printed after the state is durable, not before.
- A negative case exists: a missing, wrong or busy proof changes nothing.
- User files are compared byte for byte, and one damaged piece is included if data is rechecked.
- A late reply from the old writer stays isolated.
- No fixed sleep. Wait for a condition with a deadline.
- No `#[ignore]`, no public network, only synthetic data (Q rules in
  [tests-and-tooling](../rules/tests-and-tooling.md)).
