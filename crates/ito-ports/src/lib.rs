//! Values crossing the engine boundary. These contracts perform no I/O.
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

pub mod acceptance;
pub mod clock;
pub mod delivery;
pub mod driver;
mod identity;
pub mod lifecycle;
pub mod store;
