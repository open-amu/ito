# Commands and admission

## Entry

- Managed client: [client.rs](../../crates/ito-profile/src/client.rs) and [request.rs](../../crates/ito-profile/src/client/request.rs). Persist the opaque request bytes with the operation. Decoding reconstructs the original window without renewing the grant.
- Port: [acceptance.rs](../../crates/ito-ports/src/acceptance.rs) (`EngineService`, `AcceptanceStore`)
- Runtime: [service.rs](../../crates/ito-runtime/src/service.rs) (`submit`, `receipt`, `task`, `enqueue`)
- New task sessions and successor epochs: [routing.rs](../../crates/ito-runtime/src/routing.rs)
- Planning: [commands/](../../crates/ito-engine/src/commands) with one file per command
- Domain: [task/intent.rs](../../crates/ito-domain/src/task/intent.rs), [task/create.rs](../../crates/ito-domain/src/task/create.rs), [task/remove.rs](../../crates/ito-domain/src/task/remove.rs)
- Storage: [commit/admission.rs](../../adapters/ito-sqlite/src/commit/admission.rs), [commit/receipt.rs](../../adapters/ito-sqlite/src/commit/receipt.rs) (including `selection_receipt`), [authority.rs](../../adapters/ito-sqlite/src/authority.rs)

Tasks that own files are created through `Files::create`, or `Sources::create` when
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
