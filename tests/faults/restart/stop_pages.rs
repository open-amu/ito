//! A killed host leaves both missing slots and unfinished children behind.
//! Only inspection of the original action can discharge either obligation.

use std::{cell::Cell, num::NonZeroU64};

use ito_contracts::Offline;
use ito_domain::Session;
use ito_ports::{
    control::{
        Action, ActionKind, Child, ControlDriver, ControlStore, Outcome, Pending, Progress, Report,
        StopPageRequest,
    },
    session::DriverSession,
};

use super::*;

struct Inspection {
    original: Action,
    calls: Cell<usize>,
}

impl DriverSession for Inspection {
    fn session(&self) -> Session {
        self.original.binding.attempt.execution.session
    }
}

impl ControlDriver for Inspection {
    fn control(&self, _: Action, _: StopPageRequest) -> Report {
        panic!("the previous host already sent this stop")
    }

    fn inspect_control(&self, action: Action, page: StopPageRequest) -> Report {
        assert_eq!(action, self.original);
        let call = self.calls.get();
        assert_eq!(page.offset, [1, 0][call]);
        assert!(page.limit > 0);
        self.calls.set(call + 1);
        let lifetime = [2, 1][call];
        Report {
            action,
            outcome: Outcome::Stopping {
                total: 2,
                offset: page.offset,
                children: vec![Child {
                    lifetime: BindingId::new(lifetime).expect("child"),
                    native: NonZeroU64::new(lifetime).expect("native handle"),
                    stopped: true,
                    closed: true,
                    detached: true,
                }],
            },
        }
    }
}

#[test]
fn a_killed_host_resumes_the_same_stop_at_the_gap_then_checks_unfinished_children() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let receipt = host
        .service
        .submit(client.create(1, 10, 20))
        .expect("create");
    let task = receipt.task;
    let (sent, attempt) = host.dispatch(&host.snapshot(client.scope, task), 1);
    let binding = Binding {
        attempt,
        id: BindingId::new(90).expect("writer"),
    };
    let bound = host.observe(&sent, CreateEvidence::Bound(binding));
    host.service
        .submit(client.remove(2, task, bound.control_version()))
        .expect("remove");
    let removed = host.snapshot(client.scope, task);
    let history = host.history;
    host.close();

    let mut peer = Peer::start("stop-pages", &db.path());
    let issued = peer.request(&format!("{} {}", fake::key(attempt), binding.id.get()));
    let original = Action {
        history,
        binding,
        id: issued.parse().expect("stop ID"),
        kind: ActionKind::Stop,
        legacy_stop_attempt: None,
    };
    let counts = || {
        db.reader()
            .query_row(
                "SELECT (SELECT count(*) FROM control_actions WHERE kind='stop'),
                        (SELECT count(*) FROM control_children),
                        (SELECT count(*) FROM control_children WHERE detached=1)",
                [],
                |row| {
                    Ok((
                        row.get::<_, u64>(0)?,
                        row.get::<_, u64>(1)?,
                        row.get::<_, u64>(2)?,
                    ))
                },
            )
            .expect("independent stop counts")
    };
    assert_eq!(counts(), (1, 1, 0));
    peer.crash();

    let host = db.reopen_after_kill();
    let driver = Inspection {
        original,
        calls: Cell::new(0),
    };
    let worker = host.controls(&driver);
    for (offset, progress) in [(1, Progress::Stopping), (0, Progress::Drained)] {
        let facts = host
            .store
            .control_snapshot(history, binding)
            .expect("open stop");
        assert_eq!(
            facts.pending,
            Some(Pending::Inspect {
                action: original,
                offset
            })
        );
        assert_eq!(host.snapshot(client.scope, task), removed);
        assert_eq!(host.recovery(&Offline).release(task), Ok(false));
        assert_eq!(db.totals().claims, 1);
        assert_eq!(worker.drive(binding), Ok(progress));
    }
    assert_eq!(worker.drive(binding), Ok(Progress::Idle));
    assert_eq!(driver.calls.get(), 2);
    assert_eq!(counts(), (1, 2, 2));
    assert_eq!(host.recovery(&Offline).release(task), Ok(true));
    assert_eq!(db.totals().claims, 0);
    assert!(host.snapshot(client.scope, task).is_released());
}
