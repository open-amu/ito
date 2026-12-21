//! An old host acknowledges a durable pause only after flushing its pins.
//! Its replacement must prove possession before asking the peer for payload.

use super::super::{
    DriverError, Trial,
    transfer::{middle, verify, wait_for_pieces},
};
use super::{
    FIRST_AVAILABLE, Launch, Role,
    layout::{self, PIECE},
    poll,
    process::barrier,
    session::{reject_live_handoff, start},
};
use ito_domain::{Completion, Selection, SharingCondition, SharingDecision, SharingGoal};
use ito_ports::{acceptance::EngineService, control::Progress};
use ito_runtime::WorkerError;
use std::time::{Duration, Instant};

pub(super) fn capture(launch: Launch<'_>) {
    let trial = start(&launch, Role::Capture);
    let choice = middle(&trial, launch.format);
    let selected = trial.select(choice);
    trial
        .driver
        .start_transfer(&selected)
        .expect("first transfer");
    let first = wait_for_pieces(&trial, FIRST_AVAILABLE..FIRST_AVAILABLE + 1);
    assert_eq!(first.network_bytes, PIECE as u64);
    trial.motion(
        trial
            .client
            .pause(3, launch.task, selected.control_version()),
        true,
    );
    let worker = trial.host.checkpoints(&trial.driver);
    assert_eq!(worker.completion(trial.binding), Ok(Completion::Incomplete));
    let saved = worker.capture(trial.binding).expect("durable checkpoint");
    let mut expected = vec![false; first.manifest.piece_count() as usize];
    expected[FIRST_AVAILABLE as usize] = true;
    assert_eq!(saved.verified(), expected);
    assert_eq!(saved.stats().downloaded_bytes(), first.network_bytes);
    assert!(saved.stats().is_complete());
    let sealed = trial.task();
    assert_eq!(worker.capture(trial.binding), Ok(saved));
    assert_eq!(trial.task(), sealed);
    reject_live_handoff(&trial, &launch);
    barrier("saved");
    panic!("issuing host was not killed");
}

pub(super) fn restart(launch: Launch<'_>) {
    let trial = start(&launch, Role::Restart);
    let choice = middle(&trial, launch.format);
    // A v2-only magnet must collect the piece proof before a pause
    // disconnects its sole metadata peer. Payload is still forbidden.
    poll("restart proof", || {
        let observed = trial.driver.pump(trial.binding).expect("collect proofs");
        assert_eq!(observed.network_bytes, 0);
        assert!(!observed.transferring);
        trial
            .driver
            .restart_ready(trial.binding, FIRST_AVAILABLE)
            .expect("restart proof")
            .then_some(())
    });
    assert_eq!(trial.drive(), Progress::Applied);
    let controls = trial.host.controls(&trial.driver);
    assert_eq!(
        controls.drive_selection(trial.binding, &trial.root),
        Ok(Progress::Uncertain)
    );
    assert_eq!(trial.drive(), Progress::Applied);
    let paused = trial.task();
    assert_eq!(paused.confirmed_selection(), Some(choice.key()));
    assert_eq!(paused.writers().binding_paused(trial.binding), Some(true));
    assert_eq!(trial.driver.have(trial.binding, FIRST_AVAILABLE), Ok(false));
    let mut worker = trial.host.checkpoints(&trial.driver);
    assert_eq!(
        worker.capture(trial.binding),
        Err(WorkerError::CheckpointRecheckRequired(trial.binding))
    );
    poll("checkpoint candidates", || {
        worker
            .recheck(trial.binding)
            .expect("recheck")
            .then_some(())
    });
    let recovered = trial
        .driver
        .have(trial.binding, FIRST_AVAILABLE)
        .expect("fresh picker");
    let observed = trial.driver.pump(trial.binding).expect("rechecked");
    assert!(observed.paused && !observed.transferring && observed.idle && observed.checked);
    assert_eq!(observed.network_bytes, 0);
    assert_eq!(worker.completion(trial.binding), Ok(Completion::Incomplete));
    let rebuilt = trial.task();
    assert!(!rebuilt.rechecking());
    let sealed = worker
        .capture(trial.binding)
        .expect("replay rechecked capture");
    assert_eq!(trial.task(), rebuilt);
    assert_eq!(sealed.serial().get(), 1);
    assert_eq!(sealed.stats().last_sample().binding, trial.binding);
    assert_eq!(sealed.stats().last_sample().downloaded_bytes, 0);
    assert_eq!(sealed.stats().downloaded_bytes(), PIECE as u64);
    assert!(!sealed.stats().is_complete());
    assert_eq!(sealed.verified()[FIRST_AVAILABLE as usize], recovered);
    assert_eq!(
        sealed.verified().iter().filter(|bit| **bit).count(),
        usize::from(recovered)
    );
    assert_eq!(
        trial.driver.start_transfer(&paused),
        Err(DriverError::Unauthorized)
    );
    barrier(if recovered { "verified" } else { "missing" });

    let resumed = trial.motion(
        trial
            .client
            .resume(4, launch.task, paused.control_version()),
        false,
    );
    trial.driver.start_transfer(&resumed).expect("allow peer");
    let selected = launch.format.selected_pieces();
    let transfer = wait_for_pieces(&trial, selected.clone());
    let saved = usize::from(recovered) * PIECE;
    let bytes = transfer.network_bytes as usize;
    assert!(
        bytes >= layout::middle_bytes().len() - saved && bytes <= selected.len() * PIECE - saved
    );
    assert_eq!(worker.completion(trial.binding), Ok(Completion::WantedOnly));
    let ratio = SharingGoal::any(&[SharingCondition::Ratio {
        uploaded: 1,
        downloaded: 1,
    }])
    .expect("ratio");
    let assessment = worker
        .sharing(trial.binding, &ratio)
        .expect("post-crash totals");
    assert_eq!(assessment.decision(), SharingDecision::HoldForRatio);
    assert_eq!(assessment.completion(), Completion::WantedOnly);
    assert_eq!(
        assessment.stats().downloaded_bytes(),
        PIECE as u64 + transfer.network_bytes
    );
    assert!(!assessment.eligible());
    assert!(
        !worker
            .sharing(trial.binding, &SharingGoal::CONTINUOUS)
            .expect("partial")
            .eligible()
    );
    launch.format.check_download(&trial.directory);
    read_all(&trial, &choice);

    // The replacement clock starts at zero. Count only its new network
    // bytes, including a replacement for any discarded corrupt piece.
    let paused = trial.motion(
        trial
            .client
            .pause(5, launch.task, resumed.control_version()),
        true,
    );
    let complete = worker.capture(trial.binding).expect("finished capture");
    assert_eq!(complete.serial().get(), 2);
    assert_eq!(
        complete.stats().downloaded_bytes(),
        PIECE as u64 + transfer.network_bytes
    );
    assert!(!complete.stats().is_complete());
    assert_eq!(complete.stats().ratio(), None);
    for (index, bit) in complete.verified().iter().enumerate() {
        assert_eq!(*bit, selected.contains(&(index as u32)));
    }
    let files = trial.host.files(&trial.root);
    let remove = trial
        .client
        .remove(6, launch.task, paused.control_version());
    trial.host.service.submit(remove).expect("remove");
    assert_eq!(files.release(launch.task), Ok(false));
    assert_eq!(trial.drive(), Progress::Drained);
    assert_eq!(files.release(launch.task), Ok(true));
    trial.driver.close().expect("join session");
    trial.root.close();
    trial.host.close();
}

fn read_all(trial: &Trial<()>, choice: &Selection) {
    let task = trial.binding.attempt.execution.task;
    let files = trial.host.files(&trial.root);
    let expected = layout::middle_bytes();
    let mut playback = files
        .playback(trial.client.scope, task, choice.key(), &trial.driver)
        .expect("authorized");
    let reader = playback.open(choice.files()[0]).expect("selected member");
    let deadline = Instant::now() + Duration::from_secs(40);
    let ticket = playback
        .seek(reader, 0, expected.len() as i64, deadline)
        .expect("whole file");
    verify(&mut playback, ticket, &expected);
    playback.close().expect("release read lease");
}
