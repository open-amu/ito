//! Discovery owns the base pins even before it can attach a picker.

use super::*;

fn silent() -> (TcpListener, Trial) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("silent loopback peer");
    let peer = LoopbackPeer::new(listener.local_addr().expect("peer").port()).expect("port");
    let trial = Trial::new(
        peer,
        format!("magnet:?xt=urn:btih:{}", "ab".repeat(20)),
        256,
    );
    (listener, trial)
}

#[cfg(unix)]
#[test]
fn lost_folder_during_discovery_allows_removal_without_a_picker() {
    let (_listener, trial) = silent();
    assert_eq!(trial.driver.pump(trial.binding), Err(DriverError::Pending));
    std::fs::remove_dir_all(&trial.directory).expect("delete visible group");
    trial.retire();
}

#[test]
fn an_unresponsive_peer_cannot_prevent_pause_resume_or_removal_before_metadata() {
    let (_listener, trial) = silent();
    let pending = || assert_eq!(trial.driver.pump(trial.binding), Err(DriverError::Pending));
    assert!(matches!(
        trial.driver.transfer_waiter(trial.binding),
        Err(DriverError::Pending)
    ));
    pending();
    let task = trial.task();
    let task_id = task.execution().task;
    let paused = trial.motion(trial.client.pause(2, task_id, task.control_version()), true);
    pending();
    trial.motion(
        trial.client.resume(3, task_id, paused.control_version()),
        false,
    );
    pending();
    layout::check_empty(&trial.directory, 0);
    trial.retire();
}
