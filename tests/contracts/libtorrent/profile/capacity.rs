//! A failed file audit can hold the files while other tasks use the native slots.

#[cfg(unix)]
#[path = "capacity/folders.rs"]
mod folders;

use super::*;
use ito_contracts::Database;
use ito_profile::{Receipt, TaskBlocker};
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
    let mut profile = ManagedProfile::create(options.clone()).expect("create");
    let app = client(&profile);
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let accepted = add(&app);
        eventually(|| {
            app.task(accepted.task)
                .expect("task")
                .checkpoint_serial()
                .is_some()
        });
        tasks.push(accepted.task);
    }
    assert_eq!(
        profile.close(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
    let mut deleted = 0;
    for group in fs::read_dir(root.path()).expect("groups") {
        let path = group.expect("group").path();
        if path.is_dir() {
            for member in fs::read_dir(path).expect("members") {
                let member = member.expect("entry");
                if member.file_name().to_string_lossy().starts_with("payload-") {
                    fs::remove_file(member.path()).expect("delete closed file");
                    deleted += 1;
                }
            }
        }
    }
    assert_eq!(deleted, 8);
    let mut profile = ManagedProfile::open(options).expect("reopen");
    let app = client(&profile);
    let refused = |task| app.blocker(task) == Ok(Some(TaskBlocker::Files));
    for &task in &tasks {
        eventually(|| refused(task));
    }
    let ninth = add(&app);
    let deadline = Instant::now() + Duration::from_secs(15);
    while app
        .task(ninth.task)
        .expect("ninth")
        .checkpoint_serial()
        .is_none()
    {
        assert!(
            Instant::now() < deadline,
            "ninth task stuck at {:?}",
            app.blocker(ninth.task)
        );
        std::thread::yield_now();
    }
    let parked: Vec<_> = tasks
        .iter()
        .map(|&task| {
            assert!(refused(task));
            let held = app.task(task).expect("held");
            assert_eq!(held.desired(), Desired::Run);
            assert!(held.selection().is_none() && !held.is_released());
            held
        })
        .filter(|task| task.creation() == Creation::Ready)
        .collect();
    assert_eq!(parked.len(), 1);
    let held = &parked[0];
    let task = held.execution().task;
    assert_eq!(db.totals().claims, 9);
    app.remove(request(&app), ninth.task, ninth.control_version)
        .expect("free slot");
    eventually(|| app.task(ninth.task).expect("removed").is_released());
    assert_eq!(app.task(task).as_ref(), Ok(held));
    assert!(refused(task));
    app.select(request(&app), task, held.control_version(), &[file(1)])
        .expect("change intent");
    eventually(|| {
        app.task(task)
            .expect("active")
            .checkpoint_serial()
            .is_some()
    });
    assert!(!refused(task));
    assert_eq!(db.totals().claims, 8);
    assert_eq!(
        profile.close(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
    println!("\nREFUSED_OK");
}
