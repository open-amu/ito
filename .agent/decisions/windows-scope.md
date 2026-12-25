# Scope of Windows support

**Decision** (2026-12-23, not started). Full engine support, not a reduced version.

- Windows 11 versions that Microsoft still services, x64 first, ARM64 accepted separately.
- NTFS and ReFS at the full level first. exFAT, FAT32 and network shares follow with [volume-levels](volume-levels.md).
- Dynamic C runtime (`/MD`), as Rust uses by default.
- Total path length at most 259 characters, so that Explorer and players can open the files. Longer ones return
  `OutOfRange`.
- Any reparse point on the path is refused, including junctions, mounted folders and cloud folders.
- Ito runs as a normal user and never changes permissions of existing user folders.
- Windows system calls go into a new crate `ito-winfs-sys`. `ito-fs` is split first into a neutral part and
  `os/unix.rs`, `os/windows.rs`, chosen with `cfg`.
- With a proxy, certificate checks use only cached data.

**Why.** The same contract tests must pass on every platform. A platform trait would only pretend that both can
exist in one process.

**Rejected.** Windows 10, a quick version without file identity checks, and a runtime trait for the platform.

**Today.** System TLS and the user's DPAPI key store were tested on a Windows 11 x64 machine. `ito-fs`,
`ito-volume-sys` and the native bridge do not build there yet.
