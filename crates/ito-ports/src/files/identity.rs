//! Persistent object tokens are issued at creation. Device and inode numbers
//! used to validate open descriptors never cross the adapter boundary.

use core::num::NonZeroU128;

/// Random token for one registered root, container or file.
///
/// ```
/// use ito_ports::files::FileIdentity;
/// let token = FileIdentity::new(42).unwrap();
/// assert_eq!(token.get(), 42);
/// assert!(FileIdentity::new(0).is_none());
/// ```
/// ```compile_fail
/// use ito_ports::files::FileIdentity;
/// let token = FileIdentity::new(42).unwrap();
/// assert_eq!(token.get(), 42);
/// assert!(FileIdentity::new(0).is_none());
/// let _ = token.0;
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct FileIdentity(NonZeroU128);

impl FileIdentity {
    /// Decode a persisted token. Zero never identifies a managed object.
    pub fn new(token: u128) -> Option<Self> {
        NonZeroU128::new(token).map(Self)
    }

    /// Raw token for lossless storage and handoff.
    pub fn get(self) -> u128 {
        self.0.get()
    }
}
