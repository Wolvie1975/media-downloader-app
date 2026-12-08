//! Passwords and key passphrases: the system keyring (Secret Service), never the config file.
//! Session-only secrets (typed in the connect field, not saved) live in memory.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use crate::error::RemoteError;

const SERVICE: &str = "ferry";

/// A secret that never prints itself.
#[derive(Clone, PartialEq, Eq)]
pub struct Redacted(String);

impl Redacted {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

impl fmt::Display for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

#[derive(Clone, Default)]
pub struct Secrets {
    memory: Arc<Mutex<HashMap<String, Redacted>>>,
    /// Tests and the CLI can turn the keyring off.
    no_keyring: bool,
}

fn key_account(site_id: &str) -> String {
    format!("{site_id}:key")
}

impl Secrets {
    pub fn new() -> Self {
        Self::default()
    }

    /// Memory only: nothing is read from or written to the keyring.
    pub fn memory_only() -> Self {
        Self {
            no_keyring: true,
            ..Self::default()
        }
    }

    pub fn password(&self, site_id: &str) -> Result<Option<Redacted>, RemoteError> {
        self.get(site_id)
    }

    pub fn key_passphrase(&self, site_id: &str) -> Result<Option<Redacted>, RemoteError> {
        self.get(&key_account(site_id))
    }

    /// Save to the keyring.
    pub fn set_password(&self, site_id: &str, pw: &str) -> Result<(), RemoteError> {
        self.set(site_id, pw)
    }

    pub fn set_key_passphrase(&self, site_id: &str, pp: &str) -> Result<(), RemoteError> {
        self.set(&key_account(site_id), pp)
    }

    /// Keep for this run only (not saved).
    pub fn remember_password(&self, site_id: &str, pw: &str) {
        self.remember(site_id, pw)
    }

    pub fn remember_key_passphrase(&self, site_id: &str, pp: &str) {
        self.remember(&key_account(site_id), pp)
    }

    /// Remove a site's password and passphrase from memory and the keyring.
    pub fn forget(&self, site_id: &str) -> Result<(), RemoteError> {
        for account in [site_id.to_string(), key_account(site_id)] {
            self.lock().remove(&account);
            if !self.no_keyring {
                match entry(&account)?.delete_credential() {
                    Ok(()) | Err(keyring::Error::NoEntry) => {}
                    Err(e) => return Err(RemoteError::Keyring(e.to_string())),
                }
            }
        }
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Redacted>> {
        self.memory.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn remember(&self, account: &str, value: &str) {
        self.lock().insert(account.into(), Redacted::new(value));
    }

    fn get(&self, account: &str) -> Result<Option<Redacted>, RemoteError> {
        if let Some(v) = self.lock().get(account) {
            return Ok(Some(v.clone()));
        }
        if self.no_keyring {
            return Ok(None);
        }
        match entry(account)?.get_password() {
            Ok(v) => {
                let v = Redacted::new(v);
                self.lock().insert(account.into(), v.clone());
                Ok(Some(v))
            }
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(RemoteError::Keyring(e.to_string())),
        }
    }

    fn set(&self, account: &str, value: &str) -> Result<(), RemoteError> {
        self.remember(account, value);
        if self.no_keyring {
            return Ok(());
        }
        entry(account)?
            .set_password(value)
            .map_err(|e| RemoteError::Keyring(e.to_string()))
    }
}

fn entry(account: &str) -> Result<keyring::Entry, RemoteError> {
    keyring::Entry::new(SERVICE, account).map_err(|e| RemoteError::Keyring(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacted_never_prints() {
        let r = Redacted::new("hunter2");
        assert_eq!(format!("{r} {r:?}"), "*** ***");
        assert!(!format!("{:?}", Some(r)).contains("hunter2"));
    }

    #[test]
    fn memory_only_secrets() {
        let s = Secrets::memory_only();
        assert!(s.password("a").unwrap().is_none());
        s.set_password("a", "pw").unwrap();
        s.remember_key_passphrase("a", "pp");
        assert_eq!(s.password("a").unwrap().unwrap().expose(), "pw");
        assert_eq!(s.key_passphrase("a").unwrap().unwrap().expose(), "pp");
        s.forget("a").unwrap();
        assert!(s.password("a").unwrap().is_none());
    }
}
