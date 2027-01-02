//! Apply checked internal transitions without running a driver.
use ito_domain::{Attempt, Binding, BindingId, CreateAttempt, Task};
use ito_engine::{plan_dispatch, reconcile_create};
use ito_ports::{
    delivery::{CreateEvidence, DeliveryStore},
    store::{Claim, Write},
};

use crate::Host;

impl Host {
    /// Commit dispatch and return the expected snapshot for a subsequent read.
    pub fn dispatch(&self, ready: &Task, number: u64) -> (Task, CreateAttempt) {
        let attempt = CreateAttempt {
            execution: ready.execution(),
            number: Attempt::new(number).expect("attempt"),
        };
        let plan = plan_dispatch(ready, attempt, Claim::held_by(ready), None).expect("eligible");
        let expected = plan.next().clone();
        self.store
            .commit_transition(self.history, plan)
            .expect("persist dispatch");
        (expected, attempt)
    }

    /// Submit a new piece of verified evidence.
    pub fn observe(&self, task: &Task, evidence: CreateEvidence) -> Task {
        let plan = reconcile_create(task, evidence)
            .expect("correlated")
            .expect("new evidence");
        let expected = plan.next().clone();
        let ticket = match plan.write() {
            Write::NotApplied(proof) => Some(
                self.store
                    .claim_inventory(self.history, proof.attempt)
                    .expect("claim inventory")
                    .expect("pending"),
            ),
            _ => None,
        };
        self.store
            .persist(self.history, plan, ticket)
            .expect("persist evidence");
        expected
    }
}

/// A confirmed writer for this delivery, with a nonzero binding lifetime.
pub fn writer(attempt: CreateAttempt, id: u64) -> CreateEvidence {
    CreateEvidence::Bound(Binding {
        attempt,
        id: BindingId::new(id).expect("binding"),
    })
}
