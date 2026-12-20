//! A writer disproving a completed release must be stopped without taking
//! the replacement owner's claim. Reopening cannot forget this obligation.

use super::*;
use ito_domain::{NonExecution, NonExecutionProof};
use ito_ports::{
    driver::CreateEvidence,
    lifecycle::{Action, ActionKind, Child, LifecycleDriver, Outcome, Progress, Report},
};
use ito_runtime::lifecycle::drive;
use std::num::NonZeroU64;

struct Stop(Binding);

impl ito_ports::driver::DriverSession for Stop {
    fn session(&self) -> Session {
        self.0.attempt.execution.session
    }
}

impl LifecycleDriver for Stop {
    fn control(&self, action: Action) -> Report {
        assert_eq!(action.kind, ActionKind::Stop);
        assert_eq!(action.binding, self.0);
        Report {
            action,
            outcome: Outcome::Stopping(vec![Child {
                lifetime: self.0.id,
                native: NonZeroU64::MIN,
                stopped: true,
                closed: true,
                detached: true,
            }]),
        }
    }
    fn inspect_control(&self, _: Action) -> Report {
        panic!("no outstanding stop")
    }
}

#[test]
fn a_real_writer_after_release_blocks_the_successor_and_retains_its_own_stop() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let dispatcher = Dispatcher::new(host.store.clone(), host.history);
    let original = host
        .service
        .submit(client.create(1, 2, 3))
        .expect("accept")
        .task;
    let (sent, key) = host.dispatch(&host.snapshot(client.scope, original), 1);
    let lost = host.observe(&sent, CreateEvidence::OutcomeUnknown(key));
    let absent = host.observe(
        &lost,
        CreateEvidence::NotApplied(NonExecution {
            attempt: key,
            proof: NonExecutionProof::CompleteInventory,
        }),
    );
    host.service
        .submit(client.remove(2, original, absent.control_version()))
        .expect("remove");
    assert!(dispatcher.release(original).expect("release"));
    let new = host
        .service
        .submit(client.create(3, 4, 3))
        .expect("replacement")
        .task;
    let successor = host.snapshot(client.scope, new);
    let ready = CommitPlan::dispatch(&successor, attempt(successor.execution(), 1))
        .expect("old permission");
    let writer = live(key, 99, 3).binding;
    assert!(
        dispatcher
            .observe(CreateEvidence::Bound(writer))
            .expect("late writer")
    );
    let conflict = host.snapshot(client.scope, original);
    assert!(conflict.is_released() && conflict.is_frozen());
    assert_eq!(db.stops(), vec![99]);
    assert!(matches!(
        host.store.commit_transition(host.history, ready.clone()),
        Err(StoreError::RecoveryRequired)
    ));
    assert!(
        !dispatcher
            .verify_restore(&Survey(Some(inventory(&host))))
            .expect("still open")
    );
    host.close();

    let host = db.reopen();
    let dispatcher = Dispatcher::new(host.store.clone(), host.history);
    assert_eq!(host.snapshot(client.scope, original), conflict);
    assert_eq!(host.snapshot(client.scope, new), successor);
    assert_eq!(
        drive(host.store.as_ref(), host.history, writer, &Stop(writer)),
        Ok(Progress::Drained)
    );
    assert_eq!(db.totals().claims, 1);
    assert!(
        dispatcher
            .verify_restore(&Survey(Some(inventory(&host))))
            .expect("independent survey")
    );
    assert!(
        !dispatcher
            .observe(CreateEvidence::Bound(writer))
            .expect("duplicate")
    );
    host.store
        .commit_transition(host.history, ready)
        .expect("safe after stop and verification");
}
