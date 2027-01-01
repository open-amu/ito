//! Count live and pending payload handles across every writer and reader
//! of this registration. A count is a resource estimate, never a lease.

use super::{Anchor, Root};
use crate::{PayloadGuard, PayloadHandle, ReadGroup, Result, container::Container};
use ito_ports::{
    files::{FileId, Manifest, Payload, PayloadRoot},
    store::StoreFailure,
};
use std::sync::{Arc, atomic::Ordering};

impl Root {
    /// Number of selected files being opened or held through this root.
    /// A replacement and its predecessor both count until release. Other
    /// threads can change the result as soon as this method returns.
    pub fn pinned_payloads(&self) -> usize {
        self.anchor.pinned.load(Ordering::Relaxed)
    }

    /// Sample live demand and consume the largest refused group total
    /// since the previous sample. Only the profile budget collector
    /// consumes this estimate. No file or lock survives a refused open.
    pub fn take_payload_pressure(&self) -> usize {
        let refused = self.anchor.refused.swap(0, Ordering::Relaxed);
        refused.max(self.pinned_payloads())
    }
}

impl Anchor {
    pub(crate) fn acquire_pins(&self, count: usize) {
        self.pinned.fetch_add(count, Ordering::Relaxed);
    }

    pub(crate) fn refused_pins(&self) {
        let count = self.pinned.load(Ordering::Relaxed);
        self.refused.fetch_max(count, Ordering::Relaxed);
    }

    pub(crate) fn release_pins(&self, count: usize) {
        self.pinned.fetch_sub(count, Ordering::Relaxed);
    }
}

impl PayloadRoot for Root {
    type PayloadGuard = PayloadGuard;
    type PayloadHandle = PayloadHandle;
    type ReadGroup = ReadGroup;

    fn read_group(&self, base: &Manifest, payloads: &[Payload]) -> Result<ReadGroup> {
        ReadGroup::open(Arc::clone(&self.anchor), base, payloads)
    }

    fn guard_payloads(&self, base: &Manifest) -> Result<PayloadGuard> {
        PayloadGuard::open(Arc::clone(&self.anchor), base)
    }

    fn prepare_payloads(
        &self,
        base: &Manifest,
        missing: &[FileId],
        names: Option<&ito_ports::files::PayloadNames>,
    ) -> Result<Vec<Payload>> {
        Container::prepare_payloads(Arc::clone(&self.anchor), base, missing, names)
    }

    fn locate(&self, base: &Manifest, payloads: &[Payload]) -> Result<Vec<Option<String>>> {
        if payloads.len() > ito_ports::files::MAX_SLOTS {
            return Err(StoreFailure::OutOfRange);
        }
        Container::locations(Arc::clone(&self.anchor), base, payloads)
    }

    fn pin_payloads(&self, base: &Manifest, payloads: &[Payload]) -> Result<PayloadHandle> {
        PayloadHandle::open(Arc::clone(&self.anchor), base, payloads)
    }
}
