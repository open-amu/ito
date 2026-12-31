//! Immutable inputs to admission, replay and receipt lookup.

use core::num::NonZeroU64;

use ito_domain::{ControlVersion, RequestId, Revision, TaskId};

use super::{
    Authorization, ConfigureSharing, Create, OperationId, Pause, PrincipalId, Recheck, Remove,
    Resume, Select,
};
use crate::store::{History, ProfileId, StoreEpoch};

/// Trusted context attached by the authenticated host, never decoded from a command.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Scope {
    /// Target configuration.
    pub profile: ProfileId,
    /// Authenticated caller.
    pub principal: PrincipalId,
    /// Target database history.
    pub epoch: StoreEpoch,
    /// Grant to recheck inside the transaction.
    pub authorization: Authorization,
}

/// A local serial alone can be reused after restoring an older backup.
/// Keep the issuing history with the serial across every retry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WindowId {
    /// Database in which this window was issued.
    pub history: History,
    /// Unique window within its original history.
    pub serial: NonZeroU64,
}

impl WindowId {
    /// Lifetime of an internal command. Application keys survive expiration.
    pub const LOCAL_TTL: core::num::NonZeroU32 =
        core::num::NonZeroU32::new(86_400).expect("one day");

    /// A local request cannot alias an earlier one, even if a backup
    /// recycled its window serial. Reject exhaustion of either field.
    pub fn request_id(self) -> Result<RequestId, crate::store::StoreFailure> {
        let limit = crate::store::StoreFailure::OutOfRange;
        let store_epoch = i32::try_from(self.history.epoch.get()).map_err(|_| limit)?;
        let serial = u32::try_from(self.serial.get()).map_err(|_| limit)?;
        RequestId::new((u64::try_from(store_epoch).map_err(|_| limit)? << 32) | u64::from(serial))
            .ok_or(limit)
    }
}

impl Scope {
    /// Keep the storage identity with a background operation even when its
    /// originating user is no longer connected.
    pub fn history(self) -> History {
        History {
            profile: self.profile,
            epoch: self.epoch,
        }
    }
}

/// Fixed-width business inputs. Managed creates and selections additionally
/// require the original targets or selection input on every submission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command {
    /// Create a task.
    Create(Create),
    /// Request a pause.
    Pause(Pause),
    /// Request resumption of progress.
    Resume(Resume),
    /// Request a fresh check of existing files.
    Recheck(Recheck),
    /// Set the upload policy without sending a grant.
    ConfigureSharing(ConfigureSharing),
    /// Change the selected files through the selection acceptance port.
    Select(Select),
    /// Remove a task.
    Remove(Remove),
}

impl Command {
    /// Unique across all command kinds in this profile and principal.
    pub fn id(self) -> RequestId {
        match self {
            Self::Create(create) => create.request,
            Self::Pause(pause) => pause.request,
            Self::Resume(resume) => resume.request,
            Self::Recheck(check) => check.request,
            Self::ConfigureSharing(sharing) => sharing.request,
            Self::Select(select) => select.request,
            Self::Remove(remove) => remove.request,
        }
    }
}

/// Retrying callers retain both the original window and command.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Request {
    /// Current host authorization and targeted history.
    pub scope: Scope,
    /// Window assigned before the first submission.
    pub window: WindowId,
    /// Stable intent, excluding server-side routing and allocation.
    pub command: Command,
}

/// Immutable acceptance record. A receipt makes no assertion about driver completion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Receipt {
    /// Request that was accepted.
    pub request: RequestId,
    /// Original delivery window.
    pub window: WindowId,
    /// Storage history in which acceptance committed.
    pub epoch: StoreEpoch,
    /// Server-side operation identity.
    pub operation: OperationId,
    /// Task created or changed.
    pub task: TaskId,
    /// Accepted control version, even if the task has since changed.
    pub control_version: ControlVersion,
    /// Projection revision at acceptance.
    pub revision: Revision,
    /// Position of the corresponding durable event.
    pub sequence: NonZeroU64,
}
