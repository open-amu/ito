//! Lost priority replies remain tied to their retired binding. A later
//! writer with the same selection key still needs its own readback.

use super::{
    super::{DriverError, Trial},
    Cut,
    process::barrier,
};
use ito_contracts::Host;
use ito_domain::{Selection, SelectionStatus, Task};
use ito_ports::{
    control::{Action, ActionKind, ControlStore, Outcome, Pending, Progress, Report},
    store::Claim,
};

pub(super) fn pending(host: &Host, task: &Task) -> Option<Action> {
    let Some(SelectionStatus::Pending(key)) = task.selection() else {
        return None;
    };
    let binding = task.writers().bindings().next().expect("bound");
    let view = host
        .store
        .control_snapshot(host.history, binding)
        .expect("control");
    assert_eq!(view.claim, Claim::held_by(task));
    assert_eq!(view.task, *task);
    assert!(!view.retired && !view.recovery_required);
    match view.pending? {
        Pending::Inspect { action, offset } => {
            assert_eq!(offset, 0);
            assert_eq!(action.binding, binding);
            assert_eq!(action.kind, ActionKind::Select(key));
            Some(action)
        }
        Pending::Dispatching => panic!("a returned selection must allow inspection"),
    }
}

pub(super) fn interrupt(trial: &Trial<()>, cut: Cut) -> ! {
    let task = trial.task();
    assert!(task.rechecking());
    assert_eq!(task.checkpoint_serial(), None);
    assert!(matches!(
        task.selection(),
        Some(SelectionStatus::Pending(_))
    ));
    let (paused, sent) = match cut {
        Cut::Bound => {
            assert_eq!(trial.driver.pump(trial.binding), Err(DriverError::Pending));
            (false, false)
        }
        Cut::Paused => (true, false),
        Cut::Selecting => (true, true),
        Cut::Submitted | Cut::Verified => panic!("already confirmed"),
    };
    assert_eq!(task.writers().binding_paused(trial.binding), Some(paused));
    assert_eq!(pending(&trial.host, &task).is_some(), sent);
    assert_eq!(
        trial.driver.start_transfer(&task),
        Err(DriverError::Unauthorized)
    );
    barrier("rechecking");
    panic!("interrupted worker was not killed");
}

pub(super) fn late_reply(trial: &Trial<()>, choice: &Selection, action: Action) {
    let host = &trial.host;
    let before = trial.task();
    let fresh = pending(host, &before).expect("new inspection");
    assert_ne!(fresh.id, action.id);
    assert_ne!(fresh.binding, action.binding);
    assert_eq!(fresh.kind, action.kind);
    let enabled = choice
        .priorities(choice.manifest())
        .expect("confirmed priorities");
    let late = Report {
        action,
        outcome: Outcome::Selected { enabled },
    };
    assert_eq!(
        host.controls(&trial.driver).observe(late),
        Ok(Progress::Idle)
    );
    assert_eq!(trial.task(), before);
    assert_eq!(pending(host, &before), Some(fresh));
}
