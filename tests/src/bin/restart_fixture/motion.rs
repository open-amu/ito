//! The native writer lives in the parent. Never report a successful motion
//! until that writer has independently read back the requested state.

use super::send;
use ito_contracts::{Host, fake};
use ito_domain::{Binding, Session};
use ito_ports::{
    acceptance::EngineService,
    control::{
        Action, ActionKind, ControlDriver, ControlStore, Outcome, Pending, Progress, Report,
        StopPageRequest,
    },
    session::DriverSession,
    store::StoreFailure,
};
use ito_runtime::WorkerError;
use std::{cell::Cell, io, path::Path};

fn receive() -> String {
    io::stdin()
        .lines()
        .next()
        .expect("command")
        .expect("parent")
}

struct Motion {
    binding: Binding,
    sent: Cell<Option<Action>>,
}

impl DriverSession for Motion {
    fn session(&self) -> Session {
        self.binding.attempt.execution.session
    }
}

impl ControlDriver for Motion {
    fn control(&self, action: Action, _: StopPageRequest) -> Report {
        assert_eq!(action.binding, self.binding);
        assert!(action.legacy_stop_attempt.is_none());
        assert_eq!(self.sent.replace(Some(action)), None);
        let kind = match action.kind {
            ActionKind::Pause => "pause",
            ActionKind::Resume => "resume",
            ActionKind::Select(_) | ActionKind::Stop => panic!("unexpected control"),
        };
        send(&format!(
            "{} {} {} {} {} {}",
            kind,
            fake::key(action.binding.attempt),
            action.binding.id.get(),
            action.history.profile.get(),
            action.history.epoch.get(),
            action.id
        ));
        assert_eq!(receive(), "applied");
        Report {
            action,
            outcome: Outcome::Applied,
        }
    }

    fn inspect_control(&self, _: Action, _: StopPageRequest) -> Report {
        panic!("lookup belongs to the next host")
    }
}

pub(super) fn run(path: &Path) {
    let host = Host::attach(path);
    let input = receive();
    let (task, auth) = input.split_once(' ').expect("task and grant");
    let client = super::engine::client(&host, auth);
    let id = ito_domain::TaskId::new(task.parse().expect("id")).expect("task");
    let initial = host.snapshot(client.scope, id);
    let binding = initial.writers().bindings().next().expect("live binding");
    let driver = Motion {
        binding,
        sent: Cell::new(None),
    };
    let controls = host.controls(&driver);
    let paused = host
        .service
        .submit(client.pause(3, id, initial.control_version()))
        .expect("pause");
    assert_eq!(controls.drive(binding), Ok(Progress::Applied));
    assert_eq!(driver.sent.take().expect("sent").kind, ActionKind::Pause);
    assert!(host.snapshot(client.scope, id).writers().all_paused());

    let resumed = host
        .service
        .submit(client.resume(4, id, paused.control_version))
        .expect("resume");
    let result = controls.drive(binding);
    let action = driver.sent.get().expect("resume reached the writer");
    assert_eq!(action.kind, ActionKind::Resume);
    let retry = Err(WorkerError::RetryInspection {
        action,
        cause: StoreFailure::Unavailable,
    });
    assert_eq!(result, retry);
    assert_eq!(controls.retry_inspection(action), retry);
    let current = host
        .store
        .control_snapshot(host.history, binding)
        .expect("durable state");
    assert_eq!(current.pending, Some(Pending::Dispatching));
    host.store.revoke(client.scope.principal).expect("revoke");
    send(&format!(
        "revoked {} {}",
        paused.operation.get(),
        resumed.operation.get()
    ));
    assert!(io::stdin().lines().next().is_none());
}
