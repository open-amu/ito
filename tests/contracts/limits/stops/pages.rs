//! Queue space limits a single reply. Only the stop's immutable membership
//! determines how many distinct lifetimes the driver must account for.

use super::*;
use ito_ports::control::{ControlStore, Pending, StopPageRequest};
use std::cell::RefCell;

struct PagedStop {
    session: Session,
    total: usize,
    action: Cell<Option<Action>>,
    requests: RefCell<Vec<StopPageRequest>>,
}

impl DriverSession for PagedStop {
    fn session(&self) -> Session {
        self.session
    }
}

fn page(action: Action, total: usize, offset: usize, count: usize) -> Report {
    Report {
        action,
        outcome: Outcome::Stopping {
            total,
            offset,
            children: children(offset, count, 1024),
        },
    }
}

impl ControlDriver for PagedStop {
    fn control(&self, action: Action, request: StopPageRequest) -> Report {
        assert_eq!(action.kind, ActionKind::Stop);
        assert_eq!(self.action.replace(Some(action)), None);
        assert_eq!(request.offset, 0);
        // Seal first. The next host step inspects this action even though
        // the dispatch reply contained no children.
        page(action, self.total, 0, 0)
    }

    fn inspect_control(&self, action: Action, request: StopPageRequest) -> Report {
        assert_eq!(self.action.get(), Some(action));
        self.requests.borrow_mut().push(request);
        let count = request.limit.min(self.total - request.offset);
        page(action, self.total, request.offset, count)
    }
}

fn removed(host: &Host) -> Binding {
    let client = host.client(1);
    let binding = active(host, client);
    let task = binding.attempt.execution.task;
    let version = host.snapshot(client.scope, task).control_version();
    host.service
        .submit(client.remove(2, task, version))
        .expect("remove");
    binding
}

#[test]
fn after_all_handles_close_each_drained_page_prompts_the_next_without_backoff() {
    let db = Database::temporary();
    let host = db.create();
    let binding = removed(&host);
    let task = binding.attempt.execution.task;
    let limit = host.scheduler.stop_child_limit();
    let total = 2 * limit + 1;
    let driver = PagedStop {
        session: host.session,
        total,
        action: Cell::new(None),
        requests: RefCell::new(Vec::new()),
    };
    let controls = host.controls(&driver);
    assert_eq!(controls.drive(binding), Ok(Progress::Paging));
    let action = driver.action.get().expect("one stop");
    for offset in (0..total).step_by(limit) {
        let mut members = children(offset, limit.min(total - offset), 0);
        for child in &mut members {
            child.closed = false;
            child.detached = false;
        }
        let outcome = Outcome::Stopping {
            total,
            offset,
            children: members,
        };
        let hint = if total - offset <= limit {
            Progress::Stopping
        } else {
            Progress::Paging
        };
        assert_eq!(controls.observe(Report { action, outcome }), Ok(hint));
    }

    // All three pages are now known. The next inspection sees closed handles.
    for (index, hint) in [Progress::Paging, Progress::Paging, Progress::Drained]
        .into_iter()
        .enumerate()
    {
        assert_eq!(host.recovery(&Offline).release(task), Ok(false));
        assert_eq!(controls.drive(binding), Ok(hint));
        assert_eq!(driver.requests.borrow()[index].offset, index * limit);
    }
    assert_eq!(driver.requests.borrow().len(), 3);
    assert_eq!(host.recovery(&Offline).release(task), Ok(true));
}

#[test]
fn each_inspection_uses_one_budgeted_page_of_the_same_sealed_inventory() {
    for (total, desktop) in [(162, false), (333, true), (4097, false)] {
        let db = Database::temporary();
        let host = db.create();
        let binding = removed(&host);
        let task = binding.attempt.execution.task;
        let budget = if desktop {
            host.scheduler.clone()
        } else {
            scheduler(2, 4096, 1)
        };
        let limit = budget.stop_child_limit();
        let driver = PagedStop {
            session: host.session,
            total,
            action: Cell::new(None),
            requests: RefCell::new(Vec::new()),
        };
        let controls = Controls::new(host.store.as_ref(), host.history, &driver, &budget);
        assert_eq!(controls.drive(binding), Ok(Progress::Paging));
        let action = driver.action.get().expect("one stop");
        for offset in (0..total).step_by(limit) {
            let facts = host
                .store
                .control_snapshot(host.history, binding)
                .expect("control");
            assert_eq!(facts.pending, Some(Pending::Inspect { action, offset }));
            assert_eq!(host.recovery(&Offline).release(task), Ok(false));
            let expected = if total - offset <= limit {
                Progress::Drained
            } else {
                Progress::Paging
            };
            assert_eq!(controls.drive(binding), Ok(expected));
            assert_eq!(budget.usage(), Ok(Capacity::default()));
        }
        let expected: Vec<_> = (0..total)
            .step_by(limit)
            .map(|offset| StopPageRequest { offset, limit })
            .collect();
        assert_eq!(*driver.requests.borrow(), expected);
        assert_eq!(controls.drive(binding), Ok(Progress::Idle));
        assert_eq!(host.recovery(&Offline).release(task), Ok(true));
        assert_eq!(db.totals().claims, 0);
    }
}

#[test]
fn the_original_probe_boundaries_leave_exactly_one_child_outstanding() {
    // These are the measured pre-pagination reply sizes. The live byte
    // budget includes the new request and reply fields and varies by ABI.
    for (total, first) in [(162, 161), (333, 332)] {
        let db = Database::temporary();
        let host = db.create();
        let binding = removed(&host);
        let task = binding.attempt.execution.task;
        let store = host.store.as_ref();
        let facts = store
            .control_snapshot(host.history, binding)
            .expect("facts");
        let proposal =
            ito_ports::control::Proposal::for_binding(&facts.task, binding).expect("stop");
        let action = store
            .begin_control(host.history, proposal)
            .expect("dispatch");
        let head = page(action, total, 0, first);
        assert_eq!(
            store.finish_control(host.history, action, head.clone()),
            Ok(Progress::Paging)
        );
        assert_eq!(
            store.record_control(host.history, head),
            Ok(Progress::Stopping)
        );
        let pending = store
            .control_snapshot(host.history, binding)
            .expect("tail")
            .pending;
        assert_eq!(
            pending,
            Some(Pending::Inspect {
                action,
                offset: first
            })
        );
        assert_eq!(host.recovery(&Offline).release(task), Ok(false));
        let tail = page(action, total, first, 1);
        assert_eq!(host.controls(&Offline).observe(tail), Ok(Progress::Drained));
        assert_eq!(host.recovery(&Offline).release(task), Ok(true));
    }
}
