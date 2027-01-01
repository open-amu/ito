# Managed bindings and mobile builds

1. [ito-profile](../../crates/ito-profile/Cargo.toml) selects the optional
   language adapter with `bindings`. [Value conversions](../../crates/ito-profile/src/bindings.rs)
   check input with the same constructors as Rust.
   [Task limits](../../crates/ito-profile/src/bindings/task.rs),
   [network](../../crates/ito-profile/src/bindings/network.rs) and
   [sharing](../../crates/ito-profile/src/bindings/sharing.rs) lower the
   results of the original profile methods.
2. [ito-ffi](../../adapters/ito-ffi/src/lib.rs) re-exports the generated
   scaffolding. [ito-bindgen](../../adapters/ito-uniffi/src/generate.rs)
   reads the built library. The [binding check](../../tools/native/bindings.py)
   requires both languages to contain the marked method set before
   compiling Swift against the module map and Kotlin against pinned JNA.
   It covers engine information, profile creation, reopening, client grants,
   identifiers, quotas, revocation, shutdown, network configuration, torrent
   parsing, addition, file status, selection, intent, recheck and task edits.
   Validate all supplied roots before use. Peer and tracker inspections stay in Rust.
3. [Mobile build selection](../../native/ito-lt-sys/build/mobile.rs)
   configures one C++ target. Keep CMake build trees distinct for different
   generated header inventories. [The link check](../../tools/native/mobile.py)
   verifies exports once per library and inspects Android loader dependencies
   and alignment or Apple platform, deployment target and architecture.
   [Simulator checks](../../tools/native/mobile_ios.py) run the generated Swift
   calls against the static archive. The [second root](../../tools/native/mobile_choices.swift)
   checks selection and recheck across forced termination. The simulator
   belongs to this run. Inspect only copies after termination.
4. [Mobile directory traversal](../../adapters/ito-fs/src/os/unix/lineage/mobile.rs)
   and [SQLite file checks](../../adapters/ito-sqlite/src/open/file/mobile.rs)
   rely on the [private parent contract](../decisions/mobile-storage.md).
   A denied volume check cannot turn into registration. Unproved writers
   must keep their claims.

See [the decision](../decisions/language-bindings.md) and
[verification](../evidence/bindings.md). Never add a forwarding host or assume
a cross-build demonstrates device support.
