//! Keep one sample per selection. Rate deltas never span a replacement
//! writer or selection and never include bytes read to check a file.

use super::*;
use ito_domain::{ControlVersion, ExecutionId, SelectionKey};
use ito_ports::sharing::SharingReply;
use ito_runtime::{PickerSample, VerifiedBytes};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Flow {
    binding: Binding,
    selection: SelectionKey,
    intent: ControlVersion,
    pub(crate) at: Instant,
    pub(crate) sample: PickerSample,
    received: u64,
    sent: u64,
    peers: Option<u32>,
}

impl Flow {
    // The same control version can span a seal. Conversely, pause and
    // resume may change intent without replacing the installed selection.
    fn applies(&self, task: &Task) -> bool {
        !task.rechecking()
            && task
                .check_capture(self.binding, self.selection, false)
                .is_ok()
    }

    pub(crate) fn current(&self, task: &Task) -> bool {
        self.intent == task.control_version() && self.applies(task)
    }

    pub(crate) fn verified(&self, task: &Task) -> Option<VerifiedBytes> {
        (self.sample.serial == task.checkpoint_serial() && self.applies(task))
            .then(|| self.sample.progress.into())
    }

    pub(crate) fn traffic(&self) -> crate::Traffic {
        crate::Traffic {
            downloaded_bytes: self.sample.downloaded_bytes,
            uploaded_bytes: self.sample.uploaded_bytes,
            download_bytes_per_second: self.received,
            upload_bytes_per_second: self.sent,
            peers: self.peers,
        }
    }

    pub(super) fn next(
        task: &Task,
        binding: Binding,
        previous: Option<&Self>,
        at: Instant,
        sample: PickerSample,
        peers: Option<u32>,
    ) -> Result<Self, StoreFailure> {
        let selection = task.confirmed_selection().ok_or(StoreFailure::StalePlan)?;
        let previous = previous.filter(|flow| flow.current(task));
        let rate = |counter: fn(&PickerSample) -> u64| {
            let Some(before) = previous else { return 0 };
            let elapsed = at.saturating_duration_since(before.at).as_nanos();
            let bytes = counter(&sample).saturating_sub(counter(&before.sample));
            let speed = (u128::from(bytes) * 1_000_000_000)
                .checked_div(elapsed)
                .unwrap_or(0);
            u64::try_from(speed).unwrap_or(u64::MAX)
        };
        Ok(Self {
            binding,
            selection,
            intent: task.control_version(),
            at,
            sample,
            peers,
            received: rate(|s| s.downloaded_bytes),
            sent: rate(|s| s.uploaded_bytes),
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Observation {
    pub(crate) execution: ExecutionId,
    pub(crate) flow: Option<Arc<Flow>>,
    pub(crate) checking: Option<VerifiedBytes>,
    pub(crate) sharing: bool,
    pub(crate) pending: bool,
}

impl SessionWorker<'_> {
    // A pause can precede its seal. Retain the newer byte count, while
    // always dropping a replaced writer, choice or superseded result.
    pub(super) fn retain_sample(&mut self, task: &Task) {
        self.flow = self
            .flow
            .take()
            .filter(|flow| flow.current(task) || flow.verified(task).is_some());
    }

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
            flow: self.flow.clone().filter(|flow| flow.applies(task)),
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
        pub(crate) fn transferring(task: &Task, binding: Binding, at: Instant) -> Self {
            Self {
                execution: task.execution().id,
                flow: Some(Arc::new(Flow {
                    binding,
                    intent: task.control_version(),
                    selection: task.confirmed_selection().expect("selection"),
                    at,
                    sample: PickerSample {
                        serial: task.checkpoint_serial(),
                        ..initial()
                    },
                    received: 1024,
                    sent: 64,
                    peers: Some(2),
                })),
                checking: None,
                sharing: false,
                pending: false,
            }
        }
    }

    fn initial() -> PickerSample {
        PickerSample {
            progress: ito_domain::SelectionProgress::new(Completion::Incomplete, 0, 1)
                .expect("initial"),
            serial: None,
            downloaded_bytes: 8192,
            uploaded_bytes: 128,
            needs_recheck: false,
        }
    }

    #[test]
    fn rates_use_elapsed_time_and_never_count_the_initial_baseline() {
        let (_, task, binding) = crate::fixture::confirmed(1);
        let t = Instant::now();
        let sample = initial();
        let first = Flow::next(&task, binding, None, t, sample, None).expect("first");
        assert_eq!((first.received, first.sent), (0, 0));
        let current = PickerSample {
            downloaded_bytes: 8448,
            uploaded_bytes: 160,
            ..sample
        };
        let next = Flow::next(
            &task,
            binding,
            Some(&first),
            t + Duration::from_millis(250),
            current,
            Some(2),
        )
        .expect("next");
        assert_eq!((next.received, next.sent), (1024, 128));
        let later = Flow::next(
            &task,
            binding,
            Some(&next),
            t + Duration::from_secs(1),
            current,
            None,
        )
        .expect("later");
        assert_eq!((later.received, later.sent), (0, 0));
    }
}
