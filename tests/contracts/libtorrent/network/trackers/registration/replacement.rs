//! Replacing a registration consumes one verified closure. Inspect the
//! ceiling separately so these offline tests never grant a listener.

#[path = "replacement/proof.rs"]
mod proof;
#[path = "replacement/retained.rs"]
mod retained;

use super::*;
use ito_domain::NetworkCapability::{LocalDiscovery, LocalNetwork, PortMapping, Utp};
use ito_libtorrent::ListenerConfig;
use std::{num::NonZeroU32, sync::Barrier};

fn endpoint(local: u8, index: u32, port: u16) -> ListenerConfig {
    ListenerConfig::new(
        Ipv4Addr::new(192, 168, 100, local),
        NonZeroU32::new(index).expect("interface"),
        port,
    )
    .expect("private endpoint")
}

fn listener() -> ListenerConfig {
    endpoint(5, 1, 65000)
}

fn inbound(driver: &Driver) -> NetworkCapabilities {
    let features = [Listen, Utp, PortMapping, LocalNetwork, LocalDiscovery].into();
    let request = NetworkSettings::new(features, settings().limits().expect("limits"))
        .expect("possible inbound routes");
    driver.route_ceiling(request).intersect(features)
}

fn denied(t: &Trial, action: &NetworkAction) {
    assert_eq!(
        t.driver.replace_listener(action, Some(listener())),
        Err(DriverError::Unauthorized)
    );
}

fn withdraw(t: &Trial) -> NetworkAction {
    step(t, &configure(&t.host, CLOSED), Ready(CLOSED))
}

#[test]
fn changing_then_removing_the_listener_keeps_the_same_writer_and_verified_pieces() {
    for complete in [false, true] {
        replace_on_verified_writer(complete);
    }
}

fn replace_on_verified_writer(complete: bool) {
    let t = tracked(pieces::metadata());
    let task = retained::prepare(&t, complete);
    let choice = task.confirmed_selection().expect("installed");
    let totals = t.db.totals();
    let ceiling = t.driver.network_capabilities();
    let before = t.settle();
    let disk = t.driver.disk_stats(t.binding).expect("before change");
    assert_eq!(t.driver.have(t.binding, 0), Ok(true));
    assert_eq!(t.driver.have(t.binding, 1), Ok(complete));

    let policy = configure(&t.host, settings());
    let preparing = step(&t, &policy, Prepared(CLOSED));
    assert!(preparing.needs_activation());
    denied(&t, &preparing);
    let active = step(&t, &policy, Ready(settings()));
    assert_eq!(active.stage, NetworkStage::Activate(preparing.sequence));
    denied(&t, &active);
    let original = t
        .driver
        .tracker_identity(&active, choice)
        .expect("identity");
    assert_eq!(original.port, None);
    assert_eq!(original.left, if complete { 0 } else { 7 });
    let closed = withdraw(&t);
    assert_eq!(inbound(&t.driver), NetworkCapabilities::NONE);
    assert_eq!(t.driver.replace_listener(&closed, Some(listener())), Ok(()));
    assert_eq!(inbound(&t.driver), [Listen, Utp].into());
    assert_eq!(t.driver.network_capabilities(), ceiling);
    assert_eq!(
        t.driver.start_transfer(&task),
        Err(DriverError::Unauthorized)
    );
    assert!(t.driver.tracker_identity(&active, choice).is_err());
    observed(&t.driver, &closed, CLOSED);
    assert_eq!(t.settle(), before);

    let policy = configure(&t.host, settings());
    let next = step(&t, &policy, Prepared(CLOSED));
    denied(&t, &closed);
    assert_eq!(
        t.driver.replace_listener(&next, None),
        Err(DriverError::Unauthorized)
    );
    let active = step(&t, &policy, Ready(settings()));
    let same = t
        .driver
        .tracker_identity(&active, choice)
        .expect("same writer");
    assert_eq!(same.port, None);
    assert!(same.peer_id == original.peer_id && same.key == original.key);
    assert_eq!(same.left, original.left);
    let revoked = withdraw(&t);
    assert!(revoked.sequence > closed.sequence);
    denied(&t, &closed);
    for _ in 0..2 {
        assert_eq!(t.driver.replace_listener(&revoked, None), Ok(()));
        denied(&t, &revoked);
        assert_eq!(inbound(&t.driver), NetworkCapabilities::NONE);
    }
    observed(&t.driver, &revoked, CLOSED);
    assert_eq!(t.driver.network_capabilities(), ceiling);
    assert_eq!(t.driver.have(t.binding, 0), Ok(true));
    assert_eq!(t.driver.have(t.binding, 1), Ok(complete));
    assert!(!t.settle().needs_recheck);
    let after = t.driver.disk_stats(t.binding).expect("after change");
    assert_eq!(after.read_requests, disk.read_requests);
    assert_eq!(after.read_bytes, disk.read_bytes);
    assert_eq!(after.write_bytes, disk.write_bytes);
    assert_eq!(retained::read(&t, choice, 0), pieces::first());
    if complete {
        assert_eq!(retained::read(&t, choice, 1), b"aaatail");
    }
    assert_eq!(t.snapshot(), task);
    assert_eq!(t.db.totals(), totals);
    t.driver.close().expect("close");
}

#[test]
fn only_the_exact_registration_can_replay_a_closed_sequence() {
    let t = tracked(pieces::metadata());
    t.confirm(&[file(2)]);
    let closed = withdraw(&t);
    let replace = |config| t.driver.replace_listener(&closed, Some(config));
    let extend = |local: ListenerConfig, prefix, gateway| {
        local
            .with_local_discovery(prefix)
            .expect("subnet")
            .with_mapping(Ipv4Addr::new(192, 168, 100, gateway))
            .expect("mapping")
    };
    let original = extend(listener(), 24, 1);
    assert_eq!(replace(original.clone()), Ok(()));
    for other in [
        extend(endpoint(6, 1, 65000), 24, 1),
        extend(endpoint(5, 2, 65000), 24, 1),
        extend(endpoint(5, 1, 65001), 24, 1),
        extend(listener(), 25, 1),
        extend(listener(), 24, 2),
        original
            .clone()
            .with_ipv6("2001:4860:1::1".parse().expect("v6"))
            .expect("dual"),
    ] {
        assert_eq!(replace(other), Err(DriverError::Unauthorized));
        assert_eq!(replace(extend(listener(), 24, 1)), Ok(()));
    }
    assert_eq!(
        t.driver.replace_listener(&closed, None),
        Err(DriverError::Unauthorized)
    );
    assert_eq!(
        inbound(&t.driver),
        [Listen, Utp, PortMapping, LocalNetwork, LocalDiscovery].into()
    );
    assert_eq!(committed(&t.host, t.binding), closed);
    observed(&t.driver, &closed, CLOSED);
    t.driver.close().expect("close");
}

#[test]
fn concurrent_replacements_publish_exactly_one_complete_registration() {
    let t = tracked(pieces::metadata());
    t.confirm(&[file(2)]);
    let closed = withdraw(&t);
    let local = listener().with_local_discovery(24).expect("subnet");
    let mapped = listener()
        .with_mapping(Ipv4Addr::new(192, 168, 100, 1))
        .expect("gateway");
    let barrier = Barrier::new(2);
    let replace = |config| t.driver.replace_listener(&closed, Some(config));
    let race = |config| {
        barrier.wait();
        replace(config)
    };
    let result = std::thread::scope(|scope| {
        let first = scope.spawn(|| race(local.clone()));
        let second = race(mapped.clone());
        [first.join().expect("first caller"), second]
    });
    let expected = match result {
        [Ok(()), Err(DriverError::Unauthorized)] => {
            [Listen, Utp, LocalDiscovery, LocalNetwork].into()
        }
        [Err(DriverError::Unauthorized), Ok(())] => [Listen, Utp, PortMapping].into(),
        _ => panic!("expected exactly one effective configuration"),
    };
    assert_eq!(inbound(&t.driver), expected);
    assert_eq!([replace(local), replace(mapped)], result);
    assert_eq!(inbound(&t.driver), expected);
    observed(&t.driver, &closed, CLOSED);
    t.driver.close().expect("close");
}
