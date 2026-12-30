//! A later page can include an edit that an earlier page missed. Replay
//! through the last page, including creations below a prior split point.

use super::{
    Cursor, Filter, ListRows, NonZeroU16, Projection, Reservation, ServiceError, Slot,
    StoreFailure, WatchStore,
};
use crate::watch::snapshot::check_age;
use ito_ports::watch::{Capacity, PAGE_ROWS, SCAN_ROWS, SNAPSHOT_BYTES, SNAPSHOTS, TaskRange};

// The reserved stream has no queued changes while building its list.
// Spend its credit on one input page or one scan, never both at once.
const _: () = assert!(PAGE_ROWS as usize * size_of::<Projection>() + 65536 <= 1024 * 1024);

struct Rows<'a, T> {
    output: Vec<T>,
    credits: Vec<Slot>,
    capacity: &'a Capacity,
    project: fn(Projection) -> T,
    record: fn(&T) -> &Projection,
}

impl<T> Rows<'_, T> {
    // Never wait with a partial set of credits. A failed attempt drops
    // the output before giving every credit back to competing snapshots.
    fn reserve(&mut self, additional: usize) -> Result<(), StoreFailure> {
        let width = size_of::<T>().max(size_of::<Projection>());
        let count = self
            .output
            .len()
            .checked_add(additional)
            .ok_or(StoreFailure::OutOfRange)?;
        let bytes = count.checked_mul(width).ok_or(StoreFailure::OutOfRange)?;
        let needed = bytes.div_ceil(SNAPSHOT_BYTES).max(1);
        if needed > SNAPSHOTS {
            return Err(StoreFailure::QuotaExceeded);
        }
        while self.credits.len() < needed {
            self.credits.push(self.capacity.snapshot()?);
        }
        if count > self.output.capacity() {
            let target = count
                .next_power_of_two()
                .min(needed * SNAPSHOT_BYTES / width);
            self.output
                .try_reserve_exact(target - self.output.len())
                .map_err(|_| StoreFailure::QuotaExceeded)?;
        }
        Ok(())
    }

    fn apply(&mut self, change: Projection) -> Result<(), StoreFailure> {
        let found = self
            .output
            .binary_search_by_key(&change.task.get(), |row| (self.record)(row).task.get());
        match found {
            Ok(index) => {
                if (self.record)(&self.output[index]).revision.get() < change.revision.get() {
                    self.output[index] = (self.project)(change);
                }
            }
            Err(index) => {
                self.reserve(1)?;
                self.output.insert(index, (self.project)(change));
            }
        }
        Ok(())
    }
}

impl<S: WatchStore> Reservation<'_, S> {
    pub(super) fn materialize<T>(
        &self,
        project: fn(Projection) -> T,
        record: fn(&T) -> &Projection,
    ) -> Result<ListRows<T>, ServiceError> {
        let mut rows = Rows {
            output: Vec::new(),
            credits: Vec::with_capacity(SNAPSHOTS),
            capacity: self.store.watch_capacity(),
            project,
            record,
        };
        rows.reserve(0)?;
        let (mut start, end) = match self.filter {
            Filter::All | Filter::Task(_) => (None, None),
            Filter::Range(range) => (Some(range.start()), range.end()),
        };
        let mut first = None;
        let last = loop {
            self.check()?;
            let (page, next) = match self.filter {
                Filter::Task(_) => (self.store.snapshot(self.scope, self.filter)?, None),
                Filter::All | Filter::Range(_) => self.store.partition(
                    self.scope,
                    TaskRange::new(start, end).ok_or(StoreFailure::Corrupt)?,
                )?,
            };
            self.check()?;
            if page.rows.len() > usize::from(PAGE_ROWS)
                || next.is_some_and(|end| start.is_some_and(|lower| end.get() <= lower.get()))
            {
                return Err(StoreFailure::Corrupt.into());
            }
            first.get_or_insert((page.high_water, page.issued_at));
            if next.is_some_and(|boundary| !self.filter.includes(boundary))
                || page.rows.iter().any(|row| !self.filter.includes(row.task))
            {
                return Err(StoreFailure::Corrupt.into());
            }
            rows.reserve(page.rows.len())?;
            rows.output.extend(page.rows.into_iter().map(project));
            if next.is_none() {
                break page.high_water;
            }
            start = next;
        };
        let (mut after, issued_at) = first.ok_or(StoreFailure::Corrupt)?;
        if after > last {
            return Err(StoreFailure::Corrupt.into());
        }
        while after < last {
            self.check()?;
            let left = (last - after).min(u64::from(SCAN_ROWS));
            let limit = NonZeroU16::new(u16::try_from(left).map_err(|_| StoreFailure::OutOfRange)?)
                .ok_or(StoreFailure::Corrupt)?;
            let batch = self.store.scan(self.scope, self.filter, after, limit)?;
            if batch.scanned <= after || batch.scanned > last {
                return Err(StoreFailure::Corrupt.into());
            }
            for change in batch.changes {
                rows.apply(change)?;
            }
            after = batch.scanned;
        }
        self.check()?;
        let now = self.store.validate_cursor(self.scope, last)?;
        check_age(issued_at, now)?;
        Ok(ListRows {
            rows: rows.output,
            issued_at,
            cursor: Cursor::new(self.scope, self.filter, last),
            cancelled: self.cancelled.clone(),
            _credits: rows.credits,
        })
    }
}

#[cfg(test)]
mod tests;
