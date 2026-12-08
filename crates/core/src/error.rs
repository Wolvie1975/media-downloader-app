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
