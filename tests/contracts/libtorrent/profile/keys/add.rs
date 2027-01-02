//! Hold encryption after reservation. The writer remains available to
//! revoke the grant, close admission, or settle a duplicate from a clone.

use super::*;
use ito_contracts::{Database, Totals};
use ito_profile::{ProfileError, StoreFailure};
use std::{
    sync::{
        Barrier,
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread,
};

const WAIT: Duration = Duration::from_secs(10);

struct Prompt {
    keys: Keys,
    during_insert: bool,
    gate: Mutex<Option<(SyncSender<()>, Receiver<()>)>>,
}

impl Prompt {
    fn pause(&self, slot: KeySlot, inserting: bool) {
        if self.during_insert == inserting && matches!(slot, KeySlot::Encryption(_)) {
            let pair = self.gate.lock().expect("gate").take();
            if let Some((notify, reply)) = pair {
                notify.send(()).expect("waiting for key");
                reply.recv_timeout(WAIT).expect("release key");
            }
        }
    }
}

impl KeyStore for Prompt {
    fn load(&self, profile: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        self.pause(slot, false);
        self.keys.load(profile, slot)
    }

    fn insert(
        &self,
        profile: ProfileId,
        slot: KeySlot,
        key: &SecretKey,
    ) -> Result<(), SourceError> {
        self.keys.insert(profile, slot, key)?;
        self.pause(slot, true);
        Ok(())
    }
}

#[test]
fn revoking_a_grant_during_key_lookup_rejects_the_late_add_without_allocating_files() {
    for inserting in [false, true] {
        interrupted(false, inserting);
    }
}

#[test]
fn shutdown_waits_for_an_admitted_add_and_never_hides_its_receipt() {
    for inserting in [false, true] {
        interrupted(true, inserting);
    }
}

fn interrupted(closing: bool, during_insert: bool) {
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let (notify, waiting) = sync_channel(1);
    let (release, reply) = sync_channel(1);
    let keys = Arc::new(Prompt {
        keys: Keys::default(),
        during_insert,
        gate: Mutex::new(Some((notify, reply))),
    });
    let options = ProfileOptions::new(db.path(), root.path()).keys(keys);
    let profile =
        ManagedProfile::create(options.clone().wait_budget(Duration::ZERO)).expect("create");
    let app = client(&profile);
    let key = host_id();
    let original = with_tracker(&pieces::metadata(), "https://tracker.invalid/announce");
    let receipt = thread::scope(|scope| {
        let worker = scope.spawn(|| app.add(key, &original, only(2).paused()));
        waiting.recv_timeout(WAIT).expect("before admission");
        assert_eq!(db.totals(), Totals::default());
        assert_eq!(
            profile.rotate_key(),
            Err(ProfileError::Storage(StoreFailure::Busy))
        );
        if closing {
            assert_eq!(
                profile.shutdown(Duration::ZERO),
                Ok(ShutdownState::TimedOut)
            );
            assert_eq!(
                app.add(key, &original, only(2).paused()),
                Err(ProfileError::Closed)
            );
        } else {
            profile.revoke(app.scope().principal).expect("revoke");
        }
        assert_eq!(db.totals(), Totals::default());
        assert!(!root.path().join("test").exists());
        release.send(()).expect("late key");
        worker.join().expect("admission")
    });
    if closing {
        assert_eq!(
            receipt.as_ref().expect("committed").control_version.get(),
            1
        );
        assert_eq!(db.totals(), Totals::created(1));
    } else {
        assert_eq!(
            receipt,
            Err(ProfileError::Storage(StoreFailure::Unauthorized))
        );
        assert_eq!(db.totals(), Totals::default());
        assert!(!root.path().join("test").exists());
    }
    assert_eq!(profile.shutdown(WAIT), Ok(ShutdownState::Clean));
    let next = ManagedProfile::open(options).expect("reopen");
    let current = client(&next);
    let recovered = current
        .add(key, &original, only(2).paused())
        .expect("recover");
    if closing {
        assert_eq!(receipt, Ok(recovered));
    }
    assert_eq!(current.add(key, &original, only(2).paused()), Ok(recovered));
    assert_eq!(db.totals(), Totals::created(1));
    assert!(root.path().join("test/b").is_file());
    assert_eq!(next.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn shutdown_keeps_ownership_until_the_one_admitted_rotation_can_publish() {
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let (notify, waiting) = sync_channel(1);
    let (release, reply) = sync_channel(1);
    let keys = Arc::new(Prompt {
        keys: Keys::default(),
        during_insert: true,
        gate: Mutex::new(Some((notify, reply))),
    });
    let options = ProfileOptions::new(db.path(), root.path()).keys(keys.clone());
    let profile =
        ManagedProfile::create(options.clone().wait_budget(Duration::ZERO)).expect("create");
    let app = client(&profile);
    let input = with_tracker(&pieces::metadata(), "https://tracker.invalid/announce");
    let key = host_id();
    let version = thread::scope(|scope| {
        let worker = scope.spawn(|| profile.rotate_key());
        waiting.recv_timeout(WAIT).expect("inserted");
        assert_eq!(keys.keys.slots.lock().expect("keys").len(), 2);
        let busy = ProfileError::Storage(StoreFailure::Busy);
        assert_eq!(profile.rotate_key(), Err(busy.clone()));
        assert_eq!(app.add(key, &input, only(2).paused()), Err(busy.clone()));
        assert_eq!(
            profile.shutdown(Duration::ZERO),
            Ok(ShutdownState::TimedOut)
        );
        assert_eq!(profile.rotate_key(), Err(ProfileError::Closed));
        assert_eq!(
            ManagedProfile::open(options.clone().wait_budget(Duration::ZERO)).err(),
            Some(busy)
        );
        release.send(()).expect("late insertion reply");
        worker.join().expect("thread").expect("admitted rotation")
    });
    assert_eq!(profile.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(db.totals(), Totals::default());
    assert_eq!(keys.keys.slots.lock().expect("keys").len(), 2);
    super::rotation::verify(&db, &keys.keys, version, &[]);
    let next = ManagedProfile::open(options).expect("reopen");
    let row = client(&next)
        .add(key, &input, only(2).paused())
        .expect("retry");
    assert_eq!(next.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(db.totals(), Totals::created(1));
    super::rotation::verify(&db, &keys.keys, version, &[(row.task, version)]);
}

#[test]
fn concurrent_clones_admit_one_original_choice_and_all_duplicates_get_its_receipt() {
    for different in [false, true] {
        let db = Database::temporary();
        let root = ManagedDir::new().expect("root");
        let profile =
            ManagedProfile::create(ProfileOptions::new(db.path(), root.path())).expect("create");
        let app = client(&profile);
        let key = host_id();
        let gate = Barrier::new(4);
        let original = torrent();
        let choices = if different {
            [1, 2, 1, 2]
        } else {
            [2, 2, 2, 2]
        };
        let results = thread::scope(|scope| {
            let submit = |caller: ProfileClient, index| {
                gate.wait();
                caller.add(key, &original, only(index).paused())
            };
            choices
                .map(|index| {
                    let caller = app.clone();
                    scope.spawn(move || submit(caller, index))
                })
                .map(|worker| worker.join().expect("clone"))
        });
        let (winner, record) = choices
            .into_iter()
            .zip(results.iter())
            .find_map(|(index, result)| result.as_ref().ok().map(|row| (index, *row)))
            .expect("one accepted choice");
        for (index, result) in choices.into_iter().zip(results) {
            if index == winner {
                assert_eq!(result, Ok(record));
            } else {
                assert_eq!(
                    result,
                    Err(ProfileError::Storage(StoreFailure::RequestConflict))
                );
            }
        }
        let files = app.files(record.task).expect("winner");
        assert_eq!(
            files
                .iter()
                .filter(|item| item.selected)
                .map(|item| item.file_id)
                .collect::<Vec<_>>(),
            [file(winner)]
        );
        assert_eq!(db.totals(), Totals::created(1));
        assert_eq!(
            std::fs::read_dir(root.path()).expect("one folder").count(),
            3
        );
        assert_eq!(
            std::fs::read_dir(root.path().join("test"))
                .expect("one output")
                .count(),
            1
        );
        assert_eq!(profile.shutdown(WAIT), Ok(ShutdownState::Clean));
    }
}

#[test]
fn empty_choices_and_unavailable_keys_cannot_leave_a_source_free_task() {
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let keys = Arc::new(Keys::default());
    let options = ProfileOptions::new(db.path(), root.path()).keys(keys.clone());
    let profile = ManagedProfile::create(options).expect("create");
    profile.rotate_key().expect("existing keys");
    let app = client(&profile);
    let key = host_id();
    let original = with_tracker(&pieces::metadata(), "https://tracker.invalid/announce");
    keys.locked.store(true, Ordering::Release);
    assert_eq!(
        app.add(key, &original, AddOptions::new(FileChoice::Only(vec![]))),
        Err(ProfileError::Storage(StoreFailure::OutOfRange))
    );
    assert_eq!(keys.refused.load(Ordering::Acquire), 0);
    let admission = || -> (u64, u64, u64) {
        db.reader()
            .query_row(
                "SELECT (SELECT count(*) FROM identity_reservations),
                        (SELECT count(*) FROM request_windows WHERE pending_add=1),
                        (SELECT count(*) FROM request_windows)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("one principal's reservations, pending and total windows")
    };
    assert_eq!(admission(), (0, 0, 0));
    let locked = Err(ProfileError::Source(SourceError::KeyUnavailable));
    // A caller never sees a reservation or an internal request. Retrying
    // one locked source must not consume all 64 slots for this principal.
    for _ in 0..64 {
        assert_eq!(app.add(key, &original, only(2).paused()), locked);
    }
    assert!(keys.refused.load(Ordering::Acquire) >= 64);
    assert_eq!(admission(), (1, 1, 1));
    assert_eq!(db.totals(), Totals::default());
    assert!(!root.path().join("test").exists());

    keys.locked.store(false, Ordering::Release);
    let row = app
        .add(key, &original, only(2).paused())
        .expect("the original ID still fits after unlocking");
    assert_eq!(admission(), (0, 0, 1));
    keys.locked.store(true, Ordering::Release);
    assert_eq!(app.add(key, &original, only(2).paused()), locked);
    keys.locked.store(false, Ordering::Release);
    assert_eq!(app.add(key, &original, only(2).paused()), Ok(row));
    assert_eq!(admission(), (0, 0, 1));
    assert_eq!(
        app.add(key, &torrent(), only(2).paused()),
        Err(ProfileError::Storage(StoreFailure::RequestConflict))
    );
    assert_eq!(db.totals(), Totals::created(1));
    assert_eq!(profile.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn the_full_source_batch_and_first_file_choice_fit_together() {
    const FILES: usize = 256;
    use ito_ports::sources::{MAX_SOURCE_BYTES, MAX_SOURCES};
    use std::fmt::Write;

    let input = |count: usize| {
        let mut raw = String::from("d13:announce-listll");
        for index in 0..count {
            let mut url = format!("https://tracker.invalid/{index}/");
            url.push_str(&"a".repeat(MAX_SOURCE_BYTES - url.len()));
            write!(raw, "{}:{url}", url.len()).expect("entry");
        }
        raw.push_str("ee4:infod5:filesl");
        for index in 0..FILES {
            write!(raw, "d6:lengthi1e4:pathl4:{index:04}ee").expect("file");
        }
        raw.push_str("e4:name4:show12:piece lengthi16384e6:pieces20:abcdefghijklmnopqrstee");
        Torrent::parse(raw.as_bytes())
    };
    let trimmed = input(MAX_SOURCES + 1).expect("one excess endpoint");
    assert_eq!(trimmed.files().len(), FILES);
    let db = Database::temporary();
    let root = ManagedDir::new().expect("root");
    let keys = Arc::new(Keys::default());
    let options = ProfileOptions::new(db.path(), root.path()).keys(keys.clone());
    let profile = ManagedProfile::create(options).expect("create");
    let app = client(&profile);
    let key = host_id();
    let max = input(MAX_SOURCES).expect("kept endpoints");
    let add = || app.add(key, &max, AddOptions::default().paused());
    let start = Instant::now();
    let row = add().expect("both limits in one transaction");
    let elapsed = start.elapsed();
    let begin = Instant::now();
    assert_eq!(add(), Ok(row));
    let replay = begin.elapsed();
    assert_eq!(
        app.add(key, &trimmed, AddOptions::default().paused()),
        Ok(row)
    );
    let files = app.files(row.task).expect("selected");
    assert_eq!(files.len(), FILES);
    assert!(files.iter().all(|file| file.selected && !file.missing));
    assert_eq!(db.totals(), Totals::created(1));
    let db = rusqlite::Connection::open(db.path()).expect("inspect");
    let rows: usize = db
        .query_row("SELECT count(ciphertext) FROM network_sources", [], |r| {
            r.get(0)
        })
        .expect("encrypted batch");
    assert_eq!(rows, MAX_SOURCES);
    drop(db);
    assert_eq!(profile.shutdown(WAIT), Ok(ShutdownState::Clean));
    eprintln!("files={FILES} sources={MAX_SOURCES} add={elapsed:?} replay={replay:?}");
}
