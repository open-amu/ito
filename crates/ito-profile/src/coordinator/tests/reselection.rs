//! A paused successor must accept a new choice without running, even
//! when a previously verified file has become shorter.

use super::*;
use crate::{ManagedProfile, PrincipalId, ProfileClient, ProfileOptions};
use ito_domain::Completion;

fn reopen(temp: &tempfile::TempDir) -> (ManagedProfile, ProfileClient) {
    let options = ProfileOptions::new(temp.path().join("db/tasks.db"), temp.path().join("output"));
    let host = ManagedProfile::open(options).expect("reopen");
    let client = host
        .client(PrincipalId::new(1).expect("principal"))
        .expect("client");
    (host, client)
}

#[test]
fn a_shortened_piece_can_be_rechecked_then_removed_on_the_same_writer() {
    recheck_shortened(true);
}

#[test]
fn a_shortened_piece_can_be_rechecked_then_closed_while_paused() {
    recheck_shortened(false);
}

fn recheck_shortened(remove: bool) {
    let (_sessions, temp, mut host, app) = profile();
    let timeout = Duration::from_secs(10);
    let row = add(&app, 2);
    let task = row.task;
    let payload = FileId::new(2).expect("payload");
    eventually(|| {
        app.task_view(task).map(|view| view.record.completion()) == Ok(Some(Completion::Incomplete))
    });
    let store = &*app.shared.store;
    let claim = store.manifest(store.history(), task).expect("claim");
    let path = fs::read_dir(temp.path().join("output").join(claim.name()))
        .expect("task folder")
        .map(|entry| entry.expect("member").path())
        .find(|path| {
            path.file_name()
                .expect("name")
                .to_string_lossy()
                .starts_with("payload-")
        })
        .expect("selected file");
    assert_eq!(host.close(timeout), Ok(ShutdownState::Clean));

    // Seed the stopped file. Only a fresh native verification can
    // establish the piece that the next selection will try to retain.
    fs::write(&path, b"a").expect("complete payload");
    let (mut host, app) = reopen(&temp);
    let request = || app.request().expect("request");
    // The recheck seals while physically paused. Wait for its resume
    // before asking for a distinct, confirmed pause for reselection.
    eventually(|| {
        let current = app.task(task).expect("replacement");
        current.completion() == Some(Completion::AllVerified) && !current.writers().all_paused()
    });
    let pause = app
        .pause(request(), task, row.control_version)
        .expect("pause");
    eventually(|| app.task(task).expect("paused").writers().all_paused());
    let before = app.task(task).expect("confirmed");
    let binding = before.writers().bindings().next().expect("binding");
    fs::write(&path, []).expect("shorten the verified payload");
    let key = request();
    let choice = app
        .select(key, task, pause.control_version, &[payload])
        .expect("same files");
    let expected = app.task(task).expect("requested").latest_selection();
    assert!(expected.is_some());
    assert_ne!(expected, before.confirmed_selection());
    eventually(|| {
        app.task(task).expect("rechecked").confirmed_selection() == expected
            || app.task_view(task).map(crate::status::obstacle) == Ok(Some(crate::status::Files))
    });
    let after = app.task(task).expect("settled");
    assert_eq!(after.execution(), before.execution());
    assert_eq!(after.writers().binding_paused(binding), Some(true));
    assert_eq!(after.desired(), Desired::Paused);
    assert_eq!(after.control_version(), choice.control_version);
    assert_eq!(app.receipt(key), Ok(Some(choice)));
    let store = &*app.shared.store;
    assert!(store.manifest(store.history(), task) == Ok(claim));
    if !remove {
        assert_eq!(host.close(timeout), Ok(ShutdownState::Clean));
    }
    assert_eq!(after.confirmed_selection(), expected);
    assert!(after.revision().get() > choice.revision.get());
    if remove {
        let resumed = app
            .resume(request(), task, choice.control_version)
            .expect("resume");
        eventually(|| {
            app.task_view(task).map(|view| view.record.completion())
                == Ok(Some(Completion::Incomplete))
        });
        app.remove(request(), task, resumed.control_version)
            .expect("remove");
        eventually(|| app.task(task).expect("removed").is_released());
        assert!(matches!(
            store.manifest(store.history(), task),
            Err(StoreFailure::StalePlan)
        ));
        assert_eq!(host.close(timeout), Ok(ShutdownState::Clean));
    }
    assert_eq!(fs::metadata(&path).expect("retained").len(), 0);
}

#[test]
fn a_paused_successor_can_queue_a_new_selection_across_clean_reopens() {
    let (_sessions, temp, mut host, app) = profile();
    let timeout = Duration::from_secs(45);
    let row = add(&app, 2);
    let task = row.task;
    eventually(|| {
        app.task(task)
            .expect("sealed")
            .checkpoint_serial()
            .is_some()
    });
    let paused = app
        .pause(app.request().expect("pause"), task, row.control_version)
        .expect("pause")
        .control_version;
    eventually(|| app.task(task).expect("writer").writers().all_paused());
    assert_eq!(host.close(timeout), Ok(ShutdownState::Clean));
    let (mut host, app) = reopen(&temp);
    let before = app.task(task).expect("retained");
    assert_eq!(before.creation(), Creation::Ready);
    assert!(before.latest_selection().is_some());
    let replacement = FileId::new(1).expect("empty file");
    let old = FileId::new(2).expect("old selection");
    let key = app.request().expect("select");
    let choice = app
        .select(key, task, paused, &[replacement])
        .expect("replace the inherited choice while paused");
    let queued = app.task(task).expect("pending");
    assert_eq!(queued.desired(), Desired::Paused);
    assert_eq!(queued.creation(), Creation::Ready);
    assert_eq!(queued.last_attempt(), None);
    assert_eq!(queued.confirmed_selection(), None);
    assert_eq!(queued.control_version(), choice.control_version);
    let second_key = app.request().expect("second change");
    let second = app
        .select(second_key, task, choice.control_version, &[old])
        .expect("replace an unsent choice while paused");
    let third_key = app.request().expect("third change");
    let third = app
        .select(third_key, task, second.control_version, &[replacement])
        .expect("choose the new file again");
    let queued = app.task(task).expect("pending");
    assert_eq!(
        queued
            .latest_selection()
            .expect("third")
            .selection_version
            .get(),
        3
    );
    assert_eq!(queued.revision().get(), before.revision().get() + 3);
    assert_eq!(queued.control_version(), third.control_version);
    assert_eq!(queued.last_attempt(), None);
    assert_eq!(queued.desired(), Desired::Paused);
    assert_eq!(queued.confirmed_selection(), None);
    assert_eq!(host.close(timeout), Ok(ShutdownState::Clean));

    let (mut host, app) = reopen(&temp);
    assert_eq!(app.task(task).expect("recovered"), queued);
    assert_eq!(app.select(key, task, paused, &[replacement]), Ok(choice));
    assert_eq!(
        app.select(second_key, task, choice.control_version, &[old]),
        Ok(second)
    );
    assert_eq!(
        app.select(third_key, task, second.control_version, &[replacement]),
        Ok(third)
    );
    assert_eq!(
        app.select(key, task, paused, &[old]),
        Err(ProfileError::Storage(StoreFailure::RequestConflict))
    );
    app.resume(app.request().expect("resume"), task, third.control_version)
        .expect("resume");
    eventually(|| {
        let current = app.task(task).expect("rechecked");
        current.confirmed_selection().is_some()
            && current.checkpoint_serial().is_some()
            && !current.rechecking()
            && !current.writers().all_paused()
            && current
                .completion()
                .is_some_and(|progress| progress.wanted_complete())
    });
    app.open_reader(task, replacement)
        .expect("new selection")
        .close()
        .expect("close");
    assert!(app.open_reader(task, old).is_err());
    assert_eq!(
        app.task(task).expect("bound").confirmed_selection(),
        queued.latest_selection()
    );
    assert_eq!(host.close(timeout), Ok(ShutdownState::Clean));
    let (mut host, app) = reopen(&temp);
    assert_eq!(app.select(key, task, paused, &[replacement]), Ok(choice));
    assert_eq!(
        app.select(second_key, task, choice.control_version, &[old]),
        Ok(second)
    );
    assert_eq!(
        app.select(third_key, task, second.control_version, &[replacement]),
        Ok(third)
    );
    assert_eq!(host.close(timeout), Ok(ShutdownState::Clean));
}
