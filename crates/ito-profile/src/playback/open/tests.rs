//! An unselected file must never win a session or reveal another client's choice.

use super::*;
use crate::{
    Activity, PrincipalId, ShutdownState, WaitReason,
    fixture::{add, eventually, profile, unscheduled},
};

#[test]
fn an_unselected_file_cannot_displace_another_download_before_dispatch() {
    let (_sessions, _temp, host, app) = profile();
    let active = [(); 8].map(|()| {
        let task = add(&app, 2).task;
        eventually(|| {
            app.task(task)
                .expect("active")
                .checkpoint_serial()
                .is_some()
        });
        app.task(task).expect("writer").execution()
    });
    let task = add(&app, 2).task;
    let waiting = |task| {
        app.task_view(task).expect("view").status.activity
            == Activity::Waiting(WaitReason::Capacity)
    };
    eventually(|| waiting(task));
    let queued = app.task(task).expect("queued choice");
    assert_eq!(queued.creation(), Creation::Ready);
    let selected = FileId::new(2).expect("selected");
    let excluded = FileId::new(1).expect("excluded");
    let timeout = Duration::from_secs(10);
    let other = host
        .client(PrincipalId::new(2).expect("other principal"))
        .expect("foreign client");
    for file in [selected, excluded] {
        assert_eq!(
            other.open_reader(task, file, timeout).err(),
            Some(ProfileError::Missing)
        );
        assert!(matches!(
            app.shared
                .store
                .playback_member(other.scope(), &queued, file),
            Err(ito_sqlite::StoreError::Unauthorized)
        ));
    }
    assert_eq!(
        app.open_reader(task, excluded, timeout).err(),
        Some(ProfileError::ReaderClosed)
    );
    let demand = &app.shared.demand;
    assert!(!demand.reader_pending(&queued, demand.now()));
    assert_eq!(app.task(task), Ok(queued));
    for owner in active {
        assert_eq!(
            app.task(owner.task).expect("same writer").execution(),
            owner
        );
    }

    // A legitimate open can still claim its turn. Prove membership again
    // for the displaced task whose selection belongs to its predecessor.
    let reader = app.open_reader(task, selected, timeout).expect("playback");
    eventually(|| active.iter().any(|owner| waiting(owner.task)));
    let parked = active
        .iter()
        .find(|owner| waiting(owner.task))
        .expect("one displaced download")
        .task;
    let inherited = app.task(parked).expect("successor");
    assert!(inherited.inherited_selection());
    assert_eq!(
        app.open_reader(parked, excluded, timeout).err(),
        Some(ProfileError::ReaderClosed)
    );
    assert_eq!(app.task(parked), Ok(inherited.clone()));
    assert!(!demand.reader_pending(&inherited, demand.now()));

    // Version one can belong to either the default or its replacement.
    let key = || app.request().expect("key");
    let paused = app
        .pause(key(), parked, inherited.control_version())
        .expect("pause");
    let choice = app
        .select(key(), parked, paused.control_version, &[excluded])
        .expect("replace inherited default");
    app.resume(key(), parked, choice.control_version)
        .expect("resume");
    let replaced = app.task(parked).expect("new queued choice");
    assert_eq!(inherited.selection(), replaced.selection());
    assert!(!replaced.inherited_selection());
    assert!(matches!(
        app.shared
            .store
            .playback_member(app.scope(), &inherited, selected),
        Err(ito_sqlite::StoreError::StalePlan)
    ));
    assert_eq!(
        app.open_reader(parked, selected, timeout).err(),
        Some(ProfileError::ReaderClosed)
    );
    assert!(!demand.reader_pending(&replaced, demand.now()));
    assert_eq!(app.task(parked), Ok(replaced));
    app.open_reader(parked, excluded, timeout)
        .expect("new selection")
        .cancel();
    reader.cancel();
    assert_eq!(
        host.shutdown(Duration::from_secs(45)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn a_superseded_file_keeps_its_claim_but_cannot_register_playback_demand() {
    let (_temp, app, _) = unscheduled();
    let original = add(&app, 1);
    let task = original.task;
    let key = || app.request().expect("request");
    let old = FileId::new(1).expect("old file");
    let selected = FileId::new(2).expect("replacement");
    let paused = app
        .pause(key(), task, original.control_version)
        .expect("pause");
    let replacement = app
        .select(key(), task, paused.control_version, &[selected])
        .expect("replace");
    app.resume(key(), task, replacement.control_version)
        .expect("run");
    let queued = app.task(task).expect("current selection");
    let demand = &app.shared.demand;
    let open = |file| app.open_reader(task, file, Duration::ZERO).err();
    for file in [old, FileId::new(u64::MAX).expect("outside layout")] {
        assert_eq!(open(file), Some(ProfileError::ReaderClosed));
        assert!(!demand.reader_pending(&queued, demand.now()));
    }
    assert_eq!(open(selected), Some(StoreFailure::Busy.into()));
    assert!(demand.reader_pending(&queued, demand.now()));
    assert_eq!(open(old), Some(ProfileError::ReaderClosed));
    assert!(demand.reader_pending(&queued, demand.now()));
    assert_eq!(app.task(task), Ok(queued.clone()));
    let store = &app.shared.store;
    store.revoke(app.scope().principal).expect("revoke");
    for file in [old, selected] {
        assert_eq!(open(file), Some(StoreFailure::Unauthorized.into()));
        assert!(matches!(
            store.playback_member(app.scope(), &queued, file),
            Err(ito_sqlite::StoreError::Unauthorized)
        ));
    }
    app.shared.stop();
    app.shared.announcers.join().expect("join");
}

#[test]
fn an_excluded_file_cannot_force_a_paused_completion_into_direct_playback() {
    let (_sessions, _temp, host, app) = profile();
    let initial = add(&app, 1);
    let task = initial.task;
    eventually(|| {
        app.task(task)
            .expect("writer")
            .completion()
            .is_some_and(ito_domain::Completion::wanted_complete)
    });
    app.pause(app.request().expect("pause"), task, initial.control_version)
        .expect("paused");
    eventually(|| app.task_view(task).expect("paused").status.activity == Activity::Idle);
    let paused = app.task(task).expect("live writer");
    assert!(matches!(paused.creation(), Creation::Bound(..)));
    let excluded = FileId::new(2).expect("not selected");
    let timeout = Duration::from_secs(10);
    assert_eq!(
        app.open_reader(task, excluded, timeout).err(),
        Some(ProfileError::ReaderClosed)
    );
    let demand = &app.shared.demand;
    assert!(!demand.reader_pending(&paused, demand.now()));
    assert_eq!(
        app.task(task).expect("writer").execution(),
        paused.execution()
    );
    assert_eq!(
        host.shutdown(Duration::from_secs(45)),
        Ok(ShutdownState::Clean)
    );
}
