# Commands and admission

## Entry

- [Managed addition](../../crates/ito-profile/src/client/add.rs) resolves the complete original set.
  [Files::add](../../crates/ito-runtime/src/files/add.rs) holds the admission and metainfo permits through source protection and pinning.
  [AddStore](../../crates/ito-ports/src/files/add.rs) and [receipt lookup](../../adapters/ito-sqlite/src/commit/add.rs)
  scope the UUID to one principal. Recheck the winning source tag before returning a sourced receipt.
  Keep one unfinished [internal window](../../adapters/ito-sqlite/src/authority/window.rs) per principal.
  The [preparation](../../crates/ito-runtime/src/files/add/preparation.rs) keeps only charged identities across Busy.
  See [application keys](../decisions/host-task-id.md) and [the checks](../evidence/host-task-id.md).
- [Managed limits](../../crates/ito-profile/src/profile/quota.rs) use the same
  admission before changing [claim limits](../../adapters/ito-sqlite/src/quota.rs).
  Check the limit for new claims through commit. A replay with current
  authorization costs no additional claim. Count removal until release.
- [Task settings](task-management.md), including [upload edits](sharing.md),
  compare each original operand on replay. [Submission](../../crates/ito-profile/src/client/edit/submit.rs)
  resolves an uncertain tracker change by exact replay lookup. Encrypted tracker changes require
  [the attachment](../../crates/ito-runtime/src/service/trackers.rs)
  even for a repeated clear.
  Keep completion, selection, run intent and suspension. The explicit
  recheck owns its version through cancellation or completion.
- [Local changes](../../crates/ito-profile/src/client/intent.rs) validate any supplied version first.
  Resolve an uncertain command under the same grant and request. A matching
  run can signal the [current suspension](../../crates/ito-profile/src/coordinator/parking/retry.rs).
- Port: [acceptance.rs](../../crates/ito-ports/src/acceptance.rs) (`EngineService`, `AcceptanceStore`)
- Runtime: [service.rs](../../crates/ito-runtime/src/service.rs) (`submit`, `receipt`, `task`, `enqueue`)
- New task sessions and successor epochs: [routing.rs](../../crates/ito-runtime/src/routing.rs)
- Planning: [commands/](../../crates/ito-engine/src/commands) with one file per command
- Domain: [task/intent.rs](../../crates/ito-domain/src/task/intent.rs), [task/create.rs](../../crates/ito-domain/src/task/create.rs), [task/remove.rs](../../crates/ito-domain/src/task/remove.rs)
- Storage: [commit/admission.rs](../../adapters/ito-sqlite/src/commit/admission.rs), [commit/receipt.rs](../../adapters/ito-sqlite/src/commit/receipt.rs) (including `selection_receipt`), [authority.rs](../../adapters/ito-sqlite/src/authority.rs)

Independent hosts create file tasks through `Files::create` or `Sources::create` when
trackers are sealed with them, not through `submit`. `Files::select` admits selections.

## Owns

Admission of user intent exactly once per request, receipts, grants per principal,
request windows, output claims and identity reservations.

## Must not break

- A request ID replays its original receipt. The same key with different input is a conflict.
  [SQLite](../../adapters/ito-sqlite/src/commit/acceptance.rs) checks the original content identity on preparation
  and commit. [Source replay](../../crates/ito-runtime/src/files/sources/replay.rs) binds credentials to the winning task.
- Authorization is checked before replay. A revoked grant sees neither commands nor old receipts.
- Only confirmed snapshot races are retried. An unknown commit is resolved by looking up the receipt.
- Pause and removal never erase an outstanding delivery. Removal is final for intent.
- `ControlVersion` advances only for accepted commands, `Revision` for every projection change.
- The claim limit counts removed tasks that still drain. Lowering it never evicts a writer.
- `Service::per_task` and `Files::per_task` use the reserved task ID as the instance.
  Replay never assigns a new session. A pending dispatch keeps its durable registration.

## Tests

- Decision tables: `crates/ito-engine/src/commands/<command>/tests.rs`
- Contracts: [acceptance.rs](../../tests/contracts/acceptance.rs), [allocation.rs](../../tests/contracts/allocation.rs), [authority.rs](../../tests/contracts/authority.rs), [commit.rs](../../tests/contracts/commit.rs), [intent.rs](../../tests/contracts/intent.rs)
- Crash: [atomicity.rs](../../tests/faults/atomicity.rs), [lost_reply.rs](../../tests/faults/lost_reply.rs)
- Sessions: [instance isolation](../../tests/contracts/limits/instances.rs), [managed files](../../tests/contracts/files/identity.rs), [ready after a kill](../../tests/faults/restart/outcomes.rs)
