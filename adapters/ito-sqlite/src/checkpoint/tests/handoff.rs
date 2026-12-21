//! A crash between the durable grant and its binding cannot free a single
//! payload. Even an unselected file keeps its original physical identity.

use super::*;
use crate::{checkpoint::validate, selection};
use ito_domain::{NonExecution, NonExecutionProof};

fn claims(f: &Fixture) -> Result<Vec<u64>> {
    let mut query =
        f.db.prepare("SELECT execution_id FROM payload_claims ORDER BY file_token")?;
    let owners = query.query_map([], |row| row.get(0))?;
    Ok(owners.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn retire_attempt(f: &Fixture, binding: Binding) -> Result<()> {
    let attempt = binding.attempt;
    let uncertain = CommitPlan::uncertain(&f.task()?, attempt).expect("interrupted");
    commit::transition(&f.db, &uncertain, None)?;
    let proof = NonExecution {
        attempt,
        proof: NonExecutionProof::CompleteInventory,
    };
    let absent = CommitPlan::not_applied(&f.task()?, proof).expect("not applied");
    let ticket = projection::claim_inventory(&f.db, attempt, 1)?.expect("inventory");
    commit::transition(&f.db, &absent, Some(ticket))
}

#[test]
fn the_grant_alone_transfers_selected_and_excluded_claims_before_a_binding_exists() -> Result<()> {
    let f = Fixture::new()?;
    f.replace()?;
    let captured = f.seal(1)?;
    assert_eq!(captured.selection().files().len(), 1);
    assert_eq!(claims(&f)?, [4, 4]);
    let binding = f.grant(&captured)?;
    let fresh = binding.attempt.execution.id.get();
    assert_eq!(claims(&f)?, [fresh, fresh]);
    assert!(
        !f.db
            .prepare("SELECT 1 FROM content_layouts WHERE execution_id=?1")?
            .exists([fresh])?
    );
    let unexpected = f.db.execute(
        "INSERT INTO payloads VALUES(?1,x'000000000000000d',x'00000000000000000000000000000009')",
        [fresh],
    );
    assert!(unexpected.is_err());
    validate(&f.db)?;
    selection::validate(&f.db)?;
    assert!(matches!(
        scope::waiting(&f.db, f.history, &f.task()?),
        Err(StoreError::StalePlan)
    ));
    f.bind(binding)?;
    assert_eq!(claims(&f)?, [fresh, fresh]);
    f.confirm()?;
    validate(&f.db)?;
    selection::validate(&f.db)?;
    Ok(())
}

#[test]
fn an_unbound_restart_blocks_another_tasks_auxiliary_from_taking_an_excluded_file() -> Result<()> {
    let f = Fixture::new()?;
    f.replace()?;
    let captured = f.seal(1)?;
    f.grant(&captured)?;
    f.db.execute_batch(
        "INSERT INTO tasks(task_id,source_id,output_id,desired,control_version,revision,updated_seq)
         VALUES(20,22,23,'run',1,1,21);
         INSERT INTO executions VALUES(24,20,1,25,26,1);
         INSERT INTO claims VALUES(23,20,24);
         INSERT INTO file_manifests VALUES(24,x'00000000000000000000000000000001',x'00000000000000000000000000000006',1);
         INSERT INTO artifacts VALUES(24,0,'aux','aux','boundary',x'00000000000000000000000000000004');"
    )?;
    let claim = "INSERT INTO file_claims SELECT execution_id,ordinal,file_token,container_token
                 FROM artifacts JOIN file_manifests USING(execution_id) WHERE execution_id=24";
    let denied =
        f.db.execute(claim, [])
            .expect_err("must still own the token");
    assert!(denied.to_string().contains("overlapping auxiliary"));
    Ok(())
}

#[test]
fn repeated_proven_non_execution_retains_the_same_tokens_until_the_actual_binding() -> Result<()> {
    let f = Fixture::new()?;
    f.replace()?;
    let captured = f.seal(1)?;
    let prior = f.task()?;
    let size = scope::size(&f.db, f.history, &prior)?;
    assert_eq!(
        size.slot_count,
        captured.selection().manifest().slot_count()
    );
    let mut binding = f.grant(&captured)?;
    assert!(matches!(
        scope::size(&f.db, f.history, &prior),
        Err(StoreError::StalePlan)
    ));
    let fresh = binding.attempt.execution.id.get();
    for number in 2..=3 {
        retire_attempt(&f, binding)?;
        let current = f.task()?;
        let (group, saved) = scope::waiting(&f.db, f.history, &current)?;
        assert_eq!(size.target_count, group.base.artifacts.len());
        assert_eq!(scope::size(&f.db, f.history, &current)?, size);
        let retry = CommitPlan::retry_restart(&current, &saved).expect("retry");
        commit::restart(&f.db, &retry)?;
        binding.attempt.number = ito_domain::Attempt::new(number).expect("new attempt");
        assert_eq!(f.task()?, *retry.next());
        assert_eq!(claims(&f)?, [fresh, fresh]);
        validate(&f.db)?;
    }
    f.bind(binding)?;
    f.confirm()?;
    assert_eq!(f.baseline()?.as_ref(), Some(captured.stats()));
    assert_eq!(claims(&f)?, [fresh, fresh]);
    Ok(())
}

#[test]
fn even_a_silent_partial_copy_rolls_back_to_the_original_owner() -> Result<()> {
    for table in ["payloads", "payload_claims"] {
        let f = Fixture::new()?;
        f.replace()?;
        let captured = f.seal(1)?;
        let before = f.task()?;
        f.db.execute_batch(&format!(
            "CREATE TEMP TRIGGER suppress_copy BEFORE INSERT ON {table}
             WHEN NEW.file_token=x'00000000000000000000000000000004'
             BEGIN SELECT RAISE(IGNORE); END;"
        ))?;
        let tx = f.db.unchecked_transaction()?;
        assert!(
            matches!(f.grant(&captured), Err(StoreError::Corrupt)),
            "{table}"
        );
        tx.rollback()?;
        assert_eq!(f.task()?, before);
        assert_eq!(claims(&f)?, [4, 4]);
        assert!(!f.db.prepare("SELECT 1 FROM restarts")?.exists([])?);
        validate(&f.db)?;
    }
    Ok(())
}

#[test]
fn a_negative_delivery_proof_allows_only_the_same_checkpoint_and_complete_group() -> Result<()> {
    let f = Fixture::new()?;
    f.replace()?;
    let captured = f.seal(1)?;
    let old = f.task()?;
    let binding = f.grant(&captured)?;
    retire_attempt(&f, binding)?;
    let current = f.task()?;
    let (source, receipt) = scope::waiting(&f.db, f.history, &current)?;
    assert_eq!(receipt, captured);
    assert_eq!(&source.choice, captured.selection());
    assert_eq!(source.binding, captured.binding());
    assert_eq!(source.payloads.len(), 1);
    assert!(matches!(
        scope::waiting(&f.db, f.history, &old),
        Err(StoreError::StalePlan)
    ));
    let tx = f.db.unchecked_transaction()?;
    f.db.execute("UPDATE checkpoints SET digest=zeroblob(32)", [])?;
    assert!(matches!(
        scope::waiting(&f.db, f.history, &current),
        Err(StoreError::Corrupt)
    ));
    tx.rollback()?;
    // Drop the excluded payload. Neither the current selection nor its
    // sealed digest contains this other file, so the mapping check matters.
    f.db.execute(
        "DELETE FROM payload_claims WHERE file_token=x'00000000000000000000000000000004'",
        [],
    )?;
    assert!(matches!(
        scope::waiting(&f.db, f.history, &current),
        Err(StoreError::Corrupt)
    ));
    assert!(matches!(
        selection::validate(&f.db),
        Err(StoreError::Corrupt)
    ));
    f.db.execute_batch(
        "DROP TRIGGER protect_payloads_delete;
         DELETE FROM payloads WHERE execution_id!=4 AND file_token=x'00000000000000000000000000000004';",
    )?;
    assert!(matches!(
        scope::waiting(&f.db, f.history, &current),
        Err(StoreError::Corrupt)
    ));
    assert!(matches!(validate(&f.db), Err(StoreError::Corrupt)));
    Ok(())
}
