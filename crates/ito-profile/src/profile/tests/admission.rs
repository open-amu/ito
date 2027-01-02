//! End admission between the process check and the actual call. A
//! waiting editor must also see revocation and competing host commands.

use super::*;
use crate::{
    FileId, PrincipalId, StoreFailure, Torrent,
    fixture::{TORRENT, next_window, profile_with, receipt, selection_receipt, unselected, window},
};
use std::sync::{Arc, mpsc::sync_channel};

const WAIT: Duration = Duration::from_secs(10);

#[test]
fn repeating_a_paused_queued_choice_never_reserves_another_version() {
    let (_temp, app, row) = crate::fixture::unscheduled();
    let file = FileId::new(1).expect("member");
    let first = app
        .pause(row.task, Some(row.control_version))
        .expect("pause");
    let current = app.select(row.task, Some(first), &[file]).expect("queue");
    let original = app.task(row.task).expect("queued");
    let marker = next_window(&app);
    assert_eq!(app.select(row.task, Some(current), &[file]), Ok(current));
    assert_eq!(app.select(row.task, None, &[file]), Ok(current));
    assert_eq!(window(&app), marker);
    assert_eq!(app.task(row.task), Ok(original));
    app.shared.stop();
    app.shared.announcers.join().expect("join");
}

#[test]
fn one_resume_can_release_a_read_suspend_without_changing_the_intent() {
    let (_temp, app, row) = crate::fixture::unscheduled();
    let original = app.task(row.task).expect("initial task");
    let now = std::time::Instant::now();
    for _ in 0..3 {
        app.shared.parking.damaged(&original, now);
    }
    let blocked = crate::coordinator::Report::Waiting(crate::coordinator::Parked::Damaged);
    assert_eq!(app.shared.parking.get(&original), blocked);
    assert_eq!(
        app.resume(row.task, Some(row.control_version)),
        Ok(row.control_version)
    );
    assert_ne!(app.shared.parking.get(&original), blocked);
    assert_eq!(app.task(row.task), Ok(original));
    app.shared.stop();
    app.shared.announcers.join().expect("join");
}

#[test]
fn repeated_desired_controls_leave_the_task_and_its_version_alone() {
    let (_temp, app, row) = crate::fixture::unscheduled();
    let original = app.task(row.task).expect("initial task");
    assert_eq!(
        app.resume(row.task, Some(row.control_version)),
        Ok(row.control_version)
    );
    assert_eq!(app.task(row.task), Ok(original));
    let paused = app.pause(row.task, None).expect("pause");
    let marker = next_window(&app);
    assert_eq!(app.pause(row.task, Some(paused)), Ok(paused));
    assert_eq!(app.pause(row.task, None), Ok(paused));
    assert_eq!(window(&app), marker);
    let removed = app.remove(row.task, Some(paused)).expect("remove");
    let original = app.task(row.task).expect("removed");
    assert_eq!(app.remove(row.task, None), Ok(removed));
    assert_eq!(app.remove(row.task, Some(removed)), Ok(removed));
    let stale = ito_domain::DomainError::VersionConflict {
        expected: paused,
        actual: removed,
    };
    assert_eq!(
        app.remove(row.task, Some(paused)),
        Err(ito_runtime::ServiceError::from(ito_engine::PlanError::from(stale)).into())
    );
    assert_eq!(app.task(row.task), Ok(original));
    app.shared.stop();
    app.shared.announcers.join().expect("join");
}

#[test]
fn a_store_closed_after_admission_is_visible_as_shutdown_across_the_managed_api() {
    let principal = PrincipalId::new(1).expect("user");
    let file = FileId::new(1).expect("file");
    let torrent = Torrent::parse(TORRENT).expect("torrent");
    for operation in [
        "task_view",
        "files",
        "recheck",
        "client",
        "revoke",
        "backup",
        "add",
        "pause",
        "resume",
        "remove",
        "select",
        "open_reader",
        "configure_network",
        "network_policy",
        "unsupported_network",
    ] {
        let (_sessions, temp, host, app) = profile();
        let host = Arc::new(host);
        let row = unselected(&app, TORRENT);
        let closing = Arc::clone(&host);
        let destination = temp.path().join("db/backup.db");
        *app.shared.after_admission.lock().expect("gate") = Some(Box::new(move || {
            assert_eq!(closing.shutdown(WAIT), Ok(ShutdownState::Clean));
        }));
        let error = match operation {
            "task_view" => app.task_view(row.task).err(),
            "files" => app.files(row.task).err(),
            "recheck" => app.recheck(row.task).err(),
            "client" => host.client(principal).err(),
            "revoke" => host.revoke(principal).err(),
            "backup" => host.backup(&destination).err(),
            "add" => app
                .add(
                    crate::fixture::host_id(),
                    &torrent,
                    crate::AddOptions::default(),
                )
                .err(),
            "pause" => app.pause(row.task, Some(row.control_version)).err(),
            "resume" => app.resume(row.task, Some(row.control_version)).err(),
            "remove" => app.remove(row.task, Some(row.control_version)).err(),
            "select" => app
                .select(row.task, Some(row.control_version), &[file])
                .err(),
            "open_reader" => app.open_reader(row.task, file, WAIT).err(),
            "network_policy" => host.network_policy().err(),
            "unsupported_network" => {
                let settings = crate::NetworkSettings::new(
                    crate::NetworkCapabilities::ALL,
                    crate::NetworkLimits::new(Some(1), Some(1), Some(1)).expect("limits"),
                )
                .expect("settings");
                host.configure_network(settings, Default::default()).err()
            }
            "configure_network" => host
                .configure_network(crate::NetworkSettings::CLOSED, Default::default())
                .err(),
            _ => panic!("unknown operation"),
        };
        assert_eq!(error, Some(ProfileError::Closed), "{operation}");
        assert!(!destination.exists());
    }
}

#[test]
fn no_wait_leaves_the_request_unused_and_a_later_call_accepts_it_once() {
    let (_sessions, _temp, host, app) = profile_with(|o| o.wait_budget(Duration::ZERO));
    let row = unselected(&app, TORRENT);
    let key = next_window(&app);
    let prior = app.task(row.task).expect("prior");
    let edit = app.shared.exclusive(row.task).expect("hold");
    let pause = || app.pause(row.task, Some(row.control_version));
    let files = [FileId::new(1).expect("file"); 257];
    for (invalid, reason) in [
        (&files[..0], StoreFailure::OutOfRange),
        (files.as_slice(), StoreFailure::InvalidPlan),
    ] {
        assert_eq!(
            app.select(row.task, Some(row.control_version), invalid),
            Err(reason.into())
        );
    }
    assert_eq!(pause(), Err(StoreFailure::Busy.into()));
    assert_eq!(receipt(&app, key), None);
    assert_eq!(app.task(row.task), Ok(prior));
    drop(edit);
    let control_version = pause().expect("retry once");
    assert_eq!(app.pause(row.task, None), Ok(control_version));
    assert_eq!(
        receipt(&app, key).expect("one receipt").control_version,
        control_version
    );
    assert_eq!(control_version.get(), row.control_version.get() + 1);
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn a_busy_edit_must_recheck_the_grant_version_and_profile_before_acceptance() {
    enum Change {
        Revoke,
        Pause,
        Close,
    }
    let principal = PrincipalId::new(1).expect("user");
    for change in [Change::Revoke, Change::Pause, Change::Close] {
        let (_sessions, temp, host, app) = profile();
        let row = unselected(&app, TORRENT);
        let other = window(&app);
        let key = next_window(&app);
        let edit = app.shared.exclusive(row.task).expect("hold");
        let (refused, wait) = sync_channel(0);
        let (retry, resume) = sync_channel(0);
        *app.shared.before_retry.lock().expect("gate") = Some(Box::new(move || {
            refused.send(()).expect("signal contention");
            resume.recv_timeout(WAIT).expect("change");
        }));
        let mut actual = row.control_version;
        thread::scope(|threads| {
            let pending = threads.spawn(|| app.pause(row.task, Some(row.control_version)));
            wait.recv_timeout(WAIT).expect("first refusal");
            drop(edit);
            let error = match change {
                Change::Revoke => {
                    host.revoke(principal).expect("revoke");
                    StoreFailure::Unauthorized.into()
                }
                Change::Pause => {
                    use ito_ports::acceptance::{Command, EngineService, Pause, Request};
                    actual = app
                        .shared
                        .service
                        .submit(Request {
                            window: other,
                            scope: app.scope,
                            command: Command::Pause(Pause {
                                request: other.request_id().expect("request"),
                                task: row.task,
                                expected: row.control_version,
                            }),
                        })
                        .expect("competing pause")
                        .control_version;
                    let conflict = ito_domain::DomainError::VersionConflict {
                        expected: row.control_version,
                        actual,
                    };
                    ito_runtime::ServiceError::from(ito_engine::PlanError::from(conflict)).into()
                }
                Change::Close => {
                    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
                    ProfileError::Closed
                }
            };
            retry.send(()).expect("retry");
            assert_eq!(pending.join().expect("join"), Err(error));
        });
        let host = if matches!(change, Change::Close) {
            crate::ManagedProfile::open(
                crate::ProfileOptions::new(
                    temp.path().join("db/tasks.db"),
                    temp.path().join("output"),
                )
                .expected(host.profile_id()),
            )
            .expect("reopen after refusal")
        } else {
            host
        };
        let next = host.client(principal).expect("fresh grant");
        assert_eq!(receipt(&next, key), None);
        assert_eq!(
            next.task(row.task).expect("latest").control_version(),
            actual
        );
        assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    }
}

#[test]
fn an_unrepresentable_wait_is_rejected_before_creating_the_database() {
    let temp = tempfile::tempdir().expect("temp");
    let database = temp.path().join("db");
    let output = temp.path().join("output");
    crate::create_private_directory(&database).expect("database directory");
    crate::create_private_directory(&output).expect("root");
    let path = database.join("tasks.db");
    let options = crate::ProfileOptions::new(&path, output).wait_budget(Duration::MAX);
    assert_eq!(
        crate::ManagedProfile::create(options).err(),
        Some(StoreFailure::OutOfRange.into())
    );
    assert!(!path.exists());
}

#[test]
fn a_removed_task_never_waits_for_a_new_selection_but_retains_the_previous_receipt() {
    use ito_ports::files::{FileStore, PayloadRoot};
    let (_sessions, _temp, host, app) = profile();
    let row = unselected(&app, TORRENT);
    let file = FileId::new(2).expect("file");
    let select = next_window(&app);
    let accepted = app
        .select(row.task, Some(row.control_version), &[file])
        .expect("choice");
    eventually(|| {
        app.task(row.task)
            .expect("sealed")
            .checkpoint_serial()
            .is_some()
    });
    let store = &app.shared.store;
    let group = store.manifest(store.history(), row.task).expect("claim");
    let pin = app
        .shared
        .output(row.task)
        .expect("root")
        .root
        .guard_payloads(&group)
        .expect("pin");
    let removed = app.remove(row.task, Some(accepted)).expect("remove");
    let retry = next_window(&app);
    *app.shared.before_retry.lock().expect("gate") = Some(Box::new(|| {
        panic!("a removed task cannot receive a new selection")
    }));
    assert_eq!(
        app.select(row.task, Some(removed), &[file]),
        Err(StoreFailure::StalePlan.into())
    );
    assert_eq!(receipt(&app, retry), None);
    assert_eq!(
        selection_receipt(&app, select, row.task, row.control_version, &[file]),
        Ok(accepted)
    );
    pin.close();
    eventually(|| app.task(row.task).expect("released").is_released());
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn an_identical_choice_must_still_check_admission_and_the_latest_grant() {
    let (_sessions, _temp, host, app) = profile();
    let file = FileId::new(2).expect("byte");
    let torrent = Torrent::parse(TORRENT).expect("torrent");
    let options = crate::AddOptions::new(crate::FileChoice::Only(vec![file])).paused();
    let row = app
        .add(crate::fixture::host_id(), &torrent, options)
        .expect("add");
    let before = app.task(row.task).expect("queued");
    let marker = next_window(&app);
    assert_eq!(app.select(row.task, None, &[file]), Ok(row.control_version));
    let next = host.client(app.scope.principal).expect("new grant");
    assert_eq!(
        app.select(row.task, None, &[file]),
        Err(StoreFailure::Unauthorized.into())
    );
    assert_eq!(window(&next), marker);
    assert_eq!(next.task(row.task), Ok(before));
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    for files in [&[file][..], &[]] {
        assert_eq!(
            next.select(row.task, None, files),
            Err(ProfileError::Closed)
        );
    }
}
