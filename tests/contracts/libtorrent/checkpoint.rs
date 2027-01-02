//! The fresh picker starts empty even when earlier bytes remain on disk.
//! Only its current hashes can authorize playback after a restart.

#[path = "checkpoint/compatibility.rs"]
mod compatibility;
#[path = "../../faults/offline.rs"]
mod offline;
#[path = "checkpoint/running.rs"]
mod running;
#[path = "checkpoint/sharing.rs"]
mod sharing;
#[path = "checkpoint/shutdown.rs"]
mod shutdown;

use super::*;
use ito_domain::{BindingId, Completion};
use ito_ports::{
    checkpoint::{Capture, CheckpointDriver, RecheckPage, RecheckScan, RecheckStop},
    files::FileStore,
    playback::{PieceRequest, PlaybackDriver, ReadId},
    store::{StoreEpoch, StoreFailure},
};
use std::{fs, path::PathBuf};

fn paths(t: &Trial) -> (PathBuf, PathBuf) {
    let group = t
        .host
        .store
        .manifest(t.host.history, t.binding.attempt.execution.task)
        .expect("original group");
    let container = t.dir.path().join(group.name());
    let payload = fs::read_dir(&container)
        .expect("payload directory")
        .map(|entry| entry.expect("original file").path())
        .find(|path| {
            path.file_name()
                .expect("name")
                .to_string_lossy()
                .starts_with("payload-")
        })
        .expect("selected file");
    (payload, container.join("edge"))
}

fn capture(t: &Trial, selection: &Selection, flush: bool) -> Capture {
    wait(|| {
        match t
            .driver
            .capture(t.host.history, t.binding, selection, flush)
        {
            Err(StoreFailure::Busy) => None,
            result => Some(result.expect("collect full picker")),
        }
    })
}

// A zero budget separates submission from the poll even on a warm disk.
// Both fixture pieces are offered so an out-of-turn advance is observable.
fn scan(start: u32) -> RecheckScan {
    RecheckScan {
        candidates: [true, true].into(),
        start,
        priority: None,
        budget: Duration::ZERO,
    }
}

fn pending(next: u32) -> RecheckPage {
    RecheckPage {
        next,
        missing_bytes: 0,
        stop: RecheckStop::Pending,
    }
}

fn settled(next: u32, missing_bytes: u64) -> RecheckPage {
    RecheckPage {
        next,
        missing_bytes,
        stop: RecheckStop::Turn,
    }
}

fn poll(t: &Trial, selection: &Selection, scan: &RecheckScan) -> RecheckPage {
    wait(
        || match t.driver.recheck(t.host.history, t.binding, selection, scan) {
            Ok(page) if page.stop == RecheckStop::Pending => {
                assert_eq!(
                    page,
                    pending(scan.candidate(scan.start).expect("submitted"))
                );
                None
            }
            Err(StoreFailure::Busy) => None,
            result => Some(result.expect("hash candidates")),
        },
    )
}

fn resume(t: &Trial, request: u64) {
    let task = t.snapshot();
    t.host
        .service
        .submit(
            t.client
                .resume(request, task.execution().task, task.control_version()),
        )
        .expect("resume");
    assert_eq!(t.drive(), Progress::Applied);
    assert!(!t.settle().paused);
}

fn read(t: &Trial, choice: &Selection) -> Result<Vec<u8>, StoreFailure> {
    let request = PieceRequest {
        file: choice.files()[0],
        binding: t.binding,
        selection: choice.key(),
        range: None,
        read_id: ReadId::new(1).expect("first request"),
        index: 0,
    };
    t.driver.request_piece(request, 0)?;
    wait(|| t.driver.poll_piece(request).transpose())
}

#[test]
fn capture_requires_matching_history_binding_and_exact_installed_files_before_or_after_pause() {
    let t = Trial::new(pieces::metadata(), 64);
    let selection = t.choose(&[file(2)]);
    let history = t.host.history;
    let binding = t.binding;
    assert_eq!(binding.id.get(), binding.attempt.execution.id.get());
    assert_eq!(
        t.driver.capture(history, binding, &selection, false),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(
        t.driver.recheck(history, binding, &selection, &scan(0)),
        Err(StoreFailure::Unauthorized)
    );
    let task = t.accept(2, selection.clone());
    let old_history = ito_ports::store::History {
        epoch: StoreEpoch::new(history.epoch.get() + 1).expect("new history"),
        ..history
    };
    let old_binding = Binding {
        id: BindingId::new(binding.id.get() + 1).expect("other lifetime"),
        ..binding
    };
    let different = t.choose(&[file(1)]);
    assert_eq!(different.key(), selection.key());
    for (scope, owner, choice, cause) in [
        (old_history, binding, &selection, StoreFailure::WrongEpoch),
        (history, old_binding, &selection, StoreFailure::Unauthorized),
        (history, binding, &different, StoreFailure::Unauthorized),
    ] {
        assert_eq!(t.driver.capture(scope, owner, choice, false), Err(cause));
        assert_eq!(t.driver.capture_running(scope, owner, choice), Err(cause));
        assert_eq!(t.driver.restart_cursor(scope, owner, choice), Err(cause));
        assert_eq!(t.driver.recheck(scope, owner, choice, &scan(0)), Err(cause));
    }
    assert_eq!(
        t.driver.restart_cursor(history, binding, &selection),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(
        t.driver.capture(history, binding, &selection, true),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(
        t.driver.recheck(history, binding, &selection, &scan(0)),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(capture(&t, &selection, false).verified, [false, false]);
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("initial transfer");
    t.settle();
    let running = capture(&t, &selection, false);
    assert_eq!(&running.format, t.driver.format());
    assert_eq!(running.verified, [true, false]);
    assert!(!running.needs_recheck);
    assert_eq!(running.downloaded_bytes, 0);
    reselection::pause(&t, 3);
    let paused = t.snapshot();
    assert_eq!(capture(&t, &selection, true), running);
    assert_eq!(
        t.driver.restart_cursor(history, binding, &selection),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(
        t.driver.recheck(history, binding, &selection, &scan(1)),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(t.snapshot(), paused);
    t.driver.close().expect("close");
}

#[test]
fn a_fresh_picker_rehashes_both_boundaries_and_replays_only_the_latest_receipt() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    t.accept(2, choice.clone());
    reselection::pause(&t, 3);
    let (payload, edge) = paths(&t);
    fs::write(&payload, vec![b'a'; 16384]).expect("old file");
    let mut boundary = vec![0; 16387];
    boundary[..3].copy_from_slice(b"XYZ");
    boundary.extend_from_slice(b"tail");
    fs::write(&edge, &boundary).expect("old edges");
    assert_eq!(capture(&t, &choice, true).verified, [false, false]);
    let step = |index| {
        t.driver
            .recheck(t.host.history, t.binding, &choice, &scan(index))
    };
    let cursor = || t.driver.restart_cursor(t.host.history, t.binding, &choice);
    assert_eq!(cursor(), Ok(0.into()));
    let wrong_length = RecheckScan {
        candidates: [true].into(),
        ..scan(0)
    };
    assert_eq!(
        t.driver
            .recheck(t.host.history, t.binding, &choice, &wrong_length),
        Err(StoreFailure::OutOfRange)
    );
    assert_eq!(cursor(), Ok(0.into()));
    assert_eq!(step(0), Ok(pending(0)));
    assert_eq!(step(1), Err(StoreFailure::StalePlan));
    assert_eq!(poll(&t, &choice, &scan(0)), settled(1, 0));
    assert_eq!(cursor(), Ok(1.into()));
    assert_eq!(step(0), Ok(settled(1, 0)));
    assert_eq!(cursor(), Ok(1.into()));
    assert_eq!(capture(&t, &choice, true).verified, [true, false]);
    assert_eq!(step(1), Ok(pending(1)));
    assert_eq!(poll(&t, &choice, &scan(1)), settled(2, 0));
    assert_eq!(step(0), Err(StoreFailure::StalePlan));
    assert_eq!(step(2), Err(StoreFailure::OutOfRange));
    assert_eq!(cursor(), Ok(2.into()));
    assert_eq!(capture(&t, &choice, true).verified, [true, true]);
    assert_eq!(fs::read(edge).expect("edges"), boundary);
    assert_eq!(fs::read(payload).expect("payload"), vec![b'a'; 16384]);
    resume(&t, 4);
    assert_eq!(read(&t, &choice), Ok(pieces::first()));
    reselection::pause(&t, 5);
    assert_eq!(cursor(), Err(StoreFailure::StalePlan));
    assert_eq!(step(1), Err(StoreFailure::StalePlan));
    t.driver.close().expect("close");
}

#[test]
fn a_priority_poll_keeps_the_ordinary_prefix_for_a_replacement_worker() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    t.accept(2, choice.clone());
    reselection::pause(&t, 3);
    let (payload, edge) = paths(&t);
    fs::write(payload, vec![b'a'; 16384]).expect("retained payload");
    let mut boundary = vec![0; 16387];
    boundary[..3].copy_from_slice(b"XYZ");
    boundary.extend_from_slice(b"tail");
    fs::write(edge, boundary).expect("both edges");
    let cursor = || {
        t.driver
            .restart_cursor(t.host.history, t.binding, &choice)
            .expect("cursor")
    };
    let step = |scan: &RecheckScan| t.driver.recheck(t.host.history, t.binding, &choice, scan);
    let end = RecheckScan {
        priority: Some(2),
        ..scan(1)
    };
    for outside in [1, 3, u32::MAX] {
        let malformed = RecheckScan {
            priority: Some(outside),
            ..scan(1)
        };
        assert_eq!(step(&malformed), Err(StoreFailure::OutOfRange));
    }
    assert_eq!(step(&end), Ok(pending(1)));
    let waiting = cursor();
    assert_eq!((waiting.start, waiting.pending), (0, Some(1)));
    assert!(!waiting.prioritized(1));
    assert_eq!(step(&scan(0)), Err(StoreFailure::StalePlan));
    assert_eq!(step(&scan(1)), Err(StoreFailure::StalePlan));
    assert_eq!(cursor(), waiting);
    assert_eq!(poll(&t, &choice, &end), settled(2, 0));
    let first = cursor();
    assert_eq!((first.start, first.pending), (0, None));
    assert!(first.prioritized(1) && !first.prioritized(0));
    assert_eq!(step(&end), Ok(settled(2, 0)));
    assert_eq!(step(&scan(1)), Err(StoreFailure::StalePlan));
    assert_eq!(first, cursor());
    assert_eq!(capture(&t, &choice, true).verified, [false, true]);
    assert_eq!(poll(&t, &choice, &scan(0)), settled(1, 0));
    assert_eq!(step(&end), Err(StoreFailure::StalePlan));
    assert_eq!(capture(&t, &choice, true).verified, [true, true]);
    t.driver.close().expect("release");
}

#[test]
fn replacing_the_worker_keeps_a_sparse_pending_index_until_the_new_worker_polls_it() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    t.accept(2, choice.clone());
    reselection::pause(&t, 3);
    let (payload, edge) = paths(&t);
    fs::write(payload, vec![b'a'; 16384]).expect("retained payload");
    let mut boundary = vec![0; 16387];
    boundary.extend_from_slice(b"bad!");
    fs::write(edge, boundary).expect("changed edge");
    let cursor = |choice: &Selection| t.driver.restart_cursor(t.host.history, t.binding, choice);
    assert_eq!(cursor(&choice), Ok(0.into()));
    let tail = RecheckScan {
        candidates: [false, true].into(),
        ..scan(0)
    };
    assert_eq!(
        t.driver.recheck(t.host.history, t.binding, &choice, &tail),
        Ok(pending(1))
    );
    assert_eq!(
        cursor(&choice).map(|position| (position.start, position.pending)),
        Ok((1, Some(1)))
    );
    assert_eq!(t.settle().piece, PieceState::Rejected);
    assert_eq!(
        cursor(&choice).map(|position| (position.start, position.pending)),
        Ok((1, Some(1)))
    );
    assert_eq!(poll(&t, &choice, &scan(1)), settled(2, 7));
    assert_eq!(cursor(&choice), Ok(2.into()));
    assert_eq!(poll(&t, &choice, &scan(1)), settled(2, 7));
    assert_eq!(cursor(&choice), Ok(2.into()));
    let replacement = reselection::replace(&t, 4, &choice, &[file(1)]);
    reselection::pause(&t, 6);
    assert_eq!(cursor(&choice), Err(StoreFailure::Unauthorized));
    assert_eq!(cursor(&replacement), Err(StoreFailure::StalePlan));
    t.driver.close().expect("close");
}

#[test]
fn sparse_holes_are_hashed_and_only_a_later_download_fills_the_rejected_piece() {
    // The two holes read identically. Only the first matches the torrent,
    // which expects 16 KiB of zeros followed by 16 KiB of 'b'.
    let mut metadata =
        b"d4:infod6:lengthi32768e4:name1:x12:piece lengthi16384e6:pieces40:".to_vec();
    metadata.extend([
        137, 114, 86, 182, 112, 158, 26, 77, 169, 218, 186, 146, 182, 189, 227, 156, 207, 204, 216,
        193, 118, 2, 66, 67, 24, 122, 20, 217, 207, 167, 237, 111, 33, 44, 129, 81, 183, 47, 123,
        146,
    ]);
    metadata.extend(b"ee");
    let t = Trial::new(metadata, 64);
    let choice = t.choose(&[file(1)]);
    t.accept(2, choice.clone());
    reselection::pause(&t, 3);
    let (payload, _) = paths(&t);
    let sparse = fs::OpenOptions::new()
        .write(true)
        .open(&payload)
        .expect("pin");
    sparse.set_len(32768).expect("two holes");
    sparse.sync_all().expect("stable allocation");
    drop(sparse);
    #[cfg(unix)]
    let allocated = || {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(&payload)
            .expect("physical allocation")
            .blocks()
    };
    #[cfg(unix)]
    let before = allocated();
    assert_eq!(capture(&t, &choice, true).verified, [false, false]);
    assert_eq!(poll(&t, &choice, &scan(0)), settled(1, 0));
    assert_eq!(
        t.driver
            .recheck(t.host.history, t.binding, &choice, &scan(1)),
        Ok(pending(1))
    );
    assert_eq!(t.settle().piece, PieceState::Rejected);
    assert_eq!(capture(&t, &choice, true).verified, [true, false]);
    #[cfg(unix)]
    assert_eq!(allocated(), before);

    // No recheck poll consumes the rejection before the transfer starts.
    resume(&t, 4);
    let data = vec![b'b'; 16384];
    t.driver
        .submit_piece(&t.snapshot(), 1, data.clone())
        .expect("replace");
    assert_eq!(t.settle().piece, PieceState::Idle);
    assert_eq!(capture(&t, &choice, false).verified, [true, true]);
    assert_eq!(&fs::read(payload).expect("payload")[16384..], data);
    t.driver.close().expect("close");
}

#[test]
fn a_timed_scan_counts_only_the_short_tail_after_a_verified_boundary() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    t.accept(2, choice.clone());
    reselection::pause(&t, 3);
    let (payload, edge) = paths(&t);
    fs::write(edge, b"XYZ").expect("first edge");
    fs::write(payload, &pieces::first()[3..]).expect("prefix");
    let mut request = RecheckScan {
        budget: Duration::from_millis(10),
        ..scan(0)
    };
    // A slow disk may split this into several pages. Only the final
    // page may count the seven missing bytes.
    wait(|| {
        let page = match t
            .driver
            .recheck(t.host.history, t.binding, &choice, &request)
        {
            Err(StoreFailure::Busy) => return None,
            result => result.expect("recheck"),
        };
        match page.next {
            0 => assert_eq!(page, pending(0)),
            1 => assert_eq!(page, settled(1, 0)),
            2 => assert_eq!(page, settled(2, 7)),
            _ => panic!("outside manifest"),
        }
        assert!(page.next >= request.start);
        request.start = page.next;
        (page.next == 2).then_some(())
    });
    assert_eq!(capture(&t, &choice, true).verified, [true, false]);
    t.driver.close().expect("close");
}

#[test]
fn v2_and_hybrid_rebuild_verified_leaves_from_the_pinned_payload_without_reading_padding() {
    for format in [formats::Format::V2, formats::Format::Hybrid] {
        let t = formats::trial(format);
        let choice = t.choose(&[file(1)]);
        t.accept(2, choice.clone());
        reselection::pause(&t, 3);
        let (payload, edge) = paths(&t);
        let expected = formats::first_piece();
        fs::write(&payload, &expected[..16387]).expect("old leaves");
        assert_eq!(poll(&t, &choice, &scan(0)), settled(1, 0));
        assert_eq!(
            t.driver
                .recheck(t.host.history, t.binding, &choice, &scan(1)),
            Err(StoreFailure::Unauthorized)
        );
        let snapshot = capture(&t, &choice, true);
        assert_eq!(snapshot.verified, [true, false]);
        let priorities = choice.priorities(&t.manifest).expect("expected flags");
        let current = choice
            .confirm(&t.manifest, choice.selection_version(), &priorities)
            .expect("confirmed");
        assert_eq!(
            current.completion(
                choice.manifest_id(),
                choice.selection_version(),
                &snapshot.verified
            ),
            Ok(Completion::WantedOnly)
        );
        assert_eq!(fs::metadata(edge).expect("no boundary data").len(), 0);
        assert_eq!(
            fs::metadata(payload).expect("no padding written").len(),
            16387
        );
        resume(&t, 4);
        assert_eq!(read(&t, &choice), Ok(expected));
        assert!(!t.settle().needs_recheck);
        t.driver.close().expect("close");
    }
}

#[test]
fn damaged_candidates_and_short_reads_stay_missing_until_a_new_transfer_verifies_them() {
    for format in [formats::Format::V2, formats::Format::Hybrid] {
        let t = formats::trial(format);
        let choice = t.choose(&[file(1)]);
        t.accept(2, choice.clone());
        reselection::pause(&t, 3);
        let (payload, _) = paths(&t);
        let mut damaged = formats::first_piece();
        damaged[16384] ^= 1;
        fs::write(&payload, &damaged[..16387]).expect("changed leaf");
        assert_eq!(poll(&t, &choice, &scan(0)), settled(1, 32768));
        assert_eq!(t.settle().piece, PieceState::Rejected);
        fs::write(&payload, &formats::first_piece()[..16387]).expect("external repair");
        assert_eq!(poll(&t, &choice, &scan(0)), settled(1, 32768));
        assert_eq!(capture(&t, &choice, true).verified, [false, false]);
        resume(&t, 4);
        t.driver
            .submit_piece(&t.snapshot(), 0, formats::first_piece())
            .expect("retry");
        assert_eq!(t.settle().piece, PieceState::Idle);
        assert_eq!(read(&t, &choice), Ok(formats::first_piece()));
        t.driver.close().expect("close");
    }
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    t.accept(2, choice.clone());
    reselection::pause(&t, 3);
    let (payload, edge) = paths(&t);
    fs::write(&edge, b"XYZ").expect("first edge");
    fs::write(payload, b"short").expect("truncated payload");
    assert_eq!(poll(&t, &choice, &scan(0)), settled(1, 16384));
    assert_eq!(
        t.driver.restart_cursor(t.host.history, t.binding, &choice),
        Ok(1.into())
    );
    assert_eq!(t.settle().piece, PieceState::Idle);
    assert_eq!(capture(&t, &choice, true).verified, [false, false]);
    resume(&t, 4);
    t.driver
        .submit_piece(&t.snapshot(), 0, pieces::first())
        .expect("redownload");
    assert_eq!(t.settle().piece, PieceState::Idle);
    assert_eq!(read(&t, &choice), Ok(pieces::first()));
    t.driver.close().expect("close");
}

#[test]
fn suspect_readback_removes_a_piece_from_live_and_durable_completion_observations() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    let task = t.accept(2, choice.clone());
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("first");
    t.settle();
    let (_, edge) = paths(&t);
    fs::write(edge, b"BAD").expect("external edit");
    assert_eq!(
        read(&t, &choice),
        Err(StoreFailure::PieceRecheckRequired { piece_index: 0 })
    );
    let damaged = capture(&t, &choice, false);
    assert_eq!(damaged.verified, [false, false]);
    assert!(damaged.needs_recheck);
    assert_eq!(running::capture_running(&t, &choice), damaged);
    reselection::pause(&t, 3);
    assert_eq!(capture(&t, &choice, true), damaged);
    t.driver.close().expect("close");
}

#[test]
fn checkpoint_flush_reaudits_even_an_unwritten_auxiliary_and_each_payload() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    t.accept(2, choice.clone());
    reselection::pause(&t, 3);
    let (payload, edge) = paths(&t);
    let alias = t.dir.path().join("alias");
    let initial = capture(&t, &choice, true);
    for target in [edge.with_file_name("checkpoint"), edge, payload] {
        fs::hard_link(target, &alias).expect("unexpected link");
        assert_eq!(
            t.driver.capture(t.host.history, t.binding, &choice, true),
            Err(StoreFailure::Unauthorized)
        );
        fs::remove_file(&alias).expect("revoke extra link");
        assert_eq!(capture(&t, &choice, true), initial);
    }
    t.driver.close().expect("join");
}

#[test]
fn removal_retires_an_inflight_restart_and_withholds_all_late_possession_reports() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    t.accept(2, choice.clone());
    reselection::pause(&t, 3);
    let (payload, edge) = paths(&t);
    fs::write(edge, b"XYZ").expect("first edge");
    fs::write(payload, &pieces::first()[3..]).expect("old payload");
    let history = t.host.history;
    let binding = t.binding;
    assert_eq!(
        t.driver.recheck(history, binding, &choice, &scan(0)),
        Ok(pending(0))
    );
    let task = t.snapshot();
    let task_id = task.execution().task;
    t.host
        .service
        .submit(t.client.remove(4, task_id, task.control_version()))
        .expect("remove");
    assert_eq!(t.host.files(&t.root).release(task_id), Ok(false));
    assert_eq!(t.drive(), Progress::Drained);
    assert_eq!(
        t.driver.restart_cursor(history, binding, &choice),
        Err(StoreFailure::Closed)
    );
    assert_eq!(
        t.driver.recheck(history, binding, &choice, &scan(0)),
        Err(StoreFailure::Closed)
    );
    assert_eq!(
        t.driver.capture(history, binding, &choice, true),
        Err(StoreFailure::Closed)
    );
    assert_eq!(t.host.files(&t.root).release(task_id), Ok(true));
    t.driver.close().expect("join");
}
