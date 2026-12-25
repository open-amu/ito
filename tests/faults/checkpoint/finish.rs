//! The peer's missing pieces are published only after the new picker has
//! reported its own verdict. Long-term intent alone cannot resume a writer.

use super::{
    super::{
        Trial,
        transfer::{verify, wait_for_pieces},
    },
    Launch,
    layout::{self, PIECE},
};
use ito_domain::{
    Binding, Completion, ControlEffect, Desired, Selection, SharingCondition, SharingDecision,
    SharingGoal,
};
use ito_ports::{acceptance::EngineService, control::Progress};
use ito_runtime::scheduler::Capacity;
use std::time::{Duration, Instant};

pub(super) fn complete(
    trial: Trial<()>,
    launch: &Launch<'_>,
    choice: &Selection,
    recovered: bool,
    original: Binding,
) {
    let mut host = trial
        .driver
        .transfer_waiter(trial.binding)
        .expect("new subscription");
    assert_eq!(host.wait(Duration::ZERO), Ok(false));
    let paused = trial
        .driver
        .pump(trial.binding)
        .expect("initial observation");
    assert!(paused.paused && !paused.transferring && paused.checked);
    let prior = (!launch.drained).then(|| super::playback::paused(&trial, choice, original));
    let worker = trial.host.checkpoints(&trial.driver);
    let before = trial.task();
    let resumed = match before.desired() {
        Desired::Paused => {
            assert_eq!(trial.drive(), Progress::Idle);
            trial.motion(
                trial
                    .client
                    .resume(4, launch.task, before.control_version()),
                false,
            )
        }
        Desired::Run => {
            assert_eq!(
                before.binding_action(trial.binding),
                Some(ControlEffect::Resume)
            );
            assert_eq!(trial.drive(), Progress::Applied);
            let resumed = trial.task();
            assert_eq!(resumed.desired(), Desired::Run);
            assert_eq!(resumed.control_version(), before.control_version());
            assert_eq!(resumed.revision().get(), before.revision().get() + 1);
            assert_eq!(resumed.writers().binding_paused(trial.binding), Some(false));
            resumed
        }
        Desired::Removed => panic!("unexpected removal"),
    };
    trial.driver.start_transfer(&resumed).expect("allow peer");
    let selected = launch.format.selected_pieces();
    let transfer = wait_for_pieces(&trial, selected.clone());
    assert_eq!(host.wait(Duration::ZERO), Ok(true));
    let saved = launch.source.bytes() as usize - usize::from(!recovered) * PIECE;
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
    assert_eq!(
        assessment.decision(),
        if launch.drained {
            SharingDecision::Continue
        } else {
            SharingDecision::HoldForRatio
        }
    );
    assert_eq!(assessment.completion(), Completion::WantedOnly);
    assert_eq!(
        assessment.stats().downloaded_bytes(),
        launch.source.bytes() + transfer.network_bytes
    );
    assert!(!assessment.eligible());
    assert!(
        !worker
            .sharing(trial.binding, &SharingGoal::CONTINUOUS)
            .expect("partial")
            .eligible()
    );
    launch.format.check_download(&trial.directory);
    read_all(&trial, choice);
    let pending = prior.map(|old| super::playback::replace(&trial, choice, old));

    // The replacement clock starts at zero. Count only its new network
    // bytes, including a replacement for any discarded corrupt piece.
    let shared = super::sharing::check_ratio(&trial, launch.drained);
    let paused = trial.motion(
        trial
            .client
            .pause(5, launch.task, resumed.control_version()),
        true,
    );
    if let Some(request) = pending {
        super::playback::revoked(&trial, request);
    }
    let complete = worker.capture(trial.binding).expect("finished capture");
    // Sharing sealed an open sample. Draining consumes its own serial
    // even if the two byte counts have not changed.
    assert_eq!(complete.serial().get(), 2 + u64::from(shared));
    assert_eq!(
        complete.stats().uploaded_bytes(),
        assessment.stats().uploaded_bytes()
    );
    assert_eq!(
        complete.stats().downloaded_bytes(),
        launch.source.bytes() + transfer.network_bytes
    );
    assert_eq!(complete.stats().is_complete(), launch.drained);
    assert_eq!(complete.stats().ratio(), assessment.stats().ratio());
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
    assert_eq!(
        host.wait(Duration::ZERO),
        Err(ito_libtorrent::DriverError::Closed)
    );
    assert_eq!(files.release(launch.task), Ok(true));
    assert_eq!(trial.host.scheduler.usage(), Ok(Capacity::default()));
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
    let overlapping = playback.open(choice.files()[0]).expect("new reader");
    let slice = playback
        .seek(overlapping, 2, 31, deadline)
        .expect("overlap");
    assert_eq!(
        trial.host.scheduler.playback_bytes(),
        Ok(expected.len() + 31)
    );
    verify(&mut playback, ticket, &expected);
    verify(&mut playback, slice, &expected[2..33]);
    playback.close().expect("release read lease");
    assert_eq!(trial.host.scheduler.playback_bytes(), Ok(0));
    assert_eq!(trial.host.scheduler.usage(), Ok(Capacity::default()));
}
