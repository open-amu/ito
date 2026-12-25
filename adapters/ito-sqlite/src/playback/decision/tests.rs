//! Pin the snapshot before another connection commits. A generation alone
//! cannot distinguish such a change from an unchanged database.

use super::*;
use crate::{OpenMode, SqliteStore};
use ito_ports::{
    clock::Clock,
    store::{ProfileId, StoreEpoch},
};
use std::{path::Path, sync::mpsc, thread};

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> u64 {
        1
    }
}

fn create(path: &Path) -> Result<SqliteStore> {
    let mode = OpenMode::Create {
        profile: ProfileId::new(1).expect("profile"),
        epoch: StoreEpoch::new(1).expect("epoch"),
    };
    SqliteStore::open(path, mode, FixedClock)
}

#[test]
fn a_version_and_its_fallback_observe_the_same_snapshot() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("profile.db");
    let store = create(&path)?;
    let external = Connection::open(&path)?;
    let stamp = |db: &Connection| Version::read(db, &store.writer)?.ok_or(StoreError::Busy);
    let count = |db: &Connection| {
        db.query_row("SELECT count(*) FROM principals", [], |r| {
            r.get::<_, u64>(0)
        })
    };
    let before = store.read(|db| {
        let version = stamp(db)?;
        external.execute("INSERT INTO principals VALUES(1,1,1)", [])?;
        assert_eq!(count(db)?, 0);
        Ok(version)
    })?;
    let after = store.read(|db| {
        let version = stamp(db)?;
        assert_eq!(count(db)?, 1);
        Ok(version)
    })?;
    assert_eq!(before.writer, after.writer);
    assert_ne!(before.reader, after.reader);
    assert!(store.read(stamp)? == after);
    store.close()
}

#[test]
fn the_actual_writer_prevents_reuse_even_before_a_rollback() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let store = create(&directory.path().join("profile.db"))?;
    let previous = store.writer.idle_generation().expect("fresh");
    let (entered, wait) = mpsc::sync_channel(0);
    let (resume, allowed) = mpsc::sync_channel(0);
    thread::scope(|scope| {
        let writer = &store.writer;
        let job = scope.spawn(move || {
            writer.transact(move |_| {
                entered.send(()).expect("reader");
                allowed.recv().expect("reply");
                Err::<(), _>(StoreError::StalePlan)
            })
        });
        wait.recv().expect("writer");
        let during = store.read(|db| Version::read(db, writer));
        resume.send(()).expect("writer");
        assert!(matches!(
            job.join().expect("thread"),
            Err(StoreError::StalePlan)
        ));
        assert!(matches!(during, Ok(None)));
    });
    store.close()?;
    assert!(store.writer.idle_generation().is_some_and(|v| v > previous));
    Ok(())
}

#[test]
fn a_hit_skips_the_policy_queries_until_even_a_failed_write_attempt() -> Result<()> {
    use ito_domain::{ManifestId, SelectionVersion};
    use ito_ports::{
        acceptance::{Authorization, PrincipalId},
        playback::PlaybackStore,
    };
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization::Allow};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("profile.db");
    let store = create(&path)?;
    let mut external = Connection::open(&path)?;
    let tx = external.transaction()?;
    tx.execute_batch(include_str!(
        "../../control/tests/fixtures/pending_selection.sql"
    ))?;
    tx.execute_batch(
        "INSERT INTO control_actions(issued_epoch,execution_id,binding_id,kind,state,manifest_id,selection_version)
         VALUES(1,4,7,'select','applied',8,1);
         UPDATE selection_heads SET confirmed_version=1,pending_version=NULL,confirmations=1;
         UPDATE tasks SET revision=5,updated_seq=5;
         UPDATE event_cursor SET high_water=5,retained_after=5;",
    )?;
    tx.commit()?;
    let scope = Scope {
        profile: store.history.profile,
        epoch: store.history.epoch,
        principal: PrincipalId::new(1).expect("owner"),
        authorization: Authorization::new(1).expect("authorization"),
    };
    let key = SelectionKey {
        manifest_id: ManifestId::new(8).expect("layout"),
        selection_version: SelectionVersion::INITIAL,
    };
    let task = TaskId::new(1).expect("task");
    let file = FileId::new(11).expect("file");
    let grant = store
        .playback_grant(scope, task, key, file)
        .expect("authorized");

    // The authorizer runs at prepare time. Flush existing statements so a
    // full policy check must reach this observer, which always allows it.
    let queried = Arc::new(AtomicBool::new(false));
    let observed = Arc::clone(&queried);
    store.reader.with(|db| {
        db.flush_prepared_statement_cache();
        db.authorizer(Some(move |context: AuthContext<'_>| {
            if matches!(
                context.action,
                AuthAction::Read {
                    table_name: "principals",
                    ..
                }
            ) {
                observed.store(true, Ordering::Relaxed);
            }
            Allow
        }))?;
        Ok(())
    })?;
    assert_eq!(store.recheck_playback(scope, grant), Ok(()));
    assert!(!queried.load(Ordering::Relaxed));
    let attempt = store.writer.transact(|_| Err::<(), _>(StoreError::Busy));
    assert!(matches!(attempt, Err(StoreError::Busy)));
    assert_eq!(store.recheck_playback(scope, grant), Ok(()));
    assert!(queried.load(Ordering::Relaxed));
    store.close()
}
