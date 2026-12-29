//! The interrupted upgrade must not consume the only restorable history.

use super::*;

#[test]
fn a_kill_during_v16_activation_keeps_the_v15_backup_restorable() -> Result<()> {
    const TEST: &str = "v15::a_kill_during_v16_activation_keeps_the_v15_backup_restorable";
    if let Some(path) = std::env::var_os(TARGET) {
        return activate_until_commit(std::path::Path::new(&path), existing_mode());
    }
    let dir = crate::fixture::tempdir()?;
    let path = file::local_path(&dir.path().join("state.db"))?;
    fixtures::v15_unsettled(&path)?;
    interrupt(&path, TEST)?;
    let backup = path.with_file_name("state.db.before-v15.bak");
    let bytes = fs::read(&backup)?;
    for (old, isolated) in [(&path, false), (&backup, true)] {
        let db = file::read_only(old)?;
        assert_eq!(schema::read_version(&db, isolated)?, 15);
        schema::check_objects(&db, 15)?;
        assert!(
            !db.prepare("SELECT 1 FROM sqlite_schema WHERE name='process_lock'")?
                .exists([])?
        );
    }
    let copy = path.with_file_name("restore.db");
    fs::copy(&backup, &copy)?;
    for (input, mode) in [(&path, existing_mode()), (&copy, restore_mode(12))] {
        let db = writer(input, mode)?;
        assert_eq!(schema::read_version(&db, false)?, schema::CURRENT);
        assert!(
            db.prepare("SELECT 1 FROM process_lock WHERE mark IS NULL")?
                .exists([])?
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM claims", [], |r| r.get::<_, u32>(0))?,
            4
        );
    }
    assert_eq!(fs::read(backup)?, bytes);
    Ok(())
}
