//! A retained add survives release without reviving a writer. A restore
//! names the same original add, even before the host completes its survey.

use super::*;

const TEST: &str =
    "profile::faults::add::release::kills_after_release_and_restore_keep_the_same_original_add";

#[test]
fn kills_after_release_and_restore_keep_the_same_original_add() {
    let key = HostTaskId::from_bytes([42; 16]);
    let original = torrent("https://tracker.invalid/announce");
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("root");
        let database = Path::new(&database);
        let backup = database.with_extension("backup");
        let options = options(database, Path::new(&root), false);
        if env::var(CASE).expect("cut") == "0" {
            let host = ManagedProfile::open(options).expect("fresh profile");
            let app = client(&host);
            let row = app.add(key, &original, choice(2)).expect("original");
            let file_path = Path::new(&root).join("test/b");
            fs::write(file_path, b"keep").expect("save original");
            host.backup(&backup).expect("before changes");
            let changed = app
                .select(row.task, Some(row.control_version), &[file(1)])
                .expect("change");
            let removed = app.remove(row.task, Some(changed)).expect("remove");
            assert_eq!(removed.get(), 3);
            eventually(|| app.task_view(row.task).expect("released").record.released);
            stop("released")
        }
        let host = ManagedProfile::restore(options, &backup).expect("restore");
        let app = client(&host);
        let row = app.add(key, &original, choice(2)).expect("frozen replay");
        assert_eq!(row.control_version, ControlVersion::INITIAL);
        stop("restored")
    }
    let (db, root) = fresh();
    let mut accepted = None;
    for (cut, marker) in ["released", "restored"].into_iter().enumerate() {
        assert_eq!(
            owner::kill_frame(&db.path(), root.path(), TEST, cut),
            marker
        );
        let expected = db.totals();
        if cut == 0 {
            assert_eq!((expected.tasks, expected.claims), (1, 0));
            assert_eq!((expected.operations, expected.receipts), (3, 3));
        } else {
            verify_rows(
                &db,
                Totals {
                    events: 2,
                    ..Totals::created(1)
                },
            );
            let frozen: bool = db.reader().query_row(
                "SELECT frozen FROM events WHERE kind='restore_hold' AND seq=2 AND revision=2 AND control_version=1",
                [], |row| row.get(0)).expect("one new restore event");
            assert!(frozen);
        }
        for _ in 0..2 {
            let host = ManagedProfile::open(options(&db.path(), root.path(), false)).expect("open");
            let app = client(&host);
            let row = app.add(key, &original, choice(2)).expect("replay");
            assert_eq!(*accepted.get_or_insert(row), row);
            assert_eq!(row.control_version, ControlVersion::INITIAL);
            assert_eq!(row.revision.get(), 1);
            assert_eq!(row.sequence.get(), 1);
            let conflict = Err(ProfileError::Storage(StoreFailure::RequestConflict));
            assert_eq!(app.add(key, &original, choice(1)), conflict);
            assert_eq!(
                app.add(key, &torrent("https://changed.invalid/announce"), choice(2)),
                conflict
            );
            let view = app.task_view(row.task).expect("same task");
            assert_eq!(view.title.as_deref(), Some("test"));
            let files = app.files(row.task).expect("files");
            if cut == 0 {
                assert!(view.record.released);
                assert_eq!(view.record.control_version.get(), 3);
                assert!(files.is_empty());
            } else {
                assert!(!view.record.released);
                assert_eq!(view.record.control_version, row.control_version);
                assert_eq!(view.record.desired, Desired::Paused);
                assert_eq!(
                    files
                        .iter()
                        .filter(|item| item.selected)
                        .map(|item| item.file_id)
                        .collect::<Vec<_>>(),
                    [file(2)]
                );
                eventually(|| {
                    app.task_view(row.task).expect("frozen").status.activity
                        == Activity::Blocked(TaskBlocker::Restore)
                });
            }
            assert_eq!(host.shutdown(CLOSE), Ok(ShutdownState::Clean));
            assert_eq!(db.totals(), expected);
            assert_eq!(
                fs::read(root.path().join("test/b")).expect("original"),
                b"keep"
            );
            assert_eq!(
                fs::read_dir(root.path().join("test"))
                    .expect("no new allocation")
                    .count(),
                2
            );
        }
    }
}
