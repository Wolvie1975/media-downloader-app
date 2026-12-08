//! Trust on first use, stored in `~/.config/ferry/known_hosts` (OpenSSH format).

use std::path::{Path, PathBuf};

use russh::keys::{HashAlg, PublicKey};

use crate::config::Config;
use crate::error::RemoteError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyDecision {
    Trusted,
    AskUser { fingerprint_sha256: String },
    Changed { old: String, new: String, line: usize },
}

#[derive(Debug, Clone)]
pub struct HostKeys {
    path: PathBuf,
}

pub fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

impl HostKeys {
    pub fn load() -> Result<Self, RemoteError> {
        let dir = Config::dir().map_err(|e| RemoteError::Local(std::io::Error::other(e.to_string())))?;
        Ok(Self::at(dir.join("known_hosts")))
    }

    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn check(&self, host: &str, port: u16, key: &PublicKey) -> HostKeyDecision {
        let known = russh::keys::known_hosts::known_host_keys_path(host, port, &self.path).unwrap_or_default();
        if known.iter().any(|(_, k)| k == key) {
            return HostKeyDecision::Trusted;
        }
        // Any other key on record for this host means the key changed.
        match known.first() {
            Some((line, old)) => HostKeyDecision::Changed {
                old: fingerprint(old),
                new: fingerprint(key),
                line: *line,
            },
            None => HostKeyDecision::AskUser {
                fingerprint_sha256: fingerprint(key),
            },
        }
    }

    pub fn trust(&self, host: &str, port: u16, key: &PublicKey) -> Result<(), RemoteError> {
        russh::keys::known_hosts::learn_known_hosts_path(host, port, key, &self.path)
            .map_err(|e| RemoteError::Local(std::io::Error::other(e.to_string())))
    }

    /// Trust a key carried in `RemoteError::HostKeyUnknown`.
    pub fn trust_openssh(&self, host: &str, port: u16, key_openssh: &str) -> Result<(), RemoteError> {
        let key = PublicKey::from_openssh(key_openssh).map_err(|e| RemoteError::Protocol(e.to_string()))?;
        self.trust(host, port, &key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const K1: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
    const K2: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA6rWI3G1sz07DnfFlrouTcysQlj2P+jpNSOEWD9OJ3X";

    #[test]
    fn tofu() {
        let dir = tempfile::tempdir().unwrap();
        let hk = HostKeys::at(dir.path().join("known_hosts"));
        let k1 = PublicKey::from_openssh(K1).unwrap();
        let k2 = PublicKey::from_openssh(K2).unwrap();
        assert!(matches!(
            hk.check("media.lan", 22, &k1),
            HostKeyDecision::AskUser { .. }
        ));
        hk.trust("media.lan", 22, &k1).unwrap();
        assert_eq!(hk.check("media.lan", 22, &k1), HostKeyDecision::Trusted);
        assert!(matches!(
            hk.check("media.lan", 22, &k2),
            HostKeyDecision::Changed { .. }
        ));
        // Port is part of the identity.
        assert!(matches!(
            hk.check("media.lan", 2222, &k1),
            HostKeyDecision::AskUser { .. }
        ));
        hk.trust_openssh("other", 22, K2).unwrap();
        assert_eq!(hk.check("other", 22, &k2), HostKeyDecision::Trusted);
    }
}
