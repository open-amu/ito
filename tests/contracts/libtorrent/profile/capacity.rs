//! A failed file audit can hold the files while other tasks use the native slots.

#[cfg(unix)]
#[path = "capacity/folders.rs"]
mod folders;

use super::*;
use ito_contracts::Database;
use ito_profile::Receipt;
use std::{
    env, fs,
    process::{Command, Stdio},
};

fn add(app: &ProfileClient) -> Receipt {
    let (info, sources) = Metainfo::extract(&pieces::metadata()).expect("torrent");
    let first = app.create(request(app), &info, &sources).expect("task");
    app.select(request(app), first.task, first.control_version, &[file(2)])
        .expect("selection")
}

fn selected_path(
    app: &ProfileClient,
    root: &ManagedDir,
    task: ito_profile::TaskId,
    index: usize,
) -> std::path::PathBuf {
    let name = if index == 0 {
        "test".to_owned()
    } else {
        format!("test({index})")
    };
    let directory = root.path().join(name);
    let path = directory.join("b");
    let files = app.files(task).expect("saved choice");
    assert_eq!(files.len(), 3);
    assert!(files[1].selected && !files[1].missing);
    assert_eq!(files[1].saved_path.as_ref(), Some(&path));
    assert_eq!(
        fs::read_dir(directory)
            .expect("one selected member")
            .count(),
        1
    );
    assert!(path.is_file());
    path
}

#[test]
fn eight_refused_choices_yield_one_writer_for_a_ninth_download() {
    const CHILD: &str = "ITO_PROFILE_REFUSED_CAPACITY";
    const TEST: &str =
        "profile::capacity::eight_refused_choices_yield_one_writer_for_a_ninth_download";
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
                .any(|line| line == "REFUSED_OK")
        );
        return;
    }
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path(), root.path());
    let profile = ManagedProfile::create(options.clone()).expect("create");
    let app = client(&profile);
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let accepted = add(&app);
        eventually(|| running(&app.task_view(accepted.task).expect("task")));
        tasks.push(accepted.task);
    }
    let paths: Vec<_> = tasks
        .iter()
        .enumerate()
        .map(|(index, &task)| selected_path(&app, &root, task, index))
        .collect();
    assert_eq!(
        profile.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
    let mut deleted = 0;
    for path in paths {
        fs::remove_file(path).expect("delete closed file");
        deleted += 1;
    }
    assert_eq!(deleted, 8);
    let profile = ManagedProfile::open(options).expect("reopen");
    let app = client(&profile);
    let refused = |task| {
        app.task_view(task).expect("status").status.activity
            == Activity::Blocked(TaskBlocker::Files)
    };
    for &task in &tasks {
        eventually(|| refused(task));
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
    let parked: Vec<_> = tasks
        .iter()
        .map(|&task| {
            assert!(refused(task));
            let held = app.task_view(task).expect("held").record;
            assert_eq!(held.desired, Desired::Run);
            assert!(held.selection.is_none() && !held.released);
            held
        })
        .filter(|task| task.creation == CreationStage::Ready)
        .collect();
    assert_eq!(parked.len(), 1);
    let held = &parked[0];
    let task = held.task;
    assert_eq!(db.totals().claims, 9);
    app.remove(request(&app), ninth.task, ninth.control_version)
        .expect("free slot");
    eventually(|| app.task_view(ninth.task).expect("removed").record.released);
    assert_eq!(&app.task_view(task).expect("unchanged").record, held);
    assert!(refused(task));
    app.select(request(&app), task, held.control_version, &[file(1)])
        .expect("change intent");
    eventually(|| running(&app.task_view(task).expect("active")));
    assert!(!refused(task));
    assert_eq!(db.totals().claims, 8);
    assert_eq!(
        profile.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
    println!("\nREFUSED_OK");
}
