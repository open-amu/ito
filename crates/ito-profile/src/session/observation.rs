//! Keep one sample per selection. Rate deltas never span a replacement
//! writer or selection and never include bytes read to check a file.

use super::*;
use ito_domain::{ControlVersion, ExecutionId, NetworkVersion, SelectionKey};
use ito_ports::sharing::SharingReply;
use ito_runtime::{PickerSample, VerifiedBytes};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Peers {
    pub(super) count: u32,
    pub(super) pex: Option<NetworkVersion>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Flow {
    binding: Binding,
    selection: SelectionKey,
    intent: ControlVersion,
    pub(crate) at: Instant,
    pub(crate) sample: PickerSample,
    received: u64,
    sent: u64,
    peers: Option<Peers>,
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

    pub(crate) fn negotiated(&self, review: crate::EffectiveNetwork) -> bool {
        self.peers.and_then(|peers| peers.pex) == Some(review.network_version())
    }

    pub(crate) fn traffic(&self) -> crate::Traffic {
        crate::Traffic {
            download_bytes_per_second: self.received,
            upload_bytes_per_second: self.sent,
            peers: self.peers.map(|peers| peers.count),
        }
    }

    pub(super) fn next(
        task: &Task,
        binding: Binding,
        previous: Option<&Self>,
        at: Instant,
        sample: PickerSample,
        peers: Option<Peers>,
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
            peers,
            received: rate(|s| s.totals.downloaded_bytes()),
            sent: rate(|s| s.totals.uploaded_bytes()),
            sample,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Observation {
    pub(crate) execution: ExecutionId,
    pub(crate) network: Option<crate::EffectiveNetwork>,
    pub(crate) listening: crate::Listening,
    pub(crate) families: Option<ito_ports::network::PeerFamilies>,
    pub(crate) flow: Option<Arc<Flow>>,
    pub(crate) checking: Option<VerifiedBytes>,
    pub(crate) sharing: bool,
    pub(crate) pending: bool,
}

impl Observation {
    // One check for the total and every file derived from this picker.
    pub(crate) fn sample(&self, task: &Task) -> Option<&PickerSample> {
        if self.execution != task.execution().id {
            return None;
        }
        let flow = self.flow.as_ref()?;
        flow.verified(task)?;
        Some(&flow.sample)
    }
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
            network: None,
            listening: crate::Listening::Off,
            families: None,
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
        pub(crate) fn negotiated(&mut self, version: NetworkVersion) {
            let flow = Arc::make_mut(self.flow.as_mut().expect("sample"));
            flow.peers.as_mut().expect("peers").pex = Some(version);
        }

        pub(crate) fn transferring(task: &Task, binding: Binding, at: Instant) -> Self {
            Self {
                execution: task.execution().id,
                network: None,
                listening: crate::Listening::Off,
                families: None,
                flow: Some(Arc::new(Flow {
                    binding,
                    intent: task.control_version(),
                    selection: task.confirmed_selection().expect("selection"),
                    at,
                    sample: PickerSample {
                        serial: task.checkpoint_serial(),
                        ..initial(binding)
                    },
                    received: 1024,
                    sent: 64,
                    peers: Some(Peers {
                        count: 2,
                        pex: None,
                    }),
                })),
                checking: None,
                sharing: false,
                pending: false,
            }
        }
    }

    fn totals(binding: Binding, received: u64, sent: u64) -> crate::SharingTotals {
        ito_domain::SharingStats::rebuild(
            ito_domain::SharingSample {
                binding,
                monotonic_ms: 16,
                downloaded_bytes: received,
                uploaded_bytes: sent,
            },
            received,
            sent,
            0,
            Default::default(),
        )
        .expect("sample")
        .totals()
    }

    fn initial(binding: Binding) -> PickerSample {
        PickerSample {
            progress: ito_domain::SelectionProgress::new(Completion::Incomplete, 0, 1)
                .expect("initial"),
            files: [ito_domain::FileProgress {
                file_id: ito_domain::FileId::new(1).expect("file"),
                verified_bytes: Some(0),
            }]
            .into(),
            serial: None,
            totals: totals(binding, 8192, 128),
            needs_recheck: false,
        }
    }

    #[test]
    fn a_pause_retains_file_counts_only_until_a_new_seal_or_removal() {
        let (pending, task, binding) = crate::fixture::confirmed(1);
        let task_id = task.execution().task;
        let reports = crate::coordinator::Parking::default();
        let current = Observation::transferring(&task, binding, Instant::now());
        let live = Report::Live(Hold::default(), RouteFact::Active(None), current);
        assert_eq!(live.file_progress(&pending), None);
        assert_eq!(live.file_progress(&task), Some(initial(binding).files));
        reports.set(&task, live.clone());
        let pause = task.pause(task_id, task.control_version()).expect("pause");
        let retained = reports.get(&pause);
        assert_eq!(retained.file_progress(&pause), Some(initial(binding).files));
        let sealed = pause
            .observed_pause(binding, true)
            .expect("paused")
            .checkpoint(
                binding,
                pause.confirmed_selection().expect("selection"),
                ito_domain::CheckpointSerial::new(1).expect("first"),
                ito_domain::SelectionProgress::new(Completion::AllVerified, 1, 1).expect("sealed"),
            )
            .expect("new seal");
        let removed = task
            .remove(task_id, task.control_version())
            .expect("remove")
            .0;
        for report in [live, retained] {
            assert_eq!(report.file_progress(&sealed), None);
            assert_eq!(report.file_progress(&removed), None);
        }
    }

    #[test]
    fn rates_use_elapsed_time_and_never_count_the_initial_baseline() {
        let (_, task, binding) = crate::fixture::confirmed(1);
        let t = Instant::now();
        let first = Flow::next(&task, binding, None, t, initial(binding), None).expect("first");
        assert_eq!((first.received, first.sent), (0, 0));
        let current = PickerSample {
            totals: totals(binding, 8448, 160),
            ..initial(binding)
        };
        let next = Flow::next(
            &task,
            binding,
            Some(&first),
            t + Duration::from_millis(250),
            current.clone(),
            Some(Peers {
                count: 2,
                pex: None,
            }),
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
