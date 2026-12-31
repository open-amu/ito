//! A process kill discards private delivery buffers and physical locks.
//! Only committed loss of completion may survive before a repair starts.

use super::*;
use ito_domain::Completion;
use ito_libtorrent::{Libtorrent, sources::PieceHashes};
use ito_ports::playback::PlaybackStore;
use ito_profile::ReadStatus;
use ito_runtime::{
    WorkerError,
    playback::{OwnedRangeStatus, PlaybackInput},
};
use std::time::Instant;

const TEST: &str = "profile::faults::steps::direct::a_kill_discards_a_queued_read_but_preserves_a_committed_failure";

pub(super) fn read(
    host: &Host,
    root: &Root,
    path: &Path,
    creator: Client,
    selected: Receipt,
    damaged: bool,
) -> ! {
    let task = selected.task;
    let scope = creator.scope;
    let ready = host.snapshot(scope, task);
    let choice = ready.direct_playback().expect("sealed choice");
    let grant = host
        .store
        .playback_grant(scope, task, choice, file(2))
        .expect("direct");
    let (_, _, files) = host.store.direct_files(scope, grant).expect("claim");
    let input = PlaybackInput::<Libtorrent<ito_fs::WriteHandle>>::direct::<PieceHashes>();
    let mut playback = host
        .files(root)
        .playback(scope, task, choice, input)
        .expect("owner");
    let reader = playback.open(file(2)).expect("pinned");
    let deadline = Instant::now() + Duration::from_secs(10);
    let ticket = playback.seek(reader, 0, 3, deadline).expect("first piece");
    let OwnedRangeStatus::Ready(reply) = playback.poll_owned(ticket).expect("verified") else {
        panic!("direct read did not fill a single piece");
    };
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].file_id, file(2));
    let saved = files[0].saved.as_ref().expect("stored path");
    assert_eq!(saved.path, "test/b");
    let member = path.join(&saved.path);
    let mut payload = std::fs::read(&member).expect("read payload");
    assert_eq!(payload, [b'a'; 16384]);
    payload[16383] ^= 1;
    std::fs::write(member, payload).expect("change final byte");
    if !damaged {
        assert!(host.scheduler.playback_bytes().expect("charged") > 3);
        owner::hold(selected, ready);
    }
    let sibling = playback.open(file(2)).expect("same group");
    let next = playback.seek(sibling, 16381, 1, deadline).expect("tail");
    assert_eq!(
        playback.poll_owned(next).err(),
        Some(WorkerError::Storage(StoreFailure::PieceRecheckRequired {
            piece_index: 1
        }))
    );
    let mut bytes = [9; 3];
    assert_eq!(
        reply.copy_to(&*host.store, &mut bytes),
        Err(WorkerError::Storage(StoreFailure::StalePlan))
    );
    assert_eq!(bytes, [9; 3]);
    assert_eq!(host.scheduler.playback_bytes(), Ok(0));
    let current = host.snapshot(scope, task);
    assert_eq!(current.completion(), None);
    assert_eq!(current.execution(), ready.execution());
    owner::hold(selected, current)
}

#[test]
fn a_kill_discards_a_queued_read_but_preserves_a_committed_failure() {
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("root");
        let damaged = env::var(CASE).expect("cut") == "1";
        commit(
            Path::new(&database),
            Path::new(&root),
            Step::Direct(damaged),
        );
    }
    for damaged in [false, true] {
        let db = Database::temporary();
        let root = ManagedDir::new().expect("private root");
        let barrier = owner::kill(&db.path(), root.path(), TEST, usize::from(damaged));
        let task = barrier.task;
        assert_eq!(barrier.writer, 0);
        assert_eq!(db.totals().executions, 2);
        let invalidations = || {
            db.reader()
                .query_row(
                    "SELECT count(*) FROM completion_invalidations WHERE piece_index=1",
                    [],
                    |row| row.get::<_, u64>(0),
                )
                .expect("direct loss")
        };
        assert_eq!(invalidations(), u64::from(damaged));
        let profile = reopen(&db.path(), root.path());
        let app = client(&profile);
        verify_receipt(&db, &app, &barrier);
        let timeout = Duration::from_secs(10);
        let reader = app.open_reader(task, file(2), timeout).expect("new reader");
        let mut output = [9; 3];
        assert_eq!(
            reader.read_at(0, &mut output, timeout),
            Ok(ReadStatus::Ready)
        );
        assert_eq!(&output, b"aaa");
        output.fill(9);
        assert_eq!(
            reader.read_at(16381, &mut output, Duration::from_millis(100)),
            Ok(ReadStatus::TimedOut)
        );
        assert_eq!(output, [9; 3]);
        eventually(|| {
            app.task_view(task).expect("recheck").record.completion()
                == Some(Completion::Incomplete)
        });
        assert_eq!(invalidations(), 1);
        assert_eq!(db.totals().executions, 2);
        assert_eq!(
            profile.shutdown(Duration::from_secs(20)),
            Ok(ShutdownState::Clean)
        );
    }
}
