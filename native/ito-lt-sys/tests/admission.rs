//! Reject credentials before calling native code, returning the reservation
//! even when invalid submissions outnumber the available workers.
#![cfg(feature = "native")]

use ito_lt_sys::{NativeError, TorrentSession, TorrentSlot};

#[test]
fn a_source_bearing_envelope_is_rejected_in_both_load_paths_and_returns_its_slot() {
    let info = "4:infod6:lengthi1e4:name1:x12:piece lengthi16384e6:pieces20:abcdefghijklmnopqrste";
    let raw = format!("d8:announce16:http://127.0.0.1{info}e");
    for _ in 0..5 {
        assert!(matches!(
            TorrentSession::open(64, raw.as_bytes()),
            Err(NativeError::Invalid)
        ));
        let slot = TorrentSlot::reserve(64).expect("reservation");
        assert!(matches!(
            slot.load(raw.as_bytes()),
            Err(NativeError::Invalid)
        ));
    }
    let mut session =
        TorrentSession::open(64, format!("d{info}e").as_bytes()).expect("clean envelope");
    session.close().expect("retire");
}
