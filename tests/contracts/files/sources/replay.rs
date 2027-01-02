//! A receipt authenticates an ordered source list and the original file
//! group. Randomized seals cannot become part of the command fingerprint.

use super::*;
use ito_ports::{
    files::{FileIdentity, Target},
    store::ProfileId,
};
use ito_runtime::Files;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::sync_channel,
    },
    thread,
    time::Duration,
};

#[test]
fn replay_matches_original_values_tiers_order_and_attachment_mode_without_resealing() {
    let (db, host, client, _dir, root) = setup();
    let vault = Vault::default();
    let original = trackers(PRIMARY, FALLBACK, 1);
    let files = host.files(&root);
    let request = client.create(1, 2, 3);
    let submit = |list: &SourceList| {
        files
            .sources(&vault)
            .create(request.clone(), &targets(), list)
    };
    let receipt = submit(&original).expect("accept");
    assert_eq!(vault.issued(), 2);
    assert_eq!(submit(&original), Ok(receipt));
    let locked = Vault::with_gate(|step| {
        assert!(step == Step::Tag);
        Err(SourceError::KeyUnavailable)
    });
    assert_eq!(
        files
            .sources(&locked)
            .create(request.clone(), &targets(), &original),
        Err(SourceAdmissionError::Sources(SourceError::KeyUnavailable))
    );
    assert_eq!(
        host.service.receipt(client.scope, request.command.id()),
        Ok(Some(receipt))
    );
    for changed in [
        trackers(PRIMARY, FALLBACK, 0),
        trackers(FALLBACK, PRIMARY, 1),
        trackers(PRIMARY, "https://different.example/announce", 1),
        sources(),
    ] {
        assert_eq!(
            submit(&changed),
            Err(storage(StoreFailure::RequestConflict))
        );
    }
    let bare = Err(ServiceError::Storage(StoreFailure::RequestConflict));
    assert_eq!(files.create(request.clone(), &targets()), bare);
    assert_eq!(host.service.submit(request.clone()), bare);
    let mut reversed = targets();
    reversed.reverse();
    assert_eq!(
        files
            .sources(&vault)
            .create(request.clone(), &reversed, &original),
        Err(storage(StoreFailure::RequestConflict))
    );
    assert_eq!(vault.issued(), 2);
    vault.verify(&load(&host, client, receipt.task), &original);
    remove(&host, client, receipt);
    assert_eq!(files.release(receipt.task), Ok(true));
    assert_eq!(submit(&original), Ok(receipt));
    assert_eq!(vault.issued(), 2);

    let plain = client.create(3, 2, 3);
    let next = files
        .create(plain.clone(), &targets())
        .expect("plain managed file");
    assert!(
        host.store
            .load_sources(client.scope, next.task)
            .expect("legacy")
            .is_none()
    );
    assert_eq!(
        files.sources(&vault).create(plain, &targets(), &original),
        Err(storage(StoreFailure::RequestConflict))
    );
    assert_eq!(source_counts(&db), (1, 2));
}

#[test]
fn concurrently_sealed_copies_recheck_the_tag_before_returning_the_winning_receipt() {
    race(Race::SharedReservation);
}

#[test]
fn a_reservation_replaced_during_sealing_replays_only_the_winning_sources() {
    race(Race::ReplacedDuringSeal);
}

#[test]
fn a_reservation_replaced_after_preflight_replays_only_the_winning_sources() {
    race(Race::ReplacedDuringPrepare);
}

#[derive(Clone, Copy)]
enum Race {
    SharedReservation,
    ReplacedDuringSeal,
    ReplacedDuringPrepare,
}

fn race(timing: Race) {
    for same in [false, true] {
        let (db, host, client, dir, root) = setup();
        // Force the second copy to commit while the first is outside SQLite.
        let (pause, paused) = sync_channel(1);
        let (resume, resumed) = sync_channel(1);
        let first = AtomicBool::new(true);
        let resumed = Mutex::new(resumed);
        let timeout = Duration::from_secs(15);
        let wait = Arc::new(move || {
            if first.swap(false, Ordering::SeqCst) {
                pause.send(()).expect("interleave");
                resumed
                    .lock()
                    .expect("gate")
                    .recv_timeout(timeout)
                    .expect("winner");
            }
        });
        let seal = Arc::clone(&wait);
        let vault = Vault::with_gate(move |step| {
            if step == Step::Seal(1) && !matches!(timing, Race::ReplacedDuringPrepare) {
                seal();
            }
            Ok(())
        });
        let interrupted = PreparedRoot {
            root: &root,
            wait: &|| {
                assert!(matches!(timing, Race::ReplacedDuringPrepare));
                wait();
            },
        };
        let files = Files::new(
            host.store.as_ref(),
            host.history,
            &interrupted,
            host.session,
            &host.scheduler,
        );
        let accepted = trackers(PRIMARY, FALLBACK, 1);
        let delayed = trackers(PRIMARY, FALLBACK, u16::from(same));
        let request = client.create(1, 2, 3);
        let (early, late) = thread::scope(|scope| {
            let pending = scope.spawn(|| {
                files
                    .sources(&vault)
                    .create(request.clone(), &targets(), &delayed)
            });
            paused.recv_timeout(timeout).expect("delayed admission");
            let winner = host.files(&root);
            if !matches!(timing, Race::SharedReservation) {
                // Winning the same output retires the delayed reservation.
                // Release lets a duplicate request win under a new task ID.
                let other = winner
                    .create(client.create(3, 4, 3), &targets())
                    .expect("intervening claim");
                remove(&host, client, other);
                assert_eq!(winner.release(other.task), Ok(true));
            }
            let result = winner
                .sources(&vault)
                .create(request.clone(), &targets(), &accepted);
            let groups = fs::read_dir(dir.path()).expect("winning group").count();
            let durable = (db.totals(), counts(&db));
            resume.send(()).expect("resume");
            let late = pending.join().expect("late commit");
            assert_eq!((db.totals(), counts(&db)), durable);
            assert_eq!(
                fs::read_dir(dir.path()).expect("same group").count(),
                groups
            );
            (result.expect("winner"), late)
        });
        let expected = if same {
            Ok(early)
        } else {
            Err(storage(StoreFailure::RequestConflict))
        };
        assert_eq!(late, expected);
        assert_eq!(vault.issued(), 4);
        if matches!(timing, Race::SharedReservation) {
            assert_eq!(db.totals(), Totals::created(1));
            assert_eq!(counts(&db), (1, 2, 2));
        } else {
            assert_eq!(db.totals().claims, 1);
            assert_eq!(counts(&db), (2, 4, 2));
        }
        assert_eq!(source_counts(&db), (1, 2));
        vault.verify(&load(&host, client, early.task), &accepted);
    }
}

// Interrupt only after preparing the real group and before the acceptance
// transaction. A late replay must never register this losing manifest.
struct PreparedRoot<'a> {
    root: &'a Root,
    wait: &'a (dyn Fn() + Sync),
}

impl FileRoot for PreparedRoot<'_> {
    type WriteHandle = WriteHandle;
    type Reader = ito_fs::Reader;
    type Drain = ito_fs::Drain;

    fn profile(&self) -> ProfileId {
        self.root.profile()
    }
    fn identity(&self) -> Result<FileIdentity, StoreFailure> {
        self.root.identity()
    }
    fn check_targets(&self, targets: &[Target]) -> Result<(), StoreFailure> {
        self.root.check_targets(targets)
    }
    fn prepare(&self, targets: &[Target]) -> Result<Manifest, StoreFailure> {
        let group = self.root.prepare(targets)?;
        (self.wait)();
        Ok(group)
    }
    fn write_handle(&self, manifest: &Manifest) -> Result<WriteHandle, StoreFailure> {
        self.root.write_handle(manifest)
    }
    fn reader(&self, manifest: &Manifest, index: usize) -> Result<Self::Reader, StoreFailure> {
        self.root.reader(manifest, index)
    }
    fn drain(&self, manifest: &Manifest) -> Result<Self::Drain, StoreFailure> {
        self.root.drain(manifest)
    }
}
