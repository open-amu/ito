//! A missing payload keeps a supplied torrent unconfirmed for as long as
//! needed. Close and reopen in the same process, without any exit survey.

#[path = "recheck/capacity.rs"]
mod capacity;

use super::*;
use ito_profile::ReadStatus;
use std::io::Write;

const ONE_BYTE: &[u8] = b"d4:infod6:lengthi1e4:name1:x12:piece lengthi16384e6:pieces20:\
    \x11\xf6\xad\x8e\xc5\x2a\x29\x84\xab\xaa\xfd\x7c\x3b\x51\x65\x03\x78\x5c\x20\x72ee";

fn close_twice(profile: &mut ManagedProfile) {
    assert_eq!(
        profile.close(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
    assert_eq!(profile.close(Duration::ZERO), Ok(ShutdownState::Clean));
}

// Only the stopped fixture can stand in for an upgraded historical row.
fn legacy_payload(db: &Database, root: &Path, task: TaskId) -> std::path::PathBuf {
    let fixture = Connection::open(db.path()).expect("closed fixture");
    let (container, token): (String, String) = fixture
        .query_row(
            "SELECT lower(hex(container_token)), lower(hex(file_token))
         FROM file_manifests JOIN payloads USING(execution_id) JOIN executions USING(execution_id)
         WHERE task_id=?1 LIMIT 1",
            [task.get()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("original tokens");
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
    root.join(container).join(format!("payload-{token}"))
}

#[test]
fn a_clean_close_during_recheck_preserves_the_claim_until_verified_playback_and_removal() {
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path(), root.path());
    let mut profile = ManagedProfile::create(options.clone()).expect("new profile");
    let app = client(&profile);
    let (info, sources) = Metainfo::extract(ONE_BYTE).expect("one byte");
    let accepted = app.create(request(&app), &info, &sources).expect("create");
    let task = accepted.task;
    let selected = app
        .select(request(&app), task, accepted.control_version, &[file(1)])
        .expect("select");
    eventually(|| running(&app.task_view(task).expect("first writer")));
    close_twice(&mut profile);
    let payload = legacy_payload(&db, root.path(), task);
    let mut profile = ManagedProfile::open(options.clone()).expect("reopen");
    let app = client(&profile);
    eventually(|| {
        app.task_view(task).expect("status").status.activity
            == Activity::Blocked(TaskBlocker::MissingMetainfo)
    });
    app.supply_metainfo(task, &info).expect("attach");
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
    close_twice(&mut profile);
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
    let mut profile = ManagedProfile::open(options.clone()).expect("resume");
    let app = client(&profile);
    eventually(|| running(&app.task_view(task).expect("verified")));
    let resumed = app.task_view(task).expect("continued").record;
    assert_ne!(active_execution(&db.path(), task), original);
    assert_eq!(resumed.control_version, selected.control_version);
    let mut reader = app.open_reader(task, file(1)).expect("verified payload");
    let mut byte = [0];
    assert_eq!(
        reader.read_at(0, &mut byte, Duration::from_secs(5)),
        Ok(ReadStatus::Ready)
    );
    assert_eq!(byte, *b"x");
    reader.close().expect("reader");
    app.remove(request(&app), task, selected.control_version)
        .expect("remove");
    eventually(|| app.task_view(task).expect("tombstone").record.released);
    close_twice(&mut profile);
    let mut last = ManagedProfile::open(options).expect("reopen removed");
    assert!(
        client(&last)
            .task_view(task)
            .expect("removed")
            .record
            .released
    );
    close_twice(&mut last);
    assert_eq!(db.totals().claims, 0);
    assert_eq!(std::fs::read(payload).expect("retained"), b"x");
}
