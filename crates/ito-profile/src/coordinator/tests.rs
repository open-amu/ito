//! Session pressure and failed releases must never displace an active reader
//! or strand a different task. No data can arrive without a network grant.

use crate::fixture::{TORRENT, add, eventually, profile};
use crate::{FileId, Metainfo, ProfileError, ReadStatus, ShutdownState};
use ito_domain::{Creation, Desired};
use ito_ports::{
    files::{FileStore, PayloadRoot},
    store::StoreFailure,
};
use std::{fs, time::Duration};

mod reselection;
#[cfg(unix)]
mod root;
mod selection;

#[test]
fn eight_paused_incomplete_writers_allow_a_ninth_task_and_resume_after_recheck() {
    let (_sessions, _temp, host, app) = profile();
    let key = || app.request().expect("key");
    let store = &*app.shared.store;
    let manifest = |task| {
        store
            .manifest(store.history(), task)
            .expect("claimed files")
    };
    let mut paused = Vec::new();
    for _ in 0..8 {
        let row = add(&app, 2);
        let task = row.task;
        eventually(|| {
            app.task(task)
                .expect("sealed")
                .checkpoint_serial()
                .is_some()
                && app
                    .task_view(task)
                    .map(|view| view.record.completion())
                    .expect("sample")
                    .is_some_and(|c| !c.wanted_complete())
        });
        app.pause(key(), task, row.control_version).expect("pause");
        eventually(|| app.task(task).expect("writer").writers().all_paused());
        paused.push((app.task(task).expect("paused"), manifest(task)));
    }
    // Hold the first writer's drain beyond playback deregistration. The
    // coordinator must see that retirement in subsequent admission scans.
    let first = paused[0].0.execution().task;
    let pin = app
        .shared
        .root()
        .expect("root")
        .guard_payloads(&paused[0].1)
        .expect("delay retirement");
    let ninth = add(&app, 2).task;
    eventually(|| !app.shared.playback.idle(first));
    let (info, sources) = Metainfo::extract(TORRENT).expect("torrent");
    for _ in 0..2 {
        let other = app.create(key(), &info, &sources).expect("another scan");
        app.remove(key(), other.task, other.control_version)
            .expect("remove");
        eventually(|| {
            app.task(other.task)
                .expect("scan reached tail")
                .is_released()
        });
    }
    pin.close();
    eventually(|| app.task(first).expect("yielded").creation() == Creation::Ready);
    eventually(|| {
        app.task(ninth)
            .expect("ninth")
            .checkpoint_serial()
            .is_some()
    });
    let yielded: Vec<_> = paused
        .iter()
        .filter(|(row, _)| {
            app.task(row.execution().task).expect("retained").creation() == Creation::Ready
        })
        .collect();
    assert_eq!(yielded.len(), 1, "one waiting task needs one retirement");
    let (old, files) = yielded[0];
    let task = old.execution().task;
    let retained = app.task(task).expect("owned");
    assert_eq!(retained.desired(), Desired::Paused);
    assert!(!retained.is_released());
    assert!(&manifest(task) == files);
    assert_eq!(retained.download(), old.download());
    assert_eq!(retained.control_version(), old.control_version());
    assert_ne!(retained.execution(), old.execution());
    assert!(retained.needs_full_recheck());
    assert_eq!(retained.checkpoint_serial(), None);
    assert_eq!(retained.confirmed_selection(), None);
    assert_eq!(retained.latest_selection(), old.confirmed_selection());
    let payload = FileId::new(2).expect("selected file");
    assert!(matches!(
        app.open_reader(task, payload, Duration::ZERO),
        Err(ProfileError::Storage(StoreFailure::StalePlan))
    ));
    let extra = FileId::new(1).expect("empty file");
    let replacement = app
        .select(key(), task, retained.control_version(), &[extra, payload])
        .expect("change selection without borrowing a ninth session");
    assert_eq!(app.task(task).expect("queued").desired(), Desired::Paused);
    let resumed = app
        .resume(key(), task, replacement.control_version)
        .expect("resume");
    eventually(|| {
        let current = app.task(task).expect("verified");
        current.checkpoint_serial().is_some()
            && !current.rechecking()
            && current
                .writers()
                .bindings()
                .any(|binding| current.writers().binding_paused(binding) == Some(false))
    });
    let current = app.task(task).expect("resumed");
    assert_eq!(current.confirmed_selection(), retained.latest_selection());
    assert_eq!(current.control_version(), resumed.control_version);
    assert_eq!(current.execution(), retained.execution());
    assert!(!current.is_released());
    assert!(&manifest(task) == files);
    let reader = app
        .open_reader(task, payload, Duration::from_secs(10))
        .expect("same selected file");
    reader.cancel();
    eventually(|| app.shared.playback.idle(task));
    app.open_reader(task, extra, Duration::from_secs(10))
        .expect("additional selected file")
        .cancel();
    assert_eq!(
        host.shutdown(Duration::from_secs(45)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn a_completed_session_yields_its_slot_to_the_ninth_task_without_losing_its_files() {
    let (_sessions, _temp, host, app) = profile();
    let mut active = Vec::new();
    for index in 0..8 {
        let task = add(&app, if index == 0 { 1 } else { 2 }).task;
        eventually(|| app.task(task).expect("task").checkpoint_serial().is_some());
        active.push(task);
    }
    let first = active[0];
    let old = app.task(first).expect("initial");
    eventually(|| {
        app.task_view(first)
            .map(|view| view.record.completion())
            .expect("completion")
            .is_some_and(|sample| sample.wanted_complete())
    });
    let payload = FileId::new(1).expect("empty file");
    let reader = app
        .open_reader(first, payload, Duration::from_secs(10))
        .expect("active reader");
    assert!(!app.shared.playback.idle(first));
    let ninth = add(&app, 2).task;
    eventually(|| {
        app.task_view(ninth).map(|view| view.status.activity)
            == Ok(crate::Activity::Waiting(crate::WaitReason::Capacity))
    });
    assert_eq!(
        app.task(first).expect("pinned").execution(),
        old.execution()
    );
    assert_eq!(
        reader.read_at(0, &mut [0], Duration::ZERO),
        Ok(ReadStatus::TimedOut)
    );
    reader.cancel();
    eventually(|| {
        app.task(ninth)
            .expect("granted")
            .checkpoint_serial()
            .is_some()
    });
    let retained = app.task(first).expect("still owned");
    assert_eq!(retained.creation(), Creation::Ready);
    assert!(!retained.is_released());
    assert_ne!(retained.execution(), old.execution());
    assert_eq!(retained.desired(), Desired::Run);
    assert_eq!(retained.control_version(), old.control_version());
    assert!(
        app.task_view(first)
            .map(|view| view.record.completion())
            .expect("progress")
            .expect("sample")
            .wanted_complete()
    );
    // Reopening must preserve the original selection while the successor
    // obtains independent readback, verification and resume confirmation.
    assert!(matches!(
        app.open_reader(first, payload, Duration::ZERO),
        Err(ProfileError::Storage(StoreFailure::Busy))
    ));
    eventually(|| {
        app.task_view(first).map(|view| view.status.activity)
            == Ok(crate::Activity::Waiting(crate::WaitReason::Capacity))
    });
    assert!(
        app.task_view(first)
            .map(|view| view.record.completion())
            .expect("progress")
            .expect("sample")
            .wanted_complete()
    );
    let second = active[1];
    let control_version = app.task(second).expect("second task").control_version();
    let store = &*app.shared.store;
    let group = store.manifest(store.history(), second).expect("group");
    let pin = app
        .shared
        .root()
        .expect("root")
        .guard_payloads(&group)
        .expect("delay release");
    app.remove(app.request().expect("key"), second, control_version)
        .expect("free a slot");
    eventually(|| {
        app.task_view(second).map(crate::status::obstacle) == Ok(Some(crate::status::Files))
    });
    eventually(|| {
        let task = app.task(first).expect("reopened");
        task.checkpoint_serial().is_some()
            && !task.rechecking()
            && task
                .writers()
                .bindings()
                .any(|binding| task.writers().binding_paused(binding) == Some(false))
    });
    let latest = app.task(first).expect("verified");
    assert_eq!(latest.control_version(), retained.control_version());
    assert_eq!(latest.execution(), retained.execution());
    let reopened = app
        .open_reader(first, payload, Duration::from_secs(10))
        .expect("reopen reader");
    reopened.cancel();
    assert!(!app.task(second).expect("still held").is_released());
    pin.close();
    eventually(|| app.task(second).expect("removed").is_released());
    // A caller deadline cannot give back a slot that is still draining.
    let edit = app.shared.exclusive(ninth).expect("hold final comparison");
    assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::TimedOut));
    assert_eq!(app.request(), Err(ProfileError::Closed));
    drop(edit);
    assert_eq!(
        host.shutdown(Duration::from_secs(45)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn a_missing_lease_blocks_only_its_group_until_the_original_file_returns() {
    let (_sessions, temp, host, app) = profile();
    let (input, sources) = Metainfo::extract(TORRENT).expect("single byte");
    let row = app
        .create(app.request().expect("key"), &input, &sources)
        .expect("waiting for selection");
    let store = &*app.shared.store;
    let group = store.manifest(store.history(), row.task).expect("group");
    let lease = temp
        .path()
        .join("output")
        .join(format!(".ito-lease-{}", group.name()));
    let saved = temp.path().join("original");
    fs::rename(&lease, &saved).expect("move the lease aside");
    app.remove(app.request().expect("key"), row.task, row.control_version)
        .expect("remove");
    eventually(|| {
        app.task_view(row.task)
            .map(crate::status::obstacle)
            .expect("profile stays open")
            == Some(crate::status::Files)
    });
    assert!(!app.task(row.task).expect("held").is_released());
    let other = add(&app, 2);
    eventually(|| {
        app.task(other.task)
            .expect("other")
            .checkpoint_serial()
            .is_some()
    });
    fs::rename(saved, lease).expect("return original lease");
    eventually(|| app.task(row.task).expect("retired").is_released());
    assert_eq!(
        app.task_view(row.task).map(crate::status::obstacle),
        Ok(None)
    );
    assert_eq!(
        host.shutdown(Duration::from_secs(45)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn a_stopped_writer_can_release_after_its_lease_returns_without_an_exit_survey() {
    use ito_ports::control::ControlStore;

    let (_sessions, _temp, host, app) = profile();
    let row = add(&app, 2);
    eventually(|| {
        app.task(row.task)
            .expect("live")
            .checkpoint_serial()
            .is_some()
    });
    let store = &*app.shared.store;
    let history = store.history();
    let task = app.task(row.task).expect("live");
    let binding = task.writers().bindings().next().expect("writer");
    let group = store.manifest(history, row.task).expect("group");
    // The guard permits stopping but blocks the exclusive drain until we
    // observe the original binding's stop acknowledgement.
    let pin = app
        .shared
        .root()
        .expect("root")
        .guard_payloads(&group)
        .expect("hold drain");
    app.remove(app.request().expect("key"), row.task, row.control_version)
        .expect("remove");
    eventually(|| {
        store
            .control_snapshot(history, binding)
            .expect("control")
            .retired
    });
    #[cfg(unix)]
    let (lease, saved) = {
        let lease = _temp
            .path()
            .join("output")
            .join(format!(".ito-lease-{}", group.name()));
        let saved = _temp.path().join("original");
        fs::rename(&lease, &saved).expect("move the lease aside after stop");
        (lease, saved)
    };
    eventually(|| {
        let reason = app
            .task_view(row.task)
            .map(crate::status::obstacle)
            .expect("profile stays open");
        assert_ne!(reason, Some(crate::status::ExitProof));
        reason == Some(crate::status::Files)
    });
    assert!(!app.task(row.task).expect("held").is_released());
    pin.close();
    #[cfg(unix)]
    fs::rename(saved, lease).expect("return original lease");
    eventually(|| {
        assert_ne!(
            app.task_view(row.task).map(crate::status::obstacle),
            Ok(Some(crate::status::ExitProof))
        );
        app.task(row.task).expect("retired").is_released()
    });
    assert_eq!(
        host.shutdown(Duration::from_secs(45)),
        Ok(ShutdownState::Clean)
    );
}
