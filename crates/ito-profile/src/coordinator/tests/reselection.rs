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
    let (_sessions, temp, host, app) = profile();
    let timeout = Duration::from_secs(10);
    let row = add(&app, 2);
    let task = row.task;
    let payload = FileId::new(2).expect("payload");
    eventually(|| {
        app.task_view(task).map(|view| view.record.completion()) == Ok(Some(Completion::Incomplete))
    });
    let store = &*app.shared.store;
    let claim = store.manifest(store.history(), task).expect("claim");
    let path = crate::fixture::saved_path(&app, task, payload, temp.path().join("output/x/b"));
    assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));

    // Seed the stopped file. Only a fresh native verification can
    // establish the piece that the next selection will try to retain.
    fs::write(&path, b"a").expect("complete payload");
    let (host, app) = reopen(&temp);

    // The recheck seals while physically paused. Wait for its resume
    // before asking for a distinct, confirmed pause for reselection.
    eventually(|| {
        let current = app.task(task).expect("replacement");
        current.completion() == Some(Completion::AllVerified) && !current.writers().all_paused()
    });
    let (sender, captured) = std::sync::mpsc::sync_channel(0);
    *app.shared.paused_capture.lock().expect("probe") = Some(sender);
    let pause = app.pause(task, Some(row.control_version)).expect("pause");
    eventually(|| app.task(task).expect("paused").writers().all_paused());
    // The pause receipt and a paused binding both precede the flush.
    // Its new meter sample can still advance the revision independently.
    let serial = captured.recv_timeout(timeout).expect("pause capture");
    let before = app.task(task).expect("confirmed");
    assert_eq!(before.checkpoint_serial(), Some(serial));
    assert_eq!(before.control_version(), pause);
    assert_eq!(before.completion(), Some(Completion::AllVerified));
    let binding = before.writers().bindings().next().expect("binding");
    fs::write(&path, []).expect("shorten the verified payload");
    // Even the request slot must remain available for the independent host.
    let key = crate::fixture::next_window(&app);
    assert_eq!(app.select(task, Some(pause), &[payload]), Ok(pause));
    assert_eq!(app.task(task), Ok(before.clone()));
    let control_version = crate::fixture::reselect_writer(&app, &before, &[payload])
        .expect("same files")
        .control_version;
    let choice = crate::fixture::receipt(&app, key).expect("recheck receipt");
    assert_eq!(choice.control_version, control_version);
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
    assert_eq!(crate::fixture::receipt(&app, key), Some(choice));
    let store = &*app.shared.store;
    assert!(store.manifest(store.history(), task) == Ok(claim));
    if !remove {
        assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
    }
    assert_eq!(after.confirmed_selection(), expected);
    assert!(after.revision().get() > choice.revision.get());
    if remove {
        let resumed = app
            .resume(task, Some(choice.control_version))
            .expect("resume");
        eventually(|| {
            app.task_view(task).map(|view| view.record.completion())
                == Ok(Some(Completion::Incomplete))
        });
        app.remove(task, Some(resumed)).expect("remove");
        eventually(|| app.task(task).expect("removed").is_released());
        assert!(matches!(
            store.manifest(store.history(), task),
            Err(StoreFailure::StalePlan)
        ));
        assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
    }
    assert_eq!(fs::metadata(&path).expect("retained").len(), 0);
}

#[test]
fn a_paused_successor_can_queue_a_new_selection_across_clean_reopens() {
    let (_sessions, temp, host, app) = profile();
    let timeout = Duration::from_secs(45);
    let row = add(&app, 2);
    let task = row.task;
    eventually(|| {
        app.task(task)
            .expect("sealed")
            .checkpoint_serial()
            .is_some()
    });
    let paused = app.pause(task, Some(row.control_version)).expect("pause");
    eventually(|| app.task(task).expect("writer").writers().all_paused());
    assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    let before = app.task(task).expect("retained");
    assert_eq!(before.creation(), Creation::Ready);
    assert!(before.latest_selection().is_some());
    let replacement = FileId::new(1).expect("empty file");
    let old = FileId::new(2).expect("old selection");
    let key = crate::fixture::next_window(&app);
    let choice = app
        .select(task, Some(paused), &[replacement])
        .expect("replace the inherited choice while paused");
    let queued = app.task(task).expect("pending");
    assert_eq!(queued.desired(), Desired::Paused);
    assert_eq!(queued.creation(), Creation::Ready);
    assert_eq!(queued.last_attempt(), None);
    assert_eq!(queued.confirmed_selection(), None);
    assert_eq!(queued.control_version(), choice);
    let second_key = crate::fixture::next_window(&app);
    let second = app
        .select(task, Some(choice), &[old])
        .expect("replace an unsent choice while paused");
    let third_key = crate::fixture::next_window(&app);
    let third = app
        .select(task, Some(second), &[replacement])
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
    assert_eq!(queued.control_version(), third);
    assert_eq!(queued.last_attempt(), None);
    assert_eq!(queued.desired(), Desired::Paused);
    assert_eq!(queued.confirmed_selection(), None);
    assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));

    let replay = |app: &ProfileClient| {
        use crate::fixture::selection_receipt;
        assert_eq!(
            selection_receipt(app, key, task, paused, &[replacement]),
            Ok(choice)
        );
        assert_eq!(
            selection_receipt(app, second_key, task, choice, &[old]),
            Ok(second)
        );
        assert_eq!(
            selection_receipt(app, third_key, task, second, &[replacement]),
            Ok(third)
        );
        assert_eq!(
            selection_receipt(app, key, task, paused, &[old]),
            Err(ProfileError::Storage(StoreFailure::RequestConflict))
        );
    };
    let (host, app) = reopen(&temp);
    assert_eq!(app.task(task).expect("recovered"), queued);
    replay(&app);
    assert_eq!(app.select(task, None, &[replacement]), Ok(third));
    let conflict = ito_domain::DomainError::VersionConflict {
        expected: paused,
        actual: third,
    };
    assert_eq!(
        app.select(task, Some(paused), &[replacement]),
        Err(ito_runtime::ServiceError::from(ito_engine::PlanError::from(conflict)).into())
    );
    app.resume(task, Some(third)).expect("resume");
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
    app.open_reader(task, replacement, timeout)
        .expect("new selection")
        .cancel();
    assert!(app.open_reader(task, old, timeout).is_err());
    assert_eq!(
        app.task(task).expect("bound").confirmed_selection(),
        queued.latest_selection()
    );
    assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    replay(&app);
    assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
}
