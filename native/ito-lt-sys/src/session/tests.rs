//! Inject return values at the serialized call boundary. A failed stats post
//! can leave copies to drain, while a malformed page invalidates the stream.

use super::*;

#[test]
fn a_failed_post_preserves_polling_but_a_malformed_page_retires_the_session() {
    let mut owner = NativeSession::open(64).expect("open");
    let failed: Result<(), _> = owner.call(|_| Err(NativeError::Failed));
    assert_eq!(failed, Err(NativeError::Failed));
    assert!(owner.poll(1).expect("still drainable").alerts().is_empty());

    let malformed = owner.call(|live| {
        let batch = ffi::Batch {
            count: 2,
            loss_epoch: 0,
            more: 0,
        };
        live.stream.decode(batch, &[ffi::Alert::default()])
    });
    assert_eq!(malformed, Err(NativeError::Protocol));
    assert_eq!(owner.poll(1), Err(NativeError::Stale));
    assert_eq!(owner.post_stats(), Err(NativeError::Stale));
    assert_eq!(owner.close(), Err(NativeError::Stale));
}
