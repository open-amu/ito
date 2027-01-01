//! A pending bootstrap cannot remove the writer's budget. A late cache
//! entry has no authority to revive a withdrawn or closed profile.

mod late;

use crate::{
    Activity, AddReceipt, Discovery, MAX_DNS_ANSWERS, ManagedProfile,
    NetworkCapability::*,
    NetworkConditions, NetworkDenial, NetworkLimits, NetworkSettings, PrincipalId, ProfileClient,
    ProfileError, Resolver, ShutdownState, TaskBlocker, TrackerError,
    fixture::{add, eventually, profile_with},
};
use std::{
    net::Ipv4Addr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

const WAIT: Duration = Duration::from_secs(15);

// Never perform DNS or supply a routable destination. The caller must
// reject the complete late answer, even under a new authorization.
#[derive(Default)]
struct Bootstrap {
    pending: AtomicUsize,
    ready: AtomicBool,
    delivered: AtomicUsize,
    unexpected: AtomicBool,
}

impl Resolver for Bootstrap {
    fn lookup(
        &self,
        host: &str,
        answers: &mut [Ipv4Addr; MAX_DNS_ANSWERS],
    ) -> Result<usize, TrackerError> {
        if !matches!(
            host.trim_end_matches('.'),
            "dht.libtorrent.org" | "router.bittorrent.com"
        ) {
            self.unexpected.store(true, Ordering::Release);
            return Err(TrackerError::Unavailable);
        }
        if !self.ready.load(Ordering::Acquire) {
            self.pending.fetch_add(1, Ordering::Release);
            return Err(TrackerError::Busy);
        }
        answers[0] = Ipv4Addr::LOCALHOST;
        self.delivered.fetch_add(1, Ordering::Release);
        Ok(1)
    }
}

fn settings() -> NetworkSettings {
    let limits = NetworkLimits::new(Some(8), Some(65_536), Some(8_192)).expect("bounded");
    NetworkSettings::new([OutboundTcp, Dht].into(), limits).expect("DHT only")
}

fn unconfirmed(app: &ProfileClient, row: AddReceipt) {
    eventually(|| {
        let view = app.task_view(row.task).expect("unconfirmed");
        assert_eq!(view.record.control_version, row.control_version);
        assert_eq!(view.status.discovery, Discovery::Off);
        assert_eq!(view.status.network, None);
        view.status.activity == Activity::Blocked(TaskBlocker::NetworkConfirmation)
    });
}

fn pending(host: &ManagedProfile, app: &ProfileClient, cache: &Bootstrap) -> AddReceipt {
    // File 2 is the only nonempty file in this public v1 torrent. It has
    // no tracker and needs neither credentials nor a previous peer.
    let row = add(app, 2);
    unconfirmed(app, row);
    assert_eq!(cache.pending.load(Ordering::Acquire), 0);
    let confirmed = host
        .configure_network(settings(), Default::default())
        .expect("allow DHT without a tracker");
    assert_eq!(confirmed.policy().budget_shares().get(), 1);
    eventually(|| {
        let view = app.task_view(row.task).expect("pending bootstrap");
        assert_eq!(view.record.control_version, row.control_version);
        assert!(!cache.unexpected.load(Ordering::Acquire));
        if !matches!(view.status.discovery, Discovery::Waiting(_)) {
            return false;
        }
        let review = view.status.network.expect("current authorization");
        assert_eq!(
            review.network_version(),
            confirmed.policy().network_version()
        );
        assert_eq!(review.denial(Dht), None);
        assert_eq!(review.denial(Pex), Some(NetworkDenial::NotRequested));
        assert_eq!(review.settings(), settings());
        assert_eq!(view.status.activity, Activity::Transferring);
        cache.pending.load(Ordering::Acquire) > 0
    });
    row
}

#[test]
fn an_ipv6_literal_without_ipv6_permission_cannot_keep_discovery_waiting() {
    let cache = Arc::new(Bootstrap::default());
    let (_sessions, _temp, host, app) = profile_with(|options| {
        options
            .resolver(cache.clone())
            .dht_bootstrap(&["[2001:4860:1::2]:6881"])
            .expect("only IPv6")
    });
    let row = add(&app, 2);
    unconfirmed(&app, row);
    host.configure_network(settings(), Default::default())
        .expect("IPv4 only");
    // The IPv4 permit is real. No literal or DNS name can service it.
    let config = app.shared.discovery.config();
    eventually(|| {
        assert!(config.family_status(true).is_none());
        app.task_view(row.task).expect("task").status.activity == Activity::Transferring
            && config.family_status(false).is_some()
    });
    let status = app.task_view(row.task).expect("review").status;
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(cache.pending.load(Ordering::Acquire), 0);
    assert_eq!(cache.delivered.load(Ordering::Acquire), 0);
    let network = status.network.expect("confirmed route");
    assert_eq!(network.denial(Dht), None);
    assert_eq!(network.denial(Ipv6), Some(NetworkDenial::NotRequested));
    assert_eq!(
        status.discovery,
        Discovery::Failed(crate::DiscoveryIssue::Dht)
    );
}

#[test]
fn a_trackerless_writer_retains_its_budget_until_withdrawal_and_ignores_late_dns() {
    let cache = Arc::new(Bootstrap::default());
    let (_sessions, _temp, host, app) = profile_with(|options| options.resolver(cache.clone()));
    let row = pending(&host, &app, &cache);
    let conditions = NetworkConditions {
        switching: true,
        ..Default::default()
    };
    let withdrawal = host
        .configure_network(settings(), conditions)
        .expect("withdraw");
    eventually(|| {
        let status = app.task_view(row.task).expect("switching").status;
        assert_eq!(status.discovery, Discovery::Off);
        let Some(review) = status.network else {
            return false;
        };
        assert_eq!(
            review.network_version(),
            withdrawal.policy().network_version()
        );
        assert_eq!(review.denial(Dht), Some(NetworkDenial::Switching));
        assert_eq!(review.settings(), NetworkSettings::CLOSED);
        status.activity == Activity::Blocked(TaskBlocker::NetworkConditions)
    });

    cache.ready.store(true, Ordering::Release);
    let closed = host
        .configure_network(NetworkSettings::CLOSED, Default::default())
        .expect("disable");
    eventually(|| {
        let view = app.task_view(row.task).expect("new review");
        assert_eq!(view.record.control_version, row.control_version);
        assert_eq!(view.status.discovery, Discovery::Off);
        let Some(review) = view.status.network else {
            return false;
        };
        assert_eq!(review.network_version(), closed.policy().network_version());
        assert_eq!(review.denial(Dht), Some(NetworkDenial::NotRequested));
        review.settings() == NetworkSettings::CLOSED
    });
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(cache.delivered.load(Ordering::Acquire), 0);
    assert!(!cache.unexpected.load(Ordering::Acquire));
}

#[test]
fn shutdown_finishes_with_dns_pending_and_a_reopen_needs_fresh_confirmation() {
    let cache = Arc::new(Bootstrap::default());
    let mut saved = None;
    let (_sessions, _temp, host, app) = profile_with(|options| {
        let options = options.resolver(cache.clone());
        saved = Some(options.clone());
        options
    });
    let row = pending(&host, &app, &cache);
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    cache.ready.store(true, Ordering::Release);
    assert_eq!(app.task_view(row.task), Err(ProfileError::Closed));
    assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::Clean));
    drop(app);
    drop(host);

    let host = ManagedProfile::open(saved.expect("same profile")).expect("reopen");
    let app = host
        .client(PrincipalId::new(1).expect("principal"))
        .expect("authorize");
    assert_eq!(
        host.network_policy()
            .map(|snapshot| snapshot.policy().settings()),
        Ok(settings())
    );
    unconfirmed(&app, row);
    assert_eq!(cache.delivered.load(Ordering::Acquire), 0);
    let confirmed = host
        .configure_network(settings(), Default::default())
        .expect("new confirmation");
    eventually(|| {
        let status = app.task_view(row.task).expect("unusable address").status;
        assert_ne!(status.discovery, Discovery::Active);
        let Some(review) = status.network else {
            return false;
        };
        assert_eq!(
            review.network_version(),
            confirmed.policy().network_version()
        );
        assert_eq!(review.settings(), settings());
        cache.delivered.load(Ordering::Acquire) > 0
            && matches!(status.discovery, Discovery::Waiting(_))
    });
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert!(!cache.unexpected.load(Ordering::Acquire));
}
