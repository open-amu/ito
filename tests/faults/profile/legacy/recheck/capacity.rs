//! A completed negative scan can wait for repairs without retaining a
//! native slot. Isolate all eight process-wide slots from other tests.

use super::*;
use std::process::{Command, Stdio};

const CHILD: &str = "ITO_PROFILE_LEGACY_CAPACITY";
const TEST: &str = "profile::faults::legacy::recheck::capacity::eight_unconfirmed_tasks_let_another_download_start_without_repeated_scans";

fn add(app: &ProfileClient) -> Receipt {
    let (info, sources) = Metainfo::extract(ONE_BYTE).expect("one byte");
    let accepted = app.create(request(app), &info, &sources).expect("create");
    app.select(
        request(app),
        accepted.task,
        accepted.control_version,
        &[file(1)],
    )
    .expect("select")
}

#[test]
fn eight_unconfirmed_tasks_let_another_download_start_without_repeated_scans() {
    if env::var_os(CHILD).is_none() {
        let child = Command::new(env::current_exe().expect("test binary"))
            .args(["--exact", TEST, "--nocapture"])
            .env(CHILD, "1")
            .stderr(Stdio::inherit())
            .output()
            .expect("isolated slots");
        assert!(child.status.success());
        let receipt = String::from_utf8(child.stdout).expect("test output");
        assert!(receipt.lines().any(|line| line == "CAPACITY_OK"));
        return;
    }
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path(), root.path());
    let mut profile = ManagedProfile::create(options.clone()).expect("new profile");
    let app = client(&profile);
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let accepted = add(&app);
        eventually(|| running(&app.task_view(accepted.task).expect("first writer")));
        tasks.push(accepted.task);
    }
    close_twice(&mut profile);
    for &task in &tasks {
        legacy_payload(&db, root.path(), task);
    }
    let mut profile = ManagedProfile::open(options).expect("reopen");
    let app = client(&profile);
    let (info, _) = Metainfo::extract(ONE_BYTE).expect("one byte");
    let blocked = |task| {
        app.task_view(task).expect("status").status.activity
            == Activity::Blocked(TaskBlocker::MetainfoUnconfirmed)
    };
    for &task in &tasks {
        eventually(|| {
            app.task_view(task).expect("status").status.activity
                == Activity::Blocked(TaskBlocker::MissingMetainfo)
        });
        app.supply_metainfo(task, &info).expect("attach");
        eventually(|| blocked(task));
        let scanned = app.task_view(task).expect("unconfirmed").record;
        assert!(scanned.paused && matches!(scanned.selection, Some(SelectionStatus::Confirmed(_))));
        unsealed(&db, task);
    }
    let ninth = add(&app);
    eventually(|| running(&app.task_view(ninth.task).expect("ninth writer")));
    let first = tasks[0];
    let parked = app.task_view(first).expect("parked").record;
    assert_eq!(parked.creation, CreationStage::Ready);
    assert_eq!(parked.desired, Desired::Run);
    assert!(blocked(first));
    assert!(matches!(parked.selection, Some(SelectionStatus::Pending(_))) && !parked.released);
    unsealed(&db, first);
    assert_eq!(db.totals().claims, 9);

    let second = tasks[1];
    let current = app.task_view(second).expect("second writer").record;
    let paused = app
        .pause(request(&app), second, current.control_version)
        .expect("pause");
    eventually(|| blocked(second));
    let tenth = add(&app);
    eventually(|| running(&app.task_view(tenth.task).expect("tenth writer")));
    let held = app.task_view(second).expect("parked pause").record;
    assert_eq!(held.creation, CreationStage::Ready);
    assert_eq!(held.desired, Desired::Paused);
    assert!(blocked(second));

    // A free slot and another full admission scan must not retry the same
    // failed verification. Removal of a parked task needs no session.
    app.remove(request(&app), ninth.task, ninth.control_version)
        .expect("free slot");
    eventually(|| app.task_view(ninth.task).expect("released").record.released);
    app.remove(request(&app), second, paused.control_version)
        .expect("remove parked");
    eventually(|| app.task_view(second).expect("released").record.released);
    assert_eq!(app.task_view(first).expect("same choice").record, parked);
    assert!(blocked(first));
    assert_eq!(db.totals().claims, 8);
    close_twice(&mut profile);
    println!("\nCAPACITY_OK");
}
