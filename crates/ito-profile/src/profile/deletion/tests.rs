//! Deletion requires a second authority, a current version and every claimed member.
mod interruption;

use crate::{
    DeletionKey, DeletionPhase, FileId, ProfileClient, ProfileError, ShutdownState, StoreFailure,
    TaskId,
    fixture::{add, eventually, profile},
};
use std::{fs, time::Duration};

const TIMEOUT: Duration = Duration::from_secs(45);

fn finished(app: &ProfileClient, task: TaskId, count: usize) {
    eventually(|| {
        let status = app.deletion_status(task).expect("status");
        status.len() == count
            && status.iter().all(|(_, phase)| {
                matches!(
                    phase,
                    DeletionPhase::Removed | DeletionPhase::Skipped | DeletionPhase::Unknown
                )
            })
    });
}

#[test]
fn plain_removal_and_explicit_confirmation_have_distinct_receipts_and_cleanup() {
    for delete in [false, true] {
        let (_guard, _temp, host, app) = profile();
        let row = add(&app, 1);
        let task = row.task;
        let file = FileId::new(1).expect("file");
        let saved = app.files(task).expect("files")[0]
            .saved_path
            .clone()
            .expect("allocated");
        let review = app.deletion_review(task).expect("list");
        assert_eq!(review.task(), task);
        assert_eq!(review.control_version(), row.control_version);
        let names: Vec<_> = review.files().collect();
        assert_eq!(names.len(), 1);
        assert_eq!(names[0].0, file);
        assert!(saved.ends_with(names[0].1));
        assert!(app.deletion_status(task).expect("nothing").is_empty());
        if delete {
            let version = host.delete(&review).expect("separate authority");
            assert_eq!(host.delete(&review), Ok(version));
            assert_eq!(app.remove(task, None), Ok(version));
        } else {
            app.remove(task, Some(review.control_version()))
                .expect("remove");
            assert!(host.delete(&review).is_err());
        }
        finished(&app, task, if delete { 3 } else { 2 });
        let status = app.deletion_status(task).expect("still visible");
        for index in 0..2 {
            assert!(
                status.contains(&(DeletionKey::Internal(index), DeletionPhase::Removed)),
                "{status:?}"
            );
        }
        assert_eq!(saved.exists(), !delete);
        assert_eq!(
            status.contains(&(DeletionKey::Payload(file), DeletionPhase::Removed)),
            delete
        );
        assert!(app.deletion_review(task).is_err());
        host.revoke(app.scope.principal).expect("revoke");
        assert_eq!(
            app.deletion_status(task),
            Err(ProfileError::Storage(StoreFailure::Unauthorized))
        );
        assert!(host.delete(&review).is_err());
        assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
        assert_eq!(host.delete(&review), Err(ProfileError::Closed));
    }
}

#[test]
fn stale_confirmation_cannot_follow_changes_to_the_selection_or_principal() {
    let (_guard, _temp, host, app) = profile();
    let task = add(&app, 1).task;
    let stale = app.deletion_review(task).expect("list");
    app.pause(task, None).expect("change");
    assert!(host.delete(&stale).is_err());
    assert!(app.deletion_status(task).expect("no consent").is_empty());
    let current = app.deletion_review(task).expect("list");
    host.revoke(app.scope.principal).expect("revoke");
    assert_eq!(
        host.delete(&current),
        Err(ProfileError::Storage(StoreFailure::Unauthorized))
    );
    let fresh = host.client(app.scope.principal).expect("again");
    assert!(host.delete(&current).is_err());
    assert!(fresh.deletion_status(task).expect("no consent").is_empty());
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn an_unrecognized_replacement_keeps_both_files_and_reports_the_skipped_slot() {
    let (_guard, _temp, host, app) = profile();
    let task = add(&app, 1).task;
    let saved = app.files(task).expect("files")[0]
        .saved_path
        .clone()
        .expect("allocated");
    let review = app.deletion_review(task).expect("list");
    let other = saved.with_extension("moved");
    fs::rename(&saved, &other).expect("move");
    fs::write(&saved, b"foreign").expect("replace");
    host.delete(&review).expect("accepted");
    finished(&app, task, 3);
    assert!(app.deletion_status(task).expect("status").contains(&(
        DeletionKey::Payload(FileId::new(1).expect("file")),
        DeletionPhase::Skipped
    )));
    assert_eq!(fs::read(&saved).expect("replacement"), b"foreign");
    assert_eq!(fs::read(&other).expect("moved"), b"");
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn a_deselected_busy_member_cannot_hold_up_its_siblings_or_shutdown() {
    use crate::{
        AddOptions, ManagedProfile, ProfileOptions, Torrent,
        fixture::{TORRENT, host_id},
    };
    let (_guard, temp, host, app) = profile();
    let task = app
        .add(
            host_id(),
            &Torrent::parse(TORRENT).expect("layout"),
            AddOptions::default().paused(),
        )
        .expect("add")
        .task;
    let first = FileId::new(1).expect("slot");
    let second = FileId::new(2).expect("slot");
    let before = app.deletion_review(task).expect("first list");
    app.select(task, None, &[second]).expect("deselect");
    assert!(host.delete(&before).is_err());
    let files = app.files(task).expect("visible");
    assert!(!files[0].selected && files[1].selected);
    let original = files[0].saved_path.as_ref().expect("first");
    let other = files[1].saved_path.as_ref().expect("second");
    let held = fs::File::open(original).expect("outside reader");
    held.try_lock_shared().expect("exclusive changes blocked");
    let all = app.deletion_review(task).expect("all allocations");
    assert_eq!(
        all.files().map(|(file, _)| file).collect::<Vec<_>>(),
        [first, second]
    );
    host.delete(&all).expect("confirm");
    eventually(|| {
        let status = app.deletion_status(task).expect("results");
        status.contains(&(DeletionKey::Payload(second), DeletionPhase::Removed))
            && status.contains(&(DeletionKey::Payload(first), DeletionPhase::Pending))
    });
    assert!(original.is_file());
    assert!(!other.exists());
    assert!(app.files(task).expect("released").is_empty());
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    drop(held);
    let reopened = ManagedProfile::open(ProfileOptions::new(
        temp.path().join("db/tasks.db"),
        temp.path().join("output"),
    ))
    .expect("reopen");
    assert_eq!(
        reopened.delete(&all),
        Err(ProfileError::Storage(StoreFailure::Unauthorized))
    );
    let client = reopened.client(app.scope.principal).expect("fresh grant");
    finished(&client, task, 4);
    assert!(
        client
            .deletion_status(task)
            .expect("clean")
            .iter()
            .all(|(_, phase)| *phase == DeletionPhase::Removed)
    );
    assert!(!original.exists());
    assert_eq!(reopened.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn a_confirmed_removal_fences_reads_before_their_delivery() {
    let (_guard, _temp, host, app) = profile();
    let task = add(&app, 2).task;
    let file = FileId::new(2).expect("file");
    let reader = app.open_reader(task, file, TIMEOUT).expect("reader");
    let version = host
        .delete(&app.deletion_review(task).expect("review"))
        .expect("delete");
    assert_eq!(app.remove(task, None), Ok(version));
    let mut output = [42];
    assert_eq!(
        reader.read_at(0, &mut output, TIMEOUT),
        Err(ProfileError::ReaderClosed)
    );
    assert_eq!(output, [42]);
    reader.cancel();
    finished(&app, task, 3);
    assert!(
        app.deletion_status(task)
            .expect("status")
            .contains(&(DeletionKey::Payload(file), DeletionPhase::Removed))
    );
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
