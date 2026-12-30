//! The worker can finish after the caller checks expiry but before enqueue.

use super::*;

#[test]
fn a_closed_slot_cannot_hide_handoff_or_damage_between_expiry_check_and_submission() {
    for reason in [
        StoreFailure::Busy,
        StoreFailure::PieceRecheckRequired { piece_index: 7 },
    ] {
        let wake = Arc::new(PlaybackWake::default());
        let pending = Requests::new(&wake);
        assert_eq!(pending.expired(), Ok(false));
        wake.finish(reason);
        pending.close();
        let (reply, _) = std::sync::mpsc::sync_channel(1);
        let result = pending.submit(ReadRequest {
            offset: 0,
            length: 1,
            deadline: Instant::now(),
            reply: Arc::new(reply),
            cancelled: Arc::default(),
        });
        assert_eq!(result, Err(ProfileError::Storage(reason)));
        assert!(pending.take().is_none());
    }
}
