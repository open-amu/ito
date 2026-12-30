//! Alternating files evicts the one cached authority decision, but need
//! not read the same immutable layout for every delivery.

use super::*;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization::Allow};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[test]
fn alternating_files_reuse_only_coordinates_across_authorization_checks() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let (store, f, scope) = selected(&dir.path().join("profile.db"), true)?;
    let task = f.task()?;
    let key = task.direct_playback().expect("inherited");
    let stale = ito_domain::SelectionKey {
        selection_version: SelectionVersion::new(2).expect("predecessor"),
        ..key
    };
    let queried = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&queried);
    store.reader.with(|db| {
        db.authorizer(Some(move |context: AuthContext<'_>| {
            if matches!(
                context.action,
                AuthAction::Read {
                    table_name: "content_layouts",
                    column_name: "layout"
                }
            ) {
                observed.fetch_add(1, Ordering::Relaxed);
            }
            Allow
        }))?;
        Ok(())
    })?;
    let mut first = None;
    for file in [11, 12].into_iter().cycle().take(8) {
        // Count each layout lookup even if SQL statement caching normally
        // avoids preparing the same query again.
        store.reader.with(|db| {
            db.flush_prepared_statement_cache();
            Ok(())
        })?;
        let file = FileId::new(file).expect("file");
        let lookup = |choice| store.playback_grant(scope, task.execution().task, choice, file);
        assert_eq!(lookup(stale), Err(StoreFailure::StalePlan));
        let current = lookup(key).expect("current choice");
        assert_eq!(current.file.file_id(), file);
        first.get_or_insert(current);
    }
    assert_eq!(queried.load(Ordering::Relaxed), 2);
    validation::pause(&store, scope, &task)?;
    assert_eq!(
        store.recheck_playback(scope, first.expect("first")),
        Err(StoreFailure::StalePlan)
    );
    let current = grant(&store, &f.task()?, scope);
    assert_ne!(current.control_version, task.control_version());
    assert_eq!(f.db.execute(
        "DELETE FROM payload_claims WHERE execution_id=?1 AND file_token=x'00000000000000000000000000000004'",
        [current.execution().id.get()],
    )?,1);
    assert_eq!(
        store.recheck_playback(scope, current),
        Err(StoreFailure::Corrupt)
    );
    drop(f);
    store.close()
}
