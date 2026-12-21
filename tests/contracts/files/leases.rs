//! Authorization controls new reads. Only actual reader close frees a
//! physical lease, even after a stop, grant revocation or expiry.

use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use ito_ports::clock::Clock;
use ito_runtime::Files;

#[test]
fn reader_close_is_required_after_stop_and_retained_files_cannot_be_overwritten() {
    let (db, host, client, dir, root) = setup();
    let files = host.files(&root);
    let (first, group) = accepted(&host, client, &root);
    assert!(files.reader(client.scope, first.task, 0).is_err());
    let driver = Driver::new(&host);
    let attempt = host
        .delivery(&driver)
        .dispatch_files(first.task, &root)
        .expect("writer");
    assert!(files.reader(host.client(2).scope, first.task, 0).is_err());
    assert!(files.reader(client.scope, first.task, 1).is_err());
    let mut a = files.reader(client.scope, first.task, 0).expect("reader A");
    let b = files.reader(client.scope, first.task, 0).expect("reader B");
    let mut data = [0; 4];
    assert_eq!(a.read(&mut data), Ok(4));
    assert_eq!(&data, b"kept");
    remove(&host, client, first);
    assert!(files.reader(client.scope, first.task, 0).is_err());
    assert!(a.read(&mut data).is_err());
    driver.stop();
    assert_eq!(files.release(first.task), Ok(false));
    drained(&host, client, attempt);
    assert_eq!(host.recovery(&Offline).release(first.task), Ok(false));
    assert_eq!(files.release(first.task), Ok(false));
    a.close().expect("final audit");
    assert_eq!(files.release(first.task), Ok(false));
    assert_eq!(counts(&db), (1, 2, 2));
    b.close().expect("final audit");
    assert_eq!(files.release(first.task), Ok(true));
    assert_eq!(files.release(first.task), Ok(false));
    assert_eq!(counts(&db), (1, 2, 0));
    files
        .create(client.create(3, 4, 3), &targets())
        .expect("fresh owner");
    assert_eq!(
        fs::read(dir.path().join(group.name()).join("data/payload")).expect("retained"),
        b"kept"
    );
}

struct Time(AtomicU64);
impl Clock for Time {
    fn now(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

#[test]
fn expiry_or_revocation_blocks_reads_but_cannot_substitute_for_close() {
    for revoke in [true, false] {
        let (_db, host, client, _dir, root) = setup();
        let clock = Time(AtomicU64::new(1));
        let files = Files::new(
            host.store.as_ref(),
            host.history,
            &root,
            host.session,
            &host.scheduler,
            &clock,
        );
        let (first, group) = accepted(&host, client, &root);
        let driver = Driver::new(&host);
        host.delivery(&driver)
            .dispatch_files(first.task, &root)
            .expect("writer");
        let mut lease = files.reader(client.scope, first.task, 0).expect("lease");
        driver.stop();
        if revoke {
            host.store.revoke(client.scope.principal).expect("revoke");
        } else {
            clock.0.store(31, Ordering::SeqCst);
        }
        assert_eq!(
            lease.read(&mut [0; 4]),
            Err(ServiceError::Storage(StoreFailure::Unauthorized))
        );
        assert!(matches!(root.drain(&group), Err(StoreFailure::Busy)));
        lease.close().expect("final audit");
        root.drain(&group).expect("drained").close();
        assert_eq!(host.scheduler.usage().expect("released").messages, 0);
    }
}

#[test]
fn a_clock_correction_cannot_revive_an_expired_lease() {
    let (_db, host, client, _dir, root) = setup();
    let clock = Time(AtomicU64::new(10));
    let files = Files::new(
        host.store.as_ref(),
        host.history,
        &root,
        host.session,
        &host.scheduler,
        &clock,
    );
    let (first, _) = accepted(&host, client, &root);
    let driver = Driver::new(&host);
    host.delivery(&driver)
        .dispatch_files(first.task, &root)
        .expect("writer");
    let mut lease = files.reader(client.scope, first.task, 0).expect("lease");
    clock.0.store(40, Ordering::SeqCst);
    assert!(lease.read(&mut [0; 4]).is_err());
    clock.0.store(20, Ordering::SeqCst);
    assert!(lease.read(&mut [0; 4]).is_err(), "expired lease revived");
    lease.close().expect("final audit");
    driver.stop();
}

struct Stopped;
impl ito_ports::shutdown::ShutdownParticipant for Stopped {
    fn stop_reads(&self) -> Result<(), StoreFailure> {
        Ok(())
    }
    fn pause_drivers(&self) -> Result<(), StoreFailure> {
        Ok(())
    }
    fn finish(&self, _: std::time::Duration) -> Result<bool, StoreFailure> {
        Ok(true)
    }
}

#[test]
fn sealed_admission_blocks_further_reads_but_waits_for_actual_close() {
    use ito_runtime::shutdown::{Shutdown, ShutdownState};
    use std::time::Duration;
    let (db, host, client, _dir, root) = setup();
    let (first, group) = accepted(&host, client, &root);
    let driver = Driver::new(&host);
    let attempt = host
        .delivery(&driver)
        .dispatch_files(first.task, &root)
        .expect("writer");
    let mut lease = host
        .files(&root)
        .reader(client.scope, first.task, 0)
        .expect("lease");
    driver.stop();
    let snapshot = host.snapshot(client.scope, first.task);
    let binding = Binding {
        attempt,
        id: BindingId::new(9).expect("bound"),
    };
    let mut shutdown = Shutdown::new(host.store.as_ref(), host.history, &host.scheduler, &Stopped);
    assert_eq!(shutdown.close(Duration::ZERO), Ok(ShutdownState::TimedOut));
    assert_eq!(
        lease.read(&mut [0; 4]),
        Err(ServiceError::Storage(StoreFailure::Closed))
    );
    assert!(matches!(root.drain(&group), Err(StoreFailure::Busy)));
    lease.close().expect("final audit");
    use ito_ports::{
        files::DrainLease,
        shutdown::{ShutdownProof, StoppedWriter},
    };
    let wait = Duration::from_secs(5);
    assert_eq!(shutdown.close(wait), Err(StoreFailure::UnmatchedBinding));
    let drain = DrainLease::acquire(&root, group).expect("independent exclusion");
    let proof = || {
        ShutdownProof::new(
            StoppedWriter {
                history: host.history,
                binding,
            },
            snapshot.revision(),
            None,
            &drain,
        )
        .expect("proof under exclusive lock")
    };
    assert_eq!(
        shutdown.close_with_proofs(wait, &[proof(), proof()]),
        Err(StoreFailure::UnmatchedBinding)
    );
    let wrong = ShutdownProof::new(
        StoppedWriter {
            history: host.history,
            binding,
        },
        ito_domain::Revision::new(snapshot.revision().get() + 1).expect("wrong revision"),
        None,
        &drain,
    )
    .expect("well-formed statement");
    assert_eq!(
        shutdown.close_with_proofs(wait, &[wrong]),
        Err(StoreFailure::StalePlan)
    );
    let clean: bool = db
        .reader()
        .query_row("SELECT clean FROM shutdown_marker", [], |r| r.get(0))
        .expect("marker");
    assert!(!clean);
    assert_eq!(
        shutdown.close_with_proofs(wait, &[proof()]),
        Ok(ShutdownState::Clean)
    );
    let reopened = db.reopen();
    assert!(reopened.store.previously_clean());
    assert_eq!(counts(&db), (1, 2, 2));
}

#[test]
fn ordinary_saturation_cannot_starve_an_independent_group_release() {
    let (db, host, client, _dir, root) = setup();
    let (first, _) = accepted(&host, client, &root);
    remove(&host, client, first);
    let files = host.files(&root);
    let mut group = targets().to_vec();
    for index in 2..64 {
        let mut auxiliary = group[1].clone();
        auxiliary.path = format!("auxiliary-{index}");
        group.push(auxiliary);
    }
    let active = files
        .create(client.create(3, 10, 20), &group)
        .expect("other group");
    let driver = Driver::new(&host);
    host.delivery(&driver)
        .dispatch_files(active.task, &root)
        .expect("writing");
    let mut readers = Vec::new();
    loop {
        match files.reader(client.scope, active.task, 0) {
            Ok(lease) => readers.push(lease),
            Err(ServiceError::Storage(StoreFailure::Busy)) => break,
            Err(error) => panic!("unexpected lease failure {error}"),
        }
    }
    assert!(!readers.is_empty());
    let mut queued = Vec::new();
    loop {
        match host.service.enqueue(client.create(4, 5, 6)) {
            Ok(slot) => queued.push(slot),
            Err(ServiceError::Storage(StoreFailure::Busy)) => break,
            Err(error) => panic!("unexpected admission error {error}"),
        }
    }
    assert!(!queued.is_empty());
    assert_eq!(host.files(&root).release(first.task), Ok(true));
    assert_eq!(counts(&db), (2, 66, 64));
    drop(queued);
    drop(readers);
    driver.stop();
    assert_eq!(host.scheduler.usage().expect("empty").messages, 0);
}
