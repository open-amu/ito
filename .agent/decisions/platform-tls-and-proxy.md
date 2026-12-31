# Trackers in Rust, certificates from the system

**Decision.** A Rust client makes all tracker requests, with rustls and the certificate check of the platform.
libtorrent is built without TLS and never sees a tracker URL. With a proxy, tracker and peer connections both use it
and nothing falls back to a direct connection.

**Why.** Tracker URLs contain personal keys. In the native session they would reach logs, resume data and alerts. One
client also means one place for address checks, redirects, deadlines and withdrawal. System certificates follow
updates and company policy without shipping a root list.

**Consequences.**
- Outside Android a host can require TLS at construction with `Client::with_platform_tls`.
  Android requires [application trust](../../adapters/ito-credentials/src/android.rs) for each profile.
  [Managed startup](../../crates/ito-profile/src/profile/startup.rs)
  attempts platform trust on desktop and records unavailable trust
  separately from policy. Missing roots cannot block local work. An authorized HTTPS slot
  reports `TrustUnavailable` before DNS or transport and never falls back to HTTP.
- UDP trackers, DHT, uTP, listening, local discovery and port mapping are off while a proxy is required.
- The system's certificate check may use the network on its own. Until that is ruled out, a host must not enable a
  forced proxy together with an HTTPS tracker on macOS, iOS, Android or Windows. See [platforms](../evidence/platforms.md).

**Left out on purpose.** TLS inside libtorrent, a bundled list of root certificates, and following redirects.

Code: [tls.rs](../../adapters/ito-tracker/src/tls.rs), [http/proxy.rs](../../adapters/ito-tracker/src/http/proxy.rs).

## Windows proxy verification

Windows can fetch missing issuers and revocation data without going through the SOCKS5 client.
Keep the registry version of rustls-platform-verifier on direct connections and on every Unix route.
Only [ito-tracker](../../adapters/ito-tracker/src/tls.rs) may depend on the private
[Windows adapter](../../adapters/ito-wintrust-sys/src/lib.rs). This keeps Crypt32 calls out of the
client and prevents the host from supplying a trust override.

Windows creates the memory certificate store and chain engine during verification.
Only setup failures at those two calls carry the typed `TrustUnavailable` error through
rustls. A rejected certificate or unknown verifier error still fails the site check.
[Handshake tests](../../adapters/ito-tracker/src/tls/tests/failures.rs) check that
neither the wording of the error nor the presence of an inner error can identify it.

Share the rustls configuration within a client. Open one chain engine per handshake with default
system roots. An earlier leaf cache entry masked a new revoked staple in the test with a shared
extra-root engine. Keep the peer chain, stapled response, server name and usage checks.
An unavailable revocation status retains the existing platform policy. A known revocation fails.

[CertGetCertificateChain](https://learn.microsoft.com/en-us/windows/win32/api/wincrypt/nf-wincrypt-certgetcertificatechain)
has separate cache-only controls for URL objects and revocation. Apply both on every chain call and
disable automatic third-party root updates for that call. The [engine](https://learn.microsoft.com/en-us/windows/win32/api/wincrypt/ns-wincrypt-cert_chain_engine_config)
also uses cached URLs. No exclusive trust store is installed. Initialize the size and optional
output pointer of the [SSL policy status](https://learn.microsoft.com/en-us/windows/win32/api/wincrypt/nf-wincrypt-certverifycertificatechainpolicy)
before crossing the FFI boundary.

The [upstream proposal](https://github.com/rustls/rustls-platform-verifier/pull/238) at `f4715a7`
does not independently constrain revocation retrieval. Keep the [checked inputs](../../adapters/ito-wintrust-sys/third_party/README.md)
until system trust and both restrictions are available together. A process-wide Cargo override
would also change direct connections. Bundled roots would lose local trust policy.

Rollback requires withdrawing proxy HTTPS and closing active clients before reverting the adapter,
its call site and the corresponding platform checks. No persistent format or ABI changes.
