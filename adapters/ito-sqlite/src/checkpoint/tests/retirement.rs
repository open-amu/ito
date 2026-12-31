//! Check the transaction below the independent closure proof. Neither
//! creating a session nor reconstructing one may manufacture a readback.

mod completion;
mod direct;
mod files;

use super::*;
use crate::{checkpoint, selection};
use ito_domain::{Attempt, CreateAttempt, Creation, SelectionStatus};

fn plan(f: &Fixture) -> Result<CommitPlan> {
    let task = f.task()?;
    let mut next = task.execution();
    next.id = restart::next_execution(&f.db, f.history)?;
    next.generation = Generation::new(next.generation.get() + 1).expect("next generation");
    next.session.epoch = InstanceEpoch::new(next.session.epoch.get() + 1).expect("new session");
    Ok(
        CommitPlan::retire(&task, next, ito_domain::RetirementCompletion::Preserve)
            .expect("retire"),
    )
}

fn retire(f: &Fixture) -> Result<Task> {
    let plan = plan(f)?;
    let tx = f.db.unchecked_transaction()?;
    commit::retire(&tx, &plan)?;
    tx.commit()?;
    let ready = f.task()?;
    assert_eq!(ready, *plan.next());
    assert_eq!(ready.creation(), Creation::Ready);
    assert!(ready.writers().bindings().next().is_none());
    assert!(ready.needs_full_recheck());
    assert_eq!(ready.checkpoint_serial(), None);
    assert!(
        f.db.prepare(
            "SELECT 1 FROM claims c JOIN executions x USING(execution_id)
           JOIN outbox o USING(execution_id) JOIN file_claims f USING(execution_id)
           WHERE x.active=1 AND o.kind='create' AND o.state='ready' AND o.last_attempt IS NULL
             AND c.execution_id=?1 AND NOT EXISTS (SELECT 1 FROM attempts WHERE execution_id=?1)",
        )?
        .exists([ready.execution().id.get()])?
    );
    checkpoint::validate(&f.db)?;
    checkpoint::validate_sources(&f.db)?;
    selection::validate(&f.db)?;
    assert!(matches!(
        commit::retire(&f.db, &plan),
        Err(StoreError::StalePlan)
    ));
    Ok(ready)
}

fn dispatch(f: &Fixture, ready: &Task) -> Result<Binding> {
    dispatch_with_identity(f, ready, None)
}

fn dispatch_with_identity(
    f: &Fixture,
    ready: &Task,
    content: Option<ito_ports::sources::ContentId>,
) -> Result<Binding> {
    let attempt = CreateAttempt {
        execution: ready.execution(),
        number: Attempt::new(1).expect("first attempt"),
    };
    let plan = CommitPlan::dispatch(ready, attempt).expect("dispatch");
    let manifest = crate::files::load(&f.db, ready.execution().id)?.expect("managed claim");
    commit::dispatch_files(&f.db, &plan, &manifest, content)?;
    assert_eq!(f.task()?, *plan.next());
    Ok(Binding {
        id: BindingId::new(ready.execution().id.get()).expect("new binding"),
        attempt,
    })
}

#[test]
fn an_exit_before_the_first_choice_keeps_the_base_group_without_fabricating_a_layout() -> Result<()>
{
    let (rows, _) = include_str!("../../control/tests/fixtures/pending_selection.sql")
        .split_once("INSERT INTO operations")
        .expect("unselected writer");
    let f = Fixture::setup(rows)?;
    f.db.execute_batch(
        "INSERT INTO operations VALUES(1,1,1,'create');
         UPDATE tasks SET revision=3,updated_seq=3;
         UPDATE event_cursor SET high_water=3,retained_after=3;",
    )?;
    let ready = retire(&f)?;
    assert_eq!(ready.selection(), None);
    assert!(checkpoint::file_progress(&f.db, f.history, &ready)?.is_empty());
    assert!(ready.can_select_before_dispatch());
    let binding = dispatch(&f, &ready)?;
    let uncertain = CommitPlan::uncertain(&f.task()?, binding.attempt).expect("lost create");
    commit::transition(&f.db, &uncertain, None)?;
    let ready = retire(&f)?;
    let binding = dispatch(&f, &ready)?;
    f.bind(binding)?;
    assert!(matches!(f.task()?.creation(), Creation::Bound(..)));
    assert_eq!(f.task()?.selection(), None);
    assert!(!f.db.prepare("SELECT 1 FROM content_layouts")?.exists([])?);
    assert!(!f.db.prepare("SELECT 1 FROM payloads")?.exists([])?);
    checkpoint::validate(&f.db)
}

#[test]
fn an_unsealed_retirement_is_pending_until_real_binding_and_priority_readback() -> Result<()> {
    let f = Fixture::running()?;
    let ready = retire(&f)?;
    assert!(matches!(
        ready.selection(),
        Some(SelectionStatus::Pending(_))
    ));
    assert!(ready.can_select_before_dispatch());
    assert!(
        !f.db
            .prepare("SELECT 1 FROM selections WHERE execution_id=?1")?
            .exists([ready.execution().id.get()])?
    );
    f.db.execute("DELETE FROM events", [])?;
    assert_eq!(f.task()?, ready);
    let binding = dispatch(&f, &ready)?;
    assert!(!f.task()?.can_select_before_dispatch());
    assert!(
        f.db.prepare(
            "SELECT 1 FROM content_layouts l JOIN selections s USING(execution_id)
         WHERE l.execution_id=?1 AND l.binding_id IS NULL AND s.operation_id IS NULL",
        )?
        .exists([ready.execution().id.get()])?
    );
    f.bind(binding)?;
    assert_eq!(f.task()?.selection(), ready.selection());
    f.confirm()?;
    assert!(f.task()?.confirmed_selection().is_some());
    assert_eq!(f.baseline()?, None);
    checkpoint::validate(&f.db)?;
    selection::validate(&f.db)?;
    Ok(())
}

#[test]
fn a_pending_replacement_transfers_both_file_claims_and_only_the_requested_choice() -> Result<()> {
    let f = Fixture::new()?;
    let sealed = f.seal(1)?;
    f.request_replacement()?;
    let prior = f.task()?;
    let ready = retire(&f)?;
    assert_eq!(ready.desired(), prior.desired());
    assert_eq!(ready.control_version(), prior.control_version());
    let fresh = ready.execution().id.get();
    assert!(
        f.db.prepare(
            "SELECT 1 FROM retirements r JOIN selection_members m
              ON m.execution_id=r.selection_execution AND m.selection_version=r.selection_version
         WHERE r.execution_id=?1 AND r.selection_version=2
           AND m.file_id=x'000000000000000c' AND r.meter_execution=4 AND r.meter_serial=?2
           AND (SELECT count(*) FROM payload_claims WHERE execution_id=?1)=2
           AND NOT EXISTS (SELECT 1 FROM bindings WHERE active=1)",
        )?
        .exists([fresh, sealed.serial().get()])?
    );
    assert!(f.db.execute("DELETE FROM checkpoints", []).is_err());
    assert!(
        f.db.execute("UPDATE retirements SET meter_serial=2", [])
            .is_err()
    );
    assert!(f.db.execute("DELETE FROM retirements", []).is_err());
    Ok(())
}

#[test]
fn retiring_during_a_fallback_recheck_keeps_the_named_meter_until_the_next_seal() -> Result<()> {
    let f = Fixture::running()?;
    let source = f.seal_verified(1, vec![false; 3])?;
    f.seal_verified(2, vec![true; 3])?;
    let digest: Vec<u8> =
        f.db.query_row("SELECT digest FROM checkpoints WHERE serial=2", [], |row| {
            row.get(0)
        })?;
    f.db.execute(
        "UPDATE checkpoints SET digest=zeroblob(32) WHERE serial=2",
        [],
    )?;
    let task = f.task()?;
    let group = scope::for_restart(&f.db, f.history, &task)?;
    assert_eq!(group.load(&f.db, f.history, &task)?, source);
    f.handoff(&source)?;
    f.confirm()?;
    assert_eq!(f.baseline()?.as_ref(), Some(source.stats()));
    let ready = retire(&f)?;
    assert_eq!(ready.completion(), None);
    f.bind(dispatch(&f, &ready)?)?;
    f.confirm()?;
    let prior = f.baseline().expect("meter from the retired fallback");
    assert_eq!(prior.as_ref(), Some(source.stats()));

    // The other slot cannot take over the meter even if repaired.
    f.db.execute("UPDATE checkpoints SET digest=?1 WHERE serial=2", [digest])?;
    assert_eq!(f.baseline()?.as_ref(), Some(source.stats()));
    let tx = f.db.unchecked_transaction()?;
    tx.execute(
        "UPDATE checkpoints SET digest=zeroblob(32) WHERE serial=1",
        [],
    )?;
    assert!(matches!(f.baseline(), Err(StoreError::Corrupt)));
    tx.rollback()?;
    let sealed = f.seal(1)?;
    assert_eq!(sealed.stats().downloaded_bytes(), 2);
    assert_eq!(
        f.task()?.completion(),
        Some(ito_domain::Completion::WantedOnly)
    );
    checkpoint::validate_sources(&f.db)
}

#[test]
fn repeated_unanswered_creates_never_forge_bindings_or_lose_the_original_meter() -> Result<()> {
    let f = Fixture::running()?;
    f.replace()?;
    let saved = f.seal_verified(1, vec![true; 3])?;
    assert_eq!(saved.selection().selection_version().get(), 2);
    let mut binding = f.grant(&saved)?;
    for _ in 0..2 {
        let uncertain = CommitPlan::uncertain(&f.task()?, binding.attempt).expect("lost answer");
        commit::transition(&f.db, &uncertain, None)?;
        let ready = retire(&f)?;
        assert_eq!(
            ready.completion(),
            Some(ito_domain::Completion::AllVerified)
        );
        assert_eq!(ready.confirmed_selection(), None);
        projection::completion::validate(&f.db)?;
        assert!(
            f.db.prepare(
                "SELECT 1 FROM retirements r JOIN inventories i ON i.execution_id=r.origin
             WHERE r.execution_id=?1 AND r.meter_execution=4 AND r.meter_serial=1
               AND i.status='cancelled' AND i.claimed=0",
            )?
            .exists([ready.execution().id.get()])?
        );
        binding = dispatch(&f, &ready)?;
    }
    f.bind(binding)?;
    f.confirm()?;
    assert_eq!(f.baseline()?.as_ref(), Some(saved.stats()));
    f.db.execute(
        "UPDATE checkpoints SET digest=zeroblob(32) WHERE execution_id=4",
        [],
    )?;
    assert!(matches!(f.baseline(), Err(StoreError::Corrupt)));
    Ok(())
}

#[test]
fn a_suppressed_retirement_row_or_payload_rolls_back_the_entire_transfer() -> Result<()> {
    for table in ["retirements", "payloads", "payload_claims", "outbox"] {
        let f = Fixture::running()?;
        let prior = f.task()?;
        let plan = plan(&f)?;
        f.db.execute_batch(&format!(
            "CREATE TEMP TRIGGER skip_transfer BEFORE INSERT ON {table}
             BEGIN SELECT RAISE(IGNORE); END;"
        ))?;
        let tx = f.db.unchecked_transaction()?;
        assert!(
            matches!(commit::retire(&tx, &plan), Err(StoreError::Corrupt)),
            "{table}"
        );
        tx.rollback()?;
        assert_eq!(f.task()?, prior);
        assert!(
            f.db.prepare(
                "SELECT 1 FROM claims WHERE execution_id=4
              AND EXISTS (SELECT 1 FROM bindings WHERE active=1)
              AND NOT EXISTS (SELECT 1 FROM retirements)
              AND (SELECT high_water FROM event_cursor)=5",
            )?
            .exists([])?
        );
    }
    Ok(())
}

#[test]
fn an_unsent_default_still_validates_the_retired_layout_before_dispatch() -> Result<()> {
    let f = Fixture::running()?;
    retire(&f)?;
    f.db.execute_batch(
        "DROP TRIGGER protect_content_layouts_update;
         UPDATE content_layouts SET layout=zeroblob(length(layout)) WHERE execution_id=4;",
    )?;
    assert!(matches!(
        checkpoint::validate(&f.db),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}

#[test]
fn an_incomplete_copy_of_the_default_selection_cannot_authorize_dispatch() -> Result<()> {
    for table in [
        "content_layouts",
        "selections",
        "selection_members",
        "selection_heads",
    ] {
        let f = Fixture::running()?;
        let ready = retire(&f)?;
        let tx = f.db.unchecked_transaction()?;
        tx.execute_batch(&format!(
            "CREATE TEMP TRIGGER skip_copy BEFORE INSERT ON {table}
             BEGIN SELECT RAISE(IGNORE); END;"
        ))?;
        assert!(
            matches!(dispatch(&f, &ready), Err(StoreError::Corrupt)),
            "{table}"
        );
        tx.rollback()?;
        assert_eq!(f.task()?, ready);
        let binding = dispatch(&f, &ready)?;
        f.bind(binding)?;
        f.confirm()?;
        assert_eq!(f.task()?.confirmed_selection(), ready.latest_selection());
    }
    Ok(())
}

#[test]
fn a_retired_completion_cannot_be_attached_to_an_explicit_version_one() -> Result<()> {
    let fixture = Fixture::running()?;
    let saved = fixture.seal(1)?;
    let ready = retire(&fixture)?;
    let owner = ready.execution().id.get();
    assert_eq!(
        ready.recorded_progress(),
        Some((saved.progress().expect("seal"), None))
    );
    let tx = fixture.db.unchecked_transaction()?;
    // Model an archive where a queued command took the inherited version
    // but the old result remained. The new layout alone cannot justify it.
    tx.execute("INSERT INTO operations VALUES(3,1,1,'select')", [])?;
    tx.execute(
        "INSERT INTO content_layouts SELECT ?1,NULL,manifest_id,layout FROM content_layouts
         WHERE execution_id=?2",
        [owner, saved.binding().attempt.execution.id.get()],
    )?;
    tx.execute("INSERT INTO selections VALUES(?1,8,1,3,1)", [owner])?;
    assert!(matches!(
        projection::completion::validate(&tx),
        Err(StoreError::Corrupt)
    ));
    assert!(
        tx.execute("UPDATE tasks SET completion='wanted_only'", [])
            .is_err()
    );
    tx.rollback()?;
    let binding = dispatch(&fixture, &ready)?;
    fixture.bind(binding)?;
    fixture.confirm()?;
    assert_eq!(fixture.task()?.completion(), ready.completion());
    projection::completion::validate(&fixture.db)
}
