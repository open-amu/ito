//! The deadline discards a partially assembled response without affecting
//! a second consumer of the same native reply.

use super::*;
use crate::playback::{ReaderId, next_id};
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
        ReadTicket {
            reader: ReaderId(next_id().expect("reader")),
            generation: next_id().expect("generation"),
        },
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
        w.accept(0, b"Xabc").expect("first");
        assert!(!w.expire(now - Duration::from_nanos(1)));
    }
    assert!(early.expire(now));
    assert!(!late.expire(now));
    for w in [&mut early, &mut late] {
        w.accept(1, b"defg").expect("last");
    }
    assert!(early.data.is_empty());
    assert_eq!(
        early.status(),
        RangeStatus::TimedOut(ByteRange::new(3, 7).expect("tail"))
    );
    assert_eq!(late.status(), RangeStatus::Ready(b"abcdefg"));
}
