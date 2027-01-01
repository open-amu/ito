//! The healthy writer must acquire a real payload and authorization before
//! injection. Its emergency command cannot depend on an ordinary query slot.

use super::session::{LENGTH, MIB, Trial, poll};
use ito_contracts::Database;
use ito_domain::{Desired, InstanceId, RequestId};
use ito_libtorrent::LoopbackSwarm;
use ito_ports::{
    acceptance::{EngineService, Receipt, Request},
    control::Progress,
};
use ito_runtime::{
    Service,
    scheduler::{Capacity, Limits, Scheduler},
};
use std::time::Instant;

pub(super) struct Live {
    database: Database,
    pub(super) trial: Trial,
    remove: Request,
    initial: [Receipt; 2],
    progress: u64,
}

pub(super) struct Stop {
    receipt: Receipt,
    pub(super) accepted: u128,
    pub(super) drained: u128,
}

impl Live {
    pub(super) fn open(name: &str, port: u16, magnet: String, instance: u64, small: bool) -> Self {
        let database = Database::temporary();
        let mut host = database.create();
        host.session.instance = InstanceId::new(instance).expect("instance");
        if small {
            host.scheduler = Scheduler::new(
                Limits::new(
                    Capacity {
                        messages: 64,
                        bytes: 8 << 20,
                    },
                    Capacity {
                        messages: 8,
                        bytes: 512 << 10,
                    },
                    32,
                )
                .expect("short import profile"),
            );
        }
        host.service = Service::new(host.store.clone(), host.session, &host.scheduler);
        let path = std::env::current_dir().expect("test root").join(name);
        std::fs::create_dir(&path).expect("fresh workspace");
        let swarm = LoopbackSwarm::new(&[port], 4 * MIB, MIB).expect("private loopback");
        let trial = Trial::with_swarm_at(host, magnet, swarm, &path);
        let selected = trial.select(MIB);
        let initial = [1, 2].map(|serial| {
            trial
                .host
                .service
                .receipt(
                    trial.client.scope,
                    RequestId::new(serial).expect("known key"),
                )
                .expect("lookup")
                .expect("committed")
        });
        let remove = trial
            .client
            .remove(3, selected.execution().task, selected.control_version());
        let peers = trial.driver.swarm(trial.binding).expect("swarm");
        assert_eq!(peers.encrypted_peers, 1);
        assert_eq!(peers.download_limit, Some(4 * MIB));
        assert!(!peers.upload_enabled);
        trial.driver.start_transfer(&selected).expect("payload");
        let mut active = Self {
            database,
            trial,
            remove,
            initial,
            progress: 0,
        };
        active.progress = poll("partial download", || {
            let bytes = active.downloaded();
            (bytes >= u64::from(MIB)).then_some(bytes)
        });
        assert!(active.progress < LENGTH);
        active
    }

    pub(super) fn downloaded(&self) -> u64 {
        let sample = self.trial.driver.pump(self.trial.binding).expect("pump");
        assert!(sample.checked && !sample.needs_recheck);
        sample.network_bytes
    }

    pub(super) fn stop(&self) -> Stop {
        let start = Instant::now();
        let receipt = self.trial.host.service.submit(self.remove).expect("remove");
        let accepted = start.elapsed().as_nanos();
        assert_eq!(self.trial.control(), Progress::Drained);
        let drained = start.elapsed().as_nanos();
        assert_eq!(receipt.task, self.trial.binding.attempt.execution.task);
        Stop {
            receipt,
            accepted,
            drained,
        }
    }

    pub(super) fn finish(self, stop: Stop, accepted: &[Receipt], denied: &[Request]) {
        let progress = self.progress;
        let (admission, drained) = (stop.accepted, stop.drained);
        self.verify(stop, accepted, denied);
        println!(
            "healthy {progress} {admission} {drained} {}",
            accepted.len() + 3
        );
    }

    pub(super) fn verify(self, stop: Stop, accepted: &[Receipt], denied: &[Request]) {
        let trial = self.trial;
        let task = stop.receipt.task;
        let scope = trial.client.scope;
        assert_eq!(trial.host.scheduler.usage(), Ok(Capacity::default()));
        assert_eq!(trial.host.files(&trial.root).release(task), Ok(true));
        trial.driver.close().expect("close writer");
        trial.host.close();

        let host = self.database.reopen();
        let projection = host.snapshot(scope, task);
        assert!(projection.is_released());
        assert_eq!(projection.desired(), Desired::Removed);
        for receipt in self.initial.iter().chain([&stop.receipt]).chain(accepted) {
            assert_eq!(
                host.service.receipt(scope, receipt.request),
                Ok(Some(*receipt))
            );
        }
        for request in denied {
            assert_eq!(host.service.receipt(scope, request.command.id()), Ok(None));
        }
        let totals = self.database.totals();
        assert_eq!(totals.receipts, (accepted.len() + 3) as u64);
        assert_eq!(totals.claims, accepted.len() as u64);
        assert_eq!(totals.tasks, (accepted.len() + 1) as u64);
        host.close();
    }
}
