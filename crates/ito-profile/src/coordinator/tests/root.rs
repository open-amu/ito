//! A missing output root can delay the next control or retirement.
//! Its return must let the original writer finish the same work.

use super::*;

#[test]
fn an_output_root_returning_after_a_failed_audit_allows_a_clean_close() {
    let (_sessions, temp, mut host, app) = profile();
    let row = add(&app, 2);
    let task_id = row.task;
    eventually(|| {
        app.completion(task_id)
            .expect("sample")
            .is_some_and(|sample| !sample.wanted_complete())
    });
    let original = app.task(task_id).expect("running");
    let root = temp.path().join("output");
    let moved = temp.path().join("elsewhere");
    fs::rename(&root, &moved).expect("move output root");
    let paused = app
        .pause(
            app.request().expect("request"),
            task_id,
            row.control_version,
        )
        .expect("audit paused files");
    eventually(|| {
        matches!(
            app.blocker(task_id),
            Ok(Some(TaskBlocker::Files | TaskBlocker::Backend))
        )
    });
    fs::rename(&moved, &root).expect("return output root");
    eventually(|| app.blocker(task_id) != Ok(Some(TaskBlocker::Files)));
    let resumed = app
        .resume(
            app.request().expect("request"),
            task_id,
            paused.control_version,
        )
        .expect("resume");
    eventually(|| {
        app.task(task_id)
            .expect("recovered")
            .checkpoint_serial()
            .is_some()
            && app.completion(task_id).expect("new sample").is_some()
    });
    let after = app.task(task_id).expect("live writer");
    assert_eq!(after.control_version(), resumed.control_version);
    assert!(!after.is_released());
    assert_eq!(
        host.close(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
    assert_eq!(after.execution(), original.execution());
}

#[test]
fn close_waits_for_the_original_output_root_and_retries_on_the_same_writer() {
    let (_sessions, temp, mut host, app) = profile();
    let row = add(&app, 2);
    eventually(|| app.completion(row.task).expect("sample").is_some());
    let root = temp.path().join("output");
    let moved = temp.path().join("elsewhere");
    fs::rename(&root, &moved).expect("move output root");
    assert_eq!(
        host.close(Duration::from_secs(1)),
        Ok(ShutdownState::TimedOut)
    );
    assert!(!root.exists());
    fs::rename(&moved, &root).expect("return output root");
    assert_eq!(
        host.close(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
}
