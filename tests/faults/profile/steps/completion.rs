//! The last seal can precede or follow a write. Only the successor's
//! hashes can confirm which boundary pieces survived the kill.

use super::*;
use ito_domain::{Binding, Completion, FileManifest, Selection};
use ito_fs::WriteHandle;
use ito_libtorrent::Libtorrent;
use ito_ports::checkpoint::CheckpointDriver;
use ito_profile::ReadStatus;
use std::{fs, path::PathBuf};

const TEST: &str = "profile::faults::steps::completion::a_kill_preserves_only_sealed_completion_and_a_changed_file_fails_recheck";

fn write_piece(
    driver: &Libtorrent<WriteHandle>,
    binding: Binding,
    task: &Task,
    index: u32,
    data: Vec<u8>,
) {
    driver.submit_piece(task, index, data).expect("piece");
    crate::wait(|| {
        let state = driver.pump(binding).expect("hash and write");
        assert_eq!(state.network_bytes, 0);
        (state.checked && state.idle).then_some(())
    });
    assert_eq!(driver.have(binding, index), Ok(true));
}

pub(super) fn write_pieces(driver: &Libtorrent<WriteHandle>, binding: Binding, task: &Task) {
    for (index, data) in [(0, pieces::first()), (1, b"aaatail".to_vec())] {
        write_piece(driver, binding, task, index, data);
    }
}

pub(super) fn transfer(
    host: &Host,
    driver: &Libtorrent<WriteHandle>,
    binding: Binding,
    manifest: &FileManifest,
    task: &Task,
    both: bool,
) {
    if both {
        write_pieces(driver, binding, task);
    } else {
        write_piece(driver, binding, task, 0, pieces::first());
        assert_eq!(driver.have(binding, 1), Ok(false));
    }
    let choice = Selection::new(manifest, manifest.manifest_id(), &[file(2)]).expect("choice");
    let flushed = crate::wait(
        || match driver.capture_running(host.history, binding, &choice) {
            Err(StoreFailure::Busy) => None,
            result => Some(result.expect("physical flush")),
        },
    );
    assert_eq!(flushed.verified, [true, both]);
    assert!(!flushed.needs_recheck);
}

// Inspect the original transaction before starting a coordinator. Rechecking
// the same bytes could otherwise hide a missing completion on the first seal.
fn original(db: &Database, barrier: &Barrier, sealed: bool) {
    let totals = db.totals();
    assert_eq!((totals.tasks, totals.executions, totals.claims), (1, 1, 1));
    assert_eq!((totals.receipts, totals.operations), (2, 2));
    assert_eq!(totals.effects, 1);
    let reader = db.reader();
    reader
        .query_row(
            "SELECT t.revision,t.completion,t.completion_version,t.checkpoint_serial,e.completion,
                (SELECT count(*) FROM events WHERE kind='checkpoint'),
                (SELECT count(*) FROM checkpoints WHERE execution_id=?2),
                (SELECT verified FROM checkpoints WHERE execution_id=?2 AND serial=1),
                t.verified_bytes,t.wanted_bytes,e.verified_bytes,e.wanted_bytes
         FROM tasks t JOIN events e ON e.seq=t.updated_seq AND e.revision=t.revision
         WHERE t.task_id=?1",
            [barrier.task.get(), barrier.writer],
            |row| {
                let expected = sealed.then_some("all_verified");
                assert_eq!(row.get::<_, u64>(0)?, totals.events);
                assert_eq!(row.get::<_, Option<String>>(1)?.as_deref(), expected);
                assert_eq!(row.get::<_, Option<u64>>(2)?, sealed.then_some(1));
                assert_eq!(row.get::<_, Option<u64>>(3)?, sealed.then_some(1));
                assert_eq!(row.get::<_, Option<String>>(4)?.as_deref(), expected);
                assert_eq!(row.get::<_, u64>(5)?, u64::from(sealed));
                assert_eq!(row.get::<_, u64>(6)?, u64::from(sealed));
                assert_eq!(row.get::<_, Option<Vec<u8>>>(7)?, sealed.then(|| vec![3]));
                // Both pieces include bytes of unselected neighbors.
                for column in 8..=11 {
                    assert_eq!(row.get::<_, Option<u64>>(column)?, sealed.then_some(16_391));
                }
                Ok(())
            },
        )
        .expect("original task and event");
}

pub(super) fn members(db: &Database, root: &Path, barrier: &Barrier) -> (PathBuf, PathBuf) {
    let (container, path): (String, String) = db
        .reader()
        .query_row(
            "SELECT lower(hex(m.container_token)),s.path
             FROM file_manifests m JOIN payloads p USING(execution_id)
             JOIN executions x USING(execution_id)
             JOIN saved_files s ON s.task_id=x.task_id AND s.file_token=p.file_token
             WHERE m.execution_id=?1 AND x.task_id=?2 AND s.file_id=2 AND p.file_id=?3",
            rusqlite::params![
                barrier.writer,
                barrier.task.get(),
                file(2).get().to_be_bytes()
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("original payload");
    assert_eq!(path, "test/b");
    let edge = root.join(".ito").join(container).join("edge");
    assert!(edge.is_file());
    (root.join(path), edge)
}

fn verify_read(db: &Database, app: &ProfileClient, barrier: &Barrier, expected: Completion) {
    let task = barrier.task;
    let reader = app
        .open_reader(task, file(2), Duration::from_secs(10))
        .expect("reader after fresh verification");
    assert_ne!(active_execution(&db.path(), task), barrier.writer);
    let mut bytes = [0; 3];
    assert_eq!(
        reader.read_at(0, &mut bytes, Duration::from_secs(5)),
        Ok(ReadStatus::Ready)
    );
    assert_eq!(bytes, *b"aaa");
    bytes.fill(0);
    if expected == Completion::Incomplete {
        assert_eq!(
            reader.read_at(16381, &mut bytes, Duration::from_millis(100)),
            Ok(ReadStatus::TimedOut)
        );
        assert_eq!(bytes, [0; 3]);
        // The first bad read withdraws the inherited seal. The next good
        // range needs the replacement picker's own recheck, including
        // the normal repair delay. The original handle must follow it.
        assert_eq!(
            reader.read_at(0, &mut bytes, Duration::from_secs(5)),
            Ok(ReadStatus::Ready)
        );
        assert_eq!(bytes, *b"aaa");
        let reports: u64 = db
            .reader()
            .query_row(
                "SELECT count(*) FROM completion_invalidations WHERE piece_index=1",
                [],
                |row| row.get(0),
            )
            .expect("one damaged piece");
        assert_eq!(reports, 1);
        assert_eq!(
            app.task_view(task).expect("replacement").record.creation,
            CreationStage::Bound
        );
    } else {
        assert_eq!(
            reader.read_at(16381, &mut bytes, Duration::from_secs(5)),
            Ok(ReadStatus::Ready)
        );
        assert_eq!(bytes, *b"aaa");
    }
    assert_eq!(
        app.task_view(task).expect("new seal").record.completion(),
        Some(expected)
    );
    let view = subscription::single(app, task);
    let bytes = if expected == Completion::Incomplete {
        16_384
    } else {
        16_391
    };
    let exact = ito_domain::SelectionProgress::new(expected, bytes, 16_391).expect("sealed");
    assert_eq!(view.record.progress, Some(exact));
    assert_eq!(view.status.verified, Some(exact.into()));
    let current = app.task_view(task).expect("rechecked");
    assert_eq!(current.record.progress, Some(exact));
    assert_eq!(current.status.verified, Some(exact.into()));
    assert_eq!(current.title.as_deref(), Some("test"));
    let counts = app.files(task).expect("exact payloads");
    let middle = if expected == Completion::Incomplete {
        16_381
    } else {
        16_384
    };
    assert_eq!(
        counts
            .iter()
            .map(|entry| (entry.file_id, entry.selected, entry.verified_bytes))
            .collect::<Vec<_>>(),
        [
            (file(1), false, None),
            (file(2), true, Some(middle)),
            (file(3), false, None)
        ]
    );
    reader.cancel();
}

#[test]
fn a_kill_preserves_only_sealed_completion_and_a_changed_file_fails_recheck() {
    let cases = [
        (Step::BeforeSeal, false),
        (Step::AfterSeal, false),
        (Step::AfterSeal, true),
    ];
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("root");
        let number: usize = env::var(CASE).expect("cut").parse().expect("index");
        commit(Path::new(&database), Path::new(&root), cases[number].0);
    }
    for (number, (step, damage)) in cases.into_iter().enumerate() {
        let db = Database::temporary();
        let root = ManagedDir::new().expect("private root");
        let barrier = owner::kill(&db.path(), root.path(), TEST, number);
        original(&db, &barrier, step == Step::AfterSeal);
        let (file, _) = members(&db, root.path(), &barrier);
        let mut bytes = vec![b'a'; 16384];
        assert_eq!(fs::read(&file).expect("flushed payload"), bytes);
        let expected = if damage {
            bytes[16383] ^= 1;
            fs::write(&file, &bytes).expect("change last piece while closed");
            Completion::Incomplete
        } else {
            Completion::AllVerified
        };
        let profile = reopen(&db.path(), root.path());
        let app = client(&profile);
        verify_receipt(&db, &app, &barrier);
        if step == Step::BeforeSeal && !crash::temp_exit_proof() {
            eventually(|| {
                app.task_view(barrier.task).expect("status").status.activity
                    == Activity::Blocked(TaskBlocker::ExitProof)
            });
            assert_eq!(
                app.task_view(barrier.task)
                    .expect("blocked")
                    .record
                    .completion(),
                None
            );
            assert_eq!(
                profile.shutdown(Duration::from_secs(20)),
                Err(ProfileError::Storage(StoreFailure::UnmatchedBinding))
            );
            original(&db, &barrier, false);
            continue;
        }
        verify_read(&db, &app, &barrier, expected);
        assert_eq!(
            profile.shutdown(Duration::from_secs(20)),
            Ok(ShutdownState::Clean)
        );
        let again = reopen(&db.path(), root.path());
        let app = client(&again);
        verify_receipt(&db, &app, &barrier);
        assert_eq!(
            app.task_view(barrier.task)
                .expect("second reopen")
                .record
                .completion(),
            Some(expected)
        );
        assert_eq!(
            again.shutdown(Duration::from_secs(20)),
            Ok(ShutdownState::Clean)
        );
        assert_eq!(db.totals().claims, 1);
        assert_eq!(db.totals().operations, 2);
        assert_eq!(fs::read(file).expect("retained payload"), bytes);
    }
}

#[test]
fn a_kill_after_an_empty_seal_preserves_later_writes_in_both_boundary_pieces() {
    const LATE: &str = "profile::faults::steps::completion::a_kill_after_an_empty_seal_preserves_later_writes_in_both_boundary_pieces";
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("root");
        commit(
            Path::new(&database),
            Path::new(&root),
            Step::WritesAfterSeal,
        );
    }
    let db = Database::temporary();
    let root = ManagedDir::new().expect("private root");
    let barrier = owner::kill(&db.path(), root.path(), LATE, 0);
    let seal = |writer| {
        db.reader()
            .query_row(
                "SELECT c.verified,t.verified_bytes,t.wanted_bytes
                 FROM tasks t JOIN checkpoints c ON c.serial=t.checkpoint_serial
                 WHERE t.task_id=?1 AND c.execution_id=?2",
                [barrier.task.get(), writer],
                |row| {
                    Ok((
                        row.get::<_, Vec<u8>>(0)?,
                        row.get::<_, u64>(1)?,
                        row.get::<_, u64>(2)?,
                    ))
                },
            )
            .expect("current seal")
    };
    assert_eq!(seal(barrier.writer), (vec![0], 0, 16_391));
    let (file, _) = members(&db, root.path(), &barrier);
    let bytes = vec![b'a'; 16_384];
    assert_eq!(fs::read(&file).expect("post-seal payload"), bytes);

    let mut installed = None;
    for _ in 0..2 {
        let profile = reopen(&db.path(), root.path());
        let app = client(&profile);
        verify_receipt(&db, &app, &barrier);
        verify_read(&db, &app, &barrier, Completion::AllVerified);
        let writer = active_execution(&db.path(), barrier.task);
        let view = app.task_view(barrier.task).expect("current source");
        let checked = if let Some(previous) = installed {
            // Clean close seals and retires the replacement. Reopening
            // reads that exact seal without creating another writer.
            assert_ne!(writer, previous);
            assert_eq!(view.record.creation, CreationStage::Ready);
            assert_eq!(view.status.activity, Activity::Idle);
            db.reader()
                .query_row(
                    "SELECT c.verified,t.verified_bytes,t.wanted_bytes
                 FROM tasks t JOIN executions x USING(task_id)
                 JOIN retirements r USING(execution_id)
                 JOIN checkpoints c ON c.execution_id=r.meter_execution AND c.serial=r.meter_serial
                 WHERE t.task_id=?1 AND x.active=1 AND x.execution_id=?2 AND c.execution_id=?3
                   AND t.checkpoint_serial IS NULL
                   AND NOT EXISTS (SELECT 1 FROM attempts a WHERE a.execution_id=x.execution_id)",
                    [barrier.task.get(), writer, previous],
                    |row| {
                        Ok((
                            row.get::<_, Vec<u8>>(0)?,
                            row.get::<_, u64>(1)?,
                            row.get::<_, u64>(2)?,
                        ))
                    },
                )
                .expect("retained seal and no new dispatch")
        } else {
            assert_eq!(view.record.creation, CreationStage::Bound);
            installed = Some(writer);
            seal(writer)
        };
        assert_eq!(checked, (vec![3], 16_391, 16_391));
        assert_eq!(
            profile.shutdown(Duration::from_secs(20)),
            Ok(ShutdownState::Clean)
        );
        assert_eq!(db.totals().claims, 1);
        assert_eq!(db.totals().operations, 2);
        assert_eq!(fs::read(&file).expect("retained payload"), bytes);
    }
}
