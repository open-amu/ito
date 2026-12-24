//! Watch the durable event stream with an independent fast consumer.
//! The slow stream advances once per ten committed changes, never by receipt.

use ito_contracts::Client;
use ito_runtime::{Watch, watch::Subscription};
use ito_sqlite::SqliteStore;
use std::{
    num::NonZeroU16,
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};

pub(super) struct Notifications {
    fast: Vec<Instant>,
    slow: usize,
    after: u64,
}

impl Notifications {
    pub(super) fn received(&self, sequence: u64) -> Instant {
        self.fast[usize::try_from(sequence - self.after - 1).expect("bounded sequence")]
    }

    pub(super) fn counts(&self) -> (usize, usize) {
        (self.fast.len(), self.slow)
    }
}

pub(super) struct Readers<'a> {
    client: Client,
    fast: Subscription<'a, SqliteStore>,
    slow: Subscription<'a, SqliteStore>,
}

impl<'a> Readers<'a> {
    pub(super) fn open(watch: &'a Watch<'_, SqliteStore>, client: Client, active: usize) -> Self {
        let scope = client.scope;
        let page = watch
            .partition(scope, None)
            .expect("first partition")
            .into_view(scope)
            .expect("baseline");
        assert!(page.rows().len() >= active);
        let fast = watch
            .subscribe(scope, page.cursor(), NonZeroU16::MAX)
            .expect("notifications");
        let slow = watch
            .subscribe(scope, page.cursor(), NonZeroU16::MIN)
            .expect("slow subscriber");
        Self { client, fast, slow }
    }

    pub(super) fn observe(mut self, done: Receiver<()>, offered: usize) -> Notifications {
        let scope = self.client.scope;
        let mut observed = Notifications {
            fast: Vec::with_capacity(2 * offered),
            slow: 0,
            after: self.fast.last_applied().scanned(),
        };
        loop {
            // A final empty scan must start after all command workers exit.
            let finished = !matches!(done.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty));
            let wait = if finished {
                Duration::ZERO
            } else {
                Duration::from_millis(20)
            };
            let Some(batch) = self.fast.next_batch(scope, wait).expect("live stream") else {
                if finished {
                    break;
                }
                continue;
            };
            let now = Instant::now();
            for event in batch.changes() {
                assert_eq!(
                    event.sequence.get(),
                    observed.after + observed.fast.len() as u64 + 1
                );
                observed.fast.push(now);
                assert!(observed.fast.len() <= 2 * offered);
            }
            let cursor = batch.cursor();
            self.fast.acknowledge(scope, cursor).expect("fast ack");
            while observed.slow < observed.fast.len() / 10 {
                let item = self
                    .slow
                    .next_batch(scope, Duration::ZERO)
                    .expect("slow read")
                    .expect("backlog");
                assert_eq!(item.changes().len(), 1);
                observed.slow += 1;
                assert_eq!(
                    item.cursor().scanned(),
                    observed.after + observed.slow as u64
                );
                let applied = item.cursor();
                self.slow.acknowledge(scope, applied).expect("slow ack");
            }
        }
        self.fast.close();
        self.slow.close();
        observed
    }
}
