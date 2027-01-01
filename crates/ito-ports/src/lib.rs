//! Contracts grouped by use case. Each use case owns its values and storage
//! port. Shared plans, session identity and clocks stay independent of adapters.
//!
//! ```
//! use ito_domain::{ControlVersion, RequestId, TaskId};
//! use ito_ports::acceptance::Remove;
//!
//! let command = Remove {
//!     request: RequestId::new(10).expect("valid request"),
//!     task: TaskId::new(3).expect("valid task"),
//!     expected: ControlVersion::INITIAL,
//! };
//! assert_eq!(command.task.get(), 3);
//! ```
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod identity;

pub mod acceptance;
pub mod checkpoint;
pub mod clock;
pub mod control;
pub mod deletion;
pub mod delivery;
pub mod export;
pub mod files;
pub mod network;
pub mod playback;
pub mod recovery;
pub mod session;
pub mod sharing;
pub mod shutdown;
pub mod sources;
pub mod store;
pub mod watch;
