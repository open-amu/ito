//! Keep language conversions independent of the managed host.
#![cfg(feature = "bindings")]

pub use uniffi::*;

/// Use a scalar's existing checked constructor in the receiving crate.
/// Keep domain invariants and the caller's typed error out of this adapter.
#[macro_export]
macro_rules! checked_scalar {
    ($name:ident, $wire:ty, $get:ident, $new:ident, $invalid:expr) => {
        $crate::custom_type!($name, $wire, {
            remote,
            lower: |value| value.$get(),
            try_lift: |raw| $name::$new(raw).ok_or_else(|| $crate::deps::anyhow::Error::new($invalid)),
        });
    };
}
