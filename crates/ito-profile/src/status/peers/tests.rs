//! Peer details must not outlive a scoped request or its writer. The
//! managed tests use a real tracked session without any tracker addresses.

use crate::{
    Activity, ManagedProfile, NetworkCapability, NetworkLimits, NetworkSettings, PrincipalId,
    ProfileClient, ProfileError, ShutdownState, StoreFailure, TaskId,
    fixture::{TORRENT, add, eventually, profile, unselected},
};
use ito_libtorrent::{ConnectedPeer, DriverError};
use std::{sync::mpsc::sync_channel, time::Duration};

fn example() -> ConnectedPeer {
    ConnectedPeer {
        address: ([127, 0, 0, 1], 7777).into(),
        client: "tester".into(),
        progress_ppm: 500_000,
        download_bytes_per_second: 100,
        upload_bytes_per_second: 0,
    }
}

fn enable(host: &ManagedProfile, app: &ProfileClient, id: TaskId) {
    let settings = NetworkSettings::new(
        [
            NetworkCapability::OutboundTcp,
            NetworkCapability::HttpTracker,
        ]
        .into(),
        NetworkLimits::new(Some(1), Some(65_536), Some(8_192)).expect("one connection"),
    )
    .expect("tracked session");
    host.configure_network(settings, Default::default())
        .expect("confirm");
    eventually(|| app.task_view(id).expect("authorized").status.activity == Activity::Transferring);
}

#[test]
fn a_peer_query_cannot_bypass_the_owner_or_resume_an_inactive_task() {
    let (_sessions, _temp, host, app) = profile();
    let id = add(&app, 2).task;
    let stranger = host
        .client(PrincipalId::new(2).expect("other principal"))
        .expect("other grant");
    assert_eq!(stranger.connected_peers(id), Err(ProfileError::Missing));
    assert_eq!(
        app.connected_peers(TaskId::new(u64::from(u32::MAX)).expect("unused task")),
        Err(ProfileError::Missing)
    );
    assert_eq!(app.connected_peers(id), Ok(Vec::new()));
    enable(&host, &app, id);
    for _ in 0..2 {
        assert_eq!(app.connected_peers(id), Ok(Vec::new()));
    }
    let paused = app.pause(id, None).expect("pause");
    assert_eq!(app.connected_peers(id), Ok(Vec::new()));
    assert_eq!(app.task(id).expect("unchanged").control_version(), paused);
    host.revoke(PrincipalId::new(1).expect("owner"))
        .expect("revoke");
    assert_eq!(
        app.connected_peers(id),
        Err(ProfileError::Storage(StoreFailure::Unauthorized))
    );
    assert_eq!(
        host.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
    assert_eq!(app.connected_peers(id), Err(ProfileError::Closed));
}

#[test]
fn a_page_needs_the_same_current_grant_and_must_fit_the_installed_limit() {
    let (_sessions, _temp, host, app) = profile();
    let id = add(&app, 2).task;
    enable(&host, &app, id);
    let read = |count| {
        super::sample(&app, id, |driver, task, action| {
            assert_eq!(driver.connected_peers(task, Some(action)), Ok(Vec::new()));
            Ok(vec![example(); count])
        })
    };
    assert_eq!(read(1), Ok(vec![example()]));
    assert_eq!(read(2), Err(ProfileError::Driver(DriverError::Native)));
    let mut inspected = false;
    let withdrawn = super::sample(&app, id, |_, _, _| {
        inspected = true;
        assert_eq!(app.shared.playback.stop(id), Err(StoreFailure::Busy.into()));
        assert!(matches!(
            app.shared.exclusive(id),
            Err(ProfileError::Storage(StoreFailure::Busy))
        ));
        host.configure_network(NetworkSettings::CLOSED, Default::default())
            .expect("withdraw while reading");
        Ok(vec![example()])
    });
    assert!(inspected);
    assert_eq!(withdrawn, Ok(Vec::new()));
    assert_eq!(app.connected_peers(id), Ok(Vec::new()));
    assert_eq!(
        host.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn an_authorized_page_at_the_session_ceiling_rejects_an_extra_row() {
    use crate::{TaskEdit, TaskLimits};
    let (_sessions, _temp, host, app) = profile();
    let id = add(&app, 2).task;
    let ceiling = TaskLimits::new(Some(200), None, None).expect("task limit");
    app.configure_task(id, TaskEdit::Limits(ceiling), None)
        .expect("commit");
    let settings = NetworkSettings::new(
        [
            NetworkCapability::OutboundTcp,
            NetworkCapability::HttpTracker,
        ]
        .into(),
        NetworkLimits::default(),
    )
    .expect("request");
    let confirmed = host
        .configure_network(settings, Default::default())
        .expect("authorize");
    let limit = confirmed
        .policy()
        .settings()
        .limits()
        .expect("active")
        .connections()
        .min(200) as usize;
    let read = |count: usize| {
        super::sample(&app, id, |_, _, action| {
            assert_eq!(
                action.settings().limits().expect("grant").connections() as usize,
                limit
            );
            Ok(vec![example(); count])
        })
    };
    eventually(|| read(limit) == Ok(vec![example(); limit]));
    assert_eq!(
        read(limit + 1),
        Err(ProfileError::Driver(DriverError::Native))
    );
    assert_eq!(
        host.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn a_late_page_is_not_delivered_to_a_replaced_or_closing_caller() {
    for close in [false, true] {
        let (_sessions, _temp, host, app) = profile();
        let id = add(&app, 2).task;
        enable(&host, &app, id);
        let result = super::sample(&app, id, |_, _, _| {
            if close {
                assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::TimedOut));
            } else {
                host.client(app.scope().principal).expect("replace grant");
            }
            Ok(vec![example()])
        });
        assert_eq!(
            result,
            Err(if close {
                ProfileError::Closed
            } else {
                StoreFailure::Unauthorized.into()
            })
        );
        assert_eq!(
            host.shutdown(Duration::from_secs(15)),
            Ok(ShutdownState::Clean)
        );
    }
}

#[test]
fn shutdown_cancels_a_query_waiting_for_an_edit_before_it_borrows_a_writer() {
    let (_sessions, _temp, host, app) = profile();
    let id = unselected(&app, TORRENT).task;
    let edit = app.shared.exclusive(id).expect("edit held");
    let (refused, wait) = sync_channel(0);
    let (resume, retry) = sync_channel(0);
    let timeout = Duration::from_secs(15);
    *app.shared.before_retry.lock().expect("gate") = Some(Box::new(move || {
        refused.send(()).expect("refused edit");
        retry.recv_timeout(timeout).expect("shutdown");
    }));
    std::thread::scope(|threads| {
        let pending = threads.spawn(|| app.connected_peers(id));
        wait.recv_timeout(timeout).expect("caller waiting");
        drop(edit);
        assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
        resume.send(()).expect("retry");
        assert_eq!(pending.join().expect("query"), Err(ProfileError::Closed));
    });
}
