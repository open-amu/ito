//! Drive an independent real binding on the same profile. Pause the
//! companion only, so the throughput writer remains eligible throughout.

use super::{
    Trial,
    arrival::{self, Arrival, Outcome, Sample},
    endpoint::Endpoint,
};
use ito_ports::{acceptance::EngineService, store::StoreFailure};
use ito_runtime::ServiceError;
use std::time::Instant;

fn submit(trial: &Trial, peer: &mut Endpoint, arrival: &Arrival) -> Outcome {
    let task = peer.binding.attempt.execution.task;
    let id = 200_000 + u64::from(arrival.ordinal);
    let pause = peer.pause;
    let request = if pause {
        trial.client.pause(id, task, peer.expected)
    } else {
        trial.client.resume(id, task, peer.expected)
    };
    let receipt = match trial.host.service.submit(request) {
        Ok(value) => value,
        Err(ServiceError::Storage(StoreFailure::Busy | StoreFailure::QuotaExceeded)) => {
            return Outcome::Rejected;
        }
        Err(error) => panic!("admission failed {error:?}"),
    };
    let accepted = arrival.due.elapsed().as_nanos();
    peer.expected = receipt.control_version;
    peer.drive(&trial.host, false);
    peer.pause = !pause;
    Outcome::Completed { accepted, pause }
}

pub(super) fn run(
    trial: &Trial,
    mut peer: Endpoint,
    start: Instant,
    seconds: u32,
) -> (Endpoint, Vec<Sample>) {
    let rows = arrival::run(start, seconds, 100, |arrival| {
        submit(trial, &mut peer, arrival)
    });
    (peer, rows)
}
