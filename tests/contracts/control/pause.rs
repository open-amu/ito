//! Each known lifetime needs its own confirmation, including after backup activation.

use super::*;
use ito_domain::{ControlEffect, NonExecution, NonExecutionProof};
use ito_ports::{
    control::{ActionKind, Progress},
    recovery::{LiveWriter, ProfileInventory, RecoveryStore},
};

fn acknowledge(host: &Host, binding: Binding, kind: ActionKind) {
    let driver = Driver {
        session: host.session,
        answer: |action: Action, poll: bool| {
            assert!(!poll);
            assert_eq!(action.kind, kind);
            assert_eq!(action.binding, binding);
            report(action, Outcome::Applied)
        },
    };
    assert_eq!(host.controls(&driver).drive(binding), Ok(Progress::Applied));
    assert_eq!(host.controls(&driver).drive(binding), Ok(Progress::Idle));
}

#[test]
fn quarantine_requires_every_writer_to_confirm_pause_even_after_another_discovery() {
    let (db, host, client, a) = setup();
    let id = a.attempt.execution.task;
    let b = Binding {
        id: BindingId::new(10).expect("second"),
        ..a
    };
    let c = Binding {
        id: BindingId::new(11).expect("third"),
        ..a
    };
    let frozen = host.observe(&host.snapshot(client.scope, id), CreateEvidence::Bound(b));
    host.service
        .submit(client.pause(2, id, frozen.control_version()))
        .expect("pause");
    let before = host.snapshot(client.scope, id);
    assert_eq!(before.binding_action(a), Some(ControlEffect::Pause));
    assert_eq!(before.binding_action(b), Some(ControlEffect::Pause));
    acknowledge(&host, b, ActionKind::Pause);
    let partial = host.snapshot(client.scope, id);
    assert!(!partial.writers().all_paused());
    assert_eq!(partial.binding_action(a), Some(ControlEffect::Pause));
    assert_eq!(partial.binding_action(b), None);
    assert_eq!(partial.revision().get(), before.revision().get() + 1);
    host.close();
    let host = db.reopen();
    assert_eq!(host.snapshot(client.scope, id), partial);
    acknowledge(&host, a, ActionKind::Pause);
    let paused = host.snapshot(client.scope, id);
    assert!(paused.writers().all_paused());
    assert_eq!(paused.control_version(), before.control_version());
    let newest = host.observe(&paused, CreateEvidence::Bound(c));
    assert!(!newest.writers().all_paused());
    assert_eq!(newest.binding_action(a), None);
    acknowledge(&host, c, ActionKind::Pause);
    assert!(host.snapshot(client.scope, id).writers().all_paused());
    host.service
        .submit(client.resume(3, id, newest.control_version()))
        .expect("resume intent");
    let blocked = host.snapshot(client.scope, id);
    for binding in [a, b, c] {
        assert_eq!(blocked.binding_action(binding), None);
    }
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM control_actions WHERE kind='pause'"
        ),
        3
    );
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM events WHERE kind='paused' AND paused=1"
        ),
        2
    );
}

#[test]
fn pausing_the_current_writer_cannot_hide_a_running_historical_writer() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let id = host
        .service
        .submit(client.create(1, 10, 20))
        .expect("create")
        .task;
    let (sent, first) = host.dispatch(&host.snapshot(client.scope, id), 1);
    let lost = host.observe(&sent, CreateEvidence::OutcomeUnknown(first));
    let ready = host.observe(
        &lost,
        CreateEvidence::NotApplied(NonExecution {
            attempt: first,
            proof: NonExecutionProof::CompleteInventory,
        }),
    );
    let (retry, second) = host.dispatch(&ready, 3);
    let a = Binding {
        attempt: first,
        id: BindingId::new(9).expect("old"),
    };
    let b = Binding {
        attempt: second,
        id: BindingId::new(10).expect("latest"),
    };
    let bound = host.observe(&retry, CreateEvidence::Bound(b));
    host.service
        .submit(client.pause(2, id, bound.control_version()))
        .expect("pause");
    acknowledge(&host, b, ActionKind::Pause);
    let paused = host.snapshot(client.scope, id);
    assert!(paused.writers().all_paused());
    let conflict = host.observe(&paused, CreateEvidence::Bound(a));
    assert_eq!(conflict.binding_action(a), Some(ControlEffect::Pause));
    assert!(!conflict.writers().all_paused());
    assert_eq!(conflict.binding_action(b), None);
    acknowledge(&host, a, ActionKind::Pause);
    let paused = host.snapshot(client.scope, id);
    assert!(paused.writers().all_paused());
    host.close();
    let host = db.reopen();
    assert_eq!(host.snapshot(client.scope, id), paused);
    remove(&host, client, b);
    assert_eq!(db.stops(), [9, 10]);
}

#[test]
fn a_backup_cannot_attest_to_current_pause_state_in_either_direction() {
    for backup_paused in [true, false] {
        let (_db, host, client, binding) = setup();
        let id = binding.attempt.execution.task;
        if backup_paused {
            host.service
                .submit(client.pause(2, id, host.snapshot(client.scope, id).control_version()))
                .expect("pause");
            acknowledge(&host, binding, ActionKind::Pause);
        }
        let before = host.snapshot(client.scope, id);
        let backup = Database::temporary();
        host.store.backup(&backup.path()).expect("backup");
        let (change, expected) = if backup_paused {
            (
                client.resume(3, id, before.control_version()),
                ActionKind::Resume,
            )
        } else {
            (
                client.pause(3, id, before.control_version()),
                ActionKind::Pause,
            )
        };
        host.service.submit(change).expect("change after backup");
        acknowledge(&host, binding, expected);
        let actual = host.snapshot(client.scope, id).writers().all_paused();
        assert_ne!(actual, backup_paused);
        host.close();
        let restored = backup.restore();
        let renewed = restored.client(1);
        let held = restored.snapshot(renewed.scope, id);
        assert!(!held.writers().all_paused());
        let survey = ProfileInventory {
            history: restored.history,
            sessions: vec![restored.session],
            writers: vec![LiveWriter {
                binding,
                output: before.download().output,
                paused: actual,
                payloads: ito_ports::recovery::PayloadCustody::Detached,
            }],
        };
        let watermark = restored
            .store
            .recovery_watermark(restored.history)
            .expect("barrier")
            .expect("hold");
        // Even a correct pause observation cannot account for payloads
        // installed after the backup. Require a new survey after fencing.
        let mut retaining = survey.clone();
        retaining.writers[0].payloads = ito_ports::recovery::PayloadCustody::Retained;
        assert_eq!(
            restored
                .store
                .verify_inventory(restored.history, watermark, retaining),
            Ok(false)
        );
        assert_eq!(restored.snapshot(renewed.scope, id), held);
        assert_eq!(
            restored
                .store
                .verify_inventory(restored.history, watermark, survey),
            Ok(true)
        );
        let verified = restored.snapshot(renewed.scope, id);
        assert_eq!(verified.writers().all_paused(), actual);
        assert_eq!(verified.desired(), before.desired());
        assert_eq!(
            verified.binding_action(binding),
            Some(if backup_paused {
                ActionKind::Pause
            } else {
                ActionKind::Resume
            })
        );
        restored.close();
        let host = backup.reopen_at(renewed.scope.epoch);
        assert_eq!(host.snapshot(renewed.scope, id), verified);
        acknowledge(
            &host,
            binding,
            verified
                .binding_action(binding)
                .expect("corrective control"),
        );
        assert_eq!(
            host.snapshot(renewed.scope, id).writers().all_paused(),
            backup_paused
        );
    }
}
