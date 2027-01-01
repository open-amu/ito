//! A failed read must retire the damaged picker even with a reader still
//! attached. Repeated damage under the same intent must stop retrying.

mod unreadable;

use super::*;
use crate::{Activity, Task, TaskAction};

fn damage(app: &ProfileClient, original: &Task, path: &std::path::Path) -> PlaybackReader {
    let id = original.execution().task;
    let writer = original.writers().bindings().next().expect("binding");
    let file = FileId::new(1).expect("single file");
    let reader = app
        .open_reader(id, file, Duration::from_secs(10))
        .expect("reader");
    // Opening needs the edit reservation. Reading uses the independent
    // playback worker. Hold only the final retirement comparison here.
    let edit = app.shared.exclusive(id).expect("hold retirement");
    fs::write(path, [b'B'; PIECE]).expect("same length and identity");
    assert!(
        !driver(app, id)
            .pump(writer)
            .expect("no read yet")
            .needs_recheck
    );
    let mut byte = [0x55];
    assert_eq!(
        reader.read_at(0, &mut byte, TIMEOUT),
        Err(ProfileError::Storage(StoreFailure::PieceRecheckRequired {
            piece_index: 0
        }))
    );
    assert_eq!(byte, [0x55]);
    assert!(driver(app, id).pump(writer).expect("damage").needs_recheck);
    assert_eq!(driver(app, id).have(writer, 0), Ok(false));
    drop(edit);
    reader
}

fn rechecked(app: &ProfileClient, previous: &Task) -> Task {
    let id = previous.execution().task;
    eventually(|| {
        app.shared.task(id).expect("handoff").execution() != previous.execution()
            && running(app, id)
    });
    let current = app.shared.task(id).expect("replacement");
    assert_eq!(
        current.execution().generation.get(),
        previous.execution().generation.get() + 1
    );
    assert_eq!(current.control_version(), previous.control_version());
    assert_eq!(current.desired(), Desired::Run);
    assert_eq!(current.completion(), Some(Incomplete));
    let writer = current.writers().bindings().next().expect("writer");
    assert!(
        !driver(app, id)
            .pump(writer)
            .expect("fresh picker")
            .needs_recheck
    );
    assert_eq!(driver(app, id).have(writer, 0), Ok(false));
    current
}

fn repair(app: &ProfileClient, current: &Task) {
    let id = current.execution().task;
    driver(app, id)
        .submit_piece(current, 0, vec![b'A'; PIECE])
        .expect("valid replacement");
    eventually(|| app.shared.task(id).expect("sealed").completion() == Some(AllVerified));
}

#[test]
fn yielding_after_the_last_reader_closes_counts_damage_before_the_next_observation() {
    use crate::coordinator::{Parked, Report};
    use ito_ports::watch::WatchStore;
    use std::time::Instant;

    let (_sessions, temp, host, app) = profile();
    let id = complete(&app);
    let original = app.task(id).expect("complete");
    let path = payload(&app, id, &temp);
    for _ in 1..crate::SESSIONS.get() {
        let active = add(&app, 2).task;
        eventually(|| running(&app, active));
    }
    let (hold, waiting) = sync_channel(0);
    *app.shared.before_yield.lock().expect("gate") = Some(hold);
    app.shared.store.wake();
    waiting.recv_timeout(TIMEOUT).expect("eligible writer");
    // Stage two earlier failures while the worker is between samples.
    let now = Instant::now();
    app.shared
        .parking
        .damaged(&original, now - Duration::from_secs(5));
    app.shared
        .parking
        .damaged(&original, now - Duration::from_secs(3));
    damage(&app, &original, &path).cancel();
    eventually(|| app.shared.playback.idle(id));
    let ninth = add(&app, 2).task;
    eventually(|| {
        app.task(id).expect("handoff").execution() != original.execution()
            && (running(&app, ninth) || running(&app, id))
    });
    let parked = app.task(id).expect("retired");
    assert_ne!(parked.execution(), original.execution());
    assert_eq!(parked.completion(), Some(Incomplete));
    assert_eq!(
        app.shared.parking.get(&parked),
        Report::Waiting(Parked::Damaged)
    );
    assert!(running(&app, ninth));
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn a_failed_read_rechecks_without_a_user_command_and_can_finish_again() {
    let (_sessions, temp, host, app) = profile();
    let id = complete(&app);
    let original = app.shared.task(id).expect("complete");
    let path = payload(&app, id, &temp);
    let old_reader = damage(&app, &original, &path);
    let replacement = rechecked(&app, &original);
    assert_eq!(
        old_reader.read_at(0, &mut [0], Duration::ZERO),
        Err(ProfileError::ReaderClosed)
    );
    repair(&app, &replacement);
    let file = FileId::new(1).expect("one file");
    let reader = app
        .open_reader(id, file, Duration::from_secs(10))
        .expect("new reader");
    let mut bytes = vec![0; PIECE];
    assert_eq!(
        reader.read_at(0, &mut bytes, TIMEOUT),
        Ok(ReadStatus::Ready)
    );
    assert_eq!(bytes, vec![b'A'; PIECE]);
    reader.cancel();
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn a_third_failed_read_pauses_automatic_retries_until_a_new_intent() {
    let (_sessions, temp, host, app) = profile();
    let id = complete(&app);
    let path = payload(&app, id, &temp);
    let mut current = app.shared.task(id).expect("complete");
    for _ in 0..2 {
        let _old = damage(&app, &current, &path);
        let next = rechecked(&app, &current);
        repair(&app, &next);
        current = app.shared.task(id).expect("repaired");
    }
    let _old = damage(&app, &current, &path);
    let blocked = || {
        matches!(
            app.task_view(id).expect("status").status.activity,
            Activity::Blocked(crate::status::Damaged)
        )
    };
    eventually(blocked);
    assert_eq!(crate::status::Damaged.action(), TaskAction::VerifyFiles);
    let parked = app.shared.task(id).expect("retired");
    assert_eq!(parked.creation(), Creation::Ready);
    assert_eq!(parked.control_version(), current.control_version());
    assert_eq!(
        parked.execution().generation.get(),
        current.execution().generation.get() + 1
    );
    assert_eq!(parked.completion(), Some(Incomplete));
    assert!(
        !app.shared
            .playback
            .0
            .lock()
            .expect("registrations")
            .contains_key(&id.get())
    );

    // A later release proves that the next scan did not give this task
    // another registration. No timer or reader should be needed to stop.
    let other = crate::fixture::unselected(&app, TORRENT);
    app.remove(other.task, Some(other.control_version))
        .expect("remove");
    eventually(|| {
        app.shared
            .task(other.task)
            .expect("later task")
            .is_released()
    });
    assert_eq!(app.shared.task(id), Ok(parked.clone()));
    assert!(blocked());
    let file = FileId::new(1).expect("single file");
    assert_eq!(
        app.open_reader(id, file, Duration::from_secs(10)).err(),
        Some(ProfileError::Storage(StoreFailure::StalePlan))
    );
    assert!(
        !app.shared
            .demand
            .reader_pending(&parked, app.shared.demand.now())
    );
    assert_eq!(app.shared.task(id), Ok(parked.clone()));
    assert!(blocked());
    assert_eq!(
        app.resume(id, Some(parked.control_version())),
        Ok(parked.control_version())
    );
    assert_eq!(app.resume(id, None), Ok(parked.control_version()));
    eventually(|| running(&app, id));
    let fresh = app.shared.task(id).expect("new intent");
    assert_eq!(fresh.execution(), parked.execution());
    repair(&app, &fresh);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn an_expired_export_does_not_follow_a_repaired_writer_under_the_same_intent() {
    let (_sessions, temp, host, app) = profile();
    let id = complete(&app);
    let original = app.task(id).expect("sealed");
    let file = FileId::new(1).expect("selected");
    let (reader, grant) = app.export_reader(id, file).expect("export");
    let mut bytes = [9];
    assert_eq!(reader.read_export(grant, 0, &mut bytes), Ok(1));
    assert_eq!(bytes, [b'A']);
    super::export::expire(&app, id);
    let old = damage(&app, &original, &payload(&app, id, &temp));
    let replacement = rechecked(&app, &original);
    repair(&app, &replacement);
    let (fresh, current) = app.export_reader(id, file).expect("repaired");
    assert_ne!(grant.source, current.source);
    assert_eq!(grant.control_version, current.control_version);
    bytes.fill(9);
    for foreign in [grant, current] {
        assert_eq!(
            reader.read_export(foreign, 1, &mut bytes),
            Err(ProfileError::ReaderClosed)
        );
        assert_eq!(bytes, [9]);
    }
    assert_eq!(fresh.read_export(current, 1, &mut bytes), Ok(1));
    assert_eq!(bytes, [b'A']);
    let demand = &app.shared.demand;
    assert!(!demand.reader_pending(&replacement, demand.now()));
    old.cancel();
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
