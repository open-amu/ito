//! After retirement the selected IDs remain on the old execution, but
//! the physical claim and the only valid authority belong to its successor.

use super::*;
use crate::{SqliteStore, sources::metainfo};
use ito_domain::{FileId, SelectionVersion};
use ito_ports::{
    acceptance::{Authorization, PrincipalId, Scope},
    clock::Clock,
    playback::PlaybackStore,
    sources::{ContentId, MetainfoBytes},
    store::StoreFailure,
};
use std::path::Path;

mod commit_result;
mod plans;
mod spans;
mod validation;

fn damage_plan(task: &Task, piece_index: u32) -> CommitPlan {
    CommitPlan::invalidate_completion(task, piece_index).expect("damage plan")
}

fn grant(store: &SqliteStore, task: &Task, scope: Scope) -> ito_ports::playback::PlaybackGrant {
    store
        .playback_grant(
            scope,
            task.execution().task,
            task.direct_playback().expect("choice"),
            FileId::new(12).expect("file"),
        )
        .expect("direct")
}

struct FixedClock;
impl Clock for FixedClock {
    fn now(&self) -> u64 {
        1
    }
}

fn ready(path: &Path) -> Result<(SqliteStore, Fixture, Scope)> {
    selected(path, false)
}

fn selected(path: &Path, keep_first: bool) -> Result<(SqliteStore, Fixture, Scope)> {
    // The store binds identity and digest. The runtime verifies the
    // envelope itself before installing a direct reader.
    let bytes = MetainfoBytes::new([1], ContentId::V1([0; 20])).expect("bounded");
    parked(path, Some(&metainfo::Record::new(bytes)), keep_first)
}

fn parked(
    path: &Path,
    record: Option<&metainfo::Record>,
    keep_first: bool,
) -> Result<(SqliteStore, Fixture, Scope)> {
    sealed(path, record, keep_first, vec![keep_first, true, true])
}

fn sealed(
    path: &Path,
    record: Option<&metainfo::Record>,
    keep_first: bool,
    verified: Vec<bool>,
) -> Result<(SqliteStore, Fixture, Scope)> {
    let mode = OpenMode::Create {
        profile: ProfileId::new(1).expect("profile"),
        epoch: StoreEpoch::new(1).expect("epoch"),
    };
    let store = SqliteStore::open(path, mode, FixedClock)?;
    let f = Fixture {
        db: Connection::open(path)?,
        history: store.history(),
    };
    let scope = Scope {
        profile: f.history.profile,
        epoch: f.history.epoch,
        principal: PrincipalId::new(1).expect("owner"),
        authorization: Authorization::new(1).expect("authorization"),
    };
    f.db.execute_batch(include_str!(
        "../../../control/tests/fixtures/pending_selection.sql"
    ))?;
    metainfo::insert(&f.db, TaskId::new(1).expect("task"), record)?;
    f.confirm()?;
    f.request_choice(keep_first)?;
    // The checkpoint fixture increments the cursor directly. Include
    // its command event so reopening checks a contiguous retained log.
    f.db.execute_batch(
        "INSERT INTO events(seq,task_id,revision,control_version,kind,desired,creation,frozen,
                            manifest_id,latest_selection_version,selection_version,selection_status)
         SELECT updated_seq,task_id,revision,control_version,'select',desired,'bound',0,
                8,2,2,'pending' FROM tasks",
    )?;
    f.confirm()?;
    f.seal_verified(1, verified)?;
    retire(&f)?;
    crate::watch::validate_log(&f.db)?;
    Ok((store, f, scope))
}

#[test]
fn partial_coverage_permits_only_the_finished_file_and_only_its_damage() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let bytes = MetainfoBytes::new([1], ContentId::V1([0; 20])).expect("bounded");
    let path = dir.path().join("profile.db");
    let (store, f, scope) = sealed(
        &path,
        Some(&metainfo::Record::new(bytes)),
        true,
        vec![false, true, true],
    )?;
    let task = f.task()?;
    assert_eq!(task.completion(), Some(ito_domain::Completion::Incomplete));
    let key = task.latest_selection().expect("choice");
    let grant = |file| {
        store.playback_grant(
            scope,
            task.execution().task,
            key,
            FileId::new(file).expect("file"),
        )
    };
    let finished = grant(12).expect("both pieces of file 12");
    assert_eq!(grant(11), Err(StoreFailure::StalePlan));
    let group = store.direct_files(scope, finished).expect("verified");
    let mut missing = finished;
    missing.file = group
        .0
        .manifest()
        .file(FileId::new(11).expect("first"))
        .expect("span");
    assert_eq!(
        store.direct_files(scope, missing).err(),
        Some(StoreFailure::StalePlan)
    );
    assert_eq!(
        store.invalidate_completion(scope, missing, damage_plan(&task, 0)),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(f.task()?, task);
    let damage = || store.invalidate_completion(scope, finished, damage_plan(&task, 1));
    assert_eq!(damage(), Ok(()));
    assert_eq!(damage(), Err(StoreFailure::StalePlan));
    assert_eq!(f.task()?, task.invalidate_completion().expect("withdrawn"));
    assert_eq!(
        store.recheck_playback(scope, finished),
        Err(StoreFailure::StalePlan)
    );
    let mode = OpenMode::Existing {
        profile: scope.profile,
        epoch: scope.epoch,
    };
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(
        f.task()?,
        task.invalidate_completion().expect("still withdrawn")
    );
    assert_eq!(
        store.recheck_playback(scope, finished),
        Err(StoreFailure::StalePlan)
    );
    drop(f);
    store.close()
}

#[test]
fn an_unsent_successor_can_read_the_previous_writers_second_choice() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let (store, f, scope) = ready(&directory.path().join("profile.db"))?;
    let task = f.task()?;
    let key = task.selection().expect("inherited").key();
    assert_eq!(key.selection_version, SelectionVersion::INITIAL);
    let grant = |file| {
        store.playback_grant(
            scope,
            task.execution().task,
            key,
            FileId::new(file).expect("file"),
        )
    };
    let active = grant(12).expect("read completed inherited selection");
    assert_eq!(active.file.length(), 5);
    assert_eq!(active.execution(), task.execution());
    assert_eq!(active.binding(), Err(StoreFailure::StalePlan));
    let (selection, _, payloads) = store.direct_files(scope, active).expect("current group");
    assert_eq!(selection.key(), key);
    assert_eq!(selection.files(), [active.file.file_id()]);
    assert_eq!(payloads.len(), 1);
    assert_eq!(grant(11), Err(StoreFailure::Unauthorized));
    assert_eq!(store.recheck_playback(scope, active), Ok(()));
    assert_eq!(f.task()?, task);
    drop(f);
    store.close()
}

#[test]
fn a_direct_read_invalidates_coverage_once_even_after_pruning_and_a_new_dispatch() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("profile.db");
    let (store, f, scope) = ready(&path)?;
    let task = f.task()?;
    let grant = grant(&store, &task, scope);
    assert_eq!(
        store.invalidate_completion(scope, grant, damage_plan(&task, 0)),
        Err(StoreFailure::OutOfRange)
    );
    assert_eq!(
        store.invalidate_completion(scope, grant, damage_plan(&task, 3)),
        Err(StoreFailure::OutOfRange)
    );
    assert_eq!(f.task()?, task);
    assert_eq!(
        store.invalidate_completion(scope, grant, damage_plan(&task, 2)),
        Ok(())
    );
    let damaged = f.task()?;
    assert_eq!(damaged, task.invalidate_completion().expect("damage"));
    assert_eq!(
        &*checkpoint::file_progress(&f.db, f.history, &damaged)?,
        &[ito_domain::FileProgress {
            file_id: grant.file.file_id(),
            verified_bytes: None,
        }]
    );
    assert_eq!(
        store.recheck_playback(scope, grant),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(
        store.invalidate_completion(scope, grant, damage_plan(&task, 2)),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(f.task()?, damaged);
    assert!(
        f.db.prepare(
            "SELECT 1 FROM events e JOIN completion_invalidations i ON i.event_seq=e.seq
          WHERE e.kind='checkpoint' AND e.completion IS NULL
            AND e.revision=i.revision AND i.piece_index=2",
        )?
        .exists([])?
    );
    f.db.execute("DELETE FROM events", [])?;
    crate::watch::validate_log(&f.db)?;
    assert_eq!(f.task()?, damaged);
    assert!(damaged.needs_full_recheck());
    let mode = OpenMode::Existing {
        profile: scope.profile,
        epoch: scope.epoch,
    };
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock).expect("reopen after damage");
    assert_eq!(f.task()?, damaged);
    let binding = dispatch_with_identity(&f, &damaged, Some(ContentId::V1([0; 20])))?;
    assert_eq!(
        store.invalidate_completion(scope, grant, damage_plan(&task, 1)),
        Err(StoreFailure::StalePlan)
    );
    f.bind(binding)?;
    f.confirm()?;
    assert!(f.task()?.rechecking());
    assert!(f.task()?.needs_full_recheck());
    assert_eq!(f.task()?.completion(), None);
    f.seal_verified(1, vec![false, true, true])?;
    assert!(f.task()?.completion().expect("repaired").wanted_complete());
    let repaired = f.task()?;
    assert!(!repaired.needs_full_recheck());
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock).expect("reopen after repair");
    assert_eq!(f.task()?, repaired);
    drop(f);
    store.close()
}
