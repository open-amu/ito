//! Test the delivery budget separately from ordinary queue capacity.

use super::*;
use ito_engine::{
    PlanError,
    playback::{PlaybackLimit, WINDOW_BYTES},
};
use ito_runtime::scheduler::PLAYBACK_BYTES;

#[test]
fn an_exactly_full_pool_can_replace_a_window_and_rejects_one_more_byte_without_overcommit() {
    let t = Trial::new();
    let id = ManifestId::new(71).expect("manifest");
    let content = FileManifest::new(
        id,
        16384,
        &[LayoutEntry::Payload {
            file_id: file(7),
            bytes: WINDOW_BYTES + 1,
        }],
    )
    .expect("content");
    let driver = Pieces::new(
        &t,
        Selection::new(&content, id, &[file(7)]).expect("choice"),
    );
    let mut playback = driver.playback();
    let mut readers = Vec::new();
    let full = i64::try_from(WINDOW_BYTES).expect("budget");
    for _ in 0..8 {
        let reader = playback.open(file(7)).expect("reader");
        let ticket = playback
            .seek(reader, 0, full, deadline())
            .expect("exact limit");
        readers.push((reader, ticket));
    }
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(PLAYBACK_BYTES));
    let last = playback.open(file(7)).expect("one more reader");
    assert_eq!(
        playback.seek(last, 0, 1, deadline()),
        Err(StoreFailure::QuotaExceeded.into())
    );
    let (first, old) = readers[0];
    assert_eq!(
        playback.seek(first, 0, full + 1, deadline()),
        Err(WorkerError::Planning(PlanError::PlaybackLimit(
            PlaybackLimit::WindowBytes
        )))
    );
    assert!(matches!(playback.poll(old), Ok(RangeStatus::Waiting(_))));
    assert_eq!(driver.requests.borrow().len(), 8);
    playback
        .seek(first, 1, full, deadline())
        .expect("replace at capacity");
    assert_eq!(playback.poll(old), Err(StoreFailure::StalePlan.into()));
    playback
        .seek(first, 0, full - 1, deadline())
        .expect("smaller");
    playback
        .seek(last, 0, 1, deadline())
        .expect("use freed byte");
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(PLAYBACK_BYTES));
    playback.close().expect("release pool");
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
    assert_eq!(t.host.scheduler.usage().expect("permits").messages, 0);
}
