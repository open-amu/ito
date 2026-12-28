//! Moving or removing the visible group cannot hide an owner from the
//! independent lease. Closing preserves intent and never recreates the tree.

use super::*;

#[derive(Clone, Copy)]
enum Loss {
    Delete,
    Move,
}

fn running(loss: Loss, removing: bool) {
    let db = ManagedDir::new().expect("db");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let mut profile = ManagedProfile::create(options.clone()).expect("create");
    let (task, path) = selected(&profile, &root);
    let folder = path.parent().expect("visible group");
    let moved = root.path().join("trash");
    match loss {
        Loss::Delete => fs::remove_dir_all(folder).expect("delete open group"),
        Loss::Move => fs::rename(folder, &moved).expect("move open group"),
    }
    if removing {
        remove(&mut profile, &task);
    } else {
        close(&mut profile);
        let mut next = ManagedProfile::open(options).expect("reopen");
        let retained = client(&next).task(task.execution().task).expect("retained");
        assert_ne!(retained.execution(), task.execution());
        assert_eq!(retained.control_version(), task.control_version());
        assert_eq!(retained.desired(), Desired::Run);
        assert!(!retained.is_released());
        assert!(retained.needs_full_recheck());
        assert_eq!(retained.checkpoint_serial(), None);
        remove(&mut next, &retained);
    }
    assert!(!folder.exists());
    if let Loss::Move = loss {
        assert!(
            moved
                .join(path.file_name().expect("payload name"))
                .is_file()
        );
    }
}

#[test]
fn deleting_the_running_folder_keeps_removal_available() {
    running(Loss::Delete, true);
}

#[test]
fn moving_the_running_folder_keeps_removal_available() {
    running(Loss::Move, true);
}

#[test]
fn deleting_the_running_folder_allows_retirement_and_removal_after_reopen() {
    running(Loss::Delete, false);
}

#[test]
fn moving_the_running_folder_allows_retirement_and_removal_after_reopen() {
    running(Loss::Move, false);
}
