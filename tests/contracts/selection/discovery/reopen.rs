//! Withdrawal clears the roster. A replacement must get its own
//! candidates without invalidating the station's regular schedule.

use super::*;
use std::cell::RefCell;

fn replace(t: &Trial, connections: u32) -> NetworkSnapshot {
    configure_route(
        t,
        SourcePrivacy::Public,
        [OutboundTcp, HttpTracker].into(),
        NetworkLimits::new(Some(connections), Some(65536), Some(8192)).expect("updated limit"),
    )
}

#[test]
fn a_new_route_without_peers_can_refresh_once_before_the_regular_interval() {
    let t = Trial::new();
    let first = setup(&t, SourcePrivacy::Public);
    let worker = t.host.network().with_drivers(&t.driver);
    let events = RefCell::new(Vec::new());
    let client = ClientFn(|request: &Announce, current: &dyn Fn() -> bool| {
        assert!(current());
        events.borrow_mut().push(request.event);
        Ok(reply())
    });
    let send = |policy, second| worker.announce(policy, target(&t), &client, &Clock(second), false);
    let after = Duration::from_secs(7200);
    assert!(matches!(send(&first, 0), Ok(AnnounceProgress::Sent { .. })));
    let renewed = replace(&t, 5);
    assert_eq!(
        send(&renewed, 5),
        Ok(AnnounceProgress::Sent {
            event: TrackerEvent::Update,
            offered: 1,
            after
        })
    );
    assert_eq!(
        send(&renewed, 10),
        Ok(AnnounceProgress::Deferred(Duration::from_secs(7195)))
    );
    assert_eq!(
        events.into_inner(),
        [TrackerEvent::Started, TrackerEvent::Update]
    );
    assert_eq!(t.driver.peers.get(), 2);
    assert_eq!(t.host.scheduler.usage(), Ok(Default::default()));
}

#[test]
fn rapid_replacements_respect_both_the_station_minimum_and_the_local_floor() {
    for (minimum, delay) in [
        (0, 5),
        (2, 5),
        (19, 19),
        (7200, 7200),
        (u32::MAX, u64::from(u32::MAX)),
    ] {
        let t = Trial::new();
        let first = setup(&t, SourcePrivacy::Public);
        let worker = t.host.network().with_drivers(&t.driver);
        let client = ClientFn(|_: &Announce, current: &dyn Fn() -> bool| {
            assert!(current());
            Ok(TrackerReply {
                min_interval: minimum,
                ..reply()
            })
        });
        let send =
            |policy, second| worker.announce(policy, target(&t), &client, &Clock(second), false);
        assert!(matches!(send(&first, 0), Ok(AnnounceProgress::Sent { .. })));
        let second = replace(&t, 5);
        assert_eq!(
            send(&second, 1),
            Ok(AnnounceProgress::WaitingForInterval(Duration::from_secs(
                delay - 1
            )))
        );
        let third = replace(&t, 6);
        let final_second = Ok(AnnounceProgress::WaitingForInterval(Duration::from_secs(1)));
        assert_eq!(send(&third, delay - 1), final_second);
        assert_eq!(t.driver.peers.get(), 1);
        assert!(matches!(
            send(&third, delay),
            Ok(AnnounceProgress::Sent {
                event: TrackerEvent::Update,
                ..
            })
        ));
        let fourth = replace(&t, 7);
        assert_eq!(send(&fourth, 2 * delay - 1), final_second);
        assert_eq!(t.driver.peers.get(), 2);
    }
}

#[test]
fn the_last_monotonic_second_cannot_truncate_a_station_minimum() {
    let t = Trial::new();
    let first = setup(&t, SourcePrivacy::Public);
    let worker = t.host.network().with_drivers(&t.driver);
    let client = ClientFn(|_: &Announce, _: &dyn Fn() -> bool| {
        Ok(TrackerReply {
            min_interval: u32::MAX,
            ..reply()
        })
    });
    let send = |policy, second| worker.announce(policy, target(&t), &client, &Clock(second), false);
    let requested = Duration::from_secs(u64::from(u32::MAX));
    assert!(
        matches!(send(&first, u64::MAX - 1), Ok(AnnounceProgress::Sent { after, .. }) if after == requested)
    );
    let second = replace(&t, 5);
    assert_eq!(
        send(&second, u64::MAX),
        Ok(AnnounceProgress::WaitingForInterval(
            requested - Duration::from_secs(1)
        ))
    );
    assert_eq!(t.driver.peers.get(), 1);
}

#[test]
fn a_live_peer_defers_renewal_and_an_outage_still_observes_failure_backoff() {
    let t = Trial::new();
    let first = setup(&t, SourcePrivacy::Public);
    let worker = t.host.network().with_drivers(&t.driver);
    let client = ClientFn(|request: &Announce, _: &dyn Fn() -> bool| {
        if request.event == TrackerEvent::Started {
            Ok(reply())
        } else {
            Err(TrackerError::Timeout)
        }
    });
    let send = |policy, second| worker.announce(policy, target(&t), &client, &Clock(second), false);
    assert!(matches!(send(&first, 0), Ok(AnnounceProgress::Sent { .. })));
    let second = replace(&t, 5);
    t.driver.connected.set(true);
    for elapsed in [1, 6] {
        assert_eq!(
            send(&second, elapsed),
            Ok(AnnounceProgress::Deferred(Duration::from_secs(
                7200 - elapsed
            )))
        );
    }
    t.driver.connected.set(false);
    assert_eq!(
        send(&second, 7),
        Err(WorkerError::Tracker(TrackerError::Timeout))
    );
    let third = replace(&t, 6);
    assert!(matches!(
        send(&third, 13),
        Ok(AnnounceProgress::Deferred(_))
    ));
    assert_eq!(t.driver.peers.get(), 1);
}
