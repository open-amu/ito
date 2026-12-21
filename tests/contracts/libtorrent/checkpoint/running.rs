//! Taking a running checkpoint advances pending disk work and validates every
//! pinned file without changing the user's pause, picker or playback state.

use super::*;

pub(super) fn capture_running(t: &Trial, selection: &Selection) -> Capture {
    wait(|| {
        match t
            .driver
            .capture_running(t.host.history, t.binding, selection)
        {
            Err(StoreFailure::Busy) => None,
            result => Some(result.expect("capture running picker")),
        }
    })
}

#[test]
fn a_live_sample_services_disk_work_without_pausing_or_consuming_a_reader() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    let history = t.host.history;
    let binding = t.binding;
    assert_eq!(
        t.driver.capture_running(history, binding, &choice),
        Err(StoreFailure::Unauthorized)
    );
    let task = t.accept(2, choice.clone());
    let empty = capture_running(&t, &choice);
    assert_eq!(empty.verified, [false, false]);
    assert_eq!(&empty.format, t.driver.format());
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("piece");
    // Do not pump separately. A checkpoint retry must allow the native hash
    // and disk completion to settle even if no other host job is scheduled.
    let first = capture_running(&t, &choice);
    assert_eq!(first.verified, [true, false]);
    assert_eq!(first.downloaded_bytes, 0);
    assert!(!first.needs_recheck);
    let read = PieceRequest {
        binding,
        selection: choice.key(),
        read_id: ReadId::new(1).expect("first request"),
        index: 0,
    };
    t.driver.request_piece(read, 0).expect("active reader");
    assert_eq!(capture_running(&t, &choice), first);
    assert_eq!(
        wait(|| t.driver.poll_piece(read).expect("piece")),
        pieces::first()
    );
    t.driver
        .submit_piece(&task, 1, b"aaatail".to_vec())
        .expect("tail");
    let full = capture_running(&t, &choice);
    assert_eq!(full.verified, [true, true]);
    assert_eq!(capture_running(&t, &choice), full);
    assert_eq!(t.snapshot(), task);
    assert!(!t.settle().paused);
    reselection::pause(&t, 3);
    assert_eq!(
        t.driver.capture_running(history, binding, &choice),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(capture(&t, &choice, true), full);
    t.driver.close().expect("close");
}

#[test]
fn a_running_flush_reaudits_the_base_and_selected_files_without_losing_the_session() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    let task = t.accept(2, choice.clone());
    let (payload, edge) = paths(&t);
    let alias = t.dir.path().join("alias");
    for target in [edge.with_file_name("checkpoint"), edge, payload] {
        fs::hard_link(target, &alias).expect("foreign alias");
        assert_eq!(
            t.driver.capture_running(t.host.history, t.binding, &choice),
            Err(StoreFailure::Unauthorized)
        );
        fs::remove_file(&alias).expect("remove alias");
        assert_eq!(capture_running(&t, &choice).verified, [false, false]);
    }
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("still running");
    assert_eq!(capture_running(&t, &choice).verified, [true, false]);
    t.driver.close().expect("close");
}
