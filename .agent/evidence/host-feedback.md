# Managed call errors and policy observations

2026-12-30, macOS arm64. Debug starting at 030ff570. No traffic to
external endpoints. No schema change.

- [Public caller](../../crates/ito-profile/tests/host.rs) initially lacked
  `info`, `ErrorAction` and the saved settings query, now `network_policy`. Checked all 15 capabilities
  individually, twice each, then all together. Four accepted. Eleven listed
  in the combined refusal. Stored settings survived every rejected change.
- [Confirmation](../../crates/ito-profile/src/profile/network/tests.rs)
  accepted an unsupported request on a fresh open. Covered the same edit
  after confirmation, no cache, divisor, policy version or condition
  changes on either refusal. During a blocked publication, read the
  committed totals while the second writer waited. Matched an unknown
  outcome against the exact policy, then rejected a newer identical edit.
  Shutdown [after admission](../../crates/ito-profile/src/profile/tests/admission.rs)
  initially gave UnsupportedNetwork. Now both new calls return Closed.
- [Two cuts](../../tests/faults/profile/network.rs) after confirmation and
  after refusal. Two reopens each saw the original totals. The download
  needed fresh confirmation each time. Two repeats retained version two.
  [Restore](../../tests/contracts/libtorrent/profile/restore.rs) reset
  saved settings to closed even over a damaged profile.
- [Errors](../../crates/ito-profile/src/error/tests.rs) through storage,
  service, worker and backend. OutcomeUnknown and OutputFull used to
  print a refusal. An outstanding inspection still requires resolution
  after Busy. Timeout, cancellation and disconnection have distinct actions.
- [Task limits](../../crates/ito-profile/src/profile/quota/tests.rs)
  initially failed with Unavailable for a new principal. Verified zero,
  one, unlimited and [maximum](../../adapters/ito-sqlite/src/quota/tests.rs),
  lost commit answers, trigger substitution, replay at capacity, a held
  pin after removal, grant replacement, shutdown and refusal without
  output. [Killed twice](../../tests/faults/profile/quota.rs) after setting
  and clearing the limit. Read back the grant, files, receipts and claims
  on two reopens each. Restoring a one-slot backup retained only the
  original application receipt and denied a second task.
- [Route observations](../../crates/ito-profile/src/session/network/tests/membership.rs)
  showed Active with no tracker. A locked key initially yielded Source
  before protocol verification. A changed policy left a [stale observation](../../crates/ito-profile/src/session/network/tests/start/observation.rs)
  visible. Check the published version again on single, full and changed
  deliveries. Keep physical readbacks and allocation independent of
  source availability.

Quiet macOS arm64 release at d6f0dab7, one test thread. Passed eleven
profile tests, five contracts including four kills and two restores,
and three application checks. All sixteen subscriptions delivered
65 rows and returned all slots. Each status occupied 144 bytes, the
projection 120 and a task view 520. The four 1 MiB credits hold 8,065
such rows by arithmetic. A maximum changed vector takes 565,760 bytes.
No payload transfer, RSS, live site, device or other-platform timing.
[Inline charges](../../crates/ito-profile/src/subscription/tests/replay.rs)
and [exact capacity plus one](../../crates/ito-runtime/src/watch/subscription/reservation/pages/tests.rs)
use the existing budgets. Reproduce with the native profile, host and
libtorrent tests in release mode, one thread, with output capture disabled.
