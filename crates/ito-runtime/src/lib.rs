//! Commands and host work have distinct capabilities. Planning and driver
//! calls always run outside the storage transaction.
//!
//! Use [`Delivery`] for creates and their evidence, [`Controls`] for one
//! binding, and [`Recovery`] for startup, surveys and release. All lookups
//! use [`ito_ports::session::DriverResolver`] for the original session.
//!
//! Construct a [`Service`] with a shared storage port and the active session.
//! Submit a [`ito_ports::acceptance::Request`] using [`ito_ports::acceptance::EngineService`].
//! An unknown commit outcome must be resolved with the original request ID.
#![forbid(unsafe_code)]

mod clock;
mod controls;
mod delivery;
mod recovery;
mod routing;
mod service;
mod service_error;
mod worker_error;

pub use clock::SystemClock;
pub use controls::Controls;
pub use delivery::Delivery;
pub use recovery::{Recovered, Recovery, RecoveryState};
pub use service::Service;
pub use service_error::ServiceError;
pub use worker_error::WorkerError;
