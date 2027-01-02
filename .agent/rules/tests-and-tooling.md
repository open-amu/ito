# Tests, dependencies and tooling

## Where a test belongs

| Subject | Location |
|---|---|
| One rule, transition or private implementation | `tests.rs` of its module, split by behaviour into `tests/` when it grows |
| Public behaviour of one crate | That crate's `tests/` |
| Contracts across crates, host assembly | [`tests/contracts/`](../../tests/contracts) |
| Kill, restart, platform file systems | [`tests/faults/`](../../tests/faults), [`tests/platform/`](../../tests/platform) |
| Performance and long runs | [`bench/`](../../bench) |

- **Q1 must** A test name states a behaviour with its condition and result, for example
  `removal_wins_and_invalidates_the_queued_create`. [review]
- **Q2 must** Assert the snapshot and its side effects. Cover every affected item among
  revision, events, outbox, driver call count and claim ownership. For duplicate payload,
  match received bytes to actual block replies. A repeated request may be cancelled
  before it transfers anything. [review]
- **Q3 must** Arrange races with controlled clocks, pipes and synchronization points.
  Never use `sleep` to create an order. [review]
- **Q4 must** A bug fix comes with a regression test that is shown to fail before the fix
  and pass after it. Either commit the reproduction first with
  `#[ignore = "<fault>"]` and remove the attribute in the fix, or keep both in one
  commit and paste the failing result from the base without the fix into the PR. No
  `#[ignore]` survives a merge. [tool, review]
- **Q5 must** A new transition gets a decision table over all prior states. A new write
  extends the authority matrix both ways. A new durable field gets a "rebuild yields
  the same snapshot" test. [test]
- **Q6 must** Every "still true after a restart" claim has a test with a separate process
  and a kill. [test]
- **Q7 must not** Widen a public interface for tests. Tests that need private access stay
  in the owning module. [tool: `unreachable_pub`]
- **Q8 must** Name samples after their scenario, with a version prefix when they depend on
  a historical format. Rust code that builds samples stays in test modules. [review]

## Dependencies, build and tools

- **B1 must** [`tools/check.py`](../../tools/check.py) owns all check dispatch. The
  [Unix wrapper](../../tools/check.sh) delegates to it. Run the full checks for both
  workspaces on Linux or macOS before pushing. Windows runs the supported MSVC packages
  in addition to the full Unix checks. CI must use the same entry so a platform cannot
  silently omit a local check. [tool]
- **B2 must** The toolchain is pinned in
  [rust-toolchain.toml](../../rust-toolchain.toml). Upgrade it in its own PR. [review]
- **B3 must** New third-party crates enter only adapters, drivers or test workspaces, with
  the version in `[workspace.dependencies]` of the root manifest. The PR states the
  purpose, license, maintenance status and rejected alternatives. [review]
- **B4 should** Turn organization rules that a machine can check into scripts under
  `tools/` and wire them into `check.py`, as M1–M3 are. [review]
