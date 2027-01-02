//! Separate submission from its native verdict without racing the disk
//! worker. Preserve the real worker's cursor, scheduler permit and picker.

use ito_domain::{Binding, Selection, Session};
use ito_fs::WriteHandle;
use ito_libtorrent::Libtorrent;
use ito_ports::{
    checkpoint::{Capture, CheckpointDriver, DriverFormat, RecheckPage, RecheckScan},
    session::DriverSession,
    store::{History, StoreFailure},
};
use std::time::Duration;

pub(super) struct Step<'a>(pub(super) &'a Libtorrent<WriteHandle>);

impl DriverSession for Step<'_> {
    fn session(&self) -> Session {
        self.0.session()
    }
}

impl CheckpointDriver for Step<'_> {
    fn format(&self) -> &DriverFormat {
        self.0.format()
    }

    fn restart_cursor(
        &self,
        history: History,
        binding: Binding,
        selection: &Selection,
    ) -> Result<ito_ports::checkpoint::RecheckCursor, StoreFailure> {
        self.0.restart_cursor(history, binding, selection)
    }

    fn recheck(
        &self,
        history: History,
        binding: Binding,
        selection: &Selection,
        scan: &RecheckScan,
    ) -> Result<RecheckPage, StoreFailure> {
        let mut step = scan.clone();
        step.budget = Duration::ZERO;
        self.0.recheck(history, binding, selection, &step)
    }

    fn capture(
        &self,
        _: History,
        _: Binding,
        _: &Selection,
        _: bool,
    ) -> Result<Capture, StoreFailure> {
        panic!("interrupted recheck must never reach the seal")
    }
}
