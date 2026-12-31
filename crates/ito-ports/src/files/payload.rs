//! A selection can change without rewriting the original group or its drain
//! lock. A recheck can replace an absent object under the original claim.

use alloc::{collections::BTreeSet, format, string::String, vec::Vec};

use super::{Artifact, FileId, FileIdentity, FileKind, FileRoot, MAX_TARGETS, Manifest, Target};
use crate::store::{ProfileId, StoreFailure};

/// Untrusted association between an ID in the content manifest and one physical
/// target. The store checks the association against all previous reservations.
#[derive(Clone, Eq, PartialEq)]
pub struct Payload {
    /// Stable logical identity, independent of the selection order.
    pub file_id: FileId,
    /// The immutable claim token and its generated single-component name.
    pub artifact: Artifact,
    /// Committed location of a named payload. Independent hosts without
    /// display metadata use the private artifact itself.
    pub saved: Option<super::SavedFile>,
}

fn name(identity: FileIdentity) -> String {
    format!("payload-{:032x}", identity.get())
}

impl Payload {
    /// Stable internal claim and checkpoint key derived from the first object token.
    /// A display name or a directory entry alone never grants access.
    pub fn new(file_id: FileId, identity: FileIdentity) -> Self {
        let path = name(identity);
        Self {
            file_id,
            saved: None,
            artifact: Artifact {
                key: path.clone(),
                target: Target {
                    path,
                    kind: FileKind::Payload,
                },
                identity,
            },
        }
    }

    /// Check a nonempty list of new IDs before creating any file. Supply
    /// strictly increasing IDs and an immutable auxiliary-only base group.
    pub fn check_missing(base: &Manifest, missing: &[FileId]) -> Result<(), StoreFailure> {
        check_input(base, missing.iter().copied())
    }

    /// Check the selected set, including members retained from earlier
    /// selections. The base and the selection have separate handle budgets.
    /// This structural check proves neither ownership nor physical custody.
    pub fn check_group(base: &Manifest, payloads: &[Self]) -> Result<(), StoreFailure> {
        check_input(base, payloads.iter().map(|payload| payload.file_id))?;
        let mut tokens = BTreeSet::from([base.root, base.container]);
        let mut reserved = BTreeSet::new();
        for file in &base.artifacts {
            tokens.insert(file.identity);
            // A generated name is flat. It cannot occupy a directory already
            // required by an auxiliary file, even under its comparison key.
            for path in [&file.target.path, &file.key] {
                reserved.insert(path.split('/').next().ok_or(StoreFailure::InvalidPlan)?);
            }
        }
        for payload in payloads {
            if let Some(saved) = &payload.saved {
                saved.check()?;
                if saved.path.contains('/') == (saved.parent == base.root)
                    || saved.parent == payload.artifact.identity
                {
                    return Err(StoreFailure::InvalidPlan);
                }
                if saved.identity != payload.artifact.identity && !tokens.insert(saved.identity) {
                    return Err(StoreFailure::InvalidPlan);
                }
            }
            let file = &payload.artifact;
            if file.target.kind != FileKind::Payload
                || file.target.path != name(file.identity)
                || file.key != file.target.path
                || !tokens.insert(file.identity)
                || reserved.contains(file.key.as_str())
            {
                return Err(StoreFailure::InvalidPlan);
            }
        }
        Ok(())
    }
}

fn check_input(
    base: &Manifest,
    ids: impl ExactSizeIterator<Item = FileId>,
) -> Result<(), StoreFailure> {
    if !(1..=MAX_TARGETS).contains(&ids.len()) {
        return Err(StoreFailure::OutOfRange);
    }
    base.check()?;
    if base
        .artifacts
        .iter()
        .any(|file| file.target.kind == FileKind::Payload)
    {
        return Err(StoreFailure::InvalidPlan);
    }
    let mut previous = 0;
    for file_id in ids {
        if file_id.get() <= previous {
            return Err(StoreFailure::InvalidPlan);
        }
        previous = file_id.get();
    }
    Ok(())
}

/// A host capable of adding payload files to an auxiliary-only base. The
/// original write handle remains the sole owner of the directory write lock.
pub trait PayloadRoot: FileRoot {
    /// One shared lock per selection admission. Drop releases it without
    /// changing any file or granting the right to write.
    type PayloadGuard;

    /// Pins for at most [MAX_TARGETS] payloads. They block drain until closed
    /// or dropped but grant no write authority on their own.
    type PayloadHandle;

    /// Read-only pins excluding both a new writer and exclusive drain.
    type ReadGroup: super::ManagedRead;

    /// Pin the base and a complete selected payload group without write access.
    /// Recheck the exact selection and writer absence after acquiring custody.
    fn read_group(
        &self,
        base: &Manifest,
        payloads: &[Payload],
    ) -> Result<Self::ReadGroup, StoreFailure>;

    /// Exclude drain on this exact base without allocating any payloads.
    /// The host must recheck admission after acquisition and retain the
    /// guard until commit returns. If drain won, retry from admission.
    fn guard_payloads(&self, base: &Manifest) -> Result<Self::PayloadGuard, StoreFailure>;

    /// Create empty, exclusively named files only for missing IDs in canonical
    /// order under the host's [Self::guard_payloads] reservation. Retain all
    /// prior mappings. Failed preparations grant no access to candidates.
    /// Resolve unknown commits by receipt.
    fn prepare_payloads(
        &self,
        base: &Manifest,
        missing: &[FileId],
        names: Option<&super::PayloadNames>,
    ) -> Result<Vec<Payload>, StoreFailure>;

    /// Observe the current spelling of each committed named member, in
    /// payload order, including earlier choices. None means the original
    /// identity could not be verified. A name never grants a transfer.
    fn locate(
        &self,
        base: &Manifest,
        payloads: &[Payload],
    ) -> Result<Vec<Option<String>>, StoreFailure>;

    /// Verify and pin a complete selection under the original group lock.
    /// Never overwrite a path or substitute a new file for a missing member.
    fn pin_payloads(
        &self,
        base: &Manifest,
        payloads: &[Payload],
    ) -> Result<Self::PayloadHandle, StoreFailure>;
}

/// A host holds one immutable selection and its live pins through the control
/// commit. Drop cancels the untransferred pins, retaining all durable claims.
///
/// ```
/// use ito_ports::files::{PayloadLease, PayloadRoot};
/// fn inspect<F: PayloadRoot>(lease: &mut PayloadLease<F>) {
///     let _ = lease.verified();
/// }
/// ```
///
/// ```compile_fail
/// use ito_ports::files::{PayloadLease, PayloadRoot};
/// fn inspect<F: PayloadRoot>(lease: &mut PayloadLease<F>) {
///     let _ = lease.verified();
///     lease.payloads.clear();
/// }
/// ```
#[must_use]
pub struct PayloadLease<F: PayloadRoot> {
    profile: ProfileId,
    base: Manifest,
    payloads: Vec<Payload>,
    handle: F::PayloadHandle,
}

impl<F: PayloadRoot> PayloadLease<F> {
    /// Pin without granting permission to use any file. The store must
    /// correlate every ID and object with the requested selection.
    pub fn acquire(root: &F, base: Manifest, payloads: Vec<Payload>) -> Result<Self, StoreFailure> {
        Payload::check_group(&base, &payloads)?;
        let handle = root.pin_payloads(&base, &payloads)?;
        Ok(Self {
            profile: root.profile(),
            base,
            payloads,
            handle,
        })
    }

    /// Return exactly the group and mappings presented to the physical root.
    pub fn verified(&self) -> (ProfileId, &Manifest, &[Payload]) {
        (self.profile, &self.base, &self.payloads)
    }

    /// Transfer to the original writer only after the control commit succeeds.
    pub fn into_handle(self) -> F::PayloadHandle {
        self.handle
    }
}
