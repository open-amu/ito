//! ABI shape and stale-generation behavior are invisible to safe consumers.

use core::mem::{align_of, offset_of, size_of};

use super::*;

#[test]
fn integer_records_follow_the_c_layout_even_across_array_elements() {
    assert_eq!(align_of::<Alert>(), align_of::<u64>());
    assert_eq!(size_of::<Alert>(), 24);
    assert_eq!(offset_of!(Alert, sequence), 0);
    assert_eq!(offset_of!(Alert, payload_bytes), 8);
    assert_eq!(offset_of!(Alert, kind), 16);
    assert_eq!(offset_of!(Alert, reserved), 20);

    assert_eq!(align_of::<Batch>(), align_of::<u64>());
    assert_eq!(size_of::<Batch>(), 16);
    assert_eq!(offset_of!(Batch, loss_epoch), 0);
    assert_eq!(offset_of!(Batch, count), 8);
    assert_eq!(offset_of!(Batch, more), 12);
}

#[test]
fn unknown_native_codes_fail_closed_instead_of_looking_retryable() {
    for (code, expected) in [
        (0, Ok(())),
        (1, Err(NativeError::Invalid)),
        (2, Err(NativeError::Stale)),
        (3, Err(NativeError::Busy)),
        (4, Err(NativeError::Failed)),
        (5, Err(NativeError::Protocol)),
        (u32::MAX, Err(NativeError::Protocol)),
    ] {
        assert_eq!(status(code), expected);
    }
}

#[test]
fn a_revoked_generation_cannot_post_poll_or_close_its_replacement() {
    let mut retired = Handle::open(64).expect("first generation");
    retired.post_stats().expect("queue work before closing");
    retired.close().expect("revoke with work outstanding");
    let mut replacement = Handle::open(64).expect("reused slot");
    assert_ne!(retired.0, replacement.0);
    assert_eq!(retired.post_stats(), Err(NativeError::Stale));

    let mut alerts = [Alert {
        sequence: 29,
        ..Alert::default()
    }];
    assert!(matches!(retired.poll(&mut alerts), Err(NativeError::Stale)));
    assert_eq!(alerts[0].sequence, 29);
    assert_eq!(retired.close(), Err(NativeError::Stale));

    let batch = replacement.poll(&mut alerts).expect("no inherited work");
    assert_eq!((batch.count, batch.more, batch.loss_epoch), (0, 0, 0));
    assert_eq!(alerts[0].sequence, 29);
    replacement.post_stats().expect("still live");
    replacement.close().expect("revoke replacement");
}
