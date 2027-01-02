//! Leave a real reply and a separate missing interval on the dying host.
//! Reusing the serial for different bytes exposes cross-session delivery.

use super::{
    super::Trial,
    FIRST_AVAILABLE,
    layout::{self, PIECE},
    poll, process,
};
use ito_domain::{Binding, ByteRange, Selection};
use ito_ports::{
    playback::{PieceRequest, PlaybackDriver, ReadId},
    store::StoreFailure,
};
use ito_runtime::{playback::RangeStatus, scheduler::Capacity};
use std::time::{Duration, Instant};

// Reserve the final two serials for direct calls after the runtime has
// issued its last read. The same pair is available on a fresh binding.
fn held(binding: Binding, choice: &Selection) -> PieceRequest {
    PieceRequest {
        file: choice.files()[0],
        binding,
        selection: choice.key(),
        range: None,
        read_id: ReadId::new(u64::MAX - 1).expect("penultimate read"),
        index: FIRST_AVAILABLE,
    }
}

pub(super) fn interrupt(trial: &Trial<()>, choice: &Selection) -> ! {
    let task = trial.task();
    let task_id = task.execution().task;
    let mut reads = trial
        .host
        .files(&trial.root)
        .playback(trial.client.scope, task_id, choice.key(), &trial.driver)
        .expect("running grant");
    let a = reads.open(choice.files()[0]).expect("first reader");
    let b = reads.open(choice.files()[0]).expect("second reader");
    let deadline = Instant::now() + Duration::from_secs(20);
    let head = reads.seek(a, 0, 17, deadline).expect("missing head");
    let overlap = reads.seek(b, 2, 31, deadline).expect("missing overlap");
    let gap = ByteRange::new(2, 33).expect("overlap");
    assert!(matches!(reads.poll(head), Ok(RangeStatus::Waiting(_))));
    assert_eq!(reads.poll(overlap), Ok(RangeStatus::Waiting(gap)));
    assert_eq!(trial.host.scheduler.playback_bytes(), Ok(48));
    reads.cancel(head).expect("withdraw one interest");
    assert_eq!(reads.poll(head), Err(StoreFailure::StalePlan.into()));

    // Service the interior piece's alert by polling the missing interval.
    // No call to poll_piece can consume the interior reply.
    let driver = &trial.driver;
    let stats = || driver.disk_stats(trial.binding).expect("playback counters");
    let before = stats();
    let request = held(trial.binding, choice);
    driver.request_piece(request, 0).expect("held piece");
    let issued = stats();
    poll("unclaimed playback reply", || {
        assert_eq!(reads.poll(overlap), Ok(RangeStatus::Waiting(gap)));
        let after = stats();
        assert!(after.collections > issued.collections);
        (after.v1_hashes > before.v1_hashes || after.v2_leaf_hashes > before.v2_leaf_hashes)
            .then_some(())
    });
    assert_eq!(trial.host.scheduler.playback_bytes(), Ok(31));
    assert_eq!(trial.task(), task);
    process::barrier("unclaimed");
    // Only the damaged two-seed case resumes this host. Keep the good
    // reply outstanding across the failure of its immediate neighbor.
    let stage = if let Some(grant) = super::sharing::prior(&trial.host, &task) {
        super::sharing::fault(trial, grant);
        "upload fault"
    } else {
        suspect(trial, request);
        "suspect"
    };
    assert_eq!(trial.task(), task);
    process::barrier(stage);
    drop(reads);
    panic!("host survived the pending playback barrier");
}

fn suspect(trial: &Trial<()>, good: PieceRequest) {
    let driver = &trial.driver;
    let bad = PieceRequest {
        read_id: ReadId::new(u64::MAX).expect("last read"),
        index: good.index + 1,
        ..good
    };
    assert_eq!(driver.have(trial.binding, bad.index), Ok(true));
    driver.request_piece(bad, 0).expect("neighboring read");
    let failure = poll("detect changed byte", || match driver.poll_piece(bad) {
        Ok(None) => None,
        Ok(Some(_)) => panic!("delivered a damaged piece"),
        Err(error) => Some(error),
    });
    assert_eq!(
        failure,
        StoreFailure::PieceRecheckRequired {
            piece_index: bad.index,
        }
    );
    assert_eq!(driver.poll_piece(bad), Err(StoreFailure::StalePlan));
    assert!(
        driver
            .pump(trial.binding)
            .expect("quarantine")
            .needs_recheck
    );
    assert_eq!(driver.have(trial.binding, good.index), Ok(true));
    assert_eq!(driver.have(trial.binding, bad.index), Ok(false));
}

fn reject_old(trial: &Trial<()>, old: PieceRequest) {
    let driver = &trial.driver;
    assert_ne!(old.binding, trial.binding);
    assert_eq!(
        driver.request_piece(old, 0),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(driver.poll_piece(old), Err(StoreFailure::Unauthorized));
    assert_eq!(driver.cancel_piece(old), Err(StoreFailure::Unauthorized));
}

pub(super) fn paused(trial: &Trial<()>, choice: &Selection, original: Binding) -> PieceRequest {
    let task = trial.task();
    let old = held(original, choice);
    reject_old(trial, old);
    let mut reads = trial
        .host
        .files(&trial.root)
        .playback(
            trial.client.scope,
            task.execution().task,
            choice.key(),
            &trial.driver,
        )
        .expect("empty group");
    assert_eq!(
        reads.open(choice.files()[0]),
        Err(StoreFailure::StalePlan.into())
    );
    reads.close().expect("no lease");
    let next = PieceRequest {
        file: choice.files()[0],
        binding: trial.binding,
        ..old
    };
    assert_eq!(
        trial.driver.request_piece(next, 0),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(trial.host.scheduler.playback_bytes(), Ok(0));
    assert_eq!(trial.host.scheduler.usage(), Ok(Capacity::default()));
    assert_eq!(trial.task(), task);
    old
}

pub(super) fn replace(trial: &Trial<()>, choice: &Selection, old: PieceRequest) -> PieceRequest {
    let task = trial.task();
    let driver = &trial.driver;
    let next = PieceRequest {
        file: choice.files()[0],
        binding: trial.binding,
        index: old.index + 1,
        ..old
    };
    assert_eq!(driver.poll_piece(next), Err(StoreFailure::StalePlan));
    driver.request_piece(next, 0).expect("reuse serial");
    reject_old(trial, old);
    let actual = poll("new reply", || driver.poll_piece(next).expect("read"));
    let file = choice
        .manifest()
        .file(choice.files()[0])
        .expect("middle file");
    let start = next.index as usize * PIECE - file.offset() as usize;
    let data = layout::middle_bytes();
    let expected = &data[start..start + PIECE];
    assert!(*expected != data[start - PIECE..start]);
    assert!(actual == expected);
    assert_eq!(driver.poll_piece(next), Err(StoreFailure::StalePlan));
    let pending = PieceRequest {
        file: choice.files()[0],
        binding: trial.binding,
        read_id: ReadId::new(u64::MAX).expect("last read"),
        ..old
    };
    driver.request_piece(pending, 0).expect("before pause");
    assert_eq!(trial.task(), task);
    pending
}

pub(super) fn revoked(trial: &Trial<()>, request: PieceRequest) {
    let driver = &trial.driver;
    assert_eq!(driver.poll_piece(request), Err(StoreFailure::StalePlan));
    driver.cancel_piece(request).expect("idempotent cleanup");
    assert_eq!(trial.host.scheduler.playback_bytes(), Ok(0));
    assert_eq!(trial.host.scheduler.usage(), Ok(Capacity::default()));
}
