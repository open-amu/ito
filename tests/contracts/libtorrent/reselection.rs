//! The old picker, stale task and physical contents independently fail
//! to authorize the new mapping. Every surviving piece needs a fresh hash.

use super::*;
use ito_domain::SelectionStatus;
use ito_ports::files::FileStore;
use std::{fs, path::PathBuf};

pub(super) fn pause(t: &Trial, request: u64) {
    let task = t.snapshot();
    t.host
        .service
        .submit(
            t.client
                .pause(request, task.execution().task, task.control_version()),
        )
        .expect("pause");
    assert_eq!(t.drive(), Progress::Applied);
    assert!(t.settle().paused);
}

fn propose(t: &Trial, request: u64, choice: &Selection) {
    let next = SelectionInput::new(t.binding, choice.clone()).expect("group");
    t.host
        .files(&t.root)
        .select(t.request(request), next)
        .expect("reserve");
    let task = t.snapshot();
    assert_eq!(
        task.selection(),
        Some(SelectionStatus::Pending(choice.key()))
    );
    t.host
        .service
        .submit(
            t.client
                .resume(request + 1, task.execution().task, task.control_version()),
        )
        .expect("run");
    let controls = t.host.controls(&t.driver);
    assert_eq!(
        controls.drive_selection(t.binding, &t.root),
        Ok(Progress::Uncertain)
    );
}

pub(super) fn replace(
    t: &Trial,
    request: u64,
    previous: &Selection,
    files: &[FileId],
) -> Selection {
    let choice = previous
        .replace(previous.manifest_id(), previous.selection_version(), files)
        .expect("change");
    install_paused(t, request, choice)
}

pub(super) fn install_paused(t: &Trial, request: u64, choice: Selection) -> Selection {
    propose(t, request, &choice);
    assert_eq!(t.drive(), Progress::Applied);
    let selected = t.snapshot();
    assert_eq!(
        selected.selection(),
        Some(SelectionStatus::Confirmed(choice.key()))
    );
    assert_eq!(selected.writers().binding_paused(t.binding), Some(true));
    assert!(t.settle().paused);
    assert_eq!(
        t.driver.submit_piece(&selected, 0, pieces::first()),
        Err(DriverError::Unauthorized)
    );
    assert_eq!(t.drive(), Progress::Applied);
    assert!(!t.settle().paused);
    choice
}

fn directory(t: &Trial) -> PathBuf {
    let group = t
        .host
        .store
        .manifest(t.host.history, t.binding.attempt.execution.task)
        .expect("claims");
    t.dir.path().join(group.name())
}

#[test]
fn a_quiescent_replacement_rehashes_both_edges_and_forgets_excluded_pieces() {
    let t = Trial::new(pieces::metadata(), 64);
    let middle = t.choose(&[file(2)]);
    let original = t.accept(2, middle.clone());
    for (index, bytes) in [(0, pieces::first()), (1, b"aaatail".to_vec())] {
        t.driver
            .submit_piece(&original, index, bytes)
            .expect("write");
        assert_eq!(t.settle().piece, PieceState::Idle);
        assert_eq!(t.driver.have(t.binding, index), Ok(true));
    }
    pause(&t, 3);
    let ends = replace(&t, 4, &middle, &[file(1), file(3)]);
    assert_eq!(t.driver.have(t.binding, 0), Ok(true));
    assert_eq!(t.driver.have(t.binding, 1), Ok(true));
    let mut data: Vec<_> = fs::read_dir(directory(&t))
        .expect("container")
        .map(|f| f.expect("entry").path())
        .filter(|p| {
            p.file_name()
                .expect("name")
                .to_string_lossy()
                .starts_with("payload-")
        })
        .map(|p| fs::read(p).expect("contents"))
        .collect();
    data.sort_by_key(Vec::len);
    assert_eq!(data, [b"XYZ".to_vec(), b"tail".to_vec(), vec![b'a'; 16384]]);
    pause(&t, 6);
    replace(&t, 7, &ends, &[file(1)]);
    assert_eq!(t.driver.have(t.binding, 0), Ok(true));
    assert_eq!(t.driver.have(t.binding, 1), Ok(false));
    assert_eq!(
        t.driver.submit_piece(&original, 1, b"aaatail".to_vec()),
        Err(DriverError::Unauthorized)
    );
    t.driver.close().expect("stop");
}

#[test]
fn a_tampered_retained_piece_loses_possession_and_can_be_downloaded_again() {
    let t = Trial::new(pieces::metadata(), 64);
    let middle = t.choose(&[file(2)]);
    let original = t.accept(2, middle.clone());
    t.driver
        .submit_piece(&original, 0, pieces::first())
        .expect("initial piece");
    assert_eq!(t.settle().piece, PieceState::Idle);
    assert_eq!(t.driver.have(t.binding, 0), Ok(true));
    pause(&t, 3);
    fs::write(directory(&t).join("edge"), b"BAD").expect("corrupt in place");
    replace(&t, 4, &middle, &[file(1)]);
    assert_eq!(t.driver.have(t.binding, 0), Ok(false));
    assert_eq!(t.settle().piece, PieceState::Rejected);
    t.driver
        .submit_piece(&t.snapshot(), 0, pieces::first())
        .expect("retry");
    assert_eq!(t.settle().piece, PieceState::Idle);
    assert_eq!(t.driver.have(t.binding, 0), Ok(true));
    t.driver.close().expect("stop");
}

fn truncate_middle(t: &Trial) -> (Selection, Task, PathBuf) {
    let middle = t.choose(&[file(2)]);
    let original = t.accept(2, middle.clone());
    t.driver
        .submit_piece(&original, 0, pieces::first())
        .expect("initial piece");
    assert_eq!(t.settle().piece, PieceState::Idle);
    pause(t, 3);
    let retained = fs::read_dir(directory(t))
        .expect("group")
        .map(|entry| entry.expect("payload").path())
        .find(|path| {
            path.file_name()
                .expect("name")
                .to_string_lossy()
                .starts_with("payload-")
        })
        .expect("middle file");
    fs::write(&retained, []).expect("truncate an occupied payload");
    (middle, original, retained)
}

#[test]
fn a_failed_copy_before_reset_preserves_the_old_pins_picker_and_retry_path() {
    let t = Trial::new(pieces::metadata(), 64);
    let (middle, _, path) = truncate_middle(&t);
    let ends = [file(1), file(3)];
    let choice = middle
        .replace(middle.manifest_id(), middle.selection_version(), &ends)
        .expect("retire the unreadable middle file");
    propose(&t, 4, &choice);
    let pending = t.snapshot();
    assert!(t.settle().paused);
    assert_eq!(t.drive(), Progress::NotApplied);
    let rejected = t.snapshot();
    assert_eq!(rejected.revision().get(), pending.revision().get() + 1);
    assert_eq!(rejected.latest_selection(), Some(choice.key()));
    assert_eq!(
        rejected.selection(),
        Some(SelectionStatus::Confirmed(middle.key()))
    );
    assert_eq!(rejected.writers().binding_paused(t.binding), Some(true));
    assert_eq!(t.driver.have(t.binding, 0), Ok(true));
    assert_eq!(
        fs::read(directory(&t).join("edge")).expect("old edge"),
        b"XYZ"
    );

    fs::write(&path, &pieces::first()[3..]).expect("repair bytes in place");
    assert_eq!(t.drive(), Progress::Applied);
    assert!(!t.settle().paused);
    t.driver
        .submit_piece(&t.snapshot(), 1, b"aaatail".to_vec())
        .expect("old group can still write");
    assert_eq!(t.settle().piece, PieceState::Idle);
    assert_eq!(fs::read(&path).expect("middle file"), vec![b'a'; 16384]);
    pause(&t, 6);
    let retry = Selection::after_rejection(&t.manifest, choice.key(), &ends)
        .expect("fresh selection version");
    propose(&t, 7, &retry);
    assert_eq!(t.drive(), Progress::Applied);
    assert_eq!(
        t.snapshot().selection(),
        Some(SelectionStatus::Confirmed(retry.key()))
    );
    for index in 0..2 {
        assert_eq!(t.driver.have(t.binding, index), Ok(true));
    }
    t.driver.close().expect("stop");
}

#[test]
fn unreadable_staged_bytes_surface_a_diagnostic_without_claiming_the_change_was_rejected() {
    use ito_ports::store::StoreFailure;

    let t = Trial::new(pieces::metadata(), 64);
    let (middle, original, _) = truncate_middle(&t);
    let choice = middle
        .replace(
            middle.manifest_id(),
            middle.selection_version(),
            &[file(1), file(2)],
        )
        .expect("change");
    propose(&t, 4, &choice);
    let pending = t.snapshot();
    let worker = t.host.controls(&t.driver);
    let failure = DriverError::Storage(StoreFailure::Unavailable);
    wait(|| match t.driver.pump(t.binding) {
        Ok(state) => {
            assert!(!state.idle && !state.transferring);
            None
        }
        Err(error) => {
            assert_eq!(error, failure);
            Some(())
        }
    });
    assert_eq!(worker.drive(t.binding), Ok(Progress::Uncertain));
    assert_eq!(t.snapshot(), pending);
    assert_eq!(
        t.driver.submit_piece(&original, 0, pieces::first()),
        Err(DriverError::Pending)
    );
    assert_eq!(t.driver.close(), Err(failure));
}

#[test]
fn removal_retires_the_selection_without_waiting_for_the_recheck_or_its_reply() {
    use ito_ports::control::{ControlDriver, ControlStore, Outcome, Pending, StopPageRequest};
    let t = Trial::new(pieces::metadata(), 64);
    let first = t.choose(&[file(2)]);
    let task = t.accept(2, first.clone());
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("install data");
    assert_eq!(t.settle().piece, PieceState::Idle);
    pause(&t, 3);
    let next = first
        .replace(first.manifest_id(), first.selection_version(), &[file(1)])
        .expect("replace");
    propose(&t, 4, &next);
    let prior = t
        .host
        .store
        .control_snapshot(t.host.history, t.binding)
        .expect("pending");
    let Some(Pending::Inspect { action, .. }) = prior.pending else {
        panic!("missing inspection")
    };
    let id = task.execution().task;
    t.host
        .service
        .submit(t.client.remove(6, id, prior.task.control_version()))
        .expect("remove");
    let worker = t.host.controls(&t.driver);
    assert_eq!(t.host.files(&t.root).release(id), Ok(false));
    assert_eq!(worker.drive(t.binding), Ok(Progress::Drained));
    assert_eq!(t.driver.pump(t.binding), Err(DriverError::Closed));
    let late = t.driver.inspect_control(
        action,
        StopPageRequest {
            offset: 0,
            limit: 1,
        },
    );
    assert_eq!(late.outcome, Outcome::Unknown);
    assert_eq!(worker.observe(late), Ok(Progress::Idle));
    assert_eq!(t.host.files(&t.root).release(id), Ok(true));
    t.driver.close().expect("closed");
}
