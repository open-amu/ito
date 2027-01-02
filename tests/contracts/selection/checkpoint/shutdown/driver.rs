//! Step through asynchronous pause and handle retirement independently.
//! A false closure statement leaves the real file lock in place.

use super::*;
use ito_ports::{
    checkpoint::{Capture, CheckpointDriver, DriverFormat, RecheckPage, RecheckScan},
    session::DriverSession,
    shutdown::{ShutdownDriver, StoppedWriter},
    store::History,
};
use std::cell::{Cell, RefCell};

pub(super) struct Sessions<'a> {
    trial: &'a Trial,
    other: Option<(&'a Driver, Binding)>,
    format: DriverFormat,
    pub(super) calls: RefCell<Vec<(Binding, &'static str)>>,
    pub(super) pending: Cell<bool>,
    pub(super) pause_error: Cell<Option<StoreFailure>>,
    pub(super) closing: Cell<bool>,
    pub(super) before_close: Option<&'a dyn Fn()>,
    pub(super) held: Cell<bool>,
    pub(super) mismatch: Cell<bool>,
    pub(super) changed_paths: Cell<bool>,
    pub(super) failure: Cell<Option<StoreFailure>>,
}

impl<'a> Sessions<'a> {
    pub(super) fn new(trial: &'a Trial, other: Option<(&'a Driver, Binding)>) -> Self {
        Self {
            trial,
            other,
            format: DriverFormat::new("test/1").expect("format"),
            calls: RefCell::default(),
            pending: Cell::default(),
            pause_error: Cell::default(),
            closing: Cell::default(),
            before_close: None,
            held: Cell::default(),
            mismatch: Cell::default(),
            changed_paths: Cell::default(),
            failure: Cell::default(),
        }
    }

    fn record(&self, history: History, binding: Binding, label: &'static str) -> &Driver {
        assert_eq!(history, self.trial.host.history);
        let driver = if binding == self.trial.binding {
            &self.trial.driver
        } else {
            let (driver, expected) = self.other.expect("registered");
            assert_eq!(binding, expected);
            driver
        };
        self.calls.borrow_mut().push((binding, label));
        driver
    }
}

impl DriverSession for Sessions<'_> {
    fn session(&self) -> Session {
        self.trial.host.session
    }
}

impl ShutdownDriver for Sessions<'_> {
    fn pause_for_shutdown(&self, h: History, b: Binding) -> Result<bool, StoreFailure> {
        self.record(h, b, "pause");
        if let Some(error) = self.pause_error.take() {
            return Err(error);
        }
        Ok(!self.pending.take())
    }
    fn close_writer(
        &self,
        history: History,
        binding: Binding,
    ) -> Result<StoppedWriter, StoreFailure> {
        let driver = self.record(history, binding, "close");
        if let Some(enter) = self.before_close {
            enter();
        }
        if self.closing.take() {
            return Err(StoreFailure::Busy);
        }
        if self.mismatch.take() {
            return Ok(StoppedWriter {
                history,
                binding: Binding {
                    id: BindingId::new(44).expect("wrong binding"),
                    ..binding
                },
            });
        }
        if self.changed_paths.get() {
            return Err(StoreFailure::Unauthorized);
        }
        if !self.held.take() {
            driver.retire();
        }
        Ok(StoppedWriter { history, binding })
    }
    fn retire_unsealed(&self, history: History, binding: Binding) -> Result<Binding, StoreFailure> {
        let driver = self.record(history, binding, "unsealed");
        if !self.changed_paths.get() {
            return Err(StoreFailure::Unauthorized);
        }
        driver.retire();
        Ok(binding)
    }
}

impl CheckpointDriver for Sessions<'_> {
    fn format(&self) -> &DriverFormat {
        &self.format
    }
    fn capture(
        &self,
        h: History,
        b: Binding,
        selection: &Selection,
        flush: bool,
    ) -> Result<Capture, StoreFailure> {
        self.record(h, b, "flush");
        assert!(flush);
        assert_eq!(selection, &choice(&[file(7)]));
        if let Some(e) = self.failure.take() {
            return Err(e);
        }
        Ok(Capture {
            format: self.format.clone(),
            verified: vec![false, true, true],
            downloaded_bytes: 8,
            uploaded_bytes: 0,
            active_ms: 0,
            needs_recheck: false,
        })
    }
    fn restart_cursor(
        &self,
        _: History,
        _: Binding,
        _: &Selection,
    ) -> Result<ito_ports::checkpoint::RecheckCursor, StoreFailure> {
        panic!("no restart")
    }
    fn recheck(
        &self,
        _: History,
        _: Binding,
        _: &Selection,
        _: &RecheckScan,
    ) -> Result<RecheckPage, StoreFailure> {
        panic!("no restart")
    }
}
