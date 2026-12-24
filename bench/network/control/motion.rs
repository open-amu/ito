//! Preserve the original deadline through queueing, acceptance and
//! physical readback. A rejected command cannot flip the next valid intent.

use crate::{endpoint::Endpoint, subscriber::Notifications};
use ito_contracts::{Client, Host};
use ito_ports::{acceptance::EngineService, store::StoreFailure};
use ito_runtime::ServiceError;
use std::time::{Duration, Instant};

pub(super) struct Arrival {
    pub(super) ordinal: usize,
    pub(super) due: Instant,
}

pub(super) struct Motion {
    pub(super) ordinal: usize,
    lag: u128,
    result: Result<Completion, Failure>,
}

struct Completion {
    pause: bool,
    accepted: u128,
    applied: u128,
    due: Instant,
    sequence: u64,
}

enum Failure {
    Rejected,
    Timeout,
}

// A late durable success still counts as a host timeout. Keep all its
// samples and use the confirmed control version for the next command.
const DEADLINE: Duration = Duration::from_secs(1);

impl Arrival {
    fn failed(self, lag: Duration, kind: Failure) -> Motion {
        Motion {
            ordinal: self.ordinal,
            lag: lag.as_nanos(),
            result: Err(kind),
        }
    }

    pub(super) fn rejected(self) -> Motion {
        let lag = self.due.elapsed();
        self.failed(lag, Failure::Rejected)
    }

    pub(super) fn submit(self, host: &Host, client: Client, endpoint: &mut Endpoint) -> Motion {
        let lag = self.due.elapsed();
        if lag >= DEADLINE {
            return self.failed(lag, Failure::Timeout);
        }
        let task = endpoint.binding.attempt.execution.task;
        let serial = 200_000 + self.ordinal as u64;
        let pause = endpoint.pause;
        let request = if pause {
            client.pause(serial, task, endpoint.expected)
        } else {
            client.resume(serial, task, endpoint.expected)
        };
        let receipt = match host.service.submit(request) {
            Ok(value) => value,
            Err(ServiceError::Storage(StoreFailure::Busy | StoreFailure::QuotaExceeded)) => {
                return self.failed(lag, Failure::Rejected);
            }
            Err(_) => panic!("unexpected admission failure"),
        };
        let accepted = self.due.elapsed().as_nanos();
        endpoint.expected = receipt.control_version;
        endpoint.drive(host, false);
        let applied = self.due.elapsed().as_nanos();
        endpoint.pause = !pause;
        Motion {
            ordinal: self.ordinal,
            lag: lag.as_nanos(),
            result: Ok(Completion {
                pause,
                accepted,
                applied,
                due: self.due,
                sequence: receipt.sequence.get(),
            }),
        }
    }
}

impl Motion {
    pub(super) fn emit(&self, notifications: &Notifications) {
        let (outcome, pause, accepted, applied, notified) = match self.result {
            Ok(Completion {
                pause,
                accepted,
                applied,
                due,
                sequence,
            }) => {
                let notified = (notifications.received(sequence) - due).as_nanos();
                let outcome = if accepted >= DEADLINE.as_nanos() {
                    2
                } else {
                    0
                };
                (outcome, u8::from(pause), accepted, applied, notified)
            }
            Err(Failure::Rejected) => (1, 0, 0, 0, 0),
            Err(Failure::Timeout) => (2, 0, 0, 0, 0),
        };
        println!(
            "motion {} {} {pause} {accepted} {applied} {notified} {outcome}",
            self.ordinal, self.lag
        );
    }
}
