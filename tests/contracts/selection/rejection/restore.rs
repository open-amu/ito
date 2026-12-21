//! Backup activation revokes every earlier readback, including the fallback
//! kept by a pending change. It cannot return an issued version to the user.

use super::*;
use ito_ports::recovery::{LiveWriter, ProfileInventory, RecoveryStore};

#[test]
fn refusing_a_restored_selection_never_republishes_an_inherited_confirmation() {
    for already_rejected in [false, true] {
        let mut t = Trial::new();
        let first = choice(&[file(7)]);
        let initial = confirm(&t, 2, first.clone());
        let original = t.driver.report();
        let edit = replace(&first, &[file(u64::MAX)]);
        t.host
            .files(&t.root)
            .select(t.request(3), t.input(edit.clone()))
            .expect("change");
        let pending = t.snapshot();
        assert_eq!(pending.confirmed_selection(), Some(first.key()));
        if already_rejected {
            t.driver.response.replace(Some(Outcome::NotApplied));
            assert_eq!(
                t.host
                    .controls(&t.driver)
                    .drive_selection(t.binding, &t.root),
                Ok(Progress::NotApplied)
            );
            assert_rejected(&t, &pending, initial.selection());
        }
        let backup = Database::temporary();
        t.host.store.backup(&backup.path()).expect("backup");
        t.host.close();
        t.db = backup;
        t.host = t.db.restore();
        t.client = t.host.client(1);
        let history = t.host.history;
        let watermark = t
            .host
            .store
            .recovery_watermark(history)
            .expect("profile")
            .expect("blocked");
        let inherited = t.snapshot();
        let recheck = if already_rejected {
            first.key()
        } else {
            edit.key()
        };
        assert!(inherited.is_frozen());
        assert_eq!(inherited.latest_selection(), Some(edit.key()));
        assert_eq!(
            inherited.selection(),
            Some(SelectionStatus::Pending(recheck))
        );
        assert_eq!(inherited.confirmed_selection(), None);
        t.driver.fence();
        let inventory = ProfileInventory {
            history,
            sessions: vec![t.host.session],
            writers: vec![LiveWriter {
                binding: t.binding,
                output: inherited.download().output,
                paused: false,
                payloads: t.driver.custody(),
            }],
        };
        assert_eq!(
            t.host.store.verify_inventory(history, watermark, inventory),
            Ok(true)
        );
        let before = t.snapshot();
        assert!(!before.is_frozen());
        assert_eq!(before.confirmed_selection(), None);
        let worker = t.host.controls(&t.driver);
        t.driver.response.replace(Some(Outcome::NotApplied));
        assert_eq!(
            worker.drive_selection(t.binding, &t.root),
            Ok(Progress::NotApplied)
        );
        assert_eq!(t.driver.report().action.history, history);
        let rejected = assert_rejected(&t, &before, None);
        assert_eq!(rejected.latest_selection(), Some(edit.key()));
        assert_eq!(t.driver.custody(), PayloadCustody::Detached);
        assert_eq!(
            worker.observe(original),
            Err(StoreFailure::UnmatchedReply.into())
        );
        assert_eq!(t.snapshot(), rejected);
        t.host.close();
        t.host = t.db.reopen_at(history.epoch);
        assert_eq!(t.snapshot(), rejected);
        assert_idle(&t);
        let next = Selection::after_rejection(first.manifest(), edit.key(), first.files())
            .expect("fresh request");
        assert_eq!(next.selection_version().get(), 3);
        confirm(&t, 4, next);
        assert_eq!(t.counts(), (3, 2, 2, 3 + u64::from(already_rejected)));
    }
}
