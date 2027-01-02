//! Managed output contracts carry object identities across the storage
//! boundary. The driver receives a live write handle only after dispatch commits.

mod add;
pub use add::{AddStore, InitialSelection};
mod exchange;
mod identity;
mod lease;
mod managed;
mod manifest;
mod payload;
mod preference;
mod read;
pub mod routing;
mod saved;
mod selection;
mod store;

pub use exchange::{ManagedPayload, PayloadExchange, PayloadInstallation};
pub use identity::FileIdentity;
pub use ito_domain::FileId;
pub use lease::{
    DrainLease, ReplaceMissing, ReplacementFiles, ReplacementLease, ReplacementStore, WriteLease,
};
pub use managed::{ClosedGroup, GroupClosure, ManagedWrite};
pub(crate) use manifest::portable;
pub use payload::{Payload, PayloadLease, PayloadRoot};
pub use preference::FilePreference;
pub use read::ManagedRead;
pub use saved::{MaterializationStore, PayloadNames, SavedFile};

/// Maximum hot file handles in one session before process-level reductions.
/// Membership is independent of the number of files held open.
pub const OPEN_FILES: usize = if cfg!(any(target_os = "android", target_os = "ios")) {
    32
} else {
    128
};
pub use selection::{SelectionAdmission, SelectionInput, SelectionOrigin, SelectionStore};
pub use store::{FileStore, ManagedDriver, ManifestHeader};

use crate::store::{ProfileId, StoreFailure};
pub use manifest::{
    Artifact, FileKind, MAX_COMPONENT_BYTES, MAX_DEPTH, MAX_KEY_BYTES, MAX_PATH_BYTES, Manifest,
    Target, check_keys, device_name,
};

/// A verified read handle. Drop cancels without a final audit.
pub trait ReadHandle {
    /// Revalidate the original objects and release the handle even on failure.
    fn close(self) -> Result<(), StoreFailure>;
}

/// A profile-bound, locked directory. The host keeps it open while admitting
/// work. Every child lease must retain its physical locks across host shutdown.
pub trait FileRoot {
    /// Exclusive for all files of this execution until stopped and closed.
    type WriteHandle;
    /// One read-only handle. Closing it relinquishes its share of the drain lock.
    type Reader: ReadHandle;
    /// Exclusive proof of zero open readers and writers through claim release.
    type Drain;

    /// The profile that registered this root.
    fn profile(&self) -> ProfileId;
    /// Revalidate the registered object before accepting new work.
    fn identity(&self) -> Result<FileIdentity, StoreFailure>;
    /// Validate the whole set, including platform comparison keys, without
    /// allocating any object or reserving a task identity.
    fn check_targets(&self, targets: &[Target]) -> Result<(), StoreFailure>;
    /// Prepare a fresh private container without overwriting existing files.
    /// A failed acceptance grants no write access. Never reuse a failed container.
    fn prepare(&self, targets: &[Target]) -> Result<Manifest, StoreFailure>;
    /// Pin every verified target without changing its bytes. A busy or
    /// unverifiable group must block the entire dispatch.
    fn write_handle(&self, manifest: &Manifest) -> Result<Self::WriteHandle, StoreFailure>;
    /// Pin one verified payload. The host must recheck permission after opening.
    fn reader(&self, manifest: &Manifest, index: usize) -> Result<Self::Reader, StoreFailure>;
    /// Refuse release while any reader or writer remains, even after restart.
    fn drain(&self, manifest: &Manifest) -> Result<Self::Drain, StoreFailure>;
}
