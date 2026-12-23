//! Each worker borrows the test host and the driver or survey for one pass.
//! A fixture never needs to own a driver that calls back into the fixture.

use ito_ports::{control::ControlDriver, delivery::CreateDriver, session::DriverResolver};
use ito_runtime::{Controls, Delivery, Network, Recovery};
use ito_sqlite::SqliteStore;

use super::Host;

impl Host {
    /// Inspect profile policy and assess bindings without starting a session.
    pub fn network(&self) -> Network<'_, SqliteStore> {
        Network::new(self.store.as_ref(), self.history, &self.scheduler)
    }

    /// Use the original session for both create delivery and inventory.
    pub fn delivery<'a, R>(&'a self, drivers: &'a R) -> Delivery<'a, SqliteStore, R>
    where
        R: DriverResolver<Driver: CreateDriver> + ?Sized,
    {
        Delivery::new(self.store.as_ref(), self.history, drivers, &self.scheduler)
    }

    /// Keep the same monotonic origin even when replacing the worker.
    pub fn checkpoints<'a, R>(
        &'a self,
        drivers: &'a R,
    ) -> ito_runtime::Checkpoints<'a, SqliteStore, R>
    where
        R: DriverResolver<Driver: ito_ports::checkpoint::CheckpointDriver> + ?Sized,
    {
        ito_runtime::Checkpoints::new(
            self.store.as_ref(),
            self.history,
            drivers,
            &self.scheduler,
            &self.elapsed,
        )
    }

    /// Reuse the same monotonic origin for the final fenced sample.
    pub fn managed_shutdown<'a, R, F>(
        &'a self,
        drivers: &'a R,
        root: &'a F,
        bindings: &[ito_domain::Binding],
    ) -> Result<
        ito_runtime::shutdown::ManagedShutdown<'a, SqliteStore, R, F>,
        ito_runtime::WorkerError,
    >
    where
        R: DriverResolver<Driver: ito_ports::shutdown::ShutdownDriver> + ?Sized,
        F: ito_ports::files::FileRoot,
    {
        ito_runtime::shutdown::ManagedShutdown::new(
            self.store.as_ref(),
            self.history,
            &self.scheduler,
            drivers,
            &self.elapsed,
            root,
            bindings,
        )
    }

    /// Only binding control is needed for this worker.
    pub fn controls<'a, R>(&'a self, drivers: &'a R) -> Controls<'a, SqliteStore, R>
    where
        R: DriverResolver<Driver: ControlDriver> + ?Sized,
    {
        Controls::new(self.store.as_ref(), self.history, drivers, &self.scheduler)
    }

    /// The supplied source determines whether this pass can survey or drive a page.
    pub fn recovery<'a, R: ?Sized>(&'a self, source: &'a R) -> Recovery<'a, SqliteStore, R> {
        Recovery::new(self.store.as_ref(), self.history, source, &self.scheduler)
    }
}
