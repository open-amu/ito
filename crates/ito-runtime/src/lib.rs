//! Local command orchestration. Planning runs outside the storage transaction.
//!
//! Construct a [`Service`] with a shared storage port and the active session.
//! Submit a [`ito_ports::acceptance::Request`] using [`ito_ports::acceptance::EngineService`].
//! An unknown commit outcome must be resolved with the original request ID.
#![forbid(unsafe_code)]

mod clock;
mod dispatch;
mod error;
pub mod lifecycle;
pub mod recovery;
mod service;

pub use clock::SystemClock;
pub use dispatch::{DeliveryError, Dispatcher};
pub use error::ServiceError;
pub use service::Service;
