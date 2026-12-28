//! Keep one sample per selection. Rate deltas never span a replacement
//! writer or selection and never include bytes read to check a file.

use super::*;
use ito_domain::ExecutionId;
use ito_ports::sharing::SharingReply;
use ito_runtime::{PickerSample, VerifiedBytes};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Flow {
    pub(crate) at: Instant,
    pub(crate) sample: PickerSample,
    pub(crate) received: u64,
    pub(crate) sent: u64,
    pub(crate) peers: Option<u32>,
}

impl Flow {
    pub(super) fn next(
        previous: Option<Self>,
        at: Instant,
        sample: PickerSample,
        peers: Option<u32>,
    ) -> Self {
        let rate = |counter: fn(&PickerSample) -> u64| {
            let Some(before) = previous else { return 0 };
            let elapsed = at.saturating_duration_since(before.at).as_nanos();
            let bytes = counter(&sample).saturating_sub(counter(&before.sample));
            let speed = (u128::from(bytes) * 1_000_000_000)
                .checked_div(elapsed)
                .unwrap_or(0);
            u64::try_from(speed).unwrap_or(u64::MAX)
        };
        Self {
            at,
            sample,
            peers,
            received: rate(|s| s.downloaded_bytes),
            sent: rate(|s| s.uploaded_bytes),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Observation {
    pub(crate) execution: ExecutionId,
    pub(crate) flow: Option<Flow>,
    pub(crate) checking: Option<VerifiedBytes>,
    pub(crate) sharing: bool,
    pub(crate) pending: bool,
}

impl SessionWorker<'_> {
    pub(super) fn observation(&self, task: &Task, pending: bool) -> Observation {
        let checking = self
            .checkpoints
            .recheck_progress()
            .filter(|progress| task.rechecking() && task.writers().contains(progress.binding))
            .map(|progress| VerifiedBytes {
                bytes: progress.checked_bytes,
                wanted: progress.wanted_bytes,
            });
        Observation {
            execution: task.execution().id,
            flow: self.flow.filter(|_| {
                !task.rechecking()
                    && matches!(task.selection(), Some(SelectionStatus::Confirmed(_)))
            }),
            checking,
            sharing: self.sharing == Some(SharingReply::Active),
            pending: pending || self.inspection.is_some(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Observation {
        pub(crate) fn transferring(execution: ExecutionId, at: Instant) -> Self {
            Self {
                execution,
                flow: Some(Flow {
                    at,
                    sample: initial(),
                    received: 1024,
                    sent: 64,
                    peers: Some(2),
                }),
                checking: None,
                sharing: false,
                pending: false,
            }
        }
    }

    fn initial() -> PickerSample {
        PickerSample {
            completion: Completion::Incomplete,
            verified: VerifiedBytes {
                bytes: 0,
                wanted: 1,
            },
            downloaded_bytes: 8192,
            uploaded_bytes: 128,
            needs_recheck: false,
        }
    }

    #[test]
    fn rates_use_elapsed_time_and_never_count_the_initial_baseline() {
        let t = Instant::now();
        let sample = initial();
        let first = Flow::next(None, t, sample, None);
        assert_eq!((first.received, first.sent), (0, 0));
        let current = PickerSample {
            downloaded_bytes: 8448,
            uploaded_bytes: 160,
            ..sample
        };
        let next = Flow::next(
            Some(first),
            t + Duration::from_millis(250),
            current,
            Some(2),
        );
        assert_eq!((next.received, next.sent), (1024, 128));
        let later = Flow::next(Some(next), t + Duration::from_secs(1), current, None);
        assert_eq!((later.received, later.sent), (0, 0));
    }
}
