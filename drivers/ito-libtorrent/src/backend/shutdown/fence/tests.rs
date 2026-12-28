//! An owner reading the fence cannot undo the reply already given to the host.

use super::{Fence, History, Phase, StoreFailure};
use ito_ports::store::{ProfileId, StoreEpoch};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

fn fence() -> Fence {
    Fence::new(History {
        profile: ProfileId::new(1).expect("profile"),
        epoch: StoreEpoch::new(1).expect("store"),
    })
}

fn contended(fence: &Fence) -> Result<bool, StoreFailure> {
    thread::scope(|scope| {
        let (send, receive) = mpsc::channel();
        let guard = fence.phase.lock().expect("owner is reading the phase");
        scope.spawn(move || {
            let _ = send.send(fence.signal());
        });
        let reply = receive.recv_timeout(Duration::from_secs(5));
        drop(guard);
        reply.expect("signalling must never wait on the owner")
    })
}

#[test]
fn an_acknowledged_pause_survives_competing_polls_through_retirement() {
    let fence = fence();
    assert_eq!(contended(&fence), Ok(false));
    assert_eq!(fence.signal(), Ok(false));
    fence.publish(Phase::Pausing);
    assert_eq!(contended(&fence), Ok(false));
    fence.publish(Phase::Paused);
    assert_eq!(fence.signal(), Ok(true));
    assert_eq!(contended(&fence), Ok(true));
    fence.flushed();
    assert_eq!(fence.close(), Ok(false));
    assert_eq!(contended(&fence), Ok(true));
    fence.publish(Phase::Closed);
    assert_eq!(fence.close(), Ok(true));
    assert_eq!(contended(&fence), Ok(true));
    assert_eq!(fence.close(), Ok(true));
}

#[test]
fn a_group_without_a_selection_can_go_directly_to_flushed() {
    let fence = fence();
    assert_eq!(fence.signal(), Ok(false));
    fence.publish(Phase::Pausing);
    fence.publish(Phase::Flushed);
    assert_eq!(contended(&fence), Ok(true));
}

#[test]
fn failure_wins_over_both_a_pending_and_a_previously_confirmed_pause() {
    for closed_late in [false, true] {
        let fence = fence();
        assert_eq!(fence.signal(), Ok(false));
        fence.publish(Phase::Pausing);
        if closed_late {
            fence.publish(Phase::Flushed);
            assert_eq!(fence.signal(), Ok(true));
            assert_eq!(fence.close(), Ok(false));
        }
        fence.publish(Phase::Failed(StoreFailure::Unavailable));
        assert_eq!(contended(&fence), Err(StoreFailure::Unavailable));
        assert_eq!(fence.close(), Err(StoreFailure::Unavailable));
    }
}

#[test]
fn retirement_never_reclassifies_a_failed_pause_as_a_successful_pause_or_flush() {
    let fence = fence();
    assert_eq!(fence.retire_unsealed(), Err(StoreFailure::Unauthorized));
    assert_eq!(fence.signal(), Ok(false));
    fence.publish(Phase::Pausing);
    fence.publish(Phase::PauseAuditFailed);
    assert_eq!(fence.signal(), Err(StoreFailure::Unauthorized));
    assert_eq!(fence.retire_unsealed(), Ok(false));
    assert_eq!(fence.retire_unsealed(), Ok(false));
    fence.publish(Phase::Retired);
    assert_eq!(fence.retire_unsealed(), Ok(true));
    assert_eq!(fence.signal(), Err(StoreFailure::Unauthorized));
    assert_eq!(fence.close(), Err(StoreFailure::Unauthorized));
    assert_eq!(fence.check_capture(true), Err(StoreFailure::Closed));
}

#[test]
fn a_repaired_final_audit_revokes_permission_to_discard_the_seal() {
    let fence = fence();
    fence.publish(Phase::Paused);
    fence.audit_failed();
    assert_eq!(fence.close(), Err(StoreFailure::Busy));
    assert_eq!(fence.check_capture(true), Ok(true));
    fence.flushed();
    assert_eq!(fence.retire_unsealed(), Err(StoreFailure::Unauthorized));
    assert_eq!(fence.close(), Ok(false));
}
