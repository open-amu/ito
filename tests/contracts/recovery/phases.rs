//! Phase recovery and writer identity verification must succeed or fail together.

use super::*;
use ito_domain::ControlEffect;
use ito_ports::{
    driver::CreateEvidence,
    lifecycle::{LifecycleStore, Pending, Proposal},
};

#[test]
fn a_partial_or_failed_survey_preserves_pending_controls_and_all_writer_holds() {
    let original = Database::temporary();
    let backup = Database::temporary();
    let host = original.create();
    let client = host.client(1);
    let id = host
        .service
        .submit(client.create(1, 2, 3))
        .expect("create")
        .task;
    let (sent, key) = host.dispatch(&host.snapshot(client.scope, id), 1);
    let a = live(key, 10, 3);
    let mut b = live(key, 11, 3);
    b.paused = true;
    let bound = host.observe(&sent, CreateEvidence::Bound(a.binding));
    let frozen = host.observe(&bound, CreateEvidence::Bound(b.binding));
    host.service
        .submit(client.pause(2, id, frozen.control_version()))
        .expect("pause both");
    let pause = Proposal::for_binding(&host.snapshot(client.scope, id), b.binding).expect("pause");
    let action = host
        .store
        .begin_control(host.history, pause)
        .expect("send pause");
    host.store.backup(&backup.path()).expect("backup");
    host.close();

    let host = backup.restore();
    let client = host.client(1);
    let dispatcher = Dispatcher::new(host.store.clone(), host.history);
    let before = host.snapshot(client.scope, id);
    let verify = |writers| {
        dispatcher.verify_restore(&Survey(Some(ProfileInventory {
            writers,
            ..inventory(&host)
        })))
    };
    for partial in [vec![], vec![b], vec![b, b], vec![a, a, b]] {
        assert_eq!(verify(partial), Ok(false));
        assert_eq!(host.snapshot(client.scope, id), before);
    }
    let injector = rusqlite::Connection::open(backup.path()).expect("fault injection");
    injector
        .execute_batch(
            "CREATE TRIGGER ignore_phase BEFORE UPDATE OF paused ON bindings
         WHEN NEW.binding_id=11 BEGIN SELECT RAISE(IGNORE); END;",
        )
        .expect("install");
    let totals = backup.totals();
    assert_eq!(
        verify(vec![b, a]),
        Err(DeliveryError::Storage(StoreFailure::Corrupt))
    );
    assert_eq!(host.snapshot(client.scope, id), before);
    assert_eq!(backup.totals(), totals);
    let pending = || {
        host.store
            .lifecycle(host.history, b.binding)
            .expect("read")
            .pending
    };
    assert_eq!(pending(), Some(Pending::Inspect(action)));
    injector
        .execute_batch("DROP TRIGGER ignore_phase")
        .expect("repair");
    assert_eq!(verify(vec![b, a]), Ok(true));
    assert_eq!(pending(), None);
    let result = host.snapshot(client.scope, id);
    assert!(!result.frozen_after_restore());
    assert!(result.is_frozen());
    assert!(!result.writers().all_paused());
    assert_eq!(result.writers().binding_paused(a.binding), Some(false));
    assert_eq!(result.writers().binding_paused(b.binding), Some(true));
    assert_eq!(result.binding_action(a.binding), Some(ControlEffect::Pause));
    assert_eq!(result.binding_action(b.binding), None);
    assert_eq!(result.revision().get(), before.revision().get() + 1);
    assert_eq!(result.control_version(), before.control_version());
    host.close();
    assert_eq!(
        backup
            .reopen_at(client.scope.epoch)
            .snapshot(client.scope, id),
        result
    );
}
