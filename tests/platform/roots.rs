//! A concurrent owner must never obtain a writable handle through an alias or nested root.
#![cfg(any(target_os = "linux", target_os = "macos"))]

#[path = "roots/audit.rs"]
mod audit;
#[path = "roots/leases.rs"]
mod leases;
#[path = "roots/paths.rs"]
mod paths;
#[path = "roots/payloads.rs"]
mod payloads;
#[path = "roots/registration.rs"]
mod registration;

use ito_fs::Root;
use ito_ports::{
    files::{FileKind, Target},
    store::ProfileId,
};
use tempfile::{TempDir, tempdir};

fn profile(number: u64) -> ProfileId {
    ProfileId::new(number).expect("positive profile")
}

fn registered() -> (TempDir, Root) {
    let temp = tempdir().expect("temporary root");
    let root = Root::register(temp.path(), profile(1)).expect("register private root");
    (temp, root)
}

fn payload(path: &str) -> Target {
    Target {
        path: path.to_owned(),
        kind: FileKind::Payload,
    }
}
