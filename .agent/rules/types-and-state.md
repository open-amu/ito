# Types, invariants and state changes

## Types

- **T1 must** Each identity has its own newtype around `NonZeroU64`. Constructors
  reject zero and out-of-range values. An external `HostTaskId` keeps the
  application's 16 UUID bytes in full. It is never an engine identity. [test]
- **T2 must** Types with invariants have private fields and come only from a
  verified constructor or transition. Prove it with a `compile_fail` doctest plus
  one that compiles, because stable rustdoc does not check error codes. [test]
- **T3 must** Model state machines as enums. Data that is valid in one state lives in
  that variant, as in [Delivery](../../crates/ito-domain/src/task/writers/delivery.rs).
  Never encode one state machine as an enum plus several `Option` or `bool` fields. [review]
- **T4 must** Do not store what can be derived. `Creation` derives from delivery and
  intent, freezing from `is_frozen()`. [review]
- **T5 must** Every invariant has one owner. Callers use the owner's queries, for
  example `task.writers().bindings()`, and never assemble sets or infer counts. [review]
- **T6 must** Collections that take part in equality have a canonical order, for
  example sorted by ID, shared as `Arc<[T]>`. Snapshot equality must not depend on
  discovery order. [test]
- **T7 should** Only small values are `Copy`. Snapshots and aggregates are `Clone`. [review]
- **T8 must** Transitions take `&self` and return `Result<Self, DomainError>`. A
  failure leaves the input unchanged. [test]
- **T9 must** Ranges are half-open, `[start, end)`. Use `checked_*` for sums and
  products. Overflow is an error, never a wrap. [test]
- **T10 must** While rebuilding a snapshot, treat durable facts that no legal
  transition can produce as corruption. Never repair them and continue. [test]

## State changes and writes

- **W1 must** Durable state changes only through
  [CommitPlan](../../crates/ito-ports/src/store/plan.rs). The store rechecks the full
  snapshot and the actual claim with `matches` inside the write transaction and
  returns `StalePlan` on any difference. [test]
- **W2 must** `Revision` advances once per durable projection change,
  `ControlVersion` once per accepted user command. Replaying the same evidence
  produces no plan and changes no version. [test]
- **W3 must** A new `Write` variant completes all of the following in one PR. [test]
  1. List its allowed entries with an exhaustive match in
     [Write::authorized_by](../../crates/ito-ports/src/store/plan/authority.rs).
  2. Pass through `CheckedWrite` at the matching storage entry.
  3. Add the event kind, including the `CHECK` in its migration.
  4. Write the projection, stop targets and inventory key.
  5. Extend the rebuild path so a restart yields the same snapshot.
  6. Add positive and negative cases to the
     [port matrix](../../crates/ito-ports/tests/commit_plan/authority.rs) and the
     [cross-entry transaction tests](../../adapters/ito-sqlite/src/commit/tests/authority.rs).
- **W4 must not** Let a caller declare the authority of its plan. The transaction
  derives it from the operation being executed. [test]
- **W5 must** Plan outside the transaction. Inside, only recheck and write. Never plan
  or call a driver there. [review]
- **W6 must** Define four outcomes for every state change: success, reread after a
  conflict, unknown result, handling after a restart. [test]
