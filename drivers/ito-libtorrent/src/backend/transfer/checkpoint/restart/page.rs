//! Commit only complete verdicts. A failed audit leaves the whole run at
//! its starting position, even if another run settled earlier this turn.

use super::super::{RecheckPage, RecheckScan, RecheckStop, Selection};
use super::{DiskWaiter, Duration, Instant, Live, ManagedWrite, StoreFailure, Submission, failure};

const TURN: Duration = Duration::from_millis(10);

struct Verdict {
    last: u32,
    missing: u64,
}

impl<W: ManagedWrite> Live<W> {
    pub(in crate::backend::transfer::checkpoint) fn scan(
        &mut self,
        choice: &Selection,
        scan: &RecheckScan,
    ) -> Result<RecheckPage, StoreFailure> {
        let deadline = Instant::now() + scan.budget.min(TURN);
        if scan.candidates.len() as u64 != self.layout.piece_count() {
            return Err(StoreFailure::OutOfRange);
        }
        let mut index = scan.candidate(scan.start).ok_or(StoreFailure::OutOfRange)?;
        let mut waiter = self
            .native
            .disk_waiter()
            .map_err(|error| failure(error.into()))?;
        let mut page = RecheckPage {
            next: scan.start,
            missing_bytes: 0,
            stop: RecheckStop::Turn,
        };
        loop {
            match self.verdict(index, choice, scan, &mut waiter, deadline) {
                Ok(Some(Verdict { last, missing })) => {
                    // Both bounds follow from the installed manifest.
                    page.next = last.checked_add(1).ok_or(StoreFailure::OutOfRange)?;
                    if scan.priority.is_some() && index > self.restart.cursor.start {
                        self.restart.cursor.settle_priority(index..page.next)?;
                    } else {
                        self.restart.cursor.start = page.next;
                    }
                    self.restart.cursor.pending = None;
                    page.missing_bytes = page
                        .missing_bytes
                        .checked_add(missing)
                        .ok_or(StoreFailure::OutOfRange)?;
                    if missing == 0 {
                        let verified = &mut self.restart.verified;
                        if verified.is_empty() {
                            verified.resize(scan.candidates.len().div_ceil(64), 0);
                        }
                        verified[last as usize / 64] |= 1 << (last % 64);
                    }
                    self.restart.submission = Submission::Settled {
                        index: last,
                        missing: missing != 0,
                    };
                }
                Ok(None) => {
                    page.next = index;
                    page.stop = RecheckStop::Pending;
                    break;
                }
                Err(error) if page.next == scan.start => return Err(error),
                Err(error) => {
                    page.next = index;
                    page.stop = RecheckStop::Refused(error);
                    break;
                }
            }
            if Instant::now() >= deadline {
                break;
            }
            let Some(next) = scan.candidate(page.next) else {
                break;
            };
            index = next;
        }
        Ok(page)
    }

    fn verdict(
        &mut self,
        index: u32,
        choice: &Selection,
        scan: &RecheckScan,
        waiter: &mut DiskWaiter,
        deadline: Instant,
    ) -> Result<Option<Verdict>, StoreFailure> {
        let single = |verified| {
            Ok(Some(Verdict {
                last: index,
                missing: if verified {
                    0
                } else {
                    logical_bytes(choice, index)?
                },
            }))
        };
        // Omitting the priority fence on a late poll or replay must not
        // move the normal prefix past unchecked earlier candidates.
        if scan.priority.is_none()
            && (self.restart.cursor.prioritized(index)
                || (self.restart.cursor.pending == Some(index)
                    && index > self.restart.cursor.start))
        {
            return Err(StoreFailure::StalePlan);
        }
        match self.restart.submission {
            Submission::Retired => return Err(StoreFailure::StalePlan),
            Submission::Hashing(previous) | Submission::Cleared(previous) => {
                if previous != index {
                    return Err(StoreFailure::StalePlan);
                }
            }
            Submission::Settled {
                index: last,
                missing,
            } if index == last => {
                self.inspect_selection(true)?;
                return single(!missing);
            }
            Submission::Fresh | Submission::Settled { .. } => {
                if index < self.restart.cursor.start || self.restart.cursor.prioritized(index) {
                    return Err(StoreFailure::StalePlan);
                }
                if !self.inspect_selection(true)?.idle {
                    return Err(StoreFailure::Busy);
                }
                if self.disk.candidate_ends_early(index)? {
                    return self.absent_run(choice, scan, index, deadline).map(Some);
                }
                if !self.submit_candidate(index)? {
                    return single(false);
                }
                if scan.priority.is_none() {
                    self.restart.cursor.start = index;
                }
                self.restart.cursor.pending = Some(index);
                if Instant::now() >= deadline {
                    return Ok(None);
                }
            }
        }
        match self.poll_hash(index, waiter, deadline)? {
            Some(verified) => single(verified),
            None => Ok(None),
        }
    }

    fn absent_run(
        &self,
        choice: &Selection,
        scan: &RecheckScan,
        first: u32,
        deadline: Instant,
    ) -> Result<Verdict, StoreFailure> {
        let mut last = first;
        let mut missing = logical_bytes(choice, first)?;
        while Instant::now() < deadline {
            let next = last.checked_add(1).ok_or(StoreFailure::OutOfRange)?;
            if scan.priority.is_some_and(|end| next >= end)
                || self.restart.cursor.prioritized(next)
                || scan.candidates.get(next as usize) != Some(&true)
                || !self.disk.candidate_ends_early(next)?
            {
                break;
            }
            missing = missing
                .checked_add(logical_bytes(choice, next)?)
                .ok_or(StoreFailure::OutOfRange)?;
            last = next;
        }
        self.disk.check_pins()?;
        Ok(Verdict { last, missing })
    }
}

fn logical_bytes(choice: &Selection, index: u32) -> Result<u64, StoreFailure> {
    choice
        .logical_bytes(index)
        .map_err(|_| StoreFailure::OutOfRange)
}
