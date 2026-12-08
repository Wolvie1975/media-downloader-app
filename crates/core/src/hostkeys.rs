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

/// Marks a `HostKeyUnknown::pin` that is an FTPS certificate fingerprint.
pub const CERT_PIN_PREFIX: &str = "x509 ";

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

    /// Trust the `pin` carried in `RemoteError::HostKeyUnknown`: an SSH key or an FTPS certificate.
    pub fn trust_pin(&self, host: &str, port: u16, pin: &str) -> Result<(), RemoteError> {
        if let Some(fp) = pin.strip_prefix(CERT_PIN_PREFIX) {
            return self.trust_cert(host, port, fp);
        }
        let key = PublicKey::from_openssh(pin).map_err(|e| RemoteError::Protocol(e.to_string()))?;
        self.trust(host, port, &key)
    }

    /// `known_certs`, next to `known_hosts`: lines of `host:port SHA256:<hex>`.
    fn certs_path(&self) -> PathBuf {
        self.path.with_file_name("known_certs")
    }

    fn cert_lines(&self) -> Vec<(usize, String, String)> {
        let text = std::fs::read_to_string(self.certs_path()).unwrap_or_default();
        text.lines()
            .enumerate()
            .filter_map(|(i, l)| {
                let (who, fp) = l.trim().split_once(' ')?;
                Some((i + 1, who.to_string(), fp.trim().to_string()))
            })
            .collect()
    }

    /// Check an FTPS certificate fingerprint ("SHA256:<hex>").
    pub fn check_cert(&self, host: &str, port: u16, fp: &str) -> HostKeyDecision {
        let who = format!("{host}:{port}");
        let known: Vec<_> = self.cert_lines().into_iter().filter(|(_, w, _)| *w == who).collect();
        if known.iter().any(|(_, _, f)| f == fp) {
            return HostKeyDecision::Trusted;
        }
        match known.first() {
            Some((line, _, old)) => HostKeyDecision::Changed {
                old: old.clone(),
                new: fp.into(),
                line: *line,
            },
            None => HostKeyDecision::AskUser {
                fingerprint_sha256: fp.into(),
            },
        }
    }

    pub fn trust_cert(&self, host: &str, port: u16, fp: &str) -> Result<(), RemoteError> {
        use std::io::Write;
        let path = self.certs_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(RemoteError::Local)?;
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(RemoteError::Local)?;
        writeln!(f, "{host}:{port} {fp}").map_err(RemoteError::Local)
    }

    pub fn certs_file(&self) -> PathBuf {
        self.certs_path()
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
        hk.trust_pin("other", 22, K2).unwrap();
        assert_eq!(hk.check("other", 22, &k2), HostKeyDecision::Trusted);
    }

    #[test]
    fn cert_pins() {
        let dir = tempfile::tempdir().unwrap();
        let hk = HostKeys::at(dir.path().join("known_hosts"));
        assert!(matches!(
            hk.check_cert("nas", 21, "SHA256:aa"),
            HostKeyDecision::AskUser { .. }
        ));
        hk.trust_pin("nas", 21, &format!("{CERT_PIN_PREFIX}SHA256:aa")).unwrap();
        assert_eq!(hk.check_cert("nas", 21, "SHA256:aa"), HostKeyDecision::Trusted);
        assert!(matches!(
            hk.check_cert("nas", 21, "SHA256:bb"),
            HostKeyDecision::Changed { line: 1, .. }
        ));
        assert!(matches!(
            hk.check_cert("nas", 2121, "SHA256:aa"),
            HostKeyDecision::AskUser { .. }
        ));
    }
}
