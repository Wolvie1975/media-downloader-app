use thiserror::Error;

/// A remote path or name that Ferry refuses to use.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum GuardError {
    #[error("remote path must be absolute: {0}")]
    NotAbsolute(String),
    #[error("remote path climbs above /: {0}")]
    AboveRoot(String),
    #[error("{0} is outside this site's allowed drives")]
    OutsideRoots(String),
    #[error("unsafe file name: {0:?}")]
    UnsafeName(String),
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("no home directory found for the config file")]
    NoHome,
    #[error("config file {path}: {source}")]
    Io {
        path: std::path::PathBuf,
        source: std::io::Error,
    },
    #[error("config file {path} is not valid TOML: {source}")]
    Parse {
        path: std::path::PathBuf,
        source: toml::de::Error,
    },
    #[error("could not write config: {0}")]
    Serialize(#[from] toml::ser::Error),
}

/// Anything that can go wrong talking to a server.
#[derive(Debug, Error)]
pub enum RemoteError {
    #[error(transparent)]
    Guard(#[from] GuardError),
    #[error("first connection to {host}:{port}; key fingerprint {fingerprint}")]
    /// `pin` is what `HostKeys::trust_pin` saves: an OpenSSH public key, or an FTPS certificate pin.
    HostKeyUnknown {
        host: String,
        port: u16,
        fingerprint: String,
        pin: String,
    },
    #[error(
        "the host key for {host}:{port} has CHANGED. Saved: {old}. Offered: {new}. \
         If this is expected, remove line {line} of {file}"
    )]
    HostKeyChanged {
        host: String,
        port: u16,
        old: String,
        new: String,
        line: usize,
        file: String,
    },
    #[error("login failed for {0}")]
    Auth(String),
    #[error("no saved {0}; enter it in the Site Manager")]
    MissingSecret(&'static str),
    #[error("keyring: {0}")]
    Keyring(String),
    #[error("network: {0}")]
    Network(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("server: {0}")]
    Protocol(String),
    #[error("local file: {0}")]
    Local(#[source] std::io::Error),
    #[error("{0} is not supported")]
    Unsupported(&'static str),
    #[error("cancelled")]
    Cancelled,
}

impl RemoteError {
    /// Worth one automatic retry: the connection or server hiccupped.
    pub fn is_retryable(&self) -> bool {
        matches!(self, RemoteError::Network(_))
    }
}
