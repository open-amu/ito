//! Time spent probing a parked file group counts against the slot wait.

use super::*;
use crate::fixture;
use std::time::Duration;

#[test]
fn an_open_that_expires_during_file_checks_cannot_start_a_reader_only_session() {
    let (_temp, app, _) = fixture::unscheduled();
    let shared = &app.shared;
    let row = fixture::add(&app, 2);
    let task = app.task(row.task).expect("queued selection");
    let mut slots = Slots::default();
    let at = Instant::now();
    assert!(shared.demand.request_reader(&task, at));
    assert!(
        shared
            .demand
            .reader_pending(&task, at + Duration::from_secs(29))
    );
    shared.demand.set_time(at + Duration::from_secs(30));
    start(&mut slots, shared, &task, true, None).expect("after probe");
    let started = slots.active(row.task);
    shared.stop();
    slots.join(shared).expect("join");
    shared.announcers.join().expect("announcers");
    assert!(!started, "expired reader occupied a session");
    assert_eq!(shared.parking.get(&task), Report::Idle);
    shared.store.close().expect("close");
    shared.lock.cancel_startup().expect("no driver registered");
}

#[test]
fn a_renewal_between_grant_lookup_and_commit_preserves_only_the_same_pins() {
    check_publication(true, None);
}

#[test]
fn revocation_between_grant_lookup_and_commit_drops_the_candidate_without_publication() {
    check_publication(false, None);
}

#[cfg(unix)]
#[test]
fn a_renewed_owner_cannot_publish_a_substituted_candidate() {
    check_publication(true, Some(Attempt::Retry));
    check_publication(true, Some(Attempt::First));
}

#[derive(PartialEq)]
enum Attempt {
    First,
    Retry,
}

fn check_publication(renew: bool, substitute: Option<Attempt>) {
    use std::fs;
    let (temp, app, _) = fixture::unscheduled();
    let shared = &app.shared;
    let store = &shared.store;
    let old = app.scope();
    let task = fixture::add(&app, 2).task;
    let original = temp.path().join("output/x/b");
    fs::rename(&original, temp.path().join("away")).expect("move");
    fs::write(&original, b"stranger").expect("occupied");
    let accepted = app.recheck(task).expect("queued");
    let queued = app.task(task).expect("queued");
    let root = shared.output(task).expect("root").root;
    let mut slots = Slots::default();
    shared
        .refuse_replacement
        .store(1, std::sync::atomic::Ordering::Release);
    assert!(!recheck::ready(&mut slots, shared, &queued).expect("inspect"));
    assert!(slots.replacement.is_some());
    let first = temp.path().join("output/x/b(1)");
    assert!(first.is_file());
    let next = if renew {
        Some(store.authorize(old.principal).expect("renew"))
    } else {
        store.revoke(old.principal).expect("revoke");
        None
    };
    assert_eq!(
        app.task(task),
        Err(ProfileError::Storage(StoreFailure::Unauthorized))
    );
    let displace = || {
        fs::rename(&first, temp.path().join("pinned")).expect("move behind pin");
        fs::write(&first, b"substitute").expect("occupy candidate");
    };
    if substitute == Some(Attempt::First) {
        displace();
    }
    recheck::commit(&mut slots, shared, &queued, old).expect("first attempt");
    assert_eq!(shared.task(task).expect("no stale publication"), queued);
    if let Some(scope) = next
        && substitute != Some(Attempt::First)
    {
        assert!(slots.replacement.is_some(), "lost the exclusive candidate");
        let other = crate::PrincipalId::new(2).expect("unrelated");
        let unrelated = store.authorize(other).expect("second owner");
        assert_ne!(unrelated.principal, scope.principal);
        for wrong in [old, unrelated] {
            assert_eq!(
                shared
                    .files(&root)
                    .replace_missing(wrong, slots.replacement.as_ref().expect("held")),
                Err(StoreFailure::Unauthorized)
            );
        }
        if substitute == Some(Attempt::Retry) {
            displace();
        }
        recheck::retry(&mut slots, shared, &queued).expect("current owner");
        let published = shared.task(task).expect("read back");
        if substitute == Some(Attempt::Retry) {
            assert_eq!(published, queued);
            assert!(slots.replacement.is_none());
        } else {
            assert_eq!(published.revision().get(), queued.revision().get() + 1);
            assert_eq!(published.control_version(), accepted);
            assert!(published.recheck_requested());
        }
    }
    assert!(slots.replacement.is_none());
    assert_eq!(shared.scheduler.usage().expect("released").messages, 0);
    assert!(!temp.path().join("output/x/b(2)").exists());
    assert_eq!(fs::read(original).expect("stranger"), b"stranger");
    let candidate = if substitute.is_some() {
        assert_eq!(fs::read(&first).expect("untouched"), b"substitute");
        temp.path().join("pinned")
    } else {
        first
    };
    assert!(fs::read(candidate).expect("candidate").is_empty());
    shared.stop();
    slots.join(shared).expect("join");
    shared.announcers.join().expect("announcers");
    store.close().expect("close");
    shared.lock.cancel_startup().expect("no dispatch");
}
