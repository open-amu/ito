//! Leave one dispatch blocked on its response while another caller removes it.

use std::{io, path::Path, thread};

use ito_contracts::{Client, Host, fake};
use ito_domain::{CreateAttempt, Download, Session};
use ito_ports::{
    acceptance::{Authorization, EngineService, PrincipalId, Scope, WindowId},
    driver::{CreateDriver, CreateEvidence, InventoryRetry},
};
use ito_runtime::Dispatcher;

use super::send;

struct BlockedCall(Session);

impl ito_ports::driver::DriverSession for BlockedCall {
    fn session(&self) -> Session {
        self.0
    }
}

impl CreateDriver for BlockedCall {
    fn create(&self, attempt: CreateAttempt, download: Download) -> CreateEvidence {
        send(&fake::create(attempt, download));
        // The parent routes the request to the writer but never forwards its answer.
        loop {
            thread::park();
        }
    }

    fn inventory(&self, _: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
        panic!("inventory belongs to the next host");
    }
}

pub(super) fn run(path: &Path) {
    let host = Host::attach(path);
    let mut lines = io::stdin().lines();
    let auth = lines.next().expect("control pipe").expect("dispatch");
    let (grant, serial) = auth.split_once(' ').expect("grant and window");
    let client = Client {
        scope: Scope {
            profile: host.history.profile,
            epoch: host.history.epoch,
            principal: PrincipalId::new(1).expect("owner"),
            authorization: Authorization::new(grant.parse().expect("grant version"))
                .expect("grant"),
        },
        window: WindowId {
            history: host.history,
            serial: serial.parse().expect("window"),
        },
    };
    let create = client.create(10, 20, 30);
    let first = host.service.submit(create).expect("recover by replay");
    let dispatcher = Dispatcher::new(host.store.clone(), host.history);
    let driver = BlockedCall(host.session);
    thread::spawn(move || {
        dispatcher.dispatch(first.task, &driver).expect("dispatch");
        panic!("the writer response must stay in flight");
    });

    // The controller sends remove only after the writer has locked both files.
    // EOF terminates this process if the controller itself disappears.
    for line in lines {
        assert_eq!(line.expect("control request"), "remove");
        let remove = client.remove(11, first.task, first.control_version);
        let last = host.service.submit(remove).expect("remove during dispatch");
        send(&format!("removed {}", last.sequence));
    }
}
