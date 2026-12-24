//! A surviving cursor must replay every intent. An expired one must
//! rebuild a complete snapshot before it can observe anything else.

use super::BATCH;
use ito_contracts::{Client, Host};
use ito_ports::{
    acceptance::Receipt,
    store::StoreFailure,
    watch::{EVENT_BYTES, Filter, Projection, Retention},
};
use ito_runtime::{
    ServiceError, Watch,
    watch::{Subscription, View},
};
use ito_sqlite::SqliteStore;
use std::{num::NonZeroU16, time::Duration};

pub(super) fn trim(
    host: &Host,
    watch: &Watch<'_, SqliteStore>,
    client: Client,
    stream: &mut Subscription<'_, SqliteStore>,
    view: &mut View,
) {
    let prior = view.cursor();
    let policy = Retention {
        bytes: EVENT_BYTES,
        seconds: u64::MAX,
    };
    let cutoff = loop {
        let pass = watch.prune(host.history, policy).expect("prune suffix");
        if !pass.more {
            break pass.retained_after;
        }
    };
    assert!(cutoff > prior.scanned());
    let expired = Some(ServiceError::Storage(StoreFailure::CursorExpired));
    assert_eq!(
        stream.next_batch(client.scope, Duration::ZERO).err(),
        expired
    );
    assert_eq!(stream.last_applied(), prior);
    assert_eq!(
        watch.subscribe(client.scope, prior, NonZeroU16::MIN).err(),
        expired
    );
    *view = watch
        .snapshot(client.scope, Filter::All)
        .expect("rebuild")
        .into_view(client.scope)
        .expect("fresh cursor");
}

pub(super) fn retained(
    client: Client,
    receipts: &[Receipt],
    stream: &mut Subscription<'_, SqliteStore>,
    view: &mut View,
) -> usize {
    let mut index = 0;
    let mut peak = 0;
    while let Some(batch) = stream
        .next_batch(client.scope, Duration::ZERO)
        .expect("retained changes")
    {
        assert!(!batch.changes().is_empty() && batch.changes().len() <= usize::from(BATCH));
        peak = peak.max(batch.changes().len());
        for change in batch.changes() {
            let expected = receipts[index];
            assert_eq!(change.sequence, expected.sequence);
            assert_eq!(change.task, expected.task);
            assert_eq!(change.control_version, expected.control_version);
            assert_eq!(change.revision, expected.revision);
            index += 1;
        }
        view.apply(batch).expect("advance contiguous replica");
        stream
            .acknowledge(client.scope, view.cursor())
            .expect("ack");
    }
    assert_eq!(index, receipts.len());
    peak
}

pub(super) fn verify(
    host: &Host,
    client: Client,
    watch: &Watch<'_, SqliteStore>,
    view: &View,
    receipts: &[Receipt],
) {
    let last = receipts.last().expect("commands issued");
    assert_eq!(view.cursor().scanned(), last.sequence.get());
    assert_eq!(view.rows().len(), crate::TASKS);
    for row in view.rows() {
        let expected = receipts
            .iter()
            .rev()
            .find(|event| event.task == row.task)
            .expect("task receipt");
        let task = host.snapshot(client.scope, row.task);
        assert_eq!(*row, Projection::from_task(&task, expected.sequence));
    }
    let mut stream = watch
        .subscribe(client.scope, view.cursor(), NonZeroU16::MAX)
        .expect("reconnect");
    assert!(
        stream
            .next_batch(client.scope, Duration::ZERO)
            .expect("caught up")
            .is_none()
    );
    stream.close();
}
