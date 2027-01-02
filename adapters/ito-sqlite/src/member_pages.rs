//! Keep a single transaction and advance by the last verified key.
//! Sparse native IDs may have gaps. OFFSET rescans every earlier page.

use crate::{Result, StoreError};
use rusqlite::{Connection, Row, ToSql};

pub(crate) const SIZE: usize = 128;

// Each query binds its owner(s), then a strict lower bound and page size.
// Keep the first lower bound below both INTEGER and BLOB file IDs so that
// a damaged zero ID is still decoded and rejected.
pub(crate) fn scan<K: ToSql + Ord>(
    db: &Connection,
    sql: &str,
    scope: &[u64],
    mut accept: impl FnMut(&Row<'_>) -> Result<K>,
) -> Result<()> {
    let mut query = db.prepare_cached(sql)?;
    let mut previous: Option<K> = None;
    loop {
        let after: &dyn ToSql = match &previous {
            Some(key) => key,
            None => &i64::MIN,
        };
        let values = scope
            .iter()
            .map(|id| id as &dyn ToSql)
            .chain([after, &SIZE]);
        let mut rows = query.query(rusqlite::params_from_iter(values))?;
        let mut count = 0;
        while let Some(row) = rows.next()? {
            let key = accept(row)?;
            if previous.as_ref().is_some_and(|prior| *prior >= key) {
                return Err(StoreError::Corrupt);
            }
            previous = Some(key);
            count += 1;
        }
        if count < SIZE {
            return Ok(());
        }
    }
}

#[test]
fn pages_seek_past_sparse_ids_and_do_not_accept_an_out_of_order_cursor() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE ids (id INTEGER PRIMARY KEY);
       WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<257)
       INSERT INTO ids SELECT 2*i FROM n",
    )?;
    let mut seen = Vec::new();
    let sql = "SELECT id FROM ids WHERE id>?1 ORDER BY id LIMIT ?2";
    scan(&db, sql, &[], |row| {
        let id = row.get::<_, u64>(0)?;
        seen.push(id);
        Ok(id)
    })?;
    assert_eq!(seen, (1..=257).map(|i| 2 * i).collect::<Vec<_>>());
    assert!(matches!(
        scan(&db, sql, &[], |_| Ok(1)),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}
