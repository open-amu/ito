//! A changed name prevents further I/O. Only verified closure of the original
//! writer and an independent drain can transfer or release its claim.

use super::*;

#[derive(Clone, Copy)]
enum Change {
    Payload,
    Alias,
    Edge,
    Folder,
}

enum Finish {
    Remove,
    PauseThenRemove,
    Retire,
}

fn changed(change: Change) {
    for finish in [Finish::Remove, Finish::PauseThenRemove, Finish::Retire] {
        finish_changed(change, finish);
    }
}

fn finish_changed(change: Change, finish: Finish) {
    let db = ManagedDir::new().expect("db");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let mut profile = ManagedProfile::create(options.clone()).expect("create");
    let (before, payload) = selected(&profile, &root);
    let folder = payload.parent().expect("task folder");
    let moved = root.path().join("saved");
    let task_id = before.task;
    let first = checkpoint(&db, task_id);
    let edge = folder.join("edge");
    let protected = match change {
        Change::Payload => {
            fs::rename(&payload, &moved).expect("move original payload");
            fs::copy(&moved, &payload).expect("copy into original name");
            &payload
        }
        Change::Alias => {
            fs::hard_link(&payload, &moved).expect("additional hard link");
            &moved
        }
        Change::Edge => {
            fs::rename(&edge, &moved).expect("move boundary");
            fs::write(&edge, b"foreign").expect("new boundary");
            &edge
        }
        Change::Folder => {
            fs::rename(folder, &moved).expect("move folder");
            fs::create_dir(folder).expect("replacement folder");
            fs::write(&edge, b"foreign").expect("new boundary");
            &edge
        }
    };
    let original = fs::read(protected).expect("contents");
    match finish {
        Finish::Remove => remove(&mut profile, &before),
        Finish::Retire => {
            close(&mut profile);
            let mut next = ManagedProfile::open(options).expect("reopen");
            let app = client(&next);
            eventually(|| {
                app.task_view(task_id).expect("status").status.activity
                    == Activity::Blocked(TaskBlocker::Files)
            });
            let held = app.task_view(task_id).expect("retained").record;
            let (writer, serial) = checkpoint(&db, task_id);
            assert_ne!(writer, first.0);
            assert_eq!(held.control_version, before.control_version);
            assert_eq!(held.desired, Desired::Run);
            assert!(!held.released);
            assert_eq!(serial, None);
            assert!(!matches!(
                held.selection,
                Some(SelectionStatus::Confirmed(_))
            ));
            assert!(held.latest_selection.is_some());
            match change {
                Change::Edge | Change::Folder => {
                    assert_eq!(held.creation, CreationStage::Ready);
                    assert!(matches!(held.selection, Some(SelectionStatus::Pending(_))));
                }
                Change::Payload | Change::Alias => {
                    assert!(matches!(held.creation, CreationStage::Bound));
                    assert_eq!(held.selection, None);
                }
            }
            remove(&mut next, &held);
        }
        Finish::PauseThenRemove => {
            let app = client(&profile);
            app.pause(request(&app), task_id, before.control_version)
                .expect("pause");
            eventually(|| {
                let view = app.task_view(task_id).expect("blocker");
                assert!(!matches!(
                    view.status.activity,
                    Activity::Blocked(TaskBlocker::Backend | TaskBlocker::ExitProof)
                ));
                view.status.activity == Activity::Blocked(TaskBlocker::Files) && view.record.paused
            });
            let paused = app.task_view(task_id).expect("paused").record;
            assert_eq!(checkpoint(&db, task_id), first);
            assert_eq!(paused.completion(), before.completion());
            remove(&mut profile, &paused);
        }
    }
    assert_eq!(fs::read(protected).expect("unchanged"), original);
    assert!(moved.exists());
}

#[test]
fn a_copied_payload_allows_retirement_and_removal_without_reuse() {
    changed(Change::Payload);
}

#[test]
fn a_second_hard_link_allows_retirement_and_removal_without_reuse() {
    changed(Change::Alias);
}

#[test]
fn a_replaced_boundary_allows_pause_and_removal_without_reuse() {
    changed(Change::Edge);
}

#[test]
fn a_replaced_folder_allows_pause_and_removal_without_reuse() {
    changed(Change::Folder);
}
