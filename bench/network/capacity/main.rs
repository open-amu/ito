//! Freeze each stage at a pipe barrier. The external observer and seeders never
//! contribute their threads, handles or resident bytes to the sampled process.

mod profile;
mod transfer;

use ito_contracts::{Client, Database, Host};
use ito_domain::{InstanceId, Task};
use ito_fs::Root;
use ito_libtorrent::DriverError;
use ito_ports::files::{FileKind, Target};
use std::{
    io::{self, Write},
    time::{Duration, Instant},
};
use transfer::{Endpoint, Transfer};

const LIMIT: usize = 8;

fn input() -> String {
    let mut message = String::new();
    io::stdin().read_line(&mut message).expect("supervisor");
    assert!(message.ends_with('\n'));
    message.pop();
    message
}

fn sample(stage: &str, elapsed: Duration) {
    println!("{stage} {}", elapsed.as_nanos());
    io::stdout().flush().expect("signal the observer");
    assert_eq!(input(), "next");
}

// Hold the same profile and file groups on both sides of the baseline.
// Assign one distinct session per task while sharing the profile budget.
fn prepare(host: &mut Host, root: &Root, ordinal: u64) -> (Task, Client) {
    host.session.instance = InstanceId::new(ordinal).expect("unique session");
    let client = host.client(ordinal);
    let receipt = host
        .files(root)
        .create(
            client.create(1, ordinal, ordinal),
            &[
                Target {
                    path: "edge".into(),
                    kind: FileKind::Boundary,
                },
                Target {
                    path: "checkpoint".into(),
                    kind: FileKind::Control,
                },
            ],
        )
        .expect("base claims");
    let task = host.snapshot(client.scope, receipt.task);
    assert_eq!(task.execution().session, host.session);
    (task, client)
}

fn main() {
    let swarm = match input().as_str() {
        "idle" => return profile::idle(),
        #[cfg(target_os = "linux")]
        mode @ ("manual" | "managed" | "limited" | "control" | "linear" | "seek"
        | "connections" | "pieces" | "files") => {
            return profile::download::run(mode);
        }
        "direct" => false,
        "swarm" => true,
        _ => panic!("unexpected fixture"),
    };
    let count: usize = input().parse().expect("session count");
    assert!(matches!(count, 1 | LIMIT));
    let database = Database::temporary();
    let mut host = database.create();
    let workspace = tempfile::tempdir().expect("private workspace");
    let root = Root::register(workspace.path(), host.history.profile).expect("managed root");
    let mut endpoints: Vec<_> = (1..=if count == LIMIT { LIMIT + 1 } else { count })
        .map(|index| {
            let (task, client) = prepare(&mut host, &root, index as u64);
            Endpoint::new(task, client, swarm, input().parse().expect("port"), input())
        })
        .collect();
    let extra = (count == LIMIT).then(|| endpoints.pop().expect("extra session"));
    let before = database.totals();
    sample("baseline", Duration::ZERO);

    let start = Instant::now();
    let reserved: Vec<_> = endpoints
        .iter()
        .map(|endpoint| endpoint.reserve(&host).expect("available slot"))
        .collect();
    sample("reserved", start.elapsed());
    if let Some(extra) = &extra {
        let start = Instant::now();
        assert!(matches!(extra.reserve(&host), Err(DriverError::Pending)));
        let elapsed = start.elapsed();
        assert_eq!(database.totals(), before);
        sample("rejected", elapsed);
    }

    let start = Instant::now();
    let mut transfers: Vec<_> = endpoints
        .into_iter()
        .zip(reserved)
        .map(|(endpoint, driver)| endpoint.dispatch(driver, &host, &root))
        .collect();
    for transfer in &transfers {
        transfer.await_metadata();
    }
    sample("connected", start.elapsed());

    let start = Instant::now();
    for transfer in &transfers {
        transfer.select(&host, &root);
    }
    transfers.iter().for_each(Transfer::verify);
    sample("active", start.elapsed());

    if let Some(extra) = extra {
        transfers.pop().expect("occupied slot").retire(&host, &root);
        let start = Instant::now();
        let driver = extra.reserve(&host).expect("one released slot");
        let elapsed = start.elapsed();
        let replacement = extra.dispatch(driver, &host, &root);
        replacement.await_metadata();
        replacement.select(&host, &root);
        transfers.push(replacement);
        transfers.iter().for_each(Transfer::verify);
        sample("reused", elapsed);
    }
    let start = Instant::now();
    for transfer in transfers {
        transfer.retire(&host, &root);
    }
    let elapsed = start.elapsed();
    assert_eq!(database.totals().claims, 0);
    sample("released", elapsed);
    host.close();
}
