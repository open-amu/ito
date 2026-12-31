//! A host can set an output limit before authentication, without issuing any grant.

use super::*;
use crate::{OpenMode, open, writer};
use ito_ports::{clock::Clock, store::StoreFailure};

struct Time;

impl Clock for Time {
    fn now(&self) -> u64 {
        100
    }
}

#[test]
fn a_limit_does_not_authorize_or_change_an_existing_grant() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("active.db");
    let store = SqliteStore::create(&path, Time)?;
    let principal = PrincipalId::new(7).expect("principal");
    let db = Connection::open(&path)?;
    let empty = || -> Result<()> {
        assert!(
            !db.prepare("SELECT 1 FROM principals UNION ALL SELECT 1 FROM claim_limits")?
                .exists([])?
        );
        Ok(())
    };
    store.set_claim_limit(principal, None)?;
    empty()?;
    db.execute_batch(
        "CREATE TRIGGER expose_owner AFTER INSERT ON principals BEGIN
          UPDATE principals SET active=1; END;",
    )?;
    assert!(matches!(
        store.set_claim_limit(principal, Some(0)),
        Err(StoreError::Corrupt)
    ));
    empty()?;
    db.execute_batch("DROP TRIGGER expose_owner;")?;
    store.set_claim_limit(principal, Some(0))?;
    assert!(
        db.prepare(
            "SELECT 1 FROM principals JOIN claim_limits USING(principal_id)
               WHERE principal_id=7 AND authorization=1 AND active=0 AND maximum=0"
        )?
        .exists([])?
    );
    let grant = store.authorize(principal)?;
    assert_eq!(grant.authorization.get(), 2);
    db.execute_batch(
        "CREATE TRIGGER replace_grant AFTER UPDATE ON claim_limits BEGIN
          UPDATE principals SET authorization=authorization+1; END;",
    )?;
    assert!(matches!(
        store.set_claim_limit(principal, Some(2)),
        Err(StoreError::Corrupt)
    ));
    crate::authority::check(&db, grant)?;
    assert!(matches!(
        check_claim(&db, principal),
        Err(StoreError::QuotaExceeded)
    ));
    db.execute_batch("DROP TRIGGER replace_grant;")?;
    db.execute_batch(
        "CREATE TRIGGER remove_limit AFTER UPDATE ON claim_limits BEGIN
          DELETE FROM claim_limits; END;",
    )?;
    assert!(matches!(
        store.set_claim_limit(principal, Some(2)),
        Err(StoreError::Corrupt)
    ));
    assert!(matches!(
        check_claim(&db, principal),
        Err(StoreError::QuotaExceeded)
    ));
    db.execute_batch("DROP TRIGGER remove_limit;")?;
    store.set_claim_limit(principal, Some(u32::MAX))?;
    crate::authority::check(&db, grant)?;
    check_claim(&db, principal)?;
    store.revoke(principal)?;
    store.set_claim_limit(principal, None)?;
    assert!(
        db.prepare(
            "SELECT 1 FROM principals WHERE principal_id=7 AND authorization=3 AND active=0"
        )?
        .exists([])?
    );
    assert!(matches!(
        crate::authority::check(&db, grant),
        Err(StoreError::Unauthorized)
    ));
    store.close()
}

#[test]
fn losing_the_reply_to_a_quota_commit_preserves_the_result_without_a_grant() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("active.db");
    let store = SqliteStore::create(&path, Time)?;
    let principal = PrincipalId::new(7).expect("principal");
    let history = store.history();
    store.close()?;
    let mode = OpenMode::Existing {
        profile: history.profile,
        epoch: history.epoch,
    };
    for maximum in [Some(0), Some(0), None, None] {
        let mut db = writer::WriteConnection::new(open::writer(&path, mode)?)?;
        let lost = db
            .transaction(
                |db| Limit::Claims.set(db, principal, maximum),
                |tx| {
                    tx.commit()?;
                    Err(rusqlite::Error::SqliteFailure(
                        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR),
                        None,
                    ))
                },
            )
            .expect_err("lost reply");
        assert_eq!(StoreFailure::from(lost), StoreFailure::OutcomeUnknown);
        drop(db);
        let db = open::reader(&path)?;
        let row = db.query_row(
            "SELECT authorization,active,maximum FROM principals
               LEFT JOIN claim_limits USING(principal_id) WHERE principal_id=7",
            [],
            |r| {
                Ok((
                    r.get::<_, u64>(0)?,
                    r.get::<_, bool>(1)?,
                    r.get::<_, Option<u32>>(2)?,
                ))
            },
        )?;
        assert_eq!(row, (1, false, maximum));
    }
    Ok(())
}
