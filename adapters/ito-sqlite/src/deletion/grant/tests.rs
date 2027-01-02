//! Reopening validates each grant. Every cleanup turn checks it again on
//! both connections, without building the inventory of unrelated tasks.

use super::{LOAD, ProfileId, Result, StoreEpoch};
use crate::{OpenMode, open};

#[test]
fn one_grant_uses_keyed_lookups_during_reopen_and_cleanup() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let profile = ProfileId::new(7).expect("profile");
    let epoch = StoreEpoch::new(11).expect("epoch");
    drop(open::writer(&path, OpenMode::Create { profile, epoch })?);
    let writer = open::writer(&path, OpenMode::Existing { profile, epoch })?;
    let reader = open::reader(&path)?;
    for db in [&writer, &reader] {
        let plan = db
            .prepare(&format!("EXPLAIN QUERY PLAN {LOAD}"))?
            .query_map([1], |row| row.get::<_, String>(3))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert!(
            !plan.iter().any(|step| step.contains("MATERIALIZE")),
            "{plan:?}"
        );
        // The grant, execution, manifest, both internal files and the
        // task's deletion count each have their own durable lookup key.
        for table in ["g", "x", "f", "a", "b", "d"] {
            let lookup = format!("SEARCH {table} ");
            assert!(
                plan.iter().any(|step| step.starts_with(&lookup)),
                "{plan:?}"
            );
        }
    }
    Ok(())
}
