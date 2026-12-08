//! FTPS (explicit TLS) and plain FTP through suppaftp. Read commands only.
//!
//! This module only lists, stats and retrieves. It must never send a command that changes the
//! server; a test at the bottom scans this file to make sure.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use suppaftp::list::{File as ListFile, ListParser};
use suppaftp::tokio::{AsyncRustlsConnector, AsyncRustlsFtpStream};
use suppaftp::types::FileType as TransferType;
use suppaftp::{FtpError, Mode, Status};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use crate::config::{AuthMethod, Protocol, Site};
use crate::error::RemoteError;
use crate::guard::join;
use crate::hostkeys::{CERT_PIN_PREFIX, HostKeyDecision, HostKeys};
use crate::remote::{EntryKind, ProgressFn, ReadOutcome, RemoteEntry, RemoteFs, Sink, Usage, sort_entries};
use crate::secrets::Secrets;

const CHUNK: usize = 256 * 1024;
const PROGRESS_EVERY: Duration = Duration::from_millis(100);

pub struct FtpFs {
    ftp: AsyncRustlsFtpStream,
    mlsd: bool,
    /// EPSV until the server refuses it once, then PASV.
    epsv: bool,
}

fn net(e: impl std::fmt::Display) -> RemoteError {
    RemoteError::Network(e.to_string())
}

fn map_ftp(path: &str, e: FtpError) -> RemoteError {
    match e {
        FtpError::UnexpectedResponse(r) if r.status == Status::FileUnavailable => RemoteError::NotFound(path.into()),
        FtpError::UnexpectedResponse(r) if r.status == Status::NotLoggedIn => RemoteError::Auth(path.into()),
        FtpError::UnexpectedResponse(r) => RemoteError::Protocol(format!(
            "{path}: {} {}",
            r.status as u32,
            String::from_utf8_lossy(&r.body).trim()
        )),
        FtpError::ConnectionError(io) => net(io),
        FtpError::SecureError(m) => RemoteError::Protocol(format!("TLS: {m}")),
        other => RemoteError::Protocol(format!("{path}: {other}")),
    }
}

// ---- TLS: trust-on-first-use certificate pinning -------------------------------------------

#[derive(Debug)]
struct PinVerifier {
    host: String,
    port: u16,
    hostkeys: HostKeys,
    provider: Arc<rustls::crypto::CryptoProvider>,
    verdict: Arc<Mutex<Option<RemoteError>>>,
}

impl PinVerifier {
    fn refuse(&self, e: RemoteError) -> Result<ServerCertVerified, rustls::Error> {
        *self.verdict.lock().unwrap_or_else(|p| p.into_inner()) = Some(e);
        Err(rustls::Error::General("server certificate is not trusted".into()))
    }
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fp = format!("SHA256:{}", hex::encode(Sha256::digest(end_entity.as_ref())));
        match self.hostkeys.check_cert(&self.host, self.port, &fp) {
            HostKeyDecision::Trusted => Ok(ServerCertVerified::assertion()),
            HostKeyDecision::AskUser { fingerprint_sha256 } => self.refuse(RemoteError::HostKeyUnknown {
                host: self.host.clone(),
                port: self.port,
                pin: format!("{CERT_PIN_PREFIX}{fingerprint_sha256}"),
                fingerprint: fingerprint_sha256,
            }),
            HostKeyDecision::Changed { old, new, line } => {
                tracing::error!(host = %self.host, %old, %new, "FTPS certificate changed; refusing");
                self.refuse(RemoteError::HostKeyChanged {
                    host: self.host.clone(),
                    port: self.port,
                    old,
                    new,
                    line,
                    file: self.hostkeys.certs_file().display().to_string(),
                })
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

// ---- Listing ---------------------------------------------------------------------------------

fn to_entry(dir: &str, f: &ListFile) -> RemoteEntry {
    let kind = if f.is_directory() {
        EntryKind::Dir
    } else if f.is_symlink() {
        EntryKind::Symlink
    } else if f.is_file() {
        EntryKind::File
    } else {
        EntryKind::Other
    };
    let modified = f.modified();
    RemoteEntry {
        name: f.name().to_string(),
        path: join(dir, f.name()),
        kind,
        size: (kind == EntryKind::File).then_some(f.size() as u64),
        modified: (modified > SystemTime::UNIX_EPOCH).then_some(modified),
    }
}

/// Parse listing lines, skipping ones we can't read (logged at debug).
fn parse_lines(dir: &str, lines: &[String], mlsd: bool) -> Vec<RemoteEntry> {
    lines
        .iter()
        .filter_map(|line| {
            let parsed = if !mlsd {
                ListFile::try_from(line.as_str())
            } else if line.contains("; ") {
                ListParser::parse_mlsd(line)
            } else {
                // Every MLSD line is "facts; name"; anything else is noise.
                Err(suppaftp::list::ParseError::SyntaxError)
            };
            match parsed {
                Ok(f) if f.name() != "." && f.name() != ".." => Some(to_entry(dir, &f)),
                Ok(_) => None,
                Err(e) => {
                    tracing::debug!(%line, "skipping unparseable listing line: {e}");
                    None
                }
            }
        })
        .collect()
}

impl FtpFs {
    pub async fn connect(site: &Site, secrets: &Secrets, hostkeys: &HostKeys) -> Result<Self, RemoteError> {
        tracing::info!(host = %site.host, port = site.port, protocol = site.protocol.label(), "FTP connecting");
        let addr = (site.host.as_str(), site.port);
        let mut ftp = tokio::time::timeout(Duration::from_secs(20), AsyncRustlsFtpStream::connect(addr))
            .await
            .map_err(|_| net(format!("connecting to {}:{} timed out", site.host, site.port)))?
            .map_err(|e| map_ftp("connect", e))?;

        if site.protocol == Protocol::Ftps {
            let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
            let verdict = Arc::new(Mutex::new(None));
            let verifier = PinVerifier {
                host: site.host.clone(),
                port: site.port,
                hostkeys: hostkeys.clone(),
                provider: provider.clone(),
                verdict: verdict.clone(),
            };
            let config = rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .map_err(|e| RemoteError::Protocol(e.to_string()))?
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(verifier))
                .with_no_client_auth();
            let connector = AsyncRustlsConnector::from(tokio_rustls::TlsConnector::from(Arc::new(config)));
            // AUTH TLS, then PBSZ 0 / PROT P: the data channel is encrypted too.
            ftp = match ftp.into_secure(connector, &site.host).await {
                Ok(f) => f,
                Err(e) => {
                    if let Some(v) = verdict.lock().unwrap_or_else(|p| p.into_inner()).take() {
                        return Err(v);
                    }
                    return Err(map_ftp("AUTH TLS", e));
                }
            };
        } else {
            tracing::warn!(host = %site.host, "plain FTP: the password and files travel unencrypted");
        }

        let AuthMethod::Password = site.auth else {
            return Err(RemoteError::Unsupported("key or agent login over FTP"));
        };
        let pw = {
            let (secrets, id) = (secrets.clone(), site.id.clone());
            tokio::task::spawn_blocking(move || secrets.password(&id))
                .await
                .map_err(|e| RemoteError::Keyring(e.to_string()))??
                .ok_or(RemoteError::MissingSecret("password"))?
        };
        ftp.login(site.user.as_str(), pw.expose()).await.map_err(|e| match e {
            FtpError::UnexpectedResponse(_) => RemoteError::Auth(format!("{}@{}", site.user, site.host)),
            other => map_ftp("login", other),
        })?;
        ftp.set_mode(Mode::ExtendedPassive);
        ftp.transfer_type(TransferType::Binary)
            .await
            .map_err(|e| map_ftp("TYPE I", e))?;
        let mlsd = match ftp.feat().await {
            Ok(f) => f.keys().any(|k| k.eq_ignore_ascii_case("MLST")),
            Err(e) => {
                tracing::debug!("FEAT failed: {e}");
                false
            }
        };
        tracing::info!(host = %site.host, mlsd, "FTP connected");
        Ok(Self { ftp, mlsd, epsv: true })
    }

    /// EPSV, falling back to PASV if the server refuses it.
    async fn with_passive_fallback<T, F>(&mut self, mut op: F) -> Result<T, FtpError>
    where
        F: for<'a> FnMut(&'a mut AsyncRustlsFtpStream) -> futures::future::BoxFuture<'a, Result<T, FtpError>>,
    {
        match op(&mut self.ftp).await {
            Err(FtpError::UnexpectedResponse(r))
                if self.epsv && matches!(r.status as u32, 500 | 501 | 502 | 504 | 522) =>
            {
                tracing::debug!("EPSV refused; falling back to PASV");
                self.epsv = false;
                self.ftp.set_mode(Mode::Passive);
                op(&mut self.ftp).await
            }
            other => other,
        }
    }
}

#[async_trait::async_trait]
impl RemoteFs for FtpFs {
    async fn list(&mut self, dir: &str) -> Result<Vec<RemoteEntry>, RemoteError> {
        let mlsd = self.mlsd;
        let d = dir.to_string();
        let lines = self
            .with_passive_fallback(move |ftp| {
                let d = d.clone();
                Box::pin(async move {
                    if mlsd {
                        ftp.mlsd(Some(&d)).await
                    } else {
                        ftp.list(Some(&d)).await
                    }
                })
            })
            .await
            .map_err(|e| map_ftp(dir, e))?;
        let mut out = parse_lines(dir, &lines, mlsd);
        sort_entries(&mut out);
        Ok(out)
    }

    async fn stat(&mut self, path: &str) -> Result<RemoteEntry, RemoteError> {
        let name = path.rsplit('/').next().unwrap_or(path).to_string();
        if self.mlsd {
            let line = self.ftp.mlst(Some(path)).await.map_err(|e| map_ftp(path, e))?;
            if let Ok(f) = ListParser::parse_mlst(line.trim()) {
                let mut e = to_entry("/", &f);
                e.name = name;
                e.path = path.into();
                return Ok(e);
            }
        }
        let size = self.ftp.size(path).await.map_err(|e| map_ftp(path, e))?;
        let modified = match self.ftp.mdtm(path).await {
            Ok(dt) => dt
                .to_zoned_datetime(jiff::tz::TimeZone::UTC)
                .ok()
                .and_then(|z| u64::try_from(z.timestamp().as_second()).ok())
                .map(|s| SystemTime::UNIX_EPOCH + Duration::from_secs(s)),
            Err(_) => None,
        };
        Ok(RemoteEntry {
            name,
            path: path.into(),
            kind: EntryKind::File,
            size: Some(size as u64),
            modified,
        })
    }

    async fn canonicalize(&mut self, _path: &str) -> Result<Option<String>, RemoteError> {
        Ok(None) // FTP has no realpath: rely on the server's chroot.
    }

    async fn read_to(
        &mut self,
        path: &str,
        offset: u64,
        sink: Sink<'_>,
        progress: &mut ProgressFn,
        cancel: &CancellationToken,
    ) -> Result<ReadOutcome, RemoteError> {
        let mut started_at = 0;
        if offset > 0 {
            // Send REST ourselves so a refusal means "start from 0", not "fail".
            match self
                .ftp
                .custom_command(format!("REST {offset}"), &[Status::RequestFilePending])
                .await
            {
                Ok(_) => started_at = offset,
                Err(FtpError::UnexpectedResponse(r)) => {
                    tracing::warn!(%path, offset, status = r.status as u32, "server refused REST; reading from 0 and skipping what we have");
                }
                Err(e) => return Err(map_ftp(path, e)),
            }
        }
        let p = path.to_string();
        let mut stream = self
            .with_passive_fallback(move |ftp| {
                let p = p.clone();
                Box::pin(async move { ftp.retr_as_stream(p).await })
            })
            .await
            .map_err(|e| map_ftp(path, e))?;

        let mut buf = vec![0u8; CHUNK];
        // If REST was refused the stream starts at 0: drop the bytes the .part already holds.
        let mut skip = offset - started_at;
        let mut done = offset;
        let mut last = Instant::now();
        loop {
            let n = tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = self.ftp.abort(stream).await;
                    return Err(RemoteError::Cancelled);
                }
                r = stream.read(&mut buf) => r.map_err(net)?,
            };
            if n == 0 {
                break;
            }
            let from = (skip.min(n as u64)) as usize;
            skip -= from as u64;
            if from == n {
                continue;
            }
            sink.write_all(&buf[from..n]).await.map_err(RemoteError::Local)?;
            done += (n - from) as u64;
            if last.elapsed() >= PROGRESS_EVERY {
                progress(done);
                last = Instant::now();
            }
        }
        stream.finish().await.map_err(|e| map_ftp(path, e))?;
        progress(done);
        Ok(ReadOutcome {
            started_at,
            bytes: done - offset,
        })
    }

    async fn usage(&mut self, _root: &str) -> Result<Option<Usage>, RemoteError> {
        Ok(None) // FTP can't report free space; the UI hides the bar.
    }

    async fn close(&mut self) {
        let _ = self.ftp.quit().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fails if a command that changes the server ever appears in this module's code.
    #[test]
    fn no_write_commands() {
        let src = include_str!("ftp.rs");
        let code = src.split("#[cfg(test)]").next().unwrap_or(src);
        // Built from pieces so this list doesn't match itself.
        let words: Vec<String> = [
            ("ST", "OR"),
            ("AP", "PE"),
            ("DE", "LE"),
            ("MK", "D"),
            ("RM", "D"),
            ("RN", "FR"),
            ("RN", "TO"),
            ("SI", "TE"),
        ]
        .iter()
        .map(|(a, b)| format!("{a}{b}"))
        .collect();
        let calls: Vec<String> = [
            ("put", "_file("),
            ("put_with", "_stream("),
            ("app", "end"),
            ("mk", "dir("),
            ("rm", "dir("),
            (".r", "m("),
            ("ren", "ame("),
            (".si", "te("),
        ]
        .iter()
        .map(|(a, b)| format!("{a}{b}"))
        .collect();
        for w in &words {
            let hit = code.split(|c: char| !c.is_ascii_alphanumeric()).any(|t| t == w);
            assert!(!hit, "write command {w} found in ftp.rs");
        }
        for c in &calls {
            assert!(!code.contains(c.as_str()), "write call {c} found in ftp.rs");
        }
    }

    #[test]
    fn parses_mlsd_and_list() {
        let mlsd = vec![
            "type=dir;modify=20261201120000; Movies".to_string(),
            "type=file;size=1024;modify=20261202120000; a.mkv".to_string(),
            "type=cdir; .".to_string(),
            "garbage".to_string(),
        ];
        let v = parse_lines("/media1", &mlsd, true);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].path, "/media1/Movies");
        assert_eq!(v[0].kind, EntryKind::Dir);
        assert_eq!(v[1].size, Some(1024));

        let list = vec![
            "drwxr-xr-x 2 ftp ftp 4096 Dec  1 12:00 Shows".to_string(),
            "-rw-r--r-- 1 ftp ftp 2048 Dec  2 12:00 b.mkv".to_string(),
        ];
        let v = parse_lines("/media2", &list, false);
        assert_eq!(v.len(), 2);
        assert_eq!(v[1].name, "b.mkv");
        assert_eq!(v[1].size, Some(2048));
    }
}
