//! A replacement without an acknowledged writer can only inventory the
//! old grant. No network setting proves whether the writer exited.

use super::*;
use crate::{TaskAction, fixture};
use ito_domain::{Attempt, CreateAttempt};

#[test]
fn an_uncertain_grant_without_a_writer_reports_the_missing_exit_across_intent_changes() {
    let (_temp, client, _) = fixture::unscheduled();
    let receipt = fixture::add(&client, 2);
    let task = client.task(receipt.task).expect("ready");
    let attempt = CreateAttempt {
        execution: task.execution(),
        number: Attempt::new(1).expect("first"),
    };
    let sent = task.dispatch(attempt).expect("grant");
    let unknown = sent.mark_uncertain(attempt).expect("no receipt");
    let paused = unknown
        .pause(receipt.task, receipt.control_version)
        .expect("pause");
    let (removed, _) = unknown
        .remove(receipt.task, receipt.control_version)
        .expect("remove");
    assert_eq!(local_reason(&task, false, None), None);
    for current in [unknown, paused, removed] {
        assert!(current.writers().bindings().next().is_none());
        assert_eq!(
            local_reason(&current, false, None),
            Some(TaskBlocker::ExitProof)
        );
        assert_eq!(
            local_reason(&current, true, None),
            Some(TaskBlocker::DiskFull)
        );
        assert!(!current.is_released());
    }
    assert_eq!(TaskBlocker::ExitProof.action(), TaskAction::VerifyExit);
    assert_eq!(TaskBlocker::DiskFull.action(), TaskAction::FreeSpace);
    client.shared.stop();
    client.shared.announcers.join().expect("join");
}

#[test]
fn a_pending_driver_recommends_waiting_for_retry() {
    let pending = ProfileError::Driver(ito_libtorrent::DriverError::Pending);
    let reason = TaskBlocker::after_failure(Desired::Run, pending);
    assert_eq!(reason, TaskBlocker::Retry);
    assert_eq!(reason.action(), TaskAction::Wait);
}
