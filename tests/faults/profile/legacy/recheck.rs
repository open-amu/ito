//! A missing payload keeps a supplied torrent unconfirmed for as long as
//! needed. Close and reopen in the same process, without any exit survey.

#[path = "recheck/capacity.rs"]
mod capacity;

use super::*;
use ito_profile::ReadStatus;
use std::io::Write;

const ONE_BYTE: &[u8] = b"d4:infod6:lengthi1e4:name1:x12:piece lengthi16384e6:pieces20:\
    \x11\xf6\xad\x8e\xc5\x2a\x29\x84\xab\xaa\xfd\x7c\x3b\x51\x65\x03\x78\x5c\x20\x72ee";

fn close_twice(profile: &ManagedProfile) {
    assert_eq!(
        profile.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
    assert_eq!(profile.shutdown(Duration::ZERO), Ok(ShutdownState::Clean));
}

// The historical host admitted metainfo without display names. Reserve one
// independent session per task, then let the managed host run every writer.
fn prepare<const N: usize>(db: &Database, root: &Path, info: &Metainfo) -> [Receipt; N] {
    let (store, lock) = ProcessLock::create(&db.path(), SystemClock).expect("create");
    let host = Host::from_store(store);
    let output = Root::register_downloads(root, host.history.profile).expect("root");
    let files = ito_runtime::Files::per_task(&*host.store, host.history, &output, &host.scheduler);
    let selected = std::array::from_fn(|_| {
        let creator = host.client(1);
        let number = creator.window.request_id().expect("request").get();
        let accepted = files
            .create_with_metainfo(
                creator.create(number, number, number),
                &managed::boundary_targets(),
                info.metainfo_bytes(),
            )
            .expect("admit without names");
        let chooser = host.client(1);
        let request = Request {
            scope: chooser.scope,
            window: chooser.window,
            command: Command::Select(Select {
                request: chooser.window.request_id().expect("request"),
                task: accepted.task,
                expected: accepted.control_version,
            }),
        };
        let manifest = ManifestId::new(accepted.task.get()).expect("layout");
        let input = SelectionInput::before_dispatch(info, manifest, &[file(1)]).expect("choice");
        files.select(request, input).expect("select")
    });
    host.close();
    lock.cancel_startup().expect("no local writers");
    output.close();

    let profile = reopen(&db.path(), root);
    let app = client(&profile);
    eventually(|| {
        selected
            .iter()
            .all(|row| running(&app.task_view(row.task).expect("first writer")))
    });
    close_twice(&profile);
    assert_eq!(db.totals().claims, u64::try_from(N).expect("task count"));
    selected
}

// Only the stopped fixture can stand in for an upgraded historical row.
fn legacy_payload(db: &Database, root: &Path, task: TaskId) -> std::path::PathBuf {
    let fixture = Connection::open(db.path()).expect("closed fixture");
    let (container, token): (String, String) = fixture
        .query_row(
            "SELECT lower(hex(container_token)), lower(hex(p.file_token))
             FROM file_manifests JOIN payloads p USING(execution_id)
             JOIN executions x USING(execution_id)
             WHERE x.task_id=?1 AND x.active=1 AND p.file_id=?2
               AND NOT EXISTS (SELECT 1 FROM task_titles WHERE task_id=?1)
               AND NOT EXISTS (SELECT 1 FROM saved_files WHERE task_id=?1)",
            rusqlite::params![task.get(), file(1).get().to_be_bytes()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("original reservation");
    let payload = root
        .join(".ito")
        .join(container)
        .join(format!("payload-{token}"));
    assert!(payload.is_file());
    fixture
        .set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)
        .expect("fixture");
    assert_eq!(
        fixture
            .execute(
                "UPDATE task_metainfo SET origin='legacy',v1=NULL,v2=NULL,digest=NULL,envelope=NULL
         WHERE task_id=?1 AND origin='admitted'",
                [task.get()],
            )
            .expect("legacy marker"),
        1
    );
    payload
}

#[test]
fn a_clean_close_during_recheck_preserves_the_claim_until_verified_playback_and_removal() {
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path(), root.path());
    let (info, _) = Metainfo::extract(ONE_BYTE).expect("one byte");
    let [selected] = prepare::<1>(&db, root.path(), &info);
    let task = selected.task;
    let payload = legacy_payload(&db, root.path(), task);
    let profile = ManagedProfile::open(options.clone()).expect("reopen");
    let app = client(&profile);
    eventually(|| {
        app.task_view(task).expect("status").status.activity
            == Activity::Blocked(TaskBlocker::MissingMetainfo)
    });
    close_twice(&profile);
    attach(&db, root.path(), task, &info).expect("attach");
    let profile = ManagedProfile::open(options.clone()).expect("reopen supplied");
    let app = client(&profile);
    eventually(|| {
        app.task_view(task).expect("status").status.activity
            == Activity::Blocked(TaskBlocker::MetainfoUnconfirmed)
    });
    let paused = app.task_view(task).expect("waiting for repair").record;
    assert!(paused.paused);
    assert!(matches!(
        paused.selection,
        Some(SelectionStatus::Confirmed(_))
    ));
    let original = unsealed(&db, task);
    close_twice(&profile);
    let (retired, sealed): (bool, bool) = db
        .reader()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM retirements WHERE origin=?1),
                EXISTS(SELECT 1 FROM checkpoints WHERE execution_id=?1)",
            [original],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("retirement");
    assert!(retired && !sealed);
    assert_eq!(db.totals().claims, 1);

    let mut handle = std::fs::File::options()
        .write(true)
        .open(&payload)
        .expect("existing payload");
    handle.write_all(b"x").expect("repair");
    handle.sync_all().expect("sync");
    drop(handle);
    let profile = ManagedProfile::open(options.clone()).expect("resume");
    let app = client(&profile);
    eventually(|| running(&app.task_view(task).expect("verified")));
    let resumed = app.task_view(task).expect("continued").record;
    assert_ne!(active_execution(&db.path(), task), original);
    assert_eq!(resumed.control_version, selected.control_version);
    let reader = app
        .open_reader(task, file(1), Duration::from_secs(10))
        .expect("verified payload");
    let mut byte = [0];
    assert_eq!(
        reader.read_at(0, &mut byte, Duration::from_secs(5)),
        Ok(ReadStatus::Ready)
    );
    assert_eq!(byte, *b"x");
    reader.cancel();
    app.remove(task, Some(selected.control_version))
        .expect("remove");
    eventually(|| app.task_view(task).expect("tombstone").record.released);
    close_twice(&profile);
    let last = ManagedProfile::open(options).expect("reopen removed");
    assert!(
        client(&last)
            .task_view(task)
            .expect("removed")
            .record
            .released
    );
    close_twice(&last);
    assert_eq!(db.totals().claims, 0);
    assert_eq!(std::fs::read(payload).expect("retained"), b"x");
}
