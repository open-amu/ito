//! Package only the managed profile. All calls and object lifetimes belong
//! to the existing facade, even when linked as a static library.
#![cfg(feature = "bindings")]

pub use ito_profile::*;
ito_profile::uniffi_reexport_scaffolding!();
