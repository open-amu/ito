//! Recheck the complete expected payload slice on every borrow. A stale
//! generation, an unreturned buffer or a timeout invalidates the trial.

use super::{Task, Trial};
use crate::playback::check;
use ito_domain::FileId;
use ito_fs::Root;
use ito_ports::{acceptance::EngineService, playback::PlaybackDriver, store::StoreFailure};
use ito_runtime::{
    Playback, WorkerError,
    playback::{RangeStatus, ReadTicket},
};
use ito_sqlite::SqliteStore;
use std::time::{Duration, Instant};

pub(super) type Group<'a, D> = Playback<'a, SqliteStore, Root, D>;

pub(super) fn group<'a, D: PlaybackDriver>(
    trial: &'a Trial,
    task: &Task,
    driver: &'a D,
) -> Group<'a, D> {
    trial
        .host
        .files(&trial.root)
        .playback(
            trial.client.scope,
            task.execution().task,
            task.confirmed_selection().expect("confirmed"),
            driver,
        )
        .expect("open playback")
}

pub(super) fn file() -> FileId {
    FileId::new(1).expect("single payload")
}

pub(super) fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(20)
}

pub(super) fn stale(group: &mut Group<'_, impl PlaybackDriver>, ticket: ReadTicket) {
    assert_eq!(
        group.poll(ticket),
        Err(WorkerError::Storage(StoreFailure::StalePlan))
    );
}

pub(super) fn revoke(
    trial: &Trial,
    task: &Task,
    group: &mut Group<'_, impl PlaybackDriver>,
    live: ReadTicket,
) -> u128 {
    let reserved = || {
        trial
            .host
            .scheduler
            .playback_bytes()
            .expect("buffer ledger")
    };
    assert!(reserved() > 0);
    let pause = trial
        .client
        .pause(3, task.execution().task, task.control_version());
    trial
        .host
        .service
        .submit(pause)
        .expect("withdraw read authorization");
    let revoked = Instant::now();
    stale(group, live);
    assert_eq!(reserved(), 0);
    revoked.elapsed().as_nanos()
}

pub(super) struct Ticket {
    pattern: u8,
    offset: usize,
    length: usize,
    start: Instant,
    first: u128,
    tail: u128,
    stalled: u128,
}

impl Ticket {
    pub(super) fn new(pattern: u8, offset: usize, length: usize, start: Instant) -> Self {
        Self {
            pattern,
            offset,
            length,
            start,
            first: 0,
            tail: 0,
            stalled: 0,
        }
    }

    pub(super) fn consume(
        &mut self,
        group: &mut Group<'_, impl PlaybackDriver>,
        ticket: ReadTicket,
        cut: usize,
        chunk: usize,
    ) -> bool {
        let before = Instant::now();
        match group.poll(ticket).expect("delivery") {
            RangeStatus::Ready(bytes) => {
                self.tail = self.start.elapsed().as_nanos();
                if cut == 0 {
                    self.first = self.tail;
                    self.stalled = self.first;
                } else {
                    self.stalled += before.elapsed().as_nanos();
                }
                assert_eq!(bytes.len(), self.length);
                check(&bytes[cut..cut + chunk], (self.offset + cut) as i64);
                true
            }
            RangeStatus::Waiting(_) => false,
            RangeStatus::TimedOut(_) => panic!("missed playback deadline"),
        }
    }

    pub(super) fn report(&self) {
        println!(
            "ticket {} {} {} {} {}",
            self.pattern, self.first, self.tail, self.stalled, self.length
        );
    }
}
