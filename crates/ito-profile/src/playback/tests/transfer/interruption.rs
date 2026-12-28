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

#[derive(Clone, Copy)]
enum Change {
    Moved,
    Linked,
    Folder,
    Deleted,
    Replaced,
}

fn interrupt(change: Change) {
    let (_sessions, temp, mut host, app) = profile();
    let (input, sources) = Metainfo::extract(METAINFO).expect("two pieces");
    let key = || app.request().expect("key");
    let row = app.create(key(), &input, &sources).expect("create");
    let task = row.task;
    let first = FileId::new(1).expect("first");
    let second = FileId::new(2).expect("second");
    let request = key();
    let selection = app
        .select(request, task, row.control_version, &[first, second])
        .expect("select");
    eventually(|| {
        app.task_view(task)
            .map(|view| view.record.completion)
            .expect("running")
            .is_some()
    });
    let original = app.task(task).expect("bound");
    let binding = original.writers().bindings().next().expect("binding");
    let store = &*app.shared.store;
    let manifest = || store.manifest(store.history(), task).expect("claimed");
    let claim = manifest();
    let folder = temp.path().join("output").join(claim.name());
    let away = temp.path().join("away");
    let payloads = || {
        fs::read_dir(&folder)
            .expect("group")
            .map(|entry| entry.expect("file").path())
            .filter(|path| {
                path.file_name()
                    .expect("member")
                    .to_string_lossy()
                    .starts_with("payload-")
            })
    };
    driver(&app, task)
        .submit_piece(&original, 0, vec![b'A'; PIECE])
        .expect("first");
    eventually(|| {
        let owner = driver(&app, task);
        owner.have(binding, 0) == Ok(true) && owner.pump(binding).expect("settled").idle
    });
    let target = payloads()
        .find(|path| path.metadata().expect("payload").len() == 0)
        .expect("unwritten second file");
    match change {
        Change::Moved => fs::rename(&target, &away),
        Change::Linked => fs::hard_link(&target, &away),
        Change::Folder => fs::rename(&folder, &away),
        Change::Deleted => fs::remove_file(&target),
        Change::Replaced => fs::rename(&target, &away).and_then(|()| fs::write(&target, b"other")),
    }
    .expect("interrupt");
    driver(&app, task)
        .submit_piece(&original, 1, vec![b'B'; PIECE])
        .expect("second");
    eventually(|| {
        app.task_view(task).map(crate::status::obstacle) == Ok(Some(crate::status::Files))
    });
    let cursor = app.snapshot(Filter::Task(task)).expect("task").cursor();
    let mut changes = app.subscribe(cursor, NonZeroU16::MIN).expect("watch");
    assert!(
        changes
            .next_batch(Duration::from_millis(500))
            .expect("no early retirement")
            .is_none()
    );
    assert_eq!(app.task(task).expect("held"), original);
    assert!(claim == manifest());
    assert_eq!(
        driver(&app, task).pump(binding),
        Err(ito_libtorrent::DriverError::Storage(
            StoreFailure::Unauthorized
        ))
    );
    let pause = if matches!(change, Change::Folder | Change::Replaced) {
        Some(
            app.pause(key(), task, selection.control_version)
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
    changes.close();
    let timeout = Duration::from_secs(10);
    let cursor = app.snapshot(Filter::Task(task)).expect("task").cursor();
    let mut changes = app.subscribe(cursor, NonZeroU16::MIN).expect("watch");
    match change {
        Change::Moved => fs::rename(&away, &target),
        Change::Linked => fs::remove_file(&away),
        Change::Folder => fs::rename(&away, &folder),
        Change::Deleted | Change::Replaced => {
            reselect(&app, &held, first, second, changes);
            assert!(claim == manifest());
            let current = app.task(task).expect("rechecked");
            app.remove(key(), task, current.control_version())
                .expect("remove");
            eventually(|| app.task(task).expect("drain").is_released());
            if matches!(change, Change::Deleted) {
                assert!(!target.exists());
            } else {
                assert_eq!(fs::read(target).expect("untouched"), b"other");
            }
            assert_eq!(host.close(timeout), Ok(ShutdownState::Clean));
            return;
        }
    }
    .expect("return originals");
    assert!(
        (0..10).any(|_| changes
            .next_batch(Duration::from_secs(1))
            .expect("handoff")
            .is_some()),
        "no handoff after the original pins returned"
    );
    changes.close();
    eventually(|| app.task(task).expect("successor").execution() != original.execution());
    if let Some(paused) = pause {
        let successor = app.task(task).expect("paused successor");
        assert_eq!(successor.desired(), Desired::Paused);
        assert_eq!(successor.control_version(), paused.control_version);
        assert_eq!(successor.creation(), Creation::Ready);
        assert!(successor.needs_full_recheck());
        assert_eq!(successor.latest_selection(), original.confirmed_selection());
        app.resume(key(), task, paused.control_version)
            .expect("resume");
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
        app.select(request, task, row.control_version, &[first, second]),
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
            .map(|view| view.record.completion)
            .expect("verified")
            .is_some_and(|progress| progress.wanted_complete())
    });
    assert_eq!(host.close(timeout), Ok(ShutdownState::Clean));
}

fn reselect(
    app: &ProfileClient,
    held: &Task,
    first: FileId,
    second: FileId,
    mut changes: crate::Subscription<'_>,
) {
    let task = held.execution().task;
    let key = || app.request().expect("key");
    let expected = held.control_version();
    // An accepted pause alone does not authorize a same-group recheck.
    let same = key();
    assert_eq!(
        app.select(same, task, expected, &[first, second]),
        Err(ProfileError::Storage(StoreFailure::InvalidPlan))
    );
    assert_eq!(app.receipt(same), Ok(None));
    let missing = key();
    assert_eq!(
        app.select(missing, task, expected, &[second]),
        Err(ProfileError::Storage(StoreFailure::Unauthorized))
    );
    assert_eq!(app.receipt(missing), Ok(None));
    assert_eq!(app.task(task).expect("unchanged"), *held);

    let request = key();
    let accepted = app
        .select(request, task, expected, &[first])
        .expect("survivor");
    assert_eq!(accepted.revision.get(), held.revision().get() + 1);
    assert!(
        (0..10).any(|_| {
            changes
                .next_batch(Duration::from_secs(1))
                .expect("progress");
            app.task(task).expect("successor").execution() != held.execution()
        }),
        "no handoff for the unsent choice of surviving files"
    );
    changes.close();
    let successor = app.task(task).expect("successor");
    assert_eq!(successor.control_version(), accepted.control_version);
    assert_eq!(successor.desired(), held.desired());
    if held.desired() == Desired::Paused {
        assert_eq!(successor.creation(), Creation::Ready);
        assert!(successor.inherited_selection() && successor.needs_full_recheck());
        app.resume(key(), task, accepted.control_version)
            .expect("resume");
    }
    eventually(|| running(app, task));
    let current = app.task(task).expect("confirmed");
    assert_eq!(current.completion(), Some(Completion::WantedOnly));
    assert!(current.checkpoint_serial().is_some() && !current.rechecking());
    let binding = current.writers().bindings().next().expect("new writer");
    assert_eq!(driver(app, task).have(binding, 0), Ok(true));
    assert_eq!(driver(app, task).have(binding, 1), Ok(false));
    assert_eq!(app.select(request, task, expected, &[first]), Ok(accepted));
}
