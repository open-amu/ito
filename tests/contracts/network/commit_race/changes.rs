//! Ordinary membership and intent changes affect the next publication.
//! An already committed activation still owes its own physical inspection.

use super::*;
use ito_runtime::NetworkProgress::{Prepared, Ready};
use std::cell::Cell;

#[test]
fn joining_after_commit_before_the_send_delays_publication_without_cancelling_activation() {
    let db = Database::temporary();
    let host = db.create();
    let first = bind(&host);
    let driver = Driver::new(&host);
    let ordinary = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    let open = configure(&host, tcp(8));
    driver::prepare_closed(&ordinary, &open, first, public);
    let joined = Cell::new(None);
    let race = AfterCommit {
        store: &host.store,
        on_activation: &|| {
            let peer = thread::scope(|scope| {
                scope
                    .spawn(|| bind_task(&host, 2, 11, 21, 8))
                    .join()
                    .expect("new writer")
            });
            assert!(joined.replace(Some(peer)).is_none());
        },
    };
    let worker = Network::new(&race, host.history, &host.scheduler).with_drivers(&driver);
    let target = worker.prepare(&open, first).expect("prepared");
    assert_eq!(
        worker.drive(&target, public),
        Ok(Restricted(NetworkSettings::CLOSED))
    );
    let second = joined.get().expect("joined");
    let status = host
        .store
        .network_status(host.history, first)
        .expect("after send");
    assert!(!status.settled);
    assert_eq!(status.other_bindings, OtherBindings::Waiting);
    assert!(status.published < status.last_issued);
    assert_eq!(
        status.latest.expect("inspected").phase,
        NetworkPhase::Confirmed
    );
    assert_eq!(driver.actions().len(), 2);
    assert_eq!(driver.actions()[1].settings(), tcp(8));
    assert_eq!(
        sample(&ordinary, &open, second, public),
        Ok(Prepared(NetworkSettings::CLOSED))
    );
    assert_eq!(sample(&ordinary, &open, first, public), Ok(Ready(tcp(8))));
    assert_eq!(driver.actions().len(), 3);
    assert!(driver.inhibitions().is_empty());
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    host.close();
}

#[test]
fn another_writer_pausing_during_apply_preserves_the_verified_intersection() {
    let db = Database::temporary();
    let host = db.create();
    let first = bind(&host);
    let second = bind_task(&host, 2, 11, 21, 8);
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    let initial = configure(&host, tcp(4));
    driver::open_pair(&worker, &initial, first, second);
    let wider = configure(&host, tcp(8));
    assert_eq!(
        sample(&worker, &wider, first, public),
        Ok(Restricted(tcp(4)))
    );
    assert_eq!(
        sample(&worker, &wider, second, public),
        Ok(Prepared(tcp(4)))
    );
    let client = host.client(1);
    let task = second.attempt.execution.task;
    let before = host.snapshot(client.scope, task);
    let pause = |action: &NetworkAction| {
        if action.binding == first {
            host.service
                .submit(client.pause(3, task, before.control_version()))
                .expect("pause peer");
        }
    };
    let driver = driver.during_send(&pause);
    let worker = host.network().with_drivers(&driver);
    assert_eq!(
        sample(&worker, &wider, first, public),
        Ok(Restricted(tcp(4)))
    );
    assert_eq!(driver.actions().len(), 7);
    assert_eq!(driver.actions()[6].settings(), tcp(8));
    assert_eq!(
        sample(&worker, &wider, second, public),
        Ok(Ready(NetworkSettings::CLOSED))
    );
    assert_eq!(sample(&worker, &wider, first, public), Ok(Ready(tcp(8))));
    assert_eq!(driver.actions().len(), 8);
    assert!(driver.inhibitions().is_empty());
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    host.close();
}
