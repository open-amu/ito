//! An independent native registration cannot impersonate a live historical
//! writer. Keep both processes alive through the physical lock conflict.

use super::*;
use ito_contracts::{Totals, crash};
use ito_domain::DomainError;
use ito_engine::PlanError;
use ito_ports::delivery::DeliveryStore;
use ito_runtime::WorkerError;
use std::process::{Child, Command, Stdio};

pub(super) const DATABASE: &str = "ITO_COMPETING_WRITER_DATABASE";
const ATTEMPT: &str = "ITO_COMPETING_WRITER_ATTEMPT";
const TEST: &str = "lost_writer::historical::a_historical_native_writer_is_drained_after_host_death_without_releasing_the_newer_attempt";

/// One blocked claimant owns the database until the supervisor kills and
/// reaps it. Assertion failures must not leave a process holding the root.
struct Contender(Child);

impl Drop for Contender {
    fn drop(&mut self) {
        crash::reap(&mut self.0);
    }
}

pub(super) fn interrupt(db: &Database, later: CreateAttempt) -> Totals {
    let path = db.path().canonicalize().expect("database");
    let marker = path.with_extension("blocked");
    assert!(!marker.exists());
    let mut command = Command::new(env::current_exe().expect("current contract"));
    #[cfg(windows)]
    command.stdout(Stdio::piped());
    let mut child = Contender(
        command
            .args(["--exact", TEST, "--nocapture"])
            .env(DATABASE, &path)
            .env(ATTEMPT, fake::key(later))
            .stdin(Stdio::piped())
            .spawn()
            .expect("separate registration"),
    );
    wait(|| {
        assert!(child.0.try_wait().expect("live child").is_none());
        marker.exists().then_some(())
    });
    let blocked = db.totals();
    crash::kill_at_barrier(&mut child.0);
    #[cfg(windows)]
    {
        use std::io::{BufRead, BufReader};

        let output = child.0.stdout.take().expect("exit pipe");
        crash::reject_normal_exit(BufReader::new(output).lines());
    }
    blocked
}

pub(super) fn hold(path: &Path) -> ! {
    let host = Host::attach_after_kill(path);
    let history = host.history;
    let later = fake::decode_attempt(&env::var(ATTEMPT).expect("attempt")).expect("key");
    let task = later.execution.task;
    let snapshot = || {
        host.store
            .delivery_snapshot(history, task)
            .expect("read")
            .expect("live claim")
            .task
    };
    let before = snapshot();
    assert_eq!(before.execution(), later.execution);
    assert_eq!(before.creation(), Creation::Uncertain(later.number));
    let [earlier] = before.writers().historical() else {
        panic!("expected the single historical writer")
    };
    let driver = register(&host, &before, &pieces::metadata(), 64);
    let directory = path.with_extension("files");
    let root = Root::register(&directory, history.profile).expect("same root");
    let group = host.store.manifest(history, task).expect("same files");
    assert_eq!(driver.pump(*earlier), Err(DriverError::Unauthorized));
    assert_eq!(
        host.delivery(&driver).dispatch_files(task, &root),
        Err(WorkerError::Planning(PlanError::Domain(
            DomainError::NotReady
        )))
    );
    assert!(matches!(
        WriteHandle::attach(&directory, history.profile, &group),
        Err(StoreFailure::Busy)
    ));
    assert_eq!(root.drain(&group).err(), Some(StoreFailure::Busy));
    for attempt in [earlier.attempt, later] {
        assert_eq!(
            driver.inventory(attempt),
            Ok(CreateEvidence::OutcomeUnknown(attempt))
        );
    }
    assert_eq!(snapshot(), before);
    fs::File::create_new(path.with_extension("blocked")).expect("signal lock conflict");
    crash::hold_until_killed()
}
