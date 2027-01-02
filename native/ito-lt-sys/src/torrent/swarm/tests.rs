//! A bounded swarm reservation cannot confer upload rights or outlive close.

use super::{NativeError, NonZeroU16, TorrentSlot};

#[test]
fn invalid_seed_sets_and_nonlimits_never_allocate_workers() {
    let ports: Vec<_> = (1..=9).filter_map(NonZeroU16::new).collect();
    let invalid = |seeds: &[NonZeroU16], down, up| {
        assert!(matches!(
            TorrentSlot::reserve_swarm(1, seeds, down, up),
            Err(NativeError::Invalid)
        ));
    };
    invalid(&[], 1, 1);
    invalid(&ports, 1, 1);
    invalid(&[ports[0], ports[1], ports[0]], 1, 1);
    for rate in [
        0,
        crate::Transport::MAX_RATE + 1,
        i32::MAX as u32,
        0x8000_0000,
        u32::MAX,
    ] {
        invalid(&ports[..8], rate, 1);
        invalid(&ports[..8], 1, rate);
    }
}

#[test]
fn admitting_a_hash_alone_keeps_upload_closed() {
    let ports: Vec<_> = (1..=8).filter_map(NonZeroU16::new).collect();
    let slot = TorrentSlot::reserve_swarm(1024, &ports, 12345, 1234).expect("bounded rates");
    let mut session = slot
        .load_magnet(&format!("magnet:?xt=urn:btih:{}", "a".repeat(40)))
        .expect("admit topic");
    let counters = session.disk_stats().expect("enable queue diagnostics");
    assert_eq!(session.disk_stats(), Ok(counters));
    let status = session.swarm().expect("observe limits");
    assert_eq!(
        (status.download_limit, status.upload_limit),
        (Some(12345), Some(1234))
    );
    assert!(!status.upload_enabled && !status.eligible);
    assert_eq!(session.connected_peers(), Err(NativeError::Busy));
    assert_eq!(session.set_upload(true), Err(NativeError::Busy));
    session.set_upload(false).expect("no-op");
    session.close().expect("retire");
    assert_eq!(session.disk_stats(), Err(NativeError::Stale));
    assert_eq!(session.swarm(), Err(NativeError::Stale));
    assert_eq!(session.connected_peers(), Err(NativeError::Stale));
    assert_eq!(session.set_upload(true), Err(NativeError::Stale));
}
