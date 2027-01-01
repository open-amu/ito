//! Killing the policy writer must not expose an unlimited direction
//! without the matching finite restriction and the new divisor.

use super::*;
use crate::{Result, SqliteStore, network, open};
use ito_ports::network::NetworkStore;
use std::num::NonZeroU8;

fn cut(committed: bool, test: &str) -> Result<()> {
    let initial = first(original());
    let changed = NetworkSettings::new(
        NetworkCapabilities::ALL,
        NetworkLimits::new(None, None, Some(9)).expect("upload only"),
    )
    .expect("requested");
    let next = NetworkPlan::configure_shared(
        original(),
        initial.next(),
        changed,
        NetworkConditions::default(),
        NonZeroU8::new(2).expect("pair"),
    )
    .expect("plan")
    .expect("changed");
    if let Some(target) = std::env::var_os(open::TARGET) {
        let path = std::path::Path::new(&target);
        let mut db = open::writer(path, create())?;
        network::commit(&db, original(), &initial)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        network::commit(&tx, original(), &next)?;
        tx.cache_flush()?;
        assert!(std::fs::metadata(path.with_extension("db-wal"))?.len() > 32);
        if committed {
            tx.commit()?;
        }
        return open::wait_for_kill();
    }
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("policy.db");
    let module = module_path!().split_once("::").expect("module").1;
    open::interrupt_test(&path, &format!("{module}::{test}"))?;
    let expected = if committed {
        next.next()
    } else {
        initial.next()
    };
    for _ in 0..2 {
        let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
        assert_eq!(store.network_policy(original()).as_ref(), Ok(expected));
        store.read(|db| {
            assert!(!db.prepare("SELECT 1 FROM network_sessions")?.exists([])?);
            assert!(
                !db.prepare("SELECT 1 FROM network_publication WHERE published IS NOT NULL")?
                    .exists([])?
            );
            Ok(())
        })?;
        store.close()?;
    }
    Ok(())
}

#[test]
fn death_before_commit_keeps_the_old_finite_pair() -> Result<()> {
    cut(false, "death_before_commit_keeps_the_old_finite_pair")
}

#[test]
fn death_after_commit_preserves_one_unlimited_direction_without_publication() -> Result<()> {
    cut(
        true,
        "death_after_commit_preserves_one_unlimited_direction_without_publication",
    )
}
