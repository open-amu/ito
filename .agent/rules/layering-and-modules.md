# Layering and modules

## Layers

| Layer | May contain | Must not contain |
|---|---|---|
| `ito-domain` | IDs, value types, transitions, derived verdicts | I/O, reading time, allocating IDs, SQL, `std`, third-party crates |
| `ito-ports` | Port traits and values grouped by use case, shared plans, session lookup, clocks | Planning policy, adapter types, `std` |
| `ito-engine` | Planning and reconciliation: facts in, plan or verdict out | Store connections, threads, driver calls, `std` |
| `ito-runtime` | Use case entries: read, plan, commit, call the driver | SQL, native types, concrete adapters |
| `ito-profile` | Assemble runtime entries, adapters and driver sessions for one managed profile | SQL, native bridge calls, independent planning policy |
| Language adapters | Link the managed profile and convert values | A second facade, retries, task policy or access to the store |
| Storage adapters | Transactions, migrations, durable mapping, authority checks per entry | Planning functions, driver calls |
| Drivers and native bridge | Driver calls, evidence normalization, FFI and memory ownership | Writes to task tables, decisions about intent |

- **A1 must** Internal dependencies stay within
  [architecture.json](../../tools/architecture/architecture.json). A policy change
  explains itself in the same PR and adds a negative test. [tool]
  Only `ito-profile` may read the [local network survey](../decisions/interface-observation.md).
  `ito-credentials` may depend on `ito-tracker` so that a decrypted endpoint goes
  straight to the restricted client. Never hand plaintext to the runtime, the
  store or a driver through a generic callback.
- **A2 must not** Add third-party dependencies to `ito-domain`, `ito-ports`,
  `ito-engine` or `ito-runtime`. The first three stay `#![no_std]`. [review]
- **A3 must** Ports are grouped by use case. Each module holds the driver trait,
  storage trait and values of its use case. Only truly shared contracts belong in
  `store`, `session`, `clock` or `identity`. [review]
- **A4 must** Each use case has one runtime entry type that matches its port. The
  list is in [the map overview](../map/overview.md). Find the owning use case
  before adding an ability, and never squeeze it into another entry. [review]
- **A5 must** Pass dependencies explicitly at construction: stores, `History`,
  `DriverResolver`, clocks. No global mutable state, service locators or
  catch-all contexts. [review]
- **A6 should** Use traits only for real replacement boundaries: storage, drivers,
  clocks, file systems, surveys. Internal algorithms use concrete types. [review]

## Modules and files

- **M1 must** Every Rust source file starts with `//!`: one or two sentences on the
  constraint it maintains or the decision it owns. Say why, do not restate the
  contents. [tool for presence, review for meaning]
- **M2 must** Use `foo.rs` plus `foo/`, never `mod.rs`. The parent keeps a main flow
  that reads top to bottom. Children handle local rules. [tool, review]
- **M3 should** Keep non-test files within 200 lines. Above 300 lines, split the
  file or justify it in the PR. Split by business rule, never by "types,
  functions, constants". [tool prints sizes, review]
- **M4 must not** Use container names such as `utils`, `common`, `helpers`, `misc`
  or `manager`. Code without a home means the boundary is still unclear. [review]
- **M5 must** A use case has the same module name in every layer, so one path reads
  port → runtime entry → planning → domain rule → storage transaction. [review]
- **M6 must** One command, one entry: `commands/<command>.rs`, with its decision
  table tests in `commands/<command>/tests.rs`. [review]
- **M7 must** Private by default. Siblings share through `pub(super)` or
  `pub(in path)`, a crate through `pub(crate)`. `pub` is for real callers and is
  exported explicitly in `lib.rs`. [tool: `unreachable_pub`]
- **M8 must** Only the defining module and its children touch a type's private
  fields. When several files need the same fields, extract a value object and move
  the invariants with it, as [Writers](../../crates/ito-domain/src/task/writers.rs)
  and [Phase](../../crates/ito-domain/src/task/phase.rs) do. Never spread shared
  state over another `impl` file. [review]
- **M9 must** Reject invalid input first, then write the success path in order. For
  enums of this project, a match that decides a success value or a side effect
  lists every variant. `_ =>` is only for "every other combination is refused",
  that is an error or `None`. A new variant then breaks the build at every place
  that produces an effect. [review]
