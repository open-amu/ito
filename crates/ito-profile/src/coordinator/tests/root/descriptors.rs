//! Descriptor pressure belongs to one process. Keep every other test
//! outside the limit, including the parent's native workers.

use super::*;
use std::{env, process::Command, sync::mpsc};

fn isolated(case: &str, run: impl FnOnce()) {
    const CHILD: &str = "ITO_TEST_LIMITED_FILES";
    if env::var(CHILD).as_deref() == Ok(case) {
        run();
        println!("verified {case}");
        return;
    }
    // Keep a tighter limit inherited from the test runner.
    let limit = r#"current=$(ulimit -S -n) || exit 1
if [ "$current" = unlimited ] || [ "$current" -gt 256 ]; then
    ulimit -S -n 256 || exit 1
fi
exec "$@""#;
    let child = Command::new("/bin/sh")
        .args(["-c", limit, "ito-test"])
        .arg(env::current_exe().expect("test binary"))
        .arg("--exact")
        .arg(format!("coordinator::tests::root::descriptors::{case}"))
        .arg("--nocapture")
        .env(CHILD, case)
        .output()
        .expect("isolated descriptor limit");
    assert!(child.status.success(), "{child:?}");
    assert!(String::from_utf8_lossy(&child.stdout).contains(&format!("verified {case}")));
}

fn exhaust() -> Vec<fs::File> {
    let mut held = Vec::new();
    for _ in 0..256 {
        match fs::File::open("/dev/null") {
            Ok(file) => held.push(file),
            Err(error) => {
                assert_eq!(error.raw_os_error(), Some(24), "expected EMFILE");
                return held;
            }
        }
    }
    panic!("descriptor limit missing");
}

#[test]
fn a_pause_waiting_for_a_descriptor_reports_files_until_the_same_writer_pauses() {
    isolated(
        "a_pause_waiting_for_a_descriptor_reports_files_until_the_same_writer_pauses",
        || {
            let (_sessions, _temp, mut host, app) = profile();
            let row = add(&app, 2);
            let task = row.task;
            eventually(|| app.completion(task).expect("sample").is_some());
            let before = app.task(task).expect("running");
            let key = app.request().expect("request");
            let held = exhaust();
            let paused = app.pause(key, task, row.control_version).expect("pause");
            wait_for_file_blocker(&app, task);
            let blocker = app.blocker(task);
            let waiting = app.task(task).expect("waiting");
            let completion = app.completion(task);
            drop(held);
            assert_eq!(blocker, Ok(Some(TaskBlocker::Files)));
            assert!(!waiting.writers().all_paused());
            assert_eq!(completion, Ok(None));
            eventually(|| {
                app.task(task).expect("paused").writers().all_paused()
                    && app.blocker(task) == Ok(None)
            });
            let after = app.task(task).expect("same writer");
            assert_eq!(after.execution(), before.execution());
            assert_eq!(after.control_version(), paused.control_version);
            assert_eq!(app.pause(key, task, row.control_version), Ok(paused));
            assert_eq!(
                host.close(Duration::from_secs(10)),
                Ok(ShutdownState::Clean)
            );
        },
    );
}

#[test]
fn a_granted_start_without_descriptors_recovers_its_selection_and_releases() {
    isolated(
        "a_granted_start_without_descriptors_recovers_its_selection_and_releases",
        || {
            let (_sessions, _temp, mut host, app) = profile();
            let (send, receive) = mpsc::sync_channel(1);
            *app.shared.before_create.lock().expect("hook") = Some(Box::new(move || {
                send.send(exhaust()).expect("hold through native load");
            }));
            let row = add(&app, 1);
            let task = row.task;
            let held = receive
                .recv_timeout(Duration::from_secs(10))
                .expect("grant");
            wait_for_file_blocker(&app, task);
            let blocker = app.blocker(task);
            let before = app.task(task).expect("first binding");
            drop(held);
            assert_eq!(blocker, Ok(Some(TaskBlocker::Files)));
            assert_eq!(before.writers().bindings().count(), 1);
            assert_eq!(before.confirmed_selection(), None);
            assert_eq!(before.checkpoint_serial(), None);
            eventually(|| {
                app.completion(task)
                    .expect("sample")
                    .is_some_and(|c| c.wanted_complete())
            });
            let after = app.task(task).expect("recovered");
            assert_eq!(after.control_version(), row.control_version);
            assert_eq!(after.confirmed_selection(), before.latest_selection());
            assert!(!after.is_released());
            app.remove(app.request().expect("request"), task, row.control_version)
                .expect("remove");
            eventually(|| app.task(task).expect("released").is_released());
            assert_eq!(
                host.close(Duration::from_secs(10)),
                Ok(ShutdownState::Clean)
            );
        },
    );
}
