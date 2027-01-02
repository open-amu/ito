//! Physical pins outlive a writer and its authority. The playback contracts
//! exercise the same transitions with selected, verified readers.

use super::*;
use ito_domain::{FileId, ManifestId, SelectionKey, SelectionVersion};
use ito_ports::playback::PlaybackStore;
use ito_runtime::{
    Files, Service,
    scheduler::{Capacity, Limits, Scheduler},
};
use std::io::Read;

#[test]
fn reader_close_is_required_after_stop_and_retained_files_cannot_be_overwritten() {
    let (db, host, client, dir, root) = setup();
    let files = host.files(&root);
    let (first, group) = accepted(&host, client, &root);
    let key = SelectionKey {
        manifest_id: ManifestId::new(1).expect("manifest"),
        selection_version: SelectionVersion::INITIAL,
    };
    let file = FileId::new(1).expect("file");
    let grant = |scope| host.store.playback_grant(scope, first.task, key, file);
    assert_eq!(grant(client.scope), Err(StoreFailure::StalePlan));
    let driver = Driver::new(&host);
    let attempt = host
        .delivery(&driver)
        .dispatch_files(first.task, &root)
        .expect("writer");
    // A physical payload without a confirmed selection is never playable.
    assert_eq!(grant(client.scope), Err(StoreFailure::StalePlan));
    assert_eq!(grant(host.client(2).scope), Err(StoreFailure::Unauthorized));
    assert_eq!(
        root.reader(&group, 1).err(),
        Some(StoreFailure::Unauthorized)
    );
    let mut a = root.reader(&group, 0).expect("reader A");
    let b = root.reader(&group, 0).expect("reader B");
    let mut data = [0; 4];
    a.read_exact(&mut data).expect("physical payload");
    assert_eq!(&data, b"kept");
    remove(&host, client, first);
    assert_eq!(grant(client.scope), Err(StoreFailure::StalePlan));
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
fn sealing_requires_both_a_drained_queue_and_a_proof_under_exclusion() {
    use ito_runtime::shutdown::{Shutdown, ShutdownState};
    use std::time::Duration;
    let (db, host, client, _dir, root) = setup();
    let (first, group) = accepted(&host, client, &root);
    let driver = Driver::new(&host);
    let attempt = host
        .delivery(&driver)
        .dispatch_files(first.task, &root)
        .expect("writer");
    let lease = root.reader(&group, 0).expect("physical lease");
    let queued = host
        .service
        .enqueue(client.create(2, 4, 5))
        .expect("admitted");
    driver.stop();
    let snapshot = host.snapshot(client.scope, first.task);
    let binding = Binding {
        attempt,
        id: BindingId::new(9).expect("bound"),
    };
    let mut shutdown = Shutdown::new(host.store.as_ref(), host.history, &host.scheduler, &Stopped);
    assert_eq!(shutdown.close(Duration::ZERO), Ok(ShutdownState::TimedOut));
    let reply = queued.run();
    assert_eq!(
        reply.result(),
        Err(ServiceError::Storage(StoreFailure::Closed))
    );
    drop(reply);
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
    let manifest = host
        .store
        .manifest(host.history, active.task)
        .expect("active");
    let reader = root.reader(&manifest, 0).expect("independent pin");

    // Size the ordinary lane to fill its byte and message budgets together.
    let request = client.create(4, 5, 6);
    let sample = host.service.enqueue(request.clone()).expect("one request");
    let charge = host.scheduler.usage().expect("charge");
    assert_eq!(charge.messages, 1);
    drop(sample);
    let full = Capacity {
        messages: 960,
        bytes: 960 * charge.bytes,
    };
    let reserve = Capacity {
        messages: 64,
        bytes: 512 * 1024,
    };
    let total = Capacity {
        messages: full.messages + reserve.messages,
        bytes: full.bytes + reserve.bytes,
    };
    let scheduler = Scheduler::new(Limits::new(total, reserve, 32).expect("limits"));
    let service = Service::new(host.store.clone(), host.session, &scheduler);
    let files = Files::new(&*host.store, host.history, &root, host.session, &scheduler);
    let queued: Vec<_> = (0..full.messages)
        .map(|_| service.enqueue(request.clone()).expect("available"))
        .collect();
    assert_eq!(scheduler.usage(), Ok(full));
    assert_eq!(
        service.enqueue(request).err(),
        Some(ServiceError::Storage(StoreFailure::Busy))
    );
    assert_eq!(files.release(first.task), Ok(true));
    assert_eq!(scheduler.usage(), Ok(full));
    assert_eq!(counts(&db), (2, 66, 64));
    drop(queued);
    driver.stop();
    assert!(matches!(root.drain(&manifest), Err(StoreFailure::Busy)));
    reader.close().expect("independent close");
    root.drain(&manifest).expect("drained").close();
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
}
