//! A refused inherited picker has never verified the bytes on this writer.
//! Reselecting the surviving files must recover them without another restart.

use super::*;
use ito_contracts::managed::active_execution;
use ito_domain::Completion;
use std::fs;

fn independent_files() -> Vec<u8> {
    let mut bytes = b"d4:infod5:filesld6:lengthi16384e4:pathl1:aee\
        d6:lengthi16384e4:pathl1:beed6:lengthi16384e4:pathl1:ceee\
        4:name4:test12:piece lengthi16384e6:pieces60:"
        .to_vec();
    // Each file is one piece of 16,384 'a' bytes.
    for _ in 0..3 {
        bytes.extend([
            18, 255, 52, 123, 79, 39, 214, 158, 31, 50, 142, 111, 75, 85, 115, 227, 102, 110, 18,
            47,
        ]);
    }
    bytes.extend(b"ee");
    bytes
}

#[test]
fn a_live_choice_after_a_missing_file_rechecks_the_remaining_pieces_before_sealing() {
    let db = ManagedDir::new().expect("db");
    let root = ManagedDir::new().expect("root");
    let path = db.path().join("tasks.db");
    let options = ProfileOptions::new(&path, root.path());
    let profile = ManagedProfile::create(options.clone()).expect("create");
    let app = client(&profile);
    let (info, sources) = Metainfo::extract(&independent_files()).expect("torrent");
    let first = app.create(request(&app), &info, &sources).expect("task");
    let task = first.task;
    let choice = app
        .select(
            request(&app),
            task,
            first.control_version,
            &[file(1), file(2), file(3)],
        )
        .expect("all files");
    eventually(|| running(&app.task_view(task).expect("snapshot")));
    let files = app.files(task).expect("saved files");
    assert_eq!(files.len(), 3);
    let directory = root.path().join("test");
    for (entry, name) in files.iter().zip(["a", "b", "c"]) {
        assert!(entry.selected && !entry.missing);
        assert_eq!(entry.saved_path.as_ref(), Some(&directory.join(name)));
    }
    let timeout = Duration::from_secs(10);
    assert_eq!(profile.shutdown(timeout), Ok(ShutdownState::Clean));

    let last: String = rusqlite::Connection::open(&path)
        .expect("fixture")
        .query_row(
            "SELECT s.path FROM saved_files s JOIN payloads p USING(file_token)
             WHERE s.task_id=?1 AND s.file_id=3 AND p.file_id=?2 LIMIT 1",
            rusqlite::params![task.get(), file(3).get().to_be_bytes()],
            |row| row.get(0),
        )
        .expect("last file");
    assert_eq!(last, "test/c");
    assert_eq!(fs::read_dir(&directory).expect("files").count(), 3);
    for entry in files {
        let member = entry.saved_path.expect("selected file");
        assert!(member.is_file());
        fs::write(member, [b'a'; 16384]).expect("complete file");
    }
    fs::remove_file(root.path().join(last)).expect("delete third");
    let profile = ManagedProfile::open(options).expect("reopen");
    let app = client(&profile);
    eventually(|| {
        app.task_view(task).expect("status").status.activity
            == Activity::Blocked(TaskBlocker::Files)
    });
    let refused = app.task_view(task).expect("refused").record;
    assert_eq!(refused.selection, None);
    assert_eq!(refused.completion(), None);
    let execution = active_execution(&path, task);
    let next = app
        .select(
            request(&app),
            task,
            choice.control_version,
            &[file(1), file(2)],
        )
        .expect("survivors");
    eventually(|| {
        let view = app.task_view(task).expect("snapshot");
        view.record.completion() == Some(Completion::WantedOnly)
    });
    let sealed = app.task_view(task).expect("sealed").record;
    assert_eq!(active_execution(&path, task), execution);
    assert_eq!(sealed.control_version, next.control_version);
    assert!(
        matches!(sealed.selection, Some(SelectionStatus::Confirmed(key)) if key.selection_version.get() == 2)
    );
    assert_eq!(profile.shutdown(timeout), Ok(ShutdownState::Clean));
}
