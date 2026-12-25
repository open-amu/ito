//! Exercise restoration against checkpoints with multiple generations.

pub(crate) mod restart_fixture;
mod survey;

use super::can_dispatch;
use crate::{OpenMode, Result, StoreError, authority, open};
use ito_ports::store::{History, ProfileId, StoreEpoch};

#[test]
fn reused_statements_see_history_and_barrier_after_rollback_and_commit() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("guards.db");
    let profile = ProfileId::new(1).expect("profile");
    let epoch = StoreEpoch::new(1).expect("original");
    let old = History { profile, epoch };
    let new = History {
        profile,
        epoch: StoreEpoch::new(2).expect("restored"),
    };
    let writer = open::writer(&path, OpenMode::Create { profile, epoch })?;
    let db = open::reader(&path)?;

    for commit in [false, true] {
        authority::check_history(&db, old)?;
        assert!(can_dispatch(&db)?);
        let tx = writer.unchecked_transaction()?;
        tx.execute_batch(
            "INSERT INTO store_epochs VALUES(2,1,'restored');
             UPDATE store_meta SET store_epoch=2;
             UPDATE recovery_barrier SET store_epoch=2,verified=0;",
        )?;
        assert!(matches!(
            authority::check_history(&tx, old),
            Err(StoreError::WrongEpoch)
        ));
        authority::check_history(&tx, new)?;
        assert!(!can_dispatch(&tx)?);
        authority::check_history(&db, old)?;
        assert!(can_dispatch(&db)?);
        if commit {
            tx.commit()?;
        } else {
            tx.rollback()?;
        }
    }
    authority::check_history(&db, new)?;
    assert!(!can_dispatch(&db)?);
    assert!(matches!(
        authority::check_history(&db, old),
        Err(StoreError::WrongEpoch)
    ));
    writer.execute_batch("UPDATE recovery_barrier SET verified=1")?;
    assert!(can_dispatch(&db)?);
    Ok(())
}
