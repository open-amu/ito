//! Intervene at a known piece boundary. Neither user intent nor a failed
//! path check can turn a partial scan into a checkpoint.

use super::*;
use ito_domain::{Completion, Creation, Desired};
use ito_ports::checkpoint::{CheckpointDriver, CheckpointStore, RecheckScan, RecheckStop};
use ito_ports::control::Progress;
use ito_runtime::Controls;
use std::sync::mpsc::sync_channel;

enum Interrupt {
    #[cfg(unix)]
    Outage,
    #[cfg(unix)]
    PauseAway,
    Pause,
    ImmediateResume,
    Remove,
    Close,
}

#[cfg(unix)]
#[test]
fn a_root_outage_mid_recheck_after_reopen_preserves_both_verified_pieces() {
    interrupt(Interrupt::Outage);
}

#[test]
fn a_pause_mid_recheck_drains_the_partial_picker_and_resume_rechecks_both_pieces() {
    interrupt(Interrupt::Pause);
}

#[test]
fn immediate_resume_waits_for_retirement_without_holding_the_edit_or_reissuing_the_command() {
    interrupt(Interrupt::ImmediateResume);
}

#[cfg(unix)]
#[test]
fn pausing_a_scan_with_the_root_away_keeps_removal_available() {
    interrupt(Interrupt::PauseAway);
}

#[test]
fn removal_mid_recheck_releases_the_files_without_finishing_the_scan() {
    interrupt(Interrupt::Remove);
}

#[test]
fn close_mid_recheck_discards_the_partial_scan_and_preserves_intent() {
    interrupt(Interrupt::Close);
}

fn interrupt(action: Interrupt) {
    let (_sessions, temp, host, app) = profile();
    let timeout = Duration::from_secs(15);
    let torrent = crate::Torrent::parse(METAINFO).expect("two pieces");
    let choice = app
        .add(
            crate::fixture::host_id(),
            &torrent,
            crate::AddOptions::default(),
        )
        .expect("add both");
    let task = choice.task;
    let files = [1, 2].map(|index| FileId::new(index).expect("file"));
    eventually(|| {
        app.task_view(task)
            .map(|view| view.record.completion())
            .expect("ready")
            .is_some()
    });
    let original = app.task(task).expect("active");
    let first = original.writers().bindings().next().expect("bound");
    let group = app
        .shared
        .store
        .manifest(app.shared.store.history(), task)
        .expect("claim");
    for (index, byte) in [(0, b'A'), (1, b'B')] {
        let owner = driver(&app, task);
        owner
            .submit_piece(&original, index, vec![byte; PIECE])
            .expect("piece");
        eventually(|| {
            owner.have(first, index) == Ok(true) && owner.pump(first).expect("settled").idle
        });
    }
    let paused = app
        .pause(task, Some(choice.control_version))
        .expect("pause");
    eventually(|| app.task(task).expect("paused").writers().all_paused());
    assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));

    let root = temp.path().join("output");
    #[cfg(unix)]
    let away = temp.path().join("away");
    let host = ManagedProfile::open(ProfileOptions::new(
        temp.path().join("db/tasks.db"),
        root.clone(),
    ))
    .expect("reopen");
    let app = host
        .client(PrincipalId::new(1).expect("principal"))
        .expect("client");
    let shared = &app.shared;
    let store = &*shared.store;
    let history = store.history();
    // Take over selection and the first recheck turn before handing the
    // same picker back to the session. Resume only after the gate is set.
    let (ready, scheduled) = sync_channel(0);
    let (proceed, checked) = sync_channel(0);
    *shared.before_selection.lock().expect("hook") = Some(Box::new(move || {
        ready.send(()).expect("selection");
        checked.recv_timeout(timeout).expect("first piece");
    }));
    let request = crate::fixture::next_window(&app);
    let resumed = app.resume(task, Some(paused)).expect("resume");
    assert_eq!(
        crate::fixture::receipt(&app, request)
            .expect("resumed before handoff")
            .control_version,
        resumed
    );
    crate::fixture::request_writer(&app, task);
    scheduled.recv_timeout(timeout).expect("gate");
    let before = app.task(task).expect("reopened");
    let binding = before.writers().bindings().next().expect("binding");
    assert_ne!(binding, first);
    {
        let owner = driver(&app, task);
        let controls = Controls::new(store, history, &*owner, &shared.scheduler);
        assert_eq!(
            controls.drive_selection(binding, &*shared.output(task).expect("root").root),
            Ok(Progress::Uncertain)
        );
        eventually(|| controls.drive(binding) == Ok(Progress::Applied));
        let (selection, ..) = store
            .group(history, &app.task(task).expect("paused"))
            .expect("choice");
        let scan = RecheckScan {
            candidates: [true, true].into(),
            start: 0,
            priority: None,
            budget: Duration::ZERO,
        };
        eventually(|| {
            let page = owner
                .recheck(history, binding, &selection, &scan)
                .expect("first");
            assert_eq!(page.missing_bytes, 0);
            page.stop == RecheckStop::Turn && page.next == 1
        });
        assert_eq!(owner.have(binding, 0), Ok(true));
        assert_eq!(owner.have(binding, 1), Ok(false));
    }
    let pending = app.task(task).expect("checking");
    assert!(pending.rechecking());
    request_reader(&app, task, files[0]);

    let control_version = resumed;
    match action {
        Interrupt::ImmediateResume => {
            let paused = app.pause(task, Some(control_version)).expect("pause");
            let resume = crate::fixture::next_window(&app);
            *shared.before_retry.lock().expect("gate") = Some(Box::new(move || {
                proceed.send(()).expect("retire the partial scan");
            }));
            let receipt = app
                .resume(task, Some(paused))
                .expect("resume during retirement");
            assert_eq!(
                crate::fixture::receipt(&app, resume)
                    .expect("committed")
                    .control_version,
                receipt
            );
            assert_eq!(receipt.get(), paused.get() + 1);
            assert_eq!(app.resume(task, None), Ok(receipt));
            crate::fixture::request_writer(&app, task);
            eventually(|| running(&app, task));
            let verified = app.task(task).expect("successor");
            assert_ne!(verified.execution(), pending.execution());
            assert_eq!(verified.control_version(), receipt);
            assert_eq!(verified.completion(), Some(Completion::AllVerified));
            assert!(group == store.manifest(history, task).expect("claim"));
            assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
        }
        Interrupt::Pause => {
            let receipt = app.pause(task, Some(control_version)).expect("pause");
            proceed.send(()).expect("continue");
            eventually(|| app.task(task).expect("retired").creation() == Creation::Ready);
            let held = app.task(task).expect("paused");
            assert_eq!(held.desired(), Desired::Paused);
            assert_eq!(held.control_version(), receipt);
            assert!(held.needs_full_recheck() && held.inherited_selection());
            assert_eq!(held.writers().bindings().count(), 0);
            assert_eq!(held.checkpoint_serial(), None);
            assert!(group == store.manifest(history, task).expect("claim"));
            app.resume(task, Some(receipt)).expect("resume");
            // The previous reader demand belonged to the old intent.
            // A completed task only needs a new picker for a fresh reader.
            crate::fixture::request_writer(&app, task);
            eventually(|| running(&app, task));
            assert_eq!(
                app.task(task).expect("new picker").completion(),
                Some(Completion::AllVerified)
            );
            assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
        }
        #[cfg(unix)]
        Interrupt::PauseAway => {
            fs::rename(&root, &away).expect("move root");
            let paused = app.pause(task, Some(control_version)).expect("pause");
            proceed.send(()).expect("continue");
            eventually(|| {
                app.task_view(task).map(crate::status::obstacle) == Ok(Some(crate::status::Files))
            });
            assert_eq!(
                app.task(task).expect("held").execution(),
                pending.execution()
            );
            app.remove(task, Some(paused)).expect("remove");
            fs::rename(&away, &root).expect("return original");
            eventually(|| app.task(task).expect("release").is_released());
            assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
        }
        Interrupt::Remove => {
            let receipt = app.remove(task, Some(control_version)).expect("remove");
            proceed.send(()).expect("continue");
            eventually(|| app.task(task).expect("release").is_released());
            let removed = app.task(task).expect("removed");
            assert_eq!(removed.control_version(), receipt);
            assert_eq!(removed.desired(), Desired::Removed);
            assert_eq!(removed.checkpoint_serial(), None);
            assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
        }
        Interrupt::Close => {
            assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::TimedOut));
            proceed.send(()).expect("continue");
            assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
            let host =
                ManagedProfile::open(ProfileOptions::new(temp.path().join("db/tasks.db"), root))
                    .expect("reopen");
            let app = host
                .client(PrincipalId::new(1).expect("principal"))
                .expect("client");
            let queued = app.task(task).expect("queued");
            assert_eq!(queued.desired(), Desired::Run);
            assert_eq!(queued.control_version(), control_version);
            assert!(queued.needs_full_recheck() && queued.inherited_selection());
            assert_eq!(queued.checkpoint_serial(), None);
            assert_eq!(queued.completion(), Some(Completion::AllVerified));
            assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
        }
        #[cfg(unix)]
        Interrupt::Outage => {
            fs::rename(&root, &away).expect("move root");
            proceed.send(()).expect("continue");
            eventually(|| {
                app.task_view(task).map(crate::status::obstacle) == Ok(Some(crate::status::Files))
            });
            assert_eq!(app.task(task), Ok(pending.clone()));
            assert_eq!(
                app.task_view(task).map(|view| view.record.completion()),
                Ok(Some(Completion::AllVerified))
            );
            assert!(!root.exists());
            fs::rename(&away, &root).expect("return original");
            eventually(|| {
                running(&app, task)
                    && app.task_view(task).map(crate::status::obstacle)
                        != Ok(Some(crate::status::Files))
            });
            let confirmed = app.task(task).expect("verified");
            assert_eq!(confirmed.execution(), pending.execution());
            assert_eq!(confirmed.control_version(), resumed);
            assert_eq!(
                crate::fixture::receipt(&app, request)
                    .expect("committed")
                    .control_version,
                resumed
            );
            assert!(group == store.manifest(history, task).expect("same claim"));
            assert!(!confirmed.rechecking());
            assert!(confirmed.checkpoint_serial().is_some());
            assert_ne!(
                app.task_view(task)
                    .map(crate::status::obstacle)
                    .expect("unblocked"),
                Some(crate::status::Files)
            );
            assert_eq!(
                app.task_view(task).map(|view| view.record.completion()),
                Ok(Some(Completion::AllVerified))
            );
            assert_eq!(
                driver(&app, task)
                    .pump(binding)
                    .expect("sample")
                    .network_bytes,
                0
            );
            for (file, byte) in files.into_iter().zip(*b"AB") {
                let reader = app.open_reader(task, file, timeout).expect("verified file");
                let mut bytes = vec![0; PIECE];
                assert_eq!(
                    reader.read_at(0, &mut bytes, timeout),
                    Ok(ReadStatus::Ready)
                );
                assert_eq!(bytes, vec![byte; PIECE]);
                reader.cancel();
                eventually(|| app.shared.playback.idle(task));
            }
            assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
        }
    }
}
