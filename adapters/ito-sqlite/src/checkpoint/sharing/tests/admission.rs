//! A policy survives the writer, but the old grant does not. Admission
//! uses the task's last measured totals without granting a send.

use crate::{
    Result, StoreError,
    checkpoint::{restart, scope, sharing::Setting, tests::sealed_writer},
    commit, delivery, projection,
};
use ito_domain::{
    CheckpointSerial, Completion, Creation, Generation, InstanceEpoch, NonExecution,
    NonExecutionProof, RetirementCompletion, SharingCondition, SharingGoal, SharingPolicy::*,
};
use ito_ports::{
    checkpoint::{Capture, Checkpoint, MeterBaseline},
    delivery::DeliverySnapshot,
    store::{CommitPlan, History},
};
use rusqlite::Connection;

struct Writer {
    db: Connection,
    history: History,
    saved: Checkpoint,
}

impl Writer {
    fn configure(policy: ito_domain::SharingPolicy, verified: Vec<bool>) -> Result<Self> {
        let (db, history, previous) = sealed_writer()?;
        let binding = previous.binding();
        let task =
            projection::task(&db, binding.attempt.execution.task)?.ok_or(StoreError::Corrupt)?;
        let saved = Checkpoint::new(
            CheckpointSerial::new(2).expect("second serial"),
            binding,
            previous.selection().clone(),
            Capture {
                format: previous.format().clone(),
                verified,
                downloaded_bytes: 1,
                uploaded_bytes: 0,
                active_ms: 0,
                needs_recheck: false,
            },
            previous.baseline().clone(),
        )
        .expect("capture");
        let plan =
            CommitPlan::configure_sharing(&task, saved.clone(), policy.clone()).expect("configure");
        let tx = db.unchecked_transaction()?;
        scope::current(&tx, history, &task)?.save(&tx, history, &task, &saved)?;
        Setting::issue(history, &task, &saved, &policy, None).insert(&tx)?;
        commit::sharing(&tx, &plan)?;
        tx.commit()?;
        Ok(Self { db, history, saved })
    }

    fn drain(&self) -> Result<()> {
        let task = self.snapshot()?.task;
        let final_seal = Checkpoint::new(
            CheckpointSerial::new(3).expect("final serial"),
            self.saved.binding(),
            self.saved.selection().clone(),
            Capture {
                format: self.saved.format().clone(),
                verified: self.saved.verified().to_vec(),
                downloaded_bytes: 1,
                uploaded_bytes: 0,
                active_ms: 0,
                needs_recheck: false,
            },
            MeterBaseline::Drained(self.saved.stats().clone()),
        )
        .expect("final capture");
        let tx = self.db.unchecked_transaction()?;
        scope::current(&tx, self.history, &task)?.save(&tx, self.history, &task, &final_seal)?;
        commit::checkpoint(
            &tx,
            &CommitPlan::checkpoint(&task, final_seal).expect("seal"),
        )?;
        tx.commit()?;
        Ok(())
    }

    fn snapshot(&self) -> Result<DeliverySnapshot> {
        delivery::snapshot(
            &self.db,
            self.history,
            self.saved.binding().attempt.execution.task,
        )?
        .ok_or(StoreError::Corrupt)
    }

    fn successor(&self) -> Result<ito_domain::Execution> {
        let mut next = self.saved.binding().attempt.execution;
        next.id = restart::next_execution(&self.db, self.history)?;
        next.generation = Generation::new(2).expect("replacement");
        next.session.epoch = InstanceEpoch::new(next.session.epoch.get() + 1).expect("epoch");
        Ok(next)
    }
}

#[test]
fn only_an_unfinished_goal_for_a_matching_completed_selection_demands_a_new_writer() -> Result<()> {
    let goal = SharingGoal::CONTINUOUS;
    let met = SharingGoal::any(&[SharingCondition::WantedComplete]).expect("goal");
    let all = vec![true; 3];
    let selected = vec![true, false, false];
    for (policy, verified, expected) in [
        (Disabled, all.clone(), false),
        (DuringDownload(goal.clone()), all.clone(), false),
        (Seed(goal.clone()), all.clone(), true),
        (Seed(goal.clone()), selected.clone(), false),
        (Always(goal.clone()), selected, true),
        (Always(goal), vec![false; 3], false),
        (Always(met), all, false),
    ] {
        let writer = Writer::configure(policy.clone(), verified)?;
        let before = writer.snapshot()?;
        assert!(!before.sharing_due);
        let plan = CommitPlan::retire(
            &before.task,
            writer.successor()?,
            RetirementCompletion::Preserve,
        )
        .expect("retire");
        commit::retire(&writer.db, &plan)?;
        let ready = writer.snapshot()?;
        assert_eq!(ready.task, *plan.next());
        assert_eq!(ready.task.completion(), before.task.completion());
        assert_eq!(ready.sharing_due, expected, "{policy:?}");
    }
    Ok(())
}

#[test]
fn a_proven_absent_restart_can_still_need_sharing_on_the_original_seal() -> Result<()> {
    let writer = Writer::configure(Seed(SharingGoal::CONTINUOUS), vec![true; 3])?;
    let mut attempt = writer.saved.binding().attempt;
    attempt.execution = writer.successor()?;
    let grant =
        CommitPlan::restart(&writer.snapshot()?.task, &writer.saved, attempt).expect("restart");
    commit::restart(&writer.db, &grant)?;
    let uncertain = CommitPlan::uncertain(grant.next(), attempt).expect("unknown");
    commit::transition(&writer.db, &uncertain, None)?;
    let proof = NonExecution {
        attempt,
        proof: NonExecutionProof::CompleteInventory,
    };
    let absent = CommitPlan::not_applied(uncertain.next(), proof).expect("not applied");
    let ticket = projection::claim_inventory(&writer.db, attempt, 1)?.expect("inventory");
    commit::transition(&writer.db, &absent, Some(ticket))?;
    let ready = projection::task(&writer.db, attempt.execution.task)?.expect("task");
    assert_eq!(ready, *absent.next());
    assert_eq!(ready.creation(), Creation::Ready);
    assert_eq!(ready.completion(), Some(Completion::AllVerified));
    assert!(!ready.needs_full_recheck());
    assert_eq!(
        scope::waiting(&writer.db, writer.history, &ready)?.1,
        writer.saved
    );
    let retried = writer
        .snapshot()
        .expect("a retry uses the immutable restart source");
    assert_eq!(retried.task, ready);
    assert!(retried.sharing_due);
    Ok(())
}

#[test]
fn a_gap_after_the_last_sample_holds_a_ratio_but_keeps_absolute_upload_goals() -> Result<()> {
    let ratio = SharingGoal::any(&[SharingCondition::Ratio {
        uploaded: 1,
        downloaded: 1,
    }])
    .expect("ratio");
    let bytes = SharingGoal::any(&[SharingCondition::UploadedBytes(1)]).expect("absolute");
    for (goal, drained, due) in [
        (ratio.clone(), true, true),
        (ratio, false, false),
        (bytes, false, true),
    ] {
        let writer = Writer::configure(Seed(goal.clone()), vec![true; 3])?;
        assert_eq!(writer.saved.stats().ratio(), Some((0, 1)));
        if drained {
            writer.drain()?;
        }
        let before = writer.snapshot()?;
        let plan = CommitPlan::retire(
            &before.task,
            writer.successor()?,
            RetirementCompletion::Preserve,
        )
        .expect("retire");
        commit::retire(&writer.db, &plan)?;
        let ready = writer.snapshot()?;
        assert_eq!(ready.task, *plan.next());
        assert_eq!(ready.sharing_due, due, "{goal:?}, drained={drained}");
    }
    Ok(())
}
