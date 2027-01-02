//! A policy-only change cannot invent a pause or alter file progress.
//! Its predecessor may no longer be in the stream.

use super::*;

#[test]
fn a_policy_change_never_replays_an_unrequested_pause_or_a_changed_selection() -> Result<()> {
    for (prune, change) in [
        (false, "desired='paused'"),
        (true, "desired='paused'"),
        (true, "kind='pause',desired='paused',setting_digest=NULL"),
        (true, "setting_digest=zeroblob(32)"),
        (true, "paused=1"),
        (true, "frozen=1"),
        (true, "creation='dispatching'"),
        (true, "selection_status='confirmed'"),
        (true, "manifest_id=manifest_id+1"),
        (
            true,
            "completion='all_verified',verified_bytes=2,wanted_bytes=2",
        ),
    ] {
        let (dir, mode, request, create) = example();
        let path = dir.path().join("profile.db");
        let store = SqliteStore::open(&path, mode, FixedClock)?;
        let (_, task) = add(&store, request.clone(), create, Start::Run)?;
        let (on, enable) = edit(request.clone(), &task, 8, enabled());
        store.commit(on, enable.clone()).expect("enable");
        let (off, disable) = edit(request.clone(), enable.next(), 9, SharingIntent::default());
        store.commit(off, disable).expect("disable");
        store.close()?;
        let db = Connection::open(&path)?;
        if prune {
            assert_eq!(db.execute("DELETE FROM events WHERE seq=1", [])?, 1);
        }
        drop(db);
        let check = SqliteStore::open(&path, mode, FixedClock)?;
        let scope = check.authorize(request.scope.principal)?;
        let scan = || check.scan(scope, Filter::All, 1, std::num::NonZeroU16::MAX);
        assert_eq!(scan().expect("intact history").changes.len(), 2);
        let db = Connection::open(&path)?;
        let sql = format!("UPDATE events SET {change} WHERE seq=2");
        if change.starts_with("completion=") {
            assert!(
                db.execute(&sql, []).is_err(),
                "completion must be immutable"
            );
            damage(&db, "protect_completion_event_with_settings", &sql)?;
            assert_eq!(db.changes(), 1);
        } else if change.contains("setting_digest") {
            assert!(
                db.execute(&sql, []).is_err(),
                "event proof must be immutable"
            );
            damage(&db, "protect_setting_event", &sql)?;
            assert_eq!(db.changes(), 1);
        } else {
            assert_eq!(db.execute(&sql, [])?, 1);
        }
        drop(db);
        assert!(
            matches!(scan(), Err(StoreFailure::Corrupt)),
            "delivered a changed sharing event, prune={prune}, {change}"
        );
        check.close()?;
        assert!(
            matches!(
                SqliteStore::open(&path, mode, FixedClock),
                Err(StoreError::Corrupt)
            ),
            "replayed a changed sharing event, prune={prune}, {change}"
        );
    }
    Ok(())
}
