//! An unsealed closure can authorize a new execution but cannot carry
//! the previous result, even with an intact bitmap and no new choice.

use super::*;
use crate::{checkpoint::tests::sealed_writer, projection};
use ito_domain::{Completion, Generation, InstanceEpoch, RetirementCompletion, Session};
use ito_ports::{
    checkpoint::{
        Capture, CheckpointDriver, DriverFormat, RecheckPage, RecheckScan, UnsealedWriter,
    },
    session::DriverSession,
    shutdown::{ShutdownDriver, StoppedWriter},
};

struct Closed(Binding);

impl DriverSession for Closed {
    fn session(&self) -> Session {
        self.0.attempt.execution.session
    }
}

impl CheckpointDriver for Closed {
    fn format(&self) -> &DriverFormat {
        unreachable!("closed")
    }

    fn capture(
        &self,
        _: History,
        _: Binding,
        _: &Selection,
        _: bool,
    ) -> std::result::Result<Capture, StoreFailure> {
        unreachable!("closed")
    }

    fn restart_cursor(
        &self,
        _: History,
        _: Binding,
        _: &Selection,
    ) -> std::result::Result<ito_ports::checkpoint::RecheckCursor, StoreFailure> {
        unreachable!("closed")
    }

    fn recheck(
        &self,
        _: History,
        _: Binding,
        _: &Selection,
        _: &RecheckScan,
    ) -> std::result::Result<RecheckPage, StoreFailure> {
        unreachable!("closed")
    }
}

impl ShutdownDriver for Closed {
    fn pause_for_shutdown(
        &self,
        _: History,
        _: Binding,
    ) -> std::result::Result<bool, StoreFailure> {
        unreachable!("closed")
    }

    fn retire_unsealed(
        &self,
        _: History,
        _: Binding,
    ) -> std::result::Result<Binding, StoreFailure> {
        Ok(self.0)
    }

    fn close_writer(
        &self,
        _: History,
        _: Binding,
    ) -> std::result::Result<StoppedWriter, StoreFailure> {
        unreachable!("unsealed")
    }
}

#[test]
fn an_unsealed_writer_must_drop_completion_before_transferring_the_claim() -> Result<()> {
    let (db, history, snapshot) = sealed_writer()?;
    let binding = snapshot.binding();
    let execution = binding.attempt.execution;
    let read = || projection::task(&db, execution.task)?.ok_or(StoreError::Corrupt);
    let before = read()?;
    assert_eq!(before.completion(), Some(Completion::WantedOnly));
    let manifest = files::load(&db, execution.id)?.expect("file group");
    let mut owner = execution;
    owner.id = restart::next_execution(&db, history)?;
    owner.generation = Generation::new(2).expect("generation");
    owner.session.epoch = InstanceEpoch::new(execution.session.epoch.get() + 1).expect("successor");
    let proof = RetirementProof::Unsealed(
        UnsealedWriter::verify(&Closed(binding), history, binding).expect("closed"),
    );
    let apply = |plan: &CommitPlan| {
        let tx = db.unchecked_transaction()?;
        retire(&tx, history, plan, &proof, &manifest)?;
        tx.commit()?;
        Ok(())
    };
    let plan = |carry| CommitPlan::retire(&before, owner, carry).expect("retirement");
    let retained = plan(RetirementCompletion::Preserve);
    assert_eq!(retained.next().completion(), before.completion());
    assert!(matches!(apply(&retained), Err(StoreError::InvalidPlan)));
    assert_eq!(read()?, before);
    assert!(
        db.prepare(
            "SELECT 1 FROM claims WHERE execution_id=?1
        AND NOT EXISTS (SELECT 1 FROM events WHERE kind='retire')"
        )?
        .exists([execution.id.get()])?
    );
    let dropped = plan(RetirementCompletion::Discard);
    apply(&dropped)?;
    assert_eq!(read()?, *dropped.next());
    assert_eq!(read()?.recorded_progress(), None);
    assert!(
        db.prepare(
            "SELECT 1 FROM claims WHERE execution_id=?1
        AND (SELECT count(*) FROM events WHERE kind='retire' AND completion IS NULL)=1
        AND (SELECT count(*) FROM checkpoints)=1"
        )?
        .exists([owner.id.get()])?
    );
    Ok(())
}
