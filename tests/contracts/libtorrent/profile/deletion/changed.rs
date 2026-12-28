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
    let task_id = before.execution().task;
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
            eventually(|| app.blocker(task_id) == Ok(Some(TaskBlocker::Files)));
            let held = app.task(task_id).expect("retained");
            assert_ne!(held.execution(), before.execution());
            assert_eq!(held.control_version(), before.control_version());
            assert_eq!(held.desired(), Desired::Run);
            assert!(!held.is_released());
            assert_eq!(held.checkpoint_serial(), None);
            assert_eq!(held.confirmed_selection(), None);
            assert!(held.latest_selection().is_some());
            match change {
                Change::Edge | Change::Folder => {
                    assert_eq!(held.creation(), Creation::Ready);
                    assert!(held.inherited_selection());
                    assert_eq!(held.last_attempt(), None);
                    assert_eq!(held.writers().bindings().count(), 0);
                }
                Change::Payload | Change::Alias => {
                    assert!(matches!(held.creation(), Creation::Bound(..)));
                    assert_eq!(held.selection(), None);
                    assert_eq!(held.writers().bindings().count(), 1);
                }
            }
            remove(&mut next, &held);
        }
        Finish::PauseThenRemove => {
            let app = client(&profile);
            app.pause(request(&app), task_id, before.control_version())
                .expect("pause");
            eventually(|| {
                let reason = app.blocker(task_id).expect("blocker");
                assert!(!matches!(
                    reason,
                    Some(TaskBlocker::Backend | TaskBlocker::ExitProof)
                ));
                reason == Some(TaskBlocker::Files)
                    && app
                        .task(task_id)
                        .expect("observed pause")
                        .writers()
                        .all_paused()
            });
            let paused = app.task(task_id).expect("paused");
            assert_eq!(paused.execution(), before.execution());
            assert_eq!(paused.checkpoint_serial(), before.checkpoint_serial());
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
