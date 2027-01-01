//! A reader opening at the idle transition must either wake a live worker
//! or see a refusal. No test depends on the speed of a driver.

mod completion;
mod exit;
mod queueing;
mod transfer;
mod waiting;

use super::{wake::PlaybackWake, *};
use std::{thread, time::Duration};

// Use the real offline ingress for local pieces, including on reopen.
// V1 siblings and normal profile fixtures still register tracked drivers.
fn offline_v2(mut options: crate::ProfileOptions) -> crate::ProfileOptions {
    options.offline_v2 = true;
    options
}

fn offline_profile() -> (
    std::sync::MutexGuard<'static, ()>,
    tempfile::TempDir,
    crate::ManagedProfile,
    ProfileClient,
) {
    crate::fixture::profile_with(offline_v2)
}

// A predecessor's result is still visible during a replacement scan.
// A reader or an offline piece requires this writer's own seal and resume.
fn running(app: &ProfileClient, task: TaskId) -> bool {
    let current = app.task(task).expect("current writer");
    current.checkpoint_serial().is_some()
        && !current.rechecking()
        && current
            .writers()
            .bindings()
            .any(|binding| current.writers().binding_paused(binding) == Some(false))
}

// A seal can populate task_view before the worker has served pending
// readers or published that revision. Inspect the buffer without polling
// the subscriber whose first delivery the test needs to observe.
fn published_picker(app: &ProfileClient, task: TaskId) -> Option<crate::TaskStatus> {
    let current = app.task(task).expect("current writer");
    let key = ito_ports::watch::StatusKey::from(&current);
    app.shared
        .parking
        .recent()
        .since(&mut 0)
        .into_iter()
        .find(|entry| entry.key == key)
        .map(|entry| entry.at(std::time::Instant::now()))
        .filter(|status| status.traffic.is_some())
}

pub(crate) fn driver(app: &ProfileClient, task: TaskId) -> Arc<Driver> {
    let readers = app.shared.playback.0.lock().expect("registrations");
    readers
        .get(&task.get())
        .expect("live session")
        .driver
        .as_ref()
        .expect("writer registration")
        .clone()
}

fn request_reader(app: &ProfileClient, task: TaskId, file: FileId) {
    assert!(matches!(
        app.open_reader(task, file, Duration::ZERO),
        Err(ProfileError::Storage(StoreFailure::Busy))
    ));
}

#[test]
fn delayed_opens_cannot_cancel_a_group_started_by_a_newer_control() {
    let wake = PlaybackWake::default();
    let newer = ControlVersion::new(2).expect("second intent");
    wake.supersede(newer, ControlVersion::INITIAL);
    assert!(!wake.is_closed());
    wake.supersede(newer, newer);
    assert!(!wake.is_closed());
    wake.supersede(ControlVersion::INITIAL, newer);
    assert!(wake.is_closed());
    wake.notify();
    assert!(wake.take(false, Duration::ZERO).is_none());
}

#[test]
fn a_notification_between_collecting_work_and_waiting_is_observed_once() {
    let wake = PlaybackWake::default();
    wake.notify();
    wake.notify();
    assert!(
        wake.take(true, Duration::ZERO)
            .expect("notified")
            .is_empty()
    );
    assert!(wake.take(true, Duration::ZERO).is_none());
}

#[test]
fn a_queued_open_prevents_an_idle_exit_and_the_last_close_prevents_new_admission() {
    let wake = PlaybackWake::default();
    let file = FileId::new(1).expect("file");
    let waiting = wake
        .open(
            file,
            std::time::Instant::now() + Duration::from_secs(10),
            None,
        )
        .expect("open");
    let calls = wake.take(true, Duration::ZERO).expect("live");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].file, file);
    drop(calls);
    assert!(waiting.result.recv().is_err());
    assert!(wake.take(true, Duration::ZERO).is_none());
    assert!(matches!(
        wake.open(
            file,
            std::time::Instant::now() + Duration::from_secs(10),
            None
        ),
        Err(ProfileError::Storage(StoreFailure::Busy))
    ));
}

#[test]
fn a_full_open_queue_refuses_more_and_shutdown_releases_every_waiter() {
    let wake = PlaybackWake::default();
    let file = FileId::new(1).expect("file");
    let waiting = (0..wake::OPEN_LIMIT)
        .map(|_| {
            wake.open(
                file,
                std::time::Instant::now() + Duration::from_secs(10),
                None,
            )
            .expect("slot")
        })
        .collect::<Vec<_>>();
    assert!(matches!(
        wake.open(
            file,
            std::time::Instant::now() + Duration::from_secs(10),
            None
        ),
        Err(ProfileError::Storage(StoreFailure::Busy))
    ));
    wake.close();
    assert!(wake.take(false, Duration::ZERO).is_none());
    for pending in waiting {
        assert!(pending.result.recv().is_err());
    }
}
