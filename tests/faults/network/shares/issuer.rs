//! Hold the issuer after a durable grant and before its observation.
//! Each child exits only by the supervisor's forced termination.

use super::*;
use ito_domain::TaskId;
use std::{
    env,
    io::{self, Read, Write},
    path::Path,
    process::Command,
};

const TEST: &str = "shares::a_killed_redistribution_needs_both_readbacks_before_widening";
pub(super) const DATABASE: &str = "ITO_NETWORK_SHARES_DB";
const CASE: &str = "ITO_NETWORK_SHARES_CUT";
const WRITERS: [&str; 2] = ["ITO_NETWORK_FIRST", "ITO_NETWORK_SECOND"];
const MARKER: &str = "SHARES ";
fn split(host: &Host, first: Binding, second: Binding, activating: bool) -> NetworkAction {
    divide(host, 1);
    let initial = issue(host, first, true);
    confirm(host, &initial);
    confirm(host, &issue(host, second, false));
    let full = activate(host, &initial).expect("first grant");
    assert_eq!(full.settings(), limits(1));
    confirm(host, &full);

    divide(host, 2);
    let entrant = issue(host, second, true);
    assert_eq!(entrant.stage, NetworkStage::Prepare(CLOSED));
    confirm(host, &entrant);
    let smaller = issue(host, first, true);
    assert_eq!(smaller.stage, NetworkStage::Prepare(limits(2)));
    assert_eq!(activate(host, &entrant), Err(DomainError::NotReady));
    if activating {
        confirm(host, &smaller);
        activate(host, &entrant).expect("after contraction")
    } else {
        smaller
    }
}

fn withdraw(host: &Host, first: Binding, second: Binding) -> NetworkAction {
    // Both grants were published before this reopen. A fresh readback
    // recovers only the old half until the second writer also responds.
    let old = snapshot(host, first).status;
    assert_eq!(old.published, old.last_issued);
    inspect_only(host, &old, Restricted(limits(2)));
    inspect_only(host, &snapshot(host, second).status, Ready(limits(2)));
    divide(host, 1);
    let preparation = issue(host, first, true);
    assert_eq!(preparation.stage, NetworkStage::Prepare(limits(2)));
    confirm(host, &preparation);
    assert_eq!(activate(host, &preparation), Err(DomainError::NotReady));
    let withdrawn = issue(host, second, false);
    assert_eq!(withdrawn.settings(), CLOSED);
    assert_eq!(activate(host, &preparation), Err(DomainError::NotReady));
    withdrawn
}

pub(super) fn interrupt(path: &Path) -> ! {
    let host = Host::attach(path);
    let scope = host.client(1).scope;
    let [first, second] = WRITERS.map(|key| {
        let raw = env::var(key).expect("task").parse().expect("number");
        let task = host.snapshot(scope, TaskId::new(raw).expect("task ID"));
        task.writers().bindings().next().expect("writer")
    });
    let pending = match env::var(CASE).as_deref() {
        Ok("prepare") => split(&host, first, second, false),
        Ok("activate") => split(&host, first, second, true),
        Ok("withdraw") => withdraw(&host, first, second),
        _ => panic!("missing crash scenario"),
    };
    let issued = snapshot(&host, pending.binding).status;
    let row = issued.latest.expect("durable send");
    assert_eq!(row.action, pending);
    assert_eq!(row.phase, NetworkPhase::Pending);
    println!("\n{MARKER}{}", pending.sequence.get());
    io::stdout().flush().expect("issuance barrier");
    let _ = io::stdin().read_exact(&mut [0]);
    #[cfg(windows)]
    {
        println!("\n{}", ito_contracts::crash::NORMAL_EXIT);
        io::stdout().flush().expect("unexpected return");
    }
    panic!("the supervisor must kill the issuer")
}

pub(super) fn kill(db: &Database, first: Binding, second: Binding, case: &str) -> u64 {
    let mut child = Command::new(env::current_exe().expect("test binary"));
    child
        .args(["--exact", TEST, "--nocapture"])
        .env(DATABASE, db.path())
        .env(CASE, case);
    for (key, writer) in WRITERS.into_iter().zip([first, second]) {
        child.env(key, writer.attempt.execution.task.get().to_string());
    }
    kill_at(&mut child, MARKER).parse().expect("sequence")
}
