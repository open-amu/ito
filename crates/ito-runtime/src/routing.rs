//! Resolution is a host capability. Check the adapter's own identity even
//! when the registry says it found the requested session.

use ito_domain::Session;
use ito_ports::session::{DriverResolver, DriverSession};

use crate::WorkerError;

pub(crate) fn resolve<R: DriverResolver + ?Sized>(
    drivers: &R,
    session: Session,
) -> Result<&R::Driver, WorkerError> {
    drivers
        .resolve(session)
        .filter(|driver| driver.session() == session)
        .ok_or(WorkerError::DriverNotBuilt(session))
}
