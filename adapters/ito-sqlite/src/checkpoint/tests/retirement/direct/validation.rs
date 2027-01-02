//! Authorization, intent and the inherited grant must still match when
//! the report arrives. A pruned event must never revive an old result.

use super::*;
use ito_ports::acceptance::{AcceptanceStore, Command, Pause, Request};
use std::num::NonZeroU32;

#[test]
fn a_complete_layout_without_metainfo_can_only_return_to_a_writer() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let (store, f, scope) = parked(&dir.path().join("profile.db"), None, false)?;
    let task = f.task()?;
    let result = store.playback_grant(
        scope,
        task.execution().task,
        task.direct_playback().expect("complete default"),
        FileId::new(12).expect("file"),
    );
    assert_eq!(result, Err(StoreFailure::StalePlan));
    assert_eq!(f.task()?, task);
    f.bind(dispatch(&f, &task)?)?;
    drop(f);
    store.close()
}

pub(super) fn pause(
    store: &SqliteStore,
    scope: Scope,
    running: &Task,
) -> Result<ito_ports::acceptance::Receipt> {
    let pause = Pause {
        request: ito_domain::RequestId::new(14).expect("pause"),
        task: running.execution().task,
        expected: running.control_version(),
    };
    let request = Request {
        scope,
        window: store.issue_window(scope, NonZeroU32::new(12).expect("ttl"))?,
        command: Command::Pause(pause),
    };
    let receipt = store
        .commit(request, CommitPlan::pause(running, pause).expect("pause"))
        .expect("accept pause");
    Ok(receipt)
}

#[test]
fn only_a_current_owner_can_report_a_bad_piece_while_paused() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let (store, f, scope) = ready(&path)?;
    let running = f.task()?;
    let first = grant(&store, &running, scope);
    let receipt = pause(&store, scope, &running)?;
    let paused = f.task()?;
    assert_eq!(paused.desired(), ito_domain::Desired::Paused);
    // The latest task revision is already occupied by the pause.
    assert!(
        f.db.execute(
            "INSERT INTO completion_invalidations(execution_id,revision,event_seq,piece_index)
         SELECT execution_id,revision,updated_seq,1 FROM tasks JOIN executions USING(task_id)
          WHERE active=1",
            [],
        )
        .is_err()
    );
    assert!(matches!(
        store.direct_files(scope, first),
        Err(StoreFailure::StalePlan)
    ));
    assert_eq!(
        store.invalidate_completion(scope, first, damage_plan(&running, 1)),
        Err(StoreFailure::StalePlan)
    );
    let active = grant(&store, &paused, scope);
    assert_ne!(active.control_version, first.control_version);
    assert!(store.direct_files(scope, active).is_ok());
    let other = store.authorize(PrincipalId::new(2).expect("other"))?;
    store.revoke(scope.principal)?;
    for denied in [other, scope] {
        assert_eq!(
            store.recheck_playback(denied, active),
            Err(StoreFailure::Unauthorized)
        );
        assert!(matches!(
            store.direct_files(denied, active),
            Err(StoreFailure::Unauthorized)
        ));
        assert_eq!(
            store.invalidate_completion(denied, active, damage_plan(&paused, 1)),
            Err(StoreFailure::Unauthorized)
        );
    }
    assert_eq!(f.task()?, paused);
    let renewed = store.authorize(scope.principal)?;
    let current = grant(&store, &paused, renewed);
    assert_eq!(
        store.invalidate_completion(renewed, current, damage_plan(&paused, 1)),
        Ok(())
    );
    assert_eq!(store.receipt(renewed, receipt.request), Ok(Some(receipt)));
    store.close()?;
    let mode = OpenMode::Existing {
        profile: scope.profile,
        epoch: scope.epoch,
    };
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(
        f.task()?,
        paused.invalidate_completion().expect("withdrawn")
    );
    drop(f);
    store.close()
}

#[test]
fn a_cached_grant_cannot_hide_a_lost_boundary_claim() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let (store, f, scope) = ready(&dir.path().join("profile.db"))?;
    let task = f.task()?;
    let active = grant(&store, &task, scope);
    assert_eq!(store.recheck_playback(scope, active), Ok(()));
    assert_eq!(
        f.db.execute(
            "DELETE FROM file_claims WHERE execution_id=?1",
            [active.execution().id.get()]
        )?,
        1
    );
    assert_eq!(
        store.recheck_playback(scope, active),
        Err(StoreFailure::Corrupt)
    );
    assert!(matches!(
        store.direct_files(scope, active),
        Err(StoreFailure::Corrupt)
    ));
    assert_eq!(
        store.invalidate_completion(scope, active, damage_plan(&task, 2)),
        Err(StoreFailure::Corrupt)
    );
    assert_eq!(f.task()?, task);
    drop(f);
    store.close()
}

#[test]
fn a_verified_piece_of_an_unfinished_file_cannot_explain_withdrawal() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let bytes = MetainfoBytes::new([1], ContentId::V1([0; 20])).expect("bounded");
    let (store, f, scope) = sealed(
        &path,
        Some(&metainfo::Record::new(bytes)),
        true,
        vec![true, true, false],
    )?;
    let task = f.task()?;
    let grant = |file| {
        store.playback_grant(
            scope,
            task.execution().task,
            task.latest_selection().expect("choice"),
            FileId::new(file).expect("file"),
        )
    };
    let finished = grant(11).expect("piece zero");
    assert_eq!(grant(12), Err(StoreFailure::StalePlan));
    assert_eq!(
        store.invalidate_completion(scope, finished, damage_plan(&task, 0)),
        Ok(())
    );
    store.close()?;
    // Both bits are set. Only piece zero intersects a finished file.
    refuse_tampering(
        &path,
        f,
        scope,
        "protect_piece_invalidation_update",
        "UPDATE completion_invalidations SET piece_index=1",
    )
}

#[test]
fn preflight_refuses_changed_damage_or_revival_of_an_invalidated_seal() -> Result<()> {
    for (trigger, damage) in [
        (
            "protect_piece_invalidation_update",
            "UPDATE completion_invalidations SET piece_index=3",
        ),
        (
            "protect_piece_invalidation_update",
            "UPDATE completion_invalidations SET piece_index=0",
        ),
        (
            "protect_piece_invalidation_update",
            "UPDATE completion_invalidations SET revision=revision-1",
        ),
        (
            "protect_piece_invalidation_update",
            "UPDATE completion_invalidations SET event_seq=event_seq-1",
        ),
        (
            "guard_completion",
            "UPDATE tasks SET completion='wanted_only',verified_bytes=5,wanted_bytes=5",
        ),
    ] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("profile.db");
        let (store, f, scope) = ready(&path)?;
        let task = f.task()?;
        let active = grant(&store, &task, scope);
        assert_eq!(
            store.invalidate_completion(scope, active, damage_plan(&task, 1)),
            Ok(())
        );
        store.close()?;
        refuse_tampering(&path, f, scope, trigger, damage)?;
    }
    Ok(())
}

fn refuse_tampering(
    path: &Path,
    f: Fixture,
    scope: Scope,
    trigger: &str,
    damage: &str,
) -> Result<()> {
    f.db.execute("DELETE FROM events", [])?;
    crate::watch::validate_log(&f.db)?;
    assert!(
        f.db.execute("DELETE FROM completion_invalidations", [])
            .is_err()
    );
    assert!(f.db.execute(damage, []).is_err());
    let ddl: String = f.db.query_row(
        "SELECT sql FROM sqlite_schema WHERE name=?1",
        [trigger],
        |row| row.get(0),
    )?;
    f.db.execute_batch(&format!("DROP TRIGGER {trigger}"))?;
    assert_eq!(f.db.execute(damage, [])?, 1);
    f.db.execute_batch(&ddl)?;
    drop(f);
    let mode = OpenMode::Existing {
        profile: scope.profile,
        epoch: scope.epoch,
    };
    assert!(
        matches!(open::writer(path, mode), Err(StoreError::Corrupt)),
        "{damage}"
    );
    Ok(())
}
