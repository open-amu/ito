//! Physical settings belong to one native generation. New
//! owners start closed even when their predecessor retired while active.
#![cfg(feature = "native")]

use ito_lt_sys::{NativeError, TorrentSession, Transport};

const META: &[u8] =
    b"d4:infod6:lengthi1e4:name1:x12:piece lengthi16384e6:pieces20:abcdefghijklmnopqrstee";

#[test]
fn every_transition_is_measured_and_close_does_not_lend_settings_to_the_next_owner() {
    let mut session = TorrentSession::open(64, META).expect("managed owner");
    let maximum = i32::MAX as u32 / 3 * 2;
    let cap: u32 = include!("../../../limits/bt_session_connections.inc");
    assert_eq!(Transport::outbound_tcp(cap + 1, maximum, 1), None);
    let high = Transport::outbound_tcp(cap, maximum, 1).expect("maximum download");
    let low = Transport::outbound_tcp(1, 1, maximum).expect("maximum upload");
    assert_eq!(session.inspect_transport(), Ok(Transport::CLOSED));
    for setting in [high, low, low, Transport::CLOSED, high] {
        assert_eq!(session.configure_transport(setting), Ok(()));
        assert_eq!(session.inspect_transport(), Ok(setting));
        assert_eq!(session.inspect_transport(), Ok(setting));
    }
    session.close().expect("retire");
    assert_eq!(session.configure_transport(low), Err(NativeError::Stale));
    assert_eq!(session.inspect_transport(), Err(NativeError::Stale));
    assert_eq!(session.close(), Err(NativeError::Stale));
    let mut fresh = TorrentSession::open(64, META).expect("replacement");
    assert_eq!(fresh.inspect_transport(), Ok(Transport::CLOSED));
    fresh.close().expect("retire replacement");
}
