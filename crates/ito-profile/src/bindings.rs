//! Marshal data for the original blocking methods. Only values cross
//! the language boundary, never injected providers or raw driver state.

mod network;
mod sharing;
mod task;
pub use network::{NetworkInputs, NetworkReceipt};
pub use sharing::SharingInputs;
pub use task::LimitInputs;
#[cfg(test)]
mod tests;

use crate::{
    ControlVersion, ErrorAction, FileId, HostTaskId, NetworkCapabilities, PrincipalId,
    ProfileError, ProfileId, ProfileOptions, ServiceError, ShutdownState, SourceError,
    StoreFailure, TaskId,
};
use ito_domain::{Revision, Start};
use ito_libtorrent::DriverError;
use ito_runtime::WorkerError;
use std::{num::NonZeroU64, path::PathBuf, time::Duration};

fn invalid() -> ProfileError {
    ProfileError::Storage(StoreFailure::OutOfRange)
}

uniffi::checked_scalar!(PrincipalId, u64, get, new, invalid());
uniffi::checked_scalar!(ProfileId, u64, get, new, invalid());
uniffi::checked_scalar!(ControlVersion, u64, get, new, invalid());
uniffi::checked_scalar!(Revision, u64, get, new, invalid());
uniffi::checked_scalar!(NonZeroU64, u64, get, new, invalid());
uniffi::checked_scalar!(TaskId, u64, get, new, invalid());
uniffi::checked_scalar!(FileId, u64, get, new, invalid());
uniffi::checked_scalar!(NetworkCapabilities, u32, bits, from_bits, invalid());

uniffi::custom_type!(HostTaskId, String, {
    remote,
    lower: |key| key.to_string(),
    try_lift: |text| text.parse().map_err(|_| invalid().into()),
});

// Preserve an unrepresentable native name as absent. Substituting Unicode
// replacement characters could point at a different file.
uniffi::custom_type!(PathBuf, Option<String>, {
    remote,
    lower: |path| path.into_os_string().into_string().ok(),
    try_lift: |text| match text {
        Some(path) if !path.is_empty() && !path.contains('\0') => Ok(PathBuf::from(path)),
        _ => Err(invalid().into()),
    },
});

/// Local paths and optional admission settings. Providers come from the
/// host platform. Foreign values never supply callbacks or credentials.
#[derive(uniffi::Record)]
pub struct OpenInputs {
    /// Absolute path to the profile database.
    pub database: PathBuf,
    /// Absolute path to the private download root.
    pub root: PathBuf,
    /// Other private directories. Include every outstanding claim.
    pub additional: Vec<PathBuf>,
    /// Optional identity to verify on opening an existing profile.
    pub expected: Option<ProfileId>,
    /// Omit to use the ordinary profile wait budget.
    pub wait_budget: Option<Duration>,
}

uniffi::custom_type!(ProfileOptions, OpenInputs, {
    lower: |options| OpenInputs {
        database: options.database,
        root: options.root,
        additional: options.additional,
        expected: options.expected,
        wait_budget: Some(options.wait_budget),
    },
    try_lift: |input| {
        let mut options = ProfileOptions::new(input.database, input.root);
        if !input.additional.is_empty() {
            options = options.additional_roots(&input.additional)?;
        }
        if let Some(profile) = input.expected {
            options = options.expected(profile);
        }
        if let Some(budget) = input.wait_budget {
            options = options.wait_budget(budget);
        }
        Ok(options)
    },
});

#[uniffi::remote(Enum)]
enum Start {
    Run,
    Paused,
}

#[uniffi::remote(Enum)]
enum ShutdownState {
    Clean,
    Pending,
    TimedOut,
}

// Error details travel only out of the profile. Preserve the original
// category and its next action without exposing adapter diagnostics.
macro_rules! error_action {
    ($cause:ident, $category:ident) => {
        uniffi::custom_type!($cause, ErrorAction, {
            remote,
            lower: |cause| ProfileError::$category(cause).action(),
            try_lift: |_action| Err(invalid().into()),
        });
    };
}

error_action!(StoreFailure, Storage);
error_action!(ServiceError, Service);
error_action!(WorkerError, Worker);
error_action!(SourceError, Source);
error_action!(DriverError, Driver);
