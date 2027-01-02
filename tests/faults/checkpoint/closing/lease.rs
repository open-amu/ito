//! The stopped native writer has already let go. Neither the revoked
//! playback reader nor the saturated queue can be mistaken for a clean host.

use super::{DriverError, ShutdownState, Trial, barrier, replay};
use ito_domain::{Selection, SelectionStatus};
use ito_ports::{
    acceptance::EngineService,
    control::Progress,
    files::{FileRoot, FileStore},
    shutdown::ShutdownParticipant,
    store::StoreFailure,
    watch::{EVENT_BYTES, Retention, StatusKey, VisibleStatus},
};
use ito_runtime::{ServiceError::Storage, Watch, shutdown::Shutdown, watch::Cancellation};
use ito_sqlite::SqliteStore;
use std::{
    num::NonZeroU16,
    time::{Duration, Instant},
};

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

pub(super) fn interrupt(trial: &Trial<()>, choice: Selection) -> ! {
    let host = &trial.host;
    let client = trial.client;
    let scope = client.scope;
    let id = trial.task().execution().task;
    let group = host.store.manifest(host.history, id).expect("group");
    let files = host.files(&trial.root);
    for index in 0..2 {
        assert_eq!(
            trial.root.reader(&group, index).err(),
            Some(StoreFailure::Unauthorized)
        );
    }
    let key = choice.key();
    let file = choice.files()[0];
    let mut playback = files
        .playback(scope, id, key, &trial.driver)
        .expect("playback");
    assert_eq!(playback.open(file), Err(StoreFailure::StalePlan.into()));
    let task = trial.select(choice);
    assert_eq!(task.selection(), Some(SelectionStatus::Confirmed(key)));
    let reader = playback.open(file).expect("confirmed payload");
    assert_eq!(host.scheduler.usage().expect("reader").messages, 1);
    let deadline = || Instant::now() + Duration::from_secs(20);
    playback
        .seek(reader, 0, 1, deadline())
        .expect("authorized window");
    assert_eq!(host.scheduler.playback_bytes(), Ok(1));
    let watch = Watch::new(host.store.as_ref());
    let mut local = replay::view(host, scope);
    let mut stream = watch
        .subscribe(scope, local.cursor(), NonZeroU16::MAX)
        .expect("partition");
    let paused = trial.motion(client.pause(3, id, task.control_version()), true);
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
    let status = StatusKey::from(&paused);
    let record = local
        .rows()
        .iter()
        .find(|row| row.task == id)
        .expect("paused")
        .clone();
    assert_eq!(
        stream.visible_statuses(scope, &[status]),
        Ok(vec![VisibleStatus {
            key: status,
            record
        }])
    );
    host.service
        .submit(client.remove(4, id, paused.control_version()))
        .expect("remove");
    assert_eq!(
        playback.seek(reader, 0, 1, deadline()),
        Err(StoreFailure::StalePlan.into())
    );
    assert_eq!(trial.drive(), Progress::Drained);
    assert_eq!(trial.driver.pump(trial.binding), Err(DriverError::Closed));
    assert!(matches!(trial.root.drain(&group), Err(StoreFailure::Busy)));
    assert_eq!(files.release(id), Ok(false));
    assert_eq!(stream.poll_batch(scope, Duration::ZERO), Ok(true));
    assert_eq!(stream.visible_statuses(scope, &[status]), Ok(Vec::new()));
    let unseen = stream
        .latest_batch(scope)
        .expect("authorized")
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
    assert_eq!(
        playback.seek(reader, 0, 1, deadline()),
        Err(StoreFailure::Closed.into())
    );
    assert_eq!(host.scheduler.playback_bytes(), Ok(1));
    assert_eq!(host.scheduler.usage(), Ok(full));
    barrier("sealed");
    drop((playback, queued, stream, rejected));
    panic!("shutdown should have been interrupted");
}
