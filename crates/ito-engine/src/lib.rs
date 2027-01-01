//! Plan commands from immutable facts. No function here calls storage or a driver.
//!
//! A caller must resolve request replay first, then recheck the returned plan
//! atomically when committing. Planning alone grants no right to write files.
//!
//! ```
//! use ito_domain::{ControlVersion, RequestId, Task};
//! use ito_engine::{PlanError, plan_remove};
//! use ito_ports::{acceptance::Remove, store::CommitPlan};
//!
//! fn remove_initial_task(task: &Task, request: RequestId) -> Result<CommitPlan, PlanError> {
//!     let command = Remove {
//!         request,
//!         task: task.execution().task,
//!         expected: ControlVersion::INITIAL,
//!     };
//!     plan_remove(command, Some(task))
//! }
//! ```
#![no_std]
#![forbid(unsafe_code)]

pub mod checkpoint;
mod commands;
pub mod control;
pub mod deletion;
mod dispatch;
pub mod drive;
mod error;
pub mod export;
pub mod network;
pub mod playback;
mod reconcile;
pub mod recovery;
pub mod sharing;

pub use commands::{
    plan_configure_sharing, plan_create, plan_pause, plan_remove, plan_request_recheck,
    plan_resume, plan_select,
};
pub use dispatch::plan_dispatch;
pub use error::PlanError;
pub use reconcile::reconcile_create;

#[cfg(test)]
mod fixtures;
