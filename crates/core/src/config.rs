//! `~/.config/ferry/config.toml`: transfer settings, local drives and sites.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::ConfigError;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct Config {
    pub transfers: TransferConfig,
    pub local: LocalConfig,
    /// Last local folder shown in "This computer".
    pub last_local_dir: Option<PathBuf>,
    /// How server folders are ordered.
    pub remote_sort: SortOrder,
    pub sites: Vec<Site>, // TOML arrays of tables stay last
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TransferConfig {
    /// Parallel downloads, 1..=4.
    pub workers: usize,
    pub on_exists: OnExists,
    /// Set the local file's mtime to the remote one.
    pub keep_mtime: bool,
}

impl Default for TransferConfig {
    fn default() -> Self {
        Self {
            workers: 2,
            on_exists: OnExists::Ask,
            keep_mtime: true,
        }
    }
}

impl TransferConfig {
    pub fn workers(&self) -> usize {
        self.workers.clamp(1, 4)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct LocalConfig {
    /// Mount points to show as drive cards. Empty = all real drives.
    pub drives: Vec<PathBuf>,
}

/// Order of a folder listing. Name and Largest keep folders first; the date orders mix
/// folders and files, so a new download folder is at the top too.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    #[default]
    Name,
    Newest,
    Oldest,
    Largest,
}

impl SortOrder {
    pub const ALL: [SortOrder; 4] = [
        SortOrder::Name,
        SortOrder::Newest,
        SortOrder::Oldest,
        SortOrder::Largest,
    ];
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum OnExists {
    #[default]
    Ask,
    Skip,
    Overwrite,
    Rename,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Site {
    /// Stable slug, e.g. "media-lan".
    pub id: String,
    pub name: String,
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: AuthMethod,
    /// Allowed remote roots. Empty = the whole server.
    #[serde(default)]
    pub roots: Vec<Root>,
    /// Default local download folder for this site.
    #[serde(default)]
    pub download_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Sftp,
    Ftps,
    Ftp,
}

impl Protocol {
    pub fn default_port(self) -> u16 {
        match self {
            Protocol::Sftp => 22,
            Protocol::Ftps | Protocol::Ftp => 21,
        }
    }

    pub fn scheme(self) -> &'static str {
        match self {
            Protocol::Sftp => "sftp",
            Protocol::Ftps => "ftps",
            Protocol::Ftp => "ftp",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Protocol::Sftp => "SFTP",
            Protocol::Ftps => "FTPS",
            Protocol::Ftp => "FTP",
        }
    }

    /// Plain FTP sends everything in the clear.
    pub fn insecure(self) -> bool {
        self == Protocol::Ftp
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum AuthMethod {
    /// Password in the keyring under service "ferry", account "<site id>".
    Password,
    /// SSH key file; passphrase (if any) in the keyring under "<site id>:key".
    Key { path: PathBuf },
    /// SSH agent (SSH_AUTH_SOCK).
    Agent,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Root {
    /// "Media 1"
    pub label: String,
    /// "/mnt/media1": absolute, no trailing slash.
    pub path: String,
}

impl Config {
    /// `~/.config/ferry`
    pub fn dir() -> Result<PathBuf, ConfigError> {
        directories::ProjectDirs::from("", "", "ferry")
            .map(|d| d.config_dir().to_path_buf())
            .ok_or(ConfigError::NoHome)
    }

    pub fn path() -> Result<PathBuf, ConfigError> {
        Ok(Self::dir()?.join("config.toml"))
    }

    /// Load the config, creating it with defaults on first run.
    pub fn load() -> Result<Config, ConfigError> {
        let path = Self::path()?;
        if !path.exists() {
            let cfg = Config::default();
            cfg.save_to(&path)?;
            return Ok(cfg);
        }
        Self::load_from(&path)
    }

    pub fn load_from(path: &Path) -> Result<Config, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Io {
            path: path.into(),
            source,
        })?;
        toml::from_str(&text).map_err(|source| ConfigError::Parse {
            path: path.into(),
            source,
        })
    }

    pub fn save(&self) -> Result<(), ConfigError> {
        self.save_to(&Self::path()?)
    }

    /// Write to a temp file in the same folder, then rename over the target.
    pub fn save_to(&self, path: &Path) -> Result<(), ConfigError> {
        let io = |source| ConfigError::Io {
            path: path.into(),
            source,
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let text = toml::to_string_pretty(self)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).map_err(io)?;
        std::fs::rename(&tmp, path).map_err(io)
    }

    pub fn site(&self, id: &str) -> Option<&Site> {
        self.sites.iter().find(|s| s.id == id)
    }
}

/// A slug for a new site id: lowercase letters, digits and '-'.
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() { "site".into() } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trip() {
        let toml = toml::to_string(&Config::default()).unwrap();
        let back: Config = toml::from_str(&toml).unwrap();
        assert_eq!(back.transfers.workers, 2);
    }

    #[test]
    fn config_round_trip_with_site() {
        let mut cfg = Config::default();
        cfg.sites.push(Site {
            id: "media-lan".into(),
            name: "media.lan".into(),
            protocol: Protocol::Sftp,
            host: "media.lan".into(),
            port: 22,
            user: "ferry".into(),
            auth: AuthMethod::Key {
                path: "/home/u/.ssh/id_ed25519".into(),
            },
            roots: vec![Root {
                label: "Media 1".into(),
                path: "/mnt/media1".into(),
            }],
            download_dir: None,
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        cfg.save_to(&path).unwrap();
        assert_eq!(Config::load_from(&path).unwrap(), cfg);
    }

    #[test]
    fn slugs() {
        assert_eq!(slugify("media.lan"), "media-lan");
        assert_eq!(slugify("  My NAS!! "), "my-nas");
        assert_eq!(slugify("..."), "site");
    }
}
