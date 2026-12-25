//! Reopening preserves intent. Backup activation revokes it in the same
//! transaction as the history change and the independent inventory barrier.

use super::{FixedClock, create, existing, first, original};
use crate::{OpenMode, Result, SqliteStore, StoreError, open};
use ito_domain::NetworkPolicy;
use ito_ports::{
    network::NetworkStore,
    recovery::{ProfileInventory, RecoveryStore},
    shutdown::ShutdownStore,
    store::{History, ProfileId, StoreEpoch, StoreFailure},
};
use rusqlite::Connection;
use std::time::Duration;

fn restore() -> OpenMode {
    OpenMode::Restore {
        profile: original().profile,
        previous: original().epoch,
        epoch: StoreEpoch::new(12).expect("successor"),
    }
}

fn assert_denied(store: &SqliteStore, history: History, expected: StoreFailure) {
    assert_eq!(store.network_policy(history), Err(expected));
    assert_eq!(store.network_ready(history), Err(expected));
    assert_eq!(store.commit_network(&first(history)), Err(expected));
}

#[test]
fn reads_and_edits_require_the_open_profile_and_exact_history() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let store = SqliteStore::open(&dir.path().join("store.db"), create(), FixedClock)?;
    let foreign = History {
        profile: ProfileId::new(8).expect("foreign"),
        ..original()
    };
    let previous = History {
        epoch: StoreEpoch::new(10).expect("previous"),
        ..original()
    };
    assert_denied(&store, foreign, StoreFailure::Unauthorized);
    assert_denied(&store, previous, StoreFailure::WrongEpoch);
    assert_eq!(store.network_ready(original()), Ok(true));
    assert_eq!(
        store.network_policy(original()),
        Ok(NetworkPolicy::initial())
    );
    Ok(())
}

#[test]
fn plain_and_managed_close_reject_late_edits_and_preserve_the_last_commit() -> Result<()> {
    for managed in [false, true] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("store.db");
        let store = SqliteStore::open(&path, create(), FixedClock)?;
        let edit = first(original());
        assert_eq!(store.commit_network(&edit), Ok(()));
        if managed {
            assert_eq!(
                store.finish_managed(original(), &[], Duration::from_secs(10)),
                Ok(true)
            );
        } else {
            store.close()?;
        }
        assert_denied(&store, original(), StoreFailure::Closed);
        let reopened = SqliteStore::open(&path, existing(original()), FixedClock)?;
        assert_eq!(reopened.previous_clean, managed);
        assert_eq!(reopened.network_policy(original()), Ok(edit.next().clone()));
    }
    Ok(())
}

#[test]
fn a_restored_history_needs_fresh_intent_and_an_independent_inventory() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let source = dir.path().join("store.db");
    let path = dir.path().join("copy.db");
    let store = SqliteStore::open(&source, create(), FixedClock)?;
    let edit = first(original());
    assert_eq!(store.commit_network(&edit), Ok(()));
    store.backup(&path)?;
    let restored = SqliteStore::open(&path, restore(), FixedClock)?;
    let current = restored.history;
    assert_eq!(
        restored.network_policy(current),
        Ok(NetworkPolicy::initial())
    );
    assert_denied(&restored, original(), StoreFailure::WrongEpoch);
    assert_eq!(restored.network_ready(current), Ok(false));
    let mark = restored
        .recovery_watermark(current)
        .expect("read barrier")
        .expect("pending");
    let replacement = first(current);
    assert_eq!(restored.commit_network(&replacement), Ok(()));
    assert_eq!(restored.network_ready(current), Ok(false));
    restored.close()?;

    let reopened = SqliteStore::open(&path, existing(current), FixedClock)?;
    assert_eq!(reopened.network_ready(current), Ok(false));
    let survey = ProfileInventory {
        history: current,
        sessions: vec![],
        writers: vec![],
    };
    assert_eq!(reopened.verify_inventory(current, mark, survey), Ok(true));
    assert_eq!(reopened.network_ready(current), Ok(true));
    assert_eq!(
        reopened.network_policy(current),
        Ok(replacement.next().clone())
    );
    assert_eq!(store.network_policy(original()), Ok(edit.next().clone()));
    Ok(())
}

#[test]
fn a_failed_policy_reset_rolls_back_epoch_activation_and_can_be_retried() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("copy.db");
    let store = SqliteStore::open(&dir.path().join("store.db"), create(), FixedClock)?;
    assert_eq!(store.commit_network(&first(original())), Ok(()));
    store.backup(&path)?;
    Connection::open(&path)?.execute_batch(
        "CREATE TRIGGER drop_reset BEFORE UPDATE OF store_epoch ON network_policy
         BEGIN SELECT RAISE(IGNORE); END;",
    )?;
    assert!(matches!(
        open::writer(&path, restore()),
        Err(StoreError::Corrupt)
    ));
    let db = Connection::open(&path)?;
    assert!(
        db.prepare(
            "SELECT 1 FROM store_meta JOIN network_policy USING(store_epoch)
         WHERE store_epoch=11 AND network_version=2 AND capabilities=32767
          AND NOT EXISTS (SELECT 1 FROM store_epochs WHERE store_epoch=12)",
        )?
        .exists([])?
    );
    db.execute_batch("DROP TRIGGER drop_reset")?;
    drop(db);

    let restored = SqliteStore::open(&path, restore(), FixedClock)?;
    assert_eq!(
        restored.network_policy(restored.history),
        Ok(NetworkPolicy::initial())
    );
    Ok(())
}
