# Windows proxy TLS checks

2026-12-25, Windows 11 x64, MSVC. The tests used local SOCKS5 and HTTP
listeners, fresh certificate chains and in-memory trust anchors. They did
not install a root or change system retrieval policy.

The prior Windows 11 Home 25H2 x64 checks on 2026-12-22 covered `633fc10`
and `3c8a41c` as a standard user with real-time protection. Both passed
48 tracker and 13 credential tests, release compilation, system trust and
DPAPI restart and rotation checks. Dependencies were system DLLs and the
dynamic VC++ runtime.

## Before and after

- With the unmodified 0.7.1 sources both [URL tests](../../adapters/ito-wintrust-sys/src/tests/retrieval.rs)
  observed an unexpected connection. A separate control using the registry
  verifier required a connection at **each** listener and passed for the
  missing AIA issuer, OCSP and CRL. After `9deafc8` the absent issuer was
  refused without connecting. Supplying the intermediate completed the
  same chain. Separate OCSP and CRL listeners saw no connection.
- Before `26742d4` the [tracker test](../../adapters/ito-tracker/src/http/proxy/tests/loopback/tls/windows.rs)
  accepted a second connection at the issuer URL outside the SOCKS5 tunnel.
  Afterward the client sent a numeric CONNECT and the original TLS server name,
  returned `Forbidden` and sent no HTTP request. The issuer listener stayed
  empty in both builder orders.
- The [verifier tests](../../adapters/ito-wintrust-sys/src/tests.rs) accepted
  a current chain and rejected wrong names, expiry and a root supplied by
  the peer alone. A locally signed leaf passed without a staple and returned
  `Revoked` with its issuer-signed OCSP response. OpenSSL independently
  verified that response. Reusing the same extra-root engine for both checks
  masked the changed status. Each check now uses a fresh engine, as in production.
- A changed upstream input failed the build in a separate output directory.
  At `4a87c95` the generated [policy call](../../adapters/ito-wintrust-sys/build.rs)
  also passed the status initialization check. All 51 tracker tests and four
  Windows trust tests passed again, plus Clippy and doctests.

## Regression coverage

At `e2a107e` the [platform check](../../tools/network/platforms.py) required
the Windows trust archive on MSVC and excluded it from the Linux build.
The Windows exercise verified one tracker proxy receipt and four Windows
trust receipts alongside the direct TLS and DPAPI cases. On Linux the
release tracker passed all 50 tests, including both direct TLS controls.

- MSVC default checks on both workspaces passed 1,216 Rust tests. After
  the policy status edit the tracker, credentials and trust crates passed
  their MSVC tests, Clippy and rustdoc again. With system storage enabled
  the release build passed 51 tracker, 13 credential and 4 trust tests.
- Fedora x86-64 under WSL on ext4 passed 1,179 Rust tests and 608 Python
  tests across the default checks. Neither platform reported ignored Rust tests.
- Linux isolated WAN passed 22 plain contracts, one netem contract and
  seven HTTPS scenarios including valid trust, unknown issuer, wrong name,
  expiry, redirect, downgrade and a private destination. The runner used
  the [same private temporary mount](windows-network.md#local-results)
  as the listener checks.

## Setup failures during verification

2026-12-27, `1026ad5`. The [in-memory handshake](../../adapters/ito-tracker/src/tls/tests/failures.rs)
on macOS arm64 exercised the rustls error wrapper using a test marker for Windows.
The two failing cases previously implicated the site. Setup now retains it.
Generic errors with identical text still fail verification. The tracker and
Windows trust adapter passed Clippy for the MSVC x86-64 target. This was a cross
build. It did not run Crypt32, change trust inputs or qualify a proxy route.

## Signed fixture

The [public fixtures](../../adapters/ito-wintrust-sys/src/tests/staple) contain a temporary
P-256 CA, a leaf with server authentication usage and serial 2, and an OCSP
response signed directly by the issuer. Renew the set together before May 2054.
Use a new key pair for each certificate. Mark serial 2 revoked in a temporary
OpenSSL index. Generate the response without a nonce or embedded signer,
verify it against the issuer and leaf, then keep only the three DER outputs.
The system checks the response against wall time.

## Limits

The original platform verifier still owns direct and Unix requests. The
[configuration test](../../adapters/ito-tracker/src/tls/tests.rs) checked
direct selection and refusal on Windows proxy setup failure. Linux, macOS,
iOS and Android tracker dependency trees excluded the Windows adapter.
The macOS arm64 tracker and its tests passed a cross-build check with Zig
0.14.1 compiling ring. There was no execution on an Apple device.

These listeners cannot observe every system service, enterprise policy or
network destination. Keep forced proxy HTTPS disabled in the Windows host
pending [controlled gateway acceptance](../../docs/plans/mobile-and-desktop-checks.md#代理与证书检查).
