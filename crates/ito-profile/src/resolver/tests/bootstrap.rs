//! Bootstrap lookups share names and capacity without claiming both worker slots.

use super::*;

#[test]
fn a_blocked_bootstrap_leaves_a_tracker_slot_even_after_the_profile_reopens() {
    let (lookups, requests) = controlled();
    let tracker = Cache::new(lookups.clone());
    let bootstrap = tracker.bootstrap();
    let pending = Err(TrackerError::Busy);
    assert_eq!(read(bootstrap.as_ref(), "first.invalid"), pending);
    let (first, reply) = requests.recv_timeout(Duration::from_secs(5)).expect("DHT");
    assert_eq!(first, "first.invalid.");
    assert_eq!(read(&tracker, "FIRST.invalid."), pending);
    assert_eq!(read(bootstrap.as_ref(), "second.invalid"), pending);
    assert_eq!(read(&tracker, "tracker.invalid"), pending);
    let (site, answer) = requests
        .recv_timeout(Duration::from_secs(5))
        .expect("tracker");
    assert_eq!(site, "tracker.invalid.");
    assert!(requests.try_recv().is_err());
    let ip = Ipv4Addr::new(11, 0, 0, 1);
    answer.send(Ok(vec![ip])).expect("answer");
    eventually(|| lookups.outstanding() == 1);
    assert_eq!(read(&tracker, "tracker.invalid"), Ok(vec![ip]));
    assert_eq!(read(bootstrap.as_ref(), "TRACKER.INVALID."), Ok(vec![ip]));
    tracker.close();
    assert_eq!(
        read(bootstrap.as_ref(), "tracker.invalid"),
        Err(TrackerError::Cancelled)
    );

    let reopened = Cache::new(lookups.clone());
    let next = reopened.bootstrap();
    assert_eq!(read(next.as_ref(), "second.invalid"), pending);
    assert_eq!(read(&reopened, "new.invalid"), pending);
    let (name, fresh) = requests
        .recv_timeout(Duration::from_secs(5))
        .expect("new tracker");
    assert_eq!(name, "new.invalid.");
    reply.send(Ok(vec![ip])).expect("late DHT");
    fresh.send(Ok(vec![ip])).expect("new answer");
    eventually(|| lookups.idle());
    assert_eq!(read(next.as_ref(), "first.invalid"), pending);
    let (name, retry) = requests
        .recv_timeout(Duration::from_secs(5))
        .expect("retry");
    assert_eq!(name, first);
    retry.send(Ok(vec![ip])).expect("fresh DHT");
    eventually(|| lookups.idle());
    assert_eq!(read(&reopened, "first.invalid"), Ok(vec![ip]));
    assert!(requests.try_recv().is_err());
}

#[test]
fn an_outstanding_tracker_leaves_room_for_bootstrap_without_expanding_the_total_limit() {
    let (lookups, requests) = controlled();
    let tracker = Cache::new(lookups.clone());
    let bootstrap = tracker.bootstrap();
    let pending = Err(TrackerError::Busy);
    assert_eq!(read(&tracker, "tracker.invalid"), pending);
    let (name, first) = requests
        .recv_timeout(Duration::from_secs(5))
        .expect("tracker");
    assert_eq!(name, "tracker.invalid.");
    assert_eq!(read(bootstrap.as_ref(), "first.invalid"), pending);
    let (name, second) = requests.recv_timeout(Duration::from_secs(5)).expect("DHT");
    assert_eq!(name, "first.invalid.");
    for cache in [bootstrap.as_ref(), &tracker] {
        assert_eq!(read(cache, "other.invalid"), pending);
    }
    assert!(requests.try_recv().is_err());
    first.send(Err(TrackerError::Unavailable)).expect("site");
    second
        .send(Err(TrackerError::Unavailable))
        .expect("bootstrap");
    eventually(|| lookups.idle());
    assert!(requests.try_recv().is_err());
}
