//! Commands and host work have distinct capabilities. Planning and driver
//! calls always run outside the storage transaction.
//!
//! Use [`Delivery`] for creates and their evidence, [`Controls`] for one
//! binding, [`Checkpoints`] for durable observations and verified restarts,
//! [`Retirements`] to replace a writer without dispatching a new one,
//! and [`Recovery`] for startup, surveys and release. All lookups
//! use [`ito_ports::session::DriverResolver`] for the original session.
//! Construct each worker with its store, history and borrowed resolver.
//! A restore survey uses its own [`ito_ports::recovery::RecoverySurvey`]
//! in place of a resolver and needs no access to driver calls.
//!
//! Construct a [`Service`] with a shared storage port and either one session
//! per new task or the host's fixed session.
//! Submit a [`ito_ports::acceptance::Request`] using [`ito_ports::acceptance::EngineService`].
//! An unknown commit outcome must be resolved with the original request ID.
#![forbid(unsafe_code)]

mod checkpoint;
pub use checkpoint::{
    Checkpoints, Periodic, PickerSample, RecheckProgress, RecheckState, Retirements, VerifiedBytes,
};
mod clock;
mod control;
mod deletion;
pub use deletion::Deletion;
mod delivery;
mod export;
pub use export::Export;
mod files;
mod network;
pub mod playback;
pub use ito_engine::network::NetworkProgress;
pub use network::{
    AnnounceProgress, Network, NetworkSnapshot, NetworkTarget, TrackerSlot, TrackerTarget,
};
pub use playback::Playback;
mod recovery;
mod routing;
pub mod scheduler;
mod service;
mod service_error;
pub mod shutdown;
pub mod watch;
mod worker_error;

pub use clock::{ElapsedClock, SystemClock};
pub use control::Controls;
pub use delivery::Delivery;
pub use files::{
    AddInput, Files, LocatedFiles, Replacement, SourceAccess, SourceAdmissionError, Sources,
};
pub use recovery::{Recovered, Recovery, RecoveryState};
pub use routing::registration_session;
pub use service::Service;
pub use service_error::ServiceError;
pub use watch::Watch;
pub use worker_error::WorkerError;
