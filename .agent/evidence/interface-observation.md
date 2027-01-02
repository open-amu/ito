# Observing assigned addresses and default routes

Base `d9a58f8f`. Rust 1.99.1. The initial architecture test reported
12 unknown-member failures. Platform checks missed the archive and
two change paths. Requiring it in [platform builds](../../tools/network/platforms.py)
and restricting [dependency direction](../../tools/architecture/test_cargo.py)
passed, including the 12 platform and 10 change tests.

- [Linux](../../adapters/ito-network-sys/src/linux/tests.rs) returned zero
  instead of two defaults and accepted a disappeared interface before
  parsing both kernel tables. Linux arm64 debug in the isolated network
  passed 19 unit cases and one [repeated observation](../../adapters/ito-network-sys/tests/observation.rs).
- [Darwin](../../adapters/ito-network-sys/src/darwin/tests.rs) first reported
  Unsupported. The first parser also accepted a foreign scope and an
  unrelated mask. Reject them, a second table growth and incomplete
  dumps. macOS arm64 passed 29 unit cases and the repeated observation.
  An ephemeral arm64 iOS simulator ran two observations in one release
  test. The simulator was shut down and removed.
- [Windows](../../adapters/ito-network-sys/src/windows/tests.rs) initially
  lacked the table reader. A mismatched link-local zone was accepted
  after the first implementation. Eight synthetic cases passed on the
  Mac, including index reuse and exact-once release of a rejected table.
  The real IP Helper calls require Windows CI.
- [Unix](../../adapters/ito-network-sys/src/unix/tests.rs) started with
  eight missing-symbol errors. Cover short masks, disappearing indices,
  repeated owners and the cost of entries that yield no IP address.

Clippy with warnings denied passed for macOS arm64, Linux arm64,
Windows x64, Android arm64 and both iOS arm64 targets. No real phone,
multi-adapter failover or port mapping is qualified by these checks.
The adapter sends no traffic and stores no observation between calls.
