//! A backup must drain for shutdown without taking the read path needed
//! to observe a task, acknowledge a batch or authorize playback.

use super::*;
use crate::{Filter, ListUpdate, fixture::backup};
use ito_ports::watch::WatchStore;
use ito_runtime::Watch;
use std::num::NonZeroU16;

#[test]
fn a_staged_backup_allows_observation_and_playback_but_holds_shutdown_until_publication() {
    let (_sessions, temp, host, app) = profile();
    let database = temp.path().join("db");
    let copy = database.join("copy.db");
    let scope = app.scope();
    let watch = Watch::new(&*app.shared.store);
    let mut view = watch
        .snapshot(scope, Filter::All)
        .expect("baseline")
        .into_view(scope)
        .expect("view");
    let mut replay = watch
        .subscribe(scope, view.cursor(), NonZeroU16::MAX)
        .expect("replay");
    let stream = app.subscribe(Filter::All).expect("stream");
    assert!(
        matches!(stream.next(Duration::ZERO), Ok(Some(ListUpdate::Full(rows))) if rows.is_empty())
    );
    let task = missing(&app);
    let file = FileId::new(1).expect("file");
    let reader = app
        .open_reader(task, file, Duration::from_secs(10))
        .expect("reader");
    let sibling = app
        .open_reader(task, file, Duration::from_secs(10))
        .expect("sibling");
    backup::during(&host, &copy, || {
        let current = app.task_view(task).expect("task during backup");
        assert_eq!(current.record.completion(), Some(Incomplete));
        let changes = replay
            .next_batch(scope, Duration::ZERO)
            .expect("poll")
            .expect("creation");
        let Some(ListUpdate::Changed(rows)) =
            stream.next(Duration::ZERO).expect("poll during backup")
        else {
            panic!("missing creation");
        };
        assert!(rows.iter().map(|row| &row.record).eq(changes.changes()));
        view.apply(changes).expect("apply");
        replay
            .acknowledge(scope, view.cursor())
            .expect("acknowledge");
        assert_eq!(replay.last_applied(), view.cursor());
        assert_eq!(view.rows()[0].task, task);
        assert_eq!(view.rows(), &[current.record]);

        let (done, wait) = sync_channel(1);
        thread::scope(|threads| {
            threads.spawn(|| {
                let mut byte = [7];
                let result = reader.read_at(0, &mut byte, TIMEOUT);
                done.send((result, byte)).expect("interrupted");
            });
            eventually(|| app.shared.scheduler.playback_bytes() == Ok(1));
            reader.cancel();
            assert_eq!(
                wait.recv_timeout(PROMPT)
                    .expect("cancelled before publication"),
                (Err(ProfileError::Cancelled), [7])
            );
        });
        eventually(|| app.shared.scheduler.playback_bytes() == Ok(0));
        driver(&app, task)
            .submit_piece(&app.task(task).expect("writer"), 0, vec![b'A'; PIECE])
            .expect("supply the missing piece");
        let mut output = [0];
        assert_eq!(
            sibling.read_at(0, &mut output, TIMEOUT),
            Ok(ReadStatus::Ready)
        );
        assert_eq!(output, *b"A");
        assert_eq!(app.shared.scheduler.playback_bytes(), Ok(0));
        eventually(|| {
            app.task_view(task).expect("completed").record.completion() == Some(AllVerified)
        });
        let Some(ListUpdate::Changed(rows)) =
            stream.next(Duration::ZERO).expect("advance during backup")
        else {
            panic!("missing seal");
        };
        let sealed = rows.last().expect("completion");
        assert_eq!(sealed.record.task, task);
        assert_eq!(sealed.record.completion(), Some(AllVerified));
        assert!(
            rows.iter()
                .all(|row| row.record.sequence > view.rows()[0].sequence)
        );
        assert_eq!(
            host.shutdown(Duration::from_millis(25)),
            Ok(ShutdownState::TimedOut)
        );
        assert_eq!(
            app.resume(crate::TaskId::new(1).expect("task"), None),
            Err(ProfileError::Closed)
        );
    });
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));

    // Restore and inspect the snapshot made before the piece arrived.
    let restored = ito_sqlite::SqliteStore::restore(
        &database.join("saved.db"),
        &copy,
        Some(host.profile_id()),
        ito_runtime::SystemClock,
    )
    .expect("complete backup");
    let grant = restored
        .authorize(PrincipalId::new(1).expect("principal"))
        .expect("grant");
    let (_, saved) = restored
        .current(grant, task)
        .expect("snapshot")
        .expect("task");
    assert_eq!(saved.completion(), Some(Incomplete));
    restored.close().expect("release restored copy");
    let (next, client) = reopen(&temp);
    assert_eq!(next.profile_id(), host.profile_id());
    assert_eq!(
        client
            .task_view(task)
            .expect("current task")
            .record
            .completion(),
        Some(AllVerified)
    );
    assert_eq!(next.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
