//! Kill the restored host while a surviving native writer is being surveyed.
//! A second survey must independently account for the original lifetime.

use super::*;
use ito_domain::OutputId;
use ito_ports::{
    delivery::CreateDriver,
    recovery::{LiveWriter, PayloadCustody, ProfileInventory, RecoveryStore, RecoverySurvey},
    session::DriverSession,
    store::{History, ProfileId, StoreEpoch},
};
use ito_runtime::{Recovery, SystemClock, scheduler::Scheduler};
use ito_sqlite::{OpenMode, SqliteStore};
use std::{
    cell::Cell,
    io::{self, BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};

const DATABASE: &str = "ITO_RESTORE_SURVEY_DATABASE";
const PROFILE: &str = "ITO_RESTORE_SURVEY_PROFILE";
const STORE_EPOCH: &str = "ITO_RESTORE_SURVEY_EPOCH";
const TEST: &str = "lost_writer::restore::an_interrupted_survey_cannot_thaw_an_inherited_writer";

struct PendingSurvey;

impl RecoverySurvey for PendingSurvey {
    fn survey(&self, history: History) -> Option<ProfileInventory> {
        println!("\nSURVEY {} {}", history.profile.get(), history.epoch.get());
        io::stdout().flush().expect("survey request");
        ito_contracts::crash::hold_until_killed()
    }
}

fn lost_reply(path: &Path) -> ! {
    let number = |name| env::var(name).expect("identity").parse().expect("number");
    let profile = ProfileId::new(number(PROFILE)).expect("original profile");
    let epoch = StoreEpoch::new(number(STORE_EPOCH)).expect("activated history");
    let store = SqliteStore::open(path, OpenMode::Existing { profile, epoch }, SystemClock)
        .expect("open activated backup");
    let history = History { profile, epoch };
    let scheduler = Scheduler::default();
    let result = Recovery::new(&store, history, &PendingSurvey, &scheduler).verify_restore();
    panic!("restored host survived the survey: {result:?}");
}

// The original host is closed. This supervisor owns the only native writer,
// its output identity and its launch record, independently of the backup.
// The base group has only auxiliary files and no selection was ever issued.
struct Supervisor<'a> {
    driver: &'a Libtorrent<WriteHandle>,
    binding: Binding,
    output: OutputId,
    calls: Cell<u32>,
}

impl RecoverySurvey for Supervisor<'_> {
    fn survey(&self, history: History) -> Option<ProfileInventory> {
        self.calls.set(self.calls.get() + 1);
        let session = self.driver.session();
        assert_eq!(session, self.binding.attempt.execution.session);
        assert_eq!(
            self.driver.inventory(self.binding.attempt),
            Ok(CreateEvidence::Bound(self.binding))
        );
        let report = self.driver.pump(self.binding).expect("physical phase");
        assert!(report.idle && report.checked && !report.transferring);
        assert_eq!(report.network_bytes, 0);
        Some(ProfileInventory {
            history,
            sessions: vec![session],
            writers: vec![LiveWriter {
                binding: self.binding,
                output: self.output,
                paused: report.paused,
                payloads: PayloadCustody::Detached,
            }],
        })
    }
}

fn interrupt(backup: &Database, history: History, owner: &Supervisor<'_>) -> ProfileInventory {
    let mut child = Command::new(env::current_exe().expect("same test binary"))
        .args(["--exact", TEST, "--nocapture"])
        .env(DATABASE, backup.path())
        .env(PROFILE, history.profile.get().to_string())
        .env(STORE_EPOCH, history.epoch.get().to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("independent host");
    let stdout = child.stdout.take().expect("survey pipe");
    let (send, receive) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || {
        let mut lines = BufReader::new(stdout).lines();
        for line in lines.by_ref() {
            let line = line.expect("read survey request");
            if line.starts_with("SURVEY ") {
                let _ = send.send(line);
                break;
            }
        }
        #[cfg(windows)]
        ito_contracts::crash::reject_normal_exit(lines);
    });
    let request = receive.recv_timeout(Duration::from_secs(60));
    // Read the real writer while the child is blocked in verify_restore.
    // The first answer is retained only for the supervisor's comparison.
    let withheld = owner.survey(history).expect("independent observations");
    ito_contracts::crash::kill_at_barrier(&mut child);
    reader.join().expect("survey observer");
    assert_eq!(
        request.expect("survey request"),
        format!("SURVEY {} {}", history.profile.get(), history.epoch.get())
    );
    withheld
}

struct MissingWriter<'a>(&'a ProfileInventory);

impl RecoverySurvey for MissingWriter<'_> {
    fn survey(&self, history: History) -> Option<ProfileInventory> {
        assert_eq!(history, self.0.history);
        Some(ProfileInventory {
            history,
            sessions: self.0.sessions.clone(),
            writers: vec![],
        })
    }
}

#[test]
fn an_interrupted_survey_cannot_thaw_an_inherited_writer() {
    if let Some(path) = env::var_os(DATABASE) {
        lost_reply(Path::new(&path));
    }
    let trial = Trial::new(pieces::metadata(), 64);
    let original = trial.snapshot();
    let task = original.execution().task;
    assert_eq!(original.selection(), None);
    let owner = Supervisor {
        driver: &trial.driver,
        binding: trial.binding,
        output: original.download().output,
        calls: Cell::new(0),
    };
    let backup = Database::temporary();
    trial
        .host
        .store
        .backup(&backup.path())
        .expect("online copy");
    trial.host.close();

    let activated = backup.restore();
    let history = activated.history;
    let scope = activated.client(1).scope;
    let held = activated.snapshot(scope, task);
    assert!(held.frozen_after_restore());
    assert_eq!(held.revision().get(), original.revision().get() + 1);
    assert_eq!(held.control_version(), original.control_version());
    assert_eq!(held.execution(), original.execution());
    let group = activated.store.manifest(history, task).expect("file group");
    activated.close();
    let before = backup.totals();
    assert_eq!((before.tasks, before.executions, before.claims), (1, 1, 1));
    let withheld = interrupt(&backup, history, &owner);
    assert_eq!(owner.calls.get(), 1);

    let host = backup.reopen_after_kill_at(history.epoch);
    assert!(!host.store.previously_clean());
    let watermark = || host.store.recovery_watermark(history).expect("barrier");
    assert_eq!(watermark(), Some(before.events));
    assert_eq!(host.snapshot(scope, task), held);
    assert!(matches!(trial.root.drain(&group), Err(StoreFailure::Busy)));
    assert_eq!(
        host.recovery(&MissingWriter(&withheld)).verify_restore(),
        Ok(false)
    );
    assert_eq!(host.snapshot(scope, task), held);
    assert_eq!(backup.totals(), before);
    assert_eq!(watermark(), Some(before.events));

    assert_eq!(host.recovery(&owner).verify_restore(), Ok(true));
    assert_eq!(owner.calls.get(), 2);
    let verified = host.snapshot(scope, task);
    assert!(!verified.is_frozen());
    assert_eq!(verified.revision().get(), held.revision().get() + 1);
    assert_eq!(verified.execution(), held.execution());
    assert_eq!(verified.control_version(), held.control_version());
    assert_eq!(
        verified.writers().binding_paused(trial.binding),
        Some(withheld.writers[0].paused)
    );
    assert_eq!(
        backup.totals(),
        ito_contracts::Totals {
            events: before.events + 1,
            ..before
        }
    );
    assert_eq!(watermark(), None);
    assert!(matches!(trial.root.drain(&group), Err(StoreFailure::Busy)));
    // A cleared barrier must not call a survey again.
    assert_eq!(host.recovery(&owner).verify_restore(), Ok(true));
    assert_eq!(owner.calls.get(), 2);
    assert_eq!(host.snapshot(scope, task), verified);
    trial.driver.close().expect("retire native writer");
    drop(trial.root.drain(&group).expect("pins released"));
    trial.root.close();
    host.close();
}
