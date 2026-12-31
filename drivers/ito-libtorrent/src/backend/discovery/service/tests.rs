//! The wire stub owns all replies and never binds or resolves an address.

use super::*;
use std::sync::{Mutex, mpsc};

mod listener;
mod wire;
use wire::fixture;

const A: [u8; 20] = [1; 20];
const B: [u8; 20] = [2; 20];

fn peer(port: u16) -> SocketAddr {
    ([11, 1, 1, 1], port).into()
}

fn endpoint() -> Option<(IpAddr, Vec<SocketAddr>)> {
    Some(([10, 1, 1, 1].into(), vec![peer(2000)]))
}

#[test]
fn a_pending_admission_opens_on_bootstrap_and_only_the_final_subscriber_closes() {
    let (service, probe) = fixture();
    let first = service.acquire(A).expect("unresolved");
    assert_eq!(first.health(), DhtStatus::Waiting);
    assert!(first.poll().expect("pending").is_empty());
    assert_eq!(probe.lock().expect("probe").opened, 0);
    service.replace(endpoint()).expect("bootstrap");
    let second = service.acquire(A).expect("same topic");
    assert_eq!(probe.lock().expect("probe").opened, 1);
    assert!(probe.lock().expect("probe").queries.is_empty());
    assert!(first.poll().expect("lookup").is_empty());
    assert_eq!(first.health(), DhtStatus::Active);
    assert!(second.poll().expect("shared").is_empty());
    assert_eq!(probe.lock().expect("probe").queries, [A]);
    first.close().expect("first");
    assert!(probe.lock().expect("probe").released.is_empty());
    assert_eq!(probe.lock().expect("probe").closed, 0);
    second.close().expect("last");
    assert_eq!(probe.lock().expect("probe").closed, 1);
}

#[test]
fn a_slow_topic_keeps_only_the_newest_pages_and_a_replacement_receives_no_old_page() {
    let (service, probe) = fixture();
    service.replace(endpoint()).expect("configured");
    assert_eq!(probe.lock().expect("probe").opened, 0);
    let a = service.acquire(A).expect("a");
    let sibling = service.acquire(A).expect("sibling");
    let b = service.acquire(B).expect("b");
    a.poll().expect("a lookup");
    sibling.poll().expect("shared lookup");
    for port in 2000..=2000 + u16::try_from(PAGES).expect("bound") {
        probe.lock().expect("probe").reply(A, port);
        assert!(b.poll().expect("forward").is_empty());
    }
    assert_eq!(a.poll().expect("latest"), [peer(2001)]);
    assert_eq!(sibling.poll().expect("same page"), [peer(2001)]);
    a.close().expect("keep sibling");
    let fresh = service.acquire(A).expect("new permit");
    assert!(fresh.poll().expect("empty inbox").is_empty());
    sibling.close().expect("keep fresh");
    fresh.close().expect("release topic");
    assert_eq!(probe.lock().expect("probe").released, [A]);
    probe.lock().expect("probe").reply(A, 5000);
    assert!(b.poll().expect("discard stale").is_empty());
    let again = service.acquire(A).expect("regrant");
    assert!(again.poll().expect("new lookup").is_empty());
    assert_eq!(probe.lock().expect("probe").queries, [A, B, A]);
    drop(again);
    drop(b);
    assert_eq!(probe.lock().expect("probe").closed, 1);
}

#[test]
fn an_unhealthy_worker_drops_every_old_page_but_keeps_both_permits() {
    let (service, probe) = fixture();
    service.replace(endpoint()).expect("configured");
    probe.lock().expect("probe").fail_open = true;
    let first = service.acquire(A).expect("failed bootstrap");
    let other = service.acquire(B).expect("unaffected enrollment");
    assert_eq!(first.health(), DhtStatus::Failed);
    let start = Instant::now() + Duration::from_secs(10);
    {
        let mut state = probe.lock().expect("probe");
        state.fail_open = false;
        state.waiting = true;
    }
    first.poll_at(start).expect("not ready");
    assert_eq!(first.health(), DhtStatus::Waiting);
    assert!(probe.lock().expect("probe").queries.is_empty());
    probe.lock().expect("probe").waiting = false;
    first.poll_at(start).expect("first lookup");
    probe.lock().expect("probe").reply(A, 2333);
    other.poll_at(start).expect("forward");
    let generation = first.generation();
    probe.lock().expect("probe").fail_poll = true;
    assert!(other.poll_at(start).expect("recovery").is_empty());
    assert_eq!(first.health(), DhtStatus::Failed);
    assert_ne!(generation, service.generation());
    probe.lock().expect("probe").fail_poll = false;
    assert!(first.poll_at(start).expect("cooldown").is_empty());
    assert_eq!(probe.lock().expect("probe").opened, 1);
    let later = start + Duration::from_secs(10);
    assert!(first.poll_at(later).expect("no old page").is_empty());
    assert_eq!(first.health(), DhtStatus::Active);
    assert_eq!(probe.lock().expect("probe").opened, 2);
    other.poll_at(later).expect("reissued");
    assert_eq!(probe.lock().expect("probe").queries, [A, B, A, B]);
    service.replace(None).expect("network change");
    assert_eq!(first.health(), DhtStatus::Waiting);
    assert_eq!(probe.lock().expect("probe").closed, 2);
}

#[test]
fn replacing_a_full_table_requires_returning_a_permit_and_recycles_its_topic() {
    let (service, probe) = fixture();
    service.replace(endpoint()).expect("configured");
    assert!(matches!(
        service.acquire([0; 20]),
        Err(DriverError::Invalid)
    ));
    let mut permits = Vec::new();
    let limit = ito_domain::Session::MAX_DOWNLOADS.get();
    assert!(usize::from(limit) <= ito_lt_sys::MAX_DHT_TOPICS);
    for n in 1..=limit {
        let permit = service.acquire([n; 20]).expect("capacity");
        permit.poll().expect("lookup");
        permits.push(permit);
    }
    assert!(service.acquire(A).is_err());
    assert!(service.acquire([255; 20]).is_err());
    permits.pop().expect("full").close().expect("return");
    let next = service.acquire([255; 20]).expect("reuse");
    next.poll().expect("new topic");
    assert_eq!(probe.lock().expect("probe").opened, 1);
    assert_eq!(probe.lock().expect("probe").released, [[limit; 20]]);
    let later = Instant::now() + Duration::from_secs(31);
    next.poll_at(later).expect("renew");
    assert_eq!(
        probe.lock().expect("probe").queries.len(),
        usize::from(limit) + 2
    );
}

#[test]
fn a_failed_release_closes_the_worker_and_a_failed_close_cannot_be_reopened() {
    let (service, probe) = fixture();
    service.replace(endpoint()).expect("configured");
    let a = service.acquire(A).expect("a");
    let b = service.acquire(B).expect("b");
    a.poll().expect("lookup");
    probe.lock().expect("probe").fail_release = true;
    a.close().expect("synchronous fallback");
    assert_eq!(probe.lock().expect("probe").closed, 1);
    assert_eq!(b.health(), DhtStatus::Failed);
    b.poll_at(Instant::now() + Duration::from_secs(10))
        .expect("new worker");
    probe.lock().expect("probe").fail_close = true;
    assert_eq!(b.close(), Err(DriverError::Native));
    assert!(service.acquire(A).is_err());
    assert!(service.replace(endpoint()).is_err());
    assert_eq!(probe.lock().expect("probe").opened, 2);
}

#[test]
fn a_withdrawal_waits_for_an_inflight_poll_without_holding_the_handoff_lock() {
    let (service, probe) = fixture();
    service.replace(endpoint()).expect("configured");
    let a = service.acquire(A).expect("a");
    let b = service.acquire(B).expect("b");
    b.poll().expect("authorize b");
    let (entered, started) = mpsc::sync_channel(0);
    let (resume, proceed) = mpsc::sync_channel(0);
    probe.lock().expect("probe").gate = Some((entered, proceed));
    let caller = std::thread::spawn(move || {
        a.poll().expect("poll");
        a
    });
    started.recv().expect("inside wire");
    assert!(service.0.state.try_lock().is_ok());
    assert!(b.poll().expect("other poll yields").is_empty());
    let withdraw = std::thread::spawn(move || b.close());
    let deadline = Instant::now() + Duration::from_secs(10);
    while service.0.state.lock().expect("handoff").waiting == 0 {
        assert!(Instant::now() < deadline && !withdraw.is_finished());
        std::thread::yield_now();
    }
    assert!(!withdraw.is_finished());
    resume.send(()).expect("finish poll");
    let a = caller.join().expect("owner");
    withdraw.join().expect("withdrawal").expect("synchronous");
    assert_eq!(probe.lock().expect("probe").released, [B]);
    a.close().expect("shutdown");
    assert_eq!(probe.lock().expect("probe").closed, 1);
}

#[test]
fn a_panicking_transfer_releases_only_its_own_grant() {
    let (service, probe) = fixture();
    service.replace(endpoint()).expect("configured");
    let a = service.acquire(A).expect("a");
    let b = service.acquire(B).expect("b");
    a.poll().expect("a query");
    b.poll().expect("b query");
    let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _held = a;
        panic!("transfer interrupted");
    }));
    assert!(unwind.is_err());
    assert_eq!(probe.lock().expect("probe").released, [A]);
    assert_eq!(probe.lock().expect("probe").closed, 0);
    service.replace(endpoint()).expect("same interface");
    probe.lock().expect("probe").reply(B, 3232);
    assert_eq!(b.poll().expect("unaffected"), [peer(3232)]);
    b.close().expect("last");
    assert_eq!(probe.lock().expect("probe").closed, 1);
}

#[test]
fn an_unconfirmed_last_close_cannot_be_retried_into_success() {
    let (service, probe) = fixture();
    service.replace(endpoint()).expect("configured");
    let mut a = service.acquire(A).expect("a");
    a.poll().expect("authorized");
    probe.lock().expect("probe").fail_close = true;
    assert_eq!(a.withdraw(), Err(DriverError::Native));
    assert_eq!(a.withdraw(), Err(DriverError::Native));
    assert_eq!(a.health(), DhtStatus::Failed);
    assert!(a.poll().is_err());
    assert_eq!(service.replace(None), Err(DriverError::Native));
    assert_eq!(service.replace(None), Err(DriverError::Native));
    assert!(matches!(service.acquire(B), Err(DriverError::Native)));
    assert_eq!(a.close(), Err(DriverError::Native));
    assert_eq!(probe.lock().expect("probe").opened, 1);
    assert_eq!(probe.lock().expect("probe").closed, 1);
}

#[test]
fn two_withdrawals_and_replacement_wait_for_the_same_unconfirmed_owner() {
    let (service, probe) = fixture();
    service.replace(endpoint()).expect("configured");
    let a = service.acquire(A).expect("a");
    let b = service.acquire(B).expect("b");
    a.poll().expect("authorize a");
    b.poll().expect("authorize b");
    let (entered, started) = mpsc::sync_channel(0);
    let (resume, proceed) = mpsc::sync_channel(0);
    {
        let mut state = probe.lock().expect("probe");
        state.gate = Some((entered, proceed));
        state.fail_poll = true;
        state.fail_close = true;
    }
    let refreshing = service.clone();
    let (done, held) = mpsc::sync_channel(0);
    let caller = std::thread::spawn(move || {
        let result = a.poll();
        done.send(result).expect("reply");
        a.close()
    });
    started.recv().expect("inside wire");
    let withdraw = std::thread::spawn(move || b.close());
    let replace = std::thread::spawn(move || refreshing.replace(None));
    let deadline = Instant::now() + Duration::from_secs(10);
    while service.0.state.lock().expect("handoff").waiting != 2 {
        assert!(Instant::now() < deadline && !withdraw.is_finished() && !replace.is_finished());
        std::thread::yield_now();
    }
    resume.send(()).expect("fail poll");
    assert_eq!(held.recv().expect("poll result"), Err(DriverError::Native));
    for participant in [withdraw, replace, caller] {
        assert_eq!(
            participant.join().expect("released"),
            Err(DriverError::Native)
        );
    }
    assert!(service.acquire(A).is_err());
    assert_eq!(probe.lock().expect("probe").opened, 1);
    assert_eq!(probe.lock().expect("probe").closed, 1);
}

#[test]
fn a_lost_sibling_close_invalidates_the_remaining_readback_before_its_next_pump() {
    let (service, probe) = fixture();
    service.replace(endpoint()).expect("configured");
    let first = service.acquire(A).expect("first");
    let last = service.acquire(B).expect("sibling");
    first.poll().expect("query");
    {
        let mut state = probe.lock().expect("probe");
        state.fail_release = true;
        state.fail_close = true;
    }
    assert!(last.confirmed());
    assert_eq!(first.close(), Err(DriverError::Native));
    assert!(!last.confirmed());
    assert_eq!(last.close(), Err(DriverError::Native));
}

#[test]
fn replacing_both_families_shrinks_the_first_allocation_before_the_other_grows() {
    use crate::DiscoveryConfig;
    // Keep both permits through two complete reallocations. Even if a
    // socket cannot bind, the configured contacts still count.
    let mut config = DiscoveryConfig::pending();
    let turns = Arc::new(Mutex::new(Vec::new()));
    for family in &mut config.families {
        let log = turns.clone();
        family.service = Service::new(move |_, nodes| {
            log.lock().expect("log").push(nodes.len());
            Err(NativeError::Failed)
        });
    }
    let _admission = config.open(None, true, A).expect("dual");
    let local = peer(0).ip();
    let local6: IpAddr = "2001:4860:1::1".parse().expect("v6");
    let four: Vec<_> = (2000..2015).map(peer).collect();
    let six: Vec<_> = (2000..2015).map(|p| SocketAddr::new(local6, p)).collect();
    for (n, m) in [(1, 15), (15, 1), (1, 15)] {
        config
            .update(&[(local, &four[..n]), (local6, &six[..m])])
            .expect("routes");
    }
    let log = turns.lock().expect("log");
    assert_eq!(log.len(), 6);
    assert_eq!(&log[2..], [1, 15, 1, 15]);
}
