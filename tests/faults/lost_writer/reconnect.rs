//! Dispatch is forbidden after a lost reply. Count real native lookups
//! and lose exactly the first result without advancing the test clock.

use super::*;
use ito_domain::{Download, Session};
use ito_ports::{
    acceptance::Scope,
    control::{Action, ActionKind, ControlDriver, Report, StopPageRequest},
    delivery::{CreateDriver, InventoryRetry},
    session::DriverSession,
};
use std::cell::Cell;

struct Reconnected<'a> {
    driver: &'a Libtorrent<WriteHandle>,
    binding: Binding,
    queries: Cell<u32>,
    stop: Cell<Option<Action>>,
}

impl DriverSession for Reconnected<'_> {
    fn session(&self) -> Session {
        self.driver.session()
    }
}

impl CreateDriver for Reconnected<'_> {
    fn create(&self, _: CreateAttempt, _: Download) -> CreateEvidence {
        panic!("duplicate create")
    }

    fn inventory(&self, attempt: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
        assert_eq!(attempt, self.binding.attempt);
        let answer = self.driver.inventory(attempt)?;
        assert_eq!(answer, CreateEvidence::Bound(self.binding));
        self.queries.set(self.queries.get() + 1);
        if self.queries.get() == 1 {
            // Also lose the first inspection reply to exercise early wakeup.
            return Err(InventoryRetry::Unavailable);
        }
        Ok(answer)
    }
}

impl ControlDriver for Reconnected<'_> {
    fn control(&self, action: Action, page: StopPageRequest) -> Report {
        assert_eq!(action.binding, self.binding);
        assert_eq!(action.kind, ActionKind::Stop);
        assert_eq!(self.stop.replace(Some(action)), None);
        self.driver.control(action, page)
    }

    fn inspect_control(&self, action: Action, page: StopPageRequest) -> Report {
        assert_eq!(self.stop.get(), Some(action));
        self.driver.inspect_control(action, page)
    }
}

pub(super) fn drain(
    driver: &Libtorrent<WriteHandle>,
    binding: Binding,
    host: &Host,
    scope: Scope,
    stalled: &Task,
    db: &Database,
) {
    let before = db.totals();
    let attempt = binding.attempt;
    let task = attempt.execution.task;
    let connected = Reconnected {
        driver,
        binding,
        queries: Cell::new(0),
        stop: Cell::new(None),
    };
    let delivery = host.delivery(&connected);
    assert_eq!(delivery.inventory(attempt), Ok(false));
    assert_eq!(connected.queries.get(), 1);
    assert_eq!(delivery.pending(task), Ok(vec![]));
    assert_eq!(&host.snapshot(scope, task), stalled);
    assert_eq!(db.totals(), before);
    delivery.resume_inventory(attempt).expect("reconnected");
    assert_eq!(delivery.pending(task), Ok(vec![attempt]));
    let final_step = wait(|| {
        let mut step = None;
        let page = host
            .recovery(&connected)
            .recover_page_with_progress(None, NonZeroU16::MIN, |writer, progress| {
                assert_eq!(writer, binding);
                assert_eq!(step.replace(progress), None);
            })
            .expect("inventory and stop");
        assert_eq!(
            page,
            [Recovered {
                task,
                state: Ok(RecoveryState::Retained)
            }]
        );
        let progress = step.expect("observed the original writer");
        (!matches!(
            progress,
            Progress::Uncertain | Progress::Stopping | Progress::Paging
        ))
        .then_some(progress)
    });
    assert_eq!(final_step, Progress::Drained);
    assert_eq!(connected.queries.get(), 2);
    assert_eq!(db.stops(), [binding.id.get()]);
    assert_eq!(driver.pump(binding), Err(DriverError::Closed));
    assert_eq!(delivery.pending(task), Ok(vec![]));
}
