//! Public service fixtures. Each database has its own directory and adjustable clock.

mod client;
pub mod crash;
mod database;
mod delivery;
pub mod fake;
mod observation;
pub mod sources;

pub use client::Client;
pub use database::{Database, Host};
pub use delivery::writer;
pub use observation::Totals;

/// An empty registry leaves all original sessions offline.
pub struct Offline;

impl ito_ports::session::DriverResolver for Offline {
    type Driver = dyn ito_ports::recovery::RecoveryDriver;

    fn resolve(&self, _: ito_domain::Session) -> Option<&Self::Driver> {
        None
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod directory;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub use directory::{ManagedDir, create_private_directory, managed_root};

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub mod managed;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub mod selection;
