//! Retain the exact closed child ledger across stop-page replays.

#[path = "stop/interrupted.rs"]
mod interrupted;

use super::*;
use ito_domain::BindingId;
use ito_ports::{
    control::{ControlDriver, ControlStore, Outcome, Pending, Proposal, StopPageRequest},
    delivery::{CreateDriver, CreateEvidence},
};

#[test]
fn a_closed_inventory_preserves_retired_groups_and_missing_pages_across_host_restart() {
    let mut t = Trial::new(pieces::metadata(), 64);
    let original = t.choose(&[file(1)]);
    let stale = t.accept(2, original.clone());
    let next = original
        .replace(
            original.manifest_id(),
            original.selection_version(),
            &[file(2), file(3)],
        )
        .expect("replace");
    let task = t.accept(3, next);
    let id = task.execution().task;
    assert_eq!(
        t.driver.submit_piece(&stale, 0, pieces::first()),
        Err(DriverError::Unauthorized)
    );
    assert_eq!(
        t.driver.inventory(t.binding.attempt),
        Ok(CreateEvidence::Bound(t.binding))
    );
    let other = Binding {
        id: BindingId::new(99).expect("other"),
        ..t.binding
    };
    assert_eq!(t.driver.pump(other), Err(DriverError::Unauthorized));
    t.host
        .service
        .submit(t.client.remove(4, id, task.control_version()))
        .expect("remove");
    let stop = Proposal::for_binding(&t.snapshot(), t.binding).expect("proposal");
    let action = t
        .host
        .store
        .begin_control(t.host.history, stop)
        .expect("grant");
    let page = StopPageRequest {
        offset: 0,
        limit: 2,
    };
    let report = t.driver.control(action, page);
    let Outcome::Stopping {
        total,
        offset,
        children,
    } = &report.outcome
    else {
        panic!("unsealed")
    };
    assert_eq!((*total, *offset, children.len()), (5, 0, 2));
    assert!(children.iter().all(|child| child.drained()));
    assert_eq!(t.driver.pump(t.binding), Err(DriverError::Closed));
    assert_eq!(
        t.host
            .store
            .finish_control(t.host.history, action, report.clone()),
        Ok(Progress::Paging)
    );
    assert_eq!(t.host.files(&t.root).release(id), Ok(false));
    t.host.close();
    t.host = t.db.reopen();
    let facts = t
        .host
        .store
        .control_snapshot(t.host.history, t.binding)
        .expect("recover");
    assert_eq!(facts.pending, Some(Pending::Inspect { action, offset: 2 }));
    assert_eq!(t.driver.inspect_control(action, page), report);
    assert_eq!(
        t.driver
            .inspect_control(
                ito_ports::control::Action {
                    binding: other,
                    ..action
                },
                page
            )
            .outcome,
        Outcome::Unknown
    );
    assert_eq!(t.drive(), Progress::Drained);
    assert_eq!(t.host.files(&t.root).release(id), Ok(true));
    t.driver.close().expect("retired worker");
}
