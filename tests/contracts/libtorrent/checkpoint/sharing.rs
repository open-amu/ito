//! Full possession and sharing policy must agree on the same observation.
//! No eligibility query may change intent, lift the upload ban or seal a row.

use super::{Completion, StoreFailure, Trial, file, paths, pieces, read, reselection};
use ito_domain::{SharingCondition, SharingDecision, SharingGoal};
use std::fs;

#[test]
fn eligible_content_immediately_loses_eligibility_on_a_failed_read_and_never_credits_offline_bytes()
{
    let trial = Trial::new(pieces::metadata(), 64);
    let selection = trial.choose(&[file(2)]);
    let task = trial.accept(2, selection.clone());
    let host = &trial.host;
    let worker = host.checkpoints(&trial.driver);
    let writer = trial.binding;
    let continuous = SharingGoal::CONTINUOUS;
    let partial = worker.sharing(writer, &continuous).expect("empty picker");
    assert_eq!(partial.completion(), Completion::Incomplete);
    assert!(!partial.eligible());
    for (index, data) in [(0, pieces::first()), (1, b"aaatail".to_vec())] {
        trial
            .driver
            .submit_piece(&task, index, data)
            .expect("valid");
        trial.settle();
    }
    let full = worker.sharing(writer, &continuous).expect("complete");
    assert_eq!(full.completion(), Completion::AllVerified);
    assert_eq!(full.stats().downloaded_bytes(), 0);
    assert_eq!(full.stats().uploaded_bytes(), 0);
    assert!(full.eligible());
    let ratio = SharingGoal::any(&[SharingCondition::Ratio {
        uploaded: 1,
        downloaded: 1,
    }])
    .expect("goal");
    for (goal, decision) in [
        (SharingGoal::MANUAL_STOP, SharingDecision::Stop),
        (ratio, SharingDecision::HoldForRatio),
    ] {
        let held = worker.sharing(writer, &goal).expect("policy");
        assert!(!held.eligible());
        assert_eq!(held.decision(), decision);
    }
    assert_eq!(trial.snapshot(), task);
    let (_, edge) = paths(&trial);
    fs::write(edge, b"BAD").expect("edit boundary");
    assert_eq!(
        read(&trial, &selection),
        Err(StoreFailure::PieceRecheckRequired { piece_index: 0 })
    );
    let suspect = worker.sharing(writer, &continuous).expect("loss");
    assert_eq!(suspect.completion(), Completion::Incomplete);
    assert!(!suspect.eligible());
    assert_eq!(trial.snapshot(), task);
    reselection::pause(&trial, 3);
    let updated = worker.capture(writer).expect("seal suspect set");
    assert!(updated.needs_recheck());
    assert_eq!(updated.verified(), [false, true]);
    assert_eq!(worker.capture(writer), Ok(updated));
    trial.driver.close().expect("close");
}

#[test]
fn an_observed_pause_blocks_sharing_even_when_every_piece_is_verified() {
    let trial = Trial::new(pieces::metadata(), 64);
    let task = trial.confirm(&[file(2)]);
    for (index, data) in [(0, pieces::first()), (1, b"aaatail".to_vec())] {
        trial
            .driver
            .submit_piece(&task, index, data)
            .expect("valid");
        trial.settle();
    }
    reselection::pause(&trial, 3);
    let host = &trial.host;
    let worker = host.checkpoints(&trial.driver);
    let held = worker
        .sharing(trial.binding, &SharingGoal::CONTINUOUS)
        .expect("held");
    assert_eq!(held.completion(), Completion::AllVerified);
    assert_eq!(held.decision(), SharingDecision::Continue);
    assert!(!held.eligible());
    trial.driver.close().expect("close");
}
