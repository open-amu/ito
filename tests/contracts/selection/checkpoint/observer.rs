//! Deliver one deterministic observation, allowing a command between the
//! live picker check and storage without scheduling a second driver call.
use super::{Binding, Selection, StoreFailure, Trial, choice, file};
use ito_domain::{CreateAttempt, Download, Session};
use ito_fs::WriteHandle;
use ito_ports::{
    checkpoint::{Capture, CheckpointDriver, DriverFormat, RecheckPage, RecheckScan},
    delivery::{CreateDriver, CreateEvidence, InventoryRetry},
    files::{ManagedDriver, Manifest},
    session::DriverSession,
    store::History,
};

use std::cell::Cell;

pub(super) struct Observer<'a> {
    pub(super) trial: &'a Trial,
    pub(super) sharing: super::sharing::Probe,
    binding: Binding,
    session: Session,
    format: DriverFormat,
    reported: Option<DriverFormat>,
    before_reply: Cell<Option<fn(&Trial)>>,
    pub(super) before_fence: Cell<Option<fn(&Self)>>,
    calls: Cell<u32>,
    pub(super) downloaded: Cell<u64>,
    pub(super) failure: Cell<Option<StoreFailure>>,
}

impl<'a> Observer<'a> {
    pub(super) fn for_session(trial: &'a Trial, session: Session) -> Self {
        Self {
            session,
            ..Self::new(trial)
        }
    }

    pub(super) fn mislabeled(trial: &'a Trial) -> Self {
        Self {
            reported: Some(DriverFormat::new("other/1").expect("different dialect")),
            ..Self::new(trial)
        }
    }

    pub(super) fn changed_format(trial: &'a Trial) -> Self {
        Self {
            format: DriverFormat::new("test/2").expect("new format"),
            ..Self::new(trial)
        }
    }

    pub(super) fn intercept(&self, callback: fn(&Trial)) {
        self.before_reply.set(Some(callback));
    }

    pub(super) fn calls(&self) -> u32 {
        self.calls.get()
    }

    pub(super) fn new(trial: &'a Trial) -> Self {
        Self::for_binding(trial, trial.binding)
    }

    pub(super) fn for_binding(trial: &'a Trial, binding: Binding) -> Self {
        Self {
            trial,
            sharing: super::sharing::Probe::default(),
            binding,
            session: binding.attempt.execution.session,
            format: DriverFormat::new("test/1").expect("format"),
            reported: None,
            before_reply: Cell::default(),
            before_fence: Cell::default(),
            calls: Cell::default(),
            downloaded: Cell::new(5),
            failure: Cell::default(),
        }
    }
}

impl DriverSession for Observer<'_> {
    fn session(&self) -> Session {
        self.session
    }
}

impl CheckpointDriver for Observer<'_> {
    fn format(&self) -> &DriverFormat {
        &self.format
    }
    fn capture(
        &self,
        history: History,
        binding: Binding,
        selection: &Selection,
        flush: bool,
    ) -> Result<Capture, StoreFailure> {
        assert_eq!(history, self.trial.host.history);
        assert_eq!(binding, self.binding);
        assert_eq!(selection, &choice(&[file(7)]));
        assert_eq!(
            self.trial
                .host
                .snapshot(self.trial.client.scope, binding.attempt.execution.task)
                .writers()
                .binding_paused(binding),
            Some(flush)
        );
        self.calls.set(self.calls.get() + 1);
        if let Some(callback) = self.before_reply.take() {
            callback(self.trial);
        }
        Ok(Capture {
            format: self.reported.as_ref().unwrap_or(&self.format).clone(),
            verified: self
                .sharing
                .verified
                .get()
                .unwrap_or([false, true, true])
                .to_vec(),
            downloaded_bytes: self.downloaded.get(),
            uploaded_bytes: self.sharing.uploaded.get(),
            active_ms: self.sharing.active_ms.get(),
            needs_recheck: self.sharing.suspect.get(),
        })
    }
    fn capture_running(
        &self,
        history: History,
        binding: Binding,
        selection: &Selection,
    ) -> Result<Capture, StoreFailure> {
        if let Some(callback) = self.before_fence.take() {
            callback(self);
        }
        let sample = self.capture(history, binding, selection, false)?;
        match self.failure.take() {
            Some(error) => Err(error),
            None => Ok(sample),
        }
    }

    fn restart_cursor(
        &self,
        _: History,
        _: Binding,
        _: &Selection,
    ) -> Result<ito_ports::checkpoint::RecheckCursor, StoreFailure> {
        panic!("no restart authorized")
    }
    fn recheck(
        &self,
        _: History,
        _: Binding,
        _: &Selection,
        _: &RecheckScan,
    ) -> Result<RecheckPage, StoreFailure> {
        panic!("no restart authorized")
    }
}

impl CreateDriver for Observer<'_> {
    fn create(&self, _: CreateAttempt, _: Download) -> CreateEvidence {
        panic!("no create allowed")
    }
    fn inventory(&self, _: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
        panic!("no inventory")
    }
}

impl ManagedDriver<WriteHandle> for Observer<'_> {
    fn content_id(&self) -> Option<ito_ports::sources::ContentId> {
        None
    }

    fn create_files(
        &self,
        _: CreateAttempt,
        _: Download,
        _: &Manifest,
        _: WriteHandle,
    ) -> CreateEvidence {
        panic!("an unauthorized restart must never receive a grant")
    }
}
