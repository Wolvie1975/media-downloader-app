//! A connected site. Every path goes through the guard before it reaches the server.

use tokio_util::sync::CancellationToken;

use crate::config::{Root, Site};
use crate::error::RemoteError;
use crate::guard::guard;
use crate::hostkeys::HostKeys;
use crate::remote::{ProgressFn, ReadOutcome, RemoteEntry, RemoteFs, Sink, Usage};
use crate::secrets::Secrets;

pub struct Session {
    site: Site,
    fs: Box<dyn RemoteFs>,
}

impl Session {
    pub async fn open(site: Site, secrets: &Secrets, hostkeys: &HostKeys) -> Result<Self, RemoteError> {
        let fs = crate::remote::connect(&site, secrets, hostkeys).await?;
        Ok(Self { site, fs })
    }

    /// The whole server, for picking roots in the Site Manager. Discard it afterwards.
    pub async fn open_unrestricted(site: &Site, secrets: &Secrets, hostkeys: &HostKeys) -> Result<Self, RemoteError> {
        let mut site = site.clone();
        site.roots.clear();
        Self::open(site, secrets, hostkeys).await
    }

    /// Wrap an existing filesystem (tests, fakes).
    pub fn with_fs(site: Site, fs: Box<dyn RemoteFs>) -> Self {
        Self { site, fs }
    }

    pub fn site(&self) -> &Site {
        &self.site
    }

    pub fn roots(&self) -> &[Root] {
        &self.site.roots
    }

    fn guard(&self, path: &str) -> Result<String, RemoteError> {
        Ok(guard(&self.site.roots, path)?)
    }

    /// Resolve symlinks on the server (SFTP) and check the real path is still inside the roots.
    async fn check_real(&mut self, path: &str) -> Result<(), RemoteError> {
        if let Some(real) = self.fs.canonicalize(path).await? {
            self.guard(&real)?;
        }
        Ok(())
    }

    pub async fn list(&mut self, dir: &str) -> Result<Vec<RemoteEntry>, RemoteError> {
        let dir = self.guard(dir)?;
        self.check_real(&dir).await?;
        let mut entries = self.fs.list(&dir).await?;
        entries.retain(|e| guard(&self.site.roots, &e.path).is_ok());
        Ok(entries)
    }

    pub async fn stat(&mut self, path: &str) -> Result<RemoteEntry, RemoteError> {
        let path = self.guard(path)?;
        self.fs.stat(&path).await
    }

    pub async fn read_to(
        &mut self,
        path: &str,
        offset: u64,
        sink: Sink<'_>,
        progress: &mut ProgressFn,
        cancel: &CancellationToken,
    ) -> Result<ReadOutcome, RemoteError> {
        let path = self.guard(path)?;
        self.check_real(&path).await?;
        self.fs.read_to(&path, offset, sink, progress, cancel).await
    }

    pub async fn usage(&mut self, root: &str) -> Result<Option<Usage>, RemoteError> {
        let root = self.guard(root)?;
        self.fs.usage(&root).await
    }

    pub async fn close(&mut self) {
        self.fs.close().await;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::config::{AuthMethod, Protocol};
    use crate::remote::EntryKind;

    pub fn site(roots: &[&str]) -> Site {
        Site {
            id: "t".into(),
            name: "t".into(),
            protocol: Protocol::Sftp,
            host: "localhost".into(),
            port: 22,
            user: "u".into(),
            auth: AuthMethod::Password,
            roots: roots
                .iter()
                .map(|p| Root {
                    label: p.to_string(),
                    path: p.to_string(),
                })
                .collect(),
            download_dir: None,
        }
    }

    /// Panics if the network is touched.
    struct Untouchable;

    #[async_trait::async_trait]
    impl RemoteFs for Untouchable {
        async fn list(&mut self, _: &str) -> Result<Vec<RemoteEntry>, RemoteError> {
            panic!("network touched")
        }
        async fn stat(&mut self, _: &str) -> Result<RemoteEntry, RemoteError> {
            panic!("network touched")
        }
        async fn canonicalize(&mut self, _: &str) -> Result<Option<String>, RemoteError> {
            panic!("network touched")
        }
        async fn read_to(
            &mut self,
            _: &str,
            _: u64,
            _: Sink<'_>,
            _: &mut ProgressFn,
            _: &CancellationToken,
        ) -> Result<ReadOutcome, RemoteError> {
            panic!("network touched")
        }
        async fn usage(&mut self, _: &str) -> Result<Option<Usage>, RemoteError> {
            panic!("network touched")
        }
        async fn close(&mut self) {}
    }

    /// A symlink farm: canonicalize maps one path to /etc; lists return one inside and one outside entry.
    struct Links;

    #[async_trait::async_trait]
    impl RemoteFs for Links {
        async fn list(&mut self, dir: &str) -> Result<Vec<RemoteEntry>, RemoteError> {
            let e = |path: &str| RemoteEntry {
                name: path.rsplit('/').next().unwrap_or_default().into(),
                path: path.into(),
                kind: EntryKind::File,
                size: Some(1),
                modified: None,
            };
            Ok(vec![e(&format!("{dir}/ok")), e("/etc/passwd")])
        }
        async fn stat(&mut self, _: &str) -> Result<RemoteEntry, RemoteError> {
            Err(RemoteError::NotFound("x".into()))
        }
        async fn canonicalize(&mut self, path: &str) -> Result<Option<String>, RemoteError> {
            Ok(Some(if path.ends_with("/link") {
                "/etc".into()
            } else {
                path.into()
            }))
        }
        async fn read_to(
            &mut self,
            _: &str,
            _: u64,
            _: Sink<'_>,
            _: &mut ProgressFn,
            _: &CancellationToken,
        ) -> Result<ReadOutcome, RemoteError> {
            Ok(ReadOutcome {
                started_at: 0,
                bytes: 0,
            })
        }
        async fn usage(&mut self, _: &str) -> Result<Option<Usage>, RemoteError> {
            Ok(None)
        }
        async fn close(&mut self) {}
    }

    #[tokio::test]
    async fn refuses_outside_roots_before_network() {
        let mut s = Session::with_fs(site(&["/mnt/media1"]), Box::new(Untouchable));
        for p in ["/etc", "/mnt/media10/x", "/mnt/media1/../x", "rel"] {
            assert!(matches!(s.list(p).await, Err(RemoteError::Guard(_))), "{p}");
            assert!(matches!(s.stat(p).await, Err(RemoteError::Guard(_))), "{p}");
        }
        let mut sink = tokio::io::sink();
        let mut progress: ProgressFn = Box::new(|_| {});
        let cancel = CancellationToken::new();
        assert!(
            s.read_to("/etc/passwd", 0, &mut sink, &mut progress, &cancel)
                .await
                .is_err()
        );
        assert!(s.usage("/").await.is_err());
    }

    #[tokio::test]
    async fn symlink_escape_refused_and_outside_entries_dropped() {
        let mut s = Session::with_fs(site(&["/mnt/media1"]), Box::new(Links));
        assert!(matches!(s.list("/mnt/media1/link").await, Err(RemoteError::Guard(_))));
        let entries = s.list("/mnt/media1/Movies").await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "/mnt/media1/Movies/ok");
    }
}
