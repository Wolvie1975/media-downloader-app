//! Ferry core: protocols, path guard, transfers and local drives. No UI.
//!
//! Ferry only ever reads from a server. Nothing in this crate can write to one.

pub mod config;
pub mod error;
pub mod guard;
pub mod local_names;

pub use config::{AuthMethod, Config, OnExists, Protocol, Root, Site, TransferConfig};
pub use error::{ConfigError, GuardError};
