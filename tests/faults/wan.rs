//! Only a killed engine has held the old route. Its supervisor owns the
//! database, directory, synthetic endpoints and the only pipe release.

#[path = "wan/switch.rs"]
mod switch;

use super::*;
use ito_domain::{Session, TaskId};
use ito_ports::network::{NetworkAction, NetworkReadback};
use ito_runtime::Periodic;
use std::env;

pub(super) use super::crash::kill;

pub(super) struct Cut {
    task_id: TaskId,
    marker: PathBuf,
    port: u16,
}

type Driver = Libtorrent<WriteHandle>;

impl Cut {
    pub(super) fn port(&self) -> u16 {
        self.port
    }

    pub(super) fn attach(&self, configure: impl FnOnce(Driver) -> Driver) -> Trial<()> {
        self.register(profile::driver, configure)
    }

    pub(super) fn register(
        &self,
        register: fn(&Host, Session, &Task) -> Driver,
        configure: impl FnOnce(Driver) -> Driver,
    ) -> Trial<()> {
        let path = |name| PathBuf::from(env::var_os(name).expect("fixture path"));
        let trial = profile::attach_registered(
            &path("ITO_WAN_DATABASE"),
            &path("ITO_WAN_ROOT"),
            self.task_id,
            register,
            configure,
        );
        // A running seal before any transfer lets a new picker prove that
        // no peer, candidate or physical connection came from the checkpoint.
        let worker = trial.host.checkpoints(&trial.driver);
        let Periodic::Captured(empty) = worker.periodic(trial.binding).expect("initial seal")
        else {
            panic!("first capture deferred");
        };
        assert_eq!(empty.serial().get(), 1);
        assert!(empty.verified().iter().all(|verified| !verified));
        assert_eq!(empty.stats().downloaded_bytes(), 0);
        trial
    }

    pub(super) fn hold(&self) -> ! {
        std::fs::write(&self.marker, b"ready").expect("live route evidence");
        std::io::stdin()
            .read_line(&mut String::new())
            .expect("parent gate");
        panic!("expected process death");
    }
}

pub(super) fn action(trial: &Trial<()>) -> NetworkAction {
    let status = trial
        .host
        .store
        .network_status(trial.host.history, trial.binding)
        .expect("grant");
    let grant = status.latest.as_ref().expect("applied route");
    assert!(status.covers(&grant.action));
    grant.action.clone()
}

pub(super) fn read(trial: &Trial<()>, grant: &NetworkAction) -> NetworkReadback {
    let NetworkInspection::Observed(live) = trial.driver.inspect_network(grant) else {
        panic!("no physical readback");
    };
    assert!(live.matches(grant));
    live
}

pub(super) fn interrupt(scenario: &str, task_id: TaskId, marker: PathBuf) -> ! {
    let port = env::var("ITO_ROUTE_PORT")
        .expect("fixture port")
        .parse()
        .expect("port");
    let cut = Cut {
        task_id,
        marker,
        port,
    };
    match scenario {
        "switch" | "pause" | "metered" | "battery" => switch::interrupt(&cut, scenario),
        "tcp4" | "tcp6" | "utp4" | "utp6" | "local" | "utp_local" | "private6" => {
            inbound::interrupt(&cut, scenario)
        }
        "dht" => discovery::interrupt(&cut),
        "pex" => pex::interrupt(&cut),
        "ipv6" => tracker_ipv6::interrupt(&cut),
        "gateway" => gateway::interrupt(&cut),
        "proxy" => proxy::interrupt(&cut),
        "https" | "site" => tls::interrupt(&cut, scenario),
        _ => panic!("unknown isolated route"),
    }
}
