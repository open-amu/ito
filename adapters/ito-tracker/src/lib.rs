//! Outbound-only tracker requests. Credentials stay local to this
//! call and no candidate, error message or endpoint is logged or cached.

mod deadline;
mod endpoint;
mod http;
mod peers;
#[cfg(test)]
mod tests;
mod tls;
#[cfg(target_os = "android")]
pub use tls::AndroidTrust;
mod udp;

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use ito_domain::SourcePrivacy;
use ito_ports::network::{
    Announce, MAX_TRACKER_PEERS, PeerFamilies, ProxyEndpoint, TrackerError, TrackerProtocol,
    TrackerReply,
};

use deadline::Deadline;
use endpoint::Endpoint;
pub use endpoint::{MAX_DNS_ANSWERS, Resolver, TrackerSpelling, check_tracker_edit, tracker_site};

type Result<T> = std::result::Result<T, TrackerError>;
const MAX_CALLS: usize = 4;
const MAX_TIMEOUT: Duration = Duration::from_secs(45);

/// One per profile. At most four host workers may announce concurrently.
/// A call owns one socket. There is no queue or background retry.
///
/// ```
/// use ito_tracker::Client;
/// use std::time::Duration;
/// let client = Client::new(Duration::from_secs(3)).expect("bounded");
/// ```
/// ```compile_fail
/// use ito_tracker::Client;
/// use std::time::Duration;
/// let client = Client::new(Duration::from_secs(3)).expect("bounded");
/// let _ = client.timeout;
/// ```
pub struct Client {
    tls: Result<Arc<rustls::ClientConfig>>,
    #[cfg(windows)]
    proxy_tls: std::sync::OnceLock<Result<Arc<rustls::ClientConfig>>>,
    timeout: Duration,
    resolver: Option<Names>,
    proxy: Option<ProxyEndpoint>,
    active: AtomicUsize,
}

enum Names {
    Trusted(Arc<dyn Resolver>),
    Direct(Arc<dyn Resolver>),
}

impl Client {
    /// Allow IPv4 literals only. The total timeout must be positive and
    /// at most 45 seconds, shorter than a UDP connection ID's lifetime.
    pub fn new(timeout: Duration) -> Result<Self> {
        if timeout.is_zero() {
            return Err(TrackerError::Invalid);
        }
        if timeout > MAX_TIMEOUT {
            return Err(TrackerError::Limit);
        }
        Ok(Self {
            tls: Err(TrackerError::Forbidden),
            #[cfg(windows)]
            proxy_tls: std::sync::OnceLock::new(),
            timeout,
            resolver: None,
            proxy: None,
            active: AtomicUsize::new(0),
        })
    }

    /// Enable hostnames using only the supplied trusted, nonblocking cache.
    pub fn with_resolver(mut self, resolver: Arc<dyn Resolver>) -> Self {
        self.resolver = Some(Names::Trusted(resolver));
        self
    }

    /// Supply a cache that may consult system DNS. A proxy forbids even
    /// reading this cache, regardless of the order of configuration.
    pub fn with_direct_resolver(mut self, resolver: Arc<dyn Resolver>) -> Self {
        self.resolver = Some(Names::Direct(resolver));
        self
    }

    /// Pin this client to the same trusted, local SOCKS5 forwarder as the
    /// peer session. Direct requests, other proxies and UDP are rejected.
    /// Only the optional host cache resolves names. Forwarder failure ends
    /// the attempt without disclosing the original destination to system DNS.
    /// Windows also confines HTTPS certificate retrieval to local caches.
    pub fn with_proxy(mut self, proxy: ProxyEndpoint) -> Self {
        self.proxy = Some(proxy);
        self
    }

    /// A blocked private endpoint or unusable reply yields Unavailable.
    /// Local refusals never justify moving to another private site.
    /// Run one authorized IPv4 announce on a host worker. Both callbacks
    /// must return promptly. Withdrawal blocks further sends and discards
    /// replies. An already sent request cannot be recalled. Return after
    /// closing the socket. Only the caller schedules later announces.
    /// HTTP(S) allows the first TCP hop at most eight seconds of the
    /// same deadline, checking revocation between waits of at most 200 ms.
    /// [TrackerError::ConnectTimeout] covers only that hop. With SOCKS5,
    /// the proxy's subsequent CONNECT negotiation uses the reply deadline.
    pub fn announce(
        &self,
        endpoint: &str,
        request: &Announce,
        current: &dyn Fn() -> bool,
    ) -> Result<TrackerReply> {
        let deadline = Deadline::new(self.timeout, current)?;
        deadline.remaining()?;
        if request.proxy != self.proxy
            || (request.families != PeerFamilies::Ipv4
                && (self.proxy.is_some() || request.protocol == TrackerProtocol::Udp))
            || (self.proxy.is_some() && request.protocol == TrackerProtocol::Udp)
            || request
                .port
                .is_some_and(|port| port.get() < 1024 || self.proxy.is_some())
        {
            return Err(TrackerError::Forbidden);
        }
        if request.num_want == 0 || request.info_hash == [0; 20] || request.peer_id == [0; 20] {
            return Err(TrackerError::Invalid);
        }
        if usize::from(request.num_want) > MAX_TRACKER_PEERS {
            return Err(TrackerError::Limit);
        }
        let _slot = Slot::acquire(&self.active)?;
        let origin = Endpoint::parse(endpoint, request.protocol)
            .map_err(|error| site_error(request, error))?;
        deadline.remaining()?;
        let tls = match request.protocol {
            TrackerProtocol::Https => Some(self.https_config()?),
            TrackerProtocol::Http | TrackerProtocol::Udp => None,
        };
        let cache = match &self.resolver {
            Some(Names::Trusted(cache)) => Some(cache.as_ref()),
            Some(Names::Direct(cache)) if self.proxy.is_none() => Some(cache.as_ref()),
            None | Some(Names::Direct(_)) => None,
        };
        let address = origin.resolve(cache).map_err(|error| match error {
            // A stale cache refusal cannot count against this route or site.
            _ if !current() => TrackerError::Cancelled,
            TrackerError::Forbidden => site_error(request, error),
            _ => route_error(request.privacy, error),
        })?;
        deadline.remaining()?;
        let address = address.ok_or(TrackerError::Unavailable)?;
        let reply = match request.protocol {
            TrackerProtocol::Http | TrackerProtocol::Https => {
                http::announce(&origin, address, request, &deadline, tls)
            }
            TrackerProtocol::Udp => udp::announce(&origin, address, request, &deadline),
        };
        deadline.finish(reply)
    }
}

// DNS cache and proxy setup failures precede contact with the site.
fn route_error(privacy: SourcePrivacy, error: TrackerError) -> TrackerError {
    if privacy == SourcePrivacy::Private
        && !matches!(error, TrackerError::Cancelled | TrackerError::Busy)
    {
        return TrackerError::RouteUnavailable;
    }
    error
}

// Only an unusable authenticated endpoint or its reply counts here.
// Local admission, grant, trust setup and proxy checks keep their errors.
fn site_error(request: &Announce, error: TrackerError) -> TrackerError {
    if request.privacy == SourcePrivacy::Private
        && matches!(
            error,
            TrackerError::Forbidden | TrackerError::Limit | TrackerError::Invalid
        )
    {
        return TrackerError::Unavailable;
    }
    error
}

struct Slot<'a>(&'a AtomicUsize);

impl<'a> Slot<'a> {
    fn acquire(active: &'a AtomicUsize) -> Result<Self> {
        active
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(1).filter(|n| *n <= MAX_CALLS)
            })
            .map_err(|_| TrackerError::Busy)?;
        Ok(Self(active))
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}
