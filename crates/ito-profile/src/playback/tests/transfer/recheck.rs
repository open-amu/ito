//! Move the root at a candidate boundary. An inaccessible lease cannot
//! decide whether an intact piece belongs to the new writer.

use super::*;
use ito_domain::Completion;
use ito_ports::control::Progress;
use ito_runtime::{Checkpoints, Controls, RecheckState};
use std::sync::mpsc::sync_channel;

#[test]
fn a_root_outage_mid_recheck_after_reopen_preserves_both_verified_pieces() {
    let (_sessions, temp, mut host, app) = profile();
    let timeout = Duration::from_secs(15);
    let (info, sources) = Metainfo::extract(METAINFO).expect("two pieces");
    let key = || app.request().expect("key");
    let row = app.create(key(), &info, &sources).expect("create");
    let task = row.task;
    let files = [1, 2].map(|index| FileId::new(index).expect("file"));
    let choice = app
        .select(key(), task, row.control_version, &files)
        .expect("both");
    eventually(|| {
        app.task_view(task)
            .map(|view| view.record.completion())
            .expect("ready")
            .is_some()
    });
    let original = app.task(task).expect("active");
    let first = original.writers().bindings().next().expect("bound");
    let group = app
        .shared
        .store
        .manifest(app.shared.store.history(), task)
        .expect("claim");
    for (index, byte) in [(0, b'A'), (1, b'B')] {
        let owner = driver(&app, task);
        owner
            .submit_piece(&original, index, vec![byte; PIECE])
            .expect("piece");
        eventually(|| {
            owner.have(first, index) == Ok(true) && owner.pump(first).expect("settled").idle
        });
    }
    let paused = app
        .pause(key(), task, choice.control_version)
        .expect("pause");
    eventually(|| app.task(task).expect("paused").writers().all_paused());
    assert_eq!(host.close(timeout), Ok(ShutdownState::Clean));

    let root = temp.path().join("output");
    let away = temp.path().join("away");
    let mut host = ManagedProfile::open(ProfileOptions::new(
        temp.path().join("db/tasks.db"),
        root.clone(),
    ))
    .expect("reopen");
    let app = host
        .client(PrincipalId::new(1).expect("principal"))
        .expect("client");
    let shared = &app.shared;
    let store = &*shared.store;
    let history = store.history();
    // Take over selection and the first recheck turn before handing the
    // same picker back to the session. Resume only after the gate is set.
    let (ready, scheduled) = sync_channel(0);
    let (proceed, checked) = sync_channel(0);
    *shared.before_selection.lock().expect("hook") = Some(Box::new(move || {
        ready.send(()).expect("selection");
        checked.recv_timeout(timeout).expect("first piece");
    }));
    let request = app.request().expect("resume key");
    let resumed = app
        .resume(request, task, paused.control_version)
        .expect("resume");
    request_reader(&app, task, files[0]);
    scheduled.recv_timeout(timeout).expect("gate");
    let before = app.task(task).expect("reopened");
    let binding = before.writers().bindings().next().expect("binding");
    assert_ne!(binding, first);
    {
        let owner = driver(&app, task);
        let controls = Controls::new(store, history, &*owner, &shared.scheduler);
        assert_eq!(
            controls.drive_selection(binding, &*shared.root().expect("root")),
            Ok(Progress::Uncertain)
        );
        eventually(|| controls.drive(binding) == Ok(Progress::Applied));
        let mut scan = Checkpoints::new(store, history, &*owner, &shared.scheduler, &shared.clock);
        eventually(|| {
            assert_eq!(scan.recheck(binding), Ok(false));
            scan.recheck_progress().expect("first").phase == RecheckState::Advancing
        });
        assert_eq!(
            scan.recheck_progress().expect("progress").checked_bytes,
            PIECE as u64
        );
        assert_eq!(owner.have(binding, 0), Ok(true));
        assert_eq!(owner.have(binding, 1), Ok(false));
    }
    let pending = app.task(task).expect("checking");
    assert!(pending.rechecking());
    request_reader(&app, task, files[0]);
    fs::rename(&root, &away).expect("move root");
    proceed.send(()).expect("continue");
    eventually(|| {
        app.task_view(task).map(crate::status::obstacle) == Ok(Some(crate::status::Files))
    });
    assert_eq!(app.task(task), Ok(pending.clone()));
    assert_eq!(
        app.task_view(task).map(|view| view.record.completion()),
        Ok(Some(Completion::AllVerified))
    );
    assert!(!root.exists());
    fs::rename(&away, &root).expect("return original");
    eventually(|| {
        running(&app, task)
            && app.task_view(task).map(crate::status::obstacle) != Ok(Some(crate::status::Files))
    });
    let confirmed = app.task(task).expect("verified");
    assert_eq!(confirmed.execution(), pending.execution());
    assert_eq!(confirmed.control_version(), resumed.control_version);
    assert_eq!(app.receipt(request), Ok(Some(resumed)));
    assert!(group == store.manifest(history, task).expect("same claim"));
    assert!(!confirmed.rechecking());
    assert!(confirmed.checkpoint_serial().is_some());
    assert_ne!(
        app.task_view(task)
            .map(crate::status::obstacle)
            .expect("unblocked"),
        Some(crate::status::Files)
    );
    assert_eq!(
        app.task_view(task).map(|view| view.record.completion()),
        Ok(Some(Completion::AllVerified))
    );
    assert_eq!(
        driver(&app, task)
            .pump(binding)
            .expect("sample")
            .network_bytes,
        0
    );
    for (file, byte) in files.into_iter().zip(*b"AB") {
        let mut reader = app.open_reader(task, file).expect("verified file");
        let mut bytes = vec![0; PIECE];
        assert_eq!(
            reader.read_at(0, &mut bytes, timeout),
            Ok(ReadStatus::Ready)
        );
        assert_eq!(bytes, vec![byte; PIECE]);
        reader.close().expect("release");
    }
    assert_eq!(host.close(timeout), Ok(ShutdownState::Clean));
}
