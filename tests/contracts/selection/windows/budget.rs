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

#[test]
fn a_player_can_consume_a_single_piece_in_small_blocks_without_reissuing_the_read() {
    const PIECE: usize = 4 << 20;
    const BLOCK: usize = 64 << 10;
    let t = Trial::new();
    let manifest_id = ManifestId::new(71).expect("manifest");
    let content = FileManifest::new(
        manifest_id,
        PIECE as u64,
        &[LayoutEntry::Payload {
            file_id: file(7),
            bytes: PIECE as u64,
        }],
    )
    .expect("one piece");
    let driver = Pieces::new(
        &t,
        Selection::new(&content, manifest_id, &[file(7)]).expect("selected"),
    );
    let mut playback = driver.playback();
    let reader = playback.open(file(7)).expect("reader");
    let ticket = playback
        .seek(reader, 0, PIECE as i64, deadline())
        .expect("one window");
    assert!(matches!(playback.poll(ticket), Ok(RangeStatus::Waiting(_))));
    let payload = (0..64u8)
        .flat_map(|n| std::iter::repeat_n(n, BLOCK))
        .collect::<Vec<_>>();
    driver.reply(driver.requests.borrow()[0].0, &payload);
    for block in 0..64u8 {
        let RangeStatus::Ready(bytes) = playback.poll(ticket).expect("recheck grant") else {
            panic!("one reply must cover every block");
        };
        let from = usize::from(block) * BLOCK;
        assert!(bytes[from..from + BLOCK].iter().all(|byte| *byte == block));
        assert_eq!(t.host.scheduler.playback_bytes(), Ok(PIECE));
    }
    assert_eq!(driver.requests.borrow().len(), 1);
    t.host
        .store
        .revoke(t.client.scope.principal)
        .expect("withdraw");
    assert_eq!(
        playback.poll(ticket),
        Err(StoreFailure::Unauthorized.into())
    );
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
}
