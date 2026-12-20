//! Quarantine must not make one malformed reply block another writer's stop.

use std::{cell::RefCell, num::NonZeroU16};

use ito_domain::{Attempt, BindingId};
use ito_ports::{
    control::{Action, ActionKind, ControlDriver, Outcome, Report},
    session::DriverSession,
};

use super::*;

struct Conflicting {
    session: Session,
    stopped: RefCell<Vec<u64>>,
}

impl DriverSession for Conflicting {
    fn session(&self) -> Session {
        self.session
    }
}

impl CreateDriver for Conflicting {
    fn create(&self, _: CreateAttempt, _: Download) -> CreateEvidence {
        panic!("no new call permitted")
    }
    fn inventory(&self, mut key: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
        key.number = Attempt::new(222).expect("wrong delivery");
        Ok(writer(key, 41))
    }
}

impl ControlDriver for Conflicting {
    fn control(&self, mut action: Action, _: ito_ports::control::StopPageRequest) -> Report {
        assert_eq!(action.kind, ActionKind::Stop);
        self.stopped.borrow_mut().push(action.binding.id.get());
        if self.stopped.borrow().len() == 1 {
            action.binding.id = BindingId::new(88).expect("wrong lifetime");
        }
        Report {
            action,
            outcome: Outcome::Applied,
        }
    }

    fn inspect_control(&self, _: Action, _: ito_ports::control::StopPageRequest) -> Report {
        panic!("one step per binding")
    }
}

#[test]
fn inspection_and_stop_failures_leave_remaining_bindings_eligible_for_stop() {
    let (db, host, client, id) = setup();
    let (sent, attempt) = host.dispatch(&host.snapshot(client.scope, id), 1);
    let bound = host.observe(&sent, writer(attempt, 9));
    let isolated = host.observe(&bound, writer(attempt, 10));
    host.service
        .submit(client.remove(2, id, isolated.control_version()))
        .expect("remove");
    let driver = Conflicting {
        session: host.session,
        stopped: RefCell::new(vec![]),
    };
    let page = host
        .recovery(&driver)
        .recover_page(None, NonZeroU16::MIN)
        .expect("page");
    assert_eq!(
        page[0].state,
        Err(vec![
            WorkerError::UnmatchedEvidence,
            WorkerError::UnmatchedReply
        ])
    );
    let mut stopped = driver.stopped.into_inner();
    stopped.sort_unstable();
    assert_eq!(stopped, [9, 10]);
    let states: (i64, i64) = db
        .reader()
        .query_row(
            "SELECT count(*) FILTER (WHERE state='uncertain'),
                count(*) FILTER (WHERE state='stopping') FROM control_actions",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("one malformed stop and one delivered stop");
    assert_eq!(states, (1, 1));
    assert_eq!(db.totals().claims, 1);
}
