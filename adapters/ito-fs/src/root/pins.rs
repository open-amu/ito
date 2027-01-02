//! Count live and pending payload handles across every writer and reader
//! of this registration. A count is a resource estimate, never a lease.

use super::{Anchor, Root};
use crate::{OpenFiles, PayloadGuard, PayloadHandle, ReadGroup, Result, container::Container};
use ito_ports::{
    files::{FileId, Manifest, MaterializationStore, OPEN_FILES, Payload, PayloadRoot},
    store::StoreFailure,
};
use std::sync::{Arc, atomic::Ordering};

pub(super) struct FilePolicy {
    store: Arc<dyn MaterializationStore>,
    files: OpenFiles,
}

impl Root {
    /// Configure the managed root once, before dispatching any work. Standalone
    /// roots create every file immediately and use the platform open limit.
    pub fn configure_files(
        &self,
        store: Arc<dyn MaterializationStore>,
        files: OpenFiles,
    ) -> Result<()> {
        self.anchor
            .files
            .set(FilePolicy { store, files })
            .map_err(|_| StoreFailure::InvalidPlan)
    }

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
    pub(crate) fn open_files(&self) -> OpenFiles {
        self.files
            .get()
            .map_or_else(|| OpenFiles::new(OPEN_FILES), |config| config.files.clone())
    }

    pub(crate) fn file_store(&self) -> Option<&dyn MaterializationStore> {
        self.files.get().map(|config| config.store.as_ref())
    }

    pub(crate) fn acquire_pins(&self, count: usize) {
        self.pinned.fetch_add(count, Ordering::Relaxed);
    }

    pub(crate) fn refused_pins(&self, additional: usize) {
        let count = self
            .pinned
            .load(Ordering::Relaxed)
            .saturating_add(additional);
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
        Container::locations(Arc::clone(&self.anchor), base, payloads)
    }

    fn pin_payloads(&self, base: &Manifest, payloads: &[Payload]) -> Result<PayloadHandle> {
        PayloadHandle::open(Arc::clone(&self.anchor), base, payloads)
    }
}
