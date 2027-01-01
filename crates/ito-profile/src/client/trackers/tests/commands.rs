//! Exercise the accepted command through the public client. A proposal
//! alone cannot prove that a changed list survives a restart.

mod late;
mod rotation;
mod timing;

use super::*;
use crate::{
    ControlVersion, DomainError, ManagedProfile, PlanError, ProfileOptions, ServiceError, TaskEdit,
    TaskId, TrackerSlot,
};

const SLOT: TrackerSlot = TrackerSlot::Initial(FIRST);

fn add(url: &str) -> TaskEdit {
    TaskEdit::AddTracker { url: url.into() }
}

fn replace(url: &str) -> TaskEdit {
    TaskEdit::ReplaceTracker {
        slot: SLOT,
        url: url.into(),
    }
}

fn conflict(expected: ControlVersion, actual: ControlVersion) -> ProfileError {
    ServiceError::from(PlanError::from(DomainError::VersionConflict {
        expected,
        actual,
    }))
    .into()
}

fn reopen(
    temp: &tempfile::TempDir,
    app: &ProfileClient,
    keys: Arc<Keys>,
) -> (ManagedProfile, ProfileClient) {
    let options = ProfileOptions::new(
        temp.path().join("db").join("tasks.db"),
        temp.path().join("output"),
    )
    .expected(app.scope().profile)
    .keys(keys);
    let host = ManagedProfile::open(options).expect("open");
    let client = host.client(app.scope().principal).expect("new grant");
    (host, client)
}

fn batch(app: &ProfileClient, task: TaskId) -> Option<SealedSources> {
    app.shared
        .store
        .load_sources(app.scope(), task)
        .expect("current batch")
}

fn check(app: &ProfileClient, task: TaskId, version: ControlVersion, expected: &[&str]) {
    let rows = app.trackers(task).expect("current trackers");
    assert_eq!(rows.len(), expected.len());
    for (index, row) in (1u16..).zip(&rows) {
        assert_eq!(
            row.slot,
            TrackerSlot::Initial(NonZeroU16::new(index).expect("slot"))
        );
        assert_eq!(row.control_version, version);
        assert!(row.last.is_none() && row.next.is_none());
        assert!(row.domain == expected[usize::from(index - 1)]);
    }
    let debug = format!("{rows:?}");
    assert!(!debug.contains(".invalid") && !debug.contains("opaque"));
}

#[test]
fn adding_the_first_tracker_twice_publishes_only_one_new_version_and_batch() {
    let keys = Arc::new(Keys::default());
    let (_sessions, _temp, host, app) = profile_with(|o| o.keys(keys.clone()));
    let task = create(&app, false, false);
    let id = task.execution().task;
    let version = app
        .configure_task(id, add(OTHER), None)
        .expect("first tracker");
    assert_eq!(version.get(), task.control_version().get() + 1);
    let changed = app.task(id).expect("after addition");
    let sealed = batch(&app, id).expect("encrypted");
    check(&app, id, version, &["other.invalid"]);
    assert_eq!(app.configure_task(id, add(OTHER), None), Ok(version));
    assert_eq!(app.task(id), Ok(changed));
    assert_eq!(batch(&app, id), Some(sealed));
    assert_eq!(keys.stored.lock().expect("keys").len(), 2);
    assert_eq!(host.shutdown(LIMIT), Ok(ShutdownState::Clean));
}

#[test]
fn a_stale_removal_cannot_consume_the_tracker_that_moved_into_its_slot() {
    let keys = Arc::new(Keys::default());
    let (_sessions, temp, host, app) = profile_with(|o| o.keys(keys.clone()));
    let task = create(&app, false, true);
    let id = task.execution().task;
    let added = app
        .configure_task(id, add(OTHER), Some(task.control_version()))
        .expect("add");
    check(&app, id, added, &["first.invalid", "other.invalid"]);
    let remove = TaskEdit::RemoveTracker { slot: SLOT };
    let next = app
        .configure_task(id, remove.clone(), Some(added))
        .expect("remove");
    assert_eq!(next.get(), added.get() + 1);
    let snapshot = app.task(id).expect("new version");
    let sealed = batch(&app, id);
    let loads = keys.loads.load(Ordering::Relaxed);
    for edit in [remove.clone(), replace(ORIGINAL)] {
        assert_eq!(
            app.configure_task(id, edit.clone(), None),
            Err(StoreFailure::InvalidPlan.into())
        );
        assert_eq!(
            app.configure_task(id, edit, Some(added)),
            Err(conflict(added, next))
        );
    }
    assert_eq!(keys.loads.load(Ordering::Relaxed), loads);
    assert_eq!(app.task(id), Ok(snapshot));
    assert_eq!(batch(&app, id), sealed);
    check(&app, id, next, &["other.invalid"]);
    let last = app
        .configure_task(id, remove, Some(next))
        .expect("remove last");
    assert_eq!(last.get(), next.get() + 1);
    assert!(batch(&app, id).is_none());
    check(&app, id, last, &[]);
    assert_eq!(host.shutdown(LIMIT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp, &app, keys);
    assert_eq!(app.task(id).expect("reopen").control_version(), last);
    check(&app, id, last, &[]);
    assert_eq!(host.shutdown(LIMIT), Ok(ShutdownState::Clean));
}

#[test]
fn a_private_edit_requires_independent_site_evidence_before_any_key_access() {
    let keys = Arc::new(Keys::default());
    let (_sessions, _temp, host, app) = profile_with(|o| o.keys(keys.clone()));
    let task = create(&app, true, true);
    let id = task.execution().task;
    let sealed = batch(&app, id);
    let loads = keys.loads.load(Ordering::Relaxed);
    let version = task.control_version();
    for edit in [
        add(OTHER),
        replace("https://first.invalid/renewed?opaque=private"),
        TaskEdit::RemoveTracker { slot: SLOT },
    ] {
        assert!(!format!("{edit:?}").contains(".invalid"));
        let result = app.configure_task(id, edit, Some(version));
        assert_eq!(result, Err(SourceError::Invalid.into()));
        assert!(!format!("{result:?}").contains("opaque"));
    }
    assert_eq!(keys.loads.load(Ordering::Relaxed), loads);
    assert_eq!(app.task(id), Ok(task));
    assert_eq!(batch(&app, id), sealed);
    check(&app, id, version, &["first.invalid"]);
    assert_eq!(host.shutdown(LIMIT), Ok(ShutdownState::Clean));
}
