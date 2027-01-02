//! The deadline discards a partially assembled response without affecting
//! a second consumer of the same native reply.

use super::*;
use crate::playback::ReaderId;
use ito_domain::{FileId, FileManifest, LayoutEntry, ManifestId};
use std::time::Duration;

fn window(deadline: Instant) -> Window {
    let file_id = FileId::new(1).expect("file");
    let layout = FileManifest::new(
        ManifestId::new(1).expect("manifest"),
        4,
        &[
            LayoutEntry::Padding { bytes: 1 },
            LayoutEntry::Payload { file_id, bytes: 7 },
        ],
    )
    .expect("layout");
    let plan = PieceMap::new(
        layout.file(file_id).expect("file"),
        ByteRange::new(0, 7).expect("range"),
    )
    .expect("plan");
    Window::new(
        ReadTicket::issue(ReaderId::issue().expect("reader"), None).expect("ticket"),
        deadline,
        plan,
        7,
    )
}

#[test]
fn exactly_at_timeout_the_remaining_file_gap_is_stable_and_late_data_is_ignored() {
    let now = Instant::now();
    let mut early = window(now);
    let mut late = window(now + Duration::from_secs(2));
    for w in [&mut early, &mut late] {
        w.accept(0, None, b"Xabc").expect("first");
        assert!(!w.expire(now - Duration::from_nanos(1)));
    }
    assert!(early.expire(now));
    assert!(!late.expire(now));
    for w in [&mut early, &mut late] {
        w.accept(1, None, b"defg").expect("last");
    }
    assert!(matches!(early.contents, Contents::TimedOut(_)));
    assert_eq!(
        Window::report(&mut Some(early)).expect("timeout"),
        RangeStatus::TimedOut(ByteRange::new(3, 7).expect("tail"))
    );
    assert_eq!(
        Window::report(&mut Some(late)).expect("report"),
        RangeStatus::Ready(b"abcdefg")
    );
}

#[test]
fn damage_in_the_same_batch_takes_precedence_over_a_lost_reply() {
    for damage_first in [false, true] {
        let mut pending = window(Instant::now() + Duration::from_secs(3));
        let lost = Invalidation::Lost(pending.ticket, 0);
        let damage = Invalidation::Damaged(1);
        if damage_first {
            assert!(pending.invalidate(damage));
            assert!(!pending.invalidate(lost));
        } else {
            assert!(pending.invalidate(lost));
            assert!(pending.invalidate(damage));
        }
        let mut slot = Some(pending);
        assert_eq!(
            Window::report(&mut slot),
            Err(StoreFailure::PieceRecheckRequired { piece_index: 1 })
        );
        assert_eq!(Window::report(&mut slot), Err(StoreFailure::StalePlan));
    }
}

#[test]
fn a_sibling_slice_cannot_complete_an_uncovered_range() {
    let mut w = window(Instant::now() + Duration::from_secs(1));
    let partial = Some(ByteRange::new(0, 3).expect("prefix"));
    w.accept(0, partial, b"Xab").expect("sibling");
    assert!(w.wants(0));
    let covering = Some(ByteRange::new(1, 4).expect("suffix"));
    assert_eq!(
        w.accept(0, covering, b"ab"),
        Err(StoreFailure::UnmatchedReply)
    );
    w.accept(0, covering, b"abc").expect("payload");
    assert!(!w.wants(0));
    assert!(w.wants(1));
}
