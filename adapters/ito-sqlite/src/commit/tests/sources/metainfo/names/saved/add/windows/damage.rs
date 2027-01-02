//! A pending window can be destroyed at the next admission. No receipt
//! or independent host reservation may become eligible for this cleanup.

use super::*;
use rusqlite::config::DbConfig;

#[test]
fn the_only_change_to_a_pending_window_is_finishing_its_own_receipt() -> Result<()> {
    let (directory, mode, independent, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let db = Connection::open(&path)?;
    for sql in [
        "UPDATE request_windows SET pending_add=1",
        "INSERT OR REPLACE INTO request_windows SELECT window_id,principal_id,store_epoch,
         issued_at,expires_at,1 FROM request_windows",
    ] {
        assert!(db.execute(sql, []).is_err(), "{sql}");
    }
    let owned = issue(&store, independent.scope);
    let reserved = reserve(&store, owned.clone());
    for sql in [
        "UPDATE request_windows SET pending_add=0 WHERE pending_add=1",
        "UPDATE request_windows SET expires_at=expires_at+1 WHERE pending_add=1",
        "UPDATE request_windows SET principal_id=99 WHERE pending_add=1",
        "INSERT OR REPLACE INTO request_windows SELECT * FROM request_windows WHERE pending_add=1",
        "INSERT OR REPLACE INTO request_windows SELECT window_id,principal_id,store_epoch,
         issued_at,expires_at,0 FROM request_windows WHERE pending_add=1",
        "UPDATE identity_reservations SET output_id=8 WHERE window_id=(SELECT window_id
          FROM request_windows WHERE pending_add=1)",
        "INSERT OR REPLACE INTO identity_reservations(principal_id,request_id,identity,expires_at,window_id,output_id)
          SELECT principal_id,request_id,identity+1,expires_at,window_id,output_id
          FROM identity_reservations WHERE window_id=(SELECT window_id FROM request_windows WHERE pending_add=1)",
        "INSERT INTO identity_reservations(principal_id,request_id,identity,expires_at,window_id,output_id)
          SELECT principal_id,8,((store_epoch << 32) | 50),expires_at,window_id,8 FROM request_windows WHERE pending_add=1"
    ] {
        assert!(db.execute(sql, []).is_err(), "{sql}");
    }
    let added = submit(&store, owned, reserved, payload(1, "Album/a"))?;
    assert!(
        db.execute(
            "UPDATE request_windows SET pending_add=1 WHERE window_id=?1",
            [added.window.serial]
        )
        .is_err()
    );
    store.commit(independent, plan).expect("unaffected");
    store.close()
}

#[test]
fn preflight_rejects_accepted_or_independent_windows_marked_as_pending() -> Result<()> {
    for accepted in [false, true] {
        let (directory, mode, independent, _) = example();
        let path = directory.path().join("profile.db");
        let store = SqliteStore::open(&path, mode, FixedClock)?;
        let window = if accepted {
            let owned = issue(&store, independent.scope);
            submit(
                &store,
                owned.clone(),
                reserve(&store, owned),
                payload(1, "Album/a"),
            )?
            .window
        } else {
            independent.window
        };
        store.close()?;
        let db = Connection::open(&path)?;
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)?;
        assert_eq!(
            db.execute(
                "UPDATE request_windows SET pending_add=1 WHERE window_id=?1",
                [window.serial]
            )?,
            1
        );
        assert!(
            matches!(
                SqliteStore::open(&path, mode, FixedClock),
                Err(StoreError::Corrupt)
            ),
            "accepted={accepted}"
        );
    }
    Ok(())
}

#[test]
fn preflight_refuses_a_damaged_pending_window_or_a_mismatched_reservation() -> Result<()> {
    for sql in [
        "UPDATE request_windows SET pending_add=2 WHERE pending_add=1",
        "UPDATE request_windows SET store_epoch=store_epoch+1 WHERE pending_add=1",
        "UPDATE request_windows SET issued_at=issued_at+1 WHERE pending_add=1",
        "UPDATE request_windows SET principal_id=99 WHERE pending_add=1",
        "UPDATE identity_reservations SET principal_id=99 WHERE window_id=?1",
        "UPDATE identity_reservations SET request_id=request_id+1 WHERE window_id=?1",
        "UPDATE identity_reservations SET output_id=output_id+1 WHERE window_id=?1",
        "UPDATE identity_reservations SET expires_at=expires_at+1 WHERE window_id=?1",
        "UPDATE identity_reservations SET identity=identity+1 WHERE window_id=?1",
        "UPDATE identity_reservations SET identity=identity+4294967296 WHERE window_id=?1",
    ] {
        let (directory, mode, independent, _) = example();
        let path = directory.path().join("profile.db");
        let store = SqliteStore::open(&path, mode, FixedClock)?;
        let owned = issue(&store, independent.scope);
        let _abandoned = reserve(&store, owned.clone());
        store.close()?;
        let db = Connection::open(&path)?;
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)?;
        db.execute_batch("PRAGMA ignore_check_constraints=ON; PRAGMA foreign_keys=OFF;")?;
        let changed = if sql.contains("?1") {
            db.execute(sql, [owned.window.serial])?
        } else {
            db.execute(sql, [])?
        };
        assert_eq!(changed, 1);
        assert!(
            matches!(
                SqliteStore::open(&path, mode, FixedClock),
                Err(StoreError::Corrupt)
            ),
            "{sql}"
        );
    }
    Ok(())
}

#[test]
fn restore_drops_all_pending_adds_but_keeps_independent_windows() -> Result<()> {
    let (directory, mode, independent, _) = example();
    let path = directory.path().join("profile.db");
    let copy = directory.path().join("backup.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let owned = issue(&store, independent.scope);
    let _abandoned = reserve(&store, owned.clone());
    let other = store.authorize(PrincipalId::new(99).expect("other"))?;
    issue(&store, other);
    store.backup(&copy)?;
    store.close()?;
    let restored = SqliteStore::restore(&path, &copy, None, FixedClock)?;
    let db = Connection::open(&path)?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM request_windows", [], |r| r
            .get::<_, u64>(0))?,
        1
    );
    assert!(
        db.prepare("SELECT 1 FROM request_windows WHERE window_id=?1 AND pending_add=0")?
            .exists([independent.window.serial])?
    );
    let fresh = restored.authorize(independent.scope.principal)?;
    let issued = restored
        .add_window(fresh, Some(owned.window))
        .expect("new epoch");
    assert_ne!(issued.serial, owned.window.serial);
    assert_eq!(issued.history, restored.history());
    restored.close()?;
    SqliteStore::open(&path, None, FixedClock)?.close()
}
