//! A clean close returns all sessions. A paused successor must accept a
//! new choice without running, even when the old choice was confirmed.

use super::*;
use crate::{ManagedProfile, PrincipalId, ProfileOptions};

#[test]
fn a_paused_successor_can_queue_a_new_selection_across_clean_reopens() {
    let (_sessions, temp, mut host, app) = profile();
    let reopen = || {
        let options =
            ProfileOptions::new(temp.path().join("db/tasks.db"), temp.path().join("output"));
        let host = ManagedProfile::open(options).expect("reopen");
        let client = host
            .client(PrincipalId::new(1).expect("principal"))
            .expect("client");
        (host, client)
    };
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
    let (mut host, app) = reopen();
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

    let (mut host, app) = reopen();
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
            && app
                .completion(task)
                .expect("progress")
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
    let (mut host, app) = reopen();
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
