//! The store queue must never retain driver capacity beyond its reservation.

use super::report::{bounded, fit};
use crate::{
    WorkerError,
    files::ENVELOPE_TOKENS,
    scheduler::{Capacity, Limits, Scheduler},
};
use ito_domain::{
    Attempt, Binding, BindingId, CreateAttempt, Execution, ExecutionId, Generation, InstanceEpoch,
    InstanceId, ManifestId, SelectionKey, SelectionVersion, Session, TaskId,
};
use ito_ports::{
    control::{Action, ActionKind, Child, Outcome, Report},
    store::{History, ProfileId, StoreEpoch, StoreFailure},
};
use std::num::NonZeroU64;

#[test]
fn fitting_a_stop_discards_only_unused_capacity_and_never_truncates_a_child() {
    let child = Child {
        lifetime: BindingId::new(1).expect("lifetime"),
        native: NonZeroU64::MIN,
        stopped: true,
        closed: false,
        detached: false,
    };
    let mut children = Vec::with_capacity(1024);
    children.push(child);
    assert!(fit(&mut children, 1));
    assert_eq!(children.capacity(), 1);
    assert_eq!(children, [child]);

    let other = Child {
        lifetime: BindingId::new(2).expect("second"),
        ..child
    };
    children.push(other);
    assert!(!fit(&mut children, 1));
    assert_eq!(children, [child, other]);
}

fn action() -> Action {
    let execution = Execution {
        task: TaskId::new(1).expect("task"),
        id: ExecutionId::new(2).expect("execution"),
        generation: Generation::new(1).expect("generation"),
        session: Session {
            instance: InstanceId::new(3).expect("instance"),
            epoch: InstanceEpoch::new(4).expect("session"),
        },
    };
    Action {
        history: History {
            profile: ProfileId::new(5).expect("profile"),
            epoch: StoreEpoch::new(6).expect("history"),
        },
        binding: Binding {
            attempt: CreateAttempt {
                execution,
                number: Attempt::new(1).expect("attempt"),
            },
            id: BindingId::new(7).expect("binding"),
        },
        id: NonZeroU64::MIN,
        kind: ActionKind::Select(SelectionKey {
            manifest_id: ManifestId::new(8).expect("manifest"),
            selection_version: SelectionVersion::INITIAL,
        }),
        legacy_stop_attempt: None,
    }
}

#[test]
fn a_complete_readback_fits_independently_of_stop_pages_and_spare_capacity() {
    let scheduler = Scheduler::default();
    let action = action();
    let readback = |count| {
        let mut enabled = Vec::with_capacity(ENVELOPE_TOKENS * 2);
        enabled.resize(count, false);
        enabled[count - 1] = true;
        Report {
            action,
            outcome: Outcome::Selected { enabled },
        }
    };
    for count in [1, ENVELOPE_TOKENS - 1, ENVELOPE_TOKENS] {
        let reply = bounded(&scheduler, Some(action), readback(count), ENVELOPE_TOKENS)
            .expect("complete readback");
        let Outcome::Selected { enabled } = reply.outcome else {
            panic!("readback must retain its shape");
        };
        assert_eq!(enabled.len(), count);
        assert_eq!(enabled.capacity(), count);
        assert!(enabled[count - 1]);
    }
    assert_eq!(
        bounded(
            &scheduler,
            Some(action),
            readback(ENVELOPE_TOKENS + 1),
            ENVELOPE_TOKENS
        ),
        Err(WorkerError::SelectionReportTooLarge {
            action: Box::new(action),
            actual: ENVELOPE_TOKENS + 1,
            limit: ENVELOPE_TOKENS,
        }),
    );
    let foreign = Action {
        kind: ActionKind::Pause,
        ..action
    };
    let wrong = Report {
        action: foreign,
        ..readback(ENVELOPE_TOKENS)
    };
    // An unsolicited observation prepaid for its actual shape even though
    // storage will quarantine it. A pause call paid for a smaller envelope.
    assert_eq!(
        bounded(&scheduler, None, wrong.clone(), ENVELOPE_TOKENS),
        Ok(wrong.clone())
    );
    assert_eq!(
        bounded(&scheduler, Some(foreign), wrong, ENVELOPE_TOKENS),
        Err(WorkerError::SelectionReportTooLarge {
            action: Box::new(foreign),
            actual: ENVELOPE_TOKENS,
            limit: scheduler.unexpected_slot_limit(),
        }),
    );
}

#[test]
fn small_selection_lookup_and_notification_fit_beside_an_ordinary_request() {
    let scheduler = Scheduler::default();
    let _held = scheduler.ordinary(2 << 20).expect("other task");
    let _query = scheduler.inspection(action(), 1).expect("one priority");
    let _reply = scheduler.notification(Some(1)).expect("one priority");
}

#[test]
fn a_selection_prepays_for_pins_once_but_lookups_and_notifications_only_need_the_readback() {
    let scheduler = Scheduler::default();
    let action = action();
    let instance = action.binding.attempt.execution.session.instance;
    let query = scheduler
        .inspection(action, ENVELOPE_TOKENS)
        .expect("lookup");
    let reply = scheduler.usage().expect("lookup budget");
    assert!(reply.bytes > ENVELOPE_TOKENS);
    drop(query);
    let notification = scheduler
        .notification(Some(ENVELOPE_TOKENS))
        .expect("notification");
    assert_eq!(scheduler.usage(), Ok(reply));
    drop(notification);
    let send = scheduler
        .control(instance, action.kind, ENVELOPE_TOKENS)
        .expect("dispatch");
    let bytes = scheduler.usage().expect("send budget").bytes;
    assert_eq!(
        bytes,
        reply.bytes + crate::files::selection_bytes(ENVELOPE_TOKENS).expect("files")
    );
    drop(send);
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));

    let budget = |ordinary| {
        Scheduler::new(
            Limits::new(
                Capacity {
                    messages: 3,
                    bytes: ordinary + 4096,
                },
                Capacity {
                    messages: 1,
                    bytes: 4096,
                },
                2,
            )
            .expect("profile"),
        )
    };
    let small = budget(bytes - 1);
    assert!(matches!(
        small.control(instance, action.kind, ENVELOPE_TOKENS),
        Err(StoreFailure::OutOfRange)
    ));
    assert_eq!(small.usage(), Ok(Capacity::default()));
    let exact = budget(bytes);
    let first = exact
        .control(instance, action.kind, ENVELOPE_TOKENS)
        .expect("exact fit");
    assert!(matches!(
        exact.control(instance, action.kind, ENVELOPE_TOKENS),
        Err(StoreFailure::Busy)
    ));
    drop(first);
    assert_eq!(exact.usage(), Ok(Capacity::default()));
}
