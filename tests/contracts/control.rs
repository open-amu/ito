//! Binding controls must survive changes of intent, process loss and native
//! ID reuse. All expectations use public ports or an independent reader.

#[path = "control/commit.rs"]
mod commit;
#[path = "control/conflicts.rs"]
mod conflicts;
#[path = "control/notifications.rs"]
mod notifications;
#[path = "control/ordering.rs"]
mod ordering;
#[path = "control/oversize.rs"]
mod oversize;
#[path = "control/pages.rs"]
mod pages;
#[path = "control/pause.rs"]
mod pause;
#[path = "control/races.rs"]
mod races;
#[path = "control/recovery.rs"]
mod recovery;
#[path = "control/stop_progress.rs"]
mod stop_progress;
#[path = "control/stopping.rs"]
mod stopping;
#[path = "control/stops.rs"]
mod stops;

use std::num::NonZeroU64;

use ito_contracts::{Client, Database, Host};
use ito_domain::{Binding, BindingId, Session};
use ito_ports::{
    acceptance::EngineService,
    control::{Action, Child, ControlDriver, ControlStore, Outcome, Proposal, Report},
    delivery::CreateEvidence,
};

fn setup() -> (Database, Host, Client, Binding) {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let receipt = host
        .service
        .submit(client.create(1, 10, 20))
        .expect("create");
    let (sent, attempt) = host.dispatch(&host.snapshot(client.scope, receipt.task), 1);
    let binding = Binding {
        attempt,
        id: BindingId::new(9).expect("lifetime"),
    };
    host.observe(&sent, CreateEvidence::Bound(binding));
    (db, host, client, binding)
}

fn remove(host: &Host, client: Client, binding: Binding) {
    let task = binding.attempt.execution.task;
    let version = host.snapshot(client.scope, task).control_version();
    host.service
        .submit(client.remove(4, task, version))
        .expect("remove");
}

fn start(host: &Host, binding: Binding) -> Action {
    let facts = host
        .store
        .control_snapshot(host.history, binding)
        .expect("read");
    let proposal = Proposal::for_binding(&facts.task, binding).expect("proposal");
    host.store
        .begin_control(host.history, proposal)
        .expect("committed")
}

fn complete(lifetime: u64, handle: u64) -> Child {
    Child {
        lifetime: BindingId::new(lifetime).expect("lifetime"),
        native: NonZeroU64::new(handle).expect("native"),
        stopped: true,
        closed: true,
        detached: true,
    }
}

fn page(total: usize, offset: usize, children: Vec<Child>) -> Outcome {
    Outcome::Stopping {
        total,
        offset,
        children,
    }
}

fn report(action: Action, outcome: Outcome) -> Report {
    Report { action, outcome }
}

struct Driver<F> {
    session: Session,
    answer: F,
}

impl<F> ito_ports::session::DriverSession for Driver<F> {
    fn session(&self) -> Session {
        self.session
    }
}

impl<F: Fn(Action, bool) -> Report> ControlDriver for Driver<F> {
    fn control(&self, action: Action, _: ito_ports::control::StopPageRequest) -> Report {
        (self.answer)(action, false)
    }
    fn inspect_control(&self, action: Action, _: ito_ports::control::StopPageRequest) -> Report {
        (self.answer)(action, true)
    }
}

fn count(db: &Database, sql: &str) -> u64 {
    db.reader()
        .query_row(sql, [], |row| row.get(0))
        .expect("independent read")
}
