//! The seeder first exposes exactly one interior piece. No timing assumption
//! or payload injection is needed to pause a genuinely partial transfer.

#[path = "transfer/playback.rs"]
mod playback;
#[path = "transfer/reselection.rs"]
mod reselection;
#[path = "transfer/waiter.rs"]
mod waiter;

use super::{
    DriverError, LoopbackPeer, Observation, Selection, Task, Trial,
    layout::{self, Format, PIECE},
    poll,
    seed::{Availability, FIRST_AVAILABLE, Seed},
};
pub(super) use playback::{partial, verify};
use std::ops::Range;

fn selected(
    format: Format,
    availability: Availability,
    queue_limit: usize,
) -> (Seed, Trial, Selection, Task) {
    let (seed, port, magnet) = Seed::launch(format, availability);
    let peer = LoopbackPeer::new(port).expect("loopback");
    let trial = Trial::new(peer, magnet, queue_limit);
    let unselected = trial.task();
    let choice = middle(&trial, format);
    assert_eq!(
        trial.driver.start_transfer(&unselected),
        Err(DriverError::Unauthorized)
    );
    layout::check_empty(&trial.directory, 0);
    let task = trial.select(choice.clone());
    let observed = trial.driver.pump(trial.binding).expect("confirmed");
    assert_eq!(&observed.manifest, choice.manifest());
    assert_eq!(observed.network_bytes, 0);
    assert!(!observed.transferring);
    assert_eq!(
        trial
            .driver
            .submit_piece(&task, FIRST_AVAILABLE, vec![0; PIECE]),
        Err(DriverError::Invalid)
    );
    layout::check_empty(&trial.directory, 1);
    (seed, trial, choice, task)
}

pub(super) fn middle<D>(trial: &Trial<D>, format: Format) -> Selection {
    let manifest = poll("magnet discovery", || {
        let observed = match trial.driver.pump(trial.binding) {
            Err(DriverError::Pending) => return None,
            result => result.expect("metadata exchange"),
        };
        assert_eq!(observed.network_bytes, 0);
        assert!(!observed.transferring);
        (observed.checked && observed.idle).then_some(observed.manifest)
    });
    let file = format.check_manifest(&manifest);
    Selection::new(&manifest, manifest.manifest_id(), &[file]).expect("middle file")
}

pub(super) fn wait_for_pieces<D>(trial: &Trial<D>, expected: Range<u32>) -> Observation {
    let label = format!("verified pieces {expected:?}");
    // The owner verifies pieces between host calls. Observe only after the
    // inventory is complete, so the returned totals cover every piece.
    poll(&label, || {
        let held = expected.clone().all(|index| {
            trial
                .driver
                .have(trial.binding, index)
                .expect("piece inventory")
        });
        let observed = trial.driver.pump(trial.binding).expect("transfer");
        if !held || !observed.checked || !observed.idle {
            return None;
        }
        for index in 0..observed.manifest.piece_count() as u32 {
            assert_eq!(
                trial.driver.have(trial.binding, index),
                Ok(expected.contains(&index))
            );
        }
        Some(observed)
    })
}

fn pause_partial(trial: &Trial, task: &Task, format: Format) -> Task {
    assert_eq!(trial.driver.start_transfer(task), Ok(()));
    assert_eq!(trial.driver.start_transfer(task), Ok(()));
    let first = wait_for_pieces(trial, FIRST_AVAILABLE..FIRST_AVAILABLE + 1);
    assert!(first.transferring);
    assert_eq!(first.network_bytes, PIECE as u64);
    let before = trial.storage.database.totals();
    partial(trial, task, &first.manifest, format);
    assert_eq!(trial.storage.database.totals(), before);
    let request = trial
        .client
        .pause(3, task.execution().task, task.control_version());
    let paused = trial.motion(request, true);
    format.check_partial(&trial.directory, FIRST_AVAILABLE);
    assert_eq!(
        trial.driver.start_transfer(&paused),
        Err(DriverError::Unauthorized)
    );
    paused
}

fn transfer(format: Format) {
    let (mut seed, trial, choice, task) = selected(format, Availability::Gated, 256);
    let paused = pause_partial(&trial, &task, format);
    seed.publish_remaining();
    let stopped = trial.driver.pump(trial.binding).expect("paused");
    assert!(stopped.paused);
    assert!(!stopped.transferring);
    assert_eq!(stopped.network_bytes, PIECE as u64);
    let request = trial
        .client
        .resume(4, task.execution().task, paused.control_version());
    let resumed = trial.motion(request, false);
    assert_eq!(resumed.selection(), task.selection());
    let complete = wait_for_pieces(&trial, format.selected_pieces());
    assert!(complete.network_bytes >= 32 * PIECE as u64 + 2311);
    assert_eq!(trial.task(), resumed);
    format.check_download(&trial.directory);
    playback::read_and_drain(&trial, &choice, format);
    trial.release();
    seed.close();
}

#[test]
fn v1_recovers_both_unselected_boundaries_without_downloading_the_last_piece() {
    transfer(Format::V1);
}

#[test]
fn v2_verifies_the_middle_file_across_pause_without_writing_padding() {
    transfer(Format::V2);
}

#[test]
fn a_hybrid_peer_resumes_only_the_confirmed_selection_and_drains_every_handle() {
    transfer(Format::Hybrid);
}

#[test]
fn removal_can_retire_a_confirmed_selection_before_network_authorization() {
    let (seed, trial, _, _) = selected(Format::V1, Availability::Full, 256);
    trial.retire();
    seed.close();
}

#[test]
fn an_alert_gap_interrupts_payload_until_readback_and_removal_cancels_a_partial_transfer() {
    let (seed, trial, _, task) = selected(Format::V1, Availability::Gated, 8);
    assert_eq!(trial.driver.start_transfer(&task), Ok(()));
    let first = wait_for_pieces(&trial, FIRST_AVAILABLE..FIRST_AVAILABLE + 1);
    let before = trial.storage.database.totals();
    for _ in 0..64 {
        trial
            .driver
            .post_stats(trial.binding)
            .expect("overflow alert queue");
    }
    let gap = trial.driver.pump(trial.binding).expect("alert loss");
    assert!(gap.loss_epoch > first.loss_epoch);
    assert!(!gap.checked && !gap.transferring);
    let inventoried = poll("independent inventory", || {
        let observed = trial.driver.pump(trial.binding).expect("inventory");
        (observed.checked && observed.transferring).then_some(observed)
    });
    assert_eq!(inventoried.network_bytes, first.network_bytes);
    assert_eq!(trial.driver.have(trial.binding, FIRST_AVAILABLE), Ok(true));
    assert_eq!(trial.task(), task);
    assert_eq!(trial.storage.database.totals(), before);
    Format::V1.check_partial(&trial.directory, FIRST_AVAILABLE);
    trial.retire();
    seed.close();
}
