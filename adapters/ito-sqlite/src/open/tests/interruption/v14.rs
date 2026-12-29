//! A killed v15 upgrade must leave both the source and the independent
//! v14 backup readable without any inferred result for the old seals.

use super::*;

#[test]
fn a_killed_completion_upgrade_keeps_v14_reusable_and_the_copy_restorable() -> Result<()> {
    if let Some(path) = env::var_os(TARGET) {
        return activate_until_commit(Path::new(&path), existing_mode());
    }
    let dir = crate::fixture::tempdir()?;
    let path = file::local_path(&dir.path().join("state.db"))?;
    fixtures::v14_checkpoints(&path)?;
    interrupt(
        &path,
        "v14::a_killed_completion_upgrade_keeps_v14_reusable_and_the_copy_restorable",
    )?;
    let backup = path.with_file_name("state.db.before-v14.bak");
    let bytes = fs::read(&backup)?;
    for (old, isolated) in [(&path, false), (&backup, true)] {
        let db = file::read_only(old)?;
        assert_eq!(schema::read_version(&db, isolated)?, 14);
        schema::check_objects(&db, 14)?;
        assert!(!db
            .prepare("SELECT 1 FROM pragma_table_info('tasks') WHERE name IN ('completion','completion_version','verified_bytes','wanted_bytes')
                       UNION ALL SELECT 1 FROM pragma_table_info('events') WHERE name IN ('completion','verified_bytes','wanted_bytes')")?
            .exists([])?);
        assert!(
            db.prepare(
                "SELECT 1 FROM event_cursor WHERE high_water=39 AND retained_after=34
                AND (SELECT count(*) FROM checkpoints)=5
                AND (SELECT count(*) FROM required_sources)=2"
            )?
            .exists([])?
        );
    }
    let copy = path.with_file_name("isolated.db");
    fs::copy(&backup, &copy)?;
    for (input, mode) in [(&path, existing_mode()), (&copy, restore_mode(12))] {
        let db = writer(input, mode)?;
        assert_eq!(schema::read_version(&db, false)?, schema::CURRENT);
        assert!(
            !db.prepare(
                "SELECT 1 FROM tasks WHERE completion IS NOT NULL OR completion_version IS NOT NULL
                     OR verified_bytes IS NOT NULL OR wanted_bytes IS NOT NULL
                 UNION ALL SELECT 1 FROM events WHERE completion IS NOT NULL
                     OR verified_bytes IS NOT NULL OR wanted_bytes IS NOT NULL"
            )?
            .exists([])?
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM claims", [], |row| row
                .get::<_, usize>(0))?,
            4
        );
    }
    assert_eq!(fs::read(&backup)?, bytes);
    assert!(path.with_file_name("state.db.before-v14-2.bak").is_file());
    Ok(())
}
