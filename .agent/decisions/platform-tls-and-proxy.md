# Trackers in Rust, certificates from the system

**Decision.** A Rust client makes all tracker requests, with rustls and the certificate check of the platform.
libtorrent is built without TLS and never sees a tracker URL. With a proxy, tracker and peer connections both use it
and nothing falls back to a direct connection.

**Why.** Tracker URLs contain personal keys. In the native session they would reach logs, resume data and alerts. One
client also means one place for address checks, redirects, deadlines and withdrawal. System certificates follow
updates and company policy without shipping a root list.

**Consequences.**
- HTTPS needs `Client::with_platform_tls`. Android passes its application context first.
- UDP trackers, DHT, uTP, listening, local discovery and port mapping are off while a proxy is required.
- The system's certificate check may use the network on its own. Until that is ruled out, a host must not enable a
  forced proxy together with an HTTPS tracker on macOS, iOS and Android, see [platforms](../evidence/platforms.md).

**Left out on purpose.** TLS inside libtorrent, a bundled list of root certificates, and following redirects.

Code: [tls.rs](../../adapters/ito-tracker/src/tls.rs), [http/proxy.rs](../../adapters/ito-tracker/src/http/proxy.rs).
