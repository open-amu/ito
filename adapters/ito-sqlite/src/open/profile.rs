//! Resolve the storage identity under the same profile lock that protects
//! activation. Only explicit creation may mint a profile.

use super::{OpenMode, file, restore, schema};
use crate::{ProcessLock, Registration, Result, SqliteStore, StoreError, process_lock, writer};
use ito_ports::{
    clock::Clock,
    store::{History, ProfileId, StoreEpoch},
};
use rusqlite::Connection;
use std::path::Path;

/// Input to [`SqliteStore::open`]. Pass `None` or `Some(profile)` for
/// discovery, or an [`OpenMode`] for a host that tracks both IDs externally.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProfileIdentity {
    /// Read the active history. A supplied profile must match.
    Stored(Option<ProfileId>),
    /// Preserve the explicit host-managed create, open and activation modes.
    Explicit(OpenMode),
}

impl From<Option<ProfileId>> for ProfileIdentity {
    fn from(expected: Option<ProfileId>) -> Self {
        Self::Stored(expected)
    }
}

impl From<OpenMode> for ProfileIdentity {
    fn from(mode: OpenMode) -> Self {
        Self::Explicit(mode)
    }
}

pub(crate) enum Startup<'a> {
    Explicit(OpenMode),
    Open(Registration<'a>),
    Restore {
        backup: &'a Path,
        registration: Registration<'a>,
    },
}

impl Startup<'_> {
    pub(crate) fn create() -> Result<Self> {
        // Both fields must fit in positive signed SQLite integers.
        let raw = getrandom::u64().map_err(|_| StoreError::Configuration)?;
        let profile = ProfileId::new(raw & i64::MAX as u64).ok_or(StoreError::Configuration)?;
        let mode = OpenMode::Create {
            profile,
            epoch: StoreEpoch::new(1).ok_or(StoreError::OutOfRange)?,
        };
        Ok(Self::Explicit(mode))
    }

    #[cfg(windows)]
    fn allows_missing(&self) -> bool {
        matches!(
            self,
            Self::Explicit(OpenMode::Create { .. }) | Self::Restore { .. }
        )
    }

    fn resolve(
        self,
        path: &Path,
        clock: &dyn Clock,
        lock: Option<&mut process_lock::Reservation>,
    ) -> Result<OpenMode> {
        match self {
            Self::Explicit(mode) => Ok(mode),
            Self::Open(registration) => {
                let db = file::read_only(path)?;
                let history = identity(&db, registration.expected(), false)?;
                registration.check_claimed_roots(&db, history)?;
                Ok(OpenMode::Existing {
                    profile: history.profile,
                    epoch: history.epoch,
                })
            }
            Self::Restore {
                backup,
                registration,
            } => restore::replace(path, backup, registration, clock.now(), lock),
        }
    }
}

pub(super) fn identity(
    db: &Connection,
    expected: Option<ProfileId>,
    backup: bool,
) -> Result<History> {
    schema::read_version(db, backup)?;
    let (profile, store_epoch): (u64, u64) = db.query_row(
        "SELECT profile_id, store_epoch FROM store_meta WHERE singleton=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let profile = ProfileId::new(profile).ok_or(StoreError::Corrupt)?;
    if expected.is_some_and(|expected| profile != expected) {
        return Err(StoreError::WrongProfile);
    }
    let store_epoch = StoreEpoch::new(store_epoch)
        .filter(|value| i32::try_from(value.get()).is_ok())
        .ok_or(StoreError::Corrupt)?;
    Ok(History {
        profile,
        epoch: store_epoch,
    })
}

impl SqliteStore {
    /// Exclusively create a new database with a random profile ID.
    /// Inspect a failed reservation before retrying. Use [`Self::history`]
    /// to register the root and [`Self::close`] to drain the handle.
    pub fn create(path: &Path, clock: impl Clock + Send + Sync + 'static) -> Result<Self> {
        Self::start(path, Startup::create()?, clock, false).map(|(store, _)| store)
    }

    /// Open an existing local profile by its stored history, optionally
    /// checking its owner. Missing files fail. [`OpenMode`] still supports
    /// host-provided identities. A second writer gets [`StoreError::Busy`].
    /// On Windows use a private local NTFS directory. Linked files or
    /// untrusted inheritance fail with [`StoreError::Configuration`].
    pub fn open(
        path: &Path,
        identity: impl Into<ProfileIdentity>,
        clock: impl Clock + Send + Sync + 'static,
    ) -> Result<Self> {
        let startup = match identity.into() {
            ProfileIdentity::Explicit(mode) => Startup::Explicit(mode),
            ProfileIdentity::Stored(expected) => Startup::Open(expected.into()),
        };
        Self::start(path, startup, clock, false).map(|(store, _)| store)
    }

    /// Install a separate backup without consuming it. Preserve the old
    /// database and journals. Rotate history and revoke prior grants.
    /// Inspect a temporary copy and reject any readable foreign owner.
    /// If the old epoch is lost, the backup and clock set the lower bound.
    /// After interruption inspect [`Self::open`] first. Retry a missing
    /// installation with the same backup. Each successful restore is new.
    pub fn restore(
        path: &Path,
        backup: &Path,
        expected: Option<ProfileId>,
        clock: impl Clock + Send + Sync + 'static,
    ) -> Result<Self> {
        Self::start(
            path,
            Startup::Restore {
                backup,
                registration: expected.into(),
            },
            clock,
            false,
        )
        .map(|(store, _)| store)
    }

    pub(crate) fn start(
        path: &Path,
        startup: Startup<'_>,
        clock: impl Clock + Send + Sync + 'static,
        managed: bool,
    ) -> Result<(Self, Option<ProcessLock>)> {
        file::check_build()?;
        #[cfg(not(windows))]
        let path = file::local_path(path)?;
        #[cfg(windows)]
        let (path, pins) = file::windows::profile_path(path, startup.allows_missing())?;
        let owner = writer::lock(&path)?;
        let mut reservation = process_lock::reserve(&path, managed)?;
        // The lock retains the private directory. Replacement also needs
        // the main handle to relinquish its denial of delete sharing.
        #[cfg(windows)]
        if matches!(startup, Startup::Restore { .. }) {
            drop(pins);
        }
        let replacement = matches!(startup, Startup::Restore { .. });
        let mode = startup.resolve(
            &path,
            &clock,
            if managed { reservation.as_mut() } else { None },
        )?;
        let history = match mode {
            OpenMode::Create {
                profile,
                epoch: store_epoch,
            }
            | OpenMode::Existing {
                profile,
                epoch: store_epoch,
            }
            | OpenMode::Restore {
                profile,
                epoch: store_epoch,
                ..
            } => History {
                profile,
                epoch: store_epoch,
            },
        };
        let fresh = replacement || !matches!(mode, OpenMode::Existing { .. });
        let result = super::writer(&path, mode)
            .and_then(|db| {
                #[cfg(test)]
                process_lock::cut("activation");
                Self::launch(&path, db, owner, history, managed && !fresh, clock)
            })
            .and_then(|mut store| {
                #[cfg(test)]
                process_lock::cut("restart");
                let lock = match reservation {
                    Some(guard) => guard.activate(&path, &mut store, managed)?,
                    None => None,
                };
                Ok((store, lock))
            });
        // A published replacement survives failure to start the worker.
        result.map_err(|error| {
            if replacement {
                StoreError::OutcomeUnknown
            } else {
                error
            }
        })
    }
}
