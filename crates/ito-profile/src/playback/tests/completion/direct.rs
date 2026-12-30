//! Fresh reads of a retired selection cannot borrow an active writer slot.
//! Neither opening nor verifying a piece can advance its execution.

use super::*;
mod limits;

#[test]
fn eight_incomplete_downloads_leave_a_finished_file_playable_without_a_ninth_session() {
    let (_sessions, temp, host, app) = profile();
    let finished = complete(&app);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    let parked = app.task(finished).expect("parked");
    assert_eq!(parked.completion(), Some(AllVerified));
    assert!(parked.writers().is_empty());
    let mut live = Vec::new();
    for _ in 0..8 {
        let task = add(&app, 2).task;
        eventually(|| running(&app, task));
        let writer = app.task(task).expect("downloading");
        assert_eq!(writer.completion(), Some(Incomplete));
        live.push((
            task,
            writer.execution(),
            Arc::downgrade(&driver(&app, task)),
        ));
    }
    let reader = app
        .open_reader(
            finished,
            FileId::new(1).expect("file"),
            Duration::from_secs(2),
        )
        .expect("play without a ninth session");
    let mut bytes = [0xcc; 33];
    for offset in [0, PIECE as i64 - 33, 9] {
        assert_eq!(
            reader.read_at(offset, &mut bytes, TIMEOUT),
            Ok(ReadStatus::Ready)
        );
        assert_eq!(bytes, [b'A'; 33]);
        bytes.fill(0xcc);
    }
    assert_eq!(app.task(finished), Ok(parked));
    for (task, execution, previous) in live {
        assert_eq!(
            app.task(task).expect("still running").execution(),
            execution
        );
        assert!(running(&app, task));
        assert!(Arc::ptr_eq(
            &previous.upgrade().expect("same driver"),
            &driver(&app, task)
        ));
    }
    reader.cancel();
    reader.cancel();
    assert_eq!(
        reader.read_at(0, &mut bytes, TIMEOUT),
        Err(ProfileError::Cancelled)
    );
    assert_eq!(bytes, [0xcc; 33]);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn a_paused_completion_can_be_read_offline_without_replacing_the_writer() {
    let (_sessions, temp, host, app) = profile();
    let task = complete(&app);
    let writer = app.task(task).expect("running");
    app.pause(
        app.request().expect("pause"),
        task,
        writer.control_version(),
    )
    .expect("paused");
    eventually(|| app.task_view(task).expect("view").status.activity == crate::Activity::Idle);
    let file = FileId::new(1).expect("file");
    let read = |app: &ProfileClient| {
        let reader = app
            .open_reader(task, file, TIMEOUT)
            .expect("read while paused");
        let mut byte = [9];
        assert_eq!(reader.read_at(0, &mut byte, TIMEOUT), Ok(ReadStatus::Ready));
        assert_eq!(byte, [b'A']);
        let retired = app.task(task).expect("paused");
        assert!(retired.writers().is_empty());
        assert_eq!(retired.desired(), Desired::Paused);
        assert_eq!(retired.completion(), Some(AllVerified));
        retired
    };
    let paused = read(&app);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    assert_eq!(read(&app), paused);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn a_damaged_paused_file_withdraws_completion_once_without_starting_repair() {
    let (_sessions, temp, host, app) = profile();
    let task = complete(&app);
    let current = app.task(task).expect("writer");
    app.pause(
        app.request().expect("pause"),
        task,
        current.control_version(),
    )
    .expect("paused");
    let file = FileId::new(1).expect("file");
    let readers = [(); 2].map(|()| app.open_reader(task, file, TIMEOUT).expect("reader"));
    let before = app.task(task).expect("completed and paused");
    let path = payload(&app, task, &temp);
    let mut data = vec![b'A'; PIECE];
    data[PIECE - 1] ^= 1;
    fs::write(path, data).expect("last byte changed");
    for reader in &readers {
        let mut first = [9];
        assert_eq!(
            reader.read_at(0, &mut first, TIMEOUT),
            Err(ProfileError::Storage(StoreFailure::PieceRecheckRequired {
                piece_index: 0
            }))
        );
        assert_eq!(first, [9]);
    }
    let damaged = app.task(task).expect("damage committed");
    assert_eq!(damaged.execution(), before.execution());
    assert_eq!(damaged.control_version(), before.control_version());
    assert_eq!(damaged.revision().get(), before.revision().get() + 1);
    assert_eq!(damaged.completion(), None);
    assert!(damaged.writers().is_empty());
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    assert_eq!(app.task(task), Ok(damaged));
    assert_eq!(
        app.open_reader(task, file, TIMEOUT).err(),
        Some(ProfileError::Storage(StoreFailure::StalePlan))
    );
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn a_reader_on_a_completed_writer_follows_the_handoff_without_a_second_open() {
    let (_sessions, _temp, host, app) = profile();
    let task = complete(&app);
    let file = FileId::new(1).expect("file");
    let reader = app.open_reader(task, file, TIMEOUT).expect("live reader");
    let mut byte = [9];
    assert_eq!(reader.read_at(0, &mut byte, TIMEOUT), Ok(ReadStatus::Ready));
    assert_eq!(byte, *b"A");
    let previous = app.task(task).expect("writer");
    for _ in 0..crate::SESSIONS.get() {
        let active = add(&app, 2).task;
        eventually(|| running(&app, active));
    }
    let parked = app.task(task).expect("handed off");
    assert_ne!(parked.execution(), previous.execution());
    assert!(parked.writers().is_empty());
    byte.fill(9);
    assert_eq!(reader.read_at(1, &mut byte, TIMEOUT), Ok(ReadStatus::Ready));
    assert_eq!(byte, *b"A");
    assert_eq!(app.task(task), Ok(parked));
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
