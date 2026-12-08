//! SFTP through russh + russh-sftp. Files are opened with READ only.

use std::io::SeekFrom;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use russh::client;
use russh::keys::PrivateKeyWithHashAlg;
use russh::keys::agent::client::AgentClient;
use russh_sftp::client::SftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::{FileAttributes, FileType, OpenFlags, StatusCode};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use crate::config::{AuthMethod, Site};
use crate::error::RemoteError;
use crate::guard::join;
use crate::hostkeys::{HostKeyDecision, HostKeys};
use crate::remote::{EntryKind, ProgressFn, ReadOutcome, RemoteEntry, RemoteFs, Sink, Usage, sort_entries};
use crate::secrets::Secrets;

const CHUNK: usize = 256 * 1024;
const PROGRESS_EVERY: Duration = Duration::from_millis(100);

/// The host key check's verdict, kept so `connect` can explain a refusal.
#[derive(Default)]
struct Verdict(Option<RemoteError>);

struct Handler {
    host: String,
    port: u16,
    hostkeys: HostKeys,
    verdict: Arc<Mutex<Verdict>>,
}

impl client::Handler for Handler {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &russh::keys::PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let russh::keys::PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            self.set(RemoteError::Unsupported("SSH host certificates"));
            return Ok(false);
        };
        match self.hostkeys.check(&self.host, self.port, key) {
            HostKeyDecision::Trusted => Ok(true),
            HostKeyDecision::AskUser { fingerprint_sha256 } => {
                self.set(RemoteError::HostKeyUnknown {
                    host: self.host.clone(),
                    port: self.port,
                    fingerprint: fingerprint_sha256,
                    key_openssh: key.to_openssh().unwrap_or_default(),
                });
                Ok(false)
            }
            HostKeyDecision::Changed { old, new, line } => {
                tracing::error!(host = %self.host, port = self.port, %old, %new, "host key changed; refusing");
                self.set(RemoteError::HostKeyChanged {
                    host: self.host.clone(),
                    port: self.port,
                    old,
                    new,
                    line,
                    file: self.hostkeys.path().display().to_string(),
                });
                Ok(false)
            }
        }
    }
}

impl Handler {
    fn set(&self, e: RemoteError) {
        self.verdict.lock().unwrap_or_else(|p| p.into_inner()).0 = Some(e);
    }
}

pub struct SftpFs {
    handle: client::Handle<Handler>,
    sftp: SftpSession,
}

fn net(e: impl std::fmt::Display) -> RemoteError {
    RemoteError::Network(e.to_string())
}

fn map_sftp(path: &str, e: SftpError) -> RemoteError {
    match e {
        SftpError::Status(s) if s.status_code == StatusCode::NoSuchFile => RemoteError::NotFound(path.into()),
        SftpError::Status(s) if s.status_code == StatusCode::PermissionDenied => {
            RemoteError::PermissionDenied(path.into())
        }
        SftpError::Status(s)
            if s.status_code == StatusCode::ConnectionLost || s.status_code == StatusCode::NoConnection =>
        {
            net(s.error_message)
        }
        SftpError::Status(s) => RemoteError::Protocol(format!("{path}: {}", s.error_message)),
        SftpError::IO(m) | SftpError::UnexpectedBehavior(m) => net(m),
        SftpError::Timeout => net("timed out"),
        other => RemoteError::Protocol(other.to_string()),
    }
}

fn kind(t: FileType) -> EntryKind {
    match t {
        FileType::Dir => EntryKind::Dir,
        FileType::File => EntryKind::File,
        FileType::Symlink => EntryKind::Symlink,
        FileType::Other => EntryKind::Other,
    }
}

fn entry(name: String, path: String, a: &FileAttributes) -> RemoteEntry {
    RemoteEntry {
        name,
        path,
        kind: kind(a.file_type()),
        size: a.size,
        modified: a.mtime.map(|t| UNIX_EPOCH + Duration::from_secs(t.into())),
    }
}

impl SftpFs {
    pub async fn connect(site: &Site, secrets: &Secrets, hostkeys: &HostKeys) -> Result<Self, RemoteError> {
        let config = Arc::new(client::Config {
            inactivity_timeout: Some(Duration::from_secs(120)),
            keepalive_interval: Some(Duration::from_secs(15)),
            keepalive_max: 3,
            ..Default::default()
        });
        let verdict = Arc::new(Mutex::new(Verdict::default()));
        let handler = Handler {
            host: site.host.clone(),
            port: site.port,
            hostkeys: hostkeys.clone(),
            verdict: verdict.clone(),
        };
        tracing::info!(host = %site.host, port = site.port, user = %site.user, "SFTP connecting");
        let connected = tokio::time::timeout(
            Duration::from_secs(20),
            client::connect(config, (site.host.as_str(), site.port), handler),
        )
        .await
        .map_err(|_| net(format!("connecting to {}:{} timed out", site.host, site.port)))?;
        let mut handle = match connected {
            Ok(h) => h,
            Err(e) => {
                if let Some(v) = verdict.lock().unwrap_or_else(|p| p.into_inner()).0.take() {
                    return Err(v);
                }
                return Err(net(e));
            }
        };

        authenticate(&mut handle, site, secrets).await?;

        let channel = handle.channel_open_session().await.map_err(net)?;
        channel.request_subsystem(true, "sftp").await.map_err(net)?;
        let sftp = SftpSession::new(channel.into_stream())
            .await
            .map_err(|e| map_sftp("/", e))?;
        tracing::info!(host = %site.host, "SFTP connected");
        Ok(Self { handle, sftp })
    }
}

async fn authenticate(handle: &mut client::Handle<Handler>, site: &Site, secrets: &Secrets) -> Result<(), RemoteError> {
    let who = format!("{}@{}", site.user, site.host);
    let ok = match &site.auth {
        AuthMethod::Password => {
            let pw = lookup(secrets.clone(), site.id.clone(), false)
                .await?
                .ok_or(RemoteError::MissingSecret("password"))?;
            handle
                .authenticate_password(&site.user, pw.expose())
                .await
                .map_err(net)?
                .success()
        }
        AuthMethod::Key { path } => {
            let pp = lookup(secrets.clone(), site.id.clone(), true).await?;
            let key = russh::keys::load_secret_key(path, pp.as_ref().map(|p| p.expose())).map_err(|e| match e {
                russh::keys::Error::KeyIsEncrypted => RemoteError::MissingSecret("key passphrase"),
                russh::keys::Error::IO(io) => RemoteError::Local(io),
                other => RemoteError::Auth(format!("{who}: key {}: {other}", path.display())),
            })?;
            let hash = handle.best_supported_rsa_hash().await.map_err(net)?.flatten();
            let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
            handle
                .authenticate_publickey(&site.user, key)
                .await
                .map_err(net)?
                .success()
        }
        AuthMethod::Agent => {
            let mut agent = AgentClient::connect_env()
                .await
                .map_err(|e| RemoteError::Auth(format!("SSH agent unavailable (SSH_AUTH_SOCK): {e}")))?;
            let ids = agent
                .request_identities()
                .await
                .map_err(|e| RemoteError::Auth(e.to_string()))?;
            let hash = handle.best_supported_rsa_hash().await.map_err(net)?.flatten();
            let mut ok = false;
            for id in ids {
                let key = id.public_key().into_owned();
                match handle
                    .authenticate_publickey_with(&site.user, key, hash, &mut agent)
                    .await
                {
                    Ok(r) if r.success() => {
                        ok = true;
                        break;
                    }
                    Ok(_) => {}
                    Err(e) => tracing::debug!("agent key refused: {e}"),
                }
            }
            ok
        }
    };
    if ok { Ok(()) } else { Err(RemoteError::Auth(who)) }
}

/// Keyring lookups block (D-Bus), so run them off the async threads.
async fn lookup(
    secrets: Secrets,
    site_id: String,
    passphrase: bool,
) -> Result<Option<crate::secrets::Redacted>, RemoteError> {
    tokio::task::spawn_blocking(move || {
        if passphrase {
            secrets.key_passphrase(&site_id)
        } else {
            secrets.password(&site_id)
        }
    })
    .await
    .map_err(|e| RemoteError::Keyring(e.to_string()))?
}

#[async_trait::async_trait]
impl RemoteFs for SftpFs {
    async fn list(&mut self, dir: &str) -> Result<Vec<RemoteEntry>, RemoteError> {
        let rd = self.sftp.read_dir(dir).await.map_err(|e| map_sftp(dir, e))?;
        let mut out: Vec<RemoteEntry> = rd
            .filter(|e| e.file_name() != "." && e.file_name() != "..")
            .map(|e| {
                let name = e.file_name();
                let path = join(dir, &name);
                entry(name, path, &e.metadata())
            })
            .collect();
        sort_entries(&mut out);
        Ok(out)
    }

    async fn stat(&mut self, path: &str) -> Result<RemoteEntry, RemoteError> {
        let a = self.sftp.metadata(path).await.map_err(|e| map_sftp(path, e))?;
        let name = path.rsplit('/').next().unwrap_or(path).to_string();
        Ok(entry(name, path.into(), &a))
    }

    async fn canonicalize(&mut self, path: &str) -> Result<Option<String>, RemoteError> {
        self.sftp
            .canonicalize(path)
            .await
            .map(Some)
            .map_err(|e| map_sftp(path, e))
    }

    async fn read_to(
        &mut self,
        path: &str,
        offset: u64,
        sink: Sink<'_>,
        progress: &mut ProgressFn,
        cancel: &CancellationToken,
    ) -> Result<ReadOutcome, RemoteError> {
        // READ only: Ferry never opens a remote file for writing.
        let mut file = self
            .sftp
            .open_with_flags(path, OpenFlags::READ)
            .await
            .map_err(|e| map_sftp(path, e))?;
        if offset > 0 {
            file.seek(SeekFrom::Start(offset)).await.map_err(net)?;
        }
        let mut buf = vec![0u8; CHUNK];
        let mut done = offset;
        let mut last = Instant::now();
        loop {
            let n = tokio::select! {
                _ = cancel.cancelled() => return Err(RemoteError::Cancelled),
                r = file.read(&mut buf) => r.map_err(net)?,
            };
            if n == 0 {
                break;
            }
            sink.write_all(&buf[..n]).await.map_err(RemoteError::Local)?;
            done += n as u64;
            if last.elapsed() >= PROGRESS_EVERY {
                progress(done);
                last = Instant::now();
            }
        }
        progress(done);
        let _ = file.shutdown().await;
        Ok(ReadOutcome {
            started_at: offset,
            bytes: done - offset,
        })
    }

    async fn usage(&mut self, root: &str) -> Result<Option<Usage>, RemoteError> {
        let Some(v) = self.sftp.fs_info(root).await.map_err(|e| map_sftp(root, e))? else {
            return Ok(None);
        };
        Ok(Some(Usage {
            total: v.blocks.saturating_mul(v.fragment_size),
            free: v.blocks_avail.saturating_mul(v.fragment_size),
        }))
    }

    async fn close(&mut self) {
        let _ = self.sftp.close().await;
        let _ = self
            .handle
            .disconnect(russh::Disconnect::ByApplication, "bye", "en")
            .await;
    }
}
