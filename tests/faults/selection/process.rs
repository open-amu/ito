//! Kill the issuer inside a select or stop call, or after rejection commits.
//! The parent owns both pipes, bounds the wait and reaps every child.

use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

use ito_contracts::{Host, fake};
use ito_domain::{Selection, Session, TaskId};
use ito_fs::{PayloadHandle, Root};
use ito_ports::{
    control::{
        Action, ActionKind, ControlDriver, Outcome, Progress, Report, SelectionDriver,
        StopPageRequest,
    },
    delivery::DeliveryStore,
    session::DriverSession,
};

const TEST: &str = "killing_the_issuer_after_select_allows_only_inspection_of_the_original_action";
const DATABASE: &str = "ITO_SELECT_ISSUER_DB";
const DIRECTORY: &str = "ITO_SELECT_ISSUER_ROOT";
const TASK: &str = "ITO_SELECT_ISSUER_TASK";

pub(super) fn is_issuer() -> bool {
    env::var_os(DATABASE).is_some()
}

pub(super) fn issue() {
    let database = PathBuf::from(env::var_os(DATABASE).expect("database"));
    let directory = PathBuf::from(env::var_os(DIRECTORY).expect("root"));
    let task = TaskId::new(env::var(TASK).expect("task").parse().expect("number")).expect("task");
    let host = Host::attach(&database);
    let root = Root::register(&directory, host.history.profile).expect("register");
    let facts = host
        .store
        .delivery_snapshot(host.history, task)
        .expect("owner")
        .expect("task");
    let mut bindings = facts.task.writers().bindings();
    let binding = bindings.next().expect("original binding");
    assert!(bindings.next().is_none());
    if facts.task.desired() == ito_domain::Desired::Removed {
        let result = host.controls(&Sender(host.session)).drive(binding);
        panic!("expected the issuer to be killed during stop, got {result:?}");
    }
    let result = host
        .controls(&Sender(host.session))
        .drive_selection(binding, &root);
    assert_eq!(result, Ok(Progress::NotApplied));
    // Keep the host and SQLite writer open so the kill cannot degenerate
    // into a clean shutdown after the parent has seen the durable result.
    println!("REJECTED");
    io::stdout().flush().expect("committed rejection");
    let _ = io::stdin().read_exact(&mut [0]);
    panic!("issuer must be killed after acknowledging rejection");
}

pub(super) fn frame(action: Action, enabled: &[bool]) -> String {
    let ActionKind::Select(key) = action.kind else {
        panic!("wrong action")
    };
    assert!(action.legacy_stop_attempt.is_none());
    let priorities: String = enabled
        .iter()
        .map(|&on| if on { '1' } else { '0' })
        .collect();
    format!(
        "SELECT {} {} {} {} {} {} {} {}",
        action.history.profile.get(),
        action.history.epoch.get(),
        action.id,
        fake::key(action.binding.attempt),
        action.binding.id.get(),
        key.manifest_id.get(),
        key.selection_version.get(),
        priorities
    )
}

struct Sender(Session);

impl DriverSession for Sender {
    fn session(&self) -> Session {
        self.0
    }
}

impl ControlDriver for Sender {
    fn control(&self, action: Action, _: StopPageRequest) -> Report {
        assert_eq!(action.kind, ActionKind::Stop);
        println!("\nSTOP {}", action.id);
        io::stdout().flush().expect("outbound stop");
        let _ = io::stdin().read_exact(&mut [0]);
        panic!("issuer must be killed before a stop reply");
    }

    fn inspect_control(&self, _: Action, _: StopPageRequest) -> Report {
        panic!("no selection has been sent yet")
    }
}

impl SelectionDriver<PayloadHandle> for Sender {
    fn select(&self, action: Action, selection: &Selection, pins: PayloadHandle) -> Report {
        assert_eq!(action.kind, ActionKind::Select(selection.key()));
        let priorities = selection
            .priorities(selection.manifest())
            .expect("priorities");
        println!("\n{}", frame(action, &priorities));
        io::stdout().flush().expect("outbound selection");
        let mut reply = [0];
        io::stdin().read_exact(&mut reply).expect("writer reply");
        assert_eq!(reply, *b"N");
        pins.close().expect("declined handles");
        Report {
            action,
            outcome: Outcome::NotApplied,
        }
    }
}

pub(super) struct Issuer {
    child: Child,
    messages: mpsc::Receiver<String>,
    reader: Option<thread::JoinHandle<()>>,
}

impl Issuer {
    fn message(&self) -> String {
        self.messages
            .recv_timeout(Duration::from_secs(15))
            .expect("issuer synchronization point")
    }

    pub(super) fn reject(&mut self) {
        self.child
            .stdin
            .as_mut()
            .expect("writer pipe")
            .write_all(b"N")
            .expect("refusal");
        assert_eq!(self.message(), "REJECTED");
    }

    pub(super) fn kill(mut self) {
        ito_contracts::crash::kill_at_barrier(&mut self.child);
        self.reader
            .take()
            .expect("reader")
            .join()
            .expect("reader exit");
    }
}

impl Drop for Issuer {
    fn drop(&mut self) {
        ito_contracts::crash::reap(&mut self.child);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

pub(super) fn intercept(db: &Path, directory: &Path, task: TaskId) -> (Issuer, String) {
    // The first protocol frame proves the child has entered the new image.
    let _starting = super::ISSUER_STARTS.read().expect("no immediate handoff");
    let mut child = Command::new(env::current_exe().expect("test executable"))
        .args(["--exact", TEST, "--nocapture"])
        .env(DATABASE, db)
        .env(DIRECTORY, directory)
        .env(TASK, task.get().to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("isolated host");
    let output = child.stdout.take().expect("outbound pipe");
    let (send, messages) = mpsc::sync_channel(2);
    let reader = thread::spawn(move || {
        for line in BufReader::new(output).lines() {
            let line = line.expect("issuer output");
            #[cfg(windows)]
            assert_ne!(line, ito_contracts::crash::NORMAL_EXIT);
            if line.starts_with("SELECT ") || line.starts_with("STOP ") || line == "REJECTED" {
                send.try_send(line).expect("at most two issuer frames");
            }
        }
    });
    let issuer = Issuer {
        child,
        messages,
        reader: Some(reader),
    };
    let message = issuer.message();
    (issuer, message)
}
