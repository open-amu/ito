//! An absent member needs an explicit request. The former writer must
//! release custody before creation, even when paused on a complete file.

use super::*;

#[cfg(unix)]
#[test]
fn moving_the_last_file_of_a_paused_live_completion_does_not_require_a_second_request() {
    let (_sessions, temp, host, app) = profile();
    let task = complete(&app);
    let path = payload(&app, task, &temp);
    app.pause(task, None).expect("pause");
    eventually(|| app.task(task).expect("paused").writers().all_paused());
    let original = app.task(task).expect("completed writer");
    assert!(matches!(original.creation(), Creation::Bound(..)));
    assert_eq!(original.completion(), Some(AllVerified));
    let previous = Arc::downgrade(&driver(&app, task));
    let away = temp.path().join("moved");
    fs::rename(&path, &away).expect("move before the next heartbeat");
    let accepted = app.recheck(task).expect("recheck moved file once");
    eventually(|| {
        let current = app.task(task).expect("replacement");
        current.execution() != original.execution()
            && current.completion() == Some(Incomplete)
            && !current.recheck_requested()
    });
    let current = app.task(task).expect("new seal");
    assert_eq!(current.desired(), Desired::Paused);
    assert_eq!(current.control_version(), accepted);
    assert!(current.writers().all_paused());
    assert!(previous.upgrade().is_none());
    assert!(fs::read(&path).expect("new file").is_empty());
    assert_eq!(fs::read(&away).expect("old bytes"), vec![b'A'; PIECE]);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn an_unrelated_file_in_the_old_place_survives_a_requested_replacement_and_reopen() {
    let (_sessions, temp, host, app) = profile();
    let task = complete(&app);
    let path = payload(&app, task, &temp);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let away = temp.path().join("original");
    fs::rename(&path, &away).expect("move");
    fs::write(&path, b"other file").expect("reused path");
    let (host, app) = reopen(&temp);
    app.pause(task, None).expect("pause");
    let original = app.task(task).expect("complete");
    assert!(app.files(task).expect("missing")[0].missing);
    assert_eq!(original.completion(), Some(AllVerified));
    let accepted = app.recheck(task).expect("request");
    let result = finished(&app, task);
    assert_eq!(result.completion(), Some(Incomplete));
    assert_eq!(result.desired(), Desired::Paused);
    assert_eq!(result.control_version(), accepted);
    assert!(!app.shared.playback.reading_direct(task));
    let other = temp.path().join("output/x(1)");
    let file = FileId::new(1).expect("file");
    crate::fixture::saved_path(&app, task, file, other.clone());
    assert!(fs::read(&other).expect("fresh").is_empty());
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    crate::fixture::saved_path(&app, task, file, other.clone());
    assert_eq!(app.task(task).expect("paused").control_version(), accepted);
    assert!(fs::read(other).expect("still empty").is_empty());
    assert_eq!(fs::read(path).expect("unrelated"), b"other file");
    assert_eq!(fs::read(away).expect("original"), vec![b'A'; PIECE]);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
