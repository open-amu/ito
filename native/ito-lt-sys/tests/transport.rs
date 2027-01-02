//! Physical settings belong to one native generation. New
//! owners start closed even when their predecessor retired while active.
#![cfg(feature = "native")]

use ito_lt_sys::{NativeError, TorrentSession, TorrentSlot, TrackerPolicy, Transport};

const META: &[u8] =
    b"d4:infod6:lengthi1e4:name1:x12:piece lengthi16384e6:pieces20:abcdefghijklmnopqrstee";

#[test]
fn every_transition_is_measured_and_close_does_not_lend_settings_to_the_next_owner() {
    let mut session = TorrentSession::open(64, META).expect("managed owner");
    let maximum = i32::MAX as u32 / 3 * 2;
    let cap: u32 = include!("../../../limits/bt_session_connections.inc");
    assert_eq!(
        Transport::outbound_tcp(cap + 1, Some(maximum), Some(1)),
        None
    );
    let high = Transport::outbound_tcp(cap, Some(maximum), Some(1)).expect("maximum download");
    let low = Transport::outbound_tcp(1, Some(1), Some(maximum)).expect("maximum upload");
    let open = Transport::outbound_tcp(cap, None, None).expect("no rate limit");
    assert_eq!(session.inspect_transport(), Ok(Transport::CLOSED));
    for setting in [high, low, low, Transport::CLOSED, high, open, open] {
        assert_eq!(session.configure_transport(setting), Ok(()));
        assert_eq!(session.inspect_transport(), Ok(setting));
        assert_eq!(session.inspect_transport(), Ok(setting));
    }
    session.close().expect("retire");
    assert_eq!(session.configure_transport(low), Err(NativeError::Stale));
    assert_eq!(session.configure_transport(open), Err(NativeError::Stale));
    assert_eq!(session.inspect_transport(), Err(NativeError::Stale));
    assert_eq!(session.close(), Err(NativeError::Stale));
    let mut fresh = TorrentSession::open(64, META).expect("replacement");
    assert_eq!(session.configure_transport(open), Err(NativeError::Stale));
    assert_eq!(fresh.inspect_transport(), Ok(Transport::CLOSED));
    fresh
        .configure_transport(high)
        .expect("restore finite rates");
    assert_eq!(
        session.configure_transport(Transport::CLOSED),
        Err(NativeError::Stale)
    );
    assert_eq!(fresh.inspect_transport(), Ok(high));
    fresh.close().expect("retire replacement");
}

#[test]
fn only_an_absent_limit_can_authorize_an_unlimited_direction() {
    let maximum = i32::MAX as u32 / 3 * 2;
    for invalid in [0, maximum + 1, i32::MAX as u32, 0x8000_0000, u32::MAX] {
        for other in [None, Some(1)] {
            assert_eq!(Transport::outbound_tcp(1, Some(invalid), other), None);
            assert_eq!(Transport::outbound_tcp(1, other, Some(invalid)), None);
        }
    }
    assert_eq!(Transport::outbound_tcp(0, None, None), None);
    let mut session = TorrentSlot::reserve_trackers(64)
        .expect("tracker slot")
        .load(META)
        .expect("tracker owner");
    let policy = TrackerPolicy {
        http: true,
        ..TrackerPolicy::default()
    };
    for (down, up) in [
        (None, Some(maximum)),
        (Some(1), None),
        (None, None),
        (Some(maximum), Some(1)),
    ] {
        let grant = Transport::outbound_tcp(1, down, up).expect("allowed grant");
        assert_eq!(grant.limits(), Some((1, down, up)));
        session.configure_trackers(grant, policy).expect("install");
        assert_eq!(session.inspect_transport(), Ok(grant));
        assert_eq!(session.inspect_route().expect("route").transport, grant);
        let status = session.swarm().expect("observe physical rates");
        assert_eq!((status.download_limit, status.upload_limit), (down, up));
        assert!(!status.upload_enabled && !status.eligible);
    }
    session
        .configure_trackers(Transport::CLOSED, TrackerPolicy::default())
        .expect("withdraw");
    assert_eq!(
        session.inspect_route().expect("closed").transport,
        Transport::CLOSED
    );
    let status = session.swarm().expect("closed channel");
    assert_eq!(
        (status.download_limit, status.upload_limit),
        (Some(1), Some(1))
    );
    session.close().expect("retire");
}
