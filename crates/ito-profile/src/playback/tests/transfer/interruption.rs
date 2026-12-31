//! A denied native write ends this disk worker. Wait for the original
//! files or carry a new choice to a fresh writer for recheck.

use super::*;
use ito_domain::{Completion, Creation, Desired, Task};
use ito_ports::control::ControlStore;

#[test]
fn a_returned_payload_after_a_denied_write_allows_a_fresh_writer_to_finish() {
    interrupt(Change::Moved);
}

#[test]
fn removing_an_extra_link_after_a_denied_write_allows_a_fresh_writer_to_finish() {
    interrupt(Change::Linked);
}

#[test]
fn a_pause_after_a_denied_write_survives_the_return_of_the_task_folder() {
    interrupt(Change::Folder);
}

#[test]
fn a_denied_write_after_deletion_allows_reselection_without_reopening() {
    interrupt(Change::Deleted);
}

#[test]
fn a_denied_write_after_replacement_keeps_reselection_paused_until_resume() {
    interrupt(Change::Replaced);
}

#[test]
fn a_deleted_payload_after_a_failed_write_requires_handoff_before_redownload() {
    interrupt(Change::Redownload);
}

#[test]
fn a_stranger_cannot_be_used_during_an_explicit_paused_check() {
    interrupt(Change::Preserve);
}

#[derive(Clone, Copy)]
enum Change {
    Moved,
    Linked,
    Folder,
    Deleted,
    Replaced,
    Redownload,
    Preserve,
}

#[test]
fn an_upload_sample_before_the_next_pump_keeps_a_denied_write_recoverable() {
    interrupt_at(Change::Moved, true);
}

fn interrupt(change: Change) {
    interrupt_at(change, false);
}

fn interrupt_at(change: Change, sample_first: bool) {
    let (_sessions, temp, host, app) = profile();
    let torrent = crate::Torrent::parse(METAINFO).expect("two pieces");
    let host_id = crate::fixture::host_id();
    let selection = app
        .add(host_id, &torrent, crate::AddOptions::default())
        .expect("add both");
    let task = selection.task;
    let first = FileId::new(1).expect("first");
    let second = FileId::new(2).expect("second");
    eventually(|| {
        app.task_view(task)
            .map(|view| view.record.completion())
            .expect("running")
            .is_some()
    });
    let original = app.task(task).expect("bound");
    let binding = original.writers().bindings().next().expect("binding");
    let store = &*app.shared.store;
    let manifest = || store.manifest(store.history(), task).expect("claimed");
    let claim = manifest();
    let folder = temp.path().join("output/.ito").join(claim.name());
    let away = temp.path().join("away");
    let target = crate::fixture::saved_path(&app, task, second, temp.path().join("output/x/b"));
    driver(&app, task)
        .submit_piece(&original, 0, vec![b'A'; PIECE])
        .expect("first");
    eventually(|| {
        let owner = driver(&app, task);
        owner.have(binding, 0) == Ok(true) && owner.pump(binding).expect("settled").idle
    });
    assert_eq!(target.metadata().expect("unwritten second file").len(), 0);
    // Stop the worker at its upload observation. The driver's disk
    // watcher can still deny the second write without a host pump.
    let release = sample_first.then(|| {
        let (at_sample, ready) = std::sync::mpsc::sync_channel(0);
        let (release, resume) = std::sync::mpsc::sync_channel(0);
        *app.shared.before_upload_sample.lock().expect("gate") = Some(Box::new(move || {
            at_sample.send(()).expect("sample");
            resume.recv().expect("denied");
        }));
        ready.recv_timeout(Duration::from_secs(10)).expect("sample");
        release
    });
    match change {
        Change::Moved => fs::rename(&target, &away),
        Change::Linked => fs::hard_link(&target, &away),
        Change::Folder => fs::rename(&folder, &away),
        Change::Deleted | Change::Redownload => fs::remove_file(&target),
        Change::Replaced | Change::Preserve => {
            fs::rename(&target, &away).and_then(|()| fs::write(&target, b"other"))
        }
    }
    .expect("interrupt");
    driver(&app, task)
        .submit_piece(&original, 1, vec![b'B'; PIECE])
        .expect("second");
    if let Some(release) = release {
        eventually(|| {
            driver(&app, task).interrupted_transfer(binding)
                == Err(ito_libtorrent::DriverError::Storage(
                    StoreFailure::Unauthorized,
                ))
        });
        release.send(()).expect("observe");
    }
    eventually(|| {
        app.task_view(task).map(crate::status::obstacle) == Ok(Some(crate::status::Files))
    });
    let (changes, mut latest) = watch(&app, &original);
    assert!(!durable_change(
        &changes,
        &mut latest,
        Duration::from_millis(500)
    ));
    assert_eq!(app.task(task).expect("held"), original);
    assert!(claim == manifest());
    assert_eq!(
        driver(&app, task).pump(binding),
        Err(ito_libtorrent::DriverError::Storage(
            StoreFailure::Unauthorized
        ))
    );
    let pause = if matches!(change, Change::Folder | Change::Replaced | Change::Preserve) {
        Some(
            app.pause(task, Some(selection.control_version))
                .expect("pause"),
        )
    } else {
        None
    };
    let held = app.task(task).expect("same writer");
    assert_eq!(held.execution(), original.execution());
    assert!(
        store
            .control_snapshot(store.history(), binding)
            .expect("control")
            .pending
            .is_none()
    );
    changes.cancel();
    let timeout = Duration::from_secs(10);
    let (changes, mut latest) = watch(&app, &held);
    match change {
        Change::Moved => fs::rename(&away, &target),
        Change::Linked => fs::remove_file(&away),
        Change::Folder => fs::rename(&away, &folder),
        Change::Redownload | Change::Preserve => {
            let request = crate::fixture::next_window(&app);
            let accepted = app.recheck(task).expect("request without reselecting");
            let receipt = crate::fixture::receipt(&app, request).expect("receipt");
            assert_eq!(receipt.control_version, accepted);
            assert_eq!(receipt.revision.get(), held.revision().get() + 1);
            assert!(durable_change(&changes, &mut latest, timeout));
            changes.cancel();
            eventually(|| {
                let current = app.task(task).expect("handoff");
                assert_eq!(current.control_version(), accepted);
                assert_eq!(current.desired(), held.desired());
                current.execution() != original.execution()
                    && current.completion() == Some(Completion::Incomplete)
                    && !current.recheck_requested()
                    && current.checkpoint_serial().is_some()
            });
            assert!(claim == manifest());
            let checked = app.task(task).expect("sealed");
            let writer = checked.writers().bindings().next().expect("fresh");
            assert_eq!(driver(&app, task).have(writer, 0), Ok(true));
            assert_eq!(driver(&app, task).have(writer, 1), Ok(false));
            if pause.is_some() {
                assert_eq!(checked.writers().binding_paused(writer), Some(true));
                assert_eq!(fs::read(&target).expect("stranger"), b"other");
                assert_eq!(fs::metadata(&away).expect("previous").len(), 0);
                app.resume(task, Some(accepted)).expect("continue");
            }
            eventually(|| running(&app, task));
            let current = app.task(task).expect("replacement");
            let path = app
                .files(task)
                .expect("files")
                .into_iter()
                .find(|row| row.file_id == second)
                .expect("second")
                .saved_path
                .expect("new file");
            assert_eq!(fs::metadata(&path).expect("new file").len(), 0);
            driver(&app, task)
                .submit_piece(&current, 1, vec![b'B'; PIECE])
                .expect("redownload");
            eventually(|| {
                app.task(task).expect("confirmed").completion() == Some(Completion::AllVerified)
            });
            assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
            assert_eq!(fs::read(path).expect("complete"), vec![b'B'; PIECE]);
            if pause.is_some() {
                assert_eq!(fs::read(target).expect("retained"), b"other");
            }
            return;
        }
        Change::Deleted | Change::Replaced => {
            reselect(&app, &held, first, second, changes, latest);
            assert!(claim == manifest());
            let current = app.task(task).expect("rechecked");
            app.remove(task, Some(current.control_version()))
                .expect("remove");
            eventually(|| app.task(task).expect("drain").is_released());
            if matches!(change, Change::Deleted) {
                assert!(!target.exists());
            } else {
                assert_eq!(fs::read(target).expect("untouched"), b"other");
            }
            assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
            return;
        }
    }
    .expect("return originals");
    assert!(
        durable_change(&changes, &mut latest, timeout),
        "no handoff after the original pins returned"
    );
    changes.cancel();
    eventually(|| app.task(task).expect("successor").execution() != original.execution());
    if let Some(paused) = pause {
        let successor = app.task(task).expect("paused successor");
        assert_eq!(successor.desired(), Desired::Paused);
        assert_eq!(successor.control_version(), paused);
        assert_eq!(successor.creation(), Creation::Ready);
        assert!(successor.needs_full_recheck());
        assert_eq!(successor.latest_selection(), original.confirmed_selection());
        app.resume(task, Some(paused)).expect("resume");
    }
    eventually(|| running(&app, task));
    let current = app.task(task).expect("new picker");
    assert_eq!(current.completion(), Some(Completion::Incomplete));
    assert!(current.checkpoint_serial().is_some() && !current.rechecking());
    assert_eq!(
        current.confirmed_selection(),
        original.confirmed_selection()
    );
    assert!(claim == manifest());
    assert_eq!(
        app.add(host_id, &torrent, crate::AddOptions::default()),
        Ok(selection)
    );
    let writer = current.writers().bindings().next().expect("new binding");
    assert_eq!(driver(&app, task).have(writer, 0), Ok(true));
    assert_eq!(driver(&app, task).have(writer, 1), Ok(false));
    driver(&app, task)
        .submit_piece(&current, 1, vec![b'B'; PIECE])
        .expect("retry");
    eventually(|| {
        app.task_view(task)
            .map(|view| view.record.completion())
            .expect("verified")
            .is_some_and(|progress| progress.wanted_complete())
    });
    assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
}

fn reselect(
    app: &ProfileClient,
    held: &Task,
    first: FileId,
    second: FileId,
    changes: Subscription,
    mut latest: Projection,
) {
    let task = held.execution().task;

    let expected = held.control_version();
    // An accepted pause alone does not authorize a same-group recheck.
    assert_eq!(
        app.select(task, Some(expected), &[first, second]),
        Ok(expected)
    );
    let same = crate::fixture::next_window(app);
    assert_eq!(
        crate::fixture::reselect_writer(app, held, &[first, second]),
        Err(ProfileError::Storage(StoreFailure::InvalidPlan))
    );
    assert_eq!(crate::fixture::receipt(app, same), None);
    let missing = crate::fixture::next_window(app);
    assert_eq!(
        app.select(task, Some(expected), &[second]),
        Err(ProfileError::Storage(StoreFailure::Unauthorized))
    );
    assert_eq!(crate::fixture::receipt(app, missing), None);
    assert_eq!(app.task(task).expect("unchanged"), *held);

    let request = crate::fixture::next_window(app);
    let control_version = app
        .select(task, Some(expected), &[first])
        .expect("survivor");
    let accepted = crate::fixture::receipt(app, request).expect("receipt");
    assert_eq!(control_version, accepted.control_version);
    assert_eq!(accepted.revision.get(), held.revision().get() + 1);
    assert!(
        (0..10).any(|_| {
            durable_change(&changes, &mut latest, Duration::from_secs(1));
            app.task(task).expect("successor").execution() != held.execution()
        }),
        "no handoff for the unsent choice of surviving files"
    );
    changes.cancel();
    let successor = app.task(task).expect("successor");
    assert_eq!(successor.control_version(), accepted.control_version);
    assert_eq!(successor.desired(), held.desired());
    if held.desired() == Desired::Paused {
        assert_eq!(successor.creation(), Creation::Ready);
        assert!(successor.inherited_selection() && successor.needs_full_recheck());
        app.resume(task, Some(accepted.control_version))
            .expect("resume");
    }
    eventually(|| running(app, task));
    let current = app.task(task).expect("confirmed");
    assert_eq!(current.completion(), Some(Completion::WantedOnly));
    assert!(current.checkpoint_serial().is_some() && !current.rechecking());
    let binding = current.writers().bindings().next().expect("new writer");
    assert_eq!(driver(app, task).have(binding, 0), Ok(true));
    assert_eq!(driver(app, task).have(binding, 1), Ok(false));
    assert_eq!(crate::fixture::receipt(app, request), Some(accepted));
    assert_eq!(
        app.select(task, None, &[first]),
        Ok(current.control_version())
    );
}
