//! Verify that every reader and watch slot can be reacquired after a cycle.
//! A playback reservation alone would not prove subscription cleanup.

use crate::{LENGTH, Trial};
use ito_domain::FileId;
use ito_ports::{store::StoreFailure, watch::Filter};
use ito_runtime::{ServiceError, Watch, playback::RangeStatus, scheduler::Capacity};
use std::{
    num::NonZeroU16,
    time::{Duration, Instant},
};

pub(super) fn observe(trial: &Trial, count: u64) {
    let scope = trial.client.scope;
    let host = &trial.host;
    let watch = Watch::new(host.store.as_ref());
    let current = watch
        .snapshot(scope, Filter::All)
        .expect("open snapshot")
        .into_view(scope)
        .expect("whole profile");
    assert_eq!(current.rows().len() as u64, count);
    let cursor = current.cursor();
    let mut feed = watch
        .subscribe(scope, cursor, NonZeroU16::MAX)
        .expect("subscribe");
    let task = trial.task();
    let files = host.files(&trial.root);
    let mut readers = files
        .playback(
            scope,
            task.execution().task,
            task.confirmed_selection().expect("confirmed"),
            &trial.driver,
        )
        .expect("authorized");
    let reader = readers.open(FileId::new(1).expect("file")).expect("lease");
    let deadline = Instant::now() + Duration::from_secs(15);
    let offset = LENGTH - 4096;
    let ticket = readers
        .seek(reader, offset as i64, 4096, deadline)
        .expect("tail");
    loop {
        match readers.poll(ticket).expect("play") {
            RangeStatus::Waiting(_) => continue,
            RangeStatus::Ready(bytes) => {
                assert_eq!(bytes.len(), 4096);
                for (index, word) in bytes.as_chunks::<8>().0.iter().enumerate() {
                    let position = offset / 8 + index as u64 + 1;
                    let expected = position.wrapping_mul(0x9e37_79b9_7f4a_7c15);
                    assert_eq!(*word, expected.to_le_bytes());
                }
                break;
            }
            RangeStatus::TimedOut(_) => panic!("playback timed out"),
        }
    }
    assert!(host.scheduler.playback_bytes().expect("occupied") > 0);
    readers.close().expect("release");
    assert_eq!(host.scheduler.playback_bytes(), Ok(0));
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    assert!(
        feed.next_batch(scope, Duration::ZERO)
            .expect("caught up")
            .is_none()
    );
    feed.close();

    // Reacquire the entire per-profile watch allowance. One leaked slot
    // fails the first cycle instead of being discovered hours later.
    let acquire = || watch.subscribe(scope, cursor, NonZeroU16::MIN);
    let mut all: Vec<_> = (0..16).map(|_| acquire().expect("reuse slot")).collect();
    assert_eq!(
        acquire().err(),
        Some(ServiceError::Storage(StoreFailure::Busy))
    );
    for stream in &mut all {
        stream.close();
    }
}
