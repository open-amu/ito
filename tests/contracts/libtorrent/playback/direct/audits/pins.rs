//! Observe whole-group audits separately from the fresh path checks
//! inside each exact physical read. Keep all real file and lock checks.

use super::*;
use ito_fs::{Drain, PayloadGuard, PayloadHandle, ReadGroup, Reader};
use ito_ports::{
    files::{FileIdentity, ManagedRead, Manifest, Payload, PayloadRoot, ReadHandle},
    store::ProfileId,
};
use std::sync::{Arc, atomic::AtomicUsize};

#[derive(Default)]
pub(super) struct Calls {
    pub(super) audits: AtomicUsize,
    pub(super) reads: AtomicUsize,
}

pub(super) struct Counted<'a> {
    root: &'a Root,
    pub(super) calls: Arc<Calls>,
}

impl<'a> Counted<'a> {
    pub(super) fn new(root: &'a Root) -> Self {
        Self {
            root,
            calls: Arc::default(),
        }
    }
}

impl FileRoot for Counted<'_> {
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
    fn write_handle(&self, base: &Manifest) -> Result<WriteHandle, StoreFailure> {
        self.root.write_handle(base)
    }
    fn reader(&self, base: &Manifest, index: usize) -> Result<Reader, StoreFailure> {
        self.root.reader(base, index)
    }
    fn drain(&self, base: &Manifest) -> Result<Drain, StoreFailure> {
        self.root.drain(base)
    }
}

impl PayloadRoot for Counted<'_> {
    type PayloadGuard = PayloadGuard;
    type PayloadHandle = PayloadHandle;
    type ReadGroup = Pins;

    fn read_group(&self, base: &Manifest, payloads: &[Payload]) -> Result<Pins, StoreFailure> {
        assert_eq!(base.artifacts.len(), 2);
        assert_eq!(payloads.len(), 256);
        Ok(Pins {
            group: self.root.read_group(base, payloads)?,
            calls: Arc::clone(&self.calls),
        })
    }
    fn guard_payloads(&self, base: &Manifest) -> Result<PayloadGuard, StoreFailure> {
        self.root.guard_payloads(base)
    }
    fn prepare_payloads(
        &self,
        base: &Manifest,
        ids: &[FileId],
        names: Option<&ito_ports::files::PayloadNames>,
    ) -> Result<Vec<Payload>, StoreFailure> {
        self.root.prepare_payloads(base, ids, names)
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
        self.root.pin_payloads(base, payloads)
    }
}

pub(super) struct Pins {
    group: ReadGroup,
    calls: Arc<Calls>,
}

impl ReadHandle for Pins {
    fn close(self) -> Result<(), StoreFailure> {
        self.group.close()
    }
}

impl ManagedRead for Pins {
    fn check_pins(&self) -> Result<(), StoreFailure> {
        self.calls.audits.fetch_add(1, Relaxed);
        self.group.check_pins()
    }
    fn is_lease_pending(&self) -> bool {
        self.group.is_lease_pending()
    }
    fn payload_length(&self, id: FileId) -> Result<u64, StoreFailure> {
        self.group.payload_length(id)
    }
    fn boundary_length(&self, index: usize) -> Result<u64, StoreFailure> {
        self.group.boundary_length(index)
    }
    fn read_payload_at(
        &mut self,
        id: FileId,
        offset: u64,
        bytes: &mut [u8],
    ) -> Result<(), StoreFailure> {
        let index = self.calls.reads.fetch_add(1, Relaxed);
        assert_eq!(id, file(1));
        assert_eq!(offset, (index * WIDTH) as u64);
        assert_eq!(bytes.len(), WIDTH);
        self.group.read_payload_at(id, offset, bytes)
    }
    fn read_boundary_at(
        &mut self,
        index: usize,
        offset: u64,
        bytes: &mut [u8],
    ) -> Result<(), StoreFailure> {
        self.group.read_boundary_at(index, offset, bytes)
    }
}
