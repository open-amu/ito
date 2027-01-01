//! A failed open before the first grant can outlive its intent. Stop
//! admission while the owner is still carrying that particular failure.

use crate::{
    AddOptions, DeletionKey, DeletionPhase, ManagedProfile, ProfileOptions, ShutdownState, Torrent,
    fixture::{SINGLE, eventually, host_id, profile},
};
use ito_domain::{Creation, Desired};
use ito_ports::files::FileStore;
use std::{fs, sync::mpsc, time::Duration};

#[test]
fn removal_during_a_refused_dispatch_still_closes_without_a_writer() {
    for (delete, replace) in [(false, false), (true, false), (false, true), (true, true)] {
        let (_guard, temp, host, app) = profile();
        let limit = Duration::from_secs(45);
        let row = app
            .add(
                host_id(),
                &Torrent::parse(SINGLE).expect("single file"),
                AddOptions::default().paused(),
            )
            .expect("paused");
        let task = row.task;
        let files = app.files(task).expect("file");
        let saved = files[0].saved_path.as_ref().expect("allocated");
        let store = &*app.shared.store;
        let group = store.manifest(store.history(), task).expect("claim");
        let output = temp.path().join("output");
        let base = output
            .join(".ito")
            .join(format!("{:032x}", group.container.get()));
        let edge = base.join("edge");
        fs::remove_file(&edge).expect("missing before first dispatch");
        if replace {
            fs::write(&edge, b"foreign").expect("unrecognized replacement");
        }

        let (refused, reached) = mpsc::sync_channel(0);
        let (resume, blocked) = mpsc::sync_channel(0);
        *app.shared.refused_dispatch.lock().expect("dispatch") = Some(Box::new(move || {
            refused.send(()).expect("open failed");
            blocked.recv_timeout(limit).expect("closing");
        }));
        let version = app.resume(task, Some(row.control_version)).expect("start");
        reached.recv_timeout(limit).expect("failed open");
        let before = app.task(task).expect("before removal");
        assert_eq!(before.creation(), Creation::Ready);
        assert_eq!(before.last_attempt(), None);
        assert_eq!(before.control_version(), version);
        let removed = if delete {
            let review = app.deletion_review(task).expect("review");
            host.delete(&review).expect("confirm")
        } else {
            app.remove(task, Some(version)).expect("remove")
        };
        let after = app.task(task).expect("after removal");
        assert_ne!(version, removed);
        assert_eq!(after.control_version(), removed);
        assert_eq!(after.execution(), before.execution());
        assert_eq!(after.last_attempt(), None);
        assert_eq!(after.creation(), Creation::Superseded);
        assert!(after.writers().is_empty());
        assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::TimedOut));
        resume.send(()).expect("release owner");
        assert_eq!(host.shutdown(limit), Ok(ShutdownState::Clean));

        let reopened =
            ManagedProfile::open(ProfileOptions::new(temp.path().join("db/tasks.db"), output))
                .expect("clean handoff");
        let client = reopened.client(app.scope.principal).expect("new client");
        eventually(|| {
            let status = client.deletion_status(task).expect("cleanup");
            status.len() == if delete { 3 } else { 2 }
                && status.contains(&(DeletionKey::Internal(0), DeletionPhase::Skipped))
                && status.contains(&(DeletionKey::Internal(1), DeletionPhase::Removed))
                && (!delete
                    || status.contains(&(
                        DeletionKey::Payload(files[0].file_id),
                        DeletionPhase::Removed,
                    )))
        });
        let final_task = client.task(task).expect("released");
        assert!(final_task.is_released());
        assert_eq!(final_task.desired(), Desired::Removed);
        assert_eq!(final_task.control_version(), removed);
        assert_eq!(final_task.last_attempt(), None);
        assert_eq!(saved.exists(), !delete);
        if replace {
            assert_eq!(fs::read(&edge).expect("untouched"), b"foreign");
        } else {
            assert!(!edge.exists());
        }
        assert!(!base.join("checkpoint").exists());
        assert_eq!(reopened.shutdown(limit), Ok(ShutdownState::Clean));
    }
}
