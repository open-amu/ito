//! A driver retains an in-flight verification across host workers. One
//! poll settles it, including a failed rehash that must not be retried.

#[path = "picker/pages.rs"]
mod pages;
#[path = "picker/retirement.rs"]
mod retirement;

use super::{Binding, Selection, Session, StoreFailure, Trial};
use ito_domain::{CreateAttempt, Download};
use ito_fs::WriteHandle;
use ito_ports::{
    checkpoint::{Capture, CheckpointDriver, DriverFormat, RecheckPage, RecheckScan, RecheckStop},
    delivery::{CreateDriver, CreateEvidence, InventoryRetry},
    files::{ManagedDriver, Manifest},
    session::DriverSession,
    sources::ContentId,
    store::History,
};
use std::cell::{Cell, RefCell};

pub(super) struct Picker<'a> {
    trial: &'a Trial,
    files: &'a Selection,
    format: DriverFormat,
    content_id: Option<ContentId>,
    next_label: Cell<Option<DriverFormat>>,
    available: [bool; 7],
    verified: Cell<[bool; 7]>,
    pending: Cell<Option<u32>>,
    pub(super) observation: Cell<Option<(u64, u64)>>,
    deferred: Cell<Option<Result<RecheckPage, StoreFailure>>>,
    next: Cell<u32>,
    pub(super) submitted: RefCell<Vec<u32>>,
    pub(super) grants: Cell<u32>,
    pub(super) lose_reply: Cell<bool>,
}

impl<'a> Picker<'a> {
    pub(super) fn source(trial: &'a Trial, files: &'a Selection) -> Self {
        let source = Self::replacement(trial, files, "test/1");
        // Piece 3 is pure padding. Piece 4 belonged to an earlier selection.
        // Neither positive bit grants access under the current selection.
        source
            .verified
            .set([false, false, true, true, true, false, true]);
        source
    }

    pub(super) fn replacement(trial: &'a Trial, files: &'a Selection, format: &str) -> Self {
        Self {
            trial,
            files,
            format: DriverFormat::new(format).expect("dialect"),
            content_id: None,
            next_label: Cell::default(),
            available: [true, true, false, true, true, true, true],
            verified: Cell::default(),
            pending: Cell::default(),
            observation: Cell::default(),
            deferred: Cell::default(),
            next: Cell::default(),
            submitted: RefCell::default(),
            grants: Cell::default(),
            lose_reply: Cell::default(),
        }
    }

    pub(super) fn registered(mut self, content_id: ContentId) -> Self {
        self.content_id = Some(content_id);
        self
    }

    pub(super) fn retain_only(&mut self, verified: [bool; 7]) {
        self.available = verified;
        self.verified.set(verified);
    }

    pub(super) fn defer_poll(&self, cause: Option<StoreFailure>) {
        let index = self.pending.get().expect("submission");
        let result = cause.map_or(Ok(pending(index)), Err);
        assert!(self.deferred.replace(Some(result)).is_none());
    }

    pub(super) fn mislabel_next_capture(&self, label: &DriverFormat) {
        assert_ne!(label, &self.format);
        assert!(self.next_label.replace(Some(label.clone())).is_none());
    }

    fn check(&self, history: History, binding: Binding, selection: &Selection) {
        assert_eq!(history, self.trial.host.history);
        assert_eq!(selection, self.files);
        assert_eq!(self.session(), binding.attempt.execution.session);
        let task = self.trial.snapshot();
        assert_eq!(task.writers().binding_paused(binding), Some(true));
        assert_eq!(task.confirmed_selection(), Some(self.files.key()));
    }
}

fn pending(index: u32) -> RecheckPage {
    RecheckPage {
        next: index,
        missing_bytes: 0,
        stop: RecheckStop::Pending,
    }
}

impl DriverSession for Picker<'_> {
    fn session(&self) -> Session {
        self.trial.driver.session()
    }
}

impl CheckpointDriver for Picker<'_> {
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
        self.check(history, binding, selection);
        let (downloaded_bytes, uploaded_bytes) = if flush {
            (if binding == self.trial.binding { 5 } else { 0 }, 0)
        } else {
            self.observation.take().expect("expected a fenced capture")
        };
        assert_eq!(self.pending.get(), None);
        Ok(Capture {
            format: self
                .next_label
                .take()
                .unwrap_or_else(|| self.format.clone()),
            verified: self.verified.get().to_vec(),
            downloaded_bytes,
            uploaded_bytes,
            active_ms: 0,
            needs_recheck: false,
        })
    }

    fn restart_cursor(
        &self,
        history: History,
        binding: Binding,
        selection: &Selection,
    ) -> Result<ito_ports::checkpoint::RecheckCursor, StoreFailure> {
        self.check(history, binding, selection);
        Ok(self.pending.get().unwrap_or(self.next.get()).into())
    }

    fn recheck(
        &self,
        history: History,
        binding: Binding,
        selection: &Selection,
        scan: &RecheckScan,
    ) -> Result<RecheckPage, StoreFailure> {
        self.check(history, binding, selection);
        assert_ne!(binding, self.trial.binding);
        assert!(self.trial.snapshot().rechecking());
        assert_eq!(scan.budget, std::time::Duration::from_millis(10));
        let index = scan.candidate(scan.start).expect("candidate");
        if let Some(deferred) = self.deferred.take() {
            return deferred;
        }
        let Some(previous) = self.pending.take() else {
            assert!(index >= self.next.get(), "duplicate submission");
            self.submitted.borrow_mut().push(index);
            self.pending.set(Some(index));
            return Ok(pending(index));
        };
        assert_eq!(previous, index);
        self.next.set(index + 1);
        let missing_bytes = if self.available[index as usize] {
            let mut bits = self.verified.get();
            bits[index as usize] = true;
            self.verified.set(bits);
            0
        } else {
            selection.logical_bytes(index).expect("piece length")
        };
        Ok(RecheckPage {
            next: self.next.get(),
            missing_bytes,
            stop: RecheckStop::Turn,
        })
    }
}

impl CreateDriver for Picker<'_> {
    fn create(&self, _: CreateAttempt, _: Download) -> CreateEvidence {
        panic!("missing base")
    }

    fn inventory(&self, _: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
        panic!("no uncertain call")
    }
}

impl ManagedDriver<WriteHandle> for Picker<'_> {
    fn content_id(&self) -> Option<ContentId> {
        self.content_id
    }

    fn create_files(
        &self,
        attempt: CreateAttempt,
        download: Download,
        manifest: &Manifest,
        handle: WriteHandle,
    ) -> CreateEvidence {
        assert_eq!(self.grants.replace(1), 0);
        assert_eq!(self.trial.snapshot().execution(), attempt.execution);
        if self.lose_reply.replace(false) {
            handle.close().expect("drop the unbound grant");
            return CreateEvidence::OutcomeUnknown(attempt);
        }
        self.trial
            .driver
            .create_files(attempt, download, manifest, handle)
    }
}
