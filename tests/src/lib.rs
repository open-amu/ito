//! Public service fixtures. Each database has its own directory and adjustable clock.

mod client;
mod database;
mod delivery;
pub mod fake;
mod observation;

pub use client::Client;
pub use database::{Database, Host};
pub use delivery::writer;
pub use observation::Totals;
