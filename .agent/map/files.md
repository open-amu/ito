# Managed files

## Entry

- Port: [files.rs](../../crates/ito-ports/src/files.rs) (`FileRoot`, `ManagedDriver`, `FileStore`), [files/lease.rs](../../crates/ito-ports/src/files/lease.rs), [files/managed.rs](../../crates/ito-ports/src/files/managed.rs) (`ManagedWrite`)
- Runtime: [files.rs](../../crates/ito-runtime/src/files.rs) (`release`), [files/creation.rs](../../crates/ito-runtime/src/files/creation.rs) (`create`), [files/reader.rs](../../crates/ito-runtime/src/files/reader.rs) (`reader`)
- Adapter: [root.rs](../../adapters/ito-fs/src/root.rs) (`Root::register`), [guard.rs](../../adapters/ito-fs/src/guard.rs) (`Drain`, `PayloadGuard`), [write_handle.rs](../../adapters/ito-fs/src/write_handle.rs), [pin.rs](../../adapters/ito-fs/src/pin.rs), [stamp.rs](../../adapters/ito-fs/src/stamp.rs)
- Platform boundary: [os.rs](../../adapters/ito-fs/src/os.rs) selects the [Unix backend](../../adapters/ito-fs/src/os/unix.rs) at compile time. [Lineage](../../adapters/ito-fs/src/os/unix/lineage.rs) pins ancestors and rechecks each name. [Attributes](../../adapters/ito-fs/src/os/unix/attributes.rs) store the bytes built by the shared stamp code.
- Volume identity: [ito-volume-sys](../../adapters/ito-volume-sys/src/lib.rs)
- Windows directory durability: [flush_directory](../../adapters/ito-winfs-sys/src/directory.rs) borrows the caller's pinned directory. Only the file and SQLite adapters may depend on this crate.
- Storage: [files.rs](../../adapters/ito-sqlite/src/files.rs)

## Owns

Private directories, file identities, exclusive write groups, shared read leases, the drain
lock that gates release, and macOS writeback batching in
[os/unix/transfer/writeback.rs](../../adapters/ito-fs/src/os/unix/transfer/writeback.rs).

## Must not break

- Every path component is resolved from a pinned directory. Links and non-regular files are refused.
- A driver receives the whole verified group or nothing. It never sees a path.
- First registration needs an empty, locally owned, private directory. A partial or foreign seal is never repaired.
- A failed write returns `OutcomeUnknown`. Bytes may have changed, so coverage is dropped and pieces are verified again.
- A successful drain lock is required for release, and a busy lock is never evidence of closure or of exit.
- Read leases last 30 seconds from opening. Expiry stops reads but does not close the descriptor.
- `request_writeback` only starts writing. It makes no durability promise.
- Limits: 256 targets, 32 path components, 1,024 path bytes, 128 ancestor directories.

Supported today: APFS and journaled HFS+ on macOS, ext4, XFS and Btrfs on Linux. exFAT and
FAT32 are refused. Windows has no implementation yet. See
[windows-scope](../decisions/windows-scope.md) and [volume-levels](../decisions/volume-levels.md).

## Tests

- [files.rs](../../tests/contracts/files.rs), [platform/roots.rs](../../tests/platform/roots.rs), [platform/survivor.rs](../../tests/platform/survivor.rs)
- Crash: [managed.rs](../../tests/faults/managed.rs), [restart/groups.rs](../../tests/faults/restart/groups.rs)
- Unix format compatibility: [v1_unix_records.rs](../../adapters/ito-fs/tests/v1_unix_records.rs) checks the original bytes independently of the reader.
- Windows system calls: [directory tests](../../adapters/ito-winfs-sys/src/directory/tests.rs)
