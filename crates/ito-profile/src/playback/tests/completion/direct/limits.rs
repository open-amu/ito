//! A direct reader must not leave a worker, cache or pin behind. Cached
//! verified bytes cannot extend custody across a root outage or removal.

use super::*;
use std::time::Instant;

fn charged(app: &ProfileClient) -> usize {
    app.shared.scheduler.playback_bytes().expect("ledger")
}

fn wake(app: &ProfileClient, task: TaskId) -> Arc<PlaybackWake> {
    let registrations = app.shared.playback.0.lock().expect("workers");
    let WorkerSlot::Active(worker) = &registrations[&task.get()].worker else {
        panic!("missing worker");
    };
    assert!(worker.group.direct);
    Arc::clone(&worker.wake)
}

#[test]
fn direct_workers_are_bounded_and_siblings_share_the_same_charged_piece() {
    let (_sessions, temp, host, app) = profile();
    let tasks = (0..9).map(|_| complete(&app)).collect::<Vec<_>>();
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    let file = FileId::new(1).expect("selected");
    let readers = tasks[..8]
        .iter()
        .map(|&task| app.open_reader(task, file, TIMEOUT).expect("admitted"))
        .collect::<Vec<_>>();
    let full = charged(&app);
    let root = app.shared.root().expect("root");
    let input = app
        .shared
        .files(&root)
        .load_metainfo(app.scope, tasks[0])
        .expect("metainfo")
        .expect("one file");
    let retained = PIECE + 128 + input.bytes().len();
    assert_eq!(full, 8 * retained);
    assert!(full > 8 * PIECE && full < ito_runtime::scheduler::PLAYBACK_BYTES);
    assert_eq!(
        app.open_reader(tasks[8], file, Duration::from_millis(100))
            .err(),
        Some(ProfileError::Storage(StoreFailure::Busy))
    );
    assert_eq!(charged(&app), full);
    assert!(!app.shared.playback.has_sessions());
    let first = wake(&app, tasks[0]);
    let sibling = app
        .open_reader(tasks[0], file, TIMEOUT)
        .expect("same cache");
    assert!(Arc::ptr_eq(&first, &wake(&app, tasks[0])));
    for reader in [&readers[0], &sibling] {
        let mut byte = [9];
        assert_eq!(reader.read_at(0, &mut byte, TIMEOUT), Ok(ReadStatus::Ready));
        assert_eq!(byte, [b'A']);
        assert_eq!(charged(&app), full);
    }
    first.advance_to(Instant::now() + Duration::from_secs(30));
    eventually(|| charged(&app) == full / 8 * 7);
    let next = app
        .open_reader(tasks[8], file, TIMEOUT)
        .expect("slot released on expiry");
    assert_eq!(charged(&app), full);
    next.cancel();
    let mut byte = [9];
    assert_eq!(
        readers[0].read_at(1, &mut byte, TIMEOUT),
        Ok(ReadStatus::Ready)
    );
    assert_eq!(byte, [b'A']);
    assert!(!Arc::ptr_eq(&first, &wake(&app, tasks[0])));
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    assert_eq!(charged(&app), 0);
    assert!(app.shared.playback.0.lock().expect("joined").is_empty());
}

#[cfg(unix)]
#[test]
fn moving_the_root_or_one_member_cannot_deliver_cached_data_or_invalidate_completion() {
    let (_sessions, temp, host, app) = profile();
    let task = complete(&app);
    let path = payload(&app, task, &temp);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    let file = FileId::new(1).expect("selected");
    let before = app.task(task).expect("retired");
    let mut byte = [9];
    let reader = app.open_reader(task, file, TIMEOUT).expect("direct");
    assert_eq!(reader.read_at(0, &mut byte, TIMEOUT), Ok(ReadStatus::Ready));
    let original = temp.path().join("output");
    let away = temp.path().join("away");
    fs::rename(&original, &away).expect("offline");
    byte.fill(9);
    assert_eq!(
        reader.read_at(0, &mut byte, Duration::from_millis(100)),
        Err(ProfileError::Storage(StoreFailure::Unavailable))
    );
    assert_eq!(byte, [9]);
    assert_eq!(app.task(task), Ok(before.clone()));
    assert_eq!(
        app.task_view(task).map(crate::status::obstacle),
        Ok(Some(crate::status::Files))
    );
    fs::rename(&away, &original).expect("online");
    assert_eq!(reader.read_at(0, &mut byte, TIMEOUT), Ok(ReadStatus::Ready));
    assert_eq!(byte, [b'A']);
    assert_eq!(app.task_view(task).map(crate::status::obstacle), Ok(None));
    fs::rename(&path, &away).expect("move one member");
    byte.fill(9);
    assert_eq!(
        reader.read_at(0, &mut byte, TIMEOUT),
        Err(ProfileError::Storage(StoreFailure::Unauthorized))
    );
    assert_eq!(byte, [9]);
    assert_eq!(
        app.task_view(task).map(crate::status::obstacle),
        Ok(Some(crate::status::Files))
    );
    assert_eq!(app.task(task), Ok(before.clone()));
    assert!(!path.exists());
    fs::rename(&away, &path).expect("return original");
    let new = app.open_reader(task, file, TIMEOUT).expect("retry");
    assert_eq!(new.read_at(0, &mut byte, TIMEOUT), Ok(ReadStatus::Ready));
    assert_eq!(byte, [b'A']);
    assert_eq!(app.task(task), Ok(before));
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn cancellation_expiry_and_removal_between_direct_verification_and_copy() {
    let (_sessions, temp, host, app) = profile();
    let task = complete(&app);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    let file = FileId::new(1).expect("file");
    let reader = Arc::new(app.open_reader(task, file, TIMEOUT).expect("reader"));
    let sibling = app.open_reader(task, file, TIMEOUT).expect("sibling");
    let cache = charged(&app);
    let group = wake(&app, task);
    let cancel = Arc::clone(&reader);
    *group.before_delivery.lock().expect("delivery gate") = Some(Box::new(move || {
        cancel.cancel();
        cancel.cancel();
    }));
    let mut byte = [9];
    assert_eq!(
        reader.read_at(0, &mut byte, TIMEOUT),
        Err(ProfileError::Cancelled)
    );
    assert_eq!(byte, [9]);
    assert_eq!(charged(&app), cache);

    *group.before_copy.lock().expect("gate") = Some(Instant::now() + Duration::from_secs(30));
    assert_eq!(
        sibling.read_at(1, &mut byte, TIMEOUT),
        Ok(ReadStatus::Ready)
    );
    assert_eq!(byte, [b'A']);
    assert!(!Arc::ptr_eq(&group, &wake(&app, task)));
    assert_eq!(charged(&app), cache);

    let client = app.clone();
    let version = app.task(task).expect("task").control_version();
    *wake(&app, task)
        .before_delivery
        .lock()
        .expect("delivery gate") = Some(Box::new(move || {
        client
            .remove(client.request().expect("request"), task, version)
            .expect("remove");
    }));
    byte.fill(9);
    assert_eq!(
        sibling.read_at(1, &mut byte, TIMEOUT),
        Err(ProfileError::ReaderClosed)
    );
    assert_eq!(byte, [9]);
    eventually(|| app.task(task).expect("removed").is_released());
    assert_eq!(charged(&app), 0);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
