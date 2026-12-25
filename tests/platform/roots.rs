//! A concurrent owner must never obtain a writable handle through an alias or nested root.
#![cfg(any(target_os = "linux", target_os = "macos", windows))]

#[path = "roots/audit.rs"]
mod audit;
#[path = "roots/drift.rs"]
mod drift;
#[path = "roots/leases.rs"]
mod leases;
#[path = "roots/paths.rs"]
mod paths;
#[path = "roots/payloads.rs"]
mod payloads;
#[path = "roots/registration.rs"]
mod registration;
#[cfg(windows)]
#[path = "roots/windows.rs"]
mod windows;

use ito_contracts::ManagedDir;
use ito_fs::Root;
use ito_ports::{
    files::{FileKind, Target},
    store::ProfileId,
};

fn profile(number: u64) -> ProfileId {
    ProfileId::new(number).expect("positive profile")
}

fn registered() -> (ManagedDir, Root) {
    ito_contracts::managed_root(profile(1))
}

fn payload(path: &str) -> Target {
    Target {
        path: path.to_owned(),
        kind: FileKind::Payload,
    }
}
