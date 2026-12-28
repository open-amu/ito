//! A registered driver can temporarily lose the ability to open TCP.
//! Settle on verified closure until that same owner can run again.

use super::*;
use ito_ports::{
    control::{ControlDriver, ControlStore, Outcome, Proposal, StopPageRequest},
    files::FileStore,
    shutdown::ShutdownDriver,
    store::StoreFailure,
};
use std::fs;

fn stable_closure(t: &Trial, policy: &NetworkSnapshot, reason: NetworkHold) -> NetworkAction {
    let worker = t.host.network().with_drivers(&t.driver);
    let turns = std::array::from_fn::<_, 5, _>(|_| {
        let target = worker.prepare(policy, t.binding).expect("same writer");
        worker.drive(&target, context()).expect("current authority")
    });
    assert_eq!(turns, [Deferred(reason); 5]);
    let closed = committed(&t.host, t.binding);
    assert_eq!(
        closed.effective().denial(OutboundTcp),
        Some(NetworkDenial::Probe)
    );
    assert_eq!(closed.stage, NetworkStage::Prepare(CLOSED));
    assert!(!closed.needs_activation());
    observed(&t.driver, &closed, CLOSED);
    closed
}

#[test]
fn a_shutdown_fence_stops_repeated_activation_and_releases_the_group_barrier() {
    let t = Trial::new(pieces::metadata(), 64);
    let (peer, binding) = group::sibling(&t);
    let limits = tcp(8, 65536, 8192);
    let policy = configure(&t.host, limits);
    let prepared = verify(&t.host, &peer, binding, &policy, Restricted(CLOSED));
    let before = t.snapshot();
    wait(|| {
        t.driver
            .pause_for_shutdown(t.host.history, t.binding)
            .expect("shutdown")
            .then_some(())
    });
    assert_eq!(before, t.snapshot());
    let closed = stable_closure(&t, &policy, NetworkHold::Shutdown);
    assert_eq!(closed.sequence.get(), prepared.sequence.get() + 1);
    let active = verify(&t.host, &peer, binding, &policy, Ready(limits));
    assert_eq!(active.stage, NetworkStage::Activate(prepared.sequence));
    assert_eq!(stable_closure(&t, &policy, NetworkHold::Shutdown), closed);
    peer.close().expect("close peer");
    t.driver.close().expect("close");
}

#[test]
fn a_late_native_pause_blocks_activation_until_the_real_writer_resumes() {
    let t = Trial::new(pieces::metadata(), 64);
    let task = t.confirm(&[file(2)]);
    let id = task.execution().task;
    let limits = tcp(8, 65536, 8192);
    let policy = configure(&t.host, limits);
    let active = open(&t, &policy, limits);
    t.host
        .service
        .submit(t.client.pause(3, id, task.control_version()))
        .expect("pause");
    let proposal = Proposal::for_binding(&t.snapshot(), t.binding).expect("pause action");
    let action = t
        .host
        .store
        .begin_control(t.host.history, proposal)
        .expect("send right");
    let page = StopPageRequest {
        offset: 0,
        limit: 1,
    };
    assert_eq!(t.driver.control(action, page).outcome, Outcome::Unknown);
    // The host has resumed before learning that the native pause succeeded.
    t.host
        .service
        .submit(t.client.resume(4, id, t.snapshot().control_version()))
        .expect("resume");
    assert!(t.driver.network_hold(t.binding).is_some());
    let while_waiting = stable_closure(&t, &policy, NetworkHold::Control);
    wait(|| (t.driver.inspect_control(action, page).outcome == Outcome::Applied).then_some(()));
    assert!(t.settle().paused);
    assert_eq!(
        t.snapshot().writers().binding_paused(t.binding),
        Some(false)
    );
    let closed = stable_closure(&t, &policy, NetworkHold::Control);
    assert_eq!(closed.sequence.get(), active.sequence.get() + 1);
    assert_eq!(closed, while_waiting);
    let report = t.driver.inspect_control(action, page);
    t.host
        .store
        .finish_control(t.host.history, action, report)
        .expect("confirm late pause");
    assert_eq!(t.drive(), Progress::Applied);
    assert!(!t.settle().paused);
    let restored = open(&t, &policy, limits);
    assert_eq!(restored.sequence.get(), closed.sequence.get() + 2);
    t.driver.close().expect("close");
}

#[test]
fn a_failed_native_disk_can_still_settle_without_retrying_a_grant() {
    failed_disk(true);
}

#[test]
fn a_denied_boundary_write_keeps_the_file_error_and_withdraws_the_grant() {
    failed_disk(false);
}

fn failed_disk(lease: bool) {
    let t = Trial::new(pieces::metadata(), 64);
    let task = t.confirm(&[file(2)]);
    let limits = tcp(8, 65536, 8192);
    let policy = configure(&t.host, limits);
    let active = open(&t, &policy, limits);
    let group = t
        .host
        .store
        .manifest(t.host.history, task.execution().task)
        .expect("base");
    let mut host = t.driver.transfer_waiter(t.binding).expect("host");
    assert!(t.driver.pump(t.binding).expect("initial").idle);
    let alias = t.dir.path().join("unexpected-link");
    let original = if lease {
        t.dir.path().join(format!(".ito-lease-{}", group.name()))
    } else {
        t.dir.path().join(group.name()).join("edge")
    };
    fs::hard_link(original, &alias).expect("invalidate pin");
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("submit");
    wait(|| {
        host.wait(std::time::Duration::MAX)
            .expect("live")
            .then_some(())
    });
    let failure = wait(|| t.driver.pump(t.binding).err());
    let expected = if lease {
        StoreFailure::Unavailable
    } else {
        StoreFailure::Unauthorized
    };
    assert_eq!(failure, DriverError::Storage(expected));
    assert_eq!(
        t.driver.interrupted_transfer(t.binding),
        Err(DriverError::Storage(StoreFailure::Unauthorized))
    );
    fs::remove_file(&alias).expect("restore link count");
    // The pins can verify again. The failed worker still cannot
    // transfer or turn the previous grant into a new activation.
    assert_eq!(t.driver.interrupted_transfer(t.binding), Ok(true));
    assert_eq!(t.driver.pump(t.binding), Err(failure));
    let closed = stable_closure(&t, &policy, NetworkHold::Unavailable);
    assert_eq!(closed.sequence.get(), active.sequence.get() + 1);
    assert_eq!(t.snapshot(), task);
    t.driver.close().expect("close");
}

#[test]
fn routine_piece_verification_does_not_withdraw_or_reissue_a_live_route() {
    let t = Trial::new(pieces::metadata(), 64);
    let task = t.confirm(&[file(2)]);
    let limits = tcp(8, 65536, 8192);
    let policy = configure(&t.host, limits);
    let active = open(&t, &policy, limits);
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("piece");
    for _ in 0..2 {
        assert_eq!(
            verify(&t.host, &t.driver, t.binding, &policy, Ready(limits)),
            active
        );
        assert!(!t.settle().paused);
    }
    assert_eq!(t.driver.have(t.binding, 0), Ok(true));
    t.driver.close().expect("close");
}
