//! Killing a reader after it finds a renamed file must not transfer its
//! claim to a stranger at the admitted path, or require another writer.

use super::*;
use ito_profile::{Completion, DomainError, PlanError, PlaybackReader, ReadStatus};
use ito_runtime::WorkerError;
use std::fs;

const TEST: &str = "profile::faults::saved::a_kill_after_reading_a_renamed_file_keeps_the_original_claim_and_spares_its_replacement";
const TIMEOUT: Duration = Duration::from_secs(10);
// One v1 piece, the SHA-1 of the byte 'a'.
const SINGLE: &[u8] = b"d4:infod6:lengthi1e4:name5:x.mkv12:piece lengthi16384e6:pieces20:\
    \x86\xf7\xe4\x37\xfa\xa5\xa7\xfc\xe1\x5d\x1d\xdc\xb9\xea\xea\xea\x37\x76\x67\xb8ee";

fn seal(database: &Path, root: &Path) -> Receipt {
    let profile = ManagedProfile::create(ProfileOptions::new(database, root)).expect("create");
    let app = client(&profile);
    let (info, sources) = Metainfo::extract(SINGLE).expect("one file");
    let created = app.create(request(&app), &info, &sources).expect("task");
    let task = created.task;
    let selected = app
        .select(request(&app), task, created.control_version, &[file(1)])
        .expect("reserve file");
    eventually(|| running(&app.task_view(task).expect("first writer")));
    assert_eq!(
        app.task_view(task).expect("empty").record.completion(),
        Some(Completion::Incomplete)
    );
    assert_eq!(profile.shutdown(TIMEOUT), Ok(ShutdownState::Clean));

    // Fill the original object while stopped. A replacement writer must
    // actually hash this byte before the direct reader can use its seal.
    let path = root.join("x.mkv");
    assert_eq!(fs::metadata(&path).expect("allocated file").len(), 0);
    fs::write(&path, b"a").expect("seed original");
    let profile = reopen(database, root);
    let app = client(&profile);
    eventually(|| {
        let view = app.task_view(task).expect("recheck");
        running(&view) && view.record.completion() == Some(Completion::AllVerified)
    });
    assert_eq!(profile.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    selected
}

fn play(
    profile: &ManagedProfile,
    app: &ProfileClient,
    task: TaskId,
    root: &Path,
) -> PlaybackReader {
    let other = profile
        .client(PrincipalId::new(2).expect("other"))
        .expect("grant");
    assert_eq!(other.files(task).err(), Some(ProfileError::Missing));
    let before = app.task_view(task).expect("retired").record;
    assert_eq!(before.creation, CreationStage::Ready);
    assert_eq!(before.completion(), Some(Completion::AllVerified));
    let files = app.files(task).expect("authorized listing");
    let [item] = files.as_slice() else {
        panic!("one saved file")
    };
    assert_eq!(item.file_id, file(1));
    assert!(item.selected && !item.missing);
    assert_eq!((item.bytes, item.verified_bytes), (1, Some(1)));
    assert_eq!(
        item.saved_path.as_deref(),
        Some(root.join("renamed.mkv").as_path())
    );
    let reader = app
        .open_reader(task, file(1), TIMEOUT)
        .expect("direct read");
    let mut byte = [9];
    assert_eq!(
        reader.read_at(1, &mut byte, TIMEOUT),
        Err(WorkerError::Planning(PlanError::Domain(DomainError::InvalidRange)).into())
    );
    assert_eq!(byte, [9]);
    assert_eq!(reader.read_at(0, &mut byte, TIMEOUT), Ok(ReadStatus::Ready));
    assert_eq!(&byte, b"a");
    assert_eq!(app.task_view(task).expect("same seal").record, before);
    reader
}

fn hold(database: &Path, root: &Path) -> ! {
    let profile = reopen(database, root);
    let app = client(&profile);
    let key = ProfileRequest::from_window(WindowId {
        history: app.scope().history(),
        serial: env::var(CASE).expect("window").parse().expect("serial"),
    })
    .expect("original key");
    let selected = app.receipt(key).expect("receipt").expect("selection");
    let _reader = play(&profile, &app, selected.task, root);
    owner::publish(selected, 0)
}

// Check the current claim and the immutable location before a new host
// can hide the loss of either by allocating a new object or execution.
fn inventory(db: &Database, task: TaskId) -> (u64, u64, [u8; 16], [u8; 16]) {
    db.reader()
        .query_row(
            "SELECT t.revision,x.execution_id,s.file_token,s.inode
             FROM tasks t JOIN executions x USING(task_id)
             JOIN claims k USING(task_id,execution_id)
             JOIN payload_claims c USING(execution_id)
             JOIN saved_files s ON s.task_id=t.task_id AND s.file_token=c.file_token
             WHERE t.task_id=?1 AND x.active=1 AND t.completion='all_verified'
               AND s.file_id=1 AND s.path='x.mkv'
               AND (SELECT count(*) FROM saved_files)=1
               AND (SELECT count(*) FROM payload_claims)=1
               AND (SELECT count(*) FROM file_claims WHERE execution_id=x.execution_id)=2
               AND NOT EXISTS (SELECT 1 FROM bindings WHERE active=1)",
            [task.get()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .expect("retired with the original payload and both internal files")
}

#[test]
fn a_kill_after_reading_a_renamed_file_keeps_the_original_claim_and_spares_its_replacement() {
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("private root");
        hold(Path::new(&database), Path::new(&root));
    }
    let db = Database::temporary();
    let root = ManagedDir::new().expect("private root");
    let selected = seal(&db.path(), root.path());
    let before = db.totals();
    assert_eq!(
        (
            before.tasks,
            before.claims,
            before.operations,
            before.receipts
        ),
        (1, 1, 2, 2)
    );
    let claim = inventory(&db, selected.task);
    let old = root.path().join("x.mkv");
    let renamed = root.path().join("renamed.mkv");
    fs::rename(&old, &renamed).expect("same folder");
    fs::write(&old, b"z").expect("unrelated file of the same length");
    let unchanged = || {
        assert_eq!(db.totals(), before);
        assert_eq!(inventory(&db, selected.task), claim);
        assert_eq!(fs::read(&old).expect("stranger"), b"z");
        assert_eq!(fs::read(&renamed).expect("original"), b"a");
        assert_eq!(fs::read_dir(root.path()).expect("root").count(), 4);
    };
    let serial = usize::try_from(selected.window.serial.get()).expect("window");
    let barrier = owner::kill(&db.path(), root.path(), TEST, serial);
    assert_eq!((barrier.task, barrier.writer), (selected.task, 0));
    unchanged();
    for _ in 0..2 {
        let profile = reopen(&db.path(), root.path());
        let app = client(&profile);
        assert_eq!(verify_receipt(&app, &barrier), selected);
        let reader = play(&profile, &app, selected.task, root.path());
        assert_eq!(
            app.task_view(selected.task)
                .expect("unchanged")
                .record
                .revision
                .get(),
            claim.0
        );
        reader.cancel();
        let mut byte = [9];
        assert_eq!(
            reader.read_at(0, &mut byte, TIMEOUT),
            Err(ProfileError::Cancelled)
        );
        assert_eq!(byte, [9]);
        assert_eq!(profile.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
        unchanged();
    }
}

#[test]
fn a_kill_with_the_choice_refused_never_reuses_the_old_priority_grant() {
    const TEST: &str = "profile::faults::saved::a_kill_with_the_choice_refused_never_reuses_the_old_priority_grant";
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("private root");
        let database = Path::new(&database);
        let root = Path::new(&root);
        let profile = ManagedProfile::create(ProfileOptions::new(database, root)).expect("new");
        let app = client(&profile);
        let (info, sources) = Metainfo::extract(&pieces::metadata()).expect("torrent");
        let created = app.create(request(&app), &info, &sources).expect("task");
        let task = created.task;
        let selected = app
            .select(request(&app), task, created.control_version, &[file(2)])
            .expect("selected");
        eventually(|| running(&app.task_view(task).expect("first writer")));
        assert_eq!(profile.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
        fs::rename(root.join("test/b"), root.join("away")).expect("move aside");
        let profile = reopen(database, root);
        let app = client(&profile);
        eventually(|| {
            app.task_view(task).expect("refused").status.activity
                == Activity::Blocked(TaskBlocker::Files)
        });
        let execution = active_execution(database, task);
        if env::var(CASE).expect("cut") == "0" {
            assert_eq!(profile.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
            let _guard = reopen(database, root);
            owner::publish(selected, execution)
        }
        owner::publish(selected, execution)
    }
    let cuts = if crash::temp_exit_proof() { 2 } else { 1 };
    for cut in 0..cuts {
        let db = Database::temporary();
        let root = ManagedDir::new().expect("root");
        let barrier = owner::kill(&db.path(), root.path(), TEST, cut);
        let task = barrier.task;
        let before = db.totals();
        assert_eq!(
            (before.operations, before.receipts, before.claims),
            (2, 2, 1)
        );
        let original = root.path().join("test/b");
        fs::write(&original, b"untouched").expect("replacement");
        fs::rename(root.path().join("away"), root.path().join("test/back")).expect("same folder");
        for _ in 0..2 {
            let profile = reopen(&db.path(), root.path());
            let app = client(&profile);
            verify_receipt(&app, &barrier);
            eventually(|| running(&app.task_view(task).expect("returned")));
            assert_ne!(active_execution(&db.path(), task), barrier.writer);
            let files = app.files(task).expect("same choice");
            assert!(files[1].selected && !files[1].missing);
            assert_eq!(
                files[1].saved_path.as_deref(),
                Some(root.path().join("test/back").as_path())
            );
            assert_eq!(profile.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
            let after = db.totals();
            assert_eq!((after.operations, after.receipts, after.claims), (2, 2, 1));
            let evidence: (u64,u64) = db.reader().query_row(
                "SELECT (SELECT count(*) FROM selection_rejections WHERE execution_id=?1 AND reason='pin_failed'),
                        (SELECT count(*) FROM control_actions WHERE execution_id=?1 AND kind='select' AND state!='unpublished')",
                [barrier.writer], |row| Ok((row.get(0)?,row.get(1)?))).expect("sealed old refusal");
            assert_eq!(evidence, (1, 0));
            assert_eq!(fs::read(&original).expect("stranger"), b"untouched");
        }
    }
}
