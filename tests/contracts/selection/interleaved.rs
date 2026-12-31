//! Insert one deterministic interruption or failure while keeping the real
//! directory, writer lock and payload identities.

use super::*;
use ito_fs::{Drain, PayloadGuard, PayloadHandle, Reader, WriteHandle};
use ito_ports::{
    files::{FileIdentity, FileRoot, Manifest, Payload, PayloadRoot},
    store::ProfileId,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SyncPoint {
    BeforeGuard,
    AfterGuard,
    BeforeAllocation,
    BeforePin,
    BeforeDrain,
}

pub(super) struct Interleaved<'a> {
    pub(super) root: &'a Root,
    pub(super) interrupt: &'a dyn Fn(SyncPoint) -> Result<(), StoreFailure>,
}

impl FileRoot for Interleaved<'_> {
    type WriteHandle = WriteHandle;
    type Reader = Reader;
    type Drain = Drain;

    fn profile(&self) -> ProfileId {
        self.root.profile()
    }
    fn identity(&self) -> Result<FileIdentity, StoreFailure> {
        self.root.identity()
    }
    fn check_targets(&self, targets: &[Target]) -> Result<(), StoreFailure> {
        self.root.check_targets(targets)
    }
    fn prepare(&self, targets: &[Target]) -> Result<Manifest, StoreFailure> {
        self.root.prepare(targets)
    }
    fn write_handle(&self, manifest: &Manifest) -> Result<WriteHandle, StoreFailure> {
        self.root.write_handle(manifest)
    }
    fn reader(&self, manifest: &Manifest, index: usize) -> Result<Reader, StoreFailure> {
        self.root.reader(manifest, index)
    }
    fn drain(&self, manifest: &Manifest) -> Result<Drain, StoreFailure> {
        (self.interrupt)(SyncPoint::BeforeDrain)?;
        self.root.drain(manifest)
    }
}

impl PayloadRoot for Interleaved<'_> {
    type PayloadGuard = PayloadGuard;
    type PayloadHandle = PayloadHandle;
    type ReadGroup = ito_fs::ReadGroup;

    fn read_group(
        &self,
        base: &Manifest,
        payloads: &[Payload],
    ) -> Result<Self::ReadGroup, StoreFailure> {
        self.root.read_group(base, payloads)
    }

    fn guard_payloads(&self, base: &Manifest) -> Result<PayloadGuard, StoreFailure> {
        (self.interrupt)(SyncPoint::BeforeGuard)?;
        let guard = self.root.guard_payloads(base)?;
        (self.interrupt)(SyncPoint::AfterGuard)?;
        Ok(guard)
    }

    fn prepare_payloads(
        &self,
        base: &Manifest,
        missing: &[FileId],
        names: Option<&ito_ports::files::PayloadNames>,
    ) -> Result<Vec<Payload>, StoreFailure> {
        (self.interrupt)(SyncPoint::BeforeAllocation)?;
        self.root.prepare_payloads(base, missing, names)
    }
    fn locate(
        &self,
        base: &Manifest,
        payloads: &[Payload],
    ) -> Result<Vec<Option<String>>, StoreFailure> {
        self.root.locate(base, payloads)
    }
    fn pin_payloads(
        &self,
        base: &Manifest,
        payloads: &[Payload],
    ) -> Result<PayloadHandle, StoreFailure> {
        (self.interrupt)(SyncPoint::BeforePin)?;
        self.root.pin_payloads(base, payloads)
    }
}
