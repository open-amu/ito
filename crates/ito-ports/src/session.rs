//! Authenticated routing shared by create delivery, binding control and recovery.

use ito_domain::Session;

/// A single source of identity for all capabilities of a driver.
pub trait DriverSession {
    /// The authenticated session this adapter serves.
    fn session(&self) -> Session;
}

/// Resolve the adapter for an original session. A registry can expose a
/// concrete driver or a trait object covering precisely the needed operations.
/// A lookup must not keep a registry lock held across a call to the backend.
pub trait DriverResolver {
    /// The capabilities provided by a single resolved adapter.
    type Driver: DriverSession + ?Sized;

    /// Never substitute a replacement session for an unavailable one.
    fn resolve(&self, session: Session) -> Option<&Self::Driver>;
}

/// A single authenticated adapter is itself a one-session registry.
impl<D: DriverSession + ?Sized> DriverResolver for D {
    type Driver = D;

    fn resolve(&self, session: Session) -> Option<&D> {
        (self.session() == session).then_some(self)
    }
}
