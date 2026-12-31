//! A running task with a missing folder can give up its writer, while
//! retaining the user's intent and its claim on the missing files.

use super::*;

#[test]
fn eight_unfinished_tasks_with_missing_folders_let_a_ninth_task_run() {
    const CHILD: &str = "ITO_PROFILE_MISSING_FOLDERS";
    const TEST: &str = "profile::capacity::folders::eight_unfinished_tasks_with_missing_folders_let_a_ninth_task_run";
    if env::var_os(CHILD).is_none() {
        let child = Command::new(env::current_exe().expect("test binary"))
            .args(["--exact", TEST, "--nocapture"])
            .env(CHILD, "1")
            .stderr(Stdio::inherit())
            .output()
            .expect("isolated process");
        assert!(child.status.success());
        assert!(
            String::from_utf8(child.stdout)
                .expect("result")
                .lines()
                .any(|line| line == "FOLDERS_OK")
        );
        return;
    }
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path(), root.path());
    let profile = ManagedProfile::create(options).expect("create");
    let app = client(&profile);
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let task_id = add(&app).task;
        eventually(|| {
            let view = app.task_view(task_id).expect("sample");
            running(&view) && view.record.completion() == Some(ito_profile::Completion::Incomplete)
        });
        let task = app.task_view(task_id).expect("active").record;
        assert!(matches!(
            task.selection,
            Some(SelectionStatus::Confirmed(_))
        ));
        assert_eq!(task.desired, Desired::Run);
        tasks.push(task);
    }
    let paths: Vec<_> = tasks
        .iter()
        .enumerate()
        .map(|(index, task)| selected_path(&app, &root, task.task, index))
        .collect();
    let mut lost = 0;
    let internals = root.path().join(".ito");
    for group in fs::read_dir(&internals).expect("groups") {
        let path = group.expect("group").path();
        if path.is_dir() {
            fs::remove_dir_all(path).expect("delete live task folder");
            lost += 1;
        }
    }
    assert_eq!(lost, 8);
    assert_eq!(
        fs::read_dir(internals).expect("surviving leases").count(),
        8
    );
    for path in paths {
        fs::remove_dir_all(path.parent().expect("visible folder")).expect("delete user folder");
    }
    // A periodic checkpoint may be the first call that audits the pins.
    let deadline = Instant::now() + Duration::from_secs(50);
    for task in &tasks {
        let task_id = task.task;
        while app.task_view(task_id).expect("status").status.activity
            != Activity::Blocked(TaskBlocker::Files)
        {
            assert!(
                Instant::now() < deadline,
                "audit {:?}",
                app.task_view(task_id).expect("audit").status
            );
            std::thread::park_timeout(Duration::from_millis(20));
        }
        assert_eq!(app.task_view(task_id).expect("still bound").record, *task);
    }
    let ninth = add(&app);
    let deadline = Instant::now() + Duration::from_secs(15);
    while !running(&app.task_view(ninth.task).expect("ninth")) {
        assert!(
            Instant::now() < deadline,
            "ninth task stuck at {:?}",
            app.task_view(ninth.task).expect("ninth").status
        );
        std::thread::yield_now();
    }
    let mut parked = Vec::new();
    for task in &tasks {
        let task_id = task.task;
        let view = app.task_view(task_id).expect("retained");
        assert_eq!(view.status.activity, Activity::Blocked(TaskBlocker::Files));
        let current = view.record;
        assert_eq!(current.control_version, task.control_version);
        assert_eq!(current.desired, Desired::Run);
        assert!(!current.released);
        if current.creation == CreationStage::Ready {
            assert!(current.revision.get() > task.revision.get());
            assert!(matches!(
                current.selection,
                Some(SelectionStatus::Pending(_))
            ));
            assert_eq!(current.latest_selection, task.latest_selection);
            assert_eq!(current.completion(), None);
            parked.push(current);
        } else {
            assert_eq!(current, *task);
        }
    }
    assert_eq!(parked.len(), 1);
    assert_eq!(db.totals().executions, 10);
    assert_eq!(db.totals().claims, 9);
    let held = &parked[0];
    let task_id = held.task;
    app.remove(request(&app), task_id, held.control_version)
        .expect("remove parked task");
    eventually(|| app.task_view(task_id).expect("removed").record.released);
    assert_eq!(db.totals().claims, 8);
    assert_eq!(
        profile.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
    println!("\nFOLDERS_OK");
}
