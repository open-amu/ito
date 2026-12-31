//! The application has only its own key until it receives the add result.
//! Kill during source admission or while that result is still in the host.

#[path = "add/release.rs"]
mod release;

use super::*;
use ito_contracts::Totals;
use ito_profile::{
    AddOptions, FileChoice, HostTaskId, KeySlot, KeyStore, KeyVersion, ProfileId, SecretKey,
    SourceError, Torrent,
};
use std::{fs, io::Write, sync::Arc};

const TEST: &str = "profile::faults::add::a_kill_before_commit_or_application_delivery_accepts_one_original_choice";
const CLOSE: Duration = Duration::from_secs(10);

fn stop(cut: &str) -> ! {
    println!("\n{}{cut}", owner::READY);
    std::io::stdout().flush().expect("pipe");
    crash::hold_until_killed()
}

// A synthetic provider with the same replay material in both processes.
// The test never consults or mutates the system key store.
struct Keys(bool);
impl KeyStore for Keys {
    fn load(&self, _: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        Ok(SecretKey::new(match slot {
            KeySlot::Replay => [1; 32],
            KeySlot::Encryption(_) if self.0 => stop("sealing"),
            KeySlot::Encryption(_) => [2; 32],
        }))
    }

    fn insert(&self, _: ProfileId, _: KeySlot, _: &SecretKey) -> Result<(), SourceError> {
        panic!("use existing slots")
    }
}

fn options(database: &Path, root: &Path, interrupt: bool) -> ProfileOptions {
    ProfileOptions::new(database, root).keys(
        Arc::new(Keys(interrupt)),
        KeyVersion::new(1).expect("key version"),
    )
}

fn torrent(route: &str) -> Torrent {
    let mut input = format!("d8:announce{}:{route}", route.len()).into_bytes();
    input.extend_from_slice(&pieces::metadata()[1..]);
    Torrent::parse(&input).expect("with private source")
}

fn choice(index: u64) -> AddOptions {
    AddOptions::new(FileChoice::Only(vec![file(index)])).paused()
}

fn fresh() -> (Database, ManagedDir) {
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let profile =
        ManagedProfile::create(ProfileOptions::new(db.path(), root.path())).expect("database");
    assert_eq!(profile.shutdown(CLOSE), Ok(ShutdownState::Clean));
    (db, root)
}

fn verify_rows(db: &Database, expected: Totals) {
    assert_eq!(db.totals(), expected);
    let tasks = expected.tasks;
    let reader = db.reader();
    for (table, multiplier) in [
        ("host_tasks", 1),
        ("task_titles", 1),
        ("task_file_names", 3),
        ("task_metainfo", 1),
        ("network_source_sets", 1),
        ("network_sources", 1),
        ("file_claims", 2),
        ("payload_claims", 1),
        ("saved_files", 1),
        ("selections", 1),
        ("selection_members", 1),
        ("attempts", 0),
        ("control_actions", 0),
    ] {
        let count: u64 = reader
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .expect("count");
        assert_eq!(count, tasks * multiplier, "{table}");
    }
}

#[test]
fn a_kill_before_commit_or_application_delivery_accepts_one_original_choice() {
    let key = HostTaskId::from_bytes([31; 16]);
    let original = torrent("https://tracker.invalid/announce");
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("root");
        let cut = env::var(CASE).expect("cut");
        let host =
            ManagedProfile::open(options(Path::new(&database), Path::new(&root), cut == "0"))
                .expect("open");
        let app = client(&host);
        let _undelivered = app.add(key, &original, choice(2)).expect("committed");
        stop("accepted")
    }
    for (cut, marker) in ["sealing", "accepted"].into_iter().enumerate() {
        let (db, root) = fresh();
        // A single reservation is enough for one application key, even
        // across the abrupt loss of a process blocked on source protection.
        let (store, lock) =
            ProcessLock::open(&db.path(), None, ito_runtime::SystemClock).expect("set limit");
        let scope = store
            .authorize(PrincipalId::new(1).expect("principal"))
            .expect("initial grant");
        store
            .set_reservation_limit(scope.principal, Some(1))
            .expect("one slot");
        store.close().expect("close");
        lock.cancel_startup().expect("no writers");
        assert_eq!(
            owner::kill_frame(&db.path(), root.path(), TEST, cut),
            marker
        );
        verify_rows(&db, Totals::created(cut as u64));
        let window = || -> (u64, bool) {
            db.reader()
                .query_row(
                    "SELECT window_id,pending_add FROM request_windows
                     WHERE (SELECT count(*) FROM request_windows)=1",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .expect("exactly one window")
        };
        let (first, pending) = window();
        assert_eq!(pending, cut == 0);
        let payload = root.path().join("test/b");
        if cut == 1 {
            fs::write(&payload, b"preserve").expect("original");
        } else {
            assert!(!payload.try_exists().expect("no allocation"));
        }
        let mut accepted = None;
        for _ in 0..2 {
            let host =
                ManagedProfile::open(options(&db.path(), root.path(), false)).expect("reopen");
            let before = window();
            let expired = client(&host);
            let app = client(&host);
            assert_eq!(
                expired.add(key, &original, choice(2)),
                Err(ProfileError::Storage(StoreFailure::Unauthorized))
            );
            assert_eq!(window(), before);
            let receipt = app.add(key, &original, choice(2)).expect("recover add");
            let (current, unfinished) = window();
            assert!(!unfinished);
            if cut == 0 {
                assert!(current > first, "abandoned window must not be reused");
            } else {
                assert_eq!(current, first);
            }
            let identity = (current, receipt);
            assert_eq!(*accepted.get_or_insert(identity), identity);
            assert_eq!(receipt.control_version.get(), 1);
            assert_eq!(app.add(key, &original, choice(2)), Ok(receipt));
            let conflict = Err(ProfileError::Storage(StoreFailure::RequestConflict));
            assert_eq!(app.add(key, &original, choice(1)), conflict);
            assert_eq!(
                app.add(
                    key,
                    &original,
                    AddOptions::new(FileChoice::Only(vec![file(2)]))
                ),
                conflict
            );
            assert_eq!(
                app.add(key, &torrent("https://other.invalid/announce"), choice(2)),
                conflict
            );
            let view = app.task_view(receipt.task).expect("committed");
            assert_eq!(view.title.as_deref(), Some("test"));
            assert_eq!(view.record.desired, Desired::Paused);
            assert_eq!(view.record.revision.get(), 1);
            assert_eq!(view.record.control_version, receipt.control_version);
            assert!(matches!(
                view.record.selection,
                Some(SelectionStatus::Pending(_))
            ));
            let files = app.files(receipt.task).expect("files");
            assert_eq!(
                files
                    .iter()
                    .filter(|item| item.selected)
                    .map(|item| item.file_id)
                    .collect::<Vec<_>>(),
                [file(2)]
            );
            assert_eq!(files[1].saved_path.as_ref(), Some(&payload));
            assert_eq!(fs::read_dir(root.path()).expect("one folder").count(), 3);
            assert_eq!(
                fs::read_dir(root.path().join("test"))
                    .expect("one file")
                    .count(),
                1
            );
            if cut == 1 {
                assert_eq!(fs::read(&payload).expect("untouched"), b"preserve");
            }
            assert_eq!(host.shutdown(CLOSE), Ok(ShutdownState::Clean));
            verify_rows(&db, Totals::created(1));
        }
    }
}
