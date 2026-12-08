//! Ferry core: protocols, path guard, transfers and local drives. No UI.
//!
//! Ferry only ever reads from a server. Nothing in this crate can write to one.

pub mod config;
pub mod drives;
pub mod error;
pub mod filezilla;
mod ftp;
pub mod guard;
pub mod hostkeys;
pub mod local_names;
pub mod logging;
pub mod remote;
pub mod secrets;
pub mod session;
mod sftp;
pub mod transfer;

pub use config::{AuthMethod, Config, OnExists, Protocol, Root, Site, SortOrder, TransferConfig};
pub use error::{ConfigError, GuardError, RemoteError};
pub use hostkeys::{HostKeyDecision, HostKeys};
pub use remote::{EntryKind, ReadOutcome, RemoteEntry, Usage};
pub use secrets::{Redacted, Secrets};
pub use session::Session;
