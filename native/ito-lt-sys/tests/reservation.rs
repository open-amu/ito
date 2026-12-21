//! Exhaust process-local capacity in an isolated test binary. Slot pressure
//! must be visible before host dispatch or attachment of a single writer.
#![cfg(feature = "native")]
use ito_lt_sys::{NativeError, TorrentSlot};

#[test]
fn only_eight_workers_can_be_admitted_and_failed_loads_return_their_slot() {
    let mut owners = Vec::new();
    for _ in 0..8 {
        owners.push(TorrentSlot::reserve(1).expect("available slot"));
    }
    assert!(matches!(TorrentSlot::reserve(1), Err(NativeError::Busy)));
    assert!(matches!(
        owners.pop().expect("last").load(b"de"),
        Err(NativeError::Invalid)
    ));
    let replacement = TorrentSlot::reserve(1).expect("failed load retired");
    assert!(matches!(TorrentSlot::reserve(1), Err(NativeError::Busy)));
    replacement.close().expect("explicit retirement");
    drop(TorrentSlot::reserve(1).expect("released slot"));
    TorrentSlot::reserve(1)
        .expect("released on drop")
        .close()
        .expect("close");
    for slot in owners {
        slot.close().expect("release");
    }
}
