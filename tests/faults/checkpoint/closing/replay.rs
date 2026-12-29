//! The supervisor keeps the creation view and independently observes the
//! acknowledged watermark before allowing removal. No cursor is fabricated.

use ito_contracts::{Database, Host};
use ito_domain::Desired;
use ito_ports::{
    acceptance::{EngineService, Scope},
    store::StoreFailure,
    watch::{Retention, StatusKey},
};
use ito_runtime::{
    ServiceError::Storage,
    Watch,
    scheduler::Capacity,
    watch::{Cursor, View},
};
use std::{num::NonZeroU16, path::Path, time::Duration};

pub(super) fn view(host: &Host, scope: Scope) -> View {
    Watch::new(host.store.as_ref())
        .partition(scope, None)
        .expect("partition")
        .into_view(scope)
        .expect("view")
}

pub(super) fn watermark(db: &Database) -> u64 {
    db.reader()
        .query_row("SELECT high_water FROM event_cursor", [], |row| row.get(0))
        .expect("last acknowledged event")
}

pub(super) fn resume(
    db: &Database,
    path: &Path,
    client: ito_contracts::Client,
    expired: Cursor,
    mut local: View,
    position: u64,
) {
    let host = db.reopen_after_kill();
    assert!(!host.store.previously_clean());
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    let scope = client.scope;
    let queued = client.create(10, 10, 10);
    assert_eq!(host.service.receipt(scope, queued.command.id()), Ok(None));
    let watch = Watch::new(host.store.as_ref());
    let keep = Retention {
        seconds: u64::MAX,
        bytes: u64::MAX,
    };
    assert_eq!(
        watch
            .prune(host.history, keep)
            .expect("floor")
            .retained_after,
        1
    );
    assert_eq!(
        watch.subscribe(scope, expired, NonZeroU16::MIN).err(),
        Some(Storage(StoreFailure::CursorExpired))
    );
    // Rebuild exactly the old acknowledged projection from retained rows,
    // advancing one real cursor at a time up to the recorded watermark.
    let mut head = watch
        .subscribe(scope, local.cursor(), NonZeroU16::MIN)
        .expect("floor");
    while local.cursor().scanned() < position {
        let next = head
            .next_batch(scope, Duration::ZERO)
            .expect("scan")
            .expect("head");
        local.apply(next).expect("apply prefix");
        head.acknowledge(scope, local.cursor()).expect("ack prefix");
    }
    assert_eq!(local.cursor().scanned(), position);
    assert_eq!(local.rows()[0].desired, Desired::Paused);
    head.close();
    let mut stream = watch
        .subscribe(scope, local.cursor(), NonZeroU16::MAX)
        .expect("resume");
    assert!(stream.latest_batch(scope).expect("authorized").is_none());
    let old = &local.rows()[0];
    let prior = StatusKey {
        task: old.task,
        execution: host.snapshot(scope, old.task).execution().id,
        control_version: old.control_version,
        revision: old.revision,
    };
    assert_eq!(stream.visible_statuses(scope, &[prior]), Ok(Vec::new()));
    assert_eq!(stream.last_applied(), local.cursor());
    let tail = stream
        .next_batch(scope, Duration::ZERO)
        .expect("scan")
        .expect("lost stop");
    assert_eq!(tail.changes()[0].sequence.get(), position + 1);
    local.apply(tail).expect("stop");
    local.apply(tail).expect("duplicate stop");
    stream.acknowledge(scope, local.cursor()).expect("ack stop");
    assert_eq!(local, view(&host, scope));
    let removed = &local.rows()[0];
    assert_eq!(removed.desired, Desired::Removed);
    assert!(!removed.released);
    let root = ito_contracts::crash::register_after_kill(path, host.history.profile);
    let files = host.files(&root);
    assert_eq!(files.release(removed.task), Ok(true));
    assert_eq!(files.release(removed.task), Ok(false));
    let release = stream
        .next_batch(scope, Duration::ZERO)
        .expect("scan")
        .expect("release");
    assert_eq!(release.changes().len(), 1);
    local.apply(release).expect("released");
    assert!(local.rows()[0].released);
    assert_eq!(local, view(&host, scope));
    drop((stream, head));
    root.close();
    host.close();
}
