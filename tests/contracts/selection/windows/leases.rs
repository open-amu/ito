//! Permission to seek can end before the physical guard and scheduler slot
//! are returned. Neither a failed seek nor a clock change closes a reader.

use super::*;
use ito_ports::{
    files::{FileRoot, FileStore},
    shutdown::ShutdownParticipant,
};
use ito_runtime::{
    scheduler::Capacity,
    shutdown::{Shutdown, ShutdownState},
};

#[test]
fn removal_refuses_new_reads_and_release_waits_for_both_existing_readers() {
    let t = Trial::new();
    let driver = Pieces::new(&t, choice(&[file(7)]));
    let task = t.snapshot();
    let id = task.execution().task;
    let files = t.host.files(&t.root);
    let mut foreign = files
        .playback(t.host.client(2).scope, id, driver.key, &driver)
        .expect("group");
    assert_eq!(
        foreign.open(file(7)),
        Err(StoreFailure::Unauthorized.into())
    );
    let mut playback = driver.playback();
    assert_eq!(
        playback.open(file(u64::MAX)),
        Err(StoreFailure::Unauthorized.into())
    );
    assert_eq!(t.host.scheduler.usage(), Ok(Capacity::default()));
    let a = playback.open(file(7)).expect("reader A");
    let b = playback.open(file(7)).expect("reader B");
    let ticket = playback.seek(a, 0, 4, deadline()).expect("read");
    assert_eq!(playback.poll(ticket), Ok(RangeStatus::Waiting(gap(0, 4))));
    driver.reply(driver.requests.borrow()[0].0, b"kept");
    assert_eq!(playback.poll(ticket), Ok(RangeStatus::Ready(b"kept")));
    t.host
        .service
        .submit(t.client.remove(3, id, task.control_version()))
        .expect("remove");
    assert_eq!(playback.open(file(7)), Err(StoreFailure::StalePlan.into()));
    for reader in [a, b] {
        assert_eq!(
            playback.seek(reader, 0, 4, deadline()),
            Err(StoreFailure::StalePlan.into())
        );
    }
    assert_eq!(
        t.host.controls(&t.driver).drive(t.binding),
        Ok(Progress::Drained)
    );
    assert_eq!(t.host.scheduler.usage().expect("held").messages, 2);
    assert_eq!(files.release(id), Ok(false));
    playback.close_reader(a).expect("close A");
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
    assert_eq!(t.host.scheduler.usage().expect("held").messages, 1);
    assert_eq!(files.release(id), Ok(false));
    playback.close_reader(b).expect("close B");
    assert_eq!(t.host.scheduler.usage(), Ok(Capacity::default()));
    assert_eq!(files.release(id), Ok(true));
    assert_eq!(files.release(id), Ok(false));
    assert_eq!(driver.requests.borrow().len(), 1);
}

struct Stopped;

impl ShutdownParticipant for Stopped {
    fn stop_reads(&self) -> Result<(), StoreFailure> {
        Ok(())
    }
    fn pause_drivers(&self) -> Result<(), StoreFailure> {
        Ok(())
    }
    fn finish(&self, _: Duration) -> Result<bool, StoreFailure> {
        panic!("the reader has not yet closed");
    }
}

#[test]
fn revocation_or_sealed_admission_blocks_seek_but_cannot_substitute_for_close() {
    for seal in [false, true] {
        let t = Trial::new();
        let driver = Pieces::new(&t, choice(&[file(7)]));
        let id = t.binding.attempt.execution.task;
        let group = t.host.store.manifest(t.host.history, id).expect("group");
        let mut playback = driver.playback();
        let reader = playback.open(file(7)).expect("lease");
        t.driver.retire();
        let mut shutdown =
            Shutdown::new(&*t.host.store, t.host.history, &t.host.scheduler, &Stopped);
        let failure = if seal {
            assert_eq!(shutdown.close(Duration::ZERO), Ok(ShutdownState::TimedOut));
            StoreFailure::Closed
        } else {
            t.host
                .store
                .revoke(t.client.scope.principal)
                .expect("revoke");
            StoreFailure::Unauthorized
        };
        assert_eq!(playback.seek(reader, 0, 4, deadline()), Err(failure.into()));
        assert!(driver.requests.borrow().is_empty());
        assert_eq!(t.host.scheduler.usage().expect("held").messages, 1);
        assert!(matches!(t.root.drain(&group), Err(StoreFailure::Busy)));
        playback.close_reader(reader).expect("close");
        t.root.drain(&group).expect("drained").close();
        assert_eq!(t.host.scheduler.usage(), Ok(Capacity::default()));
    }
}

#[test]
fn correcting_wall_time_neither_extends_the_lease_nor_revives_an_expired_window() {
    let t = Trial::new();
    let driver = Pieces::new(&t, choice(&[file(7)]));
    let id = t.binding.attempt.execution.task;
    let group = t.host.store.manifest(t.host.history, id).expect("group");
    let mut playback = driver.playback();
    let reader = playback.open(file(7)).expect("lease");
    let expires = playback.lease_deadline(reader).expect("deadline");
    let ticket = playback.seek(reader, 0, 4, Instant::now()).expect("window");
    t.driver.retire();
    t.db.advance(30);
    assert_eq!(playback.poll(ticket), Ok(RangeStatus::TimedOut(gap(0, 4))));
    assert_eq!(playback.lease_deadline(reader), Ok(expires));
    t.db.rewind(20);
    assert_eq!(playback.poll(ticket), Ok(RangeStatus::TimedOut(gap(0, 4))));
    assert_eq!(playback.lease_deadline(reader), Ok(expires));
    assert!(driver.requests.borrow().is_empty());
    assert_eq!(t.host.scheduler.playback_bytes(), Ok(0));
    assert!(matches!(t.root.drain(&group), Err(StoreFailure::Busy)));
    playback.close_reader(reader).expect("close");
    assert_eq!(
        playback.seek(reader, 0, 4, deadline()),
        Err(StoreFailure::StalePlan.into())
    );
    t.root.drain(&group).expect("drained").close();
    assert_eq!(t.host.scheduler.usage(), Ok(Capacity::default()));
}
