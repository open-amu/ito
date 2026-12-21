//! The issuer blocks inside its first driver call. The parent owns the
//! single reply pipe, uses a deadline only for hangs, and reaps every child.

use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::process::ExitStatusExt,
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
    control::{Action, ActionKind, ControlDriver, Report, SelectionDriver, StopPageRequest},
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
    let result = host
        .controls(&Sender(host.session))
        .drive_selection(binding, &root);
    panic!("issuer escaped the pending call: {result:?}");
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
    fn control(&self, _: Action, _: StopPageRequest) -> Report {
        panic!("select requires a handle")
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
        let _reply = io::stdin().read_exact(&mut [0]);
        drop(pins);
        panic!("the parent must kill this process before replying")
    }
}

pub(super) struct Issuer(Child);

impl Issuer {
    pub(super) fn kill(mut self) {
        assert!(self.0.try_wait().expect("running issuer").is_none());
        self.0.kill().expect("kill issuer");
        assert_eq!(self.0.wait().expect("reap issuer").signal(), Some(9));
    }
}

impl Drop for Issuer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) fn intercept(db: &Path, directory: &Path, task: TaskId) -> (Issuer, String) {
    let mut issuer = Issuer(
        Command::new(env::current_exe().expect("test executable"))
            .args(["--exact", TEST, "--nocapture"])
            .env(DATABASE, db)
            .env(DIRECTORY, directory)
            .env(TASK, task.get().to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("isolated host"),
    );
    let output = issuer.0.stdout.take().expect("outbound pipe");
    let (send, receive) = mpsc::sync_channel(1);
    let reader = thread::spawn(move || {
        for line in BufReader::new(output).lines() {
            let line = line.expect("issuer output");
            if line.starts_with("SELECT ") {
                send.send(line).expect("parent");
                return;
            }
        }
    });
    let message = receive
        .recv_timeout(Duration::from_secs(15))
        .expect("selection sent");
    reader.join().expect("pipe reader");
    (issuer, message)
}
