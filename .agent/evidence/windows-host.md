# Windows candidate machine

Local results on 2026-12-25. The maintainer kept reference admission pending.
The [host plan](../../docs/plans/windows-port/tests-and-acceptance.md#完整宿主验收)
requires five primary and three supplemental conclusions. This checkout supplies
a library and fixtures. No final host, clean desktop or isolated LAN was supplied.

## Environment

- Windows 11 Home 25H2 x64, build 26200.9974, non-elevated session. Ryzen 9
  9955HX, 16 cores and 32 logical processors. 32 GiB installed, AC online.
- Non-system NVMe, local fixed NTFS, 4 KiB clusters and 512/4096 byte logical
  and physical sectors. More than 300 GiB available at inventory.
- Rust 1.99.1 MSVC, VS Build Tools 17.14, x64 toolset 14.44.35207, Windows
  SDK 10.0.26100.0. Python 3.13.18, CMake 3.31.10 and Ninja 1.13.2 from the
  project environment. Installed x64 VC++ runtime 14.52.37029.00.
- One active public network profile. Domain, private and public firewall
  profiles enabled. All three blocked inbound traffic by default, allowed
  inbound rules and enabled listener notifications. Defender antivirus and
  real-time protection enabled. No policy, exclusions or trust changes.

## Acceptance boundaries

The commands below use `python -X utf8 -B tools/check.py`. At `d4136f6`
`platform x86_64-pc-windows-msvc --exercise`, `windows-files local` (13 exact
receipts) and the ordinary NTFS directory flush passed. At `1941c25`
`native --release` passed 330 Rust and 19 CTest cases, audited seven x64 PE
images and checked 231 commands and 191 native objects per workspace.

On 2026-12-26 UTC at `e73035f`, the platform exercise, local file suite and NTFS check passed
using VS 2022, CMake 3.31.6-msvc6 and Ninja 1.12.1. The directory flush returned its named receipt.
All 13 local file cases passed once. Platform checks covered direct TLS, cache-only proxy
trust, revoked staples, DPAPI slot isolation and rotation after forced exit. No final package,
clean desktop, isolated LAN or controlled folder was available for this run. These developer
checks leave the following host boundaries unchanged.

| Item | Observed | Missing evidence |
|---|---|---|
| Package and trust | Local TLS accepted the intended test chain, rejected untrusted, expired and wrong-name cases. DPAPI survived process exit and key rotation | Final EXE and DLLs, runtime provenance, clean installation and controlled tracker with deployment policy |
| Proxy retrieval | [Cache-only loopback and revoked staple](windows-proxy-tls.md) passed | Controlled gateway, complete outbound observations and deadlines |
| First listener | Active profile and firewall settings above | Final program rule set, prompts and remote handshakes in both arms |
| Grant and withdrawal | [Transport fixtures](windows-network.md) exercised local teardown and port reuse | Real allow and deny decisions, live host endpoint ownership, withdrawal and exit on an isolated LAN |
| Exclusive ports | Both in-process and same-user child probes checked live and released ports on IPv4 and IPv6 | Final package with both same-user and cross-user competitors |
| Controlled folder access | Disabled. Existing ACL cases exercised private temporary roots | Protected folder denial with the feature on and the host's user-facing response |
| Two adapters | Existing packet metadata and local socket controls only | Physical traffic and counters for both adapters |
| Application trust | Smart App Control off on this development installation. SmartScreen state unconfirmed | Clean desktop settings and launch result for the actual package |

No firewall rules were removed. No successful local bind is evidence of external
reachability. No result above admits a reference device.

## Same-user port checks

At `9b5e64f` the [transport fixture](../../native/ito-lt-sys/tests/native/transport/exclusive.hpp)
also started a fresh copy of its own executable for each grant state, family
and listener role. [CreateProcessW](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-createprocessw)
kept the account and disabled handle inheritance. Each child checked the
[reuse option](https://learn.microsoft.com/en-us/windows/win32/winsock/using-so-reuseaddr-and-so-exclusiveaddruse)
before binding. The TCP and uTP listeners shared a port number. The read-only
DHT listener held a different UDP port with no bootstrap nodes. On each loopback
family all three binds failed while live and succeeded on the same endpoints
after close. All eight children returned the dedicated success code 23.
Four malformed command controls returned failure. Release and ASan
each passed 19 CTest cases. No second user or non-loopback peer participated.

At `8e27a8f` Windows core passed 1,224 Rust and 50 Python tests. Fedora under
WSL passed 1,179 Rust and 643 Python core tests. Both checked ignored tests.
At `9b5e64f` the Fedora native suite passed 351 Rust and 18 CTest cases. These are compatibility
checks and supply no Windows timing data.

## File diagnostic

`8e27a8f`, `windows-io`. One release build, ordinary versus managed files, two
AB/BA cycles. Each child appended 1,024 indexed 16 KiB blocks, immediately
read each block back and verified its bytes. No cache eviction. 128 MiB logical
writes plus a separate 32 MiB development check. No discarded measured runs.
Build products, identity locks, samples and NTFS metadata are separate costs.

| Arm | Append p50/p95 µs | Read p50/p95 µs | Median close ms | CPU s per GiB written | Process writes, bytes |
|---|---|---|---:|---:|---:|
| Plain | 5.1 / 16.4 | 3.2 / 7.6 | 8.794 | 2.25 | 67,158,836 |
| Managed | 15.2 / 38.1 | 13.2 / 14.2 | 9.457 | 5.50 | 67,168,296 |

Pooled 4,096 observations per operation and arm. Median paired managed/plain
p95 ratios were 2.090 for appends and 1.887 for reads. Four pairs support
no formal interval or regression decision. Close includes reader release and
writer flush. The [Windows clock](https://github.com/rust-lang/rust/blob/58cf8f9c35b355199727627d07ae34a4e2846d67/library/std/src/sys/pal/windows/time.rs)
times each operation. [Process CPU](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-getprocesstimes)
includes startup, readback, verification and teardown. Writes include pipes.
The digest covers all eight starts and sample records. Independent reconstruction
confirmed their order, volume and quantiles.

SHA-256 `2c4d7e4acb9f79b397d522bf13989cabd07d6af3b546b8bed7de6144f17b6f45`.

## In-memory disk queue

At `d4136f6` both the real entry and the new Windows regression test raised
`FileNotFoundError [WinError 2]` for the extensionless contention probe.
At `1941c25` the [runner](../../tools/native/contention.py) audited and ran the
actual MSVC executable. `network contention` validated 6,060 trials across
72 cells with no payload writes or external peers. One 1 MiB piece, 100 trials
per condition. From [playback submission to the final copy](../../native/ito-lt-sys/probe/contention/sample.hpp),
p50/p95 were 199.2/450.3 µs with uploads off and 210.1/354.2 µs for
`cold32`. These local queue observations establish no playback or network
throughput verdict. No p99 claim for these samples.

CSV SHA-256 `ec41341dff5d093a9329fa2bb5bf367c6c6d9f6dfd19cf1183540d93c48d3366`.
