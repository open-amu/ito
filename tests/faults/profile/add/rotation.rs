//! A provider and a database cannot commit together. Stop the real owner
//! after either side changes. Verify the active version with a new owner.

use super::*;
use std::collections::HashSet;

fn active(db: &Database) -> Option<KeyVersion> {
    let (store, lock) = crash::retry_busy(
        || ProcessLock::open(&db.path(), None, ito_runtime::SystemClock),
        |error| matches!(error, ito_sqlite::StoreError::Busy),
    )
    .expect("independent owner");
    let version = store.active_key().expect("current key");
    store.close().expect("close");
    lock.cancel_startup().expect("return ownership");
    version
}

fn ciphertext(db: &Database) -> Vec<u8> {
    db.reader()
        .query_row("SELECT ciphertext FROM network_sources", [], |row| {
            row.get(0)
        })
        .expect("original source")
}

#[test]
fn a_kill_after_inserting_replay_preserves_that_slot_on_the_first_sourced_retry() {
    const TEST: &str = "profile::faults::add::rotation::a_kill_after_inserting_replay_preserves_that_slot_on_the_first_sourced_retry";
    let key = HostTaskId::from_bytes([43; 16]);
    let original = torrent("https://tracker.invalid/announce");
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("root");
        let opts = Keys::options(Path::new(&database), Path::new(&root), Stage::AfterReplay);
        let profile = ManagedProfile::open(opts).expect("empty profile");
        let _ = client(&profile)
            .add(key, &original, choice(2))
            .expect("first source");
        unreachable!("replay insertion must block")
    }
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let profile = ManagedProfile::create(options(&db.path(), root.path(), false)).expect("create");
    assert_eq!(profile.shutdown(CLOSE), Ok(ShutdownState::Clean));
    assert!(Keys::versions(&db).is_empty());
    assert_eq!(
        owner::kill_frame(&db.path(), root.path(), TEST, 0),
        "replay"
    );
    assert_eq!(active(&db), None);
    assert_eq!(Keys::versions(&db), HashSet::from([0]));
    verify_rows(&db, Totals::default());
    let profile = ManagedProfile::open(Keys::options(&db.path(), root.path(), Stage::Publish))
        .expect("stable replay exists");
    let app = client(&profile);
    let receipt = app.add(key, &original, choice(2)).expect("retry");
    assert_eq!(app.add(key, &original, choice(2)), Ok(receipt));
    assert_eq!(profile.shutdown(CLOSE), Ok(ShutdownState::Clean));
    let version = active(&db).expect("published");
    assert_eq!(Keys::versions(&db), HashSet::from([0, version.get()]));
    verify_rows(&db, Totals::created(1));
}

#[test]
fn a_kill_during_rotation_never_activates_an_unconfirmed_key_or_rewrites_a_source() {
    const TEST: &str = "profile::faults::add::rotation::a_kill_during_rotation_never_activates_an_unconfirmed_key_or_rewrites_a_source";
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("root");
        let stage = match env::var(CASE).expect("cut").as_str() {
            "0" => Stage::BeforeEncryption,
            "1" => Stage::AfterEncryption,
            "2" => Stage::Publish,
            _ => unreachable!("unknown cut"),
        };
        let opts = Keys::options(Path::new(&database), Path::new(&root), stage);
        let profile = ManagedProfile::open(opts).expect("before rotation");
        let _undelivered = profile.rotate_key().expect("new version");
        stop("published")
    }

    let (db, root) = fresh();
    let initial = active(&db).expect("original version");
    let key = HostTaskId::from_bytes([44; 16]);
    let original = torrent("https://tracker.invalid/announce");
    let read = || options(&db.path(), root.path(), false);
    let host = ManagedProfile::open(read()).expect("initial");
    let row = client(&host).add(key, &original, choice(2)).expect("add");
    let backup = db.path().with_extension("backup");
    host.backup(&backup).expect("before rotation");
    assert_eq!(host.shutdown(CLOSE), Ok(ShutdownState::Clean));
    let bytes = ciphertext(&db);
    let mut previous = HashSet::from([0, initial.get()]);
    for (cut, marker) in ["reserved", "inserted", "published"]
        .into_iter()
        .enumerate()
    {
        assert_eq!(
            owner::kill_frame(&db.path(), root.path(), TEST, cut),
            marker
        );
        let now = Keys::versions(&db);
        let version = active(&db).expect("active version");
        assert!(previous.is_subset(&now));
        assert_eq!(now.len(), 2 + cut);
        if cut < 2 {
            assert_eq!(version, initial);
        } else {
            assert_eq!(
                now.difference(&previous).copied().collect::<Vec<_>>(),
                [version.get()]
            );
        }
        previous = now;
        for _ in 0..2 {
            let host = ManagedProfile::open(read()).expect("after kill");
            let app = client(&host);
            assert_eq!(app.add(key, &original, choice(2)), Ok(row));
            assert_eq!(
                app.add(key, &torrent("https://changed.invalid/announce"), choice(2)),
                Err(ProfileError::Storage(StoreFailure::RequestConflict))
            );
            assert_eq!(host.shutdown(CLOSE), Ok(ShutdownState::Clean));
            verify_rows(&db, Totals::created(1));
            assert!(ciphertext(&db) == bytes, "source was rewritten");
        }
    }

    let restored = ManagedProfile::restore(read(), &backup).expect("restore old key");
    assert_eq!(client(&restored).add(key, &original, choice(2)), Ok(row));
    assert_eq!(restored.shutdown(CLOSE), Ok(ShutdownState::Clean));
    assert_eq!(active(&db), Some(initial));
    assert_eq!(Keys::versions(&db), previous);
    assert!(ciphertext(&db) == bytes, "restored source was rewritten");
    let expected = Totals {
        events: 2,
        ..Totals::created(1)
    };
    verify_rows(&db, expected);
    let host = ManagedProfile::open(Keys::options(&db.path(), root.path(), Stage::Publish))
        .expect("restored profile");
    let new = host.rotate_key().expect("rotate restored profile");
    assert!(
        previous.insert(new.get()),
        "reused a slot from displaced history"
    );
    assert_eq!(client(&host).add(key, &original, choice(2)), Ok(row));
    assert_eq!(host.shutdown(CLOSE), Ok(ShutdownState::Clean));
    assert_eq!(active(&db), Some(new));
    assert_eq!(Keys::versions(&db), previous);
    assert!(ciphertext(&db) == bytes, "rotation rewrote restored source");
    verify_rows(&db, expected);
}
