//! Verification clears one source of freezing, without rewriting other facts.

use super::*;
use ito_domain::{NonExecution, NonExecutionProof};
use ito_ports::driver::CreateEvidence;

#[test]
fn neither_same_attempt_nor_historical_conflicts_are_thawed_by_a_restore_survey() {
    for historical in [false, true] {
        let original = Database::temporary();
        let backup = Database::temporary();
        let host = original.create();
        let client = host.client(1);
        let id = host
            .service
            .submit(client.create(1, 2, 3))
            .expect("create")
            .task;
        let (sent, first) = host.dispatch(&host.snapshot(client.scope, id), 1);
        let (current, latest) = if historical {
            let lost = host.observe(&sent, CreateEvidence::OutcomeUnknown(first));
            let ready = host.observe(
                &lost,
                CreateEvidence::NotApplied(NonExecution {
                    attempt: first,
                    proof: NonExecutionProof::CompleteInventory,
                }),
            );
            host.dispatch(&ready, 2)
        } else {
            (sent, first)
        };
        let bound = host.observe(&current, writer(latest, 5));
        let conflict = host.observe(&bound, writer(first, 6));
        assert!(conflict.is_frozen());
        host.store.backup(&backup.path()).expect("backup");
        host.close();
        let host = backup.restore();
        let renewed = host.client(1);
        let dispatcher = Dispatcher::new(host.store.clone(), host.history);
        let mut verified = inventory(&host);
        verified
            .writers
            .extend([live(first, 6, 3), live(latest, 5, 3)]);
        let mut wrong = verified.clone();
        wrong.writers[1].output = OutputId::new(9).expect("wrong output");
        assert!(
            !dispatcher
                .verify_restore(&Survey(Some(wrong)))
                .expect("wrong output")
        );
        assert!(
            dispatcher
                .verify_restore(&Survey(Some(verified)))
                .expect("recognized writers")
        );
        let result = host.snapshot(renewed.scope, id);
        assert!(!result.frozen_after_restore());
        assert!(result.is_frozen());
        assert_eq!(result.creation(), conflict.creation());
        assert_eq!(
            result.writers().historical(),
            conflict.writers().historical()
        );
        assert_eq!(
            result.writers().quarantined(),
            conflict.writers().quarantined()
        );
        assert_eq!(result.revision().get(), conflict.revision().get() + 2);
        host.close();
        let host = backup.reopen_at(renewed.scope.epoch);
        assert_eq!(host.snapshot(renewed.scope, id), result);
    }
}

#[test]
fn a_failure_on_the_second_verification_rolls_back_the_barrier_and_every_revision() {
    let original = Database::temporary();
    let backup = Database::temporary();
    let host = original.create();
    let client = host.client(1);
    let a = host.service.submit(client.create(1, 2, 3)).expect("a").task;
    let b = host.service.submit(client.create(2, 2, 4)).expect("b").task;
    host.store.backup(&backup.path()).expect("backup");
    host.close();
    let host = backup.restore();
    let renewed = host.client(1);
    let dispatcher = Dispatcher::new(host.store.clone(), host.history);
    let connection = rusqlite::Connection::open(backup.path()).expect("fault injection");
    connection
        .execute_batch(&format!(
            "CREATE TRIGGER skip_verification BEFORE INSERT ON events
         WHEN NEW.kind='restore_verified' AND NEW.task_id={} BEGIN SELECT RAISE(IGNORE); END;",
            b.get()
        ))
        .expect("install");
    let before = backup.totals();
    assert_eq!(
        dispatcher.verify_restore(&Survey(Some(inventory(&host)))),
        Err(DeliveryError::Storage(StoreFailure::Corrupt))
    );
    for id in [a, b] {
        assert!(host.snapshot(renewed.scope, id).is_frozen());
    }
    assert_eq!(backup.totals(), before);
    assert!(
        host.store
            .recovery_watermark(host.history)
            .expect("closed")
            .is_some()
    );
    connection
        .execute_batch("DROP TRIGGER skip_verification")
        .expect("remove injection");
    assert!(
        dispatcher
            .verify_restore(&Survey(Some(inventory(&host))))
            .expect("retry")
    );
    let snapshot = host
        .store
        .delivery(host.history, a)
        .expect("ready")
        .expect("visible");
    let fresh = snapshot.next.expect("safe attempt");
    assert_eq!(fresh.get(), (host.history.epoch.get() << 32) + 1);
    let owner = snapshot.task.execution();
    let old = CommitPlan::dispatch(&snapshot.task, attempt(owner, 1)).expect("eligible task");
    assert!(host.store.commit_transition(host.history, old).is_err());
    let (sent, _) = host.dispatch(&snapshot.task, fresh.get());
    assert_eq!(host.snapshot(renewed.scope, a), sent);
}

#[test]
fn concurrent_verifiers_share_success_but_never_cross_storage_epochs() {
    let original = Database::temporary();
    let backup = Database::temporary();
    let host = original.create();
    host.service
        .submit(host.client(1).create(1, 2, 3))
        .expect("first");
    host.store.backup(&backup.path()).expect("backup");
    let previous = host.history;
    host.close();
    let host = backup.restore();
    let watermark = host
        .store
        .recovery_watermark(host.history)
        .expect("read")
        .expect("closed");
    let survey = inventory(&host);
    assert_eq!(
        host.store
            .verify_inventory(host.history, watermark, survey.clone()),
        Ok(true)
    );
    let after = backup.totals();
    assert_eq!(
        host.store
            .verify_inventory(host.history, watermark, survey.clone()),
        Ok(true)
    );
    assert_eq!(
        host.store.verify_inventory(
            host.history,
            watermark,
            ProfileInventory {
                history: previous,
                ..survey
            }
        ),
        Err(StoreFailure::WrongEpoch)
    );
    assert_eq!(backup.totals(), after);
}
