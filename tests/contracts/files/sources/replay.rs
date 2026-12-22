//! A receipt authenticates an ordered source list and the original file
//! group. Randomized seals cannot become part of the command fingerprint.

use super::*;
use std::{
    sync::{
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
    let submit = |list: &SourceList| files.sources(&vault).create(request, &targets(), list);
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
            .create(request, &targets(), &original),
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
    assert_eq!(files.create(request, &targets()), bare);
    assert_eq!(host.service.submit(request), bare);
    let mut reversed = targets();
    reversed.reverse();
    assert_eq!(
        files.sources(&vault).create(request, &reversed, &original),
        Err(storage(StoreFailure::RequestConflict))
    );
    assert_eq!(vault.issued(), 2);
    vault.verify(&load(&host, client, receipt.task), &original);
    remove(&host, client, receipt);
    assert_eq!(files.release(receipt.task), Ok(true));
    assert_eq!(submit(&original), Ok(receipt));
    assert_eq!(vault.issued(), 2);

    let plain = client.create(3, 2, 3);
    let next = files.create(plain, &targets()).expect("plain managed file");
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
    for same in [true, false] {
        let (db, host, client, dir, root) = setup();
        // Both calls reserve the same identity and obtain fresh envelopes.
        // Force the second call to commit while the first waits for its key.
        let (pause, paused) = sync_channel(1);
        let (resume, resumed) = sync_channel(1);
        let first = AtomicBool::new(true);
        let resumed = Mutex::new(resumed);
        let timeout = Duration::from_secs(15);
        let vault = Vault::with_gate(move |step| {
            if step == Step::Seal(1) && first.swap(false, Ordering::SeqCst) {
                pause.send(()).expect("interleave");
                resumed
                    .lock()
                    .expect("gate")
                    .recv_timeout(timeout)
                    .expect("winner");
            }
            Ok(())
        });
        let accepted = trackers(PRIMARY, FALLBACK, 1);
        let delayed = trackers(PRIMARY, FALLBACK, u16::from(same));
        let run = |list: &SourceList| {
            host.files(&root)
                .sources(&vault)
                .create(client.create(1, 2, 3), &targets(), list)
        };
        let (early, late) = thread::scope(|scope| {
            let pending = scope.spawn(|| run(&delayed));
            paused.recv_timeout(timeout).expect("delayed keychain");
            let result = run(&accepted);
            let groups = fs::read_dir(dir.path()).expect("winning group").count();
            resume.send(()).expect("resume");
            let late = pending.join().expect("late commit");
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
        assert_eq!(db.totals(), Totals::created(1));
        assert_eq!(source_counts(&db), (1, 2));
        assert_eq!(counts(&db), (1, 2, 2));
        vault.verify(&load(&host, client, early.task), &accepted);
    }
}
