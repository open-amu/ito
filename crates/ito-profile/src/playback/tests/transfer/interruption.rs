//! A denied native write ends this disk worker. Keep the original
//! choice while any pin differs, then recheck on a fresh writer.

use super::*;
use ito_domain::{Creation, Desired};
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

#[derive(Clone, Copy)]
enum Change {
    Moved,
    Linked,
    Folder,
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
    eventually(|| app.completion(task).expect("running").is_some());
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
    }
    .expect("interrupt");
    driver(&app, task)
        .submit_piece(&original, 1, vec![b'B'; PIECE])
        .expect("second");
    eventually(|| app.blocker(task) == Ok(Some(TaskBlocker::Files)));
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
    let pause = if matches!(change, Change::Folder) {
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
    let cursor = app.snapshot(Filter::Task(task)).expect("task").cursor();
    let mut changes = app.subscribe(cursor, NonZeroU16::MIN).expect("watch");
    match change {
        Change::Moved => fs::rename(&away, &target),
        Change::Linked => fs::remove_file(&away),
        Change::Folder => fs::rename(&away, &folder),
    }
    .expect("return originals");
    let timeout = Duration::from_secs(10);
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
    eventually(|| {
        app.completion(task)
            .expect("rechecked")
            .is_some_and(|progress| !progress.wanted_complete())
    });
    let current = app.task(task).expect("new picker");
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
        app.completion(task)
            .expect("verified")
            .is_some_and(|progress| progress.wanted_complete())
    });
    assert_eq!(host.close(timeout), Ok(ShutdownState::Clean));
}
