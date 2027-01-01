# Code map: overview

Ito is an embeddable Rust download engine. The host owns the process. It may delegate the store,
drivers and timers to a [managed profile](profile.md). The engine decides, records and hands out narrow capabilities.
The only real driver today is libtorrent v2.0.16 behind a C ABI. There is no daemon,
UI or remote API in this repository.

## Layers

| Directory | Crate | Role |
|---|---|---|
| `crates/ito-domain` | pure values and transitions | `no_std`, no dependencies |
| `crates/ito-ports` | port traits, `CommitPlan`, shared values | `no_std` |
| `crates/ito-engine` | planning and reconciliation | `no_std` |
| `crates/ito-runtime` | use case entries, scheduler | calls store and drivers through ports |
| [crates/ito-profile](../../crates/ito-profile/src/lib.rs) | managed profile assembly | composes runtime and adapters, enables libtorrent with `native` |
| `adapters/ito-uniffi`, `adapters/ito-ffi` | [bindings and mobile builds](bindings.md) | converters, generator and linkage |
| `adapters/ito-sqlite` | the store and [process lifetime lock](recovery.md#process-lifetime-lock) | one database per profile |
| [adapters/ito-process-sys](../../adapters/ito-process-sys/src/lib.rs) | process identity | Linux, macOS and Windows observations for the SQLite adapter |
| [adapters/ito-network-sys](../../adapters/ito-network-sys/src/lib.rs) | local network observations | interface assignments and default routes only |
| `adapters/ito-fs`, [adapters/ito-volume-sys](../../adapters/ito-volume-sys/src/lib.rs) | managed files and stable volume identity | Linux, macOS and Windows x64 on NTFS. SQLite also checks the volume on Unix. [Mobile probes](bindings.md) require private parents |
| `adapters/ito-winfs-sys` | Windows handle operations, ACLs, locks, streams and flushing | file and SQLite adapters only |
| `adapters/ito-tracker`, `adapters/ito-credentials` | tracker client, source vault and key stores | |
| `adapters/ito-wintrust-sys` | Windows cache-only certificate chain verification | tracker adapter only |
| `drivers/ito-libtorrent` | the driver | needs feature `native` |
| `native/ito-lt-sys` | C++ bridge and FFI | needs feature `native` |

Allowed edges are in [architecture.json](../../tools/architecture/architecture.json). It
also lists crates that do not exist yet (`itod`, `ito-aria2` and others).
The daemon and FFI reach the implementation through `ito-profile`.
[Cargo fixtures](../../tools/architecture/test_cargo.py) reject the reverse dependency
from `ito-runtime` even when declared only for tests.

## Runtime entries

| Entry | Port module | Map page |
|---|---|---|
| [Service](../../crates/ito-runtime/src/service.rs) | `acceptance` | [commands](commands.md), [task settings and placement](task-management.md) |
| [Delivery](../../crates/ito-runtime/src/delivery.rs) | `delivery` | [delivery](delivery.md) |
| [Controls](../../crates/ito-runtime/src/control.rs) | `control` | [control](control.md) |
| [Recovery](../../crates/ito-runtime/src/recovery.rs) | `recovery` | [recovery](recovery.md) |
| [Files](../../crates/ito-runtime/src/files.rs) | `files` | [files](files.md), [selection](selection.md) |
| [Export](../../crates/ito-runtime/src/export.rs) | `export` | [copy and publish](export-and-delete.md) |
| [Deletion](../../crates/ito-runtime/src/deletion.rs) | `deletion` | [confirmation and cleanup](export-and-delete.md) |
| [Sources](../../crates/ito-runtime/src/files/sources.rs) | `sources` | [sources-and-trackers](sources-and-trackers.md) |
| [Playback](../../crates/ito-runtime/src/playback.rs) | `playback` | [playback](playback.md) |
| [Checkpoints](../../crates/ito-runtime/src/checkpoint.rs) | `checkpoint`, `sharing` | [checkpoint-and-restart](checkpoint-and-restart.md), [sharing](sharing.md) |
| [Network](../../crates/ito-runtime/src/network.rs) | `network` | [network](network.md) |
| [Watch](../../crates/ito-runtime/src/watch.rs) | `watch` | [watch](watch.md) |
| [Shutdown, ManagedShutdown](../../crates/ito-runtime/src/shutdown.rs) | `shutdown` | [shutdown](shutdown.md) |

All of them share one [Scheduler](scheduler.md) and one [store](store.md) per open profile.

## Read one path end to end

Removing a task touches every layer. Read it in this order.

1. [acceptance.rs](../../crates/ito-ports/src/acceptance.rs): what a command, request identity, receipt and error promise.
2. [service.rs](../../crates/ito-runtime/src/service.rs): load facts, plan, commit, reread after a conflict.
3. [commands/remove.rs](../../crates/ito-engine/src/commands/remove.rs): plan with preconditions.
4. [task/remove.rs](../../crates/ito-domain/src/task/remove.rs): end the intent, keep obligations to known and possible writers.
5. [commit.rs](../../adapters/ito-sqlite/src/commit.rs): recheck in the write transaction, commit event and receipt together.
6. [control.rs](../../crates/ito-runtime/src/control.rs): send the stop outside the transaction.
7. [reconcile.rs](../../crates/ito-engine/src/reconcile.rs): what a late create still obliges.
8. [files.rs](../../crates/ito-runtime/src/files.rs): release only under the drain lock.

## Facts that shape everything

- Commit first, call second. A crash between the two leaves an uncertain action that may only be inspected.
- Not finding a writer never proves that there is none. See [exit-needs-independent-proof](../decisions/exit-needs-independent-proof.md).
- Verified bytes, a complete selection, permission to read and permission to upload are four separate things.
