//! A principal's quota cannot grant, revoke or bypass access to another principal's files.

use crate::{
    AddOptions, ManagedProfile, PrincipalId, ProfileError, ProfileOptions, ShutdownState,
    StoreFailure, Torrent,
    fixture::{TORRENT, eventually, host_id, profile, profile_with},
};
use ito_ports::files::{FileStore, PayloadRoot};
use std::{
    sync::{Arc, mpsc::sync_channel},
    thread,
    time::Duration,
};

const WAIT: Duration = Duration::from_secs(10);

#[test]
fn a_zero_limit_before_authorization_blocks_only_this_principals_new_additions() {
    let (_sessions, temp, host, first) = profile();
    let second = PrincipalId::new(2).expect("second");
    let torrent = Torrent::parse(TORRENT).expect("fixture");
    let options = AddOptions::default().paused();
    let key = host_id();
    let root = temp.path().join("output");
    assert_eq!(host.set_task_limit(second, Some(0)), Ok(()));
    let blocked = host.client(second).expect("first grant");
    let attempt = || blocked.add(key, &torrent, options.clone());
    assert_eq!(attempt(), Err(StoreFailure::QuotaExceeded.into()));
    assert!(!root.join("x").exists());
    let original = first
        .add(key, &torrent, options.clone())
        .expect("unlimited sibling");
    assert!(root.join("x/b").is_file());
    assert_eq!(host.set_task_limit(second, Some(1)), Ok(()));
    let independent = attempt().expect("first claim");
    assert_ne!(original.task, independent.task);
    assert!(root.join("x(1)/b").is_file());
    assert_eq!(host.set_task_limit(second, Some(0)), Ok(()));
    assert_eq!(attempt(), Ok(independent));
    assert_eq!(
        blocked.add(host_id(), &torrent, options.clone()),
        Err(StoreFailure::QuotaExceeded.into())
    );
    assert!(!root.join("x(2)").exists());
    assert_eq!(host.revoke(second), Ok(()));
    assert_eq!(host.set_task_limit(second, None), Ok(()));
    assert_eq!(attempt(), Err(StoreFailure::Unauthorized.into()));
    let active = host.client(second).expect("new grant");
    assert_eq!(active.add(key, &torrent, options.clone()), Ok(independent));
    let another = active
        .add(host_id(), &torrent, options)
        .expect("limit removed");
    assert_ne!(another.task, independent.task);
    assert!(root.join("x(2)/b").is_file());
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(
        host.set_task_limit(second, Some(u32::MAX)),
        Err(ProfileError::Closed)
    );
}

#[test]
fn removal_keeps_the_claim_until_the_last_pin_is_released() {
    let (_sessions, temp, host, app) = profile();
    let torrent = Torrent::parse(TORRENT).expect("fixture");
    let add = |key| app.add(key, &torrent, AddOptions::default().paused());
    let key = host_id();
    let waiting = host_id();
    host.set_task_limit(app.scope.principal, Some(1))
        .expect("one claim");
    let first = add(key).expect("accepted");
    let store = &app.shared.store;
    let group = store.manifest(store.history(), first.task).expect("claim");
    let pin = app
        .shared
        .output(first.task)
        .expect("root")
        .root
        .guard_payloads(&group)
        .expect("hold claim");
    let removed = app
        .remove(first.task, Some(first.control_version))
        .expect("remove");
    assert!(!app.task(first.task).expect("held").is_released());
    assert_eq!(add(key), Ok(first));
    assert_eq!(add(waiting), Err(StoreFailure::QuotaExceeded.into()));
    assert!(!temp.path().join("output/x(1)").exists());
    pin.close();
    eventually(|| app.task(first.task).expect("released").is_released());
    let fresh = add(waiting).expect("same rejected key");
    assert_ne!(fresh.task, first.task);
    assert_eq!(add(key), Ok(first));
    assert_eq!(add(waiting), Ok(fresh));
    assert_eq!(
        app.task(first.task).expect("retained").control_version(),
        removed
    );
    assert!(temp.path().join("output/x(1)/b").is_file());
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn a_zero_wait_limit_change_cannot_race_file_allocation() {
    let (_sessions, _temp, host, app) = profile_with(|o| o.wait_budget(Duration::ZERO));
    let allocating = app
        .shared
        .scheduler
        .admit_metainfo()
        .expect("pending addition");
    let principal = app.scope.principal;
    assert_eq!(
        host.set_task_limit(principal, Some(0)),
        Err(StoreFailure::Busy.into())
    );
    drop(allocating);
    let torrent = Torrent::parse(TORRENT).expect("fixture");
    app.add(host_id(), &torrent, AddOptions::default().paused())
        .expect("unchanged");
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn a_waiting_limit_change_commits_only_if_shutdown_has_not_won() {
    for stop in [false, true] {
        let (_sessions, temp, host, app) = profile();
        let principal = app.scope.principal;
        let allocating = app
            .shared
            .scheduler
            .admit_metainfo()
            .expect("pending addition");
        let (entered, wait) = sync_channel(1);
        let (release, gate) = sync_channel(1);
        *app.shared.before_retry.lock().expect("gate") = Some(Box::new(move || {
            entered.send(()).expect("waiting");
            gate.recv_timeout(WAIT).expect("retry");
        }));
        thread::scope(|scope| {
            let change = scope.spawn(|| host.set_task_limit(principal, Some(0)));
            wait.recv_timeout(WAIT)
                .expect("quota must wait for allocation");
            if stop {
                assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::TimedOut));
            }
            drop(allocating);
            release.send(()).expect("resume");
            let expected = if stop {
                Err(ProfileError::Closed)
            } else {
                Ok(())
            };
            assert_eq!(change.join().expect("quota"), expected);
        });
        assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
        let options =
            ProfileOptions::new(temp.path().join("db/tasks.db"), temp.path().join("output"));
        let reopened = ManagedProfile::open(options).expect("open");
        let app = reopened.client(principal).expect("new grant");
        let torrent = Torrent::parse(TORRENT).expect("fixture");
        let result = app.add(host_id(), &torrent, AddOptions::default().paused());
        if stop {
            result.expect("unchanged");
        } else {
            assert_eq!(result, Err(StoreFailure::QuotaExceeded.into()));
        }
        assert_eq!(reopened.shutdown(WAIT), Ok(ShutdownState::Clean));
    }
}

#[test]
fn shutdown_after_admission_turns_a_refused_quota_change_into_closed() {
    let (_sessions, _temp, host, app) = profile();
    let host = Arc::new(host);
    let closing = Arc::clone(&host);
    *app.shared.after_admission.lock().expect("gate") = Some(Box::new(move || {
        assert_eq!(closing.shutdown(WAIT), Ok(ShutdownState::Clean));
    }));
    assert_eq!(
        host.set_task_limit(app.scope.principal, Some(0)),
        Err(ProfileError::Closed)
    );
}
