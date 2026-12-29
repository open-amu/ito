//! Both writers flush identical bytes. Only the writer killed after its
//! first seal can leave a completion record for the next profile.

use super::*;
use ito_domain::{Binding, Completion, FileManifest, Selection};
use ito_fs::WriteHandle;
use ito_libtorrent::Libtorrent;
use ito_ports::checkpoint::CheckpointDriver;
use ito_profile::{Filter, ReadStatus};
use std::{fs, path::PathBuf};

const TEST: &str = "profile::faults::steps::completion::a_kill_preserves_only_sealed_completion_and_a_changed_file_fails_recheck";

pub(super) fn transfer(
    host: &Host,
    driver: &Libtorrent<WriteHandle>,
    binding: Binding,
    manifest: &FileManifest,
    task: &Task,
) {
    let choice = Selection::new(manifest, manifest.manifest_id(), &[file(2)]).expect("choice");
    for (index, data) in [(0, pieces::first()), (1, b"aaatail".to_vec())] {
        driver.submit_piece(task, index, data).expect("piece");
        crate::wait(|| {
            let state = driver.pump(binding).expect("hash and write");
            assert_eq!(state.network_bytes, 0);
            (state.checked && state.idle).then_some(())
        });
        assert_eq!(driver.have(binding, index), Ok(true));
    }
    let flushed = crate::wait(
        || match driver.capture_running(host.history, binding, &choice) {
            Err(StoreFailure::Busy) => None,
            result => Some(result.expect("physical flush")),
        },
    );
    assert_eq!(flushed.verified, [true, true]);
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

fn payload(db: &Database, root: &Path, barrier: &Barrier) -> PathBuf {
    let (container, token): (String, String) = db
        .reader()
        .query_row(
            "SELECT lower(hex(container_token)), lower(hex(file_token))
         FROM file_manifests JOIN payloads USING(execution_id) WHERE execution_id=?1",
            [barrier.writer],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("original payload");
    root.join(container).join(format!("payload-{token}"))
}

fn verify_read(db: &Database, app: &ProfileClient, barrier: &Barrier, expected: Completion) {
    let task = barrier.task;
    let mut reader = crate::wait(|| {
        let current = app.task_view(task).expect("reopened");
        if !running(&current) && current.record.creation != CreationStage::Ready {
            return None;
        }
        match app.open_reader(task, file(2)) {
            Err(ProfileError::Storage(StoreFailure::Busy)) => None,
            result => Some(result.expect("reader after fresh verification")),
        }
    });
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
    let view = app.snapshot(Filter::Task(task)).expect("new snapshot");
    let bytes = if expected == Completion::Incomplete {
        16_384
    } else {
        16_391
    };
    let exact = ito_domain::SelectionProgress::new(expected, bytes, 16_391).expect("sealed");
    assert_eq!(view.rows()[0].progress, Some(exact));
    let current = app.task_view(task).expect("rechecked");
    assert_eq!(current.record.progress, Some(exact));
    assert_eq!(current.status.verified, Some(exact.into()));
    reader.close().expect("release reader");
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
        let file = payload(&db, root.path(), &barrier);
        let mut bytes = vec![b'a'; 16384];
        assert_eq!(fs::read(&file).expect("flushed payload"), bytes);
        let expected = if damage {
            bytes[16383] ^= 1;
            fs::write(&file, &bytes).expect("change last piece while closed");
            Completion::Incomplete
        } else {
            Completion::AllVerified
        };
        let mut profile = reopen(&db.path(), root.path());
        let app = client(&profile);
        verify_receipt(&app, &barrier);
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
                profile.close(Duration::from_secs(20)),
                Err(ProfileError::Storage(StoreFailure::UnmatchedBinding))
            );
            original(&db, &barrier, false);
            continue;
        }
        verify_read(&db, &app, &barrier, expected);
        assert_eq!(
            profile.close(Duration::from_secs(20)),
            Ok(ShutdownState::Clean)
        );
        let mut again = reopen(&db.path(), root.path());
        let app = client(&again);
        verify_receipt(&app, &barrier);
        assert_eq!(
            app.task_view(barrier.task)
                .expect("second reopen")
                .record
                .completion(),
            Some(expected)
        );
        assert_eq!(
            again.close(Duration::from_secs(20)),
            Ok(ShutdownState::Clean)
        );
        assert_eq!(db.totals().claims, 1);
        assert_eq!(db.totals().operations, 2);
        assert_eq!(fs::read(file).expect("retained payload"), bytes);
    }
}
