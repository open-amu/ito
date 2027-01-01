//! Both edits are accepted while paused. The child cannot have started
//! the transport or rechecked content before the parent kills it.

use super::*;
use crate::{
    ManagedProfile, PrincipalId, ProfileOptions, ShutdownState, TaskId, fixture::interruption,
};
use std::{env, path::Path, process::Command, time::Duration};

const TEST: &str =
    "client::edit::tests::interruption::a_kill_before_dispatch_retains_the_limits_and_file_order";
const ROOT: &str = "ITO_EDIT_KILL_ROOT";
const ID: &str = "ITO_EDIT_KILL_TASK";
const TIMEOUT: Duration = Duration::from_secs(10);

fn client(host: &ManagedProfile) -> ProfileClient {
    host.client(PrincipalId::new(1).expect("owner"))
        .expect("client")
}

fn edits() -> [TaskEdit; 2] {
    [
        TaskEdit::Limits(TaskLimits::new(Some(2), Some(32768), Some(4096)).expect("limits")),
        TaskEdit::Prefer(vec![FileId::new(2).expect("last")]),
    ]
}

fn child(path: &Path) -> ! {
    let host = ManagedProfile::open(ProfileOptions::new(
        path.join("db").join("tasks.db"),
        path.join("output"),
    ))
    .expect("open");
    let app = client(&host);
    let task = TaskId::new(env::var(ID).expect("task").parse().expect("number")).expect("id");
    let mut version = ControlVersion::INITIAL;
    for edit in edits() {
        version = app
            .configure_task(task, edit, Some(version))
            .expect("accepted");
    }
    assert_eq!(version.get(), 3);
    assert!(
        app.task(task)
            .expect("still queued")
            .last_attempt()
            .is_none()
    );
    interruption::hold()
}

#[test]
fn a_kill_before_dispatch_retains_the_limits_and_file_order() {
    if let Some(path) = env::var_os(ROOT) {
        child(Path::new(&path));
    }
    let (_guard, temp, host, app) = fixture::profile();
    let torrent = Torrent::parse(fixture::TORRENT).expect("two files");
    let key = fixture::host_id();
    let options = AddOptions::default().paused();
    let receipt = app.add(key, &torrent, options.clone()).expect("reserve");
    let task = receipt.task;
    let original = app.task(task).expect("original");
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    interruption::kill(
        Command::new(env::current_exe().expect("binary"))
            .args(["--exact", TEST, "--nocapture"])
            .env(ROOT, temp.path())
            .env(ID, task.get().to_string()),
    );
    for _ in 0..2 {
        let reopened = interruption::reopen_after_kill(temp.path());
        let app = client(&reopened);
        assert_eq!(app.add(key, &torrent, options.clone()), Ok(receipt));
        let waiting = app.task(task).expect("paused");
        let version = waiting.control_version();
        assert_eq!(version.get(), 3);
        assert_eq!(waiting.execution(), original.execution());
        assert_eq!(waiting.selection(), original.selection());
        assert_eq!(waiting.desired(), original.desired());
        assert_eq!(waiting.last_attempt(), None);
        let next = fixture::next_window(&app);
        for edit in edits() {
            assert_eq!(app.configure_task(task, edit, None), Ok(version));
        }
        assert_eq!(fixture::window(&app), next);
        assert_eq!(app.task(task), Ok(waiting));
        assert_eq!(reopened.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
        for edit in edits() {
            assert_eq!(
                app.configure_task(task, edit, None),
                Err(ProfileError::Closed)
            );
        }
    }
}
