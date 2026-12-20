//! A frozen task must still honor all stop obligations on removal, including
//! a writer that outlived a retired create attempt and both sides of a conflict.

use super::*;
use ito_domain::{NonExecution, NonExecutionProof};
use ito_ports::lifecycle::{ActionKind, Progress};
use ito_runtime::{Dispatcher, lifecycle::drive};

#[test]
fn historical_and_quarantined_writers_are_each_stopped_exactly_once() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let id = host
        .service
        .submit(client.create(1, 10, 20))
        .expect("create")
        .task;
    let (sent, attempt) = host.dispatch(&host.snapshot(client.scope, id), 1);
    let unknown = host.observe(&sent, CreateEvidence::OutcomeUnknown(attempt));
    let absent = host.observe(
        &unknown,
        CreateEvidence::NotApplied(NonExecution {
            attempt,
            proof: NonExecutionProof::CompleteInventory,
        }),
    );
    let (retry, current) = host.dispatch(&absent, 3);
    let old = Binding {
        attempt,
        id: BindingId::new(9).expect("older"),
    };
    let a = Binding {
        attempt: current,
        id: BindingId::new(10).expect("current"),
    };
    let b = Binding {
        attempt: current,
        id: BindingId::new(11).expect("conflicting"),
    };
    let frozen = host.observe(&retry, CreateEvidence::Bound(old));
    let bound = host.observe(&frozen, CreateEvidence::Bound(a));
    let quarantine = host.observe(&bound, CreateEvidence::Bound(b));
    assert!(quarantine.is_frozen());
    assert_eq!(quarantine.writers().historical(), &[old]);
    assert_eq!(quarantine.writers().quarantined(), &[a.id, b.id]);
    assert!(db.stops().is_empty());
    remove(&host, client, old);
    assert_eq!(db.stops(), [9, 10, 11]);
    host.close();

    let host = db.reopen();
    let driver = Driver {
        session: host.session,
        answer: |action: Action, poll: bool| {
            assert!(!poll);
            assert_eq!(action.kind, ActionKind::Stop);
            let key = action.binding.id.get();
            report(action, Outcome::Stopping(vec![complete(100 + key, key)]))
        },
    };
    for binding in [old, b, a] {
        assert_eq!(
            drive(host.store.as_ref(), host.history, binding, &driver),
            Ok(Progress::Drained)
        );
        assert_eq!(
            drive(host.store.as_ref(), host.history, binding, &driver),
            Ok(Progress::Idle)
        );
    }
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM outbox WHERE kind='stop' AND state='confirmed'"
        ),
        3
    );
    assert_eq!(
        count(&db, "SELECT count(*) FROM bindings WHERE active=0"),
        3
    );
    let dispatcher = Dispatcher::new(host.store.clone(), host.history);
    assert!(!dispatcher.release(id).expect("quarantine remains"));
    assert!(host.snapshot(client.scope, id).is_frozen());
    assert_eq!(db.totals().claims, 1);
}
