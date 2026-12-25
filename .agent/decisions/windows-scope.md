# Scope of Windows support

**Decision** (2026-12-23). The Windows port targets the full engine contract.

- Windows 11 versions that Microsoft still services, x64 first, ARM64 accepted separately.
- NTFS and ReFS at the full level first. exFAT, FAT32 and network shares follow with [volume-levels](volume-levels.md).
- Dynamic C runtime (`/MD`), as Rust uses by default.
- Total path length at most 259 characters, so that Explorer and players can open the files. Longer ones return
  `OutOfRange`.
- Any reparse point on the path is refused, including junctions, mounted folders and cloud folders.
- Ito runs as a normal user and never changes permissions of existing user folders.
- Windows file system calls live in [ito-winfs-sys](../../adapters/ito-winfs-sys/src/lib.rs).
  A managed file backend needs directory flush evidence from an ordinary user on each supported
  file system. An elevated CI result cannot establish that a desktop process has the required access.
  [ito-fs](../../adapters/ito-fs/src/os.rs) selects the backend with `cfg`. Shared code owns the
  record contents and audit schedule. Unix supplies its original eight-byte inode encoding so
  existing seals, leases and stamps survive the move to 128-bit in-memory object numbers.
- With a proxy, certificate checks use only cached data.

**Why.** The same contract tests must pass on every platform. A platform trait would only pretend that both can
exist in one process.

**Rejected.** Windows 10, a quick version without file identity checks, and a runtime trait for the platform.

**Today.** See [platform evidence](../evidence/platforms.md) for the tested subset.
