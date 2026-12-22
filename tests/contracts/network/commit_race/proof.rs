//! An unanswered replacement differs from losing an earlier confirmation.
//! Neither case may revoke an unrelated writer already published.

use super::*;
use ito_runtime::NetworkProgress::{Pending, Ready};

#[test]
fn a_pending_peer_blocks_only_future_grants_unless_it_lost_a_confirmed_readback() {
    for replacement in [true, false] {
        let db = Database::temporary();
        let host = db.create();
        let first = bind(&host);
        let second = bind_task(&host, 2, 11, 21, 8);
        let third = bind_task(&host, 3, 12, 22, 9);
        let driver = Driver::new(&host);
        let ordinary = host.network().with_drivers(&driver);
        let open = configure(&host, tcp(8));
        let public = context(SourcePrivacy::Public);
        let closed = NetworkSettings::CLOSED;
        for binding in [first, second] {
            assert_eq!(
                sample(&ordinary, &open, binding, public),
                Ok(Restricted(closed))
            );
        }
        driver::prepare_closed(&ordinary, &open, third, public);
        assert_eq!(sample(&ordinary, &open, third, public), Ok(Ready(tcp(8))));
        let other = Driver::new(&host);
        other.respond(|_| NetworkInspection::Pending);
        let race = AfterCommit {
            store: &host.store,
            on_activation: &|| {
                let evidence = if replacement {
                    context(SourcePrivacy::Private)
                } else {
                    public
                };
                let peer = host.network().with_drivers(&other);
                assert_eq!(sample(&peer, &open, second, evidence), Ok(Pending(closed)));
            },
        };
        let worker = Network::new(&race, host.history, &host.scheduler).with_drivers(&driver);
        let target = worker.prepare(&open, first).expect("prepared");
        let result = worker.drive(&target, public);
        let status = host
            .store
            .network_status(host.history, first)
            .expect("group");
        assert!(!status.settled);
        if replacement {
            assert_eq!(result, Ok(Restricted(closed)));
            assert_eq!(status.other_bindings, OtherBindings::Waiting);
            assert_eq!(other.actions().len(), 1);
            assert_eq!(driver.actions().len(), 5);
            assert!(driver.inhibitions().is_empty());
        } else {
            assert_eq!(result, Err(StoreFailure::StalePlan.into()));
            assert_eq!(status.other_bindings, OtherBindings::Unverified);
            assert!(other.actions().is_empty());
            assert_eq!(driver.actions().len(), 4);
            assert_eq!(driver.inhibitions(), [first]);
        }
        let inhibited = driver.inhibitions();
        assert_eq!(
            sample(&ordinary, &open, third, public),
            Ok(Restricted(tcp(8)))
        );
        assert_eq!(driver.inhibitions(), inhibited);
        assert!(other.inhibitions().is_empty());
        assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
        host.close();
    }
}

#[test]
fn a_new_policy_or_control_version_before_send_cannot_reuse_restored_values() {
    for change_policy in [true, false] {
        let db = Database::temporary();
        let host = db.create();
        let binding = bind(&host);
        let driver = Driver::new(&host);
        let ordinary = host.network().with_drivers(&driver);
        let open = configure(&host, tcp(8));
        let public = context(SourcePrivacy::Public);
        driver::prepare_closed(&ordinary, &open, binding, public);
        let race = AfterCommit {
            store: &host.store,
            on_activation: &|| {
                if change_policy {
                    configure(&host, NetworkSettings::CLOSED);
                    let restored = configure(&host, tcp(8));
                    assert_ne!(
                        restored.policy().network_version(),
                        open.policy().network_version()
                    );
                } else {
                    let client = host.client(1);
                    let task = binding.attempt.execution.task;
                    let current = host.snapshot(client.scope, task);
                    host.service
                        .submit(client.pause(2, task, current.control_version()))
                        .expect("pause");
                    let paused = host.snapshot(client.scope, task);
                    host.service
                        .submit(client.resume(3, task, paused.control_version()))
                        .expect("resume");
                }
            },
        };
        let worker = Network::new(&race, host.history, &host.scheduler).with_drivers(&driver);
        let target = worker.prepare(&open, binding).expect("prepared");
        assert_eq!(
            worker.drive(&target, public),
            Err(StoreFailure::StalePlan.into())
        );
        assert_eq!(driver.actions().len(), 1);
        assert_eq!(driver.inhibitions(), [binding]);
        let latest = host.network().policy().expect("current");
        assert_eq!(latest.policy().settings(), tcp(8));
        driver::prepare_closed(&ordinary, &latest, binding, public);
        assert_eq!(driver.actions().len(), 2);
        assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
        host.close();
    }
}

#[test]
fn losing_the_local_overlap_after_commit_cannot_send_the_same_sequence() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let driver = Driver::new(&host);
    let ordinary = host.network().with_drivers(&driver);
    let initial = configure(&host, tcp(4));
    let public = context(SourcePrivacy::Public);
    driver::prepare_closed(&ordinary, &initial, binding, public);
    assert_eq!(
        sample(&ordinary, &initial, binding, public),
        Ok(Ready(tcp(4)))
    );
    let wider = configure(&host, tcp(8));
    assert_eq!(
        sample(&ordinary, &wider, binding, public),
        Ok(ito_runtime::NetworkProgress::Prepared(tcp(4)))
    );
    let race = AfterCommit {
        store: &host.store,
        on_activation: &|| {
            let snapshot = host
                .store
                .session_snapshot(host.history, binding)
                .expect("issued");
            let status = &snapshot.status;
            let record = status.latest.as_ref().expect("pending");
            assert_eq!(record.overlap, tcp(4));
            let revoke = SessionPlan::invalidate(&snapshot.facts, status, &record.action)
                .expect("lose overlap");
            host.store
                .commit_session(&revoke)
                .expect("commit revocation");
        },
    };
    let worker = Network::new(&race, host.history, &host.scheduler).with_drivers(&driver);
    let target = worker.prepare(&wider, binding).expect("prepared");
    assert_eq!(
        worker.drive(&target, public),
        Err(StoreFailure::StalePlan.into())
    );
    assert_eq!(driver.actions().len(), 3);
    assert_eq!(driver.inhibitions(), [binding]);
    let status = host
        .store
        .network_status(host.history, binding)
        .expect("revoked");
    assert_eq!(
        status.latest.expect("retained").phase,
        NetworkPhase::Unverified
    );
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    host.close();
}
