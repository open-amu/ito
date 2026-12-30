//! Exercise both ways of joining the worker on a live session. Inject
//! only its final result, after the real reader returns its physical lease.

use super::*;
use crate::{
    Receipt, ShutdownState,
    fixture::{add, eventually, profile},
};

fn payload() -> FileId {
    FileId::new(2).expect("one byte file")
}

fn failed_worker(app: &ProfileClient, failure: fn() -> Result<(), ProfileError>) -> Receipt {
    let row = add(app, payload().get());
    eventually(|| {
        let task = app.task(row.task).expect("live task");
        task.checkpoint_serial().is_some() && !task.writers().all_paused()
    });
    app.open_reader(row.task, payload(), Duration::from_secs(10))
        .expect("reader")
        .cancel();
    let readers = &app.shared.playback;
    eventually(|| readers.idle(row.task));
    let injected = thread::spawn(failure);
    eventually(|| injected.is_finished());
    let original = {
        let mut sessions = readers.0.lock().expect("registrations");
        let registration = sessions.get_mut(&row.task.get()).expect("live session");
        let WorkerSlot::Active(worker) = &mut registration.worker else {
            panic!("the worker must still be waiting for a join")
        };
        std::mem::replace(&mut worker.join, injected)
    };
    original.join().expect("join").expect("clean release");
    row
}

#[test]
fn busy_is_reported_once_then_the_same_session_accepts_and_releases_a_reader() {
    let (_sessions, _temp, host, app) = profile();
    let row = failed_worker(&app, || Err(StoreFailure::Busy.into()));
    let before = app.task(row.task).expect("live task");
    assert!(matches!(
        app.open_reader(row.task, payload(), Duration::ZERO),
        Err(ProfileError::Storage(StoreFailure::Busy))
    ));
    assert!(app.shared.playback.idle(row.task));
    let reader = app
        .open_reader(row.task, payload(), Duration::from_secs(10))
        .expect("reopened");
    assert!(!app.shared.playback.idle(row.task));
    let mut output = [7];
    assert_eq!(
        reader.read_at(0, &mut output, Duration::from_millis(25)),
        Ok(ReadStatus::TimedOut)
    );
    assert_eq!(output, [7]);
    reader.cancel();
    eventually(|| app.shared.playback.idle(row.task));
    let after = app.task(row.task).expect("same session");
    assert_eq!(after.execution(), before.execution());
    assert_eq!(after.control_version(), before.control_version());
    assert!(!after.is_released());
    assert_eq!(
        host.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn a_playback_error_without_another_open_does_not_block_removal() {
    let (_sessions, _temp, host, app) = profile();
    let removed = failed_worker(&app, || Err(StoreFailure::Unavailable.into()));
    app.remove(
        app.request().expect("key"),
        removed.task,
        removed.control_version,
    )
    .expect("remove");
    eventually(|| app.task(removed.task).expect("task").is_released());
    assert_eq!(
        host.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
    assert!(
        app.shared
            .playback
            .0
            .lock()
            .expect("registrations")
            .is_empty()
    );
}

#[test]
fn a_playback_error_without_another_open_does_not_block_close() {
    let (_sessions, _temp, host, app) = profile();
    let closing = failed_worker(&app, || Err(StoreFailure::Unavailable.into()));
    assert!(!app.task(closing.task).expect("retained").is_released());
    assert_eq!(
        host.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
    assert!(
        app.shared
            .playback
            .0
            .lock()
            .expect("registrations")
            .is_empty()
    );
}

#[test]
fn joining_during_close_preserves_terminal_store_failures_and_panics() {
    for (injected, expected) in [
        (
            (|| Err(StoreFailure::Corrupt.into())) as fn() -> Result<(), ProfileError>,
            ProfileError::Storage(StoreFailure::Corrupt),
        ),
        (|| panic!("playback worker lost"), ProfileError::Thread),
    ] {
        let (_sessions, _temp, host, app) = profile();
        let row = failed_worker(&app, injected);
        let before = app.task(row.task).expect("retained");
        assert_eq!(host.shutdown(Duration::from_secs(15)), Err(expected));
        assert_eq!(
            app.shared.task(row.task).expect("preserved").execution(),
            before.execution()
        );
    }
}

#[test]
fn a_panicked_worker_cannot_be_replaced_or_certified_as_clean() {
    let (_sessions, _temp, host, app) = profile();
    let row = failed_worker(&app, || panic!("playback worker lost"));
    for _ in 0..2 {
        assert!(matches!(
            app.open_reader(row.task, payload(), Duration::from_secs(10)),
            Err(ProfileError::Thread)
        ));
        assert!(!app.shared.playback.idle(row.task));
    }
    let before = app.task(row.task).expect("retained");
    assert!(!before.is_released());
    assert_eq!(
        host.shutdown(Duration::from_secs(15)),
        Err(ProfileError::Thread)
    );
    assert_eq!(
        app.shared.task(row.task).expect("preserved").execution(),
        before.execution()
    );
}
