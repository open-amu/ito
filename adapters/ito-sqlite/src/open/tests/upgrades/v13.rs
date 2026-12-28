//! An upgrade cannot infer a torrent identity from the recorded file layout.

mod network;
mod retirement;
mod supply;

use super::{existing_mode, fixtures, writer};
use crate::Result;

#[test]
fn upgrading_v13_preserves_live_and_released_files_without_inventing_metainfo() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    fixtures::v13_released_create(&path)?;
    for _ in 0..2 {
        let db = writer(&path, existing_mode())?;
        let missing: (u64, u64) = db.query_row(
            "SELECT count(*),sum(released) FROM task_metainfo JOIN tasks USING(task_id)
             WHERE origin='legacy' AND envelope IS NULL AND digest IS NULL
               AND v1 IS NULL AND v2 IS NULL",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(missing, (2, 1));
    }
    Ok(())
}

#[test]
fn the_new_format_records_no_implicit_torrent_and_requires_all_guards_on_reopen() -> Result<()> {
    use crate::{StoreError, open::tests::create_mode};

    for damage in [
        "DROP TABLE task_metainfo",
        "DROP VIEW metainfo_inventory",
        "DROP TRIGGER guard_metainfo",
        "DROP TRIGGER protect_metainfo_update",
        "DROP TRIGGER protect_metainfo_delete",
    ] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("fresh.db");
        let db = writer(&path, create_mode())?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
            super::CURRENT
        );
        assert!(!db.prepare("SELECT 1 FROM task_metainfo")?.exists([])?);
        drop(db);
        writer(&path, existing_mode())?.execute_batch(damage)?;
        assert!(
            matches!(
                writer(&path, existing_mode()),
                Err(StoreError::UnsupportedFormat)
            ),
            "{damage}"
        );
    }
    Ok(())
}

#[test]
fn a_failed_metainfo_upgrade_keeps_the_v13_release_and_original_backup() -> Result<()> {
    use crate::StoreError;
    use rusqlite::{Connection, OpenFlags};

    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let backup = dir.path().join("profile.db.before-v13.bak");
    fixtures::v13_released_create(&path)?.execute_batch(
        "CREATE TRIGGER guard_metainfo BEFORE DELETE ON attempts
         BEGIN SELECT RAISE(ABORT,'fixture'); END;",
    )?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Database(_))
    ));
    for input in [&path, &backup] {
        let db = Connection::open_with_flags(input, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
            13
        );
        assert!(
            !db.prepare("SELECT 1 FROM sqlite_schema WHERE name='task_metainfo'")?
                .exists([])?
        );
        assert!(
            db.prepare("SELECT 1 FROM committed_create_exits WHERE purpose='release'")?
                .exists([])?
        );
    }
    let bytes = std::fs::read(&backup)?;
    Connection::open(&path)?.execute_batch("DROP TRIGGER guard_metainfo")?;
    drop(writer(&path, existing_mode())?);
    assert_eq!(std::fs::read(&backup)?, bytes);
    let db = writer(&path, existing_mode())?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM task_metainfo", [], |r| r
            .get::<_, u32>(0))?,
        2
    );
    Ok(())
}
