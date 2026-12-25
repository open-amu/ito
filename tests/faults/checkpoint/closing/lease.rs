//! The stopped native writer has already let go. Neither the revoked
//! ordinary reader nor the saturated queue can be mistaken for a clean host.

use super::{DriverError, ShutdownState, Trial, barrier, replay};
use ito_ports::{
    acceptance::EngineService,
    control::Progress,
    files::{FileRoot, FileStore},
    shutdown::ShutdownParticipant,
    store::StoreFailure,
    watch::{EVENT_BYTES, Retention},
};
use ito_runtime::{
    ServiceError::Storage,
    Watch,
    shutdown::Shutdown,
    watch::{Cancellation, Sample},
};
use ito_sqlite::SqliteStore;
use std::{num::NonZeroU16, time::Duration};

struct Retired<'a> {
    cancel: Cancellation<'a, SqliteStore>,
}

impl ShutdownParticipant for Retired<'_> {
    fn stop_reads(&self) -> Result<(), StoreFailure> {
        self.cancel.cancel();
        Ok(())
    }

    fn pause_drivers(&self) -> Result<(), StoreFailure> {
        // The native writer acknowledged stop before the queue filled.
        Ok(())
    }

    fn finish(&self, _: Duration) -> Result<bool, StoreFailure> {
        panic!("an open lease and queued requests still hold their slots");
    }
}

pub(super) fn interrupt(trial: &Trial<()>) -> ! {
    let host = &trial.host;
    let client = trial.client;
    let scope = client.scope;
    let task = trial.task();
    let id = task.execution().task;
    let group = host.store.manifest(host.history, id).expect("group");
    let files = host.files(&trial.root);
    assert!(matches!(
        files.reader(scope, id, 0),
        Err(Storage(StoreFailure::Unauthorized))
    ));
    let mut reader = files.reader(scope, id, 1).expect("ordinary payload");
    // The magnet has no selection. Only its empty base payload is public.
    assert_eq!(reader.read(&mut [0]), Ok(0));
    let watch = Watch::new(host.store.as_ref());
    let mut local = replay::view(host, scope);
    let mut stream = watch
        .subscribe(scope, local.cursor(), NonZeroU16::MAX)
        .expect("partition");
    let paused = trial.motion(client.pause(2, id, task.control_version()), true);
    let changes = stream
        .next_batch(scope, Duration::ZERO)
        .expect("scan")
        .expect("pause");
    local.apply(changes).expect("save");
    stream.acknowledge(scope, local.cursor()).expect("ack");
    assert_eq!(stream.last_applied(), local.cursor());
    assert_eq!(replay::view(host, scope), local);
    let retention = Retention {
        seconds: u64::MAX,
        bytes: EVENT_BYTES * (local.cursor().scanned() - 1),
    };
    assert_eq!(
        watch
            .prune(host.history, retention)
            .expect("trim creation")
            .retained_after,
        1
    );
    barrier("acknowledged");
    let sample = Sample {
        task: id,
        bytes_per_second: 471,
        peers: 1,
    };
    stream.offer(scope, sample).expect("visible");
    assert_eq!(
        stream.samples(scope, Duration::ZERO).expect("first sample"),
        [sample]
    );
    stream
        .offer(
            scope,
            Sample {
                bytes_per_second: 472,
                ..sample
            },
        )
        .expect("pending sample");
    host.service
        .submit(client.remove(3, id, paused.control_version()))
        .expect("remove");
    assert_eq!(
        reader.read(&mut [0]),
        Err(Storage(StoreFailure::Unauthorized))
    );
    assert_eq!(trial.drive(), Progress::Drained);
    assert_eq!(trial.driver.pump(trial.binding), Err(DriverError::Closed));
    assert!(matches!(trial.root.drain(&group), Err(StoreFailure::Busy)));
    assert_eq!(files.release(id), Ok(false));
    let unseen = stream
        .next_batch(scope, Duration::ZERO)
        .expect("scan")
        .expect("stop");
    assert!(unseen.cursor().scanned() > local.cursor().scanned());
    assert_eq!(stream.last_applied(), local.cursor());
    let mut queued = Vec::new();
    loop {
        let key = queued.len() as u64 + 10;
        match host.service.enqueue(client.create(key, key, key)) {
            Ok(request) => queued.push(request),
            Err(Storage(StoreFailure::Busy)) => break,
            Err(error) => panic!("unexpected queue failure {error:?}"),
        }
    }
    assert!(!queued.is_empty());
    let full = host.scheduler.usage().expect("full");
    assert_eq!(full.messages, queued.len() + 1);
    let retired = Retired {
        cancel: stream.cancellation(),
    };
    let mut shutdown = Shutdown::new(host.store.as_ref(), host.history, &host.scheduler, &retired);
    assert_eq!(
        shutdown.close(Duration::from_millis(20)),
        Ok(ShutdownState::TimedOut)
    );
    let rejected = queued.pop().expect("reserved request").run();
    assert_eq!(rejected.result(), Err(Storage(StoreFailure::Closed)));
    assert!(!queued.is_empty());
    assert_eq!(reader.read(&mut [0]), Err(Storage(StoreFailure::Closed)));
    assert_eq!(host.scheduler.usage(), Ok(full));
    barrier("sealed");
    drop((reader, queued, stream, rejected));
    panic!("shutdown should have been interrupted");
}
