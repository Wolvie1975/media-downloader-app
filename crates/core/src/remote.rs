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
    sort_entries_by(entries, crate::config::SortOrder::Name);
}

/// Order a listing. Entries without a date go last in both date orders.
pub fn sort_entries_by(entries: &mut [RemoteEntry], order: crate::config::SortOrder) {
    use crate::config::SortOrder;
    use std::cmp::Ordering;
    let by_name = |a: &RemoteEntry, b: &RemoteEntry| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    };
    let dirs_first = |a: &RemoteEntry, b: &RemoteEntry| b.is_dir().cmp(&a.is_dir());
    let dated = |a: Option<SystemTime>, b: Option<SystemTime>, newest: bool| match (a, b) {
        (Some(x), Some(y)) if newest => y.cmp(&x),
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    };
    entries.sort_by(|a, b| match order {
        SortOrder::Name => dirs_first(a, b).then_with(|| by_name(a, b)),
        SortOrder::Newest => dated(a.modified, b.modified, true).then_with(|| by_name(a, b)),
        SortOrder::Oldest => dated(a.modified, b.modified, false).then_with(|| by_name(a, b)),
        SortOrder::Largest => dirs_first(a, b)
            .then_with(|| b.size.unwrap_or(0).cmp(&a.size.unwrap_or(0)))
            .then_with(|| by_name(a, b)),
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

    #[test]
    fn sort_by_date_and_size() {
        use crate::config::SortOrder;
        let t = |secs| Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs));
        let mut v = vec![
            RemoteEntry {
                modified: t(100),
                size: Some(5),
                ..e("old.mkv", EntryKind::File)
            },
            RemoteEntry {
                modified: t(300),
                ..e("New Show", EntryKind::Dir)
            },
            RemoteEntry {
                modified: t(200),
                size: Some(9),
                ..e("mid.mkv", EntryKind::File)
            },
            e("undated.mkv", EntryKind::File),
        ];
        let names = |v: &[RemoteEntry]| v.iter().map(|e| e.name.clone()).collect::<Vec<_>>();

        sort_entries_by(&mut v, SortOrder::Newest);
        assert_eq!(names(&v), ["New Show", "mid.mkv", "old.mkv", "undated.mkv"]);
        sort_entries_by(&mut v, SortOrder::Oldest);
        assert_eq!(names(&v), ["old.mkv", "mid.mkv", "New Show", "undated.mkv"]);
        sort_entries_by(&mut v, SortOrder::Largest);
        assert_eq!(names(&v), ["New Show", "mid.mkv", "old.mkv", "undated.mkv"]);
        sort_entries_by(&mut v, SortOrder::Name);
        assert_eq!(names(&v), ["New Show", "mid.mkv", "old.mkv", "undated.mkv"]);
    }
}
