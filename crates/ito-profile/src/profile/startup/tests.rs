//! Release the competing owner only between attempts. Any reservation
//! left over from a failed open would block the next attempt itself.

use super::*;
use crate::{ShutdownState, create_private_directory};
use ito_fs::Root;
use std::sync::Mutex;

struct Clock(Mutex<Duration>);

impl MonotonicClock for Clock {
    fn elapsed(&self) -> Duration {
        *self.0.lock().expect("clock")
    }
}

impl Clock {
    fn advance(&self, duration: Duration) {
        assert!(!duration.is_zero());
        *self.0.lock().expect("clock") += duration;
    }
}

fn open(
    options: ProfileOptions,
    clock: &dyn MonotonicClock,
    mut wait: impl FnMut(Duration),
) -> Result<ManagedProfile, ProfileError> {
    ManagedProfile::start(
        options,
        Startup::Open {
            clock,
            wait: &mut wait,
        },
    )
}

fn close(profile: ManagedProfile) {
    assert_eq!(
        profile.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
}

fn closed() -> (tempfile::TempDir, ProfileOptions) {
    let temp = tempfile::tempdir().expect("workspace");
    let db = temp.path().join("db");
    let root = temp.path().join("output");
    create_private_directory(&db).expect("database");
    create_private_directory(&root).expect("root");
    let options = ProfileOptions::new(db.join("tasks.db"), root);
    let profile = ManagedProfile::create(options.clone()).expect("create");
    let options = options.expected(profile.profile_id());
    close(profile);
    (temp, options)
}

fn retry_once(options: ProfileOptions, release: impl FnOnce()) {
    let clock = Clock(Mutex::new(Duration::from_secs(12)));
    let mut release = Some(release);
    let next = open(options, &clock, |delay| {
        clock.advance(delay);
        release.take().expect("one wait")();
    });
    close(next.expect("retry after Busy"));
    assert!(release.is_none(), "no retry at the handoff");
}

#[test]
fn a_busy_database_is_retried_after_its_owner_closes() {
    let (_temp, options) = closed();
    let db = SqliteStore::open(&options.database, options.expected, SystemClock)
        .expect("competing owner");
    retry_once(options, || db.close().expect("return database"));
}

#[test]
fn a_busy_lifetime_lock_returns_the_database_lock_before_retrying() {
    let (_temp, options) = closed();
    let (db, owner) = ProcessLock::open(&options.database, options.expected, SystemClock)
        .expect("competing owner");
    db.close().expect("return only the database");
    retry_once(options, || {
        owner.cancel_startup().expect("release lifetime lock")
    });
}

#[test]
fn a_busy_root_returns_both_locks_before_retrying() {
    let (_temp, options) = closed();
    let root =
        Root::register(&options.root, options.expected.expect("profile")).expect("hold root");
    retry_once(options.clone(), || {
        let (db, owner) = ProcessLock::open(&options.database, options.expected, SystemClock)
            .expect("both locks available during the wait");
        db.close().expect("close");
        owner.cancel_startup().expect("return unused reservation");
        root.close();
    });
}

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::lose_descriptor;

#[cfg(unix)]
fn lose_descriptor(options: &ProfileOptions, life: &Path) -> (Vec<u8>, Vec<u8>) {
    use std::fs;
    let (db, owner) =
        ProcessLock::open(&options.database, options.expected, SystemClock).expect("live owner");
    let active = fs::read(life).expect("active");
    db.close().expect("close");
    owner.cancel_startup().expect("release");
    let released = fs::read(life).expect("released");
    fs::write(life, &active).expect("lost lock");
    (active, released)
}

#[test]
fn a_live_owner_without_its_descriptor_is_retried_without_replacing_its_record() {
    use std::fs;
    if !ProcessLock::is_supported() {
        return;
    }
    let (_temp, options) = closed();
    let life = options.database.with_extension("db.ito-life");
    let (active, released) = lose_descriptor(&options, &life);
    assert_ne!(active, released);
    fs::File::open(&life)
        .expect("record")
        .try_lock()
        .expect("no descriptor");
    retry_once(options, || {
        assert_eq!(fs::read(&life).expect("unchanged"), active);
        fs::write(&life, released).expect("return ownership");
    });
}

#[test]
fn a_busy_open_stops_at_the_deadline_even_if_the_root_returns_during_the_last_wait() {
    let (_temp, options) = closed();
    let mut root =
        Some(Root::register(&options.root, options.expected.expect("profile")).expect("hold root"));
    let clock = Clock(Mutex::new(Duration::ZERO));
    assert_eq!(options.wait_budget, Duration::from_secs(10));
    let budget = Duration::from_millis(250);
    let options = options.wait_budget(budget);
    let result = open(options.clone(), &clock, |delay| {
        assert!(delay <= Duration::from_millis(50));
        assert!(delay <= budget - clock.elapsed());
        clock.advance(delay);
        if clock.elapsed() == budget {
            root.take().expect("last wait").close();
        }
    });
    assert_eq!(
        result.err(),
        Some(ProfileError::Storage(StoreFailure::Busy))
    );
    assert_eq!(clock.elapsed(), budget);
    close(open(options, &clock, |_| panic!("leaked lock")).expect("no reservation after timeout"));
}

#[test]
fn a_slow_open_can_exhaust_the_budget_before_the_first_wait() {
    struct Slow(Clock);
    impl MonotonicClock for Slow {
        fn elapsed(&self) -> Duration {
            self.0.advance(Duration::from_secs(1));
            self.0.elapsed()
        }
    }
    let (_temp, options) = closed();
    let db = SqliteStore::open(&options.database, options.expected, SystemClock)
        .expect("competing owner");
    let clock = Slow(Clock(Mutex::new(Duration::ZERO)));
    let result = open(
        options.wait_budget(Duration::from_millis(250)),
        &clock,
        |_| panic!("deadline passed"),
    );
    assert_eq!(
        result.err(),
        Some(ProfileError::Storage(StoreFailure::Busy))
    );
    db.close().expect("return database");
}

#[test]
fn a_wrong_profile_returns_immediately_without_waiting() {
    let (_temp, options) = closed();
    let other = if options.expected.expect("profile").get() == 1 {
        2
    } else {
        1
    };
    let wrong = options.expected(crate::ProfileId::new(other).expect("different profile"));
    let clock = Clock(Mutex::new(Duration::ZERO));
    let result = open(wrong, &clock, |_| panic!("not contention"));
    assert_eq!(
        result.err(),
        Some(ProfileError::Storage(StoreFailure::Unauthorized))
    );
}
