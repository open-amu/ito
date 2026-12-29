//! An independent upload rereads the verified piece from disk. A mismatch
//! revokes the sender before any data crosses the encrypted connection.

use super::{
    FIRST_AVAILABLE, Format, Network, PIECE, Peers,
    receiver::{Request, request},
    sharing::apply,
};
use crate::{
    layout,
    transfer::{middle, wait_for_pieces},
};
use ito_domain::{SharingGoal, SharingPolicy};
use ito_libtorrent::DriverError;
use ito_ports::{
    acceptance::EngineService, control::Progress, files::SelectionInput, sharing::SharingReply,
    store::StoreFailure,
};
use std::fs::{self, OpenOptions};

#[test]
fn a_refused_upload_closes_the_grant_without_losing_the_verified_piece() {
    let (peers, magnet) = Peers::launch(Format::V1, Network::Swarm);
    let source = peers.source();
    let trial = source.trial(magnet);
    let task = trial.select(middle(&trial, Format::V1));
    let binding = trial.binding;
    let driver = &trial.driver;
    driver.start_transfer(&task).expect("download");
    wait_for_pieces(&trial, source.initial());
    let policy = SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS);
    let scratch = crate::ManagedDir::new().expect("private scratch");
    let other = scratch.path().join("other");
    let refused = |original: &std::path::Path, moved: bool| {
        apply(&trial, policy.clone(), SharingReply::Active);
        let before = trial.task();
        let totals = trial.storage.database.totals();
        if moved {
            fs::rename(original, &other).expect("move original");
        } else {
            fs::hard_link(original, &other).expect("additional link");
        }
        request(&trial, Request::Refused, 0);
        assert!(!driver.pump(binding).expect("healthy picker").needs_recheck);
        assert_eq!(driver.have(binding, FIRST_AVAILABLE), Ok(true));
        assert_eq!(driver.interrupted_transfer(binding), Ok(false));
        assert!(matches!(
            driver.check_transfer_files(&before),
            Err(DriverError::Storage(
                StoreFailure::Unauthorized | StoreFailure::Unavailable
            ))
        ));
        if moved {
            fs::rename(&other, original).expect("restore original");
        } else {
            fs::remove_file(&other).expect("remove extra link");
        }
        assert_eq!(driver.check_transfer_files(&before), Ok(()));
        assert_eq!(trial.task(), before);
        assert_eq!(trial.storage.database.totals(), totals);
        request(&trial, Request::Blocked, 0);
    };
    // A second link invalidates the pin even during a cached path audit.
    // That refusal consumes the cached audit before the moves. Windows
    // denies moves of open payloads and directories.
    let payload = &layout::payloads(&trial.directory, 1)[0];
    refused(payload, false);
    #[cfg(unix)]
    {
        refused(payload, true);
        refused(trial.directory.parent().expect("registered root"), true);
    }
    apply(&trial, policy, SharingReply::Active);
    request(&trial, Request::Interior, PIECE as u64);
    trial.retire();
    peers.close();
}

#[test]
fn a_bad_upload_read_retires_the_grant_until_recheck_and_reauthorization() {
    let (peers, magnet) = Peers::launch(Format::V1, Network::Swarm);
    let source = peers.source();
    let trial = source.trial(magnet);
    let choice = middle(&trial, Format::V1);
    let task = trial.select(choice.clone());
    let binding = trial.binding;
    let driver = &trial.driver;
    driver.start_transfer(&task).expect("download");
    wait_for_pieces(&trial, source.initial());
    let policy = SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS);
    apply(&trial, policy.clone(), SharingReply::Active);
    let offset = choice
        .manifest()
        .file(choice.files()[0])
        .expect("slot")
        .offset();
    let payload = &layout::payloads(&trial.directory, 1)[0];
    let file = OpenOptions::new()
        .write(true)
        .open(payload)
        .expect("payload");
    crate::corrupt_byte(&file, u64::from(FIRST_AVAILABLE) * PIECE as u64 - offset);
    drop(file);
    request(&trial, Request::Corrupt, 0);
    assert!(driver.pump(binding).expect("health").needs_recheck);
    assert_eq!(driver.have(binding, FIRST_AVAILABLE), Ok(false));
    assert_eq!(driver.have(binding, FIRST_AVAILABLE + 1), Ok(true));
    let worker = trial.host.checkpoints(driver);
    assert_eq!(worker.drive_sharing(binding), Ok(SharingReply::Stopped));
    let task_id = task.execution().task;
    let paused = trial.motion(trial.client.pause(3, task_id, task.control_version()), true);
    let checkpoint = worker.capture(binding).expect("discrepancy");
    assert!(checkpoint.needs_recheck());
    assert!(!checkpoint.verified()[FIRST_AVAILABLE as usize]);

    let replacement = choice
        .for_recheck(paused.latest_selection().expect("choice"))
        .expect("new check");
    let input = SelectionInput::new(binding, replacement).expect("same files");
    trial
        .host
        .files(&trial.root)
        .select(trial.select_request(4), input)
        .expect("recheck");
    trial
        .host
        .service
        .submit(
            trial
                .client
                .resume(5, task_id, trial.task().control_version()),
        )
        .expect("resume intent");
    assert_eq!(
        trial
            .host
            .controls(driver)
            .drive_selection(binding, &trial.root),
        Ok(Progress::Uncertain)
    );
    assert_eq!(trial.drive(), Progress::Applied);
    assert!(!driver.pump(binding).expect("new picker").needs_recheck);
    assert_eq!(driver.have(binding, FIRST_AVAILABLE), Ok(false));
    assert_eq!(trial.drive(), Progress::Applied);
    let resumed = trial.task();
    driver.start_transfer(&resumed).expect("reopen download");
    wait_for_pieces(&trial, source.initial());
    assert!(!driver.swarm(binding).expect("old grant").upload_enabled);
    apply(&trial, policy, SharingReply::Active);
    request(&trial, Request::Interior, PIECE as u64);
    trial.retire();
    peers.close();
}

#[test]
fn a_short_upload_read_preserves_the_ability_to_pause_and_remove() {
    let (peers, magnet) = Peers::launch(Format::V1, Network::Swarm);
    let source = peers.source();
    let trial = source.trial(magnet);
    let choice = middle(&trial, Format::V1);
    let task = trial.select(choice);
    let binding = trial.binding;
    trial.driver.start_transfer(&task).expect("download");
    wait_for_pieces(&trial, source.initial());
    apply(
        &trial,
        SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS),
        SharingReply::Active,
    );
    let payload = &layout::payloads(&trial.directory, 1)[0];
    OpenOptions::new()
        .write(true)
        .open(payload)
        .expect("payload")
        .set_len(0)
        .expect("unexpected EOF");
    request(&trial, Request::Corrupt, 0);
    let observed = trial.driver.pump(binding).expect("owner remains available");
    assert!(observed.needs_recheck);
    assert_eq!(trial.driver.have(binding, FIRST_AVAILABLE), Ok(false));
    let paused = trial.motion(
        trial
            .client
            .pause(3, task.execution().task, task.control_version()),
        true,
    );
    assert_eq!(paused.writers().binding_paused(binding), Some(true));
    let checkpoint = trial
        .host
        .checkpoints(&trial.driver)
        .capture(binding)
        .expect("failed read is recorded");
    assert!(checkpoint.needs_recheck());
    assert_eq!(checkpoint.stats().uploaded_bytes(), 0);
    assert!(!checkpoint.verified()[FIRST_AVAILABLE as usize]);
    trial.retire();
    peers.close();
}
