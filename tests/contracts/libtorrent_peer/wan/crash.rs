//! Kill a separate engine process at a durable checkpoint while it still
//! owns every pin. Parent retains the tracker, peers, profile and roots.

use super::*;
use ito_contracts::crash::{kill_at_barrier, reap};
use ito_domain::TaskId;
use ito_ports::network::TrackerProtocol;
use std::{
    env,
    process::{Child, Command, Stdio},
};

struct Worker(Child);

impl Drop for Worker {
    fn drop(&mut self) {
        reap(&mut self.0);
    }
}

pub(super) fn kill_paused(profile: &Profile, task: TaskId) {
    kill(profile, task, "paused", 0);
}

pub(super) fn kill(profile: &Profile, task: TaskId, scenario: &str, port: u16) {
    kill_with(profile, task, scenario, port, |_| {});
}

pub(super) fn kill_with(
    profile: &Profile,
    task: TaskId,
    scenario: &str,
    port: u16,
    synchronize: impl FnOnce(&mut Child),
) {
    let barrier = tempfile::tempdir().expect("private synchronization");
    let marker = barrier.path().join("paused");
    let mut worker = Worker(
        Command::new(env::current_exe().expect("contract binary"))
            .args(["--exact", "wan::crash::a_sealed_checkpoint_remains_live_until_the_supervisor_kills_the_worker", "--nocapture"])
            .env("ITO_WAN_BARRIER", &marker)
            .env("ITO_WAN_ROOT", profile._workspace.path())
            .env("ITO_WAN_DATABASE", profile.database.path())
            .env("ITO_WAN_TASK", task.get().to_string())
            .env("ITO_ROUTE_SCENARIO", scenario)
            .env("ITO_ROUTE_PORT", port.to_string())
            .stdin(Stdio::piped())
            .spawn()
            .expect("separate engine"),
    );
    synchronize(&mut worker.0);
    poll("physical evidence before SIGKILL", || {
        assert!(worker.0.try_wait().expect("worker status").is_none());
        marker.exists().then_some(())
    });
    kill_at_barrier(&mut worker.0);
}

#[test]
fn a_sealed_checkpoint_remains_live_until_the_supervisor_kills_the_worker() {
    let Some(marker) = env::var_os("ITO_WAN_BARRIER") else {
        return;
    };
    assert!(isolated());
    let path = |key| PathBuf::from(env::var_os(key).expect("fixture path"));
    let id = TaskId::new(
        env::var("ITO_WAN_TASK")
            .expect("task")
            .parse()
            .expect("task id"),
    )
    .expect("issued");
    let scenario = env::var("ITO_ROUTE_SCENARIO").expect("requested scenario");
    if scenario != "paused" {
        assert!(env::var_os("ITO_WAN_NETEM").is_none());
        cut::interrupt(&scenario, id, marker.into());
    }
    let trial = profile::attach(&path("ITO_WAN_DATABASE"), &path("ITO_WAN_ROOT"), id);
    let grant = policy(&trial, true);
    assert_eq!(
        trial
            .driver
            .pump(trial.binding)
            .expect("gate")
            .network_bytes,
        0
    );
    let task = trial.task();
    trial
        .driver
        .start_transfer(&task)
        .expect("open selected transfer");
    let started = Instant::now();
    let protocol = if env::var_os("ITO_WAN_NETEM").is_none() {
        TrackerProtocol::Udp
    } else {
        TrackerProtocol::Http
    };
    announce(&trial, &grant, protocol, 1);
    poll("first verified piece", || {
        trial.driver.pump(trial.binding).expect("pump");
        (0..4)
            .any(|i| trial.driver.have(trial.binding, i) == Ok(true))
            .then_some(())
    });
    measure("first_piece", 16384, started);
    transfer::wait_for_pieces(&trial, 0..4);
    trial.motion(trial.client.pause(3, id, task.control_version()), true);
    trial
        .host
        .checkpoints(&trial.driver)
        .capture(trial.binding)
        .expect("seal");
    std::io::Write::flush(&mut std::io::stdout()).expect("publish first piece");
    std::fs::write(marker, b"paused").expect("signal parent");
    let mut wait = String::new();
    std::io::stdin()
        .read_line(&mut wait)
        .expect("hold all pins");
    panic!("missing termination signal");
}
