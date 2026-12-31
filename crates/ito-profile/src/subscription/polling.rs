//! Progress can be ahead of replay. Never attach it to an earlier
//! revision or let an older event overwrite a newer status-only row.

use super::{ListUpdate, Poll, ProfileError, Runtime, Source, Stream, Subscription, TaskView};
use crate::{Projection, Scope, StoreFailure, status::Latest};
use ito_ports::watch::{SCAN_ROWS, STATUS_ROWS, VisibleStatus};
use std::time::{Duration, Instant};

const _: () = assert!(
    (SCAN_ROWS as usize + STATUS_ROWS) * size_of::<TaskView>()
        + SCAN_ROWS as usize * size_of::<crate::Projection>()
        + STATUS_ROWS
            * (size_of::<VisibleStatus>()
                + size_of::<ito_sqlite::TaskDetails>()
                + size_of::<(crate::TaskId, crate::ControlVersion, ito_domain::Revision)>())
        + 65536
        <= 1024 * 1024
);

impl Subscription {
    pub(super) fn poll(
        &self,
        stream: &mut Stream,
        timeout: Duration,
    ) -> Result<Option<ListUpdate>, ProfileError> {
        let live = self.shared.playback.has_sessions();
        let limit = if live {
            super::delivery::INTERVAL
        } else {
            Duration::from_secs(1)
        };
        let deadline = Instant::now() + timeout.min(limit);
        self.shared.call_until(deadline, || {
            if let Source::Following(runtime, stage) = &mut stream.source {
                let wait = |now| {
                    stream.delivery.wait(
                        deadline.saturating_duration_since(now),
                        live,
                        &self.shared.parking.recent(),
                        now,
                    )
                };
                let result = advance(runtime, stage, self.scope, wait)
                    .and_then(|()| self.changes(runtime, stage, &mut stream.delivery));
                if !expired(&result) {
                    return result;
                }
                stream.source = Source::Fresh(runtime.rebuild()?);
                stream.delivery.restart();
            }
            let result = self.full(stream);
            // Even with a zero wait we try one rebuild after expiration.
            // Continued pruning can refuse this attempt, never the grant.
            if expired(&result) {
                return Err(StoreFailure::Busy.into());
            }
            result.map(Some)
        })
    }

    fn full(&self, stream: &mut Stream) -> Result<ListUpdate, ProfileError> {
        let Source::Fresh(start) = &mut stream.source else {
            return Err(StoreFailure::Corrupt.into());
        };
        let (mut list, mut runtime) =
            start.snapshot(self.scope, TaskView::recorded, |row| &row.record)?;
        let mut delivery = stream.delivery.clone();
        let result = (|| {
            self.details(list.rows_mut())?;
            for row in list.rows_mut() {
                if let Some(cause) = self.shared.parking.waiting(&row.record) {
                    row.parked(cause);
                }
            }
            let through = runtime.last_applied().scanned();
            let samples = self.observations(&mut runtime, &mut delivery, through)?;
            let mut rows = list.finish(self.scope, &mut runtime)?;
            let now = Instant::now();
            for (record, sample) in samples {
                let index = rows
                    .binary_search_by_key(&record.task.get(), |row| row.record.task.get())
                    .map_err(|_| StoreFailure::Corrupt)?;
                apply(&mut rows[index], &record, sample, now)?;
                delivery.delivered(now);
            }
            Ok(ListUpdate::Full(rows))
        })();
        if matches!(
            result,
            Err(ProfileError::Storage(
                StoreFailure::Busy | StoreFailure::CursorExpired
            ))
        ) {
            stream.source = Source::Fresh(runtime.rebuild()?);
        } else {
            if result.is_ok() {
                stream.delivery = delivery;
            } else {
                runtime.close();
            }
            stream.source = Source::Following(runtime, Poll::Ready);
        }
        result
    }

    fn details(&self, rows: &mut [TaskView]) -> Result<(), ProfileError> {
        crate::status::details(&self.shared, self.scope, rows, || {
            self.shared.ensure_open()?;
            if matches!(
                *self.access.lock().map_err(|_| ProfileError::Thread)?,
                super::Access::Cancelled(_)
            ) {
                return Err(ProfileError::Cancelled);
            }
            Ok(())
        })
    }

    fn changes(
        &self,
        runtime: &mut Runtime,
        stage: &mut Poll,
        delivery: &mut super::Delivery,
    ) -> Result<Option<ListUpdate>, ProfileError> {
        let batch = match stage {
            Poll::Queued => Some(
                runtime
                    .latest_batch(self.scope)?
                    .ok_or(StoreFailure::Corrupt)?
                    .clone(),
            ),
            Poll::Ready => None,
            Poll::Delivered(_) => return Err(StoreFailure::Corrupt.into()),
        };
        let changes = batch.as_ref().map_or(&[][..], |batch| batch.changes());
        let mut rows = Vec::with_capacity(changes.len() + STATUS_ROWS);
        rows.extend(changes.iter().cloned().map(TaskView::recorded));
        let through = batch
            .as_ref()
            .map_or(runtime.last_applied(), |batch| batch.cursor());
        let mut next = delivery.clone();
        let samples = self.observations(runtime, &mut next, through.scanned())?;
        let now = Instant::now();
        for (record, sample) in samples {
            if let Some(row) = rows
                .iter_mut()
                .rev()
                .find(|row| row.record.task == record.task)
            {
                apply(row, &record, sample, now)?;
            } else {
                rows.push(TaskView {
                    title: None,
                    record,
                    status: sample.at(now),
                });
            }
            next.delivered(now);
        }
        self.details(&mut rows)?;
        *delivery = next;
        if batch.is_some() {
            *stage = Poll::Delivered(through);
        }
        Ok((!rows.is_empty()).then_some(ListUpdate::Changed(rows)))
    }
}

fn apply(
    row: &mut TaskView,
    record: &Projection,
    sample: Latest,
    now: Instant,
) -> Result<(), ProfileError> {
    if &row.record != record {
        return Err(StoreFailure::Corrupt.into());
    }
    let mut current = sample.at(now);
    current.sharing.merge(row.status.sharing);
    row.status = current;
    Ok(())
}

pub(super) fn advance(
    runtime: &mut Runtime,
    stage: &mut Poll,
    scope: Scope,
    wait: impl FnOnce(Instant) -> Duration,
) -> Result<(), ProfileError> {
    match stage {
        Poll::Queued => return Ok(()),
        Poll::Delivered(cursor) => {
            runtime.acknowledge(scope, *cursor)?;
            *stage = Poll::Ready;
        }
        Poll::Ready => {}
    }
    if runtime.poll_batch(scope, wait(Instant::now()))? {
        *stage = Poll::Queued;
    }
    Ok(())
}

fn expired<T>(result: &Result<T, ProfileError>) -> bool {
    matches!(
        result,
        Err(ProfileError::Storage(StoreFailure::CursorExpired))
    )
}
