//! Like the single-root audit tests, move a live directory only on Unix.
//! Keep both original writers until their own file audits can finish.

use super::*;
use crate::playback::tests::driver;
use crate::status::{Files, obstacle};
use ito_domain::Completion;

#[test]
fn losing_the_default_root_does_not_interrupt_the_other_writer() {
    interrupt("output", "second", false);
}

#[test]
fn a_replaced_extra_root_blocks_its_writer_and_cannot_authorize_clean_shutdown() {
    interrupt("second", "output", true);
}

fn running(app: &ProfileClient, row: AddReceipt) -> crate::Task {
    fixture::eventually(|| {
        let task = app.task(row.task).expect("running");
        task.checkpoint_serial().is_some()
            && task.completion() == Some(Completion::Incomplete)
            && !task.rechecking()
            && task
                .writers()
                .bindings()
                .any(|id| task.writers().binding_paused(id) == Some(false))
    });
    app.task(row.task).expect("sealed")
}

fn interrupt(offline: &str, online: &str, replace: bool) {
    let (_sessions, temp, host, app) = create();
    let base = temp.path();
    let [missing, healthy] = [
        (offline, torrent()),
        (
            online,
            Torrent::parse(fixture::SINGLE).expect("one v2 piece"),
        ),
    ]
    .map(|(name, metadata)| {
        app.add(
            fixture::host_id(),
            &metadata,
            AddOptions::default().output(base.join(name)),
        )
        .expect("start writer")
    });
    let original = running(&app, missing);
    let sibling = running(&app, healthy);
    let before = [missing, healthy].map(|row| token(&app, row));
    let root = base.join(offline);
    let away = base.join("away");
    fs::rename(&root, &away).expect("temporarily inaccessible");
    if replace {
        create_private_directory(&root).expect("empty replacement");
    }
    let pause = app
        .pause(missing.task, Some(missing.control_version))
        .expect("persist pause");
    fixture::eventually(|| app.task_view(missing.task).map(obstacle) == Ok(Some(Files)));
    let paused = app
        .pause(healthy.task, Some(healthy.control_version))
        .expect("pause sibling");
    fixture::eventually(|| {
        app.task(healthy.task)
            .expect("paused")
            .writers()
            .all_paused()
    });
    let resumed = app
        .resume(healthy.task, Some(paused))
        .expect("resume sibling");
    let active = running(&app, healthy);
    assert_eq!(active.control_version(), resumed);
    assert_eq!(active.execution(), sibling.execution());
    assert_eq!(active.confirmed_selection(), sibling.confirmed_selection());
    let piece = vec![b'A'; 16_384];
    driver(&app, healthy.task)
        .submit_piece(&active, 0, piece.clone())
        .expect("independent write");
    fixture::eventually(|| {
        app.task_view(healthy.task).map(|v| v.record.completion())
            == Ok(Some(Completion::AllVerified))
    });
    let checked = |app: &ProfileClient| {
        fixture::saved_path(
            app,
            healthy.task,
            FileId::new(1).expect("v2"),
            base.join(online).join("x"),
        )
    };
    assert_eq!(
        fs::read(checked(&app)).expect("written while offline"),
        piece
    );
    let waiting = app.task(missing.task).expect("unsent pause");
    assert_eq!(waiting.control_version(), pause);
    assert_eq!(waiting.execution(), original.execution());
    assert!(!waiting.writers().all_paused());
    assert_eq!(app.task_view(missing.task).map(obstacle), Ok(Some(Files)));
    assert_eq!([missing, healthy].map(|row| token(&app, row)), before);
    let first_close = host.shutdown(Duration::from_millis(250));
    if replace {
        fs::remove_dir(&root).expect("no adoption of replacement");
    } else {
        assert!(!root.exists());
    }
    fs::rename(&away, &root).expect("return original root");
    assert_eq!(first_close, Ok(ShutdownState::TimedOut));
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    let reopened = ManagedProfile::open(fixture::offline_v2(options(base, "second", "output")))
        .expect("reopen");
    assert!(reopened.shared.store.previously_clean());
    let app = client(&reopened);
    let held = app.task(missing.task).expect("pause survived");
    assert_eq!(held.control_version(), pause);
    assert_eq!(held.desired(), ito_domain::Desired::Paused);
    assert_eq!([missing, healthy].map(|row| token(&app, row)), before);
    let other = app.task(healthy.task).expect("sibling");
    assert_eq!(other.control_version(), resumed);
    assert_eq!(other.completion(), Some(Completion::AllVerified));
    saved(&app, missing, &root);
    assert_eq!(fs::read(checked(&app)).expect("preserved"), piece);
    assert_eq!(reopened.shutdown(WAIT), Ok(ShutdownState::Clean));
}
