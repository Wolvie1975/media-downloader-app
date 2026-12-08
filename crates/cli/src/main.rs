//! ferry-cli: exercise the core without the UI. Read-only like everything else.

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use ferry_core::transfer::{Command, Event, session_factory, spawn_engine};
use ferry_core::{Config, HostKeys, RemoteError, Secrets, Session, Site};

#[derive(Parser)]
#[command(
    name = "ferry-cli",
    version,
    about = "Ferry test tool: list and download (never upload)"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List configured sites.
    Sites,
    /// List a remote folder (defaults to the site's first root).
    Ls { site: String, path: Option<String> },
    /// Download a remote file or folder into a local folder, through the transfer engine.
    Get {
        site: String,
        remote: String,
        local_dir: PathBuf,
    },
    /// Local drives with free and total space.
    Drives,
    /// Import sites from FileZilla's Site Manager (finds its sitemanager.xml if no file is given).
    ImportFilezilla {
        file: Option<PathBuf>,
        /// Show what would be imported without saving anything.
        #[arg(long)]
        dry_run: bool,
    },
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("FERRY_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(run(cli))
}

async fn run(cli: Cli) -> Result<()> {
    let mut config = Config::load()?;
    match cli.cmd {
        Cmd::ImportFilezilla { file, dry_run } => {
            use ferry_core::filezilla;
            let path = match file {
                Some(p) => p,
                None => filezilla::find()?,
            };
            let import = filezilla::import_file(&path)?;
            let (added, skipped) = filezilla::merge(&mut config, import, &["unsaved"]);
            for s in &added {
                let pw = if s.password.is_some() { ", with password" } else { "" };
                println!(
                    "+ {} [{}] {}://{}@{}:{}{pw}",
                    s.site.name,
                    s.site.id,
                    s.site.protocol.scheme(),
                    s.site.user,
                    s.site.host,
                    s.site.port
                );
                if let Some(n) = &s.note {
                    println!("    note: {n}");
                }
            }
            for (name, why) in &skipped {
                println!("- {name}: {why}");
            }
            if dry_run {
                println!("Dry run: {} site(s) would be added. Nothing was saved.", added.len());
            } else if !added.is_empty() {
                config.save()?;
                let secrets = Secrets::new();
                for s in &added {
                    if let Some(pw) = &s.password
                        && let Err(e) = secrets.set_password(&s.site.id, pw.expose())
                    {
                        eprintln!("warning: keyring refused the password for {}: {e}", s.site.id);
                    }
                }
                println!("Added {} site(s) to {}.", added.len(), Config::path()?.display());
            } else {
                println!("Nothing to add.");
            }
        }
        Cmd::Sites => {
            if config.sites.is_empty() {
                println!(
                    "No sites yet. Add one in Ferry's Site Manager, or edit {}",
                    Config::path()?.display()
                );
            }
            for s in &config.sites {
                let roots: Vec<_> = s.roots.iter().map(|r| format!("{}={}", r.label, r.path)).collect();
                let roots = if roots.is_empty() {
                    "(whole server)".to_string()
                } else {
                    roots.join(", ")
                };
                println!(
                    "{:<16} {}://{}@{}:{}  {}{}",
                    s.id,
                    s.protocol.scheme(),
                    s.user,
                    s.host,
                    s.port,
                    roots,
                    if s.protocol.insecure() { "  [UNENCRYPTED]" } else { "" }
                );
            }
        }
        Cmd::Ls { site, path } => {
            let site = find(&config, &site)?;
            let path = path
                .or_else(|| site.roots.first().map(|r| r.path.clone()))
                .unwrap_or_else(|| "/".into());
            let (secrets, hostkeys) = (secrets(&site), HostKeys::load()?);
            let mut session = open(&site, &secrets, &hostkeys).await?;
            for e in session.list(&path).await? {
                let size = e.size.map(human).unwrap_or_default();
                let mark = if e.is_dir() { "/" } else { "" };
                println!("{size:>10}  {}{mark}", e.name);
            }
            session.close().await;
        }
        Cmd::Get {
            site,
            remote,
            local_dir,
        } => get(&config, &site, &remote, local_dir).await?,
        Cmd::Drives => {
            for d in ferry_core::drives::local_drives(&config.local.drives) {
                println!(
                    "{:<12} {:<16} {:<10} {:<6} {:>10} free of {:>10}  {}",
                    d.label,
                    d.mount.display(),
                    d.device,
                    d.fs,
                    human(d.free),
                    human(d.total),
                    d.meta()
                );
            }
        }
    }
    Ok(())
}

fn find(config: &Config, id: &str) -> Result<Site> {
    config
        .site(id)
        .cloned()
        .with_context(|| format!("no site {id:?}; see `ferry-cli sites`"))
}

/// Keyring secrets, plus FERRY_PASSWORD / FERRY_KEY_PASSPHRASE for this run.
fn secrets(site: &Site) -> Secrets {
    let s = Secrets::new();
    if let Ok(pw) = std::env::var("FERRY_PASSWORD") {
        s.remember_password(&site.id, &pw);
    }
    if let Ok(pp) = std::env::var("FERRY_KEY_PASSPHRASE") {
        s.remember_key_passphrase(&site.id, &pp);
    }
    s
}

/// Connect, asking on the terminal to trust an unknown host key or certificate.
async fn open(site: &Site, secrets: &Secrets, hostkeys: &HostKeys) -> Result<Session> {
    match Session::open(site.clone(), secrets, hostkeys).await {
        Ok(s) => Ok(s),
        Err(RemoteError::HostKeyUnknown {
            host,
            port,
            fingerprint,
            pin,
        }) => {
            eprint!("First time connecting to {host}:{port}.\nFingerprint {fingerprint}\nTrust and connect? [y/N] ");
            std::io::stderr().flush()?;
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer)?;
            if !answer.trim().eq_ignore_ascii_case("y") {
                bail!("not trusted");
            }
            hostkeys.trust_pin(&host, port, &pin)?;
            Ok(Session::open(site.clone(), secrets, hostkeys).await?)
        }
        Err(e) => Err(e.into()),
    }
}

async fn get(config: &Config, site_id: &str, remote: &str, local_dir: PathBuf) -> Result<()> {
    let site = find(config, site_id)?;
    let (secrets, hostkeys) = (secrets(&site), HostKeys::load()?);
    // Browse session: trusts the host key if needed and finds out whether `remote` is a folder.
    let mut session = open(&site, &secrets, &hostkeys).await?;
    let entry = session.stat(remote).await?;
    session.close().await;

    let sites = Arc::new(RwLock::new(config.sites.clone()));
    let mut cfg = config.transfers.clone();
    if cfg.on_exists == ferry_core::OnExists::Ask {
        cfg.on_exists = ferry_core::OnExists::Skip; // no prompts in the CLI
    }
    let (tx, mut rx) = spawn_engine(cfg, session_factory(sites, secrets, hostkeys));
    tx.send(Command::Copy {
        site_id: site.id.clone(),
        items: vec![entry],
        local_dir,
    })?;

    let mut expected: Option<usize> = None;
    let (mut finished, mut failed) = (0usize, 0usize);
    let mut names = std::collections::HashMap::new();
    while let Some(ev) = rx.recv().await {
        match ev {
            Event::Scanning { files, path } => eprint!("\rScanning {path}… {files} files   "),
            Event::Queued(job) => {
                names.insert(job.id, job.name().to_string());
            }
            Event::BatchQueued { count, bytes } => {
                eprintln!("\rQueued {count} files, {}", human(bytes));
                expected = Some(count);
            }
            Event::Progress {
                id,
                done,
                total,
                bytes_per_sec,
            } => {
                let name = names.get(&id).map(String::as_str).unwrap_or("?");
                let pct = total
                    .filter(|t| *t > 0)
                    .map(|t| format!("{:>3}%", done * 100 / t))
                    .unwrap_or_default();
                eprint!(
                    "\r{pct} {name}  {} / {}  {}/s   ",
                    human(done),
                    total.map(human).unwrap_or_default(),
                    human(bytes_per_sec)
                );
            }
            Event::Done { local, .. } => {
                eprintln!("\rdone     {}", local.display());
                finished += 1;
            }
            Event::Skipped { local, .. } => {
                eprintln!("\rskipped  {} (exists)", local.display());
                finished += 1;
            }
            Event::Failed { id, error, .. } => {
                eprintln!(
                    "\rFAILED   {}: {error}",
                    names.get(&id).map(String::as_str).unwrap_or("?")
                );
                finished += 1;
                failed += 1;
            }
            Event::Cancelled(_) => finished += 1,
            Event::NotEnoughSpace { needed, free, dir } => {
                bail!(
                    "not enough space in {}: needs {}, {} free",
                    dir.display(),
                    human(needed),
                    human(free)
                )
            }
            Event::CopyFailed { error } => bail!("{error}"),
            Event::Started(_) | Event::Exists { .. } => {}
        }
        if expected.is_some_and(|n| finished >= n) {
            break;
        }
    }
    if failed > 0 {
        bail!("{failed} file(s) failed");
    }
    Ok(())
}

/// "14.6 GB": decimal units, like the design.
fn human(b: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut v = b as f64;
    let mut u = 0;
    while v >= 1000.0 && u < UNITS.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    if u == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}
