//! A survey attests writer presence and phase only. It cannot reconstruct
//! effective priorities or authorize an old acknowledgement after restore.

use super::*;
use ito_ports::recovery::{LiveWriter, ProfileInventory, RecoveryStore};
use ito_runtime::RecoveryState;
use std::num::NonZeroU16;

#[test]
fn recovery_routes_a_committed_but_unsent_choice_to_the_file_worker() {
    let mut t = Trial::new();
    let chosen = t.input(choice(&[file(7)]));
    let receipt = t
        .host
        .files(&t.root)
        .select(t.request(2), chosen)
        .expect("reserved");
    t.host.close();
    t.host = t.db.reopen();
    let mut hints = Vec::new();
    let page = t
        .host
        .recovery(&t.driver)
        .recover_page_with_progress(None, NonZeroU16::MIN, |binding, progress| {
            hints.push((binding, progress));
        })
        .expect("recovery");
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].task, receipt.task);
    assert_eq!(page[0].state, Ok(RecoveryState::SelectionPending));
    assert_eq!(hints, [(t.binding, Progress::SelectionRequired)]);
    assert_eq!(t.counts(), (1, 1, 1, 0));
    assert_eq!(t.driver.sends.get(), 0);
    assert_eq!(
        t.host
            .controls(&t.driver)
            .drive_selection(t.binding, &t.root),
        Ok(Progress::Applied)
    );
    assert_eq!(t.counts(), (1, 1, 1, 1));
}

#[test]
fn restoring_a_confirmed_or_uncertain_choice_requires_a_new_full_readback() {
    for uncertain in [true, false] {
        let mut t = Trial::new();
        let input = t.input(choice(&[file(7)]));
        let key = input.choice().key();
        t.host
            .files(&t.root)
            .select(t.request(2), input)
            .expect("request");
        if uncertain {
            t.driver.response.replace(Some(Outcome::Unknown));
        }
        let sent = t
            .host
            .controls(&t.driver)
            .drive_selection(t.binding, &t.root);
        assert_eq!(
            sent,
            Ok(if uncertain {
                Progress::Uncertain
            } else {
                Progress::Applied
            })
        );
        let old = t.driver.report();
        let backup = Database::temporary();
        t.host.store.backup(&backup.path()).expect("backup");
        t.host.close();
        t.host = backup.restore();
        t.client = t.host.client(1);
        let snapshot = t.snapshot();
        assert!(snapshot.is_frozen());
        assert_eq!(snapshot.selection(), Some(SelectionStatus::Pending(key)));
        let history = t.host.history;
        let watermark = t
            .host
            .store
            .recovery_watermark(history)
            .expect("profile")
            .expect("blocked");
        t.driver.fence();
        let inventory = ProfileInventory {
            history,
            sessions: vec![t.host.session],
            writers: vec![LiveWriter {
                binding: t.binding,
                output: snapshot.download().output,
                paused: false,
                payloads: t.driver.custody(),
            }],
        };
        assert_eq!(
            t.host.store.verify_inventory(history, watermark, inventory),
            Ok(true)
        );
        let after = t.snapshot();
        assert!(!after.is_frozen());
        assert_eq!(after.selection(), Some(SelectionStatus::Pending(key)));
        let worker = t.host.controls(&t.driver);
        assert_eq!(
            worker.observe(old.clone()),
            Err(StoreFailure::UnmatchedReply.into())
        );
        assert_eq!(t.snapshot(), after);
        assert_eq!(
            worker.drive_selection(t.binding, &t.root),
            Ok(Progress::Applied)
        );
        assert_ne!(t.driver.report().action.history, old.action.history);
        assert_eq!(
            t.snapshot().selection(),
            Some(SelectionStatus::Confirmed(key))
        );
        assert_eq!(t.snapshot().revision().get(), after.revision().get() + 1);
        assert_eq!(t.driver.sends.get(), 2);
        let current = t.snapshot();
        t.host.close();
        t.host = backup.reopen_at(history.epoch);
        assert_eq!(t.snapshot(), current);
    }
}

#[test]
fn a_backup_taken_before_the_first_choice_cannot_adopt_a_newer_payload_grant() {
    let mut t = Trial::new();
    let backup = Database::temporary();
    t.host.store.backup(&backup.path()).expect("before choice");
    verify_selection(
        &t.host,
        &t.root,
        &t.driver,
        t.request(2),
        t.input(choice(&[file(7)])),
        Ok,
    );
    let old = t.driver.report();
    t.host.close();
    t.host = backup.restore();
    t.client = t.host.client(1);
    let inherited = t.snapshot();
    assert_eq!(inherited.selection(), None);
    let history = t.host.history;
    let watermark = t
        .host
        .store
        .recovery_watermark(history)
        .expect("profile")
        .expect("blocked");
    let verify = || {
        t.host.store.verify_inventory(
            history,
            watermark,
            ProfileInventory {
                history,
                sessions: vec![t.host.session],
                writers: vec![LiveWriter {
                    binding: t.binding,
                    output: inherited.download().output,
                    paused: false,
                    payloads: t.driver.custody(),
                }],
            },
        )
    };
    assert_eq!(
        t.driver.custody(),
        ito_ports::recovery::PayloadCustody::Retained
    );
    assert_eq!(verify(), Ok(false));
    assert_eq!(t.snapshot(), inherited);
    assert_eq!(
        t.host.store.recovery_watermark(history),
        Ok(Some(watermark))
    );
    t.driver.fence();
    assert_eq!(verify(), Ok(true));
    let ready = t.snapshot();
    assert!(!ready.is_frozen());
    assert_eq!(ready.selection(), None);
    assert_eq!(
        t.host.controls(&t.driver).observe(old),
        Err(StoreFailure::UnmatchedReply.into())
    );
    assert_eq!(t.snapshot(), ready);
    verify_selection(
        &t.host,
        &t.root,
        &t.driver,
        t.request(3),
        t.input(choice(&[file(u64::MAX)])),
        Ok,
    );
    assert_eq!(t.driver.sends.get(), 2);
}

#[test]
fn a_released_selection_stays_a_tombstone_across_restore_and_reopen() {
    let mut t = Trial::new();
    let (receipt, before) = verify_selection(
        &t.host,
        &t.root,
        &t.driver,
        t.request(2),
        t.input(choice(&[file(7)])),
        Ok,
    );
    t.host
        .service
        .submit(t.client.remove(3, receipt.task, before.control_version()))
        .expect("remove");
    assert_eq!(
        t.host.controls(&t.driver).drive(t.binding),
        Ok(Progress::Drained)
    );
    assert_eq!(t.host.files(&t.root).release(receipt.task), Ok(true));
    let released = t.snapshot();
    assert!(released.is_released());
    let backup = Database::temporary();
    t.host.store.backup(&backup.path()).expect("backup");
    t.host.close();
    t.host = backup.restore();
    let epoch = t.host.history.epoch;
    t.host.close();
    t.host = backup.reopen_at(epoch);
    t.client = t.host.client(1);
    assert_eq!(t.snapshot(), released);
}
