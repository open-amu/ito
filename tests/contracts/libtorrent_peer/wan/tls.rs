//! A sealed HTTPS tracker is the sole discovery source. Certificate and
//! redirect failures must reach neither a second origin nor the peer.

#[path = "tls/switch.rs"]
mod switch;

use super::*;
use ito_domain::NetworkCapability::{HttpsTracker, OutboundTcp};
use ito_ports::{
    network::TrackerProtocol,
    sources::{SourceKind, SourceList},
};
use ito_runtime::WorkerError;
use ito_tracker::{MAX_DNS_ANSWERS, Resolver};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[derive(Default)]
pub(super) struct Dns(pub(super) AtomicUsize);

impl Resolver for Dns {
    fn lookup(
        &self,
        host: &str,
        answers: &mut [Ipv4Addr; MAX_DNS_ANSWERS],
    ) -> Result<usize, TrackerError> {
        self.0.fetch_add(1, Ordering::Relaxed);
        if !matches!(host, "tracker.invalid" | "other.invalid") {
            return Err(TrackerError::Unavailable);
        }
        answers[0] = Ipv4Addr::new(11, 0, 0, 1);
        Ok(1)
    }
}

fn enroll(port: u16, seed: &Peer, private: bool) -> (Profile, ito_domain::TaskId) {
    let fallback = format!("https://other.invalid:{port}/announce?passkey=unrelated");
    enroll_pair(port, seed.port(), &fallback, private)
}

fn enroll_pair(
    port: u16,
    first: u16,
    fallback: &str,
    private: bool,
) -> (Profile, ito_domain::TaskId) {
    let storage = Profile {
        database: Database::temporary(),
        _workspace: tempfile::tempdir().expect("isolated files"),
        _slot: slots::Slot::acquire(),
    };
    let host = storage.database.create();
    let root = Root::register(storage._workspace.path(), host.history.profile).expect("root");
    let mut sources = SourceList::new();
    let endpoint = format!(
        "https://tracker.invalid:{port}/announce?passkey=synthetic%2Fsealed&fixture={first}"
    );
    sources
        .push(SourceKind::Tracker, 0, &endpoint)
        .expect("primary");
    sources
        .push(SourceKind::Tracker, 1, fallback)
        .expect("independent credential");
    let metadata = if private {
        peer::private()
    } else {
        peer::metainfo()
    };
    let (info, _) = ito_libtorrent::sources::Metainfo::extract(&metadata).expect("fixture");
    let receipt = host
        .files(&root)
        .sources(&profile::vault(&host))
        .create_with_metainfo(
            host.client(1).create(1, 2, 3),
            &targets(),
            &sources,
            info.metainfo_bytes(),
        )
        .expect("durable admission");
    host.close();
    (storage, receipt.task)
}

fn verify_download(trial: &Trial<()>, seed: &Peer) {
    transfer::wait_for_pieces(trial, 0..16);
    assert_eq!(seed.bytes(), 262144);
    let location = &layout::payloads(&trial.directory, 1)[0];
    assert_eq!(
        std::fs::read(location).expect("selected file"),
        peer::payload()
    );
    let action = trial
        .host
        .store
        .network_status(trial.host.history, trial.binding)
        .expect("network status")
        .latest
        .expect("published")
        .action;
    let selection = trial.task().confirmed_selection().expect("selection");
    let identity = trial
        .driver
        .tracker_identity(&action, selection)
        .expect("identity");
    assert!(seed.peer_id() == Some(identity.peer_id));
}

pub(super) fn interrupt(cut: &cut::Cut, scenario: &str) -> ! {
    let register = if scenario == "site" {
        profile::site
    } else {
        profile::driver
    };
    let trial = cut.register(register, |driver| driver);
    let dns = Arc::new(Dns::default());
    let client = ito_tracker::Client::new(Duration::from_secs(8))
        .expect("timeout")
        .with_resolver(dns.clone())
        .with_platform_tls()
        .expect("platform trust");
    let policy = apply(&trial, true, [OutboundTcp, HttpsTracker].into());
    trial.driver.start_transfer(&trial.task()).expect("start");
    let target = TrackerTarget {
        scope: trial.client.scope,
        binding: trial.binding,
        protocol: TrackerProtocol::Https,
        slot: TrackerSlot::Initial(NonZeroU16::MIN),
    };
    let vault = profile::vault(&trial.host);
    let worker = trial.host.network().with_drivers(&trial.driver);
    let reply = worker.announce(&policy, target, &vault.trackers(&client), &Clock, false);
    assert!(matches!(
        reply,
        Ok(AnnounceProgress::Sent { offered: 0, .. })
    ));
    assert_eq!(dns.0.load(Ordering::Relaxed), 1);
    cut.hold()
}

// The Linux harness supplies a single temporary CA to this process alone.
// The normal peer suite runs without a trust override or any new listeners.
#[test]
fn platform_trust_binds_the_sealed_announce_to_its_origin() {
    let Some(case) = std::env::var_os("ITO_WAN_TLS_CASE") else {
        return;
    };
    assert!(isolated());
    assert!(std::env::var_os("SSL_CERT_FILE").is_some());
    let port = std::env::var("ITO_WAN_TLS_PORT")
        .expect("isolated origin")
        .parse()
        .expect("origin port");
    if case == "private_reconnect" {
        return managed::reconnect::private(port);
    }
    if case
        .to_str()
        .is_some_and(|name| name.starts_with("managed"))
    {
        return managed::private::on_failure(port, case == "managed_filtered");
    }
    if case == "switch" {
        return switch::on_failure(port);
    }
    let private = case == "private";
    let seed = if private { Peer::site() } else { Peer::seed() };
    let (storage, task) = enroll(port, &seed, private);
    let trial = if private || case == "trusted" || case == "wrong_host" {
        // A valid announcement preceded the crash. Reuse the same sealed
        // endpoint, including when it now presents the wrong certificate.
        let route = if private { "site" } else { "https" };
        cut::kill(&storage, task, route, port);
        assert!(seed.peer_id().is_none());
        let register = if private {
            profile::site
        } else {
            profile::driver
        };
        profile::replace(&storage, task, register, |driver| driver, 0)
    } else {
        profile::attach(&storage.database.path(), storage._workspace.path(), task)
    };
    let dns = Arc::new(Dns::default());
    let client = ito_tracker::Client::new(Duration::from_secs(8))
        .expect("timeout")
        .with_resolver(dns.clone())
        .with_platform_tls()
        .expect("platform trust");
    let worker = trial.host.network().with_drivers(&trial.driver);
    let vault = profile::vault(&trial.host);
    let target = TrackerTarget {
        scope: trial.client.scope,
        binding: trial.binding,
        protocol: TrackerProtocol::Https,
        slot: TrackerSlot::Initial(NonZeroU16::MIN),
    };
    let announce =
        |policy| worker.announce(policy, target, &vault.trackers(&client), &Clock, false);
    let forbidden = Err(WorkerError::Tracker(TrackerError::Forbidden));
    let closed = apply(&trial, true, [OutboundTcp].into());
    assert_eq!(announce(&closed), forbidden);
    assert_eq!(dns.0.load(Ordering::Relaxed), 0);
    let policy = apply(&trial, true, [OutboundTcp, HttpsTracker].into());
    trial.driver.start_transfer(&trial.task()).expect("start");
    let reply = announce(&policy);
    if private {
        let grant = cut::action(&trial);
        let selection = trial
            .task()
            .confirmed_selection()
            .expect("private selection");
        for scheme in [TrackerProtocol::Http, TrackerProtocol::Udp] {
            assert_eq!(
                trial.driver.connect_peers(&grant, selection, scheme, &[]),
                Err(TrackerError::Forbidden)
            );
        }
    }
    if private || case == "trusted" {
        assert!(matches!(
            reply,
            Ok(AnnounceProgress::Sent { offered: 1, .. })
        ));
        verify_download(&trial, &seed);
    } else {
        assert_eq!(reply, forbidden);
        assert!(seed.peer_id().is_none());
        assert_eq!(seed.bytes(), 0);
    }
    let withdrawn = apply(&trial, false, Default::default());
    assert_eq!(announce(&withdrawn), forbidden);
    assert_eq!(dns.0.load(Ordering::Relaxed), 1);
    trial.driver.close().expect("close");
    if private || case == "trusted" {
        seed.finish();
    }
}
