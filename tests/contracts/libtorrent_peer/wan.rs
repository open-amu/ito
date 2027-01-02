//! The isolated runner supplies only isolated global-shaped addresses.
//! Never contact a remote peer, use external DNS or rely on Internet uptime.

use super::*;
use ito_domain::{
    NetworkCapabilities, NetworkContext, NetworkLimits, NetworkSettings, SharingCondition,
    SharingGoal, SharingPolicy, SourcePrivacy,
};
use ito_ports::{
    clock::MonotonicClock,
    network::{NetworkDriver, NetworkInspection, NetworkSessionStore, TrackerDriver, TrackerError},
    sharing::SharingReply,
};
use ito_runtime::{AnnounceProgress, NetworkProgress, NetworkSnapshot, TrackerSlot, TrackerTarget};
use peer::Peer;
use std::num::NonZeroU16;
use tracker::Station;

#[path = "wan/crash.rs"]
mod crash;
#[path = "../../faults/wan.rs"]
mod cut;
#[path = "wan/discovery.rs"]
mod discovery;
#[path = "wan/gateway.rs"]
mod gateway;
#[path = "wan/inbound.rs"]
mod inbound;
#[path = "wan/interruption.rs"]
mod interruption;
#[path = "wan/managed.rs"]
mod managed;
#[path = "wan/peer.rs"]
mod peer;
#[path = "wan/pex.rs"]
mod pex;
#[path = "wan/profile.rs"]
mod profile;
#[path = "wan/proxy.rs"]
mod proxy;
#[path = "wan/tls.rs"]
mod tls;
#[path = "wan/tracker.rs"]
mod tracker;
#[path = "wan/tracker_ipv6.rs"]
mod tracker_ipv6;

pub(super) fn isolated() -> bool {
    if std::env::var_os("ITO_ISOLATED_WAN").is_none() {
        return false;
    }
    assert_eq!(std::env::consts::OS, "linux");
    let routes = std::fs::read_to_string("/proc/net/route").expect("route inspection");
    assert!(
        routes
            .lines()
            .skip(1)
            .all(|line| line.split_whitespace().next() == Some("lo"))
    );
    let table = std::fs::read_to_string("/proc/net/dev").expect("local interfaces");
    let devices = table
        .lines()
        .skip(2)
        .map(|line| line.split_once(':').expect("interface").0.trim())
        .collect::<Vec<_>>();
    assert_eq!(devices, ["lo"]);
    assert!(TcpListener::bind(("11.0.0.1", 0)).is_ok());
    true
}

struct Clock;
impl MonotonicClock for Clock {
    fn elapsed(&self) -> Duration {
        Duration::ZERO
    }
}

fn policy<D>(t: &Trial<D>, open: bool) -> NetworkSnapshot {
    apply(t, open, Libtorrent::<WriteHandle>::tracker_capabilities())
}

fn apply<D>(t: &Trial<D>, open: bool, caps: NetworkCapabilities) -> NetworkSnapshot {
    configure(t, open, caps, open)
}

fn configure<D>(
    t: &Trial<D>,
    open: bool,
    caps: NetworkCapabilities,
    available: bool,
) -> NetworkSnapshot {
    let worker = t.host.network().with_drivers(&t.driver);
    let all = NetworkCapabilities::ALL;
    let settings = if open {
        NetworkSettings::new(
            caps,
            NetworkLimits::new(Some(4), Some(2_000_000), Some(1_000_000)).expect("limits"),
        )
        .expect("policy")
    } else {
        NetworkSettings::CLOSED
    };
    let context = NetworkContext {
        build: all,
        user: all,
        source: all,
        driver: t.driver.network_capabilities().expect("admitted driver"),
        probe: all,
        privacy: if t.driver.accepts_network_source(SourcePrivacy::Private) {
            SourcePrivacy::Private
        } else {
            SourcePrivacy::Public
        },
        output_authorized: true,
    };
    let current = worker.policy().expect("policy");
    let next = worker
        .configure(&current, settings, Default::default())
        .expect("configure");
    poll("apply and observe tracker policy", || {
        let target = worker.prepare(&next, t.binding).expect("target");
        match worker.drive(&target, context).expect("physical readback") {
            NetworkProgress::Ready(actual) => {
                assert_eq!(actual, settings);
                Some(())
            }
            NetworkProgress::Deferred(ito_ports::network::NetworkHold::ListenerUnavailable(
                delay,
            )) if open && !available => {
                assert!(!delay.is_zero() && delay <= std::time::Duration::from_secs(30));
                Some(())
            }
            _ => None,
        }
    });
    next
}

fn announce<D>(
    t: &Trial<D>,
    policy: &NetworkSnapshot,
    protocol: ito_ports::network::TrackerProtocol,
    ordinal: u16,
) {
    let target = TrackerTarget {
        scope: t.client.scope,
        binding: t.binding,
        protocol,
        slot: TrackerSlot::Initial(NonZeroU16::new(ordinal).expect("slot")),
    };
    let transport = ito_tracker::Client::new(Duration::from_secs(10)).expect("timeout");
    let worker = t.host.network().with_drivers(&t.driver);
    let vault = profile::vault(&t.host);
    let step = worker
        .announce(policy, target, &vault.trackers(&transport), &Clock, false)
        .expect("announce");
    assert!(matches!(step, AnnounceProgress::Sent { offered: 1, .. }));
    assert_eq!(
        worker.announce(policy, target, &vault.trackers(&transport), &Clock, false),
        Ok(AnnounceProgress::Deferred(Duration::from_secs(30)))
    );
}

fn measure(phase: &str, bytes: u64, started: Instant) {
    println!(
        "\nITO_WAN phase={phase} bytes={bytes} elapsed_us={}",
        started.elapsed().as_micros().max(1)
    );
}

fn revoke(t: &Trial) {
    let status = || {
        t.host
            .store
            .network_status(t.host.history, t.binding)
            .expect("status")
            .latest
            .expect("assignment")
            .action
    };
    let old = status();
    let NetworkInspection::Observed(live) = t.driver.inspect_network(&old) else {
        panic!("no proof of an active public route")
    };
    assert!(live.matches(&old));
    assert!(live.connections.http_tracker > 0);
    assert_eq!(live.connections.ipv4, live.connections.tcp_out);
    assert_eq!(live.connections.inbound, 0);
    assert_eq!(live.connections.local_network, 0);
    let key = t.task().confirmed_selection().expect("selection");
    let started = Instant::now();
    policy(t, false);
    let closed = status();
    assert!(closed.sequence > old.sequence);
    let NetworkInspection::Observed(readback) = t.driver.inspect_network(&closed) else {
        panic!("no withdrawal proof")
    };
    assert!(readback.matches(&closed));
    assert_eq!(readback.actual, NetworkSettings::CLOSED);
    assert_eq!(readback.connections, Default::default());
    measure("revoke", 0, started);
    assert!(matches!(
        t.driver.tracker_identity(&old, key),
        Err(TrackerError::Forbidden | TrackerError::Cancelled)
    ));
}

#[test]
fn isolated_wan_rechecks_partial_bytes_and_shares_only_after_a_new_grant() {
    if !isolated() {
        return;
    }
    let early = Peer::partial();
    let first = if std::env::var_os("ITO_WAN_NETEM").is_none() {
        Station::udp(&early)
    } else {
        Station::http(&early)
    };
    let seed = Peer::seed();
    let second = if std::env::var_os("ITO_WAN_NETEM").is_none() {
        Station::udp(&seed)
    } else {
        Station::http(&seed)
    };
    let leech = Peer::leech();
    let third = Station::http(&leech);
    let (storage, id) = profile::create(&[&first, &second, &third]);
    crash::kill_paused(&storage, id);
    first.check(&early);
    assert_eq!(early.bytes(), 4 * 16384);
    let previous_port = early.port();
    early.finish();
    // Leave the old candidate reachable. Neither the new picker nor a
    // partially invalid batch may reconnect to it before or after a grant.
    let old = TcpListener::bind(("11.0.0.1", previous_port)).expect("old candidate");
    old.set_nonblocking(true)
        .expect("inspect pending connections");
    let trial = profile::restart(storage, id);
    transfer::wait_for_pieces(&trial, 0..4);
    let fresh = policy(&trial, true);
    profile::allocation(&trial.storage, Some(trial.binding));
    trial
        .driver
        .start_transfer(&trial.task())
        .expect("allow transfer");
    let active = trial
        .host
        .store
        .network_status(trial.host.history, trial.binding)
        .expect("network")
        .latest
        .expect("grant")
        .action;
    let key = trial
        .task()
        .confirmed_selection()
        .expect("restored selection");
    let filtered = (Ipv4Addr::LOCALHOST, previous_port).into();
    let batches = |peers: &[std::net::SocketAddr]| {
        trial
            .driver
            .connect_peers(&active, key, second.protocol, peers)
    };
    assert_eq!(
        batches(&[old.local_addr().expect("candidate"), filtered]),
        Err(TrackerError::Invalid)
    );
    assert_eq!(batches(&[filtered; 129]), Err(TrackerError::Limit));
    let started = Instant::now();
    announce(&trial, &fresh, second.protocol, 2);
    transfer::wait_for_pieces(&trial, 0..16);
    measure("download", 12 * 16384, started);
    second.check(&seed);
    assert_eq!(seed.bytes(), 12 * 16384);
    assert_eq!(
        std::fs::read(&layout::payloads(&trial.directory, 1)[0]).expect("selected file"),
        peer::payload()
    );
    let checkpoints = trial.host.checkpoints(&trial.driver);
    assert!(
        checkpoints
            .completion(trial.binding)
            .expect("possession")
            .all_verified()
    );
    let goal = SharingGoal::any(&[SharingCondition::UploadedBytes(524288)]).expect("goal");
    checkpoints
        .configure_sharing(trial.binding, SharingPolicy::Seed(goal))
        .expect("sharing");
    poll("activate sharing", || {
        let result = checkpoints.drive_sharing(trial.binding).expect("share");
        (result == SharingReply::Active).then_some(())
    });
    let started = Instant::now();
    announce(&trial, &fresh, third.protocol, 3);
    poll("upload to independently verifying leecher", || {
        trial.driver.pump(trial.binding).expect("drive");
        (leech.bytes() == 262144).then_some(())
    });
    measure("upload", 262144, started);
    third.check(&leech);
    assert!(!leech.disconnected());
    revoke(&trial);
    poll("socket withdrawal", || leech.disconnected().then_some(()));
    profile::allocation(&trial.storage, None);
    leech.finish();
    seed.finish();
    assert_eq!(
        old.accept().expect_err("no stale candidate").kind(),
        std::io::ErrorKind::WouldBlock
    );
    trial.retire();
}
