//! Every active task starts bound. The contract peer acknowledges the
//! exact action once, while the native case inspects the real picker.

use crate::native;
use ito_contracts::{Client, Host, writer};
use ito_domain::{Binding, ControlVersion, Session};
use ito_fs::{Root, WriteHandle};
use ito_libtorrent::Libtorrent;
use ito_ports::{
    acceptance::EngineService,
    control::{
        Action, ActionKind, Child, ControlDriver, Outcome, Progress, Report, StopPageRequest,
    },
    session::DriverSession,
};
use std::{
    cell::Cell,
    num::NonZeroU64,
    time::{Duration, Instant},
};

pub(super) struct Endpoint {
    pub(super) binding: Binding,
    pub(super) expected: ControlVersion,
    pub(super) pause: bool,
    peer: Peer,
}

enum Peer {
    Contract(Contract),
    Native(Box<Libtorrent<WriteHandle>>),
}

struct Contract {
    binding: Binding,
    paused: Cell<bool>,
}

impl DriverSession for Contract {
    fn session(&self) -> Session {
        self.binding.attempt.execution.session
    }
}

impl ControlDriver for Contract {
    fn control(&self, action: Action, page: StopPageRequest) -> Report {
        assert_eq!(self.binding, action.binding);
        let outcome = match action.kind {
            ActionKind::Pause | ActionKind::Resume => {
                let paused = action.kind == ActionKind::Pause;
                assert_ne!(self.paused.replace(paused), paused);
                Outcome::Applied
            }
            ActionKind::Stop => {
                assert_eq!(page.offset, 0);
                assert_ne!(page.limit, 0);
                Outcome::stopping(vec![Child {
                    lifetime: self.binding.id,
                    native: NonZeroU64::MIN,
                    stopped: true,
                    closed: true,
                    detached: true,
                }])
            }
            ActionKind::Select(_) => panic!("unexpected selection"),
        };
        Report { action, outcome }
    }

    fn inspect_control(&self, _: Action, _: StopPageRequest) -> Report {
        panic!("a settled reply must never be reissued")
    }
}

impl Endpoint {
    pub(super) fn contract(host: &Host, client: Client, serial: u64) -> Self {
        let receipt = host
            .service
            .submit(client.create(serial, serial, serial))
            .expect("cold task");
        let (sent, attempt) = host.dispatch(&host.snapshot(client.scope, receipt.task), 1);
        let task = host.observe(&sent, writer(attempt, serial));
        let binding = task.writers().bindings().next().expect("writer");
        Self {
            binding,
            expected: task.control_version(),
            pause: true,
            peer: Peer::Contract(Contract {
                binding,
                paused: Cell::new(false),
            }),
        }
    }

    pub(super) fn physical(host: &mut Host, client: Client, serial: u64, root: &Root) -> Self {
        let (driver, binding) = native::open(host, client, serial, root);
        Self {
            binding,
            expected: host
                .snapshot(client.scope, binding.attempt.execution.task)
                .control_version(),
            pause: true,
            peer: Peer::Native(Box::new(driver)),
        }
    }

    pub(super) fn drive(&self, host: &Host, stop: bool) {
        let start = Instant::now();
        let driver: &dyn ControlDriver = match &self.peer {
            Peer::Contract(peer) => peer,
            Peer::Native(peer) => peer.as_ref(),
        };
        let controls = host.controls(driver);
        loop {
            let step = controls.drive(self.binding).expect("control progress");
            if !matches!(
                step,
                Progress::Uncertain | Progress::Paging | Progress::Stopping
            ) {
                assert_eq!(
                    step,
                    if stop {
                        Progress::Drained
                    } else {
                        Progress::Applied
                    }
                );
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(30));
        }
        if !stop && let Peer::Native(native) = &self.peer {
            let observed = native.pump(self.binding).expect("pause readback");
            assert!(observed.checked && observed.idle);
            assert_eq!(observed.paused, self.pause);
        }
    }

    pub(super) fn stop(self, host: &Host, client: Client, serial: u64, root: &Root) -> u128 {
        let task_id = self.binding.attempt.execution.task;
        let start = Instant::now();
        host.service
            .submit(client.remove(serial, task_id, self.expected))
            .expect("remove");
        self.drive(host, true);
        let duration = start.elapsed().as_nanos();
        if let Peer::Native(native) = self.peer {
            assert_eq!(host.files(root).release(task_id), Ok(true));
            native.close().expect("join native owner");
        }
        duration
    }
}
