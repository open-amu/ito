//! Opening a store, validating its format, upgrading it and activating backups.

mod catalog;
mod files;
mod fixtures;
pub(super) mod interruption;
mod profile;
mod restore;
mod upgrades;
mod validation;

use ito_ports::store::{ProfileId, StoreEpoch};

use super::OpenMode;

fn profile(id: u64) -> ProfileId {
    ProfileId::new(id).expect("positive profile")
}

fn epoch(id: u64) -> StoreEpoch {
    StoreEpoch::new(id).expect("positive epoch")
}

fn create_mode() -> OpenMode {
    OpenMode::Create {
        profile: profile(7),
        epoch: epoch(11),
    }
}

fn existing_mode() -> OpenMode {
    OpenMode::Existing {
        profile: profile(7),
        epoch: epoch(11),
    }
}

fn restore_mode(next: u64) -> OpenMode {
    OpenMode::Restore {
        profile: profile(7),
        previous: epoch(11),
        epoch: epoch(next),
    }
}
