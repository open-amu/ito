//! Changing priorities revokes the old peer grant. Even a reverified piece
//! cannot open the next transfer until the host sees the new confirmation.

use super::{
    Availability, DriverError, FIRST_AVAILABLE, Format, PIECE, pause_partial, selected,
    wait_for_pieces,
};
use ito_domain::{FileId, SelectionStatus};
use ito_ports::{acceptance::EngineService, control::Progress, files::SelectionInput};

fn include_last_file(format: Format) {
    let (mut seed, trial, middle, original) = selected(format, Availability::Gated, 256);
    pause_partial(&trial, &original, format);
    let (slots, pieces) = match format {
        Format::V1 => ([2, 3], 0..34),
        Format::V2 | Format::Hybrid => ([3, 5], 1..36),
    };
    let files = slots.map(|slot| FileId::new(slot).expect("payload slot"));
    let next = middle
        .replace(middle.manifest_id(), middle.selection_version(), &files)
        .expect("extend selection");
    let key = next.key();
    let input = SelectionInput::new(trial.binding, next).expect("group");
    trial
        .host
        .files(&trial.root)
        .select(trial.select_request(4), input)
        .expect("reserve");
    let pending = trial.task();
    assert_eq!(pending.selection(), Some(SelectionStatus::Pending(key)));
    let request = trial
        .client
        .resume(5, pending.execution().task, pending.control_version());
    trial.host.service.submit(request).expect("resume intent");
    let controls = trial.host.controls(&trial.driver);
    assert_eq!(
        controls.drive_selection(trial.binding, &trial.root),
        Ok(Progress::Uncertain)
    );
    assert_eq!(trial.drive(), Progress::Applied);
    let confirmed = trial.task();
    assert_eq!(confirmed.selection(), Some(SelectionStatus::Confirmed(key)));
    assert_eq!(
        confirmed.writers().binding_paused(trial.binding),
        Some(true)
    );
    assert_eq!(
        trial.driver.start_transfer(&confirmed),
        Err(DriverError::Unauthorized)
    );
    assert_eq!(trial.driver.have(trial.binding, FIRST_AVAILABLE), Ok(true));

    seed.publish_remaining();
    assert_eq!(trial.drive(), Progress::Applied);
    let resumed = trial.driver.pump(trial.binding).expect("still fenced");
    assert!(!resumed.transferring && !resumed.paused);
    assert_eq!(resumed.network_bytes, PIECE as u64);
    assert_eq!(
        trial.driver.start_transfer(&original),
        Err(DriverError::Unauthorized)
    );
    assert_eq!(trial.driver.start_transfer(&trial.task()), Ok(()));
    wait_for_pieces(&trial, pieces);
    format.check_extended_download(&trial.directory);
    trial.retire();
    seed.close();
}

#[test]
fn v1_revalidates_the_retained_piece_before_extending_to_the_short_final_piece() {
    include_last_file(Format::V1);
}

#[test]
fn v2_requires_a_new_transfer_grant_after_adding_another_padded_file() {
    include_last_file(Format::V2);
}
