//! The read-only remote API. There is deliberately no way to write to a server.

use std::time::SystemTime;

use tokio::io::AsyncWrite;
use tokio_util::sync::CancellationToken;

use crate::config::{Protocol, Site};
use crate::error::RemoteError;
use crate::hostkeys::HostKeys;
use crate::secrets::Secrets;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntryKind {
    Dir,
    File,
    Symlink,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEntry {
    pub name: String,
    /// Full normalized path.
    pub path: String,
    pub kind: EntryKind,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
}

impl RemoteEntry {
    pub fn is_dir(&self) -> bool {
        self.kind == EntryKind::Dir
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub total: u64,
    pub free: u64,
}

/// What `read_to` did. `started_at` is where the server started sending: 0 if it could not resume,
/// in which case the bytes before `offset` were read and dropped, so the sink still only gets
/// bytes from `offset` on. `bytes` is what was written to the sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadOutcome {
    pub started_at: u64,
    pub bytes: u64,
}

/// Progress callback: bytes of the file present locally so far (including the resumed part).
pub type ProgressFn = Box<dyn FnMut(u64) + Send>;

/// The local side of a download.
pub type Sink<'a> = &'a mut (dyn AsyncWrite + Unpin + Send);

/// Everything Ferry can do to a server. There is deliberately no way to write.
#[async_trait::async_trait]
pub trait RemoteFs: Send {
    async fn list(&mut self, dir: &str) -> Result<Vec<RemoteEntry>, RemoteError>;
    async fn stat(&mut self, path: &str) -> Result<RemoteEntry, RemoteError>;
    /// The server's real path for `path`, or None if the protocol can't say.
    async fn canonicalize(&mut self, path: &str) -> Result<Option<String>, RemoteError>;
    /// Stream `path` from byte `offset` into `sink`. Calls `progress` at most every 100 ms.
    async fn read_to(
        &mut self,
        path: &str,
        offset: u64,
        sink: Sink<'_>,
        progress: &mut ProgressFn,
        cancel: &CancellationToken,
    ) -> Result<ReadOutcome, RemoteError>;
    /// Free space for a root, if the protocol can report it.
    async fn usage(&mut self, root: &str) -> Result<Option<Usage>, RemoteError>;
    async fn close(&mut self);
}

/// Folders first, then by name, case-insensitive.
pub fn sort_entries(entries: &mut [RemoteEntry]) {
    entries.sort_by(|a, b| {
        b.is_dir()
            .cmp(&a.is_dir())
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// Connect using a site's settings. Path arguments are guarded by the caller (`Session`).
/// An unknown SFTP host key fails with `RemoteError::HostKeyUnknown`: the caller asks the
/// user, calls `HostKeys::trust`, and connects again.
pub async fn connect(site: &Site, secrets: &Secrets, hostkeys: &HostKeys) -> Result<Box<dyn RemoteFs>, RemoteError> {
    match site.protocol {
        Protocol::Sftp => Ok(Box::new(crate::sftp::SftpFs::connect(site, secrets, hostkeys).await?)),
        Protocol::Ftps | Protocol::Ftp => Ok(Box::new(crate::ftp::FtpFs::connect(site, secrets, hostkeys).await?)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(name: &str, kind: EntryKind) -> RemoteEntry {
        RemoteEntry {
            name: name.into(),
            path: format!("/r/{name}"),
            kind,
            size: None,
            modified: None,
        }
    }

    #[test]
    fn sort_order() {
        let mut v = vec![
            e("b.mkv", EntryKind::File),
            e("Zeta", EntryKind::Dir),
            e("A.mkv", EntryKind::File),
            e("alpha", EntryKind::Dir),
        ];
        sort_entries(&mut v);
        let names: Vec<_> = v.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["alpha", "Zeta", "A.mkv", "b.mkv"]);
    }
}
