//! Every active writer owes a live proof. A paused or restored writer
//! can acknowledge closure without gaining any transport authority.

use super::{
    driver::{Driver, sample},
    *,
};
use ito_ports::network::NetworkSessionStore;
use ito_runtime::NetworkProgress::{Ready, Restricted};

#[test]
fn a_paused_writer_can_acknowledge_closure_and_release_the_other_writers_expansion() {
    let db = Database::temporary();
    let host = db.create();
    let first = bind(&host);
    let second = bind_task(&host, 2, 11, 21, 8);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    let initial = configure(&host, tcp(4));
    assert_eq!(
        sample(&worker, &initial, first, public),
        Ok(Restricted(NetworkSettings::CLOSED))
    );
    assert_eq!(sample(&worker, &initial, second, public), Ok(Ready(tcp(4))));

    let client = host.client(1);
    let task_id = first.attempt.execution.task;
    let original = host.snapshot(client.scope, task_id);
    host.service
        .submit(client.pause(3, task_id, original.control_version()))
        .expect("pause");
    let paused = host.snapshot(client.scope, task_id);
    let wider = configure(&host, tcp(8));
    assert_eq!(
        sample(&worker, &wider, second, public),
        Ok(Restricted(tcp(4)))
    );
    assert_eq!(
        sample(&worker, &wider, first, public),
        Ok(Ready(NetworkSettings::CLOSED))
    );
    assert_eq!(sample(&worker, &wider, second, public), Ok(Ready(tcp(8))));

    let sends = driver.actions();
    assert_eq!(sends.len(), 4);
    let withdrawal = &sends[3];
    assert_eq!(withdrawal.binding, first);
    assert_eq!(withdrawal.control_version, paused.control_version());
    assert_eq!(withdrawal.effective().settings(), NetworkSettings::CLOSED);
    assert_eq!(paused, host.snapshot(client.scope, task_id));
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    host.close();
}

#[test]
fn restoring_two_active_writers_discards_old_proofs_without_forgetting_either_participant() {
    let backup = Database::temporary();
    let db = Database::temporary();
    let host = db.create();
    let first = bind(&host);
    let second = bind_task(&host, 2, 11, 21, 8);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    let open = configure(&host, tcp(4));
    assert_eq!(
        sample(&worker, &open, first, public),
        Ok(Restricted(NetworkSettings::CLOSED))
    );
    assert_eq!(sample(&worker, &open, second, public), Ok(Ready(tcp(4))));
    host.store.backup(&backup.path()).expect("active backup");
    host.close();

    let restored = backup.restore();
    let policy = configure(&restored, tcp(8));
    let driver = Driver::new(&restored);
    let worker = restored.network().with_drivers(&driver);
    let status = |binding| {
        restored
            .store
            .network_status(restored.history, binding)
            .expect("barrier")
    };
    for binding in [first, second] {
        let missing = status(binding);
        assert!(missing.latest.is_none());
        assert!(!missing.settled);
    }
    assert_eq!(
        sample(&worker, &policy, first, public),
        Ok(Restricted(NetworkSettings::CLOSED))
    );
    assert!(status(second).latest.is_none());
    assert!(!status(first).settled);
    assert_eq!(
        sample(&worker, &policy, second, public),
        Ok(Ready(NetworkSettings::CLOSED))
    );
    assert!(status(first).settled);
    let sends = driver.actions();
    assert_eq!(sends.len(), 2);
    for action in sends {
        assert_eq!(action.history, restored.history);
        assert_eq!(action.effective().settings(), NetworkSettings::CLOSED);
    }
    assert_eq!(restored.scheduler.usage(), Ok(Capacity::default()));
    restored.close();
}
