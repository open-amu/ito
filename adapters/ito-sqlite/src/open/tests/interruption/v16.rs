//! The successor, meter and choice must survive an interruption after
//! writing the new schema into the WAL but before committing that upgrade.

use super::*;

#[test]
fn an_interrupted_activation_preserves_the_parked_choice_in_both_copies() -> Result<()> {
    const TEST: &str = "v16::an_interrupted_activation_preserves_the_parked_choice_in_both_copies";
    if let Some(path) = env::var_os(TARGET) {
        return activate_until_commit(Path::new(&path), existing_mode());
    }
    let dir = crate::fixture::tempdir()?;
    let path = file::local_path(&dir.path().join("state.db"))?;
    fixtures::v16_retired(&path)?;
    interrupt(&path, TEST)?;
    let backup = path.with_file_name("state.db.before-v16.bak");
    let bytes = fs::read(&backup)?;
    for (old, isolated) in [(&path, false), (&backup, true)] {
        let db = file::read_only(old)?;
        assert_eq!(schema::read_version(&db, isolated)?, 16);
        schema::check_objects(&db, 16)?;
        assert!(!db.table_exists(Some("main"), "completion_invalidations")?);
    }
    let copy = path.with_file_name("restore.db");
    fs::copy(&backup, &copy)?;
    for (input, mode) in [(&path, existing_mode()), (&copy, restore_mode(12))] {
        let db = writer(input, mode)?;
        assert_eq!(schema::read_version(&db, false)?, schema::CURRENT);
        assert!(
            db.prepare(
                "SELECT 1 FROM retirements WHERE execution_id=((11 << 32) | 48)
               AND selection_execution IS NOT NULL AND meter_execution IS NOT NULL"
            )?
            .exists([])?
        );
        assert!(
            !db.prepare("SELECT 1 FROM completion_invalidations")?
                .exists([])?
        );
    }
    assert_eq!(fs::read(backup)?, bytes);
    Ok(())
}
