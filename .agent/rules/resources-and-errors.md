# External calls, resources and errors

## External calls, concurrency and resources

- **E1 must** Commit first, call second. Dispatch and control obtain the only send
  right in a transaction and call the driver after the commit succeeded. [test]
- **E2 must** A driver matches the original session: same instance and same instance
  epoch, verified independently by the runtime. When it cannot be found, return
  `DriverNotBuilt` and keep every obligation and claim. Never reroute to another
  session. [test]
- **E3 must** A lost reply can only become a read-only inventory or inspection. Never
  send the same action again. [test]
- **E4 must not** Hold a transaction or a lock across a driver, file or network call. [review]
- **E5 must** Every queue, thread, lease and handle documents its owner, capacity,
  cancellation and release point in its type documentation. [review]
- **E6 must** The store keeps one writer thread and a bounded queue. A full queue
  returns `Busy` and never blocks the caller. [test]
- **E7 must** Drain and shut down explicitly through `ManagedProfile::shutdown` on the
  managed host or `close` on lower-level owners. `Drop` is only a synchronous fallback.
  A retiring writer may wait for the file workspace only after returning its runtime permits.
  Neither a wake nor abandonment can certify a clean shutdown. [review]
- **E8 must** Core crates forbid `unsafe`. Native code lives in `*-sys` crates. Every
  `unsafe` has a `// SAFETY:` comment naming the precondition and who guarantees it,
  with tests for wrong lengths, double release and dead callbacks. [tool, test]

## Errors

- **R1 must** One error boundary per layer: `DomainError`, `PlanError`,
  `StoreFailure`, `ServiceError`, `WorkerError`. Adapter-private errors appear only on
  host-only APIs and never cross a port. [review]
- **R2 must** A new error variant documents the caller's next step: read again, verify
  the receipt, wait and retry, or hand over to a person. [review]
- **R3 must** Separate "certainly had no effect" from "unknown result". Return a
  definite failure only when the rollback is proven. [test]
- **R4 must** A failed background operation returns the keys needed to continue, such
  as the action, the attempt number or the page cursor. [test]
- **R5 must not** Use `unwrap`, `panic!`, `todo!`, `unimplemented!`, `dbg!` or `expect`
  in production code. `expect` is for tests and constant initialization. [tool: clippy,
  review for `expect`]
- **R6 must not** Put paths, credentials or user data into error messages. `Display`
  is a short lowercase English phrase. [review]
