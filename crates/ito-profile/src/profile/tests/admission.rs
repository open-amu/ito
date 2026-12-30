//! End admission between the process check and the actual call. A
//! waiting editor must also see revocation and competing host commands.

use super::*;
use crate::{
    FileId, Metainfo, PrincipalId, StoreFailure,
    fixture::{TORRENT, profile_with},
};
use std::sync::{Arc, mpsc::sync_channel};

const WAIT: Duration = Duration::from_secs(10);

#[test]
fn a_store_closed_after_admission_is_visible_as_shutdown_across_the_managed_api() {
    let principal = PrincipalId::new(1).expect("user");
    let file = FileId::new(1).expect("file");
    let (info, sources) = Metainfo::extract(TORRENT).expect("torrent");
    for operation in [
        "task_view",
        "layout",
        "receipt",
        "client",
        "revoke",
        "backup",
        "create",
        "pause",
        "resume",
        "remove",
        "select",
        "open_reader",
        "configure_network",
    ] {
        let (_sessions, temp, host, app) = profile();
        let host = Arc::new(host);
        let row = app
            .create(app.request().expect("request"), &info, &sources)
            .expect("create");
        let key = app.request().expect("edit");
        let closing = Arc::clone(&host);
        let destination = temp.path().join("db/backup.db");
        *app.shared.after_admission.lock().expect("gate") = Some(Box::new(move || {
            assert_eq!(closing.shutdown(WAIT), Ok(ShutdownState::Clean));
        }));
        let error = match operation {
            "task_view" => app.task_view(row.task).err(),
            "layout" => app.layout(row.task).err(),
            "receipt" => app.receipt(key).err(),
            "client" => host.client(principal).err(),
            "revoke" => host.revoke(principal).err(),
            "backup" => host.backup(&destination).err(),
            "create" => app.create(key, &info, &sources).err(),
            "pause" => app.pause(key, row.task, row.control_version).err(),
            "resume" => app.resume(key, row.task, row.control_version).err(),
            "remove" => app.remove(key, row.task, row.control_version).err(),
            "select" => app
                .select(key, row.task, row.control_version, &[file])
                .err(),
            "open_reader" => app.open_reader(row.task, file, WAIT).err(),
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
    let (info, sources) = Metainfo::extract(TORRENT).expect("torrent");
    let row = app
        .create(app.request().expect("request"), &info, &sources)
        .expect("create");
    let key = app.request().expect("edit");
    let prior = app.task(row.task).expect("prior");
    let edit = app.shared.exclusive(row.task).expect("hold");
    let pause = || app.pause(key, row.task, row.control_version);
    let files = [FileId::new(1).expect("file"); ito_ports::files::MAX_TARGETS + 1];
    for invalid in [&files[..0], files.as_slice()] {
        assert_eq!(
            app.select(key, row.task, row.control_version, invalid),
            Err(StoreFailure::OutOfRange.into())
        );
    }
    let mut wrong = key.window();
    wrong.history.epoch = crate::StoreEpoch::new(wrong.history.epoch.get() + 1).expect("epoch");
    let wrong = crate::ProfileRequest::from_window(wrong).expect("request in another history");
    assert_eq!(
        app.pause(wrong, row.task, row.control_version),
        Err(StoreFailure::WrongEpoch.into())
    );
    assert_eq!(pause(), Err(StoreFailure::Busy.into()));
    assert_eq!(app.receipt(key), Ok(None));
    assert_eq!(app.task(row.task), Ok(prior));
    drop(edit);
    let receipt = pause().expect("retry once");
    assert_eq!(pause(), Ok(receipt));
    assert_eq!(app.receipt(key), Ok(Some(receipt)));
    assert_eq!(receipt.control_version.get(), row.control_version.get() + 1);
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn a_busy_edit_must_recheck_the_grant_version_and_profile_before_acceptance() {
    enum Change {
        Revoke,
        Pause,
        Close,
    }
    let (info, sources) = Metainfo::extract(TORRENT).expect("torrent");
    let principal = PrincipalId::new(1).expect("user");
    for change in [Change::Revoke, Change::Pause, Change::Close] {
        let (_sessions, temp, host, app) = profile();
        let row = app
            .create(app.request().expect("request"), &info, &sources)
            .expect("create");
        let key = app.request().expect("edit");
        let edit = app.shared.exclusive(row.task).expect("hold");
        let (refused, wait) = sync_channel(0);
        let (retry, resume) = sync_channel(0);
        *app.shared.before_retry.lock().expect("gate") = Some(Box::new(move || {
            refused.send(()).expect("signal contention");
            resume.recv_timeout(WAIT).expect("change");
        }));
        let mut actual = row.control_version;
        thread::scope(|threads| {
            let pending = threads.spawn(|| app.pause(key, row.task, row.control_version));
            wait.recv_timeout(WAIT).expect("first refusal");
            drop(edit);
            let error = match change {
                Change::Revoke => {
                    host.revoke(principal).expect("revoke");
                    StoreFailure::Unauthorized.into()
                }
                Change::Pause => {
                    let other = app.request().expect("competing key");
                    actual = app
                        .pause(other, row.task, row.control_version)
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
        assert_eq!(next.receipt(key), Ok(None));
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
    let (info, sources) = Metainfo::extract(TORRENT).expect("torrent");
    let row = app
        .create(app.request().expect("request"), &info, &sources)
        .expect("create");
    let file = FileId::new(2).expect("file");
    let select = app.request().expect("choice");
    let choose = || app.select(select, row.task, row.control_version, &[file]);
    let accepted = choose().expect("choice");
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
        .root()
        .expect("root")
        .guard_payloads(&group)
        .expect("pin");
    let removed = app
        .remove(
            app.request().expect("remove"),
            row.task,
            accepted.control_version,
        )
        .expect("remove");
    let retry = app.request().expect("new choice");
    *app.shared.before_retry.lock().expect("gate") = Some(Box::new(|| {
        panic!("a removed task cannot receive a new selection")
    }));
    assert_eq!(
        app.select(retry, row.task, removed.control_version, &[file]),
        Err(StoreFailure::StalePlan.into())
    );
    assert_eq!(app.receipt(retry), Ok(None));
    assert_eq!(choose(), Ok(accepted));
    pin.close();
    eventually(|| app.task(row.task).expect("released").is_released());
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}
