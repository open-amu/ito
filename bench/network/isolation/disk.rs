//! Fill only the supervisor's disposable image, after a real acknowledgement.
//! Reconcile a failed commit by its original request before retrying anything.

use super::{Live, barrier};
use ito_contracts::Database;
use ito_ports::{acceptance::EngineService, store::StoreFailure};
use ito_runtime::ServiceError;
use std::{path::Path, time::Instant};

pub(super) fn exercise(healthy: Live, mount: String) {
    let database = Database::temporary_in(Path::new(&mount));
    let host = database.create();
    let client = host.client(1);
    let initial = client.create(1, 1, 1);
    let mut accepted = vec![host.service.submit(initial).expect("prior acceptance")];
    barrier("fill");

    // A small WAL may retain writable capacity after ENOSPC. Every
    // acknowledged command during that interval must survive reopen too.
    let start = Instant::now();
    let mut failure = None;
    for key in 2..=65 {
        let next = client.create(key, key, key);
        match host.service.submit(next) {
            Ok(receipt) => accepted.push(receipt),
            Err(ServiceError::Storage(cause)) => {
                let code = match cause {
                    StoreFailure::Full => 1,
                    StoreFailure::OutcomeUnknown => 2,
                    StoreFailure::Unavailable => 3,
                    _ => panic!("unexpected storage result: {cause}"),
                };
                failure = Some((next, code));
                break;
            }
            Err(error) => panic!("unexpected planning failure: {error}"),
        }
    }
    let elapsed = start.elapsed().as_nanos();
    let (blocked, code) = failure.expect("missing failed commit");
    let stop = healthy.stop();
    barrier("free");
    host.close();

    let host = database.reopen();
    for receipt in &accepted {
        assert_eq!(
            host.service.receipt(client.scope, receipt.request),
            Ok(Some(*receipt))
        );
        let task = host.snapshot(client.scope, receipt.task);
        assert_eq!(task.revision(), receipt.revision);
    }
    let actual = host
        .service
        .receipt(client.scope, blocked.command.id())
        .expect("uncertain receipt");
    if code != 2 {
        assert!(actual.is_none());
    }
    let settled = host
        .service
        .submit(blocked)
        .expect("replay original request");
    if let Some(receipt) = actual {
        assert_eq!(receipt, settled);
    }
    assert_eq!(host.service.submit(blocked), Ok(settled));
    host.close();
    let final_host = database.reopen();
    assert_eq!(
        final_host.service.receipt(client.scope, settled.request),
        Ok(Some(settled))
    );
    final_host.close();
    println!(
        "disk {} {code} {} {elapsed}",
        accepted.len(),
        u8::from(actual.is_some())
    );
    healthy.finish(stop, &[], &[]);
}
