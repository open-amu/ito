//! A short read on the original descriptor takes the same unavailable
//! path as a media error. Three such writers must not start a fourth.

use super::*;

fn interrupt(app: &ProfileClient, task: &Task, path: &std::path::Path) -> PlaybackReader {
    let id = task.execution().task;
    let writer = task.writers().bindings().next().expect("binding");
    let file = FileId::new(1).expect("file");
    let reader = app
        .open_reader(id, file, Duration::from_secs(10))
        .expect("reader");
    let edit = app.shared.exclusive(id).expect("hold retirement");
    fs::write(path, [b'A'; PIECE - 1]).expect("shorten in place");
    let mut byte = [0x55];
    assert_eq!(
        reader.read_at(0, &mut byte, TIMEOUT),
        Err(ProfileError::Storage(StoreFailure::Unavailable))
    );
    assert_eq!(byte, [0x55]);
    let owner = driver(app, id);
    assert_eq!(
        owner.pump(writer),
        Err(ito_libtorrent::DriverError::Storage(
            StoreFailure::Unavailable
        ))
    );
    assert_eq!(owner.interrupted_transfer(writer), Ok(true));
    drop(owner);
    drop(edit);
    reader
}

#[test]
fn three_unreadable_pieces_on_the_original_file_stop_automatic_handoffs() {
    let (_sessions, temp, host, app) = profile();
    let id = complete(&app);
    let path = payload(&app, id, &temp);
    let store = &*app.shared.store;
    let group = store.manifest(store.history(), id).expect("claim");
    let mut current = app.task(id).expect("original");
    for _ in 0..2 {
        let _reader = interrupt(&app, &current, &path);
        let next = rechecked(&app, &current);
        repair(&app, &next);
        current = app.task(id).expect("repaired");
    }
    let _reader = interrupt(&app, &current, &path);
    let blocked = Activity::Blocked(crate::status::Damaged);
    eventually(|| {
        app.task(id).expect("handoff").execution() != current.execution()
            && (app.task_view(id).expect("status").status.activity == blocked || running(&app, id))
    });
    let parked = app.task(id).expect("successor");
    assert_eq!(app.task_view(id).expect("status").status.activity, blocked);
    assert_eq!(parked.creation(), Creation::Ready);
    assert_eq!(parked.control_version(), current.control_version());
    assert_eq!(
        parked.execution().generation.get(),
        current.execution().generation.get() + 1
    );
    assert_eq!(parked.completion(), None);
    assert!(parked.writers().is_empty() && parked.inherited_selection());
    assert!(group == store.manifest(store.history(), id).expect("same claim"));
    assert!(parked.revision().get() > current.revision().get());
    let request = || app.request().expect("request");
    let pause = app
        .pause(request(), id, parked.control_version())
        .expect("pause");
    app.resume(request(), id, pause.control_version)
        .expect("retry");
    eventually(|| running(&app, id));
    let fresh = app.task(id).expect("new intent");
    assert_eq!(fresh.execution(), parked.execution());
    repair(&app, &fresh);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
