//! Moving or removing the visible group cannot hide an owner from the
//! independent lease. Closing preserves intent and never recreates the tree.

use super::*;

#[derive(Clone, Copy)]
enum Loss {
    Delete,
    Move,
    DeleteVisible,
    MoveVisible,
    Contents,
    Base,
    Edge,
    Checkpoint,
    MoveEdge,
}

fn running(loss: Loss, removing: bool) {
    let db = ManagedDir::new().expect("db");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let profile = ManagedProfile::create(options.clone()).expect("create");
    let (task, path) = selected(&profile, &root);
    let first = checkpoint(&db, task.task).0;
    let folder = path.parent().expect("visible group");
    let base = internal(&db, &root, first);
    let moved = root.path().join("trash");
    let edge = base.join("edge");
    let control = base.join("checkpoint");
    let missing: &[&PathBuf] = match loss {
        Loss::Delete | Loss::DeleteVisible => {
            fs::remove_dir_all(folder).expect("delete open group");
            if matches!(loss, Loss::Delete) {
                fs::remove_dir_all(&base).expect("delete internal group");
            }
            &[]
        }
        Loss::Move | Loss::MoveVisible => {
            fs::create_dir(&moved).expect("new parent");
            fs::rename(folder, moved.join("test")).expect("move open group");
            if matches!(loss, Loss::Move) {
                fs::rename(&base, moved.join("internal")).expect("move internal group");
            }
            &[]
        }
        Loss::Contents => &[&edge, &control, &path],
        Loss::Base => &[&edge, &control],
        Loss::Edge | Loss::MoveEdge => &[&edge],
        Loss::Checkpoint => &[&control],
    };
    for member in missing {
        if matches!(loss, Loss::MoveEdge) {
            fs::rename(member, &moved).expect("move open file");
        } else {
            fs::remove_file(member).expect("remove open file");
        }
    }
    if removing {
        remove(&profile, &task);
    } else if matches!(loss, Loss::DeleteVisible | Loss::MoveVisible) {
        close(&profile);
        reopen(&db, options, &task, first);
    } else {
        close(&profile);
        let next = ManagedProfile::open(options).expect("reopen");
        let retained = client(&next).task_view(task.task).expect("retained").record;
        let (successor, serial) = checkpoint(&db, task.task);
        assert_ne!(successor, first);
        assert_eq!(retained.control_version, task.control_version);
        assert_eq!(retained.desired, Desired::Run);
        assert!(!retained.released);
        assert!(matches!(
            retained.selection,
            Some(SelectionStatus::Pending(_))
        ));
        assert_eq!(serial, None);
        remove(&next, &retained);
    }
    assert_eq!(folder.is_dir(), !missing.is_empty());
    assert_eq!(base.is_dir(), !matches!(loss, Loss::Move | Loss::Delete));
    for member in [&edge, &control, &path] {
        let parent = member.parent().expect("member folder");
        assert_eq!(
            member.is_file(),
            parent.is_dir() && !missing.contains(&member)
        );
    }
    if matches!(loss, Loss::Move | Loss::MoveVisible) {
        assert!(moved.join("test/b").is_file());
    }
    if let Loss::Move = loss {
        assert!(moved.join("internal/edge").is_file());
        assert!(moved.join("internal/checkpoint").is_file());
    }
    if let Loss::MoveEdge = loss {
        assert!(moved.is_file());
    }
}

#[test]
fn losing_only_the_visible_folder_blocks_reuse_and_leaves_the_base_intact() {
    for loss in [Loss::DeleteVisible, Loss::MoveVisible] {
        running(loss, true);
        running(loss, false);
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

#[test]
fn deleting_all_members_allows_removal_with_the_folder_still_present() {
    running(Loss::Contents, true);
}

#[test]
fn deleting_all_members_allows_retirement_and_removal_after_reopen() {
    running(Loss::Contents, false);
}

#[test]
fn deleting_base_members_keeps_removal_available_without_deleting_the_payload() {
    running(Loss::Base, true);
}

#[test]
fn deleting_base_members_allows_retirement_and_removal_after_reopen() {
    running(Loss::Base, false);
}

#[test]
fn deleting_individual_members_keeps_the_others_during_retirement_and_removal() {
    running(Loss::Edge, false);
    running(Loss::Checkpoint, false);
    running(Loss::Edge, true);
    running(Loss::Checkpoint, true);
}

#[test]
fn moving_one_of_the_base_members_keeps_the_moved_file_and_allows_retirement() {
    running(Loss::MoveEdge, false);
    running(Loss::MoveEdge, true);
}
