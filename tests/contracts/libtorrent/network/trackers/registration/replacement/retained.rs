//! Tracker sessions refuse offline ingestion. Rebuild their picker
//! from actual pinned bytes while paused, before the first network grant.

use super::*;
use ito_ports::{
    checkpoint::{CheckpointDriver, RecheckScan, RecheckStop},
    files::FileStore,
    playback::{PieceRequest, PlaybackDriver, ReadId},
    store::StoreFailure,
};
use std::fs;

pub(super) fn prepare(t: &Trial, complete: bool) -> Task {
    let selection = t.choose(&[file(2)]);
    let task = t.accept(2, selection.clone());
    reselection::pause(t, 3);
    let id = task.execution().task;
    let base = t.host.store.manifest(t.host.history, id).expect("files");
    let dir = t.dir.path().join(base.name());
    let payload = fs::read_dir(&dir)
        .expect("directory")
        .map(|entry| entry.expect("entry"))
        .find(|entry| entry.file_name().to_string_lossy().starts_with("payload-"))
        .expect("middle file");
    let mut bytes = pieces::first();
    let mut boundary = bytes.drain(..3).collect::<Vec<_>>();
    if complete {
        bytes.extend_from_slice(b"aaa");
        boundary.resize(3 + bytes.len(), 0);
        boundary.extend_from_slice(b"tail");
    }
    fs::write(payload.path(), bytes).expect("prior payload");
    fs::write(dir.join("edge"), boundary).expect("prior edges");
    for start in 0..2 {
        assert_eq!(t.driver.have(t.binding, start), Ok(false));
        let scan = RecheckScan {
            candidates: [true, true].into(),
            start,
            priority: None,
            budget: Duration::ZERO,
        };
        let page = wait(|| {
            match t
                .driver
                .recheck(t.host.history, t.binding, &selection, &scan)
            {
                Err(StoreFailure::Busy) => None,
                Ok(page) if page.stop == RecheckStop::Pending => None,
                result => Some(result.expect("scan")),
            }
        });
        assert_eq!(page.stop, RecheckStop::Turn);
        assert_eq!(page.next, start + 1);
        assert_eq!(
            page.missing_bytes,
            if start == 1 && !complete { 7 } else { 0 }
        );
    }
    t.host
        .service
        .submit(t.client.resume(4, id, t.snapshot().control_version()))
        .expect("resume");
    assert_eq!(t.drive(), Progress::Applied);
    assert!(!t.settle().paused);
    t.snapshot()
}

pub(super) fn read(t: &Trial, selection: SelectionKey, index: u32) -> Vec<u8> {
    let request = PieceRequest {
        file: file(2),
        binding: t.binding,
        selection,
        range: None,
        read_id: ReadId::new(u64::from(index) + 1).expect("read"),
        index,
    };
    t.driver.request_piece(request, 0).expect("held piece");
    wait(|| t.driver.poll_piece(request).expect("retained bytes"))
}
