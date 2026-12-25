//! An uncertain create can be retired only once. The witness and the
//! transfer of ownership must remain inseparable across reopening.

use super::{existing_mode, fixtures, writer};
use crate::{Result, StoreError};
use rusqlite::{Connection, ErrorCode};

const RELEASE: &str = "INSERT INTO create_exits VALUES ((11 << 32) | 44,1,11,9,'release')";

fn assert_blocked(db: &Connection, sql: &str) {
    let error = db.execute_batch(sql).expect_err(sql);
    assert_eq!(
        error.sqlite_error_code(),
        Some(ErrorCode::ConstraintViolation),
        "{sql}"
    );
}

#[test]
fn only_the_exact_uncertain_attempt_accepts_an_immutable_exit() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    fixtures::v12_uncertain_create(&path)?;
    let mut db = writer(&path, existing_mode())?;
    let tx = db.transaction()?;
    for values in [
        "43,1,11,9,'release'",
        "44,2,11,9,'release'",
        "44,1,10,9,'release'",
        "44,1,11,8,'release'",
        "44,1,11,9,'restart'",
    ] {
        assert_blocked(
            &tx,
            &format!("INSERT INTO create_exits VALUES ((11 << 32) | {values})"),
        );
    }
    for damage in [
        "UPDATE attempts SET was_uncertain=0 WHERE effect_id=3",
        "UPDATE inventories SET lease=1,claimed=1",
        "UPDATE inventories SET revision=3",
        "UPDATE inventories SET revision=5",
        "UPDATE inventories SET status='cancelled'",
        "DELETE FROM inventories",
        "DELETE FROM claims WHERE output_id=5",
        "UPDATE recovery_barrier SET verified=0",
        "UPDATE tasks SET frozen_after_restore=1 WHERE output_id=5",
        "UPDATE tasks SET desired='run' WHERE output_id=5",
        "INSERT INTO bindings(binding_id,execution_id,attempt,instance_id,instance_epoch)
         VALUES (19,(11 << 32) | 44,1,6,8)",
        "INSERT INTO evidence(execution_id,attempt,source,source_id,kind,proof)
         VALUES ((11 << 32) | 44,1,'projection',19,'not_applied','complete_inventory')",
    ] {
        tx.execute_batch("SAVEPOINT damage")?;
        assert_eq!(tx.execute(damage, [])?, 1, "{damage}");
        assert_blocked(&tx, RELEASE);
        tx.execute_batch("ROLLBACK TO damage; RELEASE damage")?;
    }
    assert!(!tx.prepare("SELECT 1 FROM create_exits")?.exists([])?);
    tx.execute_batch(RELEASE)?;
    for change in [
        "UPDATE create_exits SET successor_epoch=10",
        "DELETE FROM create_exits",
        "INSERT OR REPLACE INTO create_exits VALUES ((11 << 32) | 44,1,11,10,'release')",
    ] {
        assert_blocked(&tx, change);
    }
    assert!(
        tx.prepare("SELECT 1 FROM create_exits WHERE attempt=1 AND successor_epoch=9")?
            .exists([])?
    );
    tx.rollback()?;
    assert!(!db.prepare("SELECT 1 FROM create_exits")?.exists([])?);
    Ok(())
}

const TOMBSTONE: &str =
    "UPDATE tasks SET released=1,revision=5,updated_seq=19 WHERE output_id=5;
     DELETE FROM claims WHERE output_id=5;
     UPDATE inventories SET status='cancelled';
     UPDATE event_cursor SET high_water=19;
     INSERT INTO events(seq,task_id,revision,control_version,kind,desired,creation,frozen,released,recorded_at)
     VALUES (19,(11 << 32) | 44,5,2,'released','removed','uncertain',0,1,119)";

#[test]
fn reopening_rejects_either_half_of_a_create_exit_without_the_other() -> Result<()> {
    for damage in [RELEASE, TOMBSTONE] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("profile.db");
        fixtures::v12_uncertain_create(&path)?;
        writer(&path, existing_mode())?.execute_batch(damage)?;
        assert!(
            matches!(writer(&path, existing_mode()), Err(StoreError::Corrupt)),
            "{damage}"
        );
    }
    Ok(())
}

#[test]
fn a_released_create_keeps_the_uncertain_result_and_retires_the_suspended_lookup() -> Result<()> {
    use ito_domain::{Attempt, Creation, TaskId};

    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    fixtures::v12_uncertain_create(&path)?.execute_batch(
        "UPDATE inventories SET status='suspended',lease=1;
         INSERT INTO evidence(execution_id,attempt,source,source_id,kind)
         VALUES ((11 << 32) | 44,1,'inventory',1,'no_progress')",
    )?;
    let mut db = writer(&path, existing_mode())?;
    let tx = db.transaction()?;
    tx.execute_batch(RELEASE)?;
    tx.execute_batch(TOMBSTONE)?;
    tx.commit()?;
    let task_id = TaskId::new((11 << 32) | 44).expect("removed task");
    let task = crate::projection::task(&db, task_id)?.expect("released task");
    assert!(task.is_released());
    assert_eq!(
        task.creation(),
        Creation::Uncertain(Attempt::new(1).expect("attempt"))
    );
    assert_eq!(
        (task.revision().get(), task.control_version().get()),
        (5, 2)
    );
    drop(db);
    let reopened = writer(&path, existing_mode())?;
    assert!(
        reopened.prepare(
            "SELECT 1 FROM committed_create_exits e JOIN inventories i USING(execution_id,attempt)
             WHERE e.execution_id=?1 AND e.purpose='release' AND i.status='cancelled'
               AND i.claimed=0 AND i.lease=1
               AND NOT EXISTS (SELECT 1 FROM claims WHERE execution_id=e.execution_id)
               AND NOT EXISTS (SELECT 1 FROM file_claims WHERE execution_id=e.execution_id)"
        )?.exists([task.execution().id.get()])?
    );
    assert_eq!(crate::projection::task(&reopened, task_id)?, Some(task));
    Ok(())
}

#[test]
fn reopening_rebuilds_the_release_even_after_the_last_event_is_pruned() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    fixtures::v12_uncertain_create(&path)?;
    let db = writer(&path, existing_mode())?;
    db.execute_batch(RELEASE)?;
    db.execute_batch(TOMBSTONE)?;
    db.execute_batch("DELETE FROM events")?;
    drop(db);
    writer(&path, existing_mode())?
        .execute_batch("UPDATE tasks SET revision=4 WHERE output_id=5")?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}
