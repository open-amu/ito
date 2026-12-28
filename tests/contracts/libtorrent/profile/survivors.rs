//! A refused inherited picker has never verified the bytes on this writer.
//! Reselecting the surviving files must recover them without another restart.

use super::*;
use ito_domain::Completion;
use ito_profile::TaskBlocker;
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
    let mut profile = ManagedProfile::create(options.clone()).expect("create");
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
    eventually(|| {
        app.task(task)
            .expect("snapshot")
            .checkpoint_serial()
            .is_some()
    });
    let timeout = Duration::from_secs(10);
    assert_eq!(profile.close(timeout), Ok(ShutdownState::Clean));

    let dir = fs::read_dir(root.path())
        .expect("groups")
        .map(|entry| entry.expect("group").path())
        .find(|path| path.is_dir())
        .expect("one task");
    let token: [u8; 16] = rusqlite::Connection::open(&path)
        .expect("fixture")
        .query_row(
            "SELECT file_token FROM payloads WHERE file_id=?1 LIMIT 1",
            [file(3).get().to_be_bytes()],
            |row| row.get(0),
        )
        .expect("last file");
    for entry in fs::read_dir(&dir).expect("files") {
        let path = entry.expect("member").path();
        if path
            .file_name()
            .expect("name")
            .to_string_lossy()
            .starts_with("payload-")
        {
            fs::write(path, [b'a'; 16384]).expect("complete file");
        }
    }
    fs::remove_file(dir.join(format!("payload-{:032x}", u128::from_be_bytes(token))))
        .expect("delete third");
    let mut profile = ManagedProfile::open(options).expect("reopen");
    let app = client(&profile);
    eventually(|| app.blocker(task) == Ok(Some(TaskBlocker::Files)));
    let refused = app.task(task).expect("refused");
    assert_eq!(refused.selection(), None);
    assert_eq!(refused.checkpoint_serial(), None);
    let next = app
        .select(
            request(&app),
            task,
            choice.control_version,
            &[file(1), file(2)],
        )
        .expect("survivors");
    eventually(|| {
        app.task(task)
            .expect("snapshot")
            .checkpoint_serial()
            .is_some()
            && app.completion(task).expect("completion").is_some()
    });
    let sealed = app.task(task).expect("sealed");
    assert_eq!(sealed.execution(), refused.execution());
    assert_eq!(sealed.control_version(), next.control_version);
    assert_eq!(
        sealed
            .confirmed_selection()
            .expect("accepted")
            .selection_version
            .get(),
        2
    );
    assert_eq!(app.completion(task), Ok(Some(Completion::WantedOnly)));
    assert_eq!(profile.close(timeout), Ok(ShutdownState::Clean));
}
