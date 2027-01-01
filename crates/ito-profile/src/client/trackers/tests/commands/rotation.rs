//! An edit authenticates with the historical key, then seals with the
//! published one. A duplicate cannot silently rewrite the old envelopes.

use super::*;

#[test]
fn a_replacement_requires_both_versions_and_reopens_under_the_new_key() {
    let keys = Arc::new(Keys::default());
    let (_sessions, temp, host, app) = profile_with(|o| o.keys(keys.clone()));
    let task = create(&app, false, true);
    let id = task.execution().task;
    let version = task.control_version();
    let initial = batch(&app, id);
    let old = KeySlot::Encryption(
        app.shared
            .store
            .active_key()
            .expect("key state")
            .expect("initial"),
    );
    let next = KeySlot::Encryption(host.rotate_key().expect("rotation"));
    assert!(old != next);
    assert_eq!(
        app.configure_task(id, replace(ORIGINAL), Some(version)),
        Ok(version)
    );
    assert_eq!(batch(&app, id), initial);
    for slot in [old, next] {
        let key = keys
            .stored
            .lock()
            .expect("keys")
            .remove(&slot)
            .expect("present");
        assert_eq!(
            app.configure_task(id, replace(OTHER), Some(version)),
            Err(SourceError::KeyUnavailable.into())
        );
        assert_eq!(app.task(id).as_ref(), Ok(&task));
        assert_eq!(batch(&app, id), initial);
        keys.insert(app.scope().profile, slot, &key)
            .expect("restore");
    }

    let changed = app
        .configure_task(id, replace(OTHER), Some(version))
        .expect("replace");
    assert_eq!(changed.get(), version.get() + 1);
    let sealed = batch(&app, id);
    assert_ne!(sealed, initial);
    let _historical = keys
        .stored
        .lock()
        .expect("keys")
        .remove(&old)
        .expect("old key");
    check(&app, id, changed, &["other.invalid"]);
    assert_eq!(host.shutdown(LIMIT), Ok(ShutdownState::Clean));
    let database = std::fs::read(temp.path().join("db").join("tasks.db")).expect("closed database");
    for field in ["first.invalid", "other.invalid", "opaque="] {
        assert!(
            !database
                .windows(field.len())
                .any(|window| window == field.as_bytes())
        );
    }
    let (host, app) = reopen(&temp, &app, keys.clone());
    check(&app, id, changed, &["other.invalid"]);
    assert_eq!(
        app.configure_task(id, replace(OTHER), Some(changed)),
        Ok(changed)
    );
    assert_eq!(batch(&app, id), sealed);
    assert!(!keys.stored.lock().expect("keys").contains_key(&old));
    assert_eq!(host.shutdown(LIMIT), Ok(ShutdownState::Clean));
}
