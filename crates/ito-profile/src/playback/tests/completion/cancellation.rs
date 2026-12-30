//! A charged window on a missing piece witnesses an actual wait. Cancelling
//! its reader must leave the other reader's interest in that piece intact.

mod backup;

use super::*;

const PROMPT: Duration = Duration::from_secs(2);

fn missing(app: &ProfileClient) -> TaskId {
    let (info, sources) = crate::Metainfo::extract(SINGLE).expect("one v2 piece");
    let request = || app.request().expect("key");
    let row = app.create(request(), &info, &sources).expect("create");
    let file = FileId::new(1).expect("payload");
    app.select(request(), row.task, row.control_version, &[file])
        .expect("select");
    eventually(|| running(app, row.task));
    row.task
}

#[test]
fn a_busy_reader_can_be_cancelled_while_its_sibling_receives_the_same_piece() {
    let (_sessions, _temp, host, app) = profile();
    let task = missing(&app);
    let file = FileId::new(1).expect("payload");
    let reader = app
        .open_reader(task, file, Duration::from_secs(10))
        .expect("reader");
    let sibling = app
        .open_reader(task, file, Duration::from_secs(10))
        .expect("sibling");
    let charged = || app.shared.scheduler.playback_bytes().expect("charges");
    let (done, wait) = sync_channel(1);
    thread::scope(|scope| {
        scope.spawn(|| {
            let mut byte = [7];
            let result = reader.read_at(0, &mut byte, TIMEOUT);
            done.send((result, byte)).expect("read returned");
        });
        let other = scope.spawn(|| {
            let mut byte = [0];
            (sibling.read_at(0, &mut byte, TIMEOUT), byte)
        });
        eventually(|| charged() == 2);
        let mut output = [5];
        assert_eq!(
            reader.read_at(0, &mut output, Duration::ZERO),
            Err(ProfileError::Storage(StoreFailure::Busy))
        );
        assert_eq!(charged(), 2);
        assert!(wait.try_recv().is_err());
        let started = std::time::Instant::now();
        reader.cancel();
        reader.cancel();
        assert_eq!(
            wait.recv_timeout(PROMPT).expect("cancel wakes the caller"),
            (Err(ProfileError::Cancelled), [7])
        );
        assert!(started.elapsed() < PROMPT);
        assert_eq!(
            reader.read_at(0, &mut output, Duration::ZERO),
            Err(ProfileError::Cancelled)
        );
        assert_eq!(output, [5]);
        eventually(|| charged() == 1);
        driver(&app, task)
            .submit_piece(&app.task(task).expect("writer"), 0, vec![b'A'; PIECE])
            .expect("supply shared piece");
        assert_eq!(
            other.join().expect("sibling"),
            (Ok(ReadStatus::Ready), *b"A")
        );
    });
    assert_eq!(charged(), 0);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    assert_eq!(
        sibling.read_at(0, &mut [0], Duration::ZERO),
        Err(ProfileError::Closed)
    );
}

#[test]
fn shutdown_interrupts_a_pending_read_with_closed_and_releases_the_window() {
    let (_sessions, _temp, host, app) = profile();
    let task = missing(&app);
    let reader = app
        .open_reader(task, FileId::new(1).expect("file"), Duration::from_secs(10))
        .expect("reader");
    let (done, wait) = sync_channel(1);
    thread::scope(|scope| {
        scope.spawn(|| {
            let mut byte = [7];
            let result = reader.read_at(0, &mut byte, TIMEOUT);
            done.send((result, byte)).expect("read returned");
        });
        eventually(|| app.shared.scheduler.playback_bytes() == Ok(1));
        let close = scope.spawn(|| host.shutdown(TIMEOUT));
        assert_eq!(
            wait.recv_timeout(PROMPT)
                .expect("shutdown wakes the caller"),
            (Err(ProfileError::Closed), [7])
        );
        assert_eq!(close.join().expect("shutdown"), Ok(ShutdownState::Clean));
    });
    assert_eq!(app.shared.scheduler.playback_bytes(), Ok(0));
}
